//! The debug overlay (F3, or `--debug-overlay`): the playback tick and the
//! pose the viewport shows, printed over the viewport in the same layout as
//! the `[sightline] tick …` lines the render script writes to the CS2
//! console once a second while recording. Put the two side by side to check
//! that a recording matches the preview, frame and tick.

use bevy::prelude::{
    App, ButtonInput, IntoScheduleConfigs, KeyCode, Plugin, Res, ResMut, Resource, Single, Update,
    not,
};
use bevy_egui::input::egui_wants_any_keyboard_input;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use sightline_core::{QEulerAngles, Tick, TickRate};

use crate::bindings::{Action, Bindings};
use crate::camera::{FlyCam, PathView, ViewportRect};
use crate::demo::{AppConfig, DemoTimeline};
use crate::playback::Playback;

pub struct OverlayPlugin;

impl Plugin for OverlayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DebugOverlay>()
            .add_systems(Update, toggle.run_if(not(egui_wants_any_keyboard_input)))
            .add_systems(EguiPrimaryContextPass, draw);
    }
}

/// Whether the overlay is showing.
#[derive(Resource, Debug, Default)]
pub struct DebugOverlay {
    pub shown: bool,
    /// `--debug-overlay` has been applied.
    init: bool,
}

fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<Bindings>,
    cfg: Res<AppConfig>,
    mut overlay: ResMut<DebugOverlay>,
) {
    if !overlay.init {
        overlay.init = true;
        overlay.shown = cfg.0.debug_overlay;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if bindings
        .fired(|k| keys.just_pressed(k), shift, ctrl, alt)
        .contains(&Action::DebugOverlay)
    {
        overlay.shown = !overlay.shown;
    }
}

/// The overlay text: the same fields, order and precision as the render
/// script's console line, plus where each value comes from.
pub fn overlay_lines(
    tick: Tick,
    rate: TickRate,
    path_camera: bool,
    pos: [f64; 3],
    ang: QEulerAngles,
    fov: f64,
) -> Vec<String> {
    vec![
        format!(
            "tick {:.2}  t {:.4}  ({} Hz)",
            tick.0,
            rate.seconds(tick),
            rate.hz()
        ),
        format!("pos {:.2} {:.2} {:.2}", pos[0], pos[1], pos[2]),
        format!(
            "ang {:.2} {:.2} {:.2}  fov {:.2}",
            ang.pitch, ang.yaw, ang.roll, fov
        ),
        if path_camera {
            "path camera, framed 16:9 like the 1920x1080 CS2 window".into()
        } else {
            "free camera".into()
        },
    ]
}

/// The grenade counts at the playhead (moved here from the old scene card).
pub fn grenade_line(flying: usize, effects: usize) -> String {
    format!("grenades in flight {flying}  smokes/fires {effects}")
}

fn draw(
    mut contexts: EguiContexts,
    overlay: Res<DebugOverlay>,
    rect: Res<ViewportRect>,
    playback: Res<Playback>,
    view: Res<PathView>,
    cam: Single<&FlyCam>,
    demo: Option<Res<DemoTimeline>>,
) -> bevy::prelude::Result {
    if !overlay.shown {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?.clone();
    let rate = demo
        .as_ref()
        .map_or(TickRate::CS2_DEMO, |d| d.0.tick_rate());
    let mut lines = match &view.pose {
        Some(p) => overlay_lines(playback.tick, rate, true, p.pos, p.game_angles(), p.fov),
        None => {
            let ang = QEulerAngles {
                pitch: cam.pitch,
                yaw: cam.yaw,
                roll: 0.0,
            };
            overlay_lines(playback.tick, rate, false, cam.pos, ang, cam.fov)
        }
    };
    if let Some(d) = &demo {
        lines.push(grenade_line(
            d.0.grenades_at(playback.tick).count(),
            d.0.effects_at(playback.tick).count(),
        ));
    }
    // Top left of the frame the viewport shows.
    let size = rect.max - rect.min;
    let (min, _) = if view.pose.is_some() {
        crate::camera::letterbox(rect.min, size, view.frame_aspect())
    } else {
        (rect.min, size)
    };
    egui::Area::new("debug-overlay".into())
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(min.x + 8.0, min.y + 8.0))
        .interactable(false)
        .show(&ctx, |ui| {
            egui::Frame::new()
                .fill(egui::Color32::from_black_alpha(170))
                .inner_margin(6.0)
                .corner_radius(3.0)
                .show(ui, |ui| {
                    for l in &lines {
                        // One line each, like the console line; never wrapped.
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(l)
                                    .monospace()
                                    .color(egui::Color32::WHITE),
                            )
                            .extend(),
                        );
                    }
                });
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_render_script_console_line() {
        let ang = QEulerAngles {
            pitch: 10.0,
            yaw: -90.5,
            roll: 0.0,
        };
        let l = overlay_lines(
            Tick(2000.0),
            TickRate::CS2_DEMO,
            true,
            [1.0, 2.5, -3.0],
            ang,
            90.0,
        );
        assert_eq!(l[0], "tick 2000.00  t 31.2500  (64 Hz)");
        // Same fields and precision as the script's
        // `pos x y z ang rX rY rZ fov f` (script.rs).
        assert_eq!(l[1], "pos 1.00 2.50 -3.00");
        assert_eq!(l[2], "ang 10.00 -90.50 0.00  fov 90.00");
    }
}
