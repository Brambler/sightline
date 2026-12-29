//! Drawing add-on pictures (research §28.5 T7): offscreen, by a camera of
//! their own into an image (no gizmos, no names over players, no window; a
//! separate, anonymous HUD mock-up when asked for), one frame at a time:
//! move the playhead, pose the camera, wait until the scene has settled,
//! read the image back. Sightline's own window is never captured.
//!
//! A frame that wasn't drawn by its deadline, or came back blank, refuses
//! the whole picture; nothing older is ever sent in its place. The playhead
//! is put back afterwards and plays on if it was playing, unless the user
//! moved it.
//!
//! The user comes first: any key, mouse button, wheel or touch stops the
//! picture and puts the playhead back in `PreUpdate` ([`interrupt`]), before
//! anything acts on that input. So what the user does is always done at their
//! own playhead, never at one of the picture's ticks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::ecs::system::SystemParam;
use bevy::input::mouse::MouseWheel;
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::window::RequestRedraw;
use sightline_core::Tick;
use sightline_remote::{Image as Reply, Outcome, Refusal, RefusalKind as K, Response};

use super::channel::TakenJob;
use super::dispatch::PicturePlan;
use super::picture::{self, Rgba};
use super::{RemoteHide, RemoteSession};
use crate::camera::{PathView, shown_from_source};
use crate::capture::PipelinesReady;
use crate::demo::{DemoStatus, DemoTimeline};
use crate::map_textures::{MapTextures, TextureState};
use crate::model_textures::ModelTextures;
use crate::playback::Playback;
use crate::project::History;
use crate::scene::{MapStatus, SceneView};

/// How long one frame may take to be drawn and read back. An unfocused
/// window draws a few frames a second, so this is generous.
pub const SHOT_DEADLINE: Duration = Duration::from_secs(10);
/// The whole capture, well inside the channel's work limit.
pub const TOTAL_DEADLINE: Duration = Duration::from_secs(120);
/// How long a picture waits for textures still being read. Then it is drawn
/// without them, and its caption says so.
pub const TEXTURE_WAIT: Duration = Duration::from_secs(20);
/// Frames drawn after the scene has settled before one is read.
pub const SETTLE_FRAMES: u32 = 3;

/// The offscreen camera.
#[derive(Component)]
pub struct RemoteCamera;

enum Stage {
    /// Move the playhead and pose the camera.
    Pose,
    /// Frames drawn since the scene settled.
    Settle(u32),
    /// The screenshot is on its way.
    Waiting,
}

struct Running {
    plan: PicturePlan,
    job: TakenJob,
    index: usize,
    stage: Stage,
    frames: Vec<Rgba>,
    slot: Arc<Mutex<Option<Image>>>,
    started: Instant,
    shot_started: Instant,
    /// The playhead as this capture last set it.
    set_tick: Option<f64>,
    /// A frame showed the map without its textures, and why.
    plain_map: Option<&'static str>,
}

/// The capture under way, if any, and the image the camera draws into.
#[derive(Resource)]
pub struct Shooter {
    image: Handle<Image>,
    running: Option<Running>,
}

/// A picture is being drawn, for the UI: the playhead isn't the user's.
static DRAWING: AtomicBool = AtomicBool::new(false);

/// The playhead is at a picture's tick and will come back.
pub fn drawing() -> bool {
    DRAWING.load(Ordering::Relaxed)
}

impl Shooter {
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// As if it had taken too long.
    #[cfg(test)]
    pub fn expire(&mut self) {
        let r = self.running.as_mut().expect("a picture");
        let ago = TOTAL_DEADLINE + Duration::from_secs(1);
        r.started = r.started.checked_sub(ago).expect("up long enough");
    }

    /// Start drawing a checked plan; the job is answered when it's done.
    pub fn start(&mut self, plan: PicturePlan, job: TakenJob) {
        let now = Instant::now();
        self.running = Some(Running {
            plan,
            job,
            index: 0,
            stage: Stage::Pose,
            frames: Vec::new(),
            slot: Arc::default(),
            started: now,
            shot_started: now,
            set_tick: None,
            plain_map: None,
        });
    }
}

fn target_image(width: u32, height: u32) -> Image {
    let size = Extent3d {
        width: width.max(1),
        height: height.max(1),
        ..default()
    };
    let mut image = Image {
        texture_descriptor: TextureDescriptor {
            label: Some("add-on picture"),
            size,
            dimension: TextureDimension::D2,
            // Match bevy_egui's offscreen pipeline, including the first
            // frame after replacing the target while GPU assets catch up.
            format: TextureFormat::Rgba8UnormSrgb,
            mip_level_count: 1,
            sample_count: 1,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_SRC
                | TextureUsages::COPY_DST
                | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        },
        ..default()
    };
    image.resize(size);
    image
}

pub fn setup(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let image = images.add(target_image(16, 16));
    commands.spawn((
        Camera3d::default(),
        Camera {
            // Before the key preview and the viewport.
            order: -2,
            is_active: false,
            ..default()
        },
        RenderTarget::Image(image.clone().into()),
        Projection::Perspective(PerspectiveProjection {
            near: 0.02,
            far: 2_000.0,
            ..default()
        }),
        // The scene only: no editing gizmos.
        RenderLayers::layer(0),
        bevy_egui::EguiSchedule::new(PictureHud),
        RemoteCamera,
    ));
    commands.insert_resource(Shooter {
        image,
        running: None,
    });
}

#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PictureHud;

pub(super) fn hud(
    mut context: Single<&mut bevy_egui::EguiContext, With<RemoteCamera>>,
    shooter: Res<Shooter>,
    tl: Option<Res<DemoTimeline>>,
) {
    use crate::hud_preview::{self, Shown};
    use bevy_egui::egui;
    let Some(r) = &shooter.running else {
        return;
    };
    let (Some(visuals), Some(tl), Some(shot)) = (&r.plan.hud, tl, r.plan.frames.get(r.index))
    else {
        return;
    };
    let ctx = context.get_mut();
    let painter = ctx.layer_painter(egui::LayerId::background());
    hud_preview::remote(
        &painter,
        ctx.content_rect(),
        Shown {
            visuals: std::borrow::Cow::Borrowed(visuals),
            pov: shot.pov,
            eyes: shot.hide.is_some(),
        },
        &tl.0,
        shot.tick,
    );
}

/// What tells the picture whether the scene is ready and still wanted.
#[derive(SystemParam)]
pub struct Scene<'w> {
    pipelines: Option<Res<'w, PipelinesReady>>,
    demo_status: Res<'w, DemoStatus>,
    map: Res<'w, MapStatus>,
    show: Res<'w, SceneView>,
    map_textures: Res<'w, MapTextures>,
    model_textures: Res<'w, ModelTextures>,
    history: Res<'w, History>,
    session: Res<'w, RemoteSession>,
}

impl Scene<'_> {
    fn settled(&self) -> bool {
        self.pipelines.as_ref().is_some_and(|p| p.0)
            && !self.demo_status.is_loading()
            && !matches!(*self.map, MapStatus::Loading { .. })
    }

    fn reading_textures(&self) -> bool {
        self.map_textures.state == TextureState::Reading || self.model_textures.is_reading()
    }

    /// What the caption adds when the map is drawn plain.
    fn plain_map(&self) -> Option<&'static str> {
        matches!(*self.map, MapStatus::Loaded { .. })
            .then(|| plain_map(self.show.textures, &self.map_textures.state))
            .flatten()
    }
}

fn plain_map(shown: bool, state: &TextureState) -> Option<&'static str> {
    match state {
        _ if !shown => Some("Map textures are off in Sightline, so the map is plain grey."),
        TextureState::Reading => {
            Some("The map's textures were still loading, so the map is plain grey.")
        }
        TextureState::Failed(_) => {
            Some("Sightline couldn't read the map's textures, so the map is plain grey.")
        }
        TextureState::Idle | TextureState::Ready(_) => None,
    }
}

/// The keys, mouse buttons and touches the user is using this frame.
#[derive(SystemParam)]
pub struct Hands<'w> {
    keys: Res<'w, ButtonInput<KeyCode>>,
    buttons: Res<'w, ButtonInput<MouseButton>>,
    touches: Option<Res<'w, Touches>>,
}

impl Hands<'_> {
    /// Something is held, went down or came up. Down and up in one frame (a
    /// tap, a slow frame) leaves nothing held, and egui acts on a click when
    /// the button comes up, so all three count.
    pub fn busy(&self) -> bool {
        fn any<T: Copy + Eq + std::hash::Hash + Send + Sync + 'static>(i: &ButtonInput<T>) -> bool {
            i.get_pressed().next().is_some()
                || i.get_just_pressed().next().is_some()
                || i.get_just_released().next().is_some()
        }
        any(&self.keys)
            || any(&self.buttons)
            || self.touches.as_ref().is_some_and(|t| {
                t.iter().next().is_some()
                    || t.iter_just_pressed().next().is_some()
                    || t.iter_just_released().next().is_some()
                    || t.iter_just_canceled().next().is_some()
            })
    }
}

/// Give way to the user: put everything back before their input is acted on.
pub fn interrupt(
    hands: Hands,
    mut wheel: MessageReader<MouseWheel>,
    mut shooter: ResMut<Shooter>,
    mut playback: ResMut<Playback>,
    mut view: ResMut<PathView>,
    mut hide: ResMut<RemoteHide>,
    mut camera: Single<(&mut Camera, &mut Transform, &mut Projection), With<RemoteCamera>>,
) {
    // Read every time, so an old turn of the wheel isn't counted later.
    let wheel = wheel.read().count() > 0;
    if !(wheel || hands.busy()) || !shooter.busy() {
        return;
    }
    if let Some(r) = shooter.running.take() {
        let job = end(r, &mut playback, &mut view, &mut hide, &mut camera).0;
        job.finish(Outcome::Err(Refusal::coded(
            K::Busy,
            "interrupted",
            "The user is using Sightline, so the picture was stopped.",
        )));
    }
}

type CameraParts<'a> = (Mut<'a, Camera>, Mut<'a, Transform>, Mut<'a, Projection>);

/// Move one capture on by a step each frame.
#[allow(clippy::too_many_arguments)]
pub fn run(
    mut commands: Commands,
    mut shooter: ResMut<Shooter>,
    mut playback: ResMut<Playback>,
    mut view: ResMut<PathView>,
    mut hide: ResMut<RemoteHide>,
    mut images: ResMut<Assets<Image>>,
    mut camera: Single<(&mut Camera, &mut Transform, &mut Projection), With<RemoteCamera>>,
    scene: Scene,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let Shooter { image, running } = &mut *shooter;
    let Some(r) = running.as_mut() else {
        return;
    };
    DRAWING.store(true, Ordering::Relaxed);
    // Keep frames coming while a capture runs: the app only draws on input.
    redraw.write(RequestRedraw);
    match step(
        r,
        &mut commands,
        &mut playback,
        &mut hide,
        &mut images,
        image,
        &mut camera,
        &scene,
    ) {
        Ok(false) => {}
        Ok(true) => {
            let r = running.take().expect("running");
            let note = r.plain_map;
            let (job, mut plan, frames) = end(r, &mut playback, &mut view, &mut hide, &mut camera);
            if let Some(note) = note {
                plan.caption.push(' ');
                plan.caption.push_str(note);
            }
            encode(job, plan, frames);
        }
        Err(refusal) => {
            let r = running.take().expect("running");
            let (job, ..) = end(r, &mut playback, &mut view, &mut hide, &mut camera);
            job.finish(Outcome::Err(refusal));
        }
    }
}

/// One step; true once every frame is in.
#[allow(clippy::too_many_arguments)]
fn step(
    r: &mut Running,
    commands: &mut Commands,
    playback: &mut Playback,
    hide: &mut RemoteHide,
    images: &mut Assets<Image>,
    image: &Handle<Image>,
    camera: &mut CameraParts,
    scene: &Scene,
) -> Result<bool, Refusal> {
    let now = Instant::now();
    if now.duration_since(r.started) > TOTAL_DEADLINE {
        return Err(not_drawn());
    }
    if !r.job.connection.load(Ordering::Acquire) {
        return Err(Refusal::coded(
            K::Refused,
            "disconnected",
            "Capture cancelled.",
        ));
    }
    if scene.session.session.guard(&scene.history) != r.plan.guard {
        return Err(Refusal::coded(
            K::Stale,
            "stale",
            "The document changed during the capture; nothing was sent.",
        ));
    }
    if r.set_tick.is_some_and(|t| playback.tick.0 != t) {
        return Err(Refusal::coded(
            K::Busy,
            "moved",
            "The user moved the playhead during the capture.",
        ));
    }
    let shot = &r.plan.frames[r.index];
    match r.stage {
        Stage::Pose => {
            playback.tick = Tick::new(shot.tick);
            playback.playing = false;
            r.set_tick = Some(shot.tick);
            hide.0 = shot.hide;
            let want = Extent3d {
                width: r.plan.width,
                height: r.plan.height,
                ..default()
            };
            if images
                .get(image)
                .is_some_and(|i| i.texture_descriptor.size != want)
                && let Some(mut img) = images.get_mut(image)
            {
                img.resize(want);
            }
            let shown = shown_from_source(shot.pose.pos, shot.pose.rot, shot.pose.fov);
            *camera.1 = Transform::from_translation(shown.pos).with_rotation(shown.rot);
            if let Projection::Perspective(p) = &mut *camera.2 {
                p.fov = shown.fov;
            }
            camera.0.is_active = true;
            r.shot_started = now;
            r.stage = Stage::Settle(0);
        }
        Stage::Settle(n) => {
            if !scene.settled() {
                r.stage = Stage::Settle(0);
            } else if scene.reading_textures() && now.duration_since(r.started) < TEXTURE_WAIT {
                // Not the frame's fault: its own time starts after this.
                r.shot_started = now;
                r.stage = Stage::Settle(0);
            } else if n < SETTLE_FRAMES {
                r.stage = Stage::Settle(n + 1);
            } else {
                r.plain_map = r.plain_map.or(scene.plain_map());
                *r.slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let slot = r.slot.clone();
                commands.spawn(Screenshot::image(image.clone())).observe(
                    move |ev: On<ScreenshotCaptured>| {
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ev.image.clone());
                    },
                );
                r.stage = Stage::Waiting;
            }
        }
        Stage::Waiting => {
            let got = r.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(img) = got {
                let Some(px) = picture::from_image(&img) else {
                    return Err(Refusal::coded(
                        K::Unsupported,
                        "format",
                        "The picture came back in a format Sightline can't read.",
                    ));
                };
                if picture::is_blank(&px) {
                    return Err(not_drawn());
                }
                r.frames.push(px);
                r.index += 1;
                if r.index == r.plan.frames.len() {
                    return Ok(true);
                }
                r.stage = Stage::Pose;
                return Ok(false);
            }
        }
    }
    if now.duration_since(r.shot_started) > SHOT_DEADLINE {
        return Err(not_drawn());
    }
    Ok(false)
}

fn not_drawn() -> Refusal {
    Refusal::coded(
        K::Busy,
        "not_drawn",
        "Sightline couldn't draw the frame in time (is the window minimised?); nothing was sent.",
    )
}

/// Lay out, encode and answer on a thread of its own: a sheet is up to
/// [`sightline_remote::MAX_PICTURE_PIXELS`]. If the thread can't start or
/// panics, the job is dropped, and the client is told it failed.
fn encode(job: TakenJob, plan: PicturePlan, frames: Vec<Rgba>) {
    let spawned = std::thread::Builder::new()
        .name("sightline-remote-png".into())
        .spawn(move || {
            let outcome = finish(&plan, frames).map_or_else(Outcome::Err, Outcome::Ok);
            job.finish(outcome);
        });
    if spawned.is_err() {
        warn!("add-on picture: couldn't start the encoding thread");
    }
}

/// The reply: one frame, or the frames laid out as a sheet.
fn finish(plan: &PicturePlan, frames: Vec<Rgba>) -> Result<Response, Refusal> {
    let ticks: Vec<f64> = plan.frames.iter().map(|s| s.tick).collect();
    let pic = if plan.frames.len() > 1 {
        picture::sheet(&frames, &ticks)
    } else {
        frames.into_iter().next().ok_or_else(not_drawn)?
    };
    let png = picture::png(&pic)
        .map_err(|_| Refusal::coded(K::Internal, "encode", "The picture couldn't be encoded."))?;
    Ok(Response::Image(Reply {
        png_base64: super::text::base64(&png),
        width: pic.width,
        height: pic.height,
        guard: plan.guard.clone(),
        camera: plan.camera,
        draft: plan.draft,
        ticks,
        caption: plan.caption.clone(),
        fall: plan.fall,
    }))
}

/// Put things back; the job is still to be answered.
fn end(
    r: Running,
    playback: &mut Playback,
    view: &mut PathView,
    hide: &mut RemoteHide,
    camera: &mut CameraParts,
) -> (TakenJob, PicturePlan, Vec<Rgba>) {
    let (back, playing) = r.plan.restore;
    if r.set_tick == Some(playback.tick.0) {
        playback.tick = Tick::new(back);
        playback.playing = playing;
        // What the viewport looks through follows the playhead a frame
        // later, and a key added before that would take the picture's camera.
        (view.pose, view.follow) = r.plan.restore_view;
    }
    hide.0 = None;
    camera.0.is_active = false;
    DRAWING.store(false, Ordering::Relaxed);
    (r.job, r.plan, r.frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_remote::{CameraSpec, Guard};

    fn pose(x: f64) -> sightline_core::CamPose {
        sightline_core::CamPose {
            pos: [x, 0.0, 0.0],
            rot: sightline_core::Quaternion::IDENTITY,
            fov: 90.0,
        }
    }

    fn plan() -> PicturePlan {
        PicturePlan {
            frames: Vec::new(),
            width: 16,
            height: 9,
            hud: None,
            camera: CameraSpec::Free,
            draft: false,
            guard: Guard {
                session: "a".repeat(32),
                revision: 0,
            },
            caption: String::new(),
            fall: None,
            restore: (500.0, true),
            restore_view: (Some(pose(5.0)), true),
        }
    }

    #[test]
    fn a_plain_map_is_explained() {
        let ready = TextureState::Ready(Default::default());
        assert_eq!(plain_map(true, &ready), None);
        assert!(plain_map(false, &ready).unwrap().contains("are off"));
        let state = TextureState::Reading;
        assert!(plain_map(true, &state).unwrap().contains("still loading"));
        // The reason may hold a path, so it stays out.
        let state = TextureState::Failed("C:/somewhere/pak01_dir.vpk not found".into());
        assert!(!plain_map(true, &state).unwrap().contains("somewhere"));
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<MouseWheel>()
            .insert_resource(Assets::<Image>::default())
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Playback>()
            .init_resource::<PathView>()
            .init_resource::<RemoteHide>()
            .add_systems(Startup, setup)
            .add_systems(PreUpdate, interrupt);
        app.update();
        app
    }

    /// Start a picture that has moved the playhead to tick 900.
    fn start(app: &mut App) -> std::sync::mpsc::Receiver<Outcome> {
        let (job, answer) = TakenJob::test();
        let w = app.world_mut();
        w.resource_mut::<Shooter>().start(plan(), job);
        let running = &mut w.resource_mut::<Shooter>().running;
        running.as_mut().unwrap().set_tick = Some(900.0);
        let mut p = w.resource_mut::<Playback>();
        (p.tick, p.playing) = (Tick::new(900.0), false);
        w.resource_mut::<PathView>().pose = Some(pose(9.0));
        w.resource_mut::<RemoteHide>().0 = Some(3);
        answer
    }

    /// A key the user adds is at their own tick with their own camera, not
    /// the picture's: when it is held, tapped within a frame, or a click
    /// that acts as the button comes up.
    #[test]
    fn the_users_input_stops_a_picture_before_it_is_acted_on() {
        type Keys = ButtonInput<KeyCode>;
        type Buttons = ButtonInput<MouseButton>;
        #[derive(Resource, Default)]
        struct Seen(Option<(f64, bool, f64, bool)>);
        let acts: [fn(&mut World); 4] = [
            |w| w.resource_mut::<Keys>().press(KeyCode::KeyK),
            |w| {
                let mut k = w.resource_mut::<Keys>();
                k.press(KeyCode::KeyK);
                k.release(KeyCode::KeyK);
            },
            |w| {
                let mut b = w.resource_mut::<Buttons>();
                b.press(MouseButton::Left);
                b.clear_just_pressed(MouseButton::Left);
                b.release(MouseButton::Left);
            },
            |w| {
                w.write_message(MouseWheel {
                    unit: bevy::input::mouse::MouseScrollUnit::Line,
                    x: 0.0,
                    y: 1.0,
                    window: Entity::PLACEHOLDER,
                    phase: bevy::input::touch::TouchPhase::Moved,
                });
            },
        ];
        for act in acts {
            let mut app = app();
            app.init_resource::<Seen>().add_systems(
                Update,
                |p: Res<Playback>, v: Res<PathView>, mut seen: ResMut<Seen>| {
                    let x = v.pose.map_or(f64::NAN, |p| p.pos[0]);
                    seen.0 = Some((p.tick.0, p.playing, x, v.follow));
                },
            );
            let answer = start(&mut app);
            app.update();
            assert!(
                app.world().resource::<Shooter>().busy(),
                "nobody touched it"
            );
            act(app.world_mut());
            app.update();
            assert_eq!(
                app.world().resource::<Seen>().0,
                Some((500.0, true, 5.0, true))
            );
            assert!(!app.world().resource::<Shooter>().busy());
            assert_eq!(app.world().resource::<RemoteHide>().0, None);
            let Outcome::Err(r) = answer.try_recv().unwrap() else {
                panic!("a stopped picture was answered");
            };
            assert_eq!((r.kind, r.code.as_str()), (K::Busy, "interrupted"));
        }
    }

    #[test]
    fn a_picture_is_encoded_off_the_main_thread_and_answered() {
        let (job, answer) = TakenJob::test();
        encode(job, plan(), Vec::new());
        let got = answer.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(got, Outcome::Err(_)), "no frame, no picture");
    }
}
