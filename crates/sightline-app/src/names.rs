//! Names over players (Show ▾ > Player names, saved as `player_names`, off
//! by default): each living player's name, in the team colour, a little
//! above their head in the 3D viewport. egui paints them after the panels,
//! clipped to the viewport, so they never reach the key preview, the
//! Angles tiles or a recording.
//!
//! A name is projected through the viewport camera; one behind the camera
//! (or past its near or far plane) is skipped, and so is the player the
//! viewport looks out of (`PathView::inside_player`, Player view's eyes).
//! The text comes from [`label`], the one place the editor names a player:
//! the project's custom name, else their own. Replace names (Player N) is
//! for recordings and the HUD mock-up that previews one, not the editor.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use sightline_demo::{PlayerPose, Timeline};

use crate::camera::{PathView, ViewportCamera, ViewportRect};
use crate::demo::DemoTimeline;
use crate::playback::Playback;
use crate::project::Document;
use crate::scene::{SceneView, world_pos};
use crate::theme;

/// How far above the eyes the name sits, Source units.
const ABOVE_EYES: f64 = 16.0;

pub struct NamesPlugin;

impl Plugin for NamesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(EguiPrimaryContextPass, draw.after(crate::ui::UiPass));
    }
}

/// The name the editor shows for timeline player `index`.
pub fn label(doc: &Document, tl: &Timeline, index: u16) -> String {
    editor_name(&tl.players, Some(index), &doc.names)
}

/// The one rule for names in the editor (lists, the timeline, highlights,
/// menus, names over players, Player view): the project's custom name, else
/// the player's own. Replace names applies only to recordings and the HUD
/// mock-up (`hud_preview::shown_name` with `replace`).
pub fn editor_name(
    players: &[sightline_demo::Player],
    index: Option<u16>,
    names: &sightline_core::names::PlayerNames,
) -> String {
    crate::hud_preview::shown_name(players, index, false, names)
}

/// Where a name is anchored: above the eyes of a living player.
fn anchor(pose: &PlayerPose) -> [f64; 3] {
    let [x, y, z] = pose.eye();
    [x, y, z + ABOVE_EYES]
}

/// The players to name: alive, and not the one whose eyes the viewport
/// shows.
fn named(poses: &[PlayerPose], inside: Option<u16>) -> impl Iterator<Item = &PlayerPose> {
    poses
        .iter()
        .filter(move |p| p.alive && Some(p.player) != inside)
}

#[allow(clippy::too_many_arguments)]
fn draw(
    mut contexts: EguiContexts,
    scene: Res<SceneView>,
    demo: Option<Res<DemoTimeline>>,
    playback: Res<Playback>,
    doc: Res<Document>,
    view: Res<PathView>,
    rect: Res<ViewportRect>,
    camera: Single<(&Camera, &GlobalTransform), With<ViewportCamera>>,
    mut poses: Local<Vec<PlayerPose>>,
) -> bevy::prelude::Result {
    let Some(demo) = demo.filter(|_| scene.names && !rect.covered) else {
        return Ok(());
    };
    let ctx = contexts.ctx_mut()?.clone();
    let zoom = ctx.zoom_factor();
    let clip = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y) / zoom,
        egui::pos2(rect.max.x, rect.max.y) / zoom,
    );
    if clip.width() < 1.0 || clip.height() < 1.0 {
        return Ok(());
    }
    let painter = ctx
        .layer_painter(egui::LayerId::background())
        .with_clip_rect(clip);
    let (camera, gt) = *camera;
    let tl = &demo.0;
    tl.players_at(playback.tick, &mut poses);
    let font = egui::FontId::proportional(12.0);
    for pose in named(&poses, view.inside_player()) {
        let Ok(at) = camera.world_to_viewport(gt, world_pos(anchor(pose))) else {
            continue;
        };
        let at = egui::pos2(at.x, at.y) / zoom;
        if !clip.contains(at) {
            continue;
        }
        let colour = theme::team_egui(pose.team);
        let galley = painter.layout_no_wrap(label(&doc, tl, pose.player), font.clone(), colour);
        let r = egui::Align2::CENTER_BOTTOM.anchor_size(at, galley.size());
        painter.rect_filled(
            r.expand2(egui::vec2(4.0, 1.0)),
            3,
            egui::Color32::from_black_alpha(150),
        );
        painter.galley(r.min, galley, colour);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_demo::{DemoInfo, Player, PlayerSample, Team};

    fn sample(player: u16, alive: bool) -> PlayerSample {
        PlayerSample {
            player,
            team: Team::Ct,
            alive,
            pos: [10.0, 20.0, 30.0],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: sightline_demo::NO_AGENT,
            weapon: sightline_demo::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: sightline_demo::STANDING_EYE,
        }
    }

    #[test]
    fn names_skip_the_dead_and_the_eyes_shown_and_ignore_replace_names() {
        let players = (0..3)
            .map(|i| Player {
                name: format!("p{i}"),
                steamid: Some(100 + i),
                crosshair: None,
            })
            .collect();
        let rows = vec![
            (0, sample(0, true)),
            (0, sample(1, false)),
            (0, sample(2, true)),
        ];
        let tl = Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![]);
        let mut poses = Vec::new();
        tl.players_at(sightline_core::Tick::new(0.0), &mut poses);
        let who: Vec<u16> = named(&poses, None).map(|p| p.player).collect();
        assert_eq!(who, [0, 2]);
        let who: Vec<u16> = named(&poses, Some(2)).map(|p| p.player).collect();
        assert_eq!(who, [0]);
        let a = anchor(&poses[0]);
        assert_eq!(
            a[2],
            30.0 + f64::from(sightline_demo::STANDING_EYE) + ABOVE_EYES
        );

        let mut doc = Document::default();
        assert_eq!(label(&doc, &tl, 2), "p2");
        // Replace names is for recordings: the editor keeps real names.
        doc.render.visuals.settings.replace_names = true;
        assert_eq!(label(&doc, &tl, 2), "p2");
        // A custom name shows everywhere.
        assert!(doc.names.set(102, "Entry"));
        assert_eq!(label(&doc, &tl, 2), "Entry");
        assert_eq!(label(&doc, &tl, 1), "p1");
    }
}
