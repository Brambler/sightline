//! Click a player in the free view to make a shot of them.
//!
//! `editor::pick_and_drag` tries keys, Ctrl+curve and frustum edges first;
//! a plain click that hits none of them but a living player's body opens
//! a small menu at the cursor ([`PlayerMenu`]): POV shot from here,
//! Follow shot from here (`editor::shot_from_here`, `follow_from_here`;
//! each one change, so one undo step) and Look through their eyes
//! (`PathView::watch_player`). Bots have no SteamID, so the two shot items
//! are disabled with the reason, as in the outliner.
//!
//! The body is the player's hull as a capsule (radius 16 u, 72 u tall, 54 u
//! crouched), stood on their feet, in Source units: the ray is turned into
//! Source through `coords`, so nothing here converts coordinates itself.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use sightline_core::Tick;
use sightline_demo::{PlayerPose, Timeline};

use crate::camera::PathView;
use crate::demo::DemoTimeline;
use crate::editor::{self, ProjectState, Selection};
use crate::playback::Playback;
use crate::project::Document;
use crate::theme;

/// The hull's radius, Source units: the scene's capsule (approximate, no
/// source found for CS2's own, research §31.4).
pub const HULL_RADIUS: f64 = crate::scene::HULL_RADIUS;
/// Standing and crouched hull heights, Source units (approximate, as above;
/// standing matches the scene's capsule).
pub const HULL_STANDING: f64 = crate::scene::HULL_HEIGHT;
pub const HULL_CROUCHED: f64 = 54.0;

/// Why a bot can't be a shot (as the outliner says it).
pub const BOT_REASON: &str = "Bots can't be a POV shot: CS2 locks the view by SteamID.";

/// The menu a click on a player opened.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub struct PlayerMenu {
    pub open: Option<OpenMenu>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpenMenu {
    pub player: u16,
    /// The click, logical window pixels.
    pub at: Vec2,
    /// Opened this frame: the click that opened it doesn't close it.
    pub fresh: bool,
}

pub struct PlayerPickPlugin;

impl Plugin for PlayerPickPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerMenu>()
            .add_systems(EguiPrimaryContextPass, menu.after(crate::ui::UiPass));
    }
}

type V = [f64; 3];

fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn along(o: V, d: V, t: f64) -> V {
    [o[0] + d[0] * t, o[1] + d[1] * t, o[2] + d[2] * t]
}

/// Where the ray `o + t·d` (t ≥ 0) passes within `r` of the segment
/// `a`–`b` (a capsule): the ray parameter of its closest approach, or
/// `None` if it misses. `d` need not be unit length.
pub fn ray_capsule(o: V, d: V, a: V, b: V, r: f64) -> Option<f64> {
    let v = sub(b, a);
    let w = sub(o, a);
    let (dd, dv, vv) = (dot(d, d), dot(d, v), dot(v, v));
    if dd <= 0.0 {
        return None;
    }
    let (dw, vw) = (dot(d, w), dot(v, w));
    // The lines' closest points, then each clamped to its part, the
    // segment's after the ray's.
    let den = dd * vv - dv * dv;
    let mut s = if den > 1e-12 * dd * vv.max(1.0) {
        ((dd * vw - dv * dw) / den).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let t = ((dv * s - dw) / dd).max(0.0);
    if vv > 0.0 {
        s = ((dot(v, sub(along(o, d, t), a))) / vv).clamp(0.0, 1.0);
    }
    let t = ((dot(d, sub(along(a, v, s), o))) / dd).max(0.0);
    let gap = sub(along(o, d, t), along(a, v, s));
    (dot(gap, gap) <= r * r).then_some(t)
}

/// The capsule of a living player: the ends of its axis.
fn capsule(p: &PlayerPose) -> (V, V) {
    let h = if p.crouched {
        HULL_CROUCHED
    } else {
        HULL_STANDING
    };
    let [x, y, z] = p.pos;
    ([x, y, z + HULL_RADIUS], [x, y, z + h - HULL_RADIUS])
}

/// The nearest living player the ray (Source units) hits.
pub fn pick_player(poses: &[PlayerPose], origin: V, dir: V) -> Option<u16> {
    poses
        .iter()
        .filter(|p| p.alive)
        .filter_map(|p| {
            let (a, b) = capsule(p);
            ray_capsule(origin, dir, a, b, HULL_RADIUS).map(|t| (t, p.player))
        })
        .min_by(|x, y| x.0.total_cmp(&y.0))
        .map(|(_, p)| p)
}

/// The player under a viewport ray (renderer space), at `tick`.
pub fn player_under(tl: &Timeline, tick: Tick, origin: Vec3, dir: Vec3) -> Option<u16> {
    use sightline_core::coords;
    let f = |v: Vec3| [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
    let o = coords::world_to_source(f(origin));
    let d = coords::world_dir_to_source(f(dir));
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    pick_player(&poses, o, d)
}

/// What the menu chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Pov,
    Follow,
    Eyes,
}

#[allow(clippy::too_many_arguments)]
fn menu(
    mut contexts: EguiContexts,
    mut state: ResMut<PlayerMenu>,
    demo: Option<Res<DemoTimeline>>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
    mut view: ResMut<PathView>,
    mut playback: ResMut<Playback>,
    mut project: ResMut<ProjectState>,
) -> bevy::prelude::Result {
    let Some(open) = state.open else {
        return Ok(());
    };
    let Some(demo) = demo else {
        state.open = None;
        return Ok(());
    };
    let tl = &demo.0;
    let mut poses = Vec::new();
    tl.players_at(playback.tick, &mut poses);
    let alive = poses.iter().any(|p| p.player == open.player && p.alive);
    let Some(player) = tl
        .players
        .get(usize::from(open.player))
        .filter(|_| alive && view.pose.is_none())
    else {
        state.open = None;
        return Ok(());
    };
    let ctx = contexts.ctx_mut()?.clone();
    let at = egui::pos2(open.at.x, open.at.y) / ctx.zoom_factor();
    let team = poses
        .iter()
        .find(|p| p.player == open.player)
        .map(|p| p.team);
    let name = crate::names::label(&doc, tl, open.player);
    let steamid = player.steamid;
    let mut choice = None;
    let area = egui::Area::new(egui::Id::new("player-menu"))
        .fixed_pos(at + egui::vec2(4.0, 4.0))
        .order(egui::Order::Foreground)
        .constrain(true)
        .show(&ctx, |ui| {
            egui::Frame::menu(ui.style()).show(ui, |ui| {
                ui.set_min_width(190.0);
                ui.horizontal(|ui| {
                    if let Some(team) = team {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(r.center(), 4.0, theme::team_egui(team));
                    }
                    ui.strong(name.as_str());
                });
                ui.separator();
                let why_not = steamid.is_none().then_some(BOT_REASON);
                for (label, c, tip) in [
                    (
                        "POV shot from here",
                        Choice::Pov,
                        "A shot through these eyes from the playhead, until they die or for 5 s",
                    ),
                    (
                        "Follow shot from here",
                        Choice::Follow,
                        "A camera following this player from the playhead, over the shoulder",
                    ),
                ] {
                    let r = ui.add_enabled(why_not.is_none(), egui::Button::new(label));
                    let r = match why_not {
                        Some(w) => r.on_disabled_hover_text(w),
                        None => r.on_hover_text(tip),
                    };
                    if r.clicked() {
                        choice = Some(c);
                    }
                }
                if ui
                    .button("Look through their eyes")
                    .on_hover_text("Player view: the viewport looks out of their eyes")
                    .clicked()
                {
                    choice = Some(Choice::Eyes);
                }
            });
        });
    let pressed_elsewhere = ctx.input(|i| i.pointer.any_pressed())
        && !ctx
            .pointer_interact_pos()
            .is_some_and(|p| area.response.rect.contains(p));
    let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    match choice {
        Some(Choice::Eyes) => view.watch_player(open.player),
        Some(c) => {
            let add = if c == Choice::Follow {
                editor::follow_from_here
            } else {
                editor::shot_from_here
            };
            if let Some(id) = steamid {
                match add(&mut doc, &mut sel, tl, id, playback.tick) {
                    Ok(_) => playback.playing = false,
                    Err(e) => project.error(e),
                }
            }
        }
        None => {}
    }
    state.open = if choice.is_some() || escape || (pressed_elsewhere && !open.fresh) {
        None
    } else {
        Some(OpenMenu {
            fresh: false,
            ..open
        })
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_hits_a_capsule_within_its_radius_and_only_in_front() {
        let (a, b) = ([0.0, 0.0, 16.0], [0.0, 0.0, 56.0]);
        // Straight at it from 100 u away, at chest height.
        let t = ray_capsule([-100.0, 0.0, 40.0], [1.0, 0.0, 0.0], a, b, 16.0).unwrap();
        assert!((t - 100.0).abs() < 1e-9);
        // Grazing at 15 u hits, at 17 u misses.
        assert!(ray_capsule([-100.0, 15.0, 40.0], [1.0, 0.0, 0.0], a, b, 16.0).is_some());
        assert!(ray_capsule([-100.0, 17.0, 40.0], [1.0, 0.0, 0.0], a, b, 16.0).is_none());
        // Over the head: the top cap reaches 72 u.
        assert!(ray_capsule([-100.0, 0.0, 71.0], [1.0, 0.0, 0.0], a, b, 16.0).is_some());
        assert!(ray_capsule([-100.0, 0.0, 73.0], [1.0, 0.0, 0.0], a, b, 16.0).is_none());
        // Behind the ray's origin: no hit.
        assert!(ray_capsule([100.0, 0.0, 40.0], [1.0, 0.0, 0.0], a, b, 16.0).is_none());
        // From above, down the axis (parallel), and a long unnormalised ray.
        assert!(ray_capsule([0.0, 0.0, 500.0], [0.0, 0.0, -1.0], a, b, 16.0).is_some());
        assert!(ray_capsule([-100.0, 0.0, 40.0], [50.0, 0.0, 0.0], a, b, 16.0).is_some());
    }

    #[test]
    fn a_viewport_ray_in_renderer_space_picks_through_coords() {
        // A player standing at the origin, seen from 200 u along Source +X
        // at chest height, looking back along -X: the ray is made in the
        // renderer's space, as the viewport camera gives it.
        let poses = [PlayerPose {
            player: 7,
            alive: true,
            pos: [0.0, 0.0, 0.0],
            ..pose_for_tests()
        }];
        let from = crate::scene::world_pos([200.0, 0.0, 40.0]);
        let to = crate::scene::world_pos([0.0, 0.0, 40.0]);
        let f = |v: Vec3| [f64::from(v.x), f64::from(v.y), f64::from(v.z)];
        use sightline_core::coords;
        let o = coords::world_to_source(f(from));
        let d = coords::world_dir_to_source(f((to - from).normalize()));
        assert_eq!(pick_player(&poses, o, d), Some(7));
        // Looking the other way misses.
        let away = coords::world_dir_to_source(f((from - to).normalize()));
        assert_eq!(pick_player(&poses, o, away), None);
    }

    fn pose_for_tests() -> PlayerPose {
        use sightline_demo::{DemoInfo, Player, PlayerSample, Team};
        let s = PlayerSample {
            player: 0,
            team: Team::Ct,
            alive: true,
            pos: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: sightline_demo::NO_AGENT,
            weapon: sightline_demo::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: sightline_demo::STANDING_EYE,
        };
        let players = vec![Player {
            name: "p".into(),
            steamid: None,
            crosshair: None,
        }];
        let tl = Timeline::new(
            DemoInfo::default(),
            players,
            vec![(0, s)],
            vec![],
            vec![],
            vec![],
        );
        let mut poses = Vec::new();
        tl.players_at(Tick::new(0.0), &mut poses);
        poses.remove(0)
    }

    #[test]
    fn the_nearest_living_player_on_the_ray_is_picked() {
        use sightline_demo::{DemoInfo, Player, PlayerSample, Team};
        let sample = |player: u16, x: f32, alive: bool, crouched: bool| PlayerSample {
            player,
            team: Team::T,
            alive,
            pos: [x, 0.0, 0.0],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: sightline_demo::NO_AGENT,
            weapon: sightline_demo::weapon::NO_WEAPON,
            crouched,
            airborne: false,
            eye_height: sightline_demo::STANDING_EYE,
        };
        let players = (0..4)
            .map(|i| Player {
                name: format!("p{i}"),
                steamid: Some(i),
                crosshair: None,
            })
            .collect();
        let rows = vec![
            (0, sample(0, 300.0, true, false)),
            (0, sample(1, 100.0, false, false)),
            (0, sample(2, 200.0, true, false)),
            (0, sample(3, 400.0, true, true)),
        ];
        let tl = Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![]);
        let mut poses = Vec::new();
        tl.players_at(Tick::new(0.0), &mut poses);
        let o = [0.0, 0.0, 40.0];
        // The dead player at 100 is skipped; 200 is nearer than 300.
        assert_eq!(pick_player(&poses, o, [1.0, 0.0, 0.0]), Some(2));
        // Missing everyone.
        assert_eq!(pick_player(&poses, o, [0.0, 1.0, 0.0]), None);
        // At 60 u high only the standing players are hit, crouched one not.
        assert_eq!(
            pick_player(&poses, [400.0, -100.0, 60.0], [0.0, 1.0, 0.0]),
            None
        );
        assert_eq!(
            pick_player(&poses, [300.0, -100.0, 60.0], [0.0, 1.0, 0.0]),
            Some(0)
        );
    }
}
