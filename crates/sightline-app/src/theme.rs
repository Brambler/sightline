//! Brand colours, type and widget styling (docs/branding.md, "Graphite and
//! ember") for egui and the viewport.
//!
//! The UI is five graphite surfaces that step up in light (`S0`..`S4`), all
//! tinted the same cool blue, with orange kept rare: the playhead, selection
//! outlines, the selected key and one solid primary button per screen.
//! Warnings are yellow and T players a pale sand, so nothing else on screen
//! shares the camera path's orange.

use bevy::prelude::Color;
use bevy_egui::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};
use sightline_demo::Team;

/// `#0B0D10` deepest surface: text fields, timeline bed, status bar.
pub const S0: (u8, u8, u8) = (0x0B, 0x0D, 0x10);
/// `#121519` panels.
pub const S1: (u8, u8, u8) = (0x12, 0x15, 0x19);
/// `#191D22` cards, popovers, windows.
pub const S2: (u8, u8, u8) = (0x19, 0x1D, 0x22);
/// `#222831` controls at rest.
pub const S3: (u8, u8, u8) = (0x22, 0x28, 0x31);
/// `#2C333D` controls hovered.
pub const S4: (u8, u8, u8) = (0x2C, 0x33, 0x3D);
/// `#1A1E23` the 3D viewport's clear colour, a step lighter than the panels
/// so the viewport reads as its own space.
pub const VIEWPORT: (u8, u8, u8) = (0x1A, 0x1E, 0x23);
/// `#2A3039` 1 px borders and separators.
pub const LINE: (u8, u8, u8) = (0x2A, 0x30, 0x39);
/// `#E9ECEF` text.
pub const TEXT: (u8, u8, u8) = (0xE9, 0xEC, 0xEF);
/// `#98A2AE` secondary text.
pub const MUTED: (u8, u8, u8) = (0x98, 0xA2, 0xAE);
/// `#F5F3EE` keyframe dots, as in the logo.
pub const KEY_DOT: (u8, u8, u8) = (0xF5, 0xF3, 0xEE);
/// `#FFB020` accent gradient start (amber).
pub const ACCENT_START: (u8, u8, u8) = (0xFF, 0xB0, 0x20);
/// `#FF6A13` accent gradient end (orange): playhead, selection, primary.
pub const ACCENT: (u8, u8, u8) = (0xFF, 0x6A, 0x13);
/// `#1B0E05` text on a solid accent fill.
pub const ON_ACCENT: (u8, u8, u8) = (0x1B, 0x0E, 0x05);

/// `#42D392` success.
pub const OK: Color32 = Color32::from_rgb(0x42, 0xD3, 0x92);
/// `#F7C948` warning.
pub const WARN: Color32 = Color32::from_rgb(0xF7, 0xC9, 0x48);
/// `#FF5C5C` error.
pub const ERROR: Color32 = Color32::from_rgb(0xFF, 0x5C, 0x5C);

/// `#E8CF8A` T side: a pale sand, apart from the path's orange.
pub const TEAM_T: Color = Color::srgb(0.910, 0.812, 0.541);
/// `#79A8F2` CT side.
pub const TEAM_CT: Color = Color::srgb(0.475, 0.659, 0.949);
pub const TEAM_NONE: Color = Color::srgb(0.6, 0.6, 0.6);
pub const GRID: Color = Color::srgba(0.91, 0.93, 0.94, 0.10);

/// Height of toolbar and primary buttons.
pub const BUTTON_HEIGHT: f32 = 28.0;
/// Corner radius of buttons, fields and cards.
pub const CORNER: u8 = 6;

/// Name of the SemiBold family (`FontFamily::Name`), for headings and card
/// titles.
pub const SEMIBOLD: &str = "inter-semibold";

pub const fn egui_rgb((r, g, b): (u8, u8, u8)) -> Color32 {
    Color32::from_rgb(r, g, b)
}

pub fn bevy_rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::srgb_u8(r, g, b)
}

/// `rgb` at `alpha` (0-255), premultiplied for egui.
pub fn tint((r, g, b): (u8, u8, u8), alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, alpha)
}

pub fn team_arrow(team: Team) -> Color {
    match team {
        Team::T => Color::srgb(1.0, 0.93, 0.72),
        Team::Ct => Color::srgb(0.70, 0.83, 1.0),
        Team::None => Color::srgb(0.85, 0.85, 0.85),
    }
}

pub fn team_egui(team: Team) -> Color32 {
    match team {
        Team::T => Color32::from_rgb(0xE8, 0xCF, 0x8A),
        Team::Ct => Color32::from_rgb(0x79, 0xA8, 0xF2),
        Team::None => egui_rgb(MUTED),
    }
}

fn widget(
    fill: (u8, u8, u8),
    stroke: (u8, u8, u8),
    text: (u8, u8, u8),
) -> egui::style::WidgetVisuals {
    egui::style::WidgetVisuals {
        bg_fill: egui_rgb(fill),
        weak_bg_fill: egui_rgb(fill),
        bg_stroke: Stroke::new(1.0, egui_rgb(stroke)),
        corner_radius: CornerRadius::same(CORNER),
        fg_stroke: Stroke::new(1.5, egui_rgb(text)),
        expansion: 0.0,
    }
}

/// Dark visuals with the brand palette.
pub fn visuals() -> egui::Visuals {
    let accent = egui_rgb(ACCENT);
    let mut v = egui::Visuals::dark();
    v.panel_fill = egui_rgb(S1);
    v.window_fill = egui_rgb(S2);
    v.window_stroke = Stroke::new(1.0, egui_rgb(LINE));
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(CORNER + 2);
    v.window_shadow = egui::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(110),
    };
    v.popup_shadow = egui::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(90),
    };
    v.extreme_bg_color = egui_rgb(S0);
    v.text_edit_bg_color = Some(egui_rgb(S0));
    v.code_bg_color = egui_rgb(S0);
    v.faint_bg_color = egui_rgb(S2);
    v.override_text_color = Some(egui_rgb(TEXT));
    v.weak_text_color = Some(egui_rgb(MUTED));
    v.hyperlink_color = accent;
    v.warn_fg_color = WARN;
    v.error_fg_color = ERROR;
    v.selection.bg_fill = tint(ACCENT, 46);
    v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(0xFF, 0xB8, 0x8A));
    v.text_cursor.stroke = Stroke::new(2.0, accent);

    let w = &mut v.widgets;
    w.noninteractive = widget(S1, LINE, TEXT);
    w.inactive = widget(S3, LINE, TEXT);
    w.hovered = widget(S4, (0x3A, 0x42, 0x4D), TEXT);
    w.active = widget((0x34, 0x3C, 0x47), ACCENT, TEXT);
    w.open = widget(S3, (0x3A, 0x42, 0x4D), TEXT);
    v
}

/// Windows fonts tried, in order, for characters neither Inter nor egui's own
/// fonts have, mostly in player names: file in the fonts folder, face index
/// in the file (`.ttc` collections hold several), and what it adds.
const SYSTEM_FALLBACKS: &[(&str, u32)] = &[
    // Latin, Greek and Cyrillic extensions, Arabic, Hebrew, Armenian, Georgian.
    ("segoeui.ttf", 0),
    // Symbols and a few more scripts.
    ("seguisym.ttf", 0),
    // Microsoft YaHei: Chinese, plus Japanese kana.
    ("msyh.ttc", 0),
    // Malgun Gothic: Korean.
    ("malgun.ttf", 0),
    // Nirmala UI: Indian scripts.
    ("Nirmala.ttc", 0),
    // Leelawadee UI: Thai, Lao, Khmer.
    ("LeelawUI.ttf", 0),
];

/// A system font egui can use: its name in `FontDefinitions` and its bytes.
struct Fallback {
    name: String,
    index: u32,
    bytes: &'static [u8],
}

/// Reads the [`SYSTEM_FALLBACKS`] that exist in `dir` and parse. A missing or
/// unreadable file is skipped: egui panics on a font it can't parse, so each
/// is checked first.
fn read_fallbacks(dir: &std::path::Path, list: &[(&str, u32)]) -> Vec<Fallback> {
    list.iter()
        .filter_map(|&(file, index)| {
            let bytes = std::fs::read(dir.join(file)).ok()?;
            if skrifa::FontRef::from_index(&bytes, index).is_err() {
                bevy::log::warn!("skipping fallback font {file}: it doesn't parse");
                return None;
            }
            Some(Fallback {
                name: format!("system:{file}"),
                index,
                // Read once per run (`system_fallbacks`) and kept for its
                // life, so egui can borrow it instead of copying it.
                bytes: Box::leak(bytes.into_boxed_slice()),
            })
        })
        .collect()
}

/// The system fallback fonts, read once from Windows' fonts folder
/// (`%WINDIR%\Fonts`). Empty where there is none.
fn system_fallbacks() -> &'static [Fallback] {
    static FALLBACKS: std::sync::OnceLock<Vec<Fallback>> = std::sync::OnceLock::new();
    FALLBACKS.get_or_init(|| {
        let Some(windir) = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot"))
        else {
            return Vec::new();
        };
        let dir = std::path::Path::new(&windir).join("Fonts");
        let found = read_fallbacks(&dir, SYSTEM_FALLBACKS);
        let mib = found.iter().map(|f| f.bytes.len()).sum::<usize>() as f64 / 1048576.0;
        bevy::log::info!("{} fallback fonts ({mib:.1} MiB)", found.len());
        found
    })
}

/// Inter for text (Regular, plus SemiBold as [`SEMIBOLD`]); egui's built-in
/// monospace stays for ticks and times. Behind them, egui's own fonts, then
/// Windows' fonts for scripts none of those cover (player names in Chinese,
/// Korean, Thai and so on).
pub fn fonts() -> egui::FontDefinitions {
    with_fallbacks(system_fallbacks())
}

fn with_fallbacks(system: &[Fallback]) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".into(),
        egui::FontData::from_static(include_bytes!("../../../assets/fonts/Inter-Regular.ttf"))
            .into(),
    );
    fonts.font_data.insert(
        SEMIBOLD.into(),
        egui::FontData::from_static(include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf"))
            .into(),
    );
    // Inter first; egui's own fonts stay behind it for the symbols Inter lacks.
    let fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut proportional = vec!["inter".to_string()];
    proportional.extend(fallback.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);
    let mut semibold = vec![SEMIBOLD.to_string()];
    semibold.extend(fallback);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), semibold);
    // System fonts last, so egui's own icons and Inter's look stay first.
    for f in system {
        fonts.font_data.insert(
            f.name.clone(),
            egui::FontData {
                index: f.index,
                ..egui::FontData::from_static(f.bytes)
            }
            .into(),
        );
    }
    for family in [
        FontFamily::Proportional,
        FontFamily::Monospace,
        FontFamily::Name(SEMIBOLD.into()),
    ] {
        let list = fonts.families.entry(family).or_default();
        list.extend(system.iter().map(|f| f.name.clone()));
    }
    fonts
}

/// The SemiBold font at `size`.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Whether the theme's fonts are in use yet. `set_fonts` takes effect from
/// the next pass, and drawing with `semibold` before then panics; anything
/// that may draw before `ui`'s first pass (the start screen, the tour)
/// waits for this.
pub fn fonts_ready(ctx: &egui::Context) -> bool {
    ctx.fonts(|f| {
        f.definitions()
            .families
            .contains_key(&FontFamily::Name(SEMIBOLD.into()))
    })
}

/// Type scale and spacing.
pub fn style(style: &mut egui::Style) {
    use FontFamily::{Monospace, Proportional};
    style.text_styles = [
        (TextStyle::Small, FontId::new(11.0, Proportional)),
        (TextStyle::Body, FontId::new(13.5, Proportional)),
        (TextStyle::Button, FontId::new(13.5, Proportional)),
        (TextStyle::Heading, semibold(17.0)),
        (TextStyle::Monospace, FontId::new(12.5, Monospace)),
    ]
    .into();
    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(8.0, 6.0);
    s.button_padding = egui::vec2(10.0, 4.0);
    s.interact_size = egui::vec2(40.0, 22.0);
    s.menu_margin = egui::Margin::same(6);
    s.window_margin = egui::Margin::same(12);
    style.animation_time = ANIMATION_TIME;
}

/// Apply the theme to an egui context. Call once.
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, visuals());
    ctx.style_mut_of(egui::Theme::Dark, style);
}

/// A solid accent button with dark text: the one primary action on screen.
/// Hover and press lighten and darken the fill.
pub fn primary_button(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    primary_button_sized(ui, text, egui::vec2(0.0, BUTTON_HEIGHT))
}

/// [`primary_button`] with a minimum size.
pub fn primary_button_sized(
    ui: &mut egui::Ui,
    text: impl Into<egui::WidgetText>,
    min: egui::Vec2,
) -> egui::Response {
    // The hover fill eases in over HOVER_TIME and the button lifts by
    // LIFT px. Whether it is hovered is known only after it is laid out, so
    // the animation follows last frame's hover (kept in temp memory).
    let key = ui.next_auto_id().with("primary-hover");
    let was_hovered = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let t = ui
        .ctx()
        .animate_bool_with_time(key, was_hovered, HOVER_TIME * motion_scale(ui.ctx()));
    let lift = egui::emath::TSTransform::from_translation(egui::vec2(0.0, -LIFT * t));
    let response = ui
        .with_visual_transform(lift, |ui| {
            let v = ui.visuals_mut();
            let on = egui_rgb(ON_ACCENT);
            v.override_text_color = Some(on);
            let hover = mix(ACCENT, ACCENT_HOVER, t);
            for (w, fill) in [
                (&mut v.widgets.inactive, hover),
                (&mut v.widgets.hovered, hover),
                (&mut v.widgets.active, (0xE8, 0x5A, 0x0A)),
            ] {
                w.bg_fill = egui_rgb(fill);
                w.weak_bg_fill = egui_rgb(fill);
                w.bg_stroke = Stroke::NONE;
                w.fg_stroke.color = on;
                w.expansion = 0.0;
            }
            v.widgets.noninteractive.fg_stroke.color = on;
            ui.add(egui::Button::new(text).min_size(min))
        })
        .inner;
    let hovered = response.hovered() && response.enabled();
    ui.ctx().data_mut(|d| d.insert_temp(key, hovered));
    response
}

/// The primary button's fill under the pointer.
const ACCENT_HOVER: (u8, u8, u8) = (0xFF, 0x85, 0x3D);
/// How long the primary button's hover takes to ease in (proposal: 100 ms).
pub const HOVER_TIME: f32 = 0.1;
/// How far a hovered primary button lifts, in points.
const LIFT: f32 = 1.0;

/// Linear mix of two colours, `t` in 0..=1.
fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let ch = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    (ch(a.0, b.0), ch(a.1, b.1), ch(a.2, b.2))
}

// ---- Motion (UI Phase 4) ----
//
// Every animation is on-screen only: none of them touches playback time,
// the path preview's pose or a render. Each lasts 120-250 ms. Reduce motion
// (Settings > Interface) sets egui's `animation_time` to 0, which turns off
// egui's own (card slides) and, through [`motion`], ours.

/// egui's `animation_time` with motion on: collapsing cards slide over it.
pub const ANIMATION_TIME: f32 = 0.18;

/// Turn the UI's motion on or off (Reduce motion). Cheap; call every frame.
pub fn set_motion(ctx: &egui::Context, on: bool) {
    let want = if on { ANIMATION_TIME } else { 0.0 };
    if (ctx.global_style().animation_time - want).abs() > f32::EPSILON {
        ctx.all_styles_mut(|s| s.animation_time = want);
    }
}

/// Whether animations are on (Reduce motion is off).
pub fn motion(ctx: &egui::Context) -> bool {
    ctx.global_style().animation_time > 0.0
}

/// 1 with motion on, 0 with Reduce motion: multiply an animation's duration
/// by it, so `animate_*_with_time` jumps straight to the target.
pub fn motion_scale(ctx: &egui::Context) -> f32 {
    if motion(ctx) { 1.0 } else { 0.0 }
}

/// One breath of the slow pulse on things waiting for the user ("needs 1
/// more key", Render running), seconds.
pub const BREATHE_PERIOD: f64 = 1.6;

/// The slow pulse's opacity now, between 0.55 and 1. Always 1 with Reduce
/// motion; otherwise it asks for frames at `redraw::SLOW_WAKE`.
pub fn breathe(ui: &egui::Ui) -> f32 {
    if !motion(ui.ctx()) {
        return 1.0;
    }
    crate::redraw::animate_slowly(ui.ctx());
    breathe_at(ui.input(|i| i.time))
}

/// [`breathe`] at time `t`: full at 0, faintest half a period later.
pub fn breathe_at(t: f64) -> f32 {
    let phase = (t / BREATHE_PERIOD).fract() * std::f64::consts::TAU;
    (0.775 + 0.225 * phase.cos()) as f32
}

/// A toolbar button: [`BUTTON_HEIGHT`] tall.
pub fn big_button(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(egui::Button::new(text).min_size(egui::vec2(0.0, BUTTON_HEIGHT)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breathe_stays_gentle() {
        assert!((breathe_at(0.0) - 1.0).abs() < 1e-6);
        assert!((breathe_at(BREATHE_PERIOD / 2.0) - 0.55).abs() < 1e-6);
        for i in 0..100 {
            let a = breathe_at(f64::from(i) * 0.037);
            assert!((0.55..=1.0).contains(&a));
        }
    }

    /// WCAG relative luminance of an sRGB colour.
    fn luminance((r, g, b): (u8, u8, u8)) -> f64 {
        let ch = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(r) + 0.7152 * ch(g) + 0.0722 * ch(b)
    }

    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn surfaces_step_up_in_light() {
        let steps = [S0, S1, S2, S3, S4];
        for pair in steps.windows(2) {
            assert!(luminance(pair[0]) < luminance(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn text_reads_on_every_surface() {
        for s in [S0, S1, S2, S3, S4] {
            assert!(contrast(TEXT, s) >= 7.0, "text on {s:?}");
            assert!(contrast(MUTED, s) >= 4.5, "muted on {s:?}");
        }
        // Dark text on the solid accent (primary buttons).
        assert!(contrast(ON_ACCENT, ACCENT) >= 4.5);
    }

    #[test]
    fn fonts_have_inter_first() {
        let f = fonts();
        assert_eq!(f.families[&FontFamily::Proportional][0], "inter");
        assert_eq!(f.families[&FontFamily::Name(SEMIBOLD.into())][0], SEMIBOLD);
        // egui's own fonts stay as fallbacks for symbols Inter lacks.
        assert!(f.families[&FontFamily::Proportional].len() > 1);
    }

    #[test]
    fn system_fallbacks_skip_missing_and_bad_fonts_and_come_last() {
        let dir = std::env::temp_dir().join(format!("sightline-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Inter stands in for a real system font; a file that isn't a font
        // must be skipped, or egui would panic on it.
        std::fs::write(
            dir.join("good.ttf"),
            include_bytes!("../../../assets/fonts/Inter-Regular.ttf"),
        )
        .unwrap();
        std::fs::write(dir.join("bad.ttf"), b"not a font").unwrap();
        let found = read_fallbacks(
            &dir,
            &[
                ("missing.ttf", 0),
                ("bad.ttf", 0),
                ("good.ttf", 0),
                ("good.ttf", 5),
            ],
        );
        std::fs::remove_dir_all(&dir).ok();
        // A face index past the end of the file doesn't parse either.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "system:good.ttf");

        let plain = with_fallbacks(&[]);
        let f = with_fallbacks(&found);
        assert!(f.font_data.contains_key("system:good.ttf"));
        for family in [
            FontFamily::Proportional,
            FontFamily::Monospace,
            FontFamily::Name(SEMIBOLD.into()),
        ] {
            let list = &f.families[&family];
            // Everything that was there stays first, in order; the system
            // font goes last.
            assert_eq!(list[..list.len() - 1], plain.families[&family][..]);
            assert_eq!(list.last().unwrap(), "system:good.ttf");
        }
    }

    #[test]
    fn egui_accepts_the_fonts() {
        // set_fonts panics on a font that doesn't parse; the real system
        // fonts (on Windows) and a layout through them must not.
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts());
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label("Ünïcödé 中文 日本語 한국어 ไทย हिन्दी");
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn system_fallbacks_cover_other_scripts() {
        use skrifa::MetadataProvider;
        let system = system_fallbacks();
        if system.is_empty() {
            return; // Not Windows: nothing to check.
        }
        // Chinese, Japanese kana, Korean, Thai, Devanagari, Arabic.
        for c in ['中', 'あ', '한', 'ไ', 'ह', 'ع'] {
            let covered = system.iter().any(|f| {
                skrifa::FontRef::from_index(f.bytes, f.index)
                    .is_ok_and(|font| font.charmap().map(c).is_some())
            });
            assert!(covered, "no system fallback font has {c:?}");
        }
    }
}
