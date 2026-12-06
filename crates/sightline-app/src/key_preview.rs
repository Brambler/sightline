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
//! The camera is off (`is_active = false`) whenever the preview isn't
//! showing, so it costs nothing then. Hide tucks it into a small button.

use bevy::camera::RenderTarget;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
};
use bevy_egui::{EguiTextureHandle, EguiUserTextures, egui};
use sightline_core::{CamPose, CameraKey, Tick, TickRate};
use sightline_demo::Timeline;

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
            .add_systems(Update, update_preview.after(crate::camera::apply_transform));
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
    /// Tucked away with Hide.
    pub hidden: bool,
    /// The player the preview is looking out of (a POV shot's), whose body
    /// the scene hides.
    pub eyes: Option<u16>,
    /// The wall check's fix under the mouse: the preview shows its camera
    /// instead of the key's (`wall_check`, which sets and clears it).
    pub fix: Option<FixPreview>,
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
            Subject::Shot { pose, .. } => pose,
        }
    }
}

/// The selected key, else the selected POV shot's eyes at `tick`.
pub fn subject(doc: &Document, sel: &Selection, tl: &Timeline, tick: Tick) -> Option<Subject> {
    if let Some((index, key)) = selected_key(doc, sel) {
        return Some(Subject::Key { index, key });
    }
    let index = sel.shot?;
    let shot = doc.shots.get(index)?;
    let player = editor::player_index(tl, shot.player);
    let pose = player.and_then(|player| editor::shot_pose(tl, shot, player, tick));
    Some(Subject::Shot {
        index,
        player,
        pose,
    })
}

fn blank_image(size: UVec2) -> Image {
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
        hidden: false,
        eyes: None,
        fix: None,
    });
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
    mut preview: ResMut<KeyPreview>,
    mut images: ResMut<Assets<Image>>,
    mut cam: Single<(&mut Camera, &mut Transform, &mut Projection), With<KeyPreviewCamera>>,
) {
    let (camera, transform, projection) = &mut *cam;
    let subject = demo
        .as_ref()
        .and_then(|d| subject(&doc, &sel, &d.0, playback.tick));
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

/// Draw the preview panel (or, when hidden, the button that brings it back)
/// at the bottom-left of the viewport `rest`.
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
) {
    if let Some(fix) = preview.fix
        && !preview.hidden
        && view.pose.is_none()
    {
        fix_panel(ctx, rest, view, preview, fix, tl.tick_rate(), doc, sel);
        return;
    }
    let Some(subject) = subject(doc, sel, tl, playback.tick) else {
        return;
    };
    if view.pose.is_some() {
        return;
    }
    let corner = egui::pos2(rest.min.x + 10.0, rest.max.y - 10.0);
    let area = egui::Area::new(egui::Id::new("key-preview"))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(corner)
        .order(egui::Order::Middle);
    if preview.hidden {
        preview.want = UVec2::ZERO;
        area.show(ctx, |ui| {
            let (label, tip) = match subject {
                Subject::Key { .. } => ("Key preview", "Show what the selected key sees"),
                Subject::Shot { .. } => ("Eyes preview", "Show what the shot's player sees"),
            };
            if theme::big_button(ui, label).on_hover_text(tip).clicked() {
                preview.hidden = false;
            }
        });
        return;
    }
    let aspect = view.frame_aspect();
    let width = PREVIEW_WIDTH.min((rest.width() - 20.0).max(80.0));
    preview.want = image_size(width, aspect, ctx.pixels_per_point());
    let rate = tl.tick_rate();
    // Header, and the tick the playhead goes back to.
    let (title, home, home_label) = match subject {
        Subject::Key { index, key } => {
            let first = doc.paths[sel.path].keys()[0].tick;
            (header(index, &key, first, rate), key.tick, "Go to key")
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
    area.show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::tint(theme::S1, 235))
            .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
            .corner_radius(6)
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(title.as_str()).color(theme::egui_rgb(theme::TEXT)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("Hide")
                            .on_hover_text("Tuck the key preview away")
                            .clicked()
                        {
                            preview.hidden = true;
                        }
                    });
                });
                let size = egui::vec2(width, width / aspect);
                let note = match subject {
                    Subject::Shot { pose: None, .. } => {
                        // Nothing to look through: keep the panel's size.
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        ui.painter()
                            .rect_filled(rect, 4, theme::egui_rgb(theme::S0));
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Not alive at the playhead",
                            egui::FontId::proportional(13.0),
                            theme::egui_rgb(theme::MUTED),
                        );
                        Some("The shot's player isn't alive here".to_owned())
                    }
                    Subject::Shot { player, .. } => {
                        let image = ui.add(egui::Image::new(egui::load::SizedTexture::new(
                            preview.texture,
                            size,
                        )));
                        let shot = &doc.shots[sel.shot.unwrap_or_default()];
                        if hud {
                            let shown = crate::hud_preview::Shown {
                                visuals: doc.render.visuals_of(shot.visuals.as_ref()),
                                pov: player,
                                eyes: !shot.is_follow(),
                            };
                            crate::hud_preview::paint(
                                ui.painter(),
                                image.rect,
                                shown,
                                tl,
                                playback.tick.0,
                                false,
                            );
                        }
                        (playback.tick < shot.start || playback.tick > shot.end)
                            .then(|| "The playhead is outside the shot".to_owned())
                    }
                    Subject::Key { key, .. } => {
                        ui.add(egui::Image::new(egui::load::SizedTexture::new(
                            preview.texture,
                            size,
                        )));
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
            });
    });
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
