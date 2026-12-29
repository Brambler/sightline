//! The CS2 bar: one row under the toolbar while Play in CS2's CS2 is there,
//! saying what it does, what's wrong with it if anything, and the one thing
//! to do about it. The words come from [`Cs2View`]; this only draws them.

use bevy_egui::egui::{self, Color32, Stroke, vec2};

use sightline_hlae::play_list::{Click, Doing};

use super::state::{Cs2View, Left, Line, Note};
use super::{Preview, Stage, Want};
use crate::theme;
use crate::widgets::Dot;

/// How much of the left text stays when the window is narrow.
const LEFT_MIN: f32 = 120.0;
/// The same for a blocked edit, which gives way to the left text.
const NOTE_MIN: f32 = 120.0;
/// Less room than this shows no text at all.
const TEXT_MIN: f32 = 16.0;
const DOT: f32 = 8.0;

/// What can be clicked now.
#[derive(Clone, Copy, Debug, Default)]
struct Can {
    stop: bool,
    close: bool,
    /// The launch was refused because HLAE is too old.
    update_hlae: bool,
}

/// What was clicked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    PlayAgain,
    Restart,
    Stop,
    Close,
    Dismiss,
    /// For the list that plays.
    List(Click),
}

/// Draw the bar, if CS2 is there or couldn't be opened.
pub fn panel(root: &mut egui::Ui, preview: &mut Preview) {
    if preview.view.left == Left::Closed {
        return;
    }
    let can = Can {
        stop: preview.playing(),
        close: preview.stage() == Stage::Open,
        update_hlae: preview.hlae_too_old(),
    };
    let act = egui::Panel::top("cs2")
        .show(root, |ui| draw(ui, &preview.view, can))
        .inner;
    match act {
        None => {}
        Some(Act::Dismiss) => preview.dismiss(),
        Some(Act::Stop) => preview.want = Some(Want::Stop),
        Some(Act::Close) => preview.want = Some(Want::Close),
        Some(Act::PlayAgain) => preview.want = preview.shown().map(Want::PlayShown),
        Some(Act::Restart) => preview.want = preview.shown().map(Want::Restart),
        Some(Act::List(click)) => preview.want = Some(Want::List(click)),
    }
}

fn button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text).min_size(vec2(0.0, theme::BUTTON_HEIGHT))
}

fn dot(left: &Left) -> Dot {
    match left {
        Left::List(l, why) if l.silent || why.is_some() => Dot::Warn,
        Left::List(l, _) if l.doing == Doing::GoingTo => Dot::Busy,
        Left::List(..) => Dot::Ok,
        Left::Failed(_) | Left::Problem(_) => Dot::Error,
        Left::Trouble(..) => Dot::Warn,
        Left::Closed | Left::Open | Left::Playing(_) | Left::Ended(_) => Dot::Ok,
        Left::Starting | Left::Loading | Left::Going(_) | Left::Restarting | Left::Closing => {
            Dot::Busy
        }
    }
}

/// The note's one button, if it has one, and its tooltip.
fn note_button(note: &Note) -> Option<(&'static str, &'static str, Act)> {
    match note {
        Note::Older => Some(("Play again", "Show it in CS2 as it is now", Act::PlayAgain)),
        Note::OtherDemo => Some((
            "Play again",
            "Load your demo again and show it",
            Act::PlayAgain,
        )),
        Note::Restart => Some((
            "Restart CS2",
            "Depth of field is set when CS2 starts: close this CS2 (its settings are put back) \
             and play this shot in a new one",
            Act::Restart,
        )),
        Note::Blocked { .. } | Note::ShownBlocked { .. } | Note::NotFollowed(_) => None,
    }
}

fn draw(ui: &mut egui::Ui, view: &Cs2View, can: Can) -> Option<Act> {
    let mut act = None;
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        ui.set_min_height(theme::BUTTON_HEIGHT);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // The buttons first, so that long names never push them out.
            right(ui, view, can, &mut act);
            note_buttons(ui, view, can, &mut act);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                words(ui, view);
            });
        });
    });
    ui.add_space(3.0);
    act
}

/// The button that ends what the note is about. Painted over it: a button's own
/// stroke would change its size.
fn highlight(ui: &egui::Ui, button: &egui::Response) {
    let round = ui.style().interact(button).corner_radius;
    let amber = Stroke::new(1.5, theme::WARN);
    ui.painter()
        .rect_stroke(button.rect, round, amber, egui::StrokeKind::Inside);
}

fn right(ui: &mut egui::Ui, view: &Cs2View, can: Can, act: &mut Option<Act>) {
    if matches!(view.left, Left::Failed(_)) {
        return;
    }
    let close = ui.add_enabled(can.close, button("Close CS2"));
    if matches!(view.note, Some(Note::Blocked { .. })) {
        highlight(ui, &close);
    }
    if close
        .on_hover_text("Close the preview CS2; its settings are put back")
        .clicked()
    {
        *act = Some(Act::Close);
    }
    let shown = matches!(view.note, Some(Note::ShownBlocked { .. }));
    if let Left::List(line, _) = &view.left {
        list_buttons(ui, line, shown, act);
        return;
    }
    let on_its_way = matches!(view.left, Left::Starting | Left::Restarting | Left::Closing);
    if on_its_way {
        return;
    }
    let stop = ui.add_enabled(can.stop, button("Stop"));
    if shown {
        highlight(ui, &stop);
    }
    if stop
        .on_hover_text("Pause the demo in CS2 and undo the look")
        .clicked()
    {
        *act = Some(Act::Stop);
    }
}

/// For a list, from right to left, in Stop's place. Stop always works: the
/// list ends even if CS2 no longer answers. `shown`: Stop is highlighted.
fn list_buttons(ui: &mut egui::Ui, line: &Line, shown: bool, act: &mut Option<Act>) {
    let going = line.doing != Doing::Finished;
    let pause = if line.doing == Doing::Paused {
        ("Continue", "Go on with the list", Click::Continue)
    } else {
        ("Pause", "Pause the demo in CS2", Click::Pause)
    };
    for (text, tip, click, on) in [
        (
            "Stop",
            "End the list, pause the demo in CS2 and undo the look",
            Click::Stop,
            true,
        ),
        ("Next", "The next shot", Click::Next, line.next),
        (pause.0, pause.1, pause.2, going),
        (
            "Previous",
            "The shot before this one",
            Click::Previous,
            line.previous,
        ),
    ] {
        let r = ui.add_enabled(on, button(text));
        if shown && click == Click::Stop {
            highlight(ui, &r);
        }
        if r.on_hover_text(tip).clicked() {
            *act = Some(Act::List(click));
        }
    }
}

/// The note's buttons that aren't ×, from right to left.
const PLACES: [&str; 2] = ["Play again", "Restart CS2"];

/// × and the note's button, left of [`right`]'s. Each has a place of its own,
/// empty while it isn't there: an add-on decides when a note comes, and must
/// not put another button under a click that way. The words may use the places
/// left of the last button.
fn note_buttons(ui: &mut egui::Ui, view: &Cs2View, can: Can, act: &mut Option<Act>) {
    let empty = |ui: &mut egui::Ui, text: &str| {
        ui.add_visible(false, button(text));
    };
    let failed = matches!(view.left, Left::Failed(_));
    let cross = view.cross();
    let action = view.note.as_ref().and_then(note_button);
    if cross.is_none() && action.is_none() {
        return;
    }
    // The buttons `right` leaves out keep their places too.
    if failed {
        empty(ui, "Close CS2");
    }
    if failed || matches!(view.left, Left::Starting | Left::Restarting | Left::Closing) {
        empty(ui, "Stop");
    }
    // By add-on, so that a click never ends on another one's ×.
    let clicked = |ui: &mut egui::Ui| ui.push_id(cross, |ui| close_cross(ui, cross.is_some()));
    if clicked(ui).inner {
        *act = Some(Act::Dismiss);
    }
    if let Some((label, tip, what)) = action {
        for place in PLACES {
            if place != label {
                empty(ui, place);
                continue;
            }
            let shown = ui.push_id(place, |ui| ui.add(button(place)));
            if shown.inner.on_hover_text(tip).clicked() {
                *act = Some(what);
            }
            break;
        }
    } else if failed && can.update_hlae {
        for place in PLACES {
            empty(ui, place);
        }
        crate::hlae_setup::update_button(ui);
    }
}

fn words(ui: &mut egui::Ui, view: &Cs2View) {
    let (rect, _) = ui.allocate_exact_size(vec2(DOT, DOT), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), DOT / 2.0, dot(&view.left).color());

    let left = view.left.text();
    let gap = ui.spacing().item_spacing.x;
    let text_width = |ui: &egui::Ui, text: &str, style: egui::TextStyle| {
        let font = style.resolve(ui.style());
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
            .ceil()
    };
    let room = ui.available_width().max(0.0);
    let note = view.note.as_ref().map(|n| {
        let w = text_width(ui, n.text(), egui::TextStyle::Body);
        (n, w)
    });
    let gaps = 2.0 * gap + NOTE_GAP;
    let left_room = match &note {
        // An add-on's words must not cut what CS2 does.
        Some((n, w)) if n.refused().is_some() => {
            let both = (room - gaps).max(0.0);
            both - w.min(NOTE_MIN).min(both / 2.0)
        }
        // The note gives way last.
        Some((_, w)) => (room - w - gaps).max(LEFT_MIN).min(room),
        None => room,
    };
    let used = label(ui, &left, ui.visuals().text_color(), left_room);
    if let Some((note, _)) = note {
        ui.add_space(NOTE_GAP);
        label(ui, note.text(), theme::WARN, room - used - gaps);
    }
}

/// Between what CS2 does and the note.
const NOTE_GAP: f32 = 12.0;

/// One line at most `room` wide; returns how wide it became. A cut one
/// shows the whole text on hover (egui does that itself).
fn label(ui: &mut egui::Ui, text: &str, colour: Color32, room: f32) -> f32 {
    if room < TEXT_MIN {
        return 0.0;
    }
    ui.scope(|ui| {
        ui.set_max_width(room);
        ui.add(egui::Label::new(egui::RichText::new(text).color(colour)).truncate())
    })
    .response
    .rect
    .width()
}

const CROSS: f32 = 22.0;

/// × (painted: egui's fonts lack some symbols), or only its place.
fn close_cross(ui: &mut egui::Ui, shown: bool) -> bool {
    let r = ui
        .add_visible(
            shown,
            egui::Button::new("")
                .frame_when_inactive(false)
                .min_size(vec2(CROSS, CROSS)),
        )
        .on_hover_text("Hide this message");
    if !shown {
        return false;
    }
    let c = r.rect.center();
    let stroke = Stroke::new(1.5, ui.style().interact(&r).fg_stroke.color);
    for d in [vec2(4.0, 4.0), vec2(4.0, -4.0)] {
        ui.painter().line_segment([c - d, c + d], stroke);
    }
    r.clicked()
}

#[cfg(test)]
#[path = "bar_tests.rs"]
mod tests;
