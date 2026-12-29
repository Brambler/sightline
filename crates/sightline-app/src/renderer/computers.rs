//! "Render on": a render drawn by the player's other computers too, by an
//! add-on that shares it out (`sightline_addons::share`, research §38). The
//! choice in the Render column, and the computers at work.
//!
//! The add-on is asked which computers there are when the Render workspace
//! is opened with its renderer picked, when Settings close, and by "Look
//! again". **That uses the network without a click**, and never happens for
//! a `--screenshot` or `--render-with`, which draws on this PC only.
//!
//! What was picked is never changed for the player: while it isn't known
//! whether the picked computers are there, nothing whole is rendered.

use bevy_egui::egui;
use sightline_addons::share::{
    self, Computer, ComputerState, Connected, DrawState, Helper, HelperState, Status, THIS_PC,
    Unready, Where,
};
use sightline_addons::{Installed, Key};

use super::Renderers;
use super::job::{Drawing, Sharing};
use super::panel::{about, weak};
use crate::map_import::{lock_tolerant, spawn_worker};
use crate::{theme, widgets};

const LOOKING: &str = "Looking for your other computers…";

/// Which install of the sharing add-on was asked: its key and stamp.
type Of = (Key, String);

/// The answer of a background look, for [`super::Answers`].
pub type Answer = (Of, Result<Connected, String>);

/// The computers, as the last look found them.
#[derive(Debug)]
pub struct Computers {
    of: Of,
    all: Connected,
    how: How,
}

#[derive(Debug, PartialEq, Eq)]
enum How {
    Looking,
    Found,
    Failed(String),
}

fn of(i: &Installed) -> Of {
    (i.key.clone(), i.stamp.clone())
}

impl Renderers {
    /// The add-on that shares out what the picked renderer renders.
    pub(super) fn sharer(&self) -> Option<&Installed> {
        self.its()?.sharer.as_ref()
    }

    fn computers(&self) -> Option<&Computers> {
        let sharer = of(self.sharer()?);
        self.computers.as_ref().filter(|c| c.of == sharer)
    }

    /// The answer isn't there yet.
    pub(super) fn looks_for_computers(&self) -> bool {
        self.computers().is_some_and(|c| c.how == How::Looking)
    }

    /// Ask for the computers if that wasn't done yet, or `again`.
    pub(super) fn see_computers(&mut self, again: bool) {
        let looking = self.looks_for_computers();
        let known = self.computers().is_some() && !again;
        if self.quiet || self.at_start.is_some() || looking || known || self.running() {
            return;
        }
        let Some(i) = self.sharer().cloned() else {
            return;
        };
        // Those of the last look stay on the screen.
        let all = self.computers().map(|c| c.all.clone());
        self.computers = Some(Computers {
            of: of(&i),
            all: all.unwrap_or_default(),
            how: How::Looking,
        });
        let (engine, answers, of) = (self.engine.clone(), self.answers.clone(), of(&i));
        spawn_worker(
            "look for computers",
            move || engine.with_rules(|rules| share::look(rules, &engine.addons, &i)),
            move |r| {
                let r = r.and_then(|r| r.map_err(|e| format!("{e:#}")));
                lock_tolerant(&answers).computers = Some((of, r));
            },
        );
    }

    pub(super) fn take_computers(&mut self, (of, found): Answer) {
        let Some(c) = self.computers.as_mut().filter(|c| c.of == of) else {
            return;
        };
        match found {
            Ok(all) => (c.all, c.how) = (all, How::Found),
            Err(why) => c.how = How::Failed(why),
        }
    }

    /// Who draws besides this PC, or why that isn't known.
    pub(super) fn sharing(&self) -> Result<Option<Sharing>, String> {
        let on = self.choice().on;
        let Some(i) = self.sharer().filter(|_| !on.is_here() && !self.quiet) else {
            return Ok(None);
        };
        let all = match self.computers().map(|c| (&c.how, &c.all)) {
            None | Some((How::Looking, _)) => return Err(LOOKING.into()),
            Some((How::Failed(why), _)) => {
                return Err(format!("{why} Look again, or pick This PC."));
            }
            Some((How::Found, all)) => all,
        };
        let on = on
            .on(all)
            .map_err(|who| unready(who, all, &i.manifest.name))?;
        Ok(on.map(|on| Sharing {
            key: i.key.clone(),
            stamp: i.stamp.clone(),
            as_here: all.here.as_ref() == Some(&on.way),
            on,
        }))
    }
}

/// Why the picked computers can't draw. `sharer` is the add-on's name.
fn unready(who: Unready, all: &Connected, sharer: &str) -> String {
    match who {
        Unready::ThisPc if all.here_text.is_empty() => format!(
            "{sharer} doesn't know yet how this PC draws. Press Look again, or pick one computer."
        ),
        Unready::ThisPc => format!(
            "{} Then press Look again, or pick one computer.",
            all.here_text
        ),
        Unready::Other(c) => format!(
            "{} can't draw yet. See {sharer} under Settings > Add-ons, or pick This PC.",
            c.name
        ),
    }
}

fn dot(c: &Computer) -> (&'static str, egui::Color32) {
    match c.state {
        // It answers, but can't be picked.
        ComputerState::Ready if c.way.is_none() => ("can't draw yet", theme::WARN),
        ComputerState::Ready => ("ready", theme::OK),
        ComputerState::Busy => ("busy", theme::WARN),
        ComputerState::Asleep => ("asleep", theme::egui_rgb(theme::MUTED)),
        ComputerState::Update => ("needs an update", theme::WARN),
    }
}

/// `A`, `A and B`, `A, B and C`.
fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// What to know about the computers that were picked, line by line.
fn notes(on: &Where, all: &Connected) -> Vec<String> {
    match on {
        Where::ThisPc => vec![],
        Where::One(id) => {
            let c = all.computers.iter().find(|c| c.id == *id);
            let c = c.filter(|c| c.state != ComputerState::Ready || c.way.is_none());
            let text = c.map(|c| c.text.clone());
            text.into_iter().filter(|t| !t.is_empty()).collect()
        }
        // The footer says it.
        Where::All if all.here.is_none() => vec![],
        Where::All => {
            let mut out = Vec::new();
            let names = |known: bool| -> Vec<&str> {
                let of = all.left_out().filter(|c| c.way.is_some() == known);
                of.map(|c| c.name.as_str()).collect()
            };
            let takes = |n: usize| if n == 1 { "it takes" } else { "they take" };
            let others = names(true);
            if !others.is_empty() {
                let draw = if others.len() == 1 { "draws" } else { "draw" };
                out.push(format!(
                    "{} {draw} differently from this PC, and one clip needs the same kind of \
                     picture throughout. So {} no part.",
                    listed(&others),
                    takes(others.len())
                ));
            }
            let new = names(false);
            if !new.is_empty() {
                out.push(format!(
                    "{} can't draw yet, so {} no part. See Settings > Add-ons.",
                    listed(&new),
                    takes(new.len())
                ));
            }
            let part = all.computers.iter().filter(|c| c.way == all.here);
            if !out.is_empty() && part.clone().next().is_none() {
                out.push("Only this PC draws.".into());
            }
            let away: Vec<_> = part.filter(|c| c.state == ComputerState::Asleep).collect();
            match away[..] {
                [] => {}
                [c] => out.push(format!("{} is asleep. It joins when it's back.", c.name)),
                ref more => out.push(format!(
                    "{} computers are asleep. They join when they're back.",
                    more.len()
                )),
            }
            out
        }
    }
}

/// The line above the Render button: where to draw. Nothing while no other
/// computer is connected, unless one was picked or the look failed.
pub fn choice(ui: &mut egui::Ui, r: &mut Renderers) {
    let Some(c) = r.computers() else { return };
    let mut choice = r.choice();
    let picked = !choice.on.is_here();
    let none = c.all.computers.is_empty();
    if none && (!picked || c.how == How::Found) && !matches!(c.how, How::Failed(_)) {
        return;
    }
    let (mut on, mut again) = (choice.on.clone(), false);
    // One that isn't connected any more is this PC.
    let gone = match &on {
        Where::ThisPc => false,
        Where::One(id) => c.all.computers.iter().all(|c| c.id != *id),
        Where::All => none,
    };
    if c.how == How::Found && gone {
        on = Where::ThisPc;
    }
    let shown = on.clone();
    let mut all = c.all.computers.iter();
    let one = all.find(|c| shown == Where::One(c.id.clone()));
    let word = |ui: &mut egui::Ui, c: &Computer, fresh: bool| {
        let (word, colour) = dot(c);
        let colour = if fresh {
            colour
        } else {
            theme::egui_rgb(theme::MUTED)
        };
        ui.label(egui::RichText::new(word).size(12.5).color(colour));
    };
    let fresh = c.how == How::Found;
    ui.horizontal_wrapped(|ui| {
        ui.label("Render on");
        let name = match (&shown, one) {
            (Where::ThisPc, _) => "This PC",
            (Where::All, _) => "All computers",
            (Where::One(_), Some(c)) => &c.name,
            (Where::One(_), None) => "Another computer",
        };
        egui::ComboBox::from_id_salt("render-on")
            .selected_text(name)
            .width(130.0)
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut on, Where::ThisPc, "This PC");
                for c in &c.all.computers {
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut on, Where::One(c.id.clone()), &c.name);
                        word(ui, c, fresh);
                    });
                }
                if !none {
                    ui.selectable_value(&mut on, Where::All, "All computers")
                        .on_hover_text("This PC and every connected one that draws as it does");
                }
            });
        if let Some(c) = one {
            word(ui, c, fresh);
        }
        // Not a spinner: it would draw the whole window all the time.
        let look = ui.add_enabled(
            c.how != How::Looking,
            egui::Button::new("Look again").small(),
        );
        again = look
            .on_hover_text("See which computers are there just now")
            .on_disabled_hover_text(LOOKING)
            .clicked();
    });
    match &c.how {
        // With another place picked, the footer says it.
        How::Failed(why) if shown.is_here() => drop(weak(ui, why)),
        How::Found => {
            for note in notes(&shown, &c.all) {
                weak(ui, note);
            }
        }
        How::Looking | How::Failed(_) => {}
    }
    if on != shown {
        choice.on = on;
        r.set_choice(choice);
    }
    if again {
        r.see_computers(true);
    }
    ui.add_space(2.0);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Plain,
    Quiet,
    Trouble,
}

/// `14 s`, `3 min 35 s`.
fn exact(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    match s {
        0..60 => format!("{s} s"),
        _ => format!("{} min {:02} s", s / 60, s % 60),
    }
}

/// `(name, "71 · 14 s each", tone)`.
fn line(h: &Helper) -> (&str, String, Tone) {
    let each = h.seconds.map(|s| format!(" · {} each", exact(s)));
    let drawn = format!("{}{}", h.done, each.unwrap_or_default());
    let what = |word: &str| match h.done {
        // A speed means nothing for one that draws none of the pictures.
        0 => word.to_owned(),
        _ => drawn.clone(),
    };
    let (what, tone) = match h.state {
        HelperState::Starting => (what("starting"), Tone::Quiet),
        HelperState::Waiting => (what("waiting"), Tone::Quiet),
        HelperState::Problem => (what("a problem"), Tone::Trouble),
        HelperState::NotAnswering => (what("not answering"), Tone::Trouble),
        HelperState::LeftOut => (what("left out"), Tone::Trouble),
        HelperState::Drawing | HelperState::Finished => (drawn.clone(), Tone::Plain),
    };
    let name = if h.id == THIS_PC { "This PC" } else { &h.name };
    (name, what, tone)
}

/// `142 of 248 pictures · about 14 min left`.
fn head(s: &Status) -> String {
    let left = s.left.filter(|_| s.done < s.of);
    let left = left.map_or(String::new(), |l| format!(" · about {} left", about(l)));
    format!("{} of {} pictures{left}", s.done, s.of)
}

/// How far they are, and each computer's part.
pub fn progress(ui: &mut egui::Ui, d: &mut Drawing) {
    let Some(s) = &d.status else {
        ui.label("Getting the other computers ready…");
        return;
    };
    ui.label(egui::RichText::new(head(s)).font(theme::semibold(14.0)));
    ui.add(
        egui::ProgressBar::new(s.done as f32 / s.of.max(1) as f32)
            .fill(theme::egui_rgb(theme::ACCENT))
            .desired_height(8.0)
            .corner_radius(4)
            .animate(false),
    );
    ui.add_space(4.0);
    let quiet = theme::egui_rgb(theme::MUTED);
    for h in &s.computers {
        let (name, what, tone) = line(h);
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| match tone {
                Tone::Plain => ui.label(name),
                _ => ui.colored_label(quiet, name),
            },
            |ui| ui.label(egui::RichText::new(what).color(quiet)),
        );
        if !h.text.is_empty() {
            let colour = if tone == Tone::Trouble {
                theme::WARN
            } else {
                quiet
            };
            let text = egui::RichText::new(&h.text).size(12.5).color(colour);
            ui.add(egui::Label::new(text).wrap());
        }
    }
    if !s.text.is_empty() {
        ui.add(egui::Label::new(&s.text).wrap());
    }
    if s.finish_here && s.state == DrawState::Drawing {
        if d.finish_here {
            weak(ui, "This PC draws the rest.");
        } else if widgets::wide(ui, true, "Finish on this PC")
            .on_hover_text("None of the others can draw just now. This PC draws the rest.")
            .clicked()
        {
            d.finish_here = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn computer(id: &str, state: ComputerState, text: &str) -> Computer {
        Computer {
            id: id.into(),
            name: id.to_uppercase(),
            state,
            text: text.into(),
            way: Some("cuda".into()),
        }
    }

    fn connected(computers: &[Computer]) -> Connected {
        Connected {
            here: Some("cuda".into()),
            here_text: String::new(),
            computers: computers.to_vec(),
        }
    }

    #[test]
    fn a_picked_computer_that_isnt_ready_says_why() {
        use ComputerState::{Asleep, Busy, Ready};
        let all = [
            computer("a", Ready, "Fine."),
            computer("b", Busy, "Another render is running there."),
            computer("c", Asleep, ""),
        ];
        let every = connected(&all);
        let one = |id: &str| notes(&Where::One(id.into()), &every);
        let none: [&str; 0] = [];
        assert_eq!(notes(&Where::ThisPc, &every), none);
        assert_eq!(one("a"), none);
        assert_eq!(one("b"), ["Another render is running there."]);
        assert_eq!(one("gone"), none);
        assert_eq!(
            notes(&Where::All, &every),
            ["C is asleep. It joins when it's back."]
        );
        assert_eq!(notes(&Where::All, &connected(&all[..2])), none);
    }

    #[test]
    fn who_takes_no_part_is_named() {
        use ComputerState::{Asleep, Ready};
        let mut all = connected(&[
            computer("a", Ready, ""),
            computer("b", Asleep, "Is it awake?"),
            computer("c", Asleep, ""),
            computer("d", Ready, "Press Check."),
        ]);
        for n in [1, 2] {
            all.computers[n].way = Some("metal".into());
        }
        all.computers[3].way = None;
        // Those two sleep, but nobody waits for them.
        assert_eq!(
            notes(&Where::All, &all),
            [
                "B and C draw differently from this PC, and one clip needs the same kind of \
                 picture throughout. So they take no part.",
                "D can't draw yet, so it takes no part. See Settings > Add-ons."
            ]
        );
        assert_eq!(notes(&Where::One("d".into()), &all), ["Press Check."]);
        assert_eq!(dot(&all.computers[3]).0, "can't draw yet");
        all.computers.remove(0);
        assert_eq!(notes(&Where::All, &all)[2], "Only this PC draws.");
        all.here = None;
        assert!(notes(&Where::All, &all).is_empty(), "the footer says it");
        assert_eq!(listed(&["A", "B", "C"]), "A, B and C");
    }

    #[test]
    fn a_computers_part_is_said_in_words() {
        let mut h = Helper {
            id: THIS_PC.into(),
            name: "whatever".into(),
            state: HelperState::Drawing,
            text: String::new(),
            done: 71,
            seconds: Some(14.2),
        };
        assert_eq!(line(&h), ("This PC", "71 · 14 s each".into(), Tone::Plain));
        (h.id, h.name) = ("a".into(), "Studio".into());
        (h.state, h.seconds) = (HelperState::NotAnswering, Some(215.2));
        assert_eq!(
            line(&h),
            ("Studio", "71 · 3 min 35 s each".into(), Tone::Trouble)
        );
        h.done = 0;
        assert_eq!(line(&h), ("Studio", "not answering".into(), Tone::Trouble));
        h.state = HelperState::Waiting;
        assert_eq!(line(&h), ("Studio", "waiting".into(), Tone::Quiet));
    }
}
