//! The bar is drawn for real, without a window, and its buttons clicked.

use bevy_egui::egui::{
    self, Color32, Event, Modifiers, PointerButton, Pos2, Rect, Shape, pos2, vec2,
};

use sightline_hlae::play_list::{Click, Doing};

use super::super::state::{Cs2View, Gone, Id, Left, Line, Note};
use super::super::{Preview, Want, Which};
use super::{Act, Can, draw, panel};

const ALL: Can = Can {
    stop: true,
    close: true,
    update_hlae: false,
};

/// What was drawn: texts with their place, and the ×.
#[derive(Default, Debug)]
struct Seen {
    texts: Vec<(String, Rect)>,
    cross: Option<Pos2>,
}

impl Seen {
    fn add(&mut self, s: &Shape) {
        match s {
            // The × is a button without a label, which leaves an empty text.
            Shape::Text(t) if t.galley.text().is_empty() => {}
            Shape::Text(t) => {
                let place = t.galley.rect.translate(t.pos.to_vec2());
                self.texts.push((t.galley.text().to_owned(), place));
            }
            Shape::LineSegment { points: [a, b], .. } if (*b - *a).abs() == vec2(8.0, 8.0) => {
                self.cross = Some(*a + (*b - *a) / 2.0);
            }
            Shape::Vec(v) => v.iter().for_each(|s| self.add(s)),
            _ => {}
        }
    }

    fn words(&self) -> Vec<&str> {
        self.texts.iter().map(|(t, _)| t.as_str()).collect()
    }

    fn place(&self, text: &str) -> Pos2 {
        if text == "×" {
            return self.cross.expect("the ×");
        }
        let found = self.texts.iter().find(|(t, _)| t == text);
        found
            .unwrap_or_else(|| panic!("{text:?} isn't in {:?}", self.words()))
            .1
            .center()
    }
}

/// Draw `show` in a window this wide until it is settled, then click `on`.
fn run<T>(
    width: f32,
    on: Option<&str>,
    mut show: impl FnMut(&mut egui::Ui) -> Option<T>,
) -> (Seen, Option<T>) {
    let ctx = egui::Context::default();
    let mut said = None;
    let mut pass = |events: Vec<Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 300.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            if let Some(act) = show(ui) {
                said = Some(act);
            }
        });
        out.textures_delta.clear();
        let mut seen = Seen::default();
        out.shapes.iter().for_each(|s| seen.add(&s.shape));
        seen
    };
    pass(Vec::new());
    pass(Vec::new());
    let seen = pass(Vec::new());
    if let Some(on) = on {
        let at = seen.place(on);
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        pass(vec![Event::PointerMoved(at)]);
        pass(vec![press(true)]);
        pass(vec![press(false)]);
    }
    (seen, said)
}

fn view(left: Left, note: Option<Note>) -> Cs2View {
    Cs2View {
        left,
        note,
        ..Cs2View::default()
    }
}

fn drawn(v: &Cs2View, can: Can) -> Seen {
    run(1200.0, None, |ui| draw(ui, v, can)).0
}

fn click(v: &Cs2View, can: Can, on: &str) -> Option<Act> {
    run(1200.0, Some(on), |ui| draw(ui, v, can)).1
}

fn flank() -> Left {
    Left::Playing("Smoke flank".into())
}

fn blocked() -> Note {
    blocked_by("a1", "Assistant")
}

fn blocked_by(add_on: &str, name: &str) -> Note {
    Note::Blocked {
        add_on: add_on.into(),
        text: format!("The add-on \"{name}\" couldn't add a path while CS2 is open."),
    }
}

fn shown_blocked() -> Note {
    shown_blocked_by("a1", "Assistant")
}

fn shown_blocked_by(add_on: &str, name: &str) -> Note {
    Note::ShownBlocked {
        add_on: add_on.into(),
        text: format!("The add-on \"{name}\" couldn't change Smoke flank while CS2 is showing it."),
    }
}

#[test]
fn each_state_shows_its_words_and_only_the_buttons_that_do_something() {
    let both = ["Close CS2", "Stop"].as_slice();
    let close = ["Close CS2"].as_slice();
    for (left, words, buttons) in [
        (Left::Starting, "CS2 is starting…", close),
        (Left::Loading, "Loading the demo in CS2…", both),
        (Left::Open, "CS2 is open", both),
        (Left::Going("A".into()), "Going to A…", both),
        (flank(), "Playing Smoke flank", both),
        (Left::Ended("A".into()), "A ended", both),
        (Left::Restarting, "CS2 is restarting…", close),
        (Left::Closing, "CS2 is closing…", close),
        (
            Left::Failed("HLAE wasn't found.".into()),
            "HLAE wasn't found.",
            &[],
        ),
    ] {
        let seen = drawn(&view(left, None), ALL);
        let expected: Vec<&str> = buttons.iter().copied().chain([words]).collect();
        assert_eq!(seen.words(), expected);
        // Only a message that can be hidden has a ×.
        assert_eq!(seen.cross.is_some(), buttons.is_empty());
    }
}

#[test]
fn a_note_brings_the_one_button_that_helps() {
    for (note, button) in [
        (Note::Older, Some("Play again")),
        (Note::Restart, Some("Restart CS2")),
        (Note::NotFollowed(Gone::Deleted), None),
        (shown_blocked(), None),
        (blocked(), None),
    ] {
        let seen = drawn(&view(flank(), Some(note.clone())), ALL);
        let mut expected = vec!["Close CS2", "Stop"];
        expected.extend(button);
        expected.extend(["Playing Smoke flank", note.text()]);
        assert_eq!(seen.words(), expected);
        assert_eq!(seen.cross.is_some(), note.refused().is_some());
    }
}

#[test]
fn every_button_does_what_it_says() {
    let older = view(flank(), Some(Note::Older));
    let restart = view(flank(), Some(Note::Restart));
    let refused = view(flank(), Some(blocked()));
    let shown = view(flank(), Some(shown_blocked()));
    let failed = view(Left::Failed("CS2 didn't open.".into()), None);
    for (v, on, act) in [
        (&older, "Play again", Act::PlayAgain),
        (&older, "Stop", Act::Stop),
        (&older, "Close CS2", Act::Close),
        (&restart, "Restart CS2", Act::Restart),
        (&refused, "×", Act::Dismiss),
        (&refused, "Close CS2", Act::Close),
        (&shown, "×", Act::Dismiss),
        (&shown, "Stop", Act::Stop),
        (&failed, "×", Act::Dismiss),
    ] {
        assert_eq!(click(v, ALL, on), Some(act), "{on}");
    }
    // Nothing plays, or CS2 isn't up yet: the buttons are there but grey.
    let none = Can::default();
    assert_eq!(click(&older, none, "Stop"), None);
    assert_eq!(click(&older, none, "Close CS2"), None);
    // The words are no button.
    assert_eq!(click(&older, ALL, "Playing Smoke flank"), None);
}

#[test]
fn an_old_hlae_offers_its_update() {
    let failed = view(Left::Failed("HLAE is too old.".into()), None);
    let old = Can {
        update_hlae: true,
        ..Can::default()
    };
    assert_eq!(
        drawn(&failed, old).words(),
        ["Update HLAE", "HLAE is too old."]
    );
    assert!(!drawn(&failed, ALL).words().contains(&"Update HLAE"));
}

/// The buttons stay in the window and nothing lies over anything else,
/// however long the names and however narrow the window.
#[test]
fn long_names_and_narrow_windows_never_push_the_buttons_out() {
    let long = "A very long name for a camera path ".repeat(8);
    let notes = [
        None,
        Some(Note::Older),
        Some(Note::Restart),
        Some(shown_blocked()),
        Some(Note::NotFollowed(Gone::Reopened)),
        Some(blocked_by("a1", &long)),
        Some(shown_blocked_by("a1", &long)),
    ];
    for width in [420.0, 480.0, 640.0, 900.0, 1600.0] {
        for name in ["B", long.as_str()] {
            for note in &notes {
                let v = view(Left::Playing(name.into()), note.clone());
                let (seen, _) = run(width, None, |ui| draw(ui, &v, ALL));
                let mut places: Vec<_> = seen.texts.iter().map(|(t, r)| (t.as_str(), *r)).collect();
                let cross = seen
                    .cross
                    .map(|c| Rect::from_center_size(c, vec2(8.0, 8.0)));
                places.extend(cross.map(|r| ("×", r)));
                places.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
                let what = format!("{width} {note:?}: {places:?}");
                assert!(places[0].1.left() >= 0.0, "{what}");
                assert!(places.last().unwrap().1.right() <= width, "{what}");
                for two in places.windows(2) {
                    assert!(two[0].1.right() <= two[1].1.left(), "{what}");
                }
                // One line each.
                assert!(places.iter().all(|(_, r)| r.height() < 24.0), "{what}");
                assert!(seen.words().contains(&"Close CS2"), "{what}");
                assert!(seen.words().contains(&"Stop"), "{what}");
                if let Some((label, ..)) = note.as_ref().and_then(super::note_button) {
                    assert!(seen.words().contains(&label), "{what}");
                }
            }
        }
    }
}

/// An add-on picks the moment its note comes, so no button may ever be where
/// another one was.
#[test]
fn every_button_has_a_place_of_its_own() {
    let long = "A very long name ".repeat(12);
    for width in [420.0, 640.0, 1200.0] {
        let mut places: Vec<(&str, Rect)> = Vec::new();
        let playing = |name: &str| Left::Playing(name.into());
        for left in [
            Left::Starting,
            Left::Open,
            playing("B"),
            playing(&long),
            Left::Closing,
            Left::Failed(long.clone()),
        ] {
            let failed = matches!(left, Left::Failed(_));
            for note in [
                None,
                Some(Note::Older),
                Some(Note::Restart),
                Some(Note::NotFollowed(Gone::Deleted)),
                Some(blocked()),
                Some(blocked_by("b2", &long)),
                Some(shown_blocked()),
                Some(shown_blocked_by("b2", &long)),
            ] {
                if failed && note.is_some() {
                    continue;
                }
                let v = view(left.clone(), note);
                let can = Can {
                    update_hlae: failed,
                    ..ALL
                };
                let (seen, _) = run(width, None, |ui| draw(ui, &v, can));
                for name in [
                    "Close CS2",
                    "Stop",
                    "×",
                    "Play again",
                    "Restart CS2",
                    "Update HLAE",
                ] {
                    let rect = if name == "×" {
                        (seen.cross).map(|c| Rect::from_center_size(c, vec2(22.0, 22.0)))
                    } else {
                        // With the button's padding.
                        let found = seen.texts.iter().find(|(t, _)| t == name);
                        found.map(|(_, r)| r.expand2(vec2(3.9, 0.0)))
                    };
                    let Some(rect) = rect else { continue };
                    for (other, was) in &places {
                        let what = format!("{width} {v:?}: {name} {rect:?}, {other} {was:?}");
                        if *other == name {
                            assert!((rect.left() - was.left()).abs() < 0.1, "{what}");
                            assert!((rect.right() - was.right()).abs() < 0.1, "{what}");
                        } else {
                            assert!(!rect.x_range().intersects(was.x_range()), "{what}");
                        }
                    }
                    places.push((name, rect));
                }
            }
        }
        for name in ["×", "Play again", "Restart CS2", "Update HLAE"] {
            assert!(places.iter().any(|(n, _)| *n == name), "{name}");
        }
    }
}

/// Press on `on` in `from`, and let go once the bar shows `to`.
fn click_across(from: &Cs2View, to: &Cs2View, on: &str) -> Option<Act> {
    let ctx = egui::Context::default();
    let pass = |v: &Cs2View, events: Vec<Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 300.0))),
            events,
            ..Default::default()
        };
        let mut said = None;
        let mut out = ctx.run_ui(input, |ui| {
            if let Some(act) = draw(ui, v, ALL) {
                said = Some(act);
            }
        });
        out.textures_delta.clear();
        let mut seen = Seen::default();
        out.shapes.iter().for_each(|s| seen.add(&s.shape));
        (seen, said)
    };
    pass(from, Vec::new());
    let at = pass(from, Vec::new()).0.place(on);
    let press = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    pass(from, vec![Event::PointerMoved(at)]);
    pass(from, vec![press(true)]);
    pass(to, Vec::new());
    let on_release = pass(to, vec![press(false)]).1;
    on_release.or(pass(to, Vec::new()).1)
}

#[test]
fn a_click_across_a_change_never_does_something_else() {
    let of = |note| view(flank(), Some(note));
    let (older, restart, a) = (of(Note::Older), of(Note::Restart), of(blocked()));
    let b = of(blocked_by("b2", "Another"));
    let (shown, b_shown) = (of(shown_blocked()), of(shown_blocked_by("b2", "Another")));
    let mut a_again = a.clone();
    if let Some(Note::Blocked { text, .. }) = &mut a_again.note {
        *text = "The add-on \"Assistant\" couldn't undo a change while CS2 is open.".into();
    }
    for (from, to, on, act) in [
        (&a, &older, "×", None),
        (&a, &restart, "×", None),
        (&older, &a, "Play again", None),
        (&restart, &a, "Restart CS2", None),
        (&older, &restart, "Play again", None),
        (&restart, &older, "Restart CS2", None),
        // Another add-on's message, which the user hasn't seen yet.
        (&a, &b, "×", None),
        (&shown, &b_shown, "×", None),
        (&shown, &b, "×", None),
        (&shown, &older, "×", None),
        (&older, &shown, "Play again", None),
        (&restart, &shown, "Restart CS2", None),
        // The same button is still there.
        (&a, &a_again, "×", Some(Act::Dismiss)),
        (&a, &shown, "×", Some(Act::Dismiss)),
        (&shown, &a, "Stop", Some(Act::Stop)),
        (&older, &shown, "Stop", Some(Act::Stop)),
        (&older, &shown, "Close CS2", Some(Act::Close)),
        (&older, &a, "Stop", Some(Act::Stop)),
        (&a, &restart, "Close CS2", Some(Act::Close)),
    ] {
        assert_eq!(click_across(from, to, on), act, "{on}: {:?}", to.note);
    }
}

/// What CS2 does is more important than what an add-on tried.
#[test]
fn a_blocked_note_gives_way_to_what_cs2_does() {
    let name = "A very long name for an add-on ".repeat(8);
    for note in [blocked_by("a1", &name), shown_blocked_by("a1", &name)] {
        gives_way(note);
    }
}

fn gives_way(note: Note) {
    let wide = |width: f32, left: &Left, note: Option<Note>| {
        let v = view(left.clone(), note);
        let (seen, _) = run(width, None, |ui| draw(ui, &v, ALL));
        // The galley has the whole text, but only the room of the cut one.
        let width = |text: &str| {
            let found = seen.texts.iter().find(|(t, _)| t == text);
            found.map_or(0.0, |(_, r)| r.width())
        };
        (
            width(&left.text()),
            v.note.as_ref().map_or(0.0, |n| width(n.text())),
        )
    };
    let trouble = Left::Trouble("Mid".into(), "that player isn't in the demo here.");
    let problem = Left::Problem("Couldn't play Mid: the demo didn't reach the shot.".into());
    for left in [&trouble, &problem] {
        let (alone, _) = wide(900.0, left, None);
        let (with, note) = wide(900.0, left, Some(note.clone()));
        assert!(
            alone > 200.0 && (with - alone).abs() < 0.1,
            "{with} of {alone}"
        );
        assert!(note > 100.0, "{note}");
    }
    // A long shot name leaves the note its least room (more or less a letter).
    let long = Left::Playing("A very long name for a shot ".repeat(12));
    let (left, least) = wide(900.0, &long, Some(note.clone()));
    assert!(left > 300.0, "{left}");
    assert!((100.0..=135.0).contains(&least), "{least}");
    // Too narrow for both: they share it.
    let (left, right) = wide(420.0, &long, Some(note));
    assert!((right - left).abs() < 20.0 && left > 40.0, "{left} {right}");
}

/// Without a CS2 the window is as it was; with one, a click asks for what
/// the button says about the item CS2 plays.
#[test]
fn the_bar_is_there_only_with_cs2_and_its_clicks_reach_play_in_cs2() {
    let mut p = Preview::default();
    let (seen, _) = run(1200.0, None, |ui| {
        panel(ui, &mut p);
        None::<()>
    });
    assert!(seen.texts.is_empty() && seen.cross.is_none());

    let clicked = |note: Note, on: &str| {
        let mut p = Preview::playing_for_tests(Id::Path(3));
        p.note_blocked("a1", "Assistant", "add a path".into(), None);
        p.view = view(flank(), Some(note));
        p.cross_for = super::super::state::CROSS_AFTER;
        run(1200.0, Some(on), |ui| {
            panel(ui, &mut p);
            None::<()>
        });
        p
    };
    let which = |w: &Which| w.id == Id::Path(3);
    let p = clicked(Note::Older, "Play again");
    assert!(matches!(&p.want, Some(Want::PlayShown(w)) if which(w)));
    let p = clicked(Note::Restart, "Restart CS2");
    assert!(matches!(&p.want, Some(Want::Restart(w)) if which(w)));
    let p = clicked(Note::Older, "Stop");
    assert!(matches!(p.want, Some(Want::Stop)));
    let p = clicked(Note::Older, "Close CS2");
    assert!(matches!(p.want, Some(Want::Close)));
    let p = clicked(blocked(), "×");
    assert!(p.want.is_none() && p.blocked[0].hidden);
}

/// The note a refused edit leaves highlights the button that ends it.
#[test]
fn a_refused_edit_highlights_the_button_that_ends_it() {
    fn strokes(s: &Shape, found: &mut Vec<(Color32, Rect)>) {
        match s {
            Shape::Rect(r) if r.stroke.width > 1.0 => found.push((r.stroke.color, r.rect)),
            Shape::Vec(v) => v.iter().for_each(|s| strokes(s, found)),
            _ => {}
        }
    }
    let amber_in = |left: Left, note: Note| {
        let ctx = egui::Context::default();
        let v = view(left, Some(note));
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_max(Pos2::ZERO, pos2(1200.0, 300.0))),
            ..Default::default()
        };
        let mut found = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(input(), |ui| {
                draw(ui, &v, ALL);
            });
            out.textures_delta.clear();
            found.clear();
            out.shapes
                .iter()
                .for_each(|s| strokes(&s.shape, &mut found));
        }
        let warn = found.iter().find(|(c, _)| *c == crate::theme::WARN);
        warn.map(|(_, r)| *r)
    };
    let amber = |note| amber_in(flank(), note);
    // Close CS2 is the rightmost button, Stop the one left of it.
    let close = amber(blocked()).unwrap();
    let stop = amber(shown_blocked()).unwrap();
    assert!(stop.right() < close.left(), "{stop:?} {close:?}");
    assert_eq!(amber(Note::Older), None);
    // It lies over Stop, also over a list's.
    let line = Line {
        text: "3/3 · Mid: ended".into(),
        doing: Doing::Finished,
        silent: false,
        previous: true,
        next: false,
    };
    for left in [flank(), Left::List(line, None)] {
        let at = drawn(&view(left.clone(), None), ALL).place("Stop");
        let over = amber_in(left, shown_blocked()).unwrap();
        assert!((over.center() - at).length() < 1.0, "{over:?} {at:?}");
    }
}

/// An add-on's refusal comes, changes and goes at any moment: nothing the user
/// may be about to click moves by it, and what CS2 does stays readable.
#[test]
fn a_refusal_over_what_cs2_shows_moves_no_button() {
    let long = "A very long name ".repeat(12);
    let line = |doing| Line {
        text: "2/3 · Mid".into(),
        doing,
        silent: false,
        previous: true,
        next: true,
    };
    for width in [420.0, 640.0, 1200.0] {
        for left in [
            Left::Open,
            flank(),
            Left::Playing(long.clone()),
            Left::List(line(Doing::Finished), None),
        ] {
            // Too narrow for a list's buttons and words.
            if width < 600.0 && matches!(left, Left::List(..)) {
                continue;
            }
            let at = |note: Option<Note>| {
                let v = view(left.clone(), note);
                let seen = run(width, None, |ui| draw(ui, &v, ALL)).0;
                let of = |t: &str| seen.texts.iter().find(|(x, _)| x == t).map(|(_, r)| *r);
                let buttons = ["Close CS2", "Stop", "Next", "Pause", "Previous"].map(of);
                (buttons, seen.cross, of(&left.text()).map(|r| r.left()))
            };
            let (buttons, _, text) = at(None);
            assert!(buttons[0].is_some() && buttons[1].is_some() && text.is_some());
            let cross = at(Some(blocked())).1;
            assert!(cross.is_some());
            for name in ["B", "Assistant", long.as_str()] {
                let shown = at(Some(shown_blocked_by("a1", name)));
                assert_eq!(shown, (buttons, cross, text), "{width} {left:?} {name}");
            }
        }
    }
}

#[test]
fn a_list_has_its_buttons_in_the_place_of_stop() {
    let of = |doing, previous, next| {
        let line = Line {
            text: "2/3 · Playing Mid".into(),
            doing,
            silent: false,
            previous,
            next,
        };
        view(Left::List(line, None), None)
    };
    let playing = of(Doing::Playing, true, true);
    let words = drawn(&playing, ALL);
    let x = |t: &str| words.place(t).x;
    let row = ["Previous", "Pause", "Next", "Stop", "Close CS2"];
    assert!(row.windows(2).all(|w| x(w[0]) < x(w[1])), "{words:?}");
    for (v, on, act) in [
        (&playing, "Previous", Click::Previous),
        (&playing, "Pause", Click::Pause),
        (&playing, "Next", Click::Next),
        (&playing, "Stop", Click::Stop),
        (&of(Doing::Paused, true, true), "Continue", Click::Continue),
    ] {
        // Stop works even when no Play is known to run.
        let can = Can { stop: false, ..ALL };
        assert_eq!(click(v, can, on), Some(Act::List(act)), "{on}");
    }
    assert_eq!(click(&playing, ALL, "Close CS2"), Some(Act::Close));
    let first = of(Doing::Playing, false, true);
    assert_eq!(click(&first, ALL, "Previous"), None);
    let last = of(Doing::Finished, true, false);
    assert_eq!(click(&last, ALL, "Next"), None);
    assert_eq!(click(&last, ALL, "Pause"), None);
}
