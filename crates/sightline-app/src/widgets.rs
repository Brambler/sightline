//! Small egui building blocks shared by the panels: inspector cards,
//! segmented controls, status chips and painted transport icons. Colours come from `theme` only.

use bevy_egui::egui::{self, Color32};

use crate::theme;

/// A collapsible inspector card: a raised surface with a title row, and
/// after the title an optional weak one-line summary (`note`, cut to fit)
/// so a closed card still says what is in it. With
/// `highlight` the edge eases to the accent (the Key card while a key is
/// selected). Returns the body's value when the card is open.
pub fn card<R>(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    note: Option<&str>,
    highlight: bool,
    default_open: bool,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let t = ui
        .ctx()
        .animate_bool_with_time(egui::Id::new(("card-edge", id)), highlight, 0.18);
    let edge = theme::egui_rgb(theme::LINE).lerp_to_gamma(theme::egui_rgb(theme::ACCENT), t);
    let out = egui::Frame::new()
        .fill(theme::egui_rgb(theme::S2))
        .stroke(egui::Stroke::new(1.0, edge))
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let text = if highlight {
                theme::egui_rgb(theme::TEXT)
            } else {
                ui.visuals().text_color()
            };
            let mut header = egui::text::LayoutJob::default();
            header.append(
                title,
                0.0,
                egui::TextFormat::simple(theme::semibold(14.0), text),
            );
            if let Some(n) = note {
                header.append(
                    n,
                    8.0,
                    egui::TextFormat::simple(
                        egui::FontId::proportional(12.5),
                        ui.visuals().weak_text_color(),
                    ),
                );
            }
            header.wrap.max_rows = 1;
            header.wrap.break_anywhere = true;
            header.wrap.max_width = ui.available_width() - 24.0;
            let r = egui::CollapsingHeader::new(header)
                .id_salt(("card", id))
                .default_open(default_open)
                .show(ui, |ui| {
                    ui.add_space(2.0);
                    add_contents(ui)
                });
            r.body_returned
        });
    if t > 0.0 {
        // A 3 px accent bar down the left edge, fading with the highlight.
        let r = out.response.rect;
        let bar = egui::Rect::from_min_size(r.min, egui::vec2(3.0, r.height()));
        ui.painter().rect_filled(
            bar,
            egui::CornerRadius {
                nw: 8,
                sw: 8,
                ne: 0,
                se: 0,
            },
            theme::egui_rgb(theme::ACCENT).gamma_multiply(t),
        );
    }
    ui.add_space(6.0);
    out.inner
}

/// A row of joined toggle buttons. Returns true when the value changed.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str, &str)],
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for &(v, label, tip) in options {
            let on = *value == v;
            let mut b = egui::Button::selectable(on, label)
                .min_size(egui::vec2(0.0, theme::BUTTON_HEIGHT - 4.0));
            if on {
                b = b.fill(theme::tint(theme::ACCENT, 46));
            }
            let mut r = ui.add(b);
            if !tip.is_empty() {
                r = r.on_hover_text(tip);
            }
            if r.clicked() && !on {
                *value = v;
                changed = true;
            }
        }
    });
    changed
}

/// How a chip's dot reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Ok,
    Busy,
    Warn,
    Error,
    Off,
}

impl Dot {
    pub fn color(self) -> Color32 {
        match self {
            Self::Ok => theme::OK,
            Self::Busy => theme::egui_rgb(theme::ACCENT_START),
            Self::Warn => theme::WARN,
            Self::Error => theme::ERROR,
            Self::Off => theme::egui_rgb(theme::MUTED),
        }
    }
}

/// A rounded status chip with a coloured dot (painted: egui's fonts lack
/// a dot glyph). Click it to open its popover.
pub fn chip(ui: &mut egui::Ui, text: &str, dot: Dot) -> egui::Response {
    let r = ui.add(
        egui::Button::new(egui::RichText::new(format!("    {text}")).size(12.5))
            .corner_radius(11)
            .min_size(egui::vec2(0.0, 22.0)),
    );
    let c = egui::pos2(r.rect.min.x + 11.0, r.rect.center().y);
    ui.painter().circle_filled(c, 3.5, dot.color());
    r
}

/// A chip whose click toggles a popover under it (above it, in the status
/// bar). `open` opens it from elsewhere (File > Import map opens the Map
/// chip's). Returns the chip's rect.
pub fn chip_popover(
    ui: &mut egui::Ui,
    id: &str,
    text: &str,
    dot: Dot,
    open: bool,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Rect {
    let r = chip(ui, text, dot);
    let pid = egui::Id::new(("chip-popover", id));
    if open {
        egui::Popup::open_id(ui.ctx(), pid);
    }
    egui::Popup::from_toggle_button_response(&r)
        .id(pid)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(320.0)
        .show(|ui| {
            ui.set_min_width(300.0);
            add_contents(ui);
        });
    r.rect
}

/// A full-width primary call to action.
pub fn wide_primary(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let w = ui.available_width();
    theme::primary_button_sized(ui, text, egui::vec2(w, theme::BUTTON_HEIGHT))
}

/// A full-width plain button.
pub fn wide(ui: &mut egui::Ui, enabled: bool, text: &str) -> egui::Response {
    let w = ui.available_width();
    ui.add_enabled(
        enabled,
        egui::Button::new(text).min_size(egui::vec2(w, theme::BUTTON_HEIGHT)),
    )
}

/// A transport icon, painted (egui's fonts lack the media glyphs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    SkipBack,
    StepBack,
    Play,
    Pause,
    StepForward,
    SkipForward,
    KeyBack,
    KeyForward,
}

/// A 28 px icon button with a tooltip (shown when disabled too).
pub fn icon_button(ui: &mut egui::Ui, icon: Icon, enabled: bool, tip: &str) -> egui::Response {
    let r = ui
        .add_enabled(
            enabled,
            egui::Button::new("").min_size(egui::vec2(32.0, theme::BUTTON_HEIGHT)),
        )
        .on_hover_text(tip)
        .on_disabled_hover_text(tip);
    let colour = if !enabled {
        ui.visuals().weak_text_color()
    } else if icon == Icon::Play {
        theme::egui_rgb(theme::ACCENT)
    } else {
        ui.style().interact(&r).fg_stroke.color
    };
    paint_icon(ui.painter(), r.rect.center(), icon, colour);
    r
}

fn paint_icon(p: &egui::Painter, c: egui::Pos2, icon: Icon, colour: Color32) {
    use egui::{Shape, Stroke, pos2, vec2};
    let tri = |tip_x: f32, base_x: f32, h: f32| {
        Shape::convex_polygon(
            vec![
                pos2(base_x, c.y - h),
                pos2(tip_x, c.y),
                pos2(base_x, c.y + h),
            ],
            colour,
            Stroke::NONE,
        )
    };
    let bar = |x: f32, h: f32| {
        Shape::rect_filled(
            egui::Rect::from_center_size(pos2(x, c.y), vec2(2.0, 2.0 * h)),
            0.0,
            colour,
        )
    };
    let diamond = |x: f32, r: f32| {
        Shape::convex_polygon(
            vec![
                pos2(x, c.y - r),
                pos2(x + r, c.y),
                pos2(x, c.y + r),
                pos2(x - r, c.y),
            ],
            colour,
            Stroke::NONE,
        )
    };
    let shapes = match icon {
        Icon::Play => vec![tri(c.x + 6.0, c.x - 4.0, 6.5)],
        Icon::Pause => vec![
            Shape::rect_filled(
                egui::Rect::from_center_size(pos2(c.x - 3.0, c.y), vec2(3.0, 12.0)),
                0.5,
                colour,
            ),
            Shape::rect_filled(
                egui::Rect::from_center_size(pos2(c.x + 3.0, c.y), vec2(3.0, 12.0)),
                0.5,
                colour,
            ),
        ],
        Icon::StepBack => vec![tri(c.x - 4.0, c.x + 2.0, 5.0), bar(c.x + 4.0, 5.0)],
        Icon::StepForward => vec![bar(c.x - 4.0, 5.0), tri(c.x + 4.0, c.x - 2.0, 5.0)],
        Icon::SkipBack => vec![
            bar(c.x - 7.0, 5.0),
            tri(c.x - 6.0, c.x, 5.0),
            tri(c.x, c.x + 6.0, 5.0),
        ],
        Icon::SkipForward => vec![
            tri(c.x, c.x - 6.0, 5.0),
            tri(c.x + 6.0, c.x, 5.0),
            bar(c.x + 7.0, 5.0),
        ],
        Icon::KeyBack => vec![tri(c.x - 7.0, c.x - 2.0, 4.0), diamond(c.x + 3.5, 4.5)],
        Icon::KeyForward => vec![diamond(c.x - 3.5, 4.5), tri(c.x + 7.0, c.x + 2.0, 4.0)],
    };
    p.extend(shapes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_are_distinct() {
        let all = [Dot::Ok, Dot::Busy, Dot::Warn, Dot::Error, Dot::Off];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.color(), b.color(), "{a:?} and {b:?}");
            }
        }
    }
}
