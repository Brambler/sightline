//! Composition guides: lines egui paints over a camera's frame (the path
//! camera and Player view, the key preview and its Pop out, and, if asked,
//! the Angles tiles). Only egui draws them, so they never reach a
//! recording, which CS2 makes by itself.
//!
//! - Rule of thirds, a centre cross, the two diagonals and the golden-ratio
//!   ("phi") grid at 1/φ² and 1/φ of the width and height (0.382, 0.618).
//! - Safe areas, centred: action safe 93% and title safe 90% of the frame's
//!   width and height (SMPTE ST 2046-1:2009 for 16:9 television; EBU R 95
//!   gives the same 93% "action" and 90% "graphics" safe areas; research
//!   §31.1).
//! - An aspect mask: the frame outside a 2.39:1, 1.85:1, 4:5, 1:1 or 9:16
//!   crop is darkened, centred (a crop is how a 16:9 recording becomes any
//!   of those in an edit).
//! - Level: a line through the centre along the world's horizon as the
//!   camera shows it (from the shown rotation, so it tilts with roll), with
//!   the pose's roll and pitch in Source degrees.
//!
//! The choices are saved in `settings.ron` (`guides`). One rebindable
//! action (`Action::ToggleGuides`, G by default) turns them all on or off.

use bevy::prelude::*;
use bevy_egui::egui;
use bevy_egui::input::EguiWantsInput;
use serde::{Deserialize, Serialize};
use sightline_core::CamPose;

use crate::bindings::{Action, Bindings};
use crate::camera::shown_from_source;
use crate::scene::SceneView;
use crate::settings::UserSettingsFile;
use crate::theme;

/// Action safe: the share of the frame's width and height (SMPTE ST
/// 2046-1, EBU R 95).
pub const ACTION_SAFE: f32 = 0.93;
/// Title (graphics) safe: the share of the frame's width and height.
pub const TITLE_SAFE: f32 = 0.90;
/// 1/φ, the golden ratio's larger part.
pub const PHI_INV: f32 = 0.618_034;
/// Within this many degrees of level the level line turns green.
pub const LEVEL_DEG: f64 = 0.5;

/// A crop the frame can be masked to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mask {
    /// 2.39:1, anamorphic widescreen.
    Scope,
    /// 1.85:1, flat widescreen.
    Flat,
    /// 4:5, a portrait feed post.
    Portrait,
    /// 1:1.
    Square,
    /// 9:16, a vertical video.
    Vertical,
}

impl Mask {
    pub const ALL: [Mask; 5] = [
        Self::Scope,
        Self::Flat,
        Self::Portrait,
        Self::Square,
        Self::Vertical,
    ];

    /// Width / height.
    pub fn aspect(self) -> f32 {
        match self {
            Self::Scope => 2.39,
            Self::Flat => 1.85,
            Self::Portrait => 0.8,
            Self::Square => 1.0,
            Self::Vertical => 9.0 / 16.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Scope => "2.39:1",
            Self::Flat => "1.85:1",
            Self::Portrait => "4:5",
            Self::Square => "1:1",
            Self::Vertical => "9:16",
        }
    }
}

/// Which guides show (saved as `guides` in `settings.ron`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Guides {
    /// All guides on or off (`Action::ToggleGuides`).
    pub on: bool,
    pub thirds: bool,
    pub centre: bool,
    pub diagonals: bool,
    pub phi: bool,
    /// Action safe and title safe.
    pub safe: bool,
    pub mask: Option<Mask>,
    /// The level line and the roll and pitch readout.
    pub level: bool,
    /// Also on the Angles tiles.
    pub tiles: bool,
}

impl Default for Guides {
    fn default() -> Self {
        Self {
            on: false,
            thirds: true,
            centre: false,
            diagonals: false,
            phi: false,
            safe: false,
            mask: None,
            level: true,
            tiles: false,
        }
    }
}

impl Guides {
    /// Whether anything would be drawn on a frame (`tile`: an Angles tile).
    pub fn shown(&self, tile: bool) -> bool {
        self.on && (!tile || self.tiles)
    }
}

pub struct GuidesPlugin;

impl Plugin for GuidesPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setting_to_view)
            .add_systems(Update, (toggle, view_to_setting).chain());
    }
}

fn setting_to_view(user: Option<Res<UserSettingsFile>>, mut view: ResMut<SceneView>) {
    if let Some(user) = user {
        view.guides = user.settings.guides;
        view.names = user.settings.player_names;
    }
}

/// Saves the guides and the names switch when they change (Show ▾, G).
fn view_to_setting(view: Res<SceneView>, user: Option<ResMut<UserSettingsFile>>) {
    let Some(mut user) = user else { return };
    if !view.is_changed()
        || (view.guides == user.settings.guides && view.names == user.settings.player_names)
    {
        return;
    }
    user.settings.guides = view.guides;
    user.settings.player_names = view.names;
    if let Err(e) = user.save() {
        warn!("could not save the guides setting: {e:#}");
    }
}

/// The toggle key, unless a text field has the keyboard.
fn toggle(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<Bindings>,
    egui: Option<Res<EguiWantsInput>>,
    mut view: ResMut<SceneView>,
) {
    if egui.is_some_and(|e| e.wants_any_keyboard_input()) {
        return;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    if bindings
        .fired(|k| keys.just_pressed(k), shift, ctrl, alt)
        .contains(&Action::ToggleGuides)
    {
        view.guides.on = !view.guides.on;
    }
}

/// `inner` (width / height) centred in `frame`, as large as fits.
pub fn fit(frame: egui::Rect, aspect: f32) -> egui::Rect {
    let w = frame.width().min(frame.height() * aspect);
    egui::Rect::from_center_size(frame.center(), egui::vec2(w, w / aspect))
}

/// The lines at fractions `at` across `frame`, vertical then horizontal.
fn grid(frame: egui::Rect, at: &[f32]) -> Vec<[egui::Pos2; 2]> {
    let mut lines = Vec::new();
    for &f in at {
        let x = frame.left() + frame.width() * f;
        lines.push([egui::pos2(x, frame.top()), egui::pos2(x, frame.bottom())]);
    }
    for &f in at {
        let y = frame.top() + frame.height() * f;
        lines.push([egui::pos2(frame.left(), y), egui::pos2(frame.right(), y)]);
    }
    lines
}

/// The world horizon's direction on screen (egui: x right, y down) for a
/// camera turned by `rot` (renderer space, as `shown_from_source` gives).
pub fn horizon_dir(rot: Quat) -> egui::Vec2 {
    // World up in the camera's frame (x right, y up, -z forward).
    let up = rot.inverse() * Vec3::Y;
    // The horizon is across the up direction projected on the image.
    let d = egui::vec2(up.y, up.x);
    if d.length_sq() < 1e-12 {
        // Looking straight up or down: no horizon.
        egui::vec2(1.0, 0.0)
    } else {
        d.normalized()
    }
}

/// The darkened bars outside `mask` (width / height) in `frame`.
pub fn mask_bars(frame: egui::Rect, mask: f32) -> Vec<egui::Rect> {
    let inner = fit(frame, mask);
    [
        egui::Rect::from_min_max(frame.min, egui::pos2(frame.max.x, inner.min.y)),
        egui::Rect::from_min_max(egui::pos2(frame.min.x, inner.max.y), frame.max),
        egui::Rect::from_min_max(
            egui::pos2(frame.min.x, inner.min.y),
            egui::pos2(inner.min.x, inner.max.y),
        ),
        egui::Rect::from_min_max(
            egui::pos2(inner.max.x, inner.min.y),
            egui::pos2(frame.max.x, inner.max.y),
        ),
    ]
    .into_iter()
    .filter(|r| r.width() > 0.5 && r.height() > 0.5)
    .collect()
}

/// Paint the chosen guides over `frame`, the camera's picture, for `pose`
/// (Source; the level readout and line need it). `small`: a tile or the
/// key preview, with thinner lines and no labels but the level's.
pub fn paint(
    painter: &egui::Painter,
    frame: egui::Rect,
    guides: &Guides,
    pose: Option<CamPose>,
    small: bool,
) {
    if !guides.on || frame.width() < 8.0 || frame.height() < 8.0 {
        return;
    }
    let painter = painter.with_clip_rect(frame.intersect(painter.clip_rect()));
    let width = if small { 1.0 } else { 1.2 };
    let line = egui::Stroke::new(width, egui::Color32::from_white_alpha(120));
    let shadow = egui::Stroke::new(width + 1.0, egui::Color32::from_black_alpha(70));
    let draw = |a: egui::Pos2, b: egui::Pos2, stroke: egui::Stroke| {
        painter.line_segment([a, b], shadow);
        painter.line_segment([a, b], stroke);
    };
    let label = |at: egui::Pos2, text: &str, align: egui::Align2| {
        if !small {
            painter.text(
                at,
                align,
                text,
                egui::FontId::proportional(11.0),
                egui::Color32::from_white_alpha(170),
            );
        }
    };
    if let Some(mask) = guides.mask {
        for bar in mask_bars(frame, mask.aspect()) {
            painter.rect_filled(bar, 0, egui::Color32::from_black_alpha(150));
        }
        let inner = fit(frame, mask.aspect());
        painter.rect_stroke(inner, 0, line, egui::StrokeKind::Inside);
        label(
            inner.left_top() + egui::vec2(4.0, 3.0),
            mask.label(),
            egui::Align2::LEFT_TOP,
        );
    }
    if guides.thirds {
        for [a, b] in grid(frame, &[1.0 / 3.0, 2.0 / 3.0]) {
            draw(a, b, line);
        }
    }
    if guides.phi {
        let gold = egui::Stroke::new(width, theme::tint(theme::ACCENT, 170));
        for [a, b] in grid(frame, &[1.0 - PHI_INV, PHI_INV]) {
            draw(a, b, gold);
        }
    }
    if guides.diagonals {
        draw(frame.left_top(), frame.right_bottom(), line);
        draw(frame.right_top(), frame.left_bottom(), line);
    }
    if guides.centre {
        let c = frame.center();
        let r = (frame.width().min(frame.height()) * 0.04).max(5.0);
        draw(c - egui::vec2(r, 0.0), c + egui::vec2(r, 0.0), line);
        draw(c - egui::vec2(0.0, r), c + egui::vec2(0.0, r), line);
    }
    if guides.safe {
        for (share, name, corner) in [
            (ACTION_SAFE, "Action safe", egui::Align2::RIGHT_TOP),
            (TITLE_SAFE, "Title safe", egui::Align2::RIGHT_BOTTOM),
        ] {
            let r = egui::Rect::from_center_size(frame.center(), frame.size() * share);
            let stroke = egui::Stroke::new(
                width,
                egui::Color32::from_rgba_unmultiplied(120, 200, 255, 150),
            );
            painter.rect_stroke(r, 0, stroke, egui::StrokeKind::Middle);
            let at = if corner == egui::Align2::RIGHT_TOP {
                r.right_top() + egui::vec2(-4.0, 3.0)
            } else {
                r.right_bottom() - egui::vec2(4.0, 3.0)
            };
            label(at, name, corner);
        }
    }
    if guides.level
        && let Some(pose) = pose
    {
        let shown = shown_from_source(pose.pos, pose.rot, pose.fov);
        let d = horizon_dir(shown.rot);
        let e = pose.rot.to_euler();
        let level = e.roll.abs() < LEVEL_DEG;
        let colour = if level {
            egui::Color32::from_rgb(110, 220, 140)
        } else {
            egui::Color32::from_rgb(255, 196, 90)
        };
        let c = frame.center();
        let half = frame.width().min(frame.height()) * 0.3;
        let gap = half * 0.25;
        let stroke = egui::Stroke::new(width + 0.6, colour);
        draw(c - d * half, c - d * gap, stroke);
        draw(c + d * gap, c + d * half, stroke);
        let text = format!("Roll {:+.1}°  Pitch {:+.1}°", e.roll, e.pitch);
        let size = if small { 10.0 } else { 12.0 };
        // Above the HUD mock-up's tag line at the frame's foot.
        let at = egui::pos2(c.x, frame.bottom() - if small { 6.0 } else { 28.0 });
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(size), colour);
        let rect = egui::Align2::CENTER_BOTTOM.anchor_size(at, galley.size());
        painter.rect_filled(rect.expand(3.0), 3, egui::Color32::from_black_alpha(140));
        painter.galley(rect.min, galley, colour);
    }
}

/// The Guides section of Show ▾.
pub fn menu(ui: &mut egui::Ui, guides: &mut Guides, chord: &str) {
    let label = if chord.is_empty() {
        "Show guides".to_owned()
    } else {
        format!("Show guides ({chord})")
    };
    ui.checkbox(&mut guides.on, label)
        .on_hover_text("Over the camera's frame only; never in a recording");
    ui.add_enabled_ui(guides.on, |ui| {
        ui.indent("guides", |ui| {
            ui.checkbox(&mut guides.thirds, "Rule of thirds");
            ui.checkbox(&mut guides.centre, "Centre cross");
            ui.checkbox(&mut guides.diagonals, "Diagonals");
            ui.checkbox(&mut guides.phi, "Golden ratio (phi grid)")
                .on_hover_text("Lines at 38.2% and 61.8% of the width and height");
            ui.checkbox(&mut guides.safe, "Safe areas").on_hover_text(
                "Action safe 93% and title safe 90% of the frame (SMPTE ST 2046-1, EBU R 95)",
            );
            ui.checkbox(&mut guides.level, "Level and horizon")
                .on_hover_text("A line along the horizon, with the camera's roll and pitch");
            ui.horizontal(|ui| {
                ui.label("Crop");
                egui::ComboBox::from_id_salt("guides-mask")
                    .selected_text(guides.mask.map_or("None", Mask::label))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut guides.mask, None, "None");
                        for m in Mask::ALL {
                            ui.selectable_value(&mut guides.mask, Some(m), m.label());
                        }
                    });
            })
            .response
            .on_hover_text("Darken the frame outside a crop: how it looks cut to that shape");
            ui.checkbox(&mut guides.tiles, "On Angles tiles too");
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::{QEulerAngles, Quaternion};

    fn pose(pitch: f64, yaw: f64, roll: f64) -> CamPose {
        CamPose {
            pos: [0.0; 3],
            rot: Quaternion::from_euler(QEulerAngles::new(pitch, yaw, roll)),
            fov: 90.0,
        }
    }

    fn dir(p: CamPose) -> egui::Vec2 {
        horizon_dir(shown_from_source(p.pos, p.rot, p.fov).rot)
    }

    #[test]
    fn the_horizon_is_flat_when_level_and_tilts_with_roll() {
        for yaw in [0.0, 37.0, -120.0] {
            for pitch in [0.0, 20.0, -35.0] {
                let d = dir(pose(pitch, yaw, 0.0));
                assert!(d.y.abs() < 1e-4 && d.x > 0.99, "{pitch} {yaw}: {d:?}");
            }
        }
        // Rolled 10° one way and the other: tilted by 10° on screen,
        // opposite ways, whatever the yaw.
        for yaw in [0.0, 90.0] {
            let a = dir(pose(0.0, yaw, 10.0));
            let b = dir(pose(0.0, yaw, -10.0));
            let deg = |d: egui::Vec2| f64::from(d.y.atan2(d.x)).to_degrees();
            assert!((deg(a).abs() - 10.0).abs() < 0.01, "{}", deg(a));
            assert!((deg(a) + deg(b)).abs() < 0.01);
        }
    }

    #[test]
    fn masks_leave_the_crop_clear_and_safe_areas_are_centred() {
        let frame = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(1600.0, 900.0));
        for m in Mask::ALL {
            let inner = fit(frame, m.aspect());
            assert!((inner.width() / inner.height() - m.aspect()).abs() < 1e-3);
            assert!(frame.contains_rect(inner));
            assert!((inner.center() - frame.center()).length() < 1e-3);
            let bars: f32 = mask_bars(frame, m.aspect()).iter().map(|r| r.area()).sum();
            assert!((bars + inner.area() - frame.area()).abs() < 1.0, "{m:?}");
        }
        // 2.39:1 in 16:9 is letterboxed: bars above and below only.
        assert!(
            mask_bars(frame, 2.39)
                .iter()
                .all(|r| r.width() == frame.width())
        );
        // 9:16 is pillarboxed.
        assert!(
            mask_bars(frame, 9.0 / 16.0)
                .iter()
                .all(|r| r.height() == frame.height())
        );
        const { assert!(TITLE_SAFE < ACTION_SAFE && ACTION_SAFE < 1.0) };
    }

    #[test]
    fn old_settings_without_guides_read_with_defaults() {
        let g: Guides = ron::from_str("(on: true)").unwrap();
        assert!(g.on && g.thirds && !g.tiles && g.mask.is_none());
        let g: Guides = ron::from_str("(mask: Some(Vertical))").unwrap();
        assert_eq!(g.mask, Some(Mask::Vertical));
    }
}
