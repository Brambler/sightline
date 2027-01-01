//! The free-fly camera. Its state is kept in Source space (inches, Source
//! view angles) and converted to the renderer only through
//! `sightline_core::coords`.
//!
//! Controls: hold the right mouse button in the viewport to look; WASD
//! move, E/Q up/down, Shift faster; the mouse wheel over the viewport
//! changes fly speed. Movement keys are ignored while Ctrl is held, so
//! Ctrl chords (Ctrl+S) don't fly the camera.
//!
//! In path view ([`PathView`]) the viewport shows the active camera path's
//! pose instead, and the free camera stands still until path view ends or the
//! playhead leaves the path. While it does, the 3D viewport is letterboxed to
//! the render window's shape ([`PathView::aspect`], from the project's render
//! width and height; [`RENDER_ASPECT`], 16:9, by default), so the preview
//! frames exactly what the recording will.
//!
//! Player view ([`PathView::watch`]) does the same with a player's eyes: the
//! demo's view angles at the pawn's eye height (research §22.10), letterboxed
//! like path view, so a POV shot can be checked before it is recorded.
//!
//! Glides (UI Phase 4): when the shown view changes because the user asked
//! for it (Free/Path, Frame players, a player in the outliner, Fly camera
//! here, Show me), the viewport camera eases from what it showed to the new
//! view over [`GLIDE_TIME`], and the letterbox eases with it. Only what is
//! drawn moves: `FlyCam`, the playhead and the path's pose are already at
//! their new values, so the preview is exact as soon as the glide ends and
//! renders never see it. The playhead entering or leaving a path's keys is a
//! cut, as it is in the recording. Reduce motion turns glides off.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraOutputMode, Viewport};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::light::cluster::{ClusterConfig, GlobalClusterSettings};
use bevy::prelude::*;
use bevy::render::render_resource::BlendState;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use bevy_egui::input::{EguiWantsInput, egui_wants_any_keyboard_input};
use bevy_egui::{EguiGlobalSettings, PrimaryEguiContext};
use sightline_core::coords::{self, source_forward};
use sightline_core::{CamPose, QEulerAngles, Quaternion};
use sightline_hlae::{WINDOW_HEIGHT, WINDOW_WIDTH};

use crate::bindings::Bindings;
use crate::demo::DemoTimeline;
use crate::playback::Playback;

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ViewportRect>()
            .init_resource::<Looking>()
            .init_resource::<PathView>()
            .init_resource::<Glide>()
            .add_systems(Startup, spawn_cameras)
            .register_required_components_with::<Camera3d, _>(|| ClusterConfig::Single)
            .add_systems(PreUpdate, no_light_grid)
            .add_systems(
                Update,
                (
                    frame_new_demo
                        .run_if(resource_exists_and_changed::<DemoTimeline>)
                        .after(crate::playback::reset_on_new_demo),
                    mouse_look,
                    fly.run_if(not(egui_wants_any_keyboard_input))
                        .run_if(free_camera_shown),
                    scroll_speed.run_if(free_camera_shown),
                    apply_transform,
                    apply_viewport,
                )
                    .chain(),
            );
    }
}

/// Default Source FOV (degrees) for the free camera.
pub const DEFAULT_FOV: f64 = 90.0;
/// Fly speed in inches per second.
pub const DEFAULT_SPEED: f64 = 400.0;
pub const MIN_SPEED: f64 = 25.0;
pub const MAX_SPEED: f64 = 10_000.0;
/// Multiplier per wheel notch.
pub const SPEED_STEP: f64 = 1.2;
/// Multiplier while the fast key is held.
pub const FAST: f64 = 4.0;
/// Degrees per pixel of mouse motion.
pub const LOOK_DEG_PER_PX: f64 = 0.15;
pub const PITCH_LIMIT: f64 = 89.0;

/// Free-camera state in Source space.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct FlyCam {
    pub pos: [f64; 3],
    pub pitch: f64,
    pub yaw: f64,
    pub fov: f64,
    pub speed: f64,
}

impl Default for FlyCam {
    fn default() -> Self {
        Self {
            pos: [0.0, 0.0, 512.0],
            pitch: 45.0,
            yaw: 0.0,
            fov: DEFAULT_FOV,
            speed: DEFAULT_SPEED,
        }
    }
}

impl FlyCam {
    pub fn angles(&self) -> QEulerAngles {
        QEulerAngles::new(self.pitch, self.yaw, 0.0)
    }
}

/// The 3D viewport camera (not the egui overlay camera).
#[derive(Component)]
pub struct ViewportCamera;

/// The viewport area left between the egui panels, in logical pixels.
/// Written by the UI each frame.
#[derive(Resource, Default, Clone, Copy, Debug)]
pub struct ViewportRect {
    pub min: Vec2,
    pub max: Vec2,
    pub covered: bool,
}

impl ViewportRect {
    pub fn contains(&self, p: Vec2) -> bool {
        !self.covered
            && p.x >= self.min.x
            && p.y >= self.min.y
            && p.x < self.max.x
            && p.y < self.max.y
    }
}

#[derive(Resource, Default)]
struct Looking(bool);

/// Free, path or player view. Written by the editor each frame before
/// [`apply_transform`].
#[derive(Resource, Default, Clone, Debug, PartialEq)]
pub struct PathView {
    /// The user asked for the path camera.
    pub wanted: bool,
    /// Player view: the timeline index of the player whose eyes the
    /// viewport looks through. Takes precedence over `wanted`.
    pub watch: Option<u16>,
    /// The pose the viewport shows instead of the free camera: the active
    /// path's at the playback tick in path view, the watched player's eyes
    /// in player view. `None` when that has no pose there (or in free view).
    pub pose: Option<CamPose>,
    /// Width / height of the CS2 window the project renders in; 0 means
    /// [`RENDER_ASPECT`].
    pub aspect: f32,
    /// How the viewport gets to the next view; [`apply_transform`] resets it
    /// to [`CameraMove::Auto`].
    pub next: CameraMove,
    /// Player view shows the selected follow shot's camera (behind the
    /// player), not their eyes, so their body stays drawn.
    pub follow: bool,
}

/// How the viewport camera moves to a changed view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraMove {
    /// Glide if `wanted` or `watch` changed (Free/Path/Player, another
    /// player), else follow at once.
    #[default]
    Auto,
    /// Glide: the free camera was moved for the user (Frame players, a
    /// player in the outliner, Fly camera here).
    Glide,
    /// Cut, even if `wanted` changed (a project's saved view put back).
    Cut,
}

/// What the viewport looks through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Free,
    Path,
    Player,
}

impl PathView {
    pub fn mode(&self) -> ViewMode {
        match (self.watch, self.wanted) {
            (Some(_), _) => ViewMode::Player,
            (None, true) => ViewMode::Path,
            (None, false) => ViewMode::Free,
        }
    }

    /// Switch to free or path view (player view needs a player:
    /// [`Self::watch_player`]).
    pub fn set_path(&mut self, path: bool) {
        self.watch = None;
        self.wanted = path;
    }

    /// Look through `player`'s eyes.
    pub fn watch_player(&mut self, player: u16) {
        self.watch = Some(player);
        self.wanted = false;
    }

    /// The player the viewport is looking out of, whose own body and view
    /// arrow are hidden so they don't block the view (not a follow camera,
    /// which looks at them).
    pub fn inside_player(&self) -> Option<u16> {
        self.watch.filter(|_| self.pose.is_some() && !self.follow)
    }

    /// Suppress the shared aim arrow at the viewport or inset lens. Bodies
    /// are filtered separately for each camera by its render layers.
    pub fn hidden_player(&self, eyes: Option<u16>) -> Option<u16> {
        self.inside_player().or(eyes)
    }

    /// The shape the path camera is framed to.
    pub fn frame_aspect(&self) -> f32 {
        if self.aspect > 0.0 {
            self.aspect
        } else {
            RENDER_ASPECT
        }
    }
}

fn free_camera_shown(view: Res<PathView>, viewport: Res<ViewportRect>) -> bool {
    !viewport.covered && view.pose.is_none()
}

/// Apply mouse motion (pixels; +y is down) to view angles. Moving right
/// turns right (yaw decreases: positive yaw is left), moving down looks down
/// (positive pitch is down). Yaw wraps into (-180, 180].
pub fn look(pitch: f64, yaw: f64, dx: f64, dy: f64) -> (f64, f64) {
    let pitch = (pitch + dy * LOOK_DEG_PER_PX).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    let mut yaw = (yaw - dx * LOOK_DEG_PER_PX) % 360.0;
    if yaw > 180.0 {
        yaw -= 360.0;
    } else if yaw <= -180.0 {
        yaw += 360.0;
    }
    (pitch, yaw)
}

/// Movement direction in Source space for (forward, right, up) inputs in
/// -1..=1. Forward follows the view (including pitch); right is level; up
/// is world up. Not normalised to unit length when nothing is pressed.
pub fn fly_dir(angles: QEulerAngles, fwd: f64, right: f64, up: f64) -> [f64; 3] {
    let f = source_forward(angles);
    let (sy, cy) = angles.yaw.to_radians().sin_cos();
    // Source +y is left, so right is the yaw-rotated -y.
    let r = [sy, -cy, 0.0];
    let d = [
        f[0] * fwd + r[0] * right,
        f[1] * fwd + r[1] * right,
        f[2] * fwd + up,
    ];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 1e-12 {
        [0.0; 3]
    } else {
        d.map(|c| c / len)
    }
}

/// Bevy sorts point and spot lights into a grid for every camera, on the GPU
/// and every frame, also when a scene has none, as Sightline's. One cell each
/// is enough, and costs next to nothing.
fn no_light_grid(settings: Option<ResMut<GlobalClusterSettings>>) {
    if let Some(mut s) = settings
        && s.gpu_clustering.is_some()
    {
        s.gpu_clustering = None;
    }
}

fn spawn_cameras(mut commands: Commands, mut egui_settings: ResMut<EguiGlobalSettings>) {
    // The egui context goes on its own overlay camera so the 3D camera's
    // viewport can shrink to the space between the panels.
    egui_settings.auto_create_primary_context = false;
    let cam = FlyCam::default();
    commands.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection {
            fov: coords::source_fov_to_vertical(cam.fov) as f32,
            near: 0.02,
            far: 2_000.0,
            ..default()
        }),
        cam,
        ViewportCamera,
        // The scene (layer 0) and the editing gizmos.
        RenderLayers::from_layers(&[0, EDIT_LAYER]),
    ));
    commands.spawn((
        PrimaryEguiContext,
        Camera2d,
        // egui smooths its own edges. With the 3D camera's setting, the
        // picture under it would be copied into this camera's first.
        Msaa::Off,
        RenderLayers::none(),
        Camera {
            order: 1,
            output_mode: CameraOutputMode::Write {
                blend_state: Some(BlendState::ALPHA_BLENDING),
                clear_color: ClearColorConfig::None,
            },
            clear_color: ClearColorConfig::Custom(Color::NONE),
            ..default()
        },
    ));
}

/// Put the camera above the players at the start of a newly loaded demo.
pub fn frame_new_demo(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    mut cam: Single<&mut FlyCam>,
) {
    frame_players(&demo.0, playback.tick, &mut cam);
}

/// Put the camera above the living players (all players if none is alive)
/// at `tick` (View > Frame all players).
pub fn frame_players(tl: &sightline_demo::Timeline, tick: sightline_core::Tick, cam: &mut FlyCam) {
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    let alive: Vec<[f64; 3]> = poses.iter().filter(|p| p.alive).map(|p| p.pos).collect();
    let points = if alive.is_empty() {
        poses.iter().map(|p| p.pos).collect()
    } else {
        alive
    };
    if let Some((pos, angles)) = overview(&points, cam.fov) {
        cam.pos = pos;
        cam.pitch = angles.pitch;
        cam.yaw = angles.yaw;
    }
}

/// Put the camera above one point (Source units), as the overview would
/// frame a lone player (clicking a player in the outliner).
pub fn frame_point(pos: [f64; 3], cam: &mut FlyCam) {
    if let Some((pos, angles)) = overview(&[pos], cam.fov) {
        cam.pos = pos;
        cam.pitch = angles.pitch;
        cam.yaw = angles.yaw;
    }
}

/// Pitch of the overview shot that frames a newly opened demo.
const OVERVIEW_PITCH: f64 = 55.0;
/// Smallest radius the overview frames, so one player isn't filling the view.
const OVERVIEW_MIN_RADIUS: f64 = 400.0;

/// A camera looking down at `OVERVIEW_PITCH` that keeps every point (Source
/// units) in view with a Source FOV of `fov` degrees. The sphere around the
/// points' bounding box must fit the vertical half-angle, the narrower one for
/// a landscape view.
fn overview(points: &[[f64; 3]], fov: f64) -> Option<([f64; 3], QEulerAngles)> {
    let first = *points.first()?;
    let (mut lo, mut hi) = (first, first);
    for p in points {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let c: [f64; 3] = std::array::from_fn(|i| (lo[i] + hi[i]) / 2.0);
    let r = points
        .iter()
        .map(|p| (0..3).map(|i| (p[i] - c[i]).powi(2)).sum::<f64>().sqrt())
        .fold(OVERVIEW_MIN_RADIUS, f64::max);
    let half = coords::source_fov_to_vertical(fov) / 2.0;
    let dist = r / half.sin() * 1.05;
    let angles = QEulerAngles::new(OVERVIEW_PITCH, 0.0, 0.0);
    let f = source_forward(angles);
    Some((std::array::from_fn(|i| c[i] - f[i] * dist), angles))
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn mouse_look(
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    egui: Res<EguiWantsInput>,
    viewport: Res<ViewportRect>,
    view: Res<PathView>,
    mut looking: ResMut<Looking>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut cam: Single<&mut FlyCam>,
) {
    let (window, mut cursor) = window.into_inner();
    if buttons.just_pressed(MouseButton::Right)
        && view.pose.is_none()
        && !egui.is_using_pointer()
        && window
            .cursor_position()
            .is_some_and(|p| viewport.contains(p))
    {
        looking.0 = true;
        cursor.grab_mode = CursorGrabMode::Locked;
        cursor.visible = false;
    }
    if looking.0 && !buttons.pressed(MouseButton::Right) {
        looking.0 = false;
        cursor.grab_mode = CursorGrabMode::None;
        cursor.visible = true;
    }
    if looking.0 && view.pose.is_none() {
        let d = motion.delta;
        let (pitch, yaw) = look(cam.pitch, cam.yaw, f64::from(d.x), f64::from(d.y));
        cam.pitch = pitch;
        cam.yaw = yaw;
    }
}

fn fly(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<Bindings>,
    mut cam: Single<&mut FlyCam>,
) {
    if keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
        return;
    }
    let m = &bindings.movement;
    let axis = |pos: KeyCode, neg: KeyCode| {
        f64::from(u8::from(keys.pressed(pos))) - f64::from(u8::from(keys.pressed(neg)))
    };
    let dir = fly_dir(
        cam.angles(),
        axis(m.forward, m.back),
        axis(m.right, m.left),
        axis(m.up, m.down),
    );
    let fast = if keys.pressed(m.fast) { FAST } else { 1.0 };
    let step = cam.speed * fast * time.delta_secs_f64();
    for (p, d) in cam.pos.iter_mut().zip(dir) {
        *p += d * step;
    }
}

fn scroll_speed(
    scroll: Res<AccumulatedMouseScroll>,
    viewport: Res<ViewportRect>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut cam: Single<&mut FlyCam>,
) {
    if scroll.delta.y == 0.0
        || !window
            .cursor_position()
            .is_some_and(|p| viewport.contains(p))
    {
        return;
    }
    let notches = match scroll.unit {
        MouseScrollUnit::Line => f64::from(scroll.delta.y),
        MouseScrollUnit::Pixel => f64::from(scroll.delta.y) / 100.0,
    };
    cam.speed = (cam.speed * SPEED_STEP.powf(notches)).clamp(MIN_SPEED, MAX_SPEED);
}

/// How long a camera glide lasts, in seconds (proposal: 120-250 ms).
pub const GLIDE_TIME: f64 = 0.25;

/// What the viewport camera showed, in renderer space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub pos: Vec3,
    pub rot: Quat,
    /// Vertical FOV, radians.
    pub fov: f32,
}

/// A Source camera (position, rotation, horizontal FOV in degrees) as the
/// renderer shows it, through `coords` only. The viewport camera and the key
/// preview (`key_preview`) both use this, so the preview frames exactly what
/// the path camera shows at the key.
pub fn shown_from_source(pos: [f64; 3], rot: Quaternion, fov: f64) -> Shown {
    let [x, y, z] = coords::source_to_world(pos);
    let r = coords::source_camera_to_world(rot);
    Shown {
        pos: Vec3::new(x as f32, y as f32, z as f32),
        rot: Quat::from_xyzw(r.x as f32, r.y as f32, r.z as f32, r.w as f32).normalize(),
        fov: coords::source_fov_to_vertical(fov) as f32,
    }
}

/// Render layer of the editing gizmos (camera paths, the key gizmo): the
/// viewport camera draws it, the key preview doesn't.
pub const EDIT_LAYER: usize = 1;

/// A glide in progress (on-screen only; see the module docs).
#[derive(Resource, Default, Debug)]
pub struct Glide {
    /// Where the glide started, and the letterbox amount then.
    from: Option<(Shown, f32)>,
    /// When it started (real time, seconds).
    start: f64,
    /// Eased progress this frame, while gliding.
    eased: Option<f32>,
    /// What was shown last frame.
    shown: Option<Shown>,
    /// The letterbox amount shown last frame: 0 full viewport, 1 framed.
    letterbox: f32,
    /// `PathView::wanted` and `watch` last frame.
    wanted: bool,
    watch: Option<u16>,
}

impl Glide {
    /// Whether a glide is under way (it needs a frame each refresh).
    pub fn active(&self) -> bool {
        self.from.is_some()
    }
}

/// Cubic ease in and out, `t` in 0..=1.
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Linear progress `elapsed / duration`, or `None` once it is over.
pub fn progress(elapsed: f64, duration: f64) -> Option<f32> {
    (duration > 0.0 && elapsed < duration).then(|| (elapsed.max(0.0) / duration) as f32)
}

/// `a` blended towards `b` by `t`: position and FOV lerped, rotation slerped.
pub fn blend(a: Shown, b: Shown, t: f32) -> Shown {
    Shown {
        pos: a.pos.lerp(b.pos, t),
        rot: a.rot.slerp(b.rot, t).normalize(),
        fov: a.fov + (b.fov - a.fov) * t,
    }
}

/// Place the viewport camera: the path pose in path view, else the free
/// camera, gliding there when the view changed at the user's request.
pub fn apply_transform(
    mut view: ResMut<PathView>,
    time: Res<Time<Real>>,
    user: Option<Res<crate::settings::UserSettingsFile>>,
    mut glide: ResMut<Glide>,
    mut q: Single<(&FlyCam, &mut Transform, &mut Projection)>,
) {
    let (cam, transform, projection) = &mut *q;
    let (pos, rot, fov) = match &view.pose {
        Some(p) => (p.pos, p.rot, p.fov),
        None => (cam.pos, Quaternion::from_euler(cam.angles()), cam.fov),
    };
    let target = shown_from_source(pos, rot, fov);

    let next = match view.next {
        CameraMove::Auto if view.wanted != glide.wanted || view.watch != glide.watch => {
            CameraMove::Glide
        }
        next => next,
    };
    if view.next != CameraMove::Auto {
        view.bypass_change_detection().next = CameraMove::Auto;
    }
    glide.wanted = view.wanted;
    glide.watch = view.watch;
    let now = time.elapsed_secs_f64();
    let motion = user.is_none_or(|u| !u.settings.reduce_motion);
    match next {
        CameraMove::Glide if motion => {
            if let Some(shown) = glide.shown {
                glide.from = Some((shown, glide.letterbox));
                glide.start = now;
            }
        }
        CameraMove::Glide | CameraMove::Cut => glide.from = None,
        CameraMove::Auto => {}
    }
    glide.eased = glide
        .from
        .and_then(|_| progress(now - glide.start, GLIDE_TIME))
        .map(ease_in_out);
    let shown = match (glide.from, glide.eased) {
        (Some((from, _)), Some(t)) => blend(from, target, t),
        _ => {
            glide.from = None;
            target
        }
    };
    glide.shown = Some(shown);

    **transform = Transform {
        translation: shown.pos,
        rotation: shown.rot,
        scale: Vec3::ONE,
    };
    if let Projection::Perspective(p) = &mut **projection {
        p.fov = shown.fov;
    }
}

/// Width / height of CS2's default render window (`Cs2CommandLine`:
/// `-sw -w 1920 -h 1080`). A project's render settings can choose another
/// size; the path camera is framed to that ([`PathView::frame_aspect`]).
pub const RENDER_ASPECT: f32 = WINDOW_WIDTH as f32 / WINDOW_HEIGHT as f32;

/// The largest `aspect` (width / height) rectangle centred in the one at
/// `min` of `size`: its top left and size.
pub fn letterbox(min: Vec2, size: Vec2, aspect: f32) -> (Vec2, Vec2) {
    if size.x <= 0.0 || size.y <= 0.0 || aspect <= 0.0 {
        return (min, size);
    }
    let fit = if size.x / size.y > aspect {
        Vec2::new(size.y * aspect, size.y)
    } else {
        Vec2::new(size.x, size.x / aspect)
    };
    (min + (size - fit) / 2.0, fit)
}

/// Fit the 3D camera to the viewport rect; in path view, to the render
/// window's frame inside it.
/// During a glide the frame eases between the two.
fn apply_viewport(
    rect: Res<ViewportRect>,
    view: Res<PathView>,
    mut glide: ResMut<Glide>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut camera: Single<&mut Camera, With<ViewportCamera>>,
) {
    let scale = window.scale_factor();
    let full = UVec2::new(window.physical_width(), window.physical_height());
    let (lo, hi) = (rect.min * scale, rect.max * scale);
    let target = if view.pose.is_some() { 1.0 } else { 0.0 };
    let amount = match (glide.from, glide.eased) {
        (Some((_, from)), Some(t)) => from + (target - from) * t,
        _ => target,
    };
    glide.letterbox = amount;
    let (m, s) = letterbox(lo, hi - lo, view.frame_aspect());
    let (lo, hi) = (lo.lerp(m, amount), hi.lerp(m + s, amount));
    let min = lo.round().as_uvec2().min(full);
    let max = hi.round().as_uvec2().min(full);
    let size = max.saturating_sub(min);
    camera.viewport = (size.x > 0 && size.y > 0).then(|| Viewport {
        physical_position: min,
        physical_size: size,
        ..default()
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12)
    }

    #[test]
    fn glide_eases_from_start_to_end() {
        assert_eq!(ease_in_out(0.0), 0.0);
        assert_eq!(ease_in_out(1.0), 1.0);
        assert!((ease_in_out(0.5) - 0.5).abs() < 1e-6);
        assert!(ease_in_out(0.1) < 0.1 && ease_in_out(0.9) > 0.9);
        assert_eq!(progress(0.0, GLIDE_TIME), Some(0.0));
        assert!((progress(GLIDE_TIME / 2.0, GLIDE_TIME).unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(progress(GLIDE_TIME, GLIDE_TIME), None);
        assert_eq!(progress(0.0, 0.0), None, "no duration means no glide");
    }

    #[test]
    fn blend_moves_turns_and_zooms() {
        let a = Shown {
            pos: Vec3::ZERO,
            rot: Quat::IDENTITY,
            fov: 1.0,
        };
        let b = Shown {
            pos: Vec3::new(10.0, 0.0, -4.0),
            rot: Quat::from_rotation_y(1.0),
            fov: 0.5,
        };
        assert_eq!(blend(a, b, 0.0), a);
        let end = blend(a, b, 1.0);
        assert!(end.pos.abs_diff_eq(b.pos, 1e-5) && end.rot.abs_diff_eq(b.rot, 1e-5));
        let mid = blend(a, b, 0.5);
        assert!(mid.pos.abs_diff_eq(Vec3::new(5.0, 0.0, -2.0), 1e-5));
        assert!(mid.rot.abs_diff_eq(Quat::from_rotation_y(0.5), 1e-5));
        assert!((mid.fov - 0.75).abs() < 1e-6);
    }

    #[test]
    fn letterbox_fits_and_centres() {
        // Wider than 16:9: bars left and right.
        let (min, size) = letterbox(Vec2::new(10.0, 20.0), Vec2::new(2000.0, 900.0), 16.0 / 9.0);
        assert_eq!(size, Vec2::new(1600.0, 900.0));
        assert_eq!(min, Vec2::new(210.0, 20.0));
        // Taller: bars top and bottom.
        let (min, size) = letterbox(Vec2::ZERO, Vec2::new(1600.0, 1000.0), 16.0 / 9.0);
        assert_eq!(size, Vec2::new(1600.0, 900.0));
        assert_eq!(min, Vec2::new(0.0, 50.0));
        assert!((RENDER_ASPECT - 16.0 / 9.0).abs() < 1e-6);
    }

    #[test]
    fn mouse_right_turns_right_and_down_looks_down() {
        let (pitch, yaw) = look(0.0, 0.0, 100.0, 100.0);
        assert!(yaw < 0.0, "right turn lowers yaw");
        assert!(pitch > 0.0, "positive pitch looks down");
        assert_eq!(look(0.0, 0.0, 0.0, 10_000.0).0, PITCH_LIMIT);
        let (_, wrapped) = look(0.0, 179.0, -20.0, 0.0);
        assert!((wrapped - -178.0).abs() < 1e-9);
    }

    #[test]
    fn overview_keeps_every_point_in_view() {
        assert!(overview(&[], 90.0).is_none());
        let pts = [
            [-1500.0, 200.0, 0.0],
            [900.0, -2400.0, 160.0],
            [300.0, 1800.0, -90.0],
        ];
        for fov in [60.0, 90.0, 110.0] {
            let (pos, angles) = overview(&pts, fov).unwrap();
            let fwd = source_forward(angles);
            let half = coords::source_fov_to_vertical(fov) / 2.0;
            for p in pts {
                let d: [f64; 3] = std::array::from_fn(|i| p[i] - pos[i]);
                let len = d.iter().map(|x| x * x).sum::<f64>().sqrt();
                let cos = d.iter().zip(fwd).map(|(a, b)| a * b).sum::<f64>() / len;
                assert!(cos.acos() < half, "{p:?} outside the view at fov {fov}");
            }
        }
    }

    #[test]
    fn movement_axes() {
        let level = QEulerAngles::new(0.0, 0.0, 0.0);
        assert!(close(fly_dir(level, 1.0, 0.0, 0.0), [1.0, 0.0, 0.0]));
        assert!(close(fly_dir(level, 0.0, 1.0, 0.0), [0.0, -1.0, 0.0]));
        assert!(close(fly_dir(level, 0.0, 0.0, 1.0), [0.0, 0.0, 1.0]));
        let left90 = QEulerAngles::new(0.0, 90.0, 0.0);
        assert!(close(fly_dir(left90, 1.0, 0.0, 0.0), [0.0, 1.0, 0.0]));
        assert!(close(fly_dir(left90, 0.0, 1.0, 0.0), [1.0, 0.0, 0.0]));
        let down = QEulerAngles::new(90.0, 0.0, 0.0);
        assert!(close(fly_dir(down, 1.0, 0.0, 0.0), [0.0, 0.0, -1.0]));
        assert_eq!(fly_dir(level, 0.0, 0.0, 0.0), [0.0; 3]);
    }

    #[test]
    fn view_modes() {
        let mut view = PathView::default();
        assert_eq!(view.mode(), ViewMode::Free);
        view.set_path(true);
        assert_eq!(view.mode(), ViewMode::Path);
        view.watch_player(3);
        assert_eq!((view.mode(), view.wanted), (ViewMode::Player, false));
        // Not inside the player until their pose is showing.
        assert_eq!(view.inside_player(), None);
        view.pose = Some(sightline_core::CamPose {
            pos: [0.0; 3],
            rot: sightline_core::Quaternion::from_euler(Default::default()),
            fov: 90.0,
        });
        assert_eq!(view.inside_player(), Some(3));
        view.set_path(false);
        assert_eq!((view.mode(), view.watch), (ViewMode::Free, None));
    }
}
