//! The key preview: with a key selected and the free camera showing, a
//! small picture-in-picture in the viewport's bottom-left corner shows what
//! the camera sees from that key, framed to the render's aspect
//! (`PathView::frame_aspect`). It follows the key live while it is dragged
//! or turned, so a key can be aimed without switching to the path camera.
//!
//! A second 3D camera ([`KeyPreviewCamera`], order -1) renders into an image
//! that egui shows as a texture (bevy_egui's `EguiUserTextures`). It draws
//! render layer 0 only, so the editing gizmos (paths, the key gizmo, on
//! `camera::EDIT_LAYER`) stay out of the shot; the scene's own markers
//! (grenade trails, player arrows) show in both. Its pose comes from
//! `camera::shown_from_source`, the same conversion the path camera uses.
//! The scene is the playhead's: if the playhead isn't on the key's tick the
//! players are where they are at the playhead, and the panel says so.
//!
//! With a POV shot selected instead (and the free camera showing), it looks
//! through the shot's player's eyes at the playhead (`editor::eye_pose`,
//! research §22.10), so a shot can be checked without leaving the free view.
//! That player's body and view arrow are hidden while it shows
//! ([`KeyPreview::eyes`]), as in Player view, or their arms fill the frame.
//! A follow shot shows its camera behind the player instead
//! (`editor::shot_pose`), with their body drawn.
//!
//! While playback runs, or with no key or shot selected, it shows the
//! active path's camera at the playhead ([`Subject::Path`]), so Play in
//! the free view plays the path here and in the Pop out. Outside the path
//! (with `hold` off) it says so and offers Go to start.
//!
//! The camera is off (`is_active = false`) whenever the preview isn't
//! showing, so it costs nothing then. Hide tucks it into a small button.

use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};
use bevy_egui::{EguiTextureHandle, EguiUserTextures, egui};
use sightline_core::visuals::TakeKind;
use sightline_core::{CamPose, CameraKey, Tick, TickRate};
use sightline_demo::Timeline;

use crate::bodies::DemoBodies;
use crate::camera::{PathView, shown_from_source};
use crate::demo::DemoTimeline;
use crate::editor::{self, Selection};
use crate::playback::Playback;
use crate::project::Document;
use crate::theme;

/// The preview's width on screen, egui points.
pub const PREVIEW_WIDTH: f32 = 320.0;

pub struct KeyPreviewPlugin;

impl Plugin for KeyPreviewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_preview)
            .add_systems(
                Update,
                (popup_window, update_preview)
                    .chain()
                    .after(crate::camera::apply_transform),
            )
            .add_systems(PopupPass, popup_frame);
    }
}

/// Marks the preview's camera.
#[derive(Component)]
pub struct KeyPreviewCamera;

/// The preview's image and its state.
#[derive(Resource)]
pub struct KeyPreview {
    pub image: Handle<Image>,
    pub texture: egui::TextureId,
    /// The image's size now, pixels.
    pub size: UVec2,
    /// The size the panel asked for last frame, pixels (0 until it's drawn).
    pub want: UVec2,
    /// Session-only size in logical points. None docks at the default corner
    /// until the first move or resize. egui remembers the floating position.
    width: Option<f32>,
    detached: bool,
    popup: Option<(Entity, Entity)>,
    /// Tucked away with Hide.
    pub hidden: bool,
    /// The player the preview is looking out of (a POV shot's), whose body
    /// the scene hides.
    pub eyes: Option<u16>,
    /// The wall check's fix under the mouse: the preview shows its camera
    /// instead of the key's (`wall_check`, which sets and clears it).
    pub fix: Option<FixPreview>,
    /// What `update_preview` found to look through this frame (the panels
    /// draw from it, so their picture and words agree).
    pub subject: Option<Subject>,
}

#[cfg(test)]
impl KeyPreview {
    /// One without a picture.
    pub(crate) fn for_tests() -> Self {
        Self {
            image: Handle::default(),
            texture: egui::TextureId::User(0),
            size: UVec2::splat(16),
            want: UVec2::ZERO,
            width: None,
            detached: false,
            popup: None,
            hidden: false,
            eyes: None,
            fix: None,
            subject: None,
        }
    }
}

/// What the wall check's hovered fix shows in the preview.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FixPreview {
    /// The fixed path's camera at the spot the check found worst.
    pub pose: CamPose,
    pub tick: Tick,
    pub label: &'static str,
}

/// The image size for a preview `width` points wide at `aspect` (width /
/// height) on a screen with `ppp` pixels per point. At least 16x16.
pub fn image_size(width: f32, aspect: f32, ppp: f32) -> UVec2 {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        crate::camera::RENDER_ASPECT
    };
    let w = (width * ppp).round().max(16.0);
    let h = (w / aspect).round().max(16.0);
    UVec2::new(w as u32, h as u32)
}

/// The selected key on the active path, if any.
pub fn selected_key(doc: &Document, sel: &Selection) -> Option<(usize, CameraKey)> {
    let k = sel.key?;
    let key = *doc.paths.get(sel.path)?.keys().get(k)?;
    Some((k, key))
}

/// What the preview looks through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Subject {
    /// The selected key on the active path.
    Key { index: usize, key: CameraKey },
    /// The selected POV shot's player at the playhead; `pose` is `None`
    /// while they aren't alive (or aren't in this demo).
    Shot {
        index: usize,
        player: Option<u16>,
        pose: Option<CamPose>,
    },
    /// The active path's camera at the playhead (`index` into the paths).
    /// `pose` is `None` outside the path (with `hold` off) or while it has
    /// too few keys, `needs` (have, need) then.
    Path {
        index: usize,
        pose: Option<CamPose>,
        needs: Option<(usize, usize)>,
    },
}

impl Subject {
    /// The camera pose to show, if there is one.
    pub fn pose(&self) -> Option<CamPose> {
        match *self {
            Subject::Key { key, .. } => Some(CamPose {
                pos: key.pos,
                rot: key.rot,
                fov: key.fov,
            }),
            Subject::Shot { pose, .. } | Subject::Path { pose, .. } => pose,
        }
    }
}

/// The selected POV shot's camera at `tick`; else, while paused, the
/// selected key; else the active path's camera at `tick`, so Play in the
/// free view plays the path in the preview. `shot_pose` poses a shot as
/// its player (`editor::shot_pose_with`: shared follow aims, and a follow
/// shot that stays on the body after the death, from the captured bodies).
pub fn subject(
    doc: &Document,
    sel: &Selection,
    tl: &Timeline,
    tick: Tick,
    playing: bool,
    shot_pose: impl FnOnce(&sightline_core::PovShot, u16) -> Option<CamPose>,
) -> Option<Subject> {
    if let Some(index) = sel.shot
        && let Some(shot) = doc.shots.get(index)
    {
        let player = editor::player_index(tl, shot.player);
        let pose = player.and_then(|player| shot_pose(shot, player));
        return Some(Subject::Shot {
            index,
            player,
            pose,
        });
    }
    if !playing && let Some((index, key)) = selected_key(doc, sel) {
        return Some(Subject::Key { index, key });
    }
    let path = doc.paths.get(sel.path).filter(|p| !p.keys().is_empty())?;
    if !path.can_eval() {
        return Some(Subject::Path {
            index: sel.path,
            pose: None,
            needs: Some((path.keys().len(), editor::keys_needed(path))),
        });
    }
    let pose = path
        .evaluator(tl.tick_rate())
        .and_then(|e| e.eval_tick(tick));
    Some(Subject::Path {
        index: sel.path,
        pose,
        needs: None,
    })
}

pub(crate) fn blank_image(size: UVec2) -> Image {
    let extent = Extent3d {
        width: size.x,
        height: size.y,
        ..default()
    };
    let mut image = Image {
        texture_descriptor: TextureDescriptor {
            label: Some("key preview"),
            size: extent,
            dimension: TextureDimension::D2,
            format: TextureFormat::Bgra8UnormSrgb,
            mip_level_count: 1,
            sample_count: 1,
            usage: TextureUsages::TEXTURE_BINDING
                | TextureUsages::COPY_DST
                | TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        },
        ..default()
    };
    image.resize(extent);
    image
}

fn spawn_preview(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut textures: ResMut<EguiUserTextures>,
) {
    let size = UVec2::new(16, 16);
    let image = images.add(blank_image(size));
    let texture = textures.add_image(EguiTextureHandle::Strong(image.clone()));
    commands.spawn((
        Camera3d::default(),
        Camera {
            // Before the viewport camera, which draws over the window.
            order: -1,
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
        KeyPreviewCamera,
    ));
    commands.insert_resource(KeyPreview {
        image,
        texture,
        size,
        want: UVec2::ZERO,
        width: None,
        detached: false,
        popup: None,
        hidden: false,
        eyes: None,
        fix: None,
        subject: None,
    });
}

#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct PopupPass;
#[derive(Component)]
struct PopupCamera;

fn popup_window(
    mut commands: Commands,
    mut preview: ResMut<KeyPreview>,
    mut close: MessageReader<bevy::window::WindowCloseRequested>,
    windows: Query<(), With<Window>>,
    demo: Option<Res<DemoTimeline>>,
) {
    use bevy::window::{WindowRef, WindowResolution};
    if let Some((window, camera)) = preview.popup {
        if !preview.detached
            || close.read().any(|e| e.window == window)
            || !windows.contains(window)
            || demo.as_ref().is_none_or(|d| d.is_changed())
        {
            commands.entity(camera).try_despawn();
            commands.entity(window).try_despawn();
            preview.popup = None;
            preview.detached = false;
            preview.width = None;
            preview.hidden = false;
            preview.want = UVec2::ZERO;
        }
    } else if preview.detached {
        let window = commands
            .spawn(Window {
                title: "Sightline · Camera preview".into(),
                resolution: WindowResolution::new(768, 432),
                ..default()
            })
            .id();
        let camera = commands
            .spawn((
                Camera2d,
                PopupCamera,
                RenderLayers::none(),
                RenderTarget::Window(WindowRef::Entity(window)),
                bevy_egui::EguiSchedule::new(PopupPass),
            ))
            .id();
        preview.popup = Some((window, camera));
    }
}

/// The same GPU texture is visible in exactly one window, never copied to RAM.
#[allow(clippy::too_many_arguments)]
fn popup_frame(
    mut context: Single<&mut bevy_egui::EguiContext, With<PopupCamera>>,
    mut preview: ResMut<KeyPreview>,
    view: Res<PathView>,
    camera: Single<&Camera, With<KeyPreviewCamera>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    demo: Option<Res<DemoTimeline>>,
    playback: Res<Playback>,
    scene: Res<crate::scene::SceneView>,
) {
    let ctx = context.get_mut();
    let bounds = ctx.viewport_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(bounds, 0, theme::egui_rgb(theme::S0));
    let aspect = view.frame_aspect();
    let width = bounds.width().min(bounds.height() * aspect);
    let ppp = ctx.pixels_per_point();
    let limit = 2048.0 * aspect.min(1.0);
    preview.want = image_size((width * ppp).min(limit), aspect, 1.0);
    if !camera.is_active {
        let text = match preview.subject {
            _ if view.pose.is_some() => "Shows in Free view",
            Some(Subject::Shot { pose: None, .. }) => "Not alive at the playhead",
            Some(Subject::Path { needs: Some(_), .. }) => "The path needs more keys",
            Some(Subject::Path { pose: None, .. }) => "Outside the path",
            _ => "Select a key, a path or a shot in Free view",
        };
        painter.text(
            bounds.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(15.0),
            theme::egui_rgb(theme::MUTED),
        );
        return;
    }
    let frame = egui::Rect::from_center_size(bounds.center(), egui::vec2(width, width / aspect));
    painter.image(
        preview.texture,
        frame,
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
        egui::Color32::WHITE,
    );
    let pose = preview
        .fix
        .map(|f| f.pose)
        .or_else(|| preview.subject.and_then(|s| s.pose()));
    crate::guides::paint(&painter, frame, &scene.guides, pose, false);
    if scene.hud
        && preview.fix.is_none()
        && let Some(demo) = demo
    {
        let shown = match preview.subject {
            Some(Subject::Shot { .. }) => sel.active_shot(&doc).map(|shot| {
                crate::hud_preview::Shown::new(
                    &doc.render,
                    shot.visuals.as_ref(),
                    editor::player_index(&demo.0, shot.player),
                    shot.take_kind(),
                )
            }),
            Some(Subject::Path { index, .. }) => doc.paths.get(index).map(|path| {
                crate::hud_preview::Shown::new(
                    &doc.render,
                    path.visuals.as_ref(),
                    None,
                    TakeKind::Path,
                )
            }),
            _ => None,
        };
        if let Some(shown) = shown {
            crate::hud_preview::paint_named(
                &painter,
                frame,
                shown,
                &demo.0,
                playback.tick.0,
                false,
                &doc.names,
            );
        }
    }
}

/// Is the preview's camera drawing: a demo, something to look through, the
/// free camera showing, and not hidden.
fn showing(demo: bool, pose: bool, view: &PathView, hidden: bool) -> bool {
    demo && pose && view.pose.is_none() && !hidden
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn update_preview(
    doc: Res<Document>,
    sel: Res<Selection>,
    view: Res<PathView>,
    playback: Res<Playback>,
    demo: Option<Res<DemoTimeline>>,
    mut aims: ResMut<crate::follow_aim::FollowAims>,
    bodies: Option<Res<DemoBodies>>,
    mut preview: ResMut<KeyPreview>,
    mut images: ResMut<Assets<Image>>,
    mut cam: Single<(&mut Camera, &mut Transform, &mut Projection), With<KeyPreviewCamera>>,
) {
    let (camera, transform, projection) = &mut *cam;
    let held = bodies.as_ref().map(|b| b.lock());
    let subject = demo.as_ref().and_then(|d| {
        subject(
            &doc,
            &sel,
            &d.0,
            playback.tick,
            playback.playing,
            |shot, p| {
                editor::shot_pose_with(
                    &mut aims,
                    &d.0,
                    held.as_ref().map(|h| &h.bodies),
                    shot,
                    p,
                    playback.tick,
                )
            },
        )
    });
    drop(held);
    if preview.subject != subject {
        preview.subject = subject;
    }
    let fix = preview.fix;
    let pose = fix
        .map(|f| f.pose)
        .or_else(|| subject.and_then(|s| s.pose()));
    let subject = subject.filter(|_| fix.is_none());
    let on = showing(demo.is_some(), pose.is_some(), &view, preview.hidden)
        && preview.want.min_element() > 0;
    if camera.is_active != on {
        camera.is_active = on;
    }
    let eyes = match subject {
        Some(Subject::Shot { index, player, .. })
            if on && doc.shots.get(index).is_some_and(|s| !s.is_follow()) =>
        {
            player
        }
        _ => None,
    };
    if preview.eyes != eyes {
        preview.eyes = eyes;
    }
    let Some(pose) = pose.filter(|_| on) else {
        return;
    };
    if preview.want != preview.size {
        let want = preview.want;
        if let Some(mut image) = images.get_mut(&preview.image) {
            image.resize(Extent3d {
                width: want.x,
                height: want.y,
                ..default()
            });
        }
        preview.size = want;
    }
    let shown = shown_from_source(pose.pos, pose.rot, pose.fov);
    let target = Transform::from_translation(shown.pos).with_rotation(shown.rot);
    if **transform != target {
        **transform = target;
    }
    if let Projection::Perspective(p) = &mut **projection
        && p.fov != shown.fov
    {
        p.fov = shown.fov;
    }
}

/// "Key 3 · tick 12 480 · +2.50 s": the key's number, tick and time from the
/// path's first key.
pub fn header(index: usize, key: &CameraKey, first: Tick, rate: TickRate) -> String {
    let secs = rate.seconds(Tick::new(key.tick.0 - first.0));
    format!(
        "Key {} · tick {} · +{secs:.2} s",
        index + 1,
        key.tick.0.round()
    )
}

/// "Path 1 · tick 12 480 · +2.50 s": the path's name, the playhead's tick
/// and its time from the path's first key.
pub fn path_header(name: &str, tick: Tick, first: Tick, rate: TickRate) -> String {
    let secs = rate.seconds(Tick::new(tick.0 - first.0));
    format!("{name} · tick {} · {secs:+.2} s", tick.0.round())
}

/// Whether what `subject` points at is still in `doc`.
fn still_there(subject: &Subject, doc: &Document, sel: &Selection) -> bool {
    match *subject {
        Subject::Key { .. } => selected_key(doc, sel).is_some(),
        Subject::Shot { index, .. } => index < doc.shots.len(),
        Subject::Path { index, .. } => doc.paths.get(index).is_some_and(|p| !p.keys().is_empty()),
    }
}

/// The panel while a wall-check fix is hovered: its camera at the worst spot.
#[allow(clippy::too_many_arguments)]
fn fix_panel(
    ctx: &egui::Context,
    rest: egui::Rect,
    view: &PathView,
    preview: &mut KeyPreview,
    fix: FixPreview,
    rate: TickRate,
    doc: &Document,
    sel: &Selection,
) {
    let aspect = view.frame_aspect();
    let width = PREVIEW_WIDTH.min((rest.width() - 20.0).max(80.0));
    preview.want = image_size(width, aspect, ctx.pixels_per_point());
    let secs = doc
        .paths
        .get(sel.path)
        .and_then(|p| p.keys().first())
        .map(|k| rate.seconds(Tick::new(fix.tick.0 - k.tick.0)));
    let title = match secs {
        Some(s) => format!("{} · tick {} · +{s:.2} s", fix.label, fix.tick.0.round()),
        None => format!("{} · tick {}", fix.label, fix.tick.0.round()),
    };
    let corner = egui::pos2(rest.min.x + 10.0, rest.max.y - 10.0);
    egui::Area::new(egui::Id::new("key-preview"))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(corner)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::tint(theme::S1, 235))
                .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
                .corner_radius(6)
                .inner_margin(egui::Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.label(egui::RichText::new(title).color(theme::egui_rgb(theme::TEXT)));
                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                        preview.texture,
                        egui::vec2(width, width / aspect),
                    )));
                    ui.label(
                        egui::RichText::new("If you pick this fix; players as at the playhead")
                            .small()
                            .color(theme::egui_rgb(theme::MUTED)),
                    );
                });
        });
}

/// Reserve room for the frame, header and optional navigation note. Bound
/// both dimensions before asking Bevy to resize the render target.
fn preview_width(wanted: f32, available: egui::Vec2, aspect: f32) -> f32 {
    let max = (available.x - 24.0)
        .min((available.y - 112.0) * aspect)
        .max(1.0);
    wanted.max(208.0).min(max)
}

/// The preview starts in the viewport but can float over any app panel.
#[allow(clippy::too_many_arguments)]
pub fn panel(
    ctx: &egui::Context,
    rest: egui::Rect,
    tl: &Timeline,
    playback: &mut Playback,
    doc: &Document,
    sel: &Selection,
    view: &PathView,
    preview: &mut KeyPreview,
    hud: bool,
    guides: &crate::guides::Guides,
) {
    if preview.detached {
        egui::Area::new("return-preview".into())
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(egui::pos2(rest.left() + 10., rest.bottom() - 10.))
            .show(ctx, |ui| {
                if ui.button("Dock preview").clicked() {
                    preview.detached = false;
                }
            });
        return;
    }
    if let Some(fix) = preview.fix
        && !preview.hidden
        && view.pose.is_none()
    {
        fix_panel(ctx, rest, view, preview, fix, tl.tick_rate(), doc, sel);
        return;
    }
    // As found in Update this frame; the UI drawn before this may have
    // deleted what it points at.
    let Some(subject) = preview.subject.filter(|s| still_there(s, doc, sel)) else {
        return;
    };
    if view.pose.is_some() {
        return;
    }
    let corner = egui::pos2(rest.min.x + 10.0, rest.max.y - 10.0);
    // Paused with no key selected and the playhead outside the path, there
    // is nothing to show: only the small button, which goes to the path.
    let outside = !playback.playing
        && matches!(
            subject,
            Subject::Path {
                pose: None,
                needs: None,
                ..
            }
        );
    if preview.hidden || outside {
        preview.want = UVec2::ZERO;
        egui::Area::new(egui::Id::new("show-key-preview"))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(corner)
            .show(ctx, |ui| {
                let (label, tip) = match subject {
                    Subject::Key { .. } => ("Key preview", "Show what the selected key sees"),
                    Subject::Shot { .. } => ("Eyes preview", "Show what the shot's player sees"),
                    Subject::Path { .. } => {
                        ("Path preview", "Show the path's camera at the playhead")
                    }
                };
                let tip = if outside {
                    "The playhead is outside the path: go to its first key"
                } else {
                    tip
                };
                if theme::big_button(ui, label).on_hover_text(tip).clicked() {
                    preview.hidden = false;
                    if outside
                        && let Subject::Path { index, .. } = subject
                        && let Some(first) = doc.paths.get(index).and_then(|p| p.keys().first())
                    {
                        playback.playing = false;
                        playback.tick = first.tick;
                    }
                }
            });
        return;
    }
    let mut area = egui::Area::new(egui::Id::new("key-preview"))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .movable(true)
        .constrain_to(ctx.viewport_rect())
        .order(egui::Order::Middle);
    if preview.width.is_none() {
        area = area.current_pos(corner);
    }
    let aspect = view.frame_aspect();
    let bounds = ctx.viewport_rect().size();
    let width = preview_width(
        preview
            .width
            .unwrap_or(PREVIEW_WIDTH.min(rest.width() - 24.0)),
        bounds,
        aspect,
    );
    preview.want = image_size(width, aspect, ctx.pixels_per_point());
    let rate = tl.tick_rate();
    // Header, and the tick the playhead goes back to.
    let (title, home, home_label) = match subject {
        Subject::Key { index, key } => {
            let first = doc.paths[sel.path].keys()[0].tick;
            (header(index, &key, first, rate), key.tick, "Go to key")
        }
        Subject::Path { index, .. } => {
            let path = &doc.paths[index];
            let first = path.keys()[0].tick;
            (
                path_header(&path.name, playback.tick, first, rate),
                first,
                "Go to start",
            )
        }
        Subject::Shot { index, .. } => {
            let shot = &doc.shots[index];
            (
                format!(
                    "{} · {} · tick {}",
                    shot.name,
                    if shot.is_follow() { "follow" } else { "eyes" },
                    playback.tick.0.round()
                ),
                shot.start,
                "Go to start",
            )
        }
    };
    let panel = area.show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::tint(theme::S1, 235))
            .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
            .corner_radius(6)
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.add_sized(
                        egui::vec2((width - 112.0).max(1.0), 20.0),
                        egui::Label::new(title.as_str())
                            .truncate()
                            .selectable(false),
                    )
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text(format!("{title}\nDrag to move the preview"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Hide")
                            .on_hover_text("Tuck the key preview away")
                            .clicked()
                        {
                            preview.hidden = true;
                        }
                        if ui
                            .small_button("Pop out")
                            .on_hover_text("Move to a separate window. Close it to return here.")
                            .clicked()
                        {
                            preview.detached = true;
                        }
                    });
                });
                let size = egui::vec2(width, width / aspect);
                // Nothing to look through: keep the panel's size.
                let empty = |ui: &mut egui::Ui, text: &str| {
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    ui.painter()
                        .rect_filled(rect, 4, theme::egui_rgb(theme::S0));
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        text,
                        egui::FontId::proportional(13.0),
                        theme::egui_rgb(theme::MUTED),
                    );
                };
                let note = match subject {
                    Subject::Shot { pose: None, .. } => {
                        empty(ui, "Not alive at the playhead");
                        Some("The shot's player isn't alive here".to_owned())
                    }
                    Subject::Path {
                        needs: Some((have, need)),
                        ..
                    } => {
                        empty(ui, &format!("Needs {need} keys to preview"));
                        ui.label(
                            egui::RichText::new(format!(
                                "This path has {have}; its smoothing needs {need}"
                            ))
                            .small()
                            .color(theme::egui_rgb(theme::MUTED)),
                        );
                        None
                    }
                    Subject::Path { pose: None, .. } => {
                        empty(ui, "Outside the path");
                        Some("The playhead is outside the path".to_owned())
                    }
                    Subject::Path { index, .. } => {
                        let image = ui.add(egui::Image::new(egui::load::SizedTexture::new(
                            preview.texture,
                            size,
                        )));
                        crate::guides::paint(
                            ui.painter(),
                            image.rect,
                            guides,
                            subject.pose(),
                            true,
                        );
                        if hud {
                            let shown = crate::hud_preview::Shown::new(
                                &doc.render,
                                doc.paths[index].visuals.as_ref(),
                                None,
                                TakeKind::Path,
                            );
                            crate::hud_preview::paint_named(
                                ui.painter(),
                                image.rect,
                                shown,
                                tl,
                                playback.tick.0,
                                false,
                                &doc.names,
                            );
                        }
                        None
                    }
                    Subject::Shot { index, player, .. } => {
                        let image = ui.add(egui::Image::new(egui::load::SizedTexture::new(
                            preview.texture,
                            size,
                        )));
                        crate::guides::paint(
                            ui.painter(),
                            image.rect,
                            guides,
                            subject.pose(),
                            true,
                        );
                        let shot = &doc.shots[index];
                        if hud {
                            let shown = crate::hud_preview::Shown::new(
                                &doc.render,
                                shot.visuals.as_ref(),
                                player,
                                shot.take_kind(),
                            );
                            crate::hud_preview::paint_named(
                                ui.painter(),
                                image.rect,
                                shown,
                                tl,
                                playback.tick.0,
                                false,
                                &doc.names,
                            );
                        }
                        (playback.tick < shot.start || playback.tick > shot.end)
                            .then(|| "The playhead is outside the shot".to_owned())
                    }
                    Subject::Key { key, .. } => {
                        let image = ui.add(egui::Image::new(egui::load::SizedTexture::new(
                            preview.texture,
                            size,
                        )));
                        crate::guides::paint(
                            ui.painter(),
                            image.rect,
                            guides,
                            subject.pose(),
                            true,
                        );
                        (playback.tick != key.tick).then(|| {
                            format!(
                                "Players shown at the playhead (tick {})",
                                playback.tick.0.round()
                            )
                        })
                    }
                };
                if let Some(note) = note {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(note)
                                .small()
                                .color(theme::egui_rgb(theme::MUTED)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button(home_label)
                                .on_hover_text("Move the playhead there")
                                .clicked()
                            {
                                playback.tick = home;
                                playback.playing = false;
                            }
                        });
                    });
                }
                ui.horizontal(|ui| {
                    let mut w = width;
                    if ui.small_button("−").on_hover_text("Smaller").clicked() {
                        w -= 40.0;
                    }
                    ui.add(egui::DragValue::new(&mut w).speed(2.0).suffix(" px"))
                        .on_hover_text("Drag to resize the preview");
                    if ui.small_button("+").on_hover_text("Larger").clicked() {
                        w += 40.0;
                    }
                    if w != width {
                        preview.width = Some(preview_width(w, bounds, aspect));
                    }
                    if ui
                        .small_button("Reset")
                        .on_hover_text("Return to the default size and position")
                        .clicked()
                    {
                        preview.width = None;
                    }
                });
            });
    });
    if panel.response.dragged() {
        preview.width = Some(width);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::coords;
    use sightline_core::{CameraPath, QEulerAngles};

    fn key(tick: i32, x: f64, yaw: f64, fov: f64) -> CameraKey {
        CameraKey::from_euler(
            Tick::from_int(tick),
            [x, 20.0, 64.0],
            QEulerAngles {
                pitch: 10.0,
                yaw,
                roll: 5.0,
            },
            fov,
        )
    }

    #[test]
    fn native_popup_targets_secondary_window_and_closes_to_home() {
        use bevy::window::{WindowCloseRequested, WindowRef};
        let mut app = App::new();
        let timeline = Timeline::new(default(), vec![], vec![], vec![], vec![], vec![]);
        app.add_message::<WindowCloseRequested>()
            .insert_resource(DemoTimeline(timeline.into()))
            .insert_resource(KeyPreview {
                image: default(),
                texture: egui::TextureId::User(0),
                size: UVec2::splat(16),
                want: UVec2::splat(500),
                width: Some(600.),
                detached: true,
                popup: None,
                hidden: false,
                eyes: None,
                fix: None,
                subject: None,
            })
            .add_systems(Update, popup_window);
        app.update();
        let (window, camera) = app.world().resource::<KeyPreview>().popup.unwrap();
        assert!(
            matches!(app.world().get::<RenderTarget>(camera),Some(RenderTarget::Window(WindowRef::Entity(id))) if *id == window)
        );
        app.update();
        assert_eq!(
            app.world().resource::<KeyPreview>().popup,
            Some((window, camera))
        );
        app.world_mut()
            .write_message(WindowCloseRequested { window });
        app.update();
        let preview = app.world().resource::<KeyPreview>();
        assert!(!preview.detached && preview.popup.is_none() && preview.width.is_none());
        assert!(app.world().get_entity(window).is_err() && app.world().get_entity(camera).is_err());
    }

    #[test]
    fn floating_size_stays_inside_the_window_even_for_portrait_output() {
        let screen = egui::vec2(1280.0, 720.0);
        assert_eq!(preview_width(20.0, screen, 1.0), 208.0);
        assert_eq!(
            preview_width(PREVIEW_WIDTH, screen, 16.0 / 9.0),
            PREVIEW_WIDTH
        );
        for aspect in [0.5, 1.0, 16.0 / 9.0, 3.0] {
            let w = preview_width(4000.0, screen, aspect);
            assert!(w < screen.x && w / aspect < screen.y);
        }
    }

    #[test]
    fn image_follows_the_render_aspect() {
        assert_eq!(image_size(320.0, 16.0 / 9.0, 1.0), UVec2::new(320, 180));
        assert_eq!(image_size(320.0, 4.0 / 3.0, 1.5), UVec2::new(480, 360));
        assert_eq!(image_size(320.0, 21.0 / 9.0, 2.0), UVec2::new(640, 274));
        // A bad aspect falls back to the render default; never 0 pixels.
        assert_eq!(
            image_size(320.0, 0.0, 1.0),
            image_size(320.0, 16.0 / 9.0, 1.0)
        );
        assert_eq!(image_size(0.0, 100.0, 1.0), UVec2::new(16, 16));
    }

    #[test]
    fn preview_pose_is_the_path_cameras_at_the_key() {
        let mut path = CameraPath::new("p");
        for (t, x, yaw, fov) in [(0, 0.0, 0.0, 90.0), (64, 100.0, 45.0, 70.0)] {
            path.insert(key(t, x, yaw, fov));
        }
        path.position_interp = sightline_core::interp::DoubleInterp::Linear;
        path.rotation_interp = sightline_core::interp::QuatInterp::SLinear;
        path.fov_interp = sightline_core::interp::DoubleInterp::Linear;
        let k = path.keys()[1];
        let pose = path
            .evaluator(TickRate::CS2_DEMO)
            .unwrap()
            .eval_tick(k.tick)
            .unwrap();
        let a = shown_from_source(k.pos, k.rot, k.fov);
        let b = shown_from_source(pose.pos, pose.rot, pose.fov);
        assert!(a.pos.distance(b.pos) < 1e-4);
        assert!(a.rot.angle_between(b.rot) < 1e-5);
        assert!((a.fov - b.fov).abs() < 1e-6);
        // And it is the coords conversion, nothing else.
        let [x, y, z] = coords::source_to_world(k.pos);
        assert!(a.pos.distance(Vec3::new(x as f32, y as f32, z as f32)) < 1e-4);
        assert!((f64::from(a.fov) - coords::source_fov_to_vertical(70.0)).abs() < 1e-6);
    }

    #[test]
    fn shows_only_for_a_selected_key_in_the_free_view() {
        let free = PathView::default();
        assert!(showing(true, true, &free, false));
        assert!(!showing(false, true, &free, false), "no demo");
        assert!(!showing(true, false, &free, false), "no key");
        assert!(!showing(true, true, &free, true), "hidden");
        let path = PathView {
            pose: Some(sightline_core::CamPose {
                pos: [0.0; 3],
                rot: sightline_core::Quaternion::from_euler(QEulerAngles::default()),
                fov: 90.0,
            }),
            ..default()
        };
        assert!(
            !showing(true, true, &path, false),
            "looking through the path"
        );
    }

    #[test]
    fn the_preview_plays_the_path_unless_paused_on_a_key() {
        let tl = Timeline::new(default(), vec![], vec![], vec![], vec![], vec![]);
        let mut doc = Document::default();
        let mut p = CameraPath::new("p");
        p.insert(key(100, 0.0, 0.0, 90.0));
        p.insert(key(260, 100.0, 0.0, 90.0));
        p.position_interp = sightline_core::interp::DoubleInterp::Linear;
        p.rotation_interp = sightline_core::interp::QuatInterp::SLinear;
        p.fov_interp = sightline_core::interp::DoubleInterp::Linear;
        doc.paths.push(p.clone());
        let no_shot = |_: &sightline_core::PovShot, _: u16| None;
        let at = |sel: &Selection, tick: i32, playing: bool, doc: &Document| {
            subject(doc, sel, &tl, Tick::from_int(tick), playing, no_shot)
        };
        let key_sel = Selection::path_key(0, Some(1));
        // Paused with a key selected: the key, as before.
        assert!(matches!(
            at(&key_sel, 180, false, &doc),
            Some(Subject::Key { index: 1, .. })
        ));
        // Playing: the path's camera at the playhead, halfway along.
        let Some(Subject::Path {
            index: 0,
            pose: Some(pose),
            needs: None,
        }) = at(&key_sel, 180, true, &doc)
        else {
            panic!("path while playing")
        };
        assert!((pose.pos[0] - 50.0).abs() < 1e-6, "{:?}", pose.pos);
        // No key selected, paused: the path too.
        let path_sel = Selection::path_key(0, None);
        assert!(matches!(
            at(&path_sel, 180, false, &doc),
            Some(Subject::Path { pose: Some(_), .. })
        ));
        // Outside the keys with hold off: said, no pose.
        assert!(matches!(
            at(&path_sel, 400, false, &doc),
            Some(Subject::Path {
                pose: None,
                needs: None,
                ..
            })
        ));
        // With hold on, the last pose is held.
        doc.paths[0].hold = true;
        assert!(matches!(
            at(&path_sel, 400, false, &doc),
            Some(Subject::Path { pose: Some(_), .. })
        ));
        // Cubic with two keys: says how many it needs.
        let mut cubic = p.clone();
        cubic.position_interp = sightline_core::interp::DoubleInterp::Cubic;
        doc.paths[0] = cubic;
        assert!(matches!(
            at(&path_sel, 180, true, &doc),
            Some(Subject::Path {
                pose: None,
                needs: Some((2, 4)),
                ..
            })
        ));
        // No keys at all: nothing to preview.
        doc.paths[0] = CameraPath::new("empty");
        assert_eq!(at(&path_sel, 180, true, &doc), None);
        assert_eq!(
            path_header(
                "Path 1",
                Tick::from_int(228),
                Tick::from_int(100),
                TickRate::CS2_DEMO
            ),
            "Path 1 · tick 228 · +2.00 s"
        );
    }

    #[test]
    fn selected_key_and_header() {
        let mut doc = Document::default();
        let mut p = CameraPath::new("p");
        p.insert(key(100, 0.0, 0.0, 90.0));
        p.insert(key(260, 0.0, 0.0, 90.0));
        doc.paths.push(p);
        let sel = Selection::path_key(0, Some(1));
        let (i, k) = selected_key(&doc, &sel).unwrap();
        assert_eq!((i, k.tick), (1, Tick::from_int(260)));
        assert!(selected_key(&doc, &Selection::path_key(0, None)).is_none());
        assert!(selected_key(&doc, &Selection::path_key(3, Some(0))).is_none());
        assert_eq!(
            header(i, &k, Tick::from_int(100), TickRate::CS2_DEMO),
            "Key 2 · tick 260 · +2.50 s"
        );
    }
}
