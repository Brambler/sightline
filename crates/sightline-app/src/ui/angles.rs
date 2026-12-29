//! One pool of offscreen views shared by the strip and the grid. Only visible
//! tiles render. A tile is a preview, never another schedule entry.
use super::{Editor, editor, theme};
use crate::camera::{EDIT_LAYER, PathView, ViewportCamera, shown_from_source};
use crate::demo::DemoTimeline;
use crate::editor::{ProjectState, Selection};
use crate::key_preview::{KeyPreview, KeyPreviewCamera, blank_image};
use crate::playback::Playback;
use crate::project::Document;
use bevy::camera::{
    RenderTarget,
    visibility::{RenderLayers, VisibilitySystems},
};
use bevy::prelude::*;
use bevy_egui::{EguiTextureHandle, EguiUserTextures, egui};
use egui::{Align2, FontId, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use sightline_core::{FollowCamera, PovShot, Tick, pov::FRAMINGS};
use sightline_demo::Timeline;

const POV: usize = FRAMINGS.len();
const PATH: usize = POV + 1;
const COUNT: usize = PATH + 1;

pub struct AnglesPlugin(pub bool);
impl Plugin for AnglesPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Angles {
            layout: if self.0 { Layout::Grid } else { Layout::Strip },
            size: UVec2::splat(16),
            ..default()
        })
        .add_systems(Startup, spawn)
        .add_systems(
            Update,
            sync.after(crate::camera::apply_transform)
                .before(crate::scene::update_players),
        )
        .add_systems(
            PostUpdate,
            camera_layers.before(VisibilitySystems::CheckVisibility),
        );
    }
}

#[derive(Component)]
struct Tile(usize);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Layout {
    Hidden,
    #[default]
    Strip,
    Grid,
}

/// What the tiles show: the selected shot (index, player's SteamID) and
/// the active path. A tile's picture belongs to one subject; the tick only
/// moves it.
type SubjectKey = (usize, u64, usize);

#[derive(Resource, Default)]
pub struct Angles {
    layout: Layout,
    wanted: [bool; COUNT],
    /// Tiles `sync` posed last (wanted, with a subject).
    checked: [bool; COUNT],
    /// Tiles whose camera had a pose last `sync`, so rendered this frame.
    ready: [bool; COUNT],
    /// The subject each tile last rendered for. Its picture is at most a
    /// frame behind the playhead, which may move during the egui pass.
    drawn: [Option<SubjectKey>; COUNT],
    textures: Vec<egui::TextureId>,
    pub(crate) eyes: Option<u16>,
    /// The subject `sync` posed the tiles for.
    subject: Option<SubjectKey>,
    /// Each tile's camera at the last `sync` (for the guides' level line).
    poses: [Option<sightline_core::CamPose>; COUNT],
    size: UVec2,
}

/// What a tile shows this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileState {
    Picture,
    /// Posed for this subject and nothing to show (dead, no path here).
    Empty,
    Loading,
}

impl Angles {
    fn tile_state(&self, n: usize, now: SubjectKey) -> TileState {
        if self.subject == Some(now) && self.checked[n] {
            if self.ready[n] {
                TileState::Picture
            } else {
                TileState::Empty
            }
        } else if self.drawn[n] == Some(now) {
            TileState::Picture
        } else {
            TileState::Loading
        }
    }
}

fn spawn(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut textures: ResMut<EguiUserTextures>,
    mut angles: ResMut<Angles>,
) {
    for n in 0..COUNT {
        let image = images.add(blank_image(angles.size));
        angles
            .textures
            .push(textures.add_image(EguiTextureHandle::Strong(image.clone())));
        commands.spawn((
            Camera3d::default(),
            Camera {
                order: -2,
                is_active: false,
                ..default()
            },
            Msaa::Off,
            RenderTarget::Image(image.into()),
            Projection::Perspective(PerspectiveProjection {
                near: 0.02,
                far: 2000.,
                ..default()
            }),
            RenderLayers::layer(0),
            Tile(n),
        ));
    }
}

fn tile_size(grid: bool, aspect: f32) -> UVec2 {
    let edge = if grid { 384.0 } else { 192.0 };
    let w = edge * aspect.min(1.0);
    UVec2::new(w.round() as u32, (w / aspect).round() as u32).max(UVec2::splat(16))
}

fn framing(n: usize, base: Option<FollowCamera>) -> Option<FollowCamera> {
    FRAMINGS
        .get(n)
        .map(|(_, _, f)| base.unwrap_or_default().framed_as(f))
}

#[derive(bevy::ecs::system::SystemParam)]
struct Source<'w> {
    doc: Res<'w, Document>,
    sel: Res<'w, Selection>,
    project: Res<'w, ProjectState>,
    demo: Option<Res<'w, DemoTimeline>>,
    view: Res<'w, PathView>,
    playback: Res<'w, Playback>,
    /// Captured bodies: a follow tile stays on the body after the death.
    bodies: Option<Res<'w, crate::bodies::DemoBodies>>,
}

fn sync(
    src: Source,
    mut aims: ResMut<crate::follow_aim::FollowAims>,
    mut angles: ResMut<Angles>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(
        &Tile,
        &RenderTarget,
        &mut Camera,
        &mut Transform,
        &mut Projection,
    )>,
) {
    angles.ready.fill(false);
    angles.checked.fill(false);
    angles.poses = [None; COUNT];
    angles.subject = None;
    angles.eyes = None;
    let subject = src.sel.shot.and_then(|i| {
        let tl = &src.demo.as_ref()?.0;
        let assigned = src.doc.shots.get(i)?;
        let player = editor::player_index(tl, assigned.player)?;
        let shown = src
            .project
            .trial
            .as_ref()
            .and_then(|t| t.current(&src.sel, &src.doc))
            .unwrap_or(assigned);
        Some((i, tl, player, assigned, shown))
    });
    let size = tile_size(angles.layout == Layout::Grid, src.view.frame_aspect());
    let tick = src.playback.tick;
    let resized = angles.size != size && angles.wanted.iter().any(|v| *v);
    if resized {
        // Blank targets: no picture to keep showing.
        angles.drawn = [None; COUNT];
    }
    let key = subject.map(|(i, _, _, assigned, _)| (i, assigned.player, src.sel.path));
    let held = src.bodies.as_ref().map(|b| b.lock());
    for (tile, target, mut camera, mut transform, mut projection) in &mut cameras {
        let n = tile.0;
        if resized
            && let RenderTarget::Image(image) = target
            && let Some(mut asset) = images.get_mut(&image.handle)
        {
            *asset = blank_image(size);
        }
        let pose =
            subject
                .filter(|_| angles.wanted[n])
                .and_then(|(_, tl, player, assigned, shown)| {
                    angles.subject = key;
                    angles.checked[n] = true;
                    if n == PATH {
                        let path = src.doc.paths.get(src.sel.path)?;
                        let (start, end) = path.tick_range()?;
                        if tick < start || tick > end {
                            return None;
                        }
                        return path.evaluator(tl.tick_rate())?.eval_tick(tick);
                    }
                    let mut shot =
                        PovShot::new(String::new(), assigned.player, assigned.start, assigned.end);
                    shot.follow = framing(n, shown.follow.or(assigned.follow));
                    shot.fov = shown.fov;
                    let bodies = held.as_ref().map(|h| &h.bodies);
                    editor::shot_pose_with(&mut aims, tl, bodies, &shot, player, tick)
                });
        camera.is_active = pose.is_some();
        let Some(pose) = pose else { continue };
        if n == POV {
            angles.eyes = subject.map(|s| s.2);
        }
        angles.ready[n] = true;
        angles.drawn[n] = key;
        angles.poses[n] = Some(pose);
        let shown = shown_from_source(pose.pos, pose.rot, pose.fov);
        *transform = Transform::from_translation(shown.pos).with_rotation(shown.rot);
        if let Projection::Perspective(p) = &mut *projection {
            p.fov = shown.fov;
        }
    }
    if angles.wanted.iter().any(|v| *v) {
        angles.size = size;
    }
}

// Layer zero is the world. Each distinct eyes subject gets its own layer
// (see player_models::separate_subjects); two lenses can share a subject.
fn layers(subjects: [Option<u16>; 4], eyes: Option<u16>, edit: bool) -> RenderLayers {
    let mut layers = RenderLayers::layer(0);
    if edit {
        layers = layers.with(EDIT_LAYER);
    }
    for (n, player) in subjects.into_iter().enumerate() {
        if player.is_some() && player != eyes {
            layers = layers.with(n + 2);
        }
    }
    layers
}

#[allow(clippy::type_complexity)]
fn camera_layers(
    view: Res<PathView>,
    preview: Res<KeyPreview>,
    angles: Res<Angles>,
    remote: Option<Res<crate::remote::RemoteHide>>,
    mut cameras: Query<
        (
            Has<ViewportCamera>,
            Has<KeyPreviewCamera>,
            Has<crate::remote::RemoteCamera>,
            Option<&Tile>,
            &mut RenderLayers,
        ),
        With<Camera3d>,
    >,
) {
    let subjects = [
        view.inside_player(),
        preview.eyes,
        angles.eyes,
        remote.and_then(|r| r.0),
    ];
    for (main, inset, remote, tile, mut current) in &mut cameras {
        let eyes = if main {
            subjects[0]
        } else if inset {
            subjects[1]
        } else if remote {
            subjects[3]
        } else if let Some(tile) = tile {
            (tile.0 == POV).then_some(subjects[2]).flatten()
        } else {
            continue;
        };
        let desired = layers(subjects, eyes, main);
        if *current != desired {
            *current = desired;
        }
    }
}

impl Angles {
    pub(super) fn leave_grid(&mut self) {
        if self.layout == Layout::Grid {
            self.layout = Layout::Strip;
        }
    }
}

pub(super) fn audition(
    ed: &mut Editor,
    i: usize,
    shot: &PovShot,
    player: u16,
    next: Option<FollowCamera>,
    fov: Option<f64>,
) {
    ed.view.watch_player(player);
    ed.angles.leave_grid();
    let mut trial = editor::CameraTrial::new(i, shot, next);
    *trial.camera().1 = fov;
    ed.project.trial = (next != shot.follow || fov != shot.fov).then_some(trial);
}

fn picture(rect: Rect, aspect: f32) -> Rect {
    let w = rect.width().min(rect.height() * aspect);
    Rect::from_center_size(rect.center(), vec2(w, w / aspect))
}

pub(super) fn panel(
    root: &mut egui::Ui,
    rest: &mut Rect,
    tl: Option<&Timeline>,
    tick: Tick,
    ed: &mut Editor,
    guides: &crate::guides::Guides,
) -> bool {
    ed.angles.wanted.fill(false);
    let Some((i, shot, player)) = ed.sel.shot.and_then(|i| {
        let shot = ed.doc.shots.get(i)?;
        Some((i, shot, editor::player_index(tl?, shot.player)?))
    }) else {
        return false;
    };
    if rest.width() < 240. || rest.height() < 150. {
        return false;
    }
    let aspect = ed.view.frame_aspect();
    let a = &mut *ed.angles;
    let shown = ed
        .project
        .trial
        .as_ref()
        .and_then(|t| t.current(&ed.sel, &ed.doc))
        .unwrap_or(shot);
    let base = shown.follow.or(shot.follow);
    let now = (i, shot.player, ed.sel.path);
    let layout = a.layout;
    let grid = layout == Layout::Grid;
    let mut area = *rest;
    if !grid {
        let height = if a.layout == Layout::Hidden {
            32.
        } else {
            124.0_f32.min(area.height() * 0.4)
        };
        area.min.y = area.max.y - height;
        rest.max.y = area.min.y;
    }
    let mut choice = None;
    root.scope_builder(
        egui::UiBuilder::new().id_salt("angles").max_rect(area),
        |ui| {
            ui.set_clip_rect(area);
            ui.painter()
                .rect_filled(area, 0, theme::egui_rgb(theme::S1));
            ui.horizontal(|ui| {
                ui.add_space(4.);
                ui.strong("Angles");
                for (mode, label) in [
                    (Layout::Strip, "Strip"),
                    (Layout::Grid, "Grid"),
                    (Layout::Hidden, "Hide"),
                ] {
                    if ui.selectable_label(a.layout == mode, label).clicked() {
                        a.layout = mode;
                    }
                }
                if area.width() > 440. {
                    ui.weak(format!("Preview at tick {}", tick.round()));
                }
            });
            // A click changes next frame's layout, not this frame's bounds.
            if layout == Layout::Hidden || a.layout == Layout::Hidden {
                return;
            }
            let bounds = Rect::from_min_max(area.min + vec2(4., 32.), area.max - vec2(4., 4.));
            let mut tiles = |ui: &mut egui::Ui| {
                let w = if grid {
                    bounds.width() / 3.
                } else {
                    (bounds.width() / COUNT as f32).clamp(104., 180.)
                };
                let h = if grid {
                    bounds.height() / 3.
                } else {
                    bounds.height()
                };
                let origin = ui.cursor().min;
                // `a` is borrowed by the tile's state as well as `wanted`.
                #[allow(clippy::needless_range_loop)]
                for n in 0..COUNT {
                    let offset = if grid {
                        vec2((n % 3) as f32 * w, (n / 3) as f32 * h)
                    } else {
                        vec2(n as f32 * w, 0.)
                    };
                    let tile = Rect::from_min_size(origin + offset, vec2(w, h)).shrink(2.);
                    if !ui.is_rect_visible(tile) {
                        continue;
                    }
                    a.wanted[n] = true;
                    let state = a.tile_state(n, now);
                    let ready = state == TileState::Picture;
                    let (label, active) = match n {
                        PATH => (
                            ed.doc
                                .paths
                                .get(ed.sel.path)
                                .map_or("Path", |p| p.name.as_str()),
                            false,
                        ),
                        POV => ("Player POV", shown.follow.is_none()),
                        _ => (
                            FRAMINGS[n].0,
                            shown.follow.is_some_and(|f| f.is_framed_as(&FRAMINGS[n].2)),
                        ),
                    };
                    let response = ui.interact(
                        tile,
                        ui.id().with(n),
                        if ready {
                            Sense::click()
                        } else {
                            Sense::hover()
                        },
                    );
                    let p = ui.painter().with_clip_rect(tile.intersect(ui.clip_rect()));
                    p.rect_filled(tile, 3, theme::egui_rgb(theme::S0));
                    let frame = Rect::from_min_max(tile.min, tile.max - vec2(0., 19.));
                    if ready {
                        let shown = picture(frame, aspect);
                        p.image(
                            a.textures[n],
                            shown,
                            Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                            egui::Color32::WHITE,
                        );
                        if guides.shown(true) {
                            crate::guides::paint(&p, shown, guides, a.poses[n], true);
                        }
                    } else {
                        let reason = if state == TileState::Loading {
                            "Loading…"
                        } else if n == PATH {
                            "No path here"
                        } else {
                            "Not alive"
                        };
                        p.text(
                            frame.center(),
                            Align2::CENTER_CENTER,
                            reason,
                            FontId::proportional(11.),
                            theme::egui_rgb(theme::MUTED),
                        );
                    }
                    let col = theme::egui_rgb(if active {
                        theme::ACCENT
                    } else if response.hovered() && ready {
                        theme::TEXT
                    } else {
                        theme::LINE
                    });
                    p.rect_stroke(
                        tile,
                        3,
                        Stroke::new(if active { 2. } else { 1. }, col),
                        StrokeKind::Inside,
                    );
                    p.text(
                        tile.left_bottom() + vec2(5., -10.),
                        Align2::LEFT_CENTER,
                        label,
                        FontId::proportional(if grid { 13. } else { 11. }),
                        theme::egui_rgb(theme::TEXT),
                    );
                    if ready && response.clicked() {
                        choice = Some(n);
                    }
                    if ready {
                        response.on_hover_text(if n == PATH {
                            format!("Open path: {label} at this tick (leaves the shot unchanged)")
                        } else {
                            format!("Preview {label} without assigning")
                        });
                    }
                }
                ui.allocate_space(vec2(
                    if grid {
                        bounds.width()
                    } else {
                        COUNT as f32 * w
                    },
                    bounds.height(),
                ));
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                if grid {
                    tiles(ui);
                } else {
                    egui::ScrollArea::horizontal()
                        .id_salt("filmstrip")
                        .show(ui, tiles);
                }
            });
        },
    );
    if let Some(n) = choice {
        if n == PATH {
            ed.project.trial = None;
            let path = ed.sel.path;
            ed.sel.select_path(path);
            ed.view.set_path(true);
            a.layout = Layout::Strip;
        } else {
            let shot = shot.clone();
            audition(ed, i, &shot, player, framing(n, base), shown.fov);
        }
    }
    grid
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_eyes_exclude_the_subject_and_only_the_editor_sees_gizmos() {
        let subjects = [Some(5), None, Some(5), None];
        let body = RenderLayers::layer(2);
        let pov = layers(subjects, Some(5), true);
        assert!(!pov.intersects(&body));
        assert!(pov.intersects(&RenderLayers::layer(EDIT_LAYER)));
        let follow = layers(subjects, None, false);
        assert!(follow.intersects(&body));
        assert!(!follow.intersects(&RenderLayers::layer(EDIT_LAYER)));
        assert!(layers([Some(5), Some(6), None, None], Some(6), false).intersects(&body));
        // An add-on's picture hides only its own subject.
        let remote = layers([Some(5), None, None, Some(7)], Some(7), false);
        assert!(remote.intersects(&body));
        assert!(!remote.intersects(&RenderLayers::layer(5)));
    }
    #[test]
    fn a_tile_keeps_its_picture_while_the_playhead_moves() {
        let now = (2, 76, 0);
        let mut a = Angles::default();
        // Never rendered: loading.
        assert_eq!(a.tile_state(0, now), TileState::Loading);
        // Posed and rendered for this subject last update.
        a.subject = Some(now);
        a.checked[0] = true;
        a.ready[0] = true;
        a.drawn[0] = Some(now);
        assert_eq!(a.tile_state(0, now), TileState::Picture);
        // The egui pass moved the tick (scrubbing): sync hasn't run for it
        // yet, but the picture stays; no "Loading…".
        a.checked[0] = false;
        a.ready[0] = false;
        a.subject = None;
        assert_eq!(a.tile_state(0, now), TileState::Picture);
        // Posed for this subject with nothing to show: dead, no path.
        a.subject = Some(now);
        a.checked[0] = true;
        assert_eq!(a.tile_state(0, now), TileState::Empty);
        // Another shot selected: its tiles load once.
        assert_eq!(a.tile_state(0, (3, 76, 0)), TileState::Loading);
    }

    #[test]
    fn same_framings_and_bounded_targets_in_both_layouts() {
        for (n, (_, _, f)) in FRAMINGS.iter().enumerate() {
            assert!(framing(n, None).unwrap().is_framed_as(f));
        }
        assert_eq!(framing(POV, Some(FollowCamera::default())), None);
        for grid in [false, true] {
            for aspect in [0.5, 1., 16. / 9., 3.] {
                let size = tile_size(grid, aspect);
                assert!(size.max_element() <= 384);
                assert!((size.x as f32 / size.y as f32 - aspect).abs() < 0.02);
            }
        }
    }
}
