//! The Render column and the past renders while a renderer add-on is picked.
//! Every look, quality, setting and action is drawn from the add-on's own
//! files; nothing here knows any of them.
//!
//! Drawing reads no file, except at a click: a picture, video or folder is
//! looked at right before it is opened.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bevy_egui::egui;
use serde_json::{Value, json};
use sightline_addons::look::{
    Choice, FPS, Group, Look, Looks, Preset, Setting, Type, Wait, limit, name_key,
};
use sightline_addons::manifest::{Action, Renderer};
use sightline_addons::render::{Outcome, Receipt};
use sightline_addons::renders::{self, Listing, Render, Version};
use sightline_core::Tick;

use super::computers;
use super::job::{self, Stuck};
use super::{Ask, Fix, Renderers, With};
use crate::addons::{button_width, fits};
use crate::map_import::lock_tolerant;
use crate::menu::open_folder;
use crate::{theme, widgets};

/// Passes a new picture waits before it replaces the old one, so its
/// texture is on the graphics card by then.
const SETTLE: u8 = 3;
/// Past renders drawn at once.
const AT_ONCE: usize = 50;
/// Looks that can't be used, named one by one.
const NAMED: usize = 3;

type Loading = Arc<Mutex<Option<Option<egui::ColorImage>>>>;

/// Which picture it is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Of {
    /// A version's, and how many frames it had then.
    File(PathBuf, String, String, u64),
    /// The newest one of a run: the task and the picture's number.
    Live(usize, u64),
}

/// One picture, read in the background, kept up until the next is ready.
#[derive(Default)]
pub struct Picture {
    want: Option<Of>,
    loading: Option<Loading>,
    next: Option<(egui::TextureHandle, u8)>,
    shown: Option<egui::TextureHandle>,
}

impl Picture {
    /// Not once it is read: the card that takes it up may not be drawn.
    pub fn is_loading(&self) -> bool {
        let slot = self.loading.as_ref();
        slot.is_some_and(|l| lock_tolerant(l).is_none())
    }

    /// Show a picture that is already read.
    fn give(&mut self, ctx: &egui::Context, of: Of, image: &egui::ColorImage) {
        if self.want.as_ref() == Some(&of) {
            return;
        }
        self.want = Some(of);
        self.loading = None;
        self.put(ctx, image.clone());
    }

    fn put(&mut self, ctx: &egui::Context, image: egui::ColorImage) {
        let t = ctx.load_texture("render-picture", image, egui::TextureOptions::LINEAR);
        self.next = Some((t, SETTLE));
    }

    /// Read and show the picture a version names.
    fn load(&mut self, ctx: &egui::Context, folder: &Path, version: &str, r: &Receipt) {
        let Some(file) = &r.picture else {
            return;
        };
        let of = Of::File(
            folder.to_path_buf(),
            version.to_owned(),
            file.clone(),
            r.frames.done,
        );
        if self.want.as_ref() != Some(&of) {
            self.want = Some(of);
            (self.next, self.shown) = (None, None);
            let slot = Loading::default();
            self.loading = Some(slot.clone());
            let (folder, version, file) = (folder.to_path_buf(), version.to_owned(), file.clone());
            crate::map_import::spawn_worker(
                "render picture",
                move || {
                    let p = renders::picture(&folder, &version, &file).ok();
                    p.as_ref().and_then(job::small)
                },
                move |image| *lock_tolerant(&slot) = Some(image.ok().flatten()),
            );
        }
        let ready = self.loading.as_ref().and_then(|l| lock_tolerant(l).take());
        if let Some(image) = ready {
            self.loading = None;
            if let Some(i) = image {
                self.put(ctx, i);
            }
        }
    }

    /// Draw it across the column. `None` until there is one.
    fn draw(&mut self, ui: &mut egui::Ui) -> Option<egui::Response> {
        if let Some((t, left)) = self.next.take() {
            if left == 0 {
                self.shown = Some(t);
            } else {
                self.next = Some((t, left - 1));
                ui.ctx().request_repaint();
            }
        }
        let t = self.shown.as_ref()?;
        let size = t.size_vec2();
        let w = ui.available_width();
        let size = egui::vec2(w, w * size.y / size.x);
        let image = egui::Image::new((t.id(), size)).corner_radius(6);
        Some(ui.add(image.sense(egui::Sense::click())))
    }
}

/// The name field or question that is open; one at a time.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub what: Open,
    /// What is typed so far.
    pub name: String,
    /// Why it didn't work.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Open {
    /// Keep what is on the screen as a look of this kind.
    Save {
        kind: String,
    },
    /// One of the player's looks.
    Rename {
        kind: String,
        id: String,
    },
    Remove {
        kind: String,
        id: String,
    },
    /// The name for what an action makes, of this kind.
    Make {
        action: String,
        kind: String,
        folder: PathBuf,
        version: String,
    },
}

impl Field {
    fn new(what: Open, name: String) -> Option<Field> {
        Some(Field {
            what,
            name,
            error: None,
        })
    }
}

/// What the column asks the app to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    /// Pick the render folder.
    Browse,
    /// Open Settings > Add-ons.
    Settings,
}

/// What the column needs from the project.
pub struct Shot<'a> {
    /// The selected item's name and length in seconds.
    pub selected: Option<(&'a str, f64)>,
    pub size: (u32, u32),
    /// The project's own frame rate.
    pub fps: f64,
    /// The render folder that counts for the project.
    pub chosen: PathBuf,
}

pub(super) fn weak(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let text = egui::RichText::new(text)
        .size(12.5)
        .color(theme::egui_rgb(theme::MUTED));
    ui.add(egui::Label::new(text).wrap())
}

fn warning(ui: &mut egui::Ui, text: impl Into<String>) {
    let text = egui::RichText::new(text).color(theme::WARN);
    ui.add(egui::Label::new(text).wrap());
}

fn heading(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(egui::RichText::new(text).font(theme::semibold(14.0)))
}

/// Whether buttons with these texts fit beside each other.
fn in_a_row<'a>(ui: &egui::Ui, texts: impl Iterator<Item = &'a str>) -> bool {
    let widths: Vec<_> = texts.map(|t| button_width(ui, t)).collect();
    fits(ui, &widths)
}

/// `CS2` and the installed renderers, at the top of the Render column. Only
/// when there is one.
pub fn switch(ui: &mut egui::Ui, r: &mut Renderers) {
    let offers = r.offers();
    if offers.is_empty() {
        return;
    }
    let keys: Vec<_> = offers.iter().map(|o| o.key.clone()).collect();
    let labels: Vec<_> = offers.iter().map(|o| o.label.clone()).collect();
    let tips: Vec<_> = labels
        .iter()
        .map(|l| format!("Render the same shot with {l}"))
        .collect();
    let at = |k: &sightline_addons::Key| keys.iter().position(|o| o == k).map(|i| i + 1);
    let before = r.picked.as_ref().map_or(0, |k| at(k).unwrap_or(usize::MAX));
    let mut now = before;
    // Not while something is being saved for the picked one, nor before it is
    // known what was picked the last time: that would be written over.
    let row = ui.add_enabled_ui(!r.busy && r.read, |ui| {
        switch_row(ui, &labels, &tips, &mut now);
    });
    if let (false, Some(why), Some(file)) = (r.read, &r.unread, &r.files.choices) {
        let file = file.display();
        let why = format!("Your choices are saved in {file}, and {why}. It is tried again.");
        row.response.on_disabled_hover_text(why);
    }
    if now != before {
        r.pick(now.checked_sub(1).map(|i| keys[i].clone()));
    }
    ui.add_space(4.0);
}

fn switch_row(ui: &mut egui::Ui, labels: &[String], tips: &[String], now: &mut usize) {
    const CS2: &str = "Record in the game through HLAE";
    if in_a_row(ui, labels.iter().map(String::as_str).chain(["CS2"])) {
        let mut options = vec![(0, "CS2", CS2)];
        let all = labels.iter().zip(tips).enumerate();
        options.extend(all.map(|(i, (l, t))| (i + 1, l.as_str(), t.as_str())));
        widgets::segmented(ui, now, &options);
    } else {
        let name = |i: usize| match i {
            0 => "CS2",
            i => labels.get(i - 1).map_or("", String::as_str),
        };
        egui::ComboBox::from_id_salt("renderer")
            .selected_text(name(*now))
            .width(ui.available_width() - 16.0)
            .truncate()
            .show_ui(ui, |ui| {
                for i in 0..=labels.len() {
                    ui.selectable_value(now, i, name(i));
                }
            });
    }
}

/// The whole column under the switch.
pub fn column(ui: &mut egui::Ui, r: &mut Renderers, shot: &Shot<'_>) -> Option<Do> {
    if let Some(text) = r.copy.take() {
        ui.ctx().copy_text(text);
    }
    if r.running() {
        egui::ScrollArea::vertical().show(ui, |ui| progress(ui, r));
        return None;
    }
    let mut out = None;
    egui::Panel::bottom("renderer-footer")
        .resizable(false)
        .show(ui, |ui| out = footer(ui, r, shot));
    // Never over the footer in a small window (egui's least height is 64).
    let rest = egui::ScrollArea::vertical().min_scrolled_height(0.);
    rest.show(ui, |ui| {
        result(ui, r);
        let Some(l) = r.looks() else {
            return;
        };
        if r.dropped > 0 {
            let words = match r.dropped {
                1 => "1 of your changes no longer fits, so it is back to what it was.".into(),
                n => format!(
                    "{n} of your changes no longer fit, so they are back to what they were."
                ),
            };
            if noted(ui, theme::WARN, &words) {
                r.dropped = 0;
            }
        }
        looks(ui, r, &l, &mut out);
        let mut choice = r.choice();
        quality(ui, &l, &mut choice, shot);
        settings(ui, &l, &mut choice);
        r.set_choice(choice);
    });
    out
}

/// A line that stays until OK. True when it was pressed.
fn noted(ui: &mut egui::Ui, colour: egui::Color32, words: &str) -> bool {
    let sides = egui::Sides::new().shrink_left().wrap();
    let (_, ok) = sides.show(
        ui,
        |ui| ui.colored_label(colour, words),
        |ui| ui.small_button("OK").clicked(),
    );
    ok
}

/// What a name field or question was left with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Typed {
    Still,
    Done,
    Cancelled,
}

/// A field for a name, with a button to use it and Cancel.
fn name_field(ui: &mut egui::Ui, name: &mut String, button: &str, free: bool) -> Typed {
    let row = ui.horizontal_wrapped(|ui| {
        let r = ui.add(
            egui::TextEdit::singleline(name)
                .hint_text("Name")
                .char_limit(limit::LABEL)
                .desired_width(110.0),
        );
        let ok = free && !name_key(name).is_empty();
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let used = ui.add_enabled(ok, egui::Button::new(button)).clicked();
        let cancel = ui.button("Cancel").clicked();
        match (ok && (enter || used), cancel) {
            (true, _) => Typed::Done,
            (_, true) => Typed::Cancelled,
            _ => Typed::Still,
        }
    });
    row.inner
}

/// The player's look that saving as `name` replaces.
fn replaces(l: &Looks, kind: &str, name: &str) -> Option<String> {
    let p = l.named(kind, name).filter(|p| p.own)?;
    Some(p.id.clone())
}

fn save_button(over: Option<&String>) -> &'static str {
    if over.is_some() {
        "Save over it"
    } else {
        "Save"
    }
}

/// What a preset's chip reads.
fn chip_text(p: &Preset) -> String {
    match p.maker() {
        Some(_) if p.own => format!("{} · by an assistant", p.name()),
        _ => p.name(),
    }
}

fn about_text(p: &Preset) -> String {
    let about = sightline_addons::text::clean(&p.about, limit::ABOUT);
    match p.maker() {
        Some(by) if about.is_empty() => format!("By {by}"),
        Some(by) => format!("{about} By {by}."),
        None => about,
    }
}

/// `Remove Dusk and the frame made for it? …`
fn remove_question(l: &Looks, p: &Preset) -> String {
    let with = l.only_with(p);
    let mut kinds: Vec<_> = with
        .iter()
        .filter_map(|q| l.settings.kind(&q.kind))
        .map(|k| format!("the {}", k.label.to_lowercase()))
        .collect();
    kinds.dedup();
    let (also, go) = match kinds.is_empty() {
        true => (String::new(), "It goes"),
        false => (
            format!(" and {} made for it", kinds.join(" and ")),
            "They go",
        ),
    };
    format!(
        "Remove {}{also}? {go} to Removed files under Settings > Add-ons, until you press Empty \
         there.",
        p.name()
    )
}

/// A row of chips for each kind of preset, what the picked one is, and the
/// way to keep changes as a preset of one's own.
fn looks(ui: &mut egui::Ui, r: &mut Renderers, l: &Looks, out: &mut Option<Do>) {
    for kind in &l.settings.kinds {
        let mut choice = r.choice();
        let look = l.look(&choice, &kind.id);
        let picked = match &look {
            Look::Here(p) => Some(*p),
            Look::Not(_) => None,
        };
        let changes = l.changes(&choice, &kind.id);
        let mut open = None;
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| heading(ui, &kind.label).on_hover_text(&kind.about),
            |ui| {
                let Some(p) = picked else { return };
                let button = |ui: &mut egui::Ui, text, tip| {
                    let b = ui.add_enabled(!r.busy, egui::Button::new(text).small());
                    b.on_hover_text(tip).clicked()
                };
                let (kind, id) = (kind.id.clone(), p.id.clone());
                if changes > 0 {
                    if button(ui, "Undo", "Back to the preset as it comes") {
                        l.forget(&mut choice, &kind);
                    }
                    if button(ui, "Save as mine…", "Keep these settings as a preset") {
                        let name = if p.own { p.name() } else { String::new() };
                        open = Field::new(Open::Save { kind }, name);
                    }
                } else if p.own {
                    if button(ui, "Remove…", "Remove this one of yours") {
                        open = Field::new(Open::Remove { kind, id }, String::new());
                    } else if button(ui, "Rename…", "Show this one of yours under another name") {
                        open = Field::new(Open::Rename { kind, id }, p.name());
                    }
                }
            },
        );
        ui.add_space(2.0);
        if open.is_some() {
            r.field = open;
        }
        field(ui, r, l, &kind.id, picked);
        ui.horizontal_wrapped(|ui| {
            if let Look::Not(Wait::NotHere { label, .. } | Wait::Unusable { label, .. }) = &look {
                let gone = egui::Button::selectable(true, format!("{label} (not here)"));
                ui.add_enabled(false, gone);
            }
            for p in l.row(&choice, &kind.id) {
                let on = picked.is_some_and(|q| q.id == p.id);
                let chip = ui.selectable_label(on, chip_text(p));
                if chip.on_hover_text(about_text(p)).clicked() && !on {
                    l.pick(&mut choice, p);
                    // A name typed, or a question asked, was about the last.
                    r.field = None;
                }
            }
        });
        match (&look, picked) {
            (Look::Not(why), _) => {
                warning(ui, why.words());
                if matches!(why, Wait::NotHere { .. })
                    && ui
                        .link("Removed files")
                        .on_hover_text("Under Settings > Add-ons")
                        .clicked()
                {
                    *out = Some(Do::Settings);
                }
            }
            (_, Some(p)) if !p.misfits.is_empty() => misfits(ui, r, p),
            (_, Some(p)) => {
                let about = about_text(p);
                match changes {
                    0 => weak(ui, about),
                    n => weak(ui, format!("{about} {n} changed below.").trim()),
                };
            }
            _ => {}
        }
        unusable(ui, l, &choice, &kind.id);
        ui.add_space(8.0);
        r.set_choice(choice);
    }
}

/// Settings in the player's look that the add-on no longer knows.
fn misfits(ui: &mut egui::Ui, r: &mut Renderers, p: &Preset) {
    let why = Wait::Misfits {
        kind: p.kind.clone(),
        id: p.id.clone(),
        label: p.name(),
        count: p.misfits.len(),
    };
    let names = p.misfits.iter().take(20);
    let names: Vec<_> = names
        .map(|(name, why)| {
            format!(
                "{} {}",
                sightline_addons::text::clean(name, 90),
                why.words()
            )
        })
        .collect();
    ui.scope(|ui| warning(ui, why.words()))
        .response
        .on_hover_text(names.join("\n"));
    let tip = "The look stays as it is otherwise. The one from before goes to Removed files.";
    let b = ui.add_enabled(!r.busy, egui::Button::new("Save without them").small());
    if b.on_hover_text(tip).clicked() {
        r.ask = Some(Ask::SaveLook {
            kind: p.kind.clone(),
            name: p.name(),
            over: Some(p.id.clone()),
        });
    }
}

/// The player's looks that can't be used, and why. The picked one says so
/// itself.
fn unusable(ui: &mut egui::Ui, l: &Looks, choice: &Choice, kind: &str) {
    let picked = choice.look.get(kind).map(|p| p.id.as_str());
    let of = l.unusable.iter().filter(|u| u.kind == kind);
    let all: Vec<_> = of.filter(|u| Some(u.id.as_str()) != picked).collect();
    for u in all.iter().take(NAMED) {
        weak(
            ui,
            match u.id.as_str() {
                "" => format!("Your own can't be read: {}.", u.why),
                id => format!("{id} can't be used: {}.", u.why),
            },
        );
    }
    if all.len() > NAMED {
        weak(ui, format!("{} more can't be used.", all.len() - NAMED));
    }
}

/// The open field, if it is about this kind's picked look.
fn field(ui: &mut egui::Ui, r: &mut Renderers, l: &Looks, kind: &str, picked: Option<&Preset>) {
    let free = !r.busy;
    let Some(f) = &mut r.field else { return };
    let ask;
    let typed = match &f.what {
        Open::Save { kind: k } if k == kind => {
            let over = replaces(l, kind, &f.name);
            let typed = name_field(ui, &mut f.name, save_button(over.as_ref()), free);
            ask = Some(Ask::SaveLook {
                kind: kind.to_owned(),
                name: f.name.clone(),
                over,
            });
            typed
        }
        Open::Rename { kind: k, id } if k == kind && picked.is_some_and(|p| p.id == *id) => {
            let typed = name_field(ui, &mut f.name, "Rename", free);
            ask = Some(Ask::RenameLook {
                kind: kind.to_owned(),
                id: id.clone(),
                name: f.name.clone(),
            });
            typed
        }
        Open::Remove { kind: k, id } if k == kind => {
            let Some(p) = picked.filter(|p| p.id == *id) else {
                return;
            };
            weak(ui, remove_question(l, p));
            ask = Some(Ask::RemoveLook {
                kind: kind.to_owned(),
                id: id.clone(),
            });
            let row = ui.horizontal(|ui| {
                let yes = ui.add_enabled(free, egui::Button::new("Remove")).clicked();
                match (yes, ui.button("Keep").clicked()) {
                    (true, _) => Typed::Done,
                    (_, true) => Typed::Cancelled,
                    _ => Typed::Still,
                }
            });
            row.inner
        }
        _ => return,
    };
    if let Some(why) = &f.error {
        ui.colored_label(theme::ERROR, why);
    }
    match typed {
        Typed::Still => {}
        // It closes once it worked.
        Typed::Done => (f.error, r.ask) = (None, ask),
        Typed::Cancelled => r.field = None,
    }
}

fn quality(ui: &mut egui::Ui, l: &Looks, choice: &mut Choice, shot: &Shot<'_>) {
    heading(ui, "Quality");
    ui.add_space(2.0);
    let all = &l.settings.qualities;
    let now = l.quality(choice).map(|q| q.id.clone());
    let at = all.iter().position(|q| Some(&q.id) == now.as_ref());
    let mut new = at.unwrap_or(usize::MAX);
    let options = all.iter().enumerate();
    let options: Vec<_> = options
        .map(|(i, q)| (i, q.label.as_str(), q.about.as_str()))
        .collect();
    if in_a_row(ui, all.iter().map(|q| q.label.as_str())) {
        widgets::segmented(ui, &mut new, &options);
    } else {
        let name = at.map_or("", |i| all[i].label.as_str());
        egui::ComboBox::from_id_salt("renderer-quality")
            .selected_text(name)
            .width(ui.available_width() - 16.0)
            .truncate()
            .show_ui(ui, |ui| {
                for (i, label, tip) in options {
                    ui.selectable_value(&mut new, i, label).on_hover_text(tip);
                }
            });
    }
    if at != Some(new)
        && let Some(q) = all.get(new)
    {
        l.pick_quality(choice, q);
    }
    match (l.quality(choice), &choice.quality) {
        (Some(q), _) => drop(weak(ui, &q.about)),
        (None, Some(gone)) => {
            let label = sightline_addons::text::clean(&gone.label, limit::LABEL);
            warning(ui, Wait::Quality { label }.words());
        }
        _ => {}
    }
    ui.add_space(4.0);
    let auto = Choice::default().fps(shot.fps);
    let name = format!("{} fps", choice.fps.unwrap_or(auto));
    egui::Sides::new().show(
        ui,
        |ui| {
            weak(ui, format!("{} × {}", shot.size.0, shot.size.1))
                .on_hover_text("The project's size, from the CS2 side's Output tab");
        },
        |ui| {
            egui::ComboBox::from_id_salt("renderer-fps")
                .selected_text(name)
                .show_ui(ui, |ui| {
                    let auto = format!("{auto} fps, as the project");
                    ui.selectable_value(&mut choice.fps, None, auto);
                    for f in FPS {
                        ui.selectable_value(&mut choice.fps, Some(f), format!("{f} fps"));
                    }
                })
                .response
                .on_hover_text("Every frame is rendered, so fewer is faster");
        },
    );
    ui.add_space(8.0);
}

fn settings(ui: &mut egui::Ui, l: &Looks, choice: &mut Choice) {
    if l.settings.groups.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        heading(ui, "Settings");
        if !choice.changed.is_empty() {
            let right = egui::Layout::right_to_left(egui::Align::Center);
            let undo = ui.with_layout(right, |ui| {
                ui.small_button("Undo all changes")
                    .on_hover_text("Back to the look as it comes")
            });
            if undo.inner.clicked() {
                choice.changed.clear();
            }
        }
    });
    ui.add_space(2.0);
    for g in &l.settings.groups {
        group(ui, l, g, choice);
    }
    match l.settings.newer() {
        0 => {}
        1 => drop(weak(ui, "1 more setting needs a newer Sightline.")),
        n => drop(weak(
            ui,
            format!("{n} more settings need a newer Sightline."),
        )),
    }
}

/// One group of settings, closed, saying how many were changed.
fn group(ui: &mut egui::Ui, l: &Looks, g: &Group, choice: &mut Choice) {
    let n = choice.changed.get(&g.id).map_or(0, |c| c.len());
    let note = (n > 0).then(|| format!("{n} changed"));
    let id = format!("renderer-{}", g.id);
    widgets::card(ui, &id, &g.label, note.as_deref(), false, false, |ui| {
        for s in &g.settings {
            let value = l.value(choice, &g.id, s).clone();
            let own = choice.changed.get(&g.id);
            let changed = own.is_some_and(|c| c.contains_key(&s.id));
            let mut new = None;
            ui.push_id(&s.id, |ui| {
                egui::Sides::new().shrink_left().truncate().show(
                    ui,
                    |ui| {
                        let mut t = egui::RichText::new(&s.label);
                        if changed {
                            t = t.color(theme::egui_rgb(theme::TEXT)).strong();
                        }
                        let r = ui.label(t);
                        if !s.help.is_empty() {
                            r.on_hover_text(&s.help);
                        }
                    },
                    |ui| {
                        new = edit(ui, s, &value);
                        if changed
                            && ui
                                .small_button("Undo")
                                .on_hover_text("Back to the look's own value")
                                .clicked()
                        {
                            new = Some(l.base(choice, &g.id, s).clone());
                        }
                    },
                );
            });
            if let Some(v) = new {
                l.set(choice, &g.id, s, &v);
            }
        }
    });
}

/// A number as it is shown, which is what is used.
fn rounded(v: f64, min: f64, max: f64) -> f64 {
    let k = 10f64.powi(decimals(min, max) as i32);
    ((v * k).round() / k).clamp(min, max)
}

/// Two, or more for a setting whose whole range is small.
fn decimals(min: f64, max: f64) -> usize {
    match max - min {
        s if s >= 1.0 => 2,
        s if s >= 0.01 => 4,
        _ => 6,
    }
}

/// A setting's control. Returns its new value when it was changed.
fn edit(ui: &mut egui::Ui, s: &Setting, value: &Value) -> Option<Value> {
    match &s.what {
        Type::Bool => {
            let mut v = value.as_bool().unwrap_or(false);
            ui.checkbox(&mut v, "").changed().then(|| json!(v))
        }
        Type::Int { min, max } => {
            let mut v = value.as_f64().unwrap_or(*min).round() as i64;
            let drag = egui::DragValue::new(&mut v)
                .range(min.ceil() as i64..=max.floor() as i64)
                .speed(((max - min) / 300.0).clamp(0.05, 5.0))
                .suffix(&s.unit);
            ui.add(drag).changed().then(|| json!(v))
        }
        Type::Number { min, max } => {
            let mut v = value.as_f64().unwrap_or(*min);
            let drag = egui::DragValue::new(&mut v)
                .range(*min..=*max)
                .speed((max - min).min(1000.0) / 300.0)
                .max_decimals(decimals(*min, *max))
                .suffix(&s.unit);
            let changed = ui.add(drag).changed();
            changed.then(|| json!(rounded(v, *min, *max)))
        }
        Type::Choice(options) => {
            let now = value.as_str().unwrap_or("");
            let label = options.iter().find(|(o, _)| o == now);
            let mut new = None;
            egui::ComboBox::from_id_salt("choice")
                .selected_text(label.map_or(now, |(_, l)| l))
                .width(140.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for (id, l) in options {
                        if ui.selectable_label(id == now, l).clicked() && id != now {
                            new = Some(json!(id));
                        }
                    }
                });
            new
        }
        Type::Colour => {
            let mut c = [0.0f32; 3];
            for (c, v) in c.iter_mut().zip(value.as_array().into_iter().flatten()) {
                *c = v.as_f64().unwrap_or(0.0) as f32;
            }
            let part = |v: f32| (f64::from(v) * 1000.0).round().clamp(0.0, 1000.0) / 1000.0;
            let changed = ui.color_edit_button_rgb(&mut c).changed();
            changed.then(|| json!(c.map(part)))
        }
    }
}

/// What will be rendered, why it can't be, Quick preview and Render.
fn footer(ui: &mut egui::Ui, r: &mut Renderers, shot: &Shot<'_>) -> Option<Do> {
    let mut out = None;
    ui.add_space(6.0);
    if let Some((name, seconds)) = shot.selected {
        let frames = {
            let (from, to) = (Tick::new(0.0), Tick::new(seconds));
            let fps = r.choice().fps(shot.fps);
            super::shot::frame_count(from, to, 1.0, fps)
        };
        let words = format!("{name} · {seconds:.1} s · {frames} frames");
        ui.add(egui::Label::new(words).truncate());
    }
    if let Some(missing) = &r.missing {
        let words = egui::RichText::new(missing).color(theme::WARN).small();
        ui.add(egui::Label::new(words).wrap());
    }
    if let Some(why) = r.refused.clone()
        && noted(ui, theme::ERROR, &why)
    {
        r.refused = None;
    }
    if r.question.is_some() {
        trust_question(ui, r);
        return None;
    }
    computers::choice(ui, r);
    let place = r.sharing().err();
    let blocked = r.blocked.clone();
    if let Some(b) = &blocked {
        warning(ui, &b.why);
        match b.fix {
            Some(Fix::Settings) if ui.button("Settings > Add-ons").clicked() => {
                out = Some(Do::Settings);
            }
            Some(Fix::LookAgain) if ui.button("Look again").clicked() => r.check_again(),
            _ => {}
        }
    } else if let Some(why) = &place {
        warning(ui, why);
    }
    ui.add_space(4.0);
    let ok = blocked.is_none() && !r.busy;
    let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
    let size = egui::vec2(half, theme::BUTTON_HEIGHT + 8.0);
    ui.horizontal(|ui| {
        let preview = egui::Button::new("Quick preview").min_size(size);
        let preview = ui
            .add_enabled(ok, preview)
            .on_hover_text("A few rough frames, to judge the look before the wait");
        if preview.clicked() {
            r.ask = Some(Ask::Preview);
        }
        let render = ui.add_enabled_ui(ok && place.is_none(), |ui| {
            let text = egui::RichText::new("Render").font(theme::semibold(15.0));
            theme::primary_button_sized(ui, text, size)
        });
        let render = render
            .inner
            .on_hover_text("The whole shot. Sightline has to stay open.");
        if render.clicked() {
            r.ask = Some(Ask::Render);
        }
    });
    if let Some((name, seconds)) = shot.selected
        && r.is_prepared(name, seconds)
    {
        let tip = format!(
            "Makes its scene again from the start and renders a new version, for example after an \
             update of {}. The versions that are there stay as they are.",
            r.label()
        );
        let again = widgets::wide(ui, ok && place.is_none(), "Prepare this shot again");
        if again.on_hover_text(tip).clicked() {
            r.ask = Some(Ask::Again);
        }
    }
    let (can, cannot) = r.queue;
    if can > 1 {
        let mut tip = "One after another, with this look.".to_owned();
        if cannot > 0 {
            let label = r.label();
            tip += &format!(" {cannot} ticked can't be rendered with {label} and are left out.");
        }
        let all = widgets::wide(
            ui,
            r.ready_for_queue() && place.is_none(),
            &format!("Render the {can} ticked shots"),
        );
        if all.on_hover_text(tip).clicked() {
            r.ask = Some(Ask::Queue);
        }
    }
    egui::Sides::new().shrink_left().truncate().show(
        ui,
        |ui| {
            if let Some(root) = r.root(&shot.chosen) {
                weak(ui, root.display().to_string()).on_hover_text("Where renders are kept");
            }
        },
        |ui| {
            let browse = ui.small_button("Browse…");
            if browse
                .on_hover_text("The project's render folder, for CS2 renders too")
                .clicked()
            {
                out = Some(Do::Browse);
            }
        },
    );
    ui.add_space(4.0);
    out
}

/// Going on with a folder from elsewhere: its scene can hold code.
fn trust_question(ui: &mut egui::Ui, r: &mut Renderers) {
    warning(
        ui,
        "This render folder wasn't made here, or it was moved. Going on can run code that is in \
         it.",
    );
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button("Go on").clicked() {
            r.answer(true);
        }
        if theme::primary_button(ui, "Cancel").clicked() {
            r.answer(false);
        }
    });
    ui.add_space(4.0);
}

/// `1 h 05 min`, `12 min`, `40 s`.
pub fn about(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s.div_ceil(60)),
        _ => format!("{} h {:02} min", s / 3600, s % 3600 / 60),
    }
}

/// `2:07` or `1:05:09`: a time that is seen to go on.
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// While the add-on works: the newest frame, the step, how long, Cancel.
fn progress(ui: &mut egui::Ui, r: &mut Renderers) {
    let live = r.live.clone();
    let mut l = job::lock(&live);
    let now = Instant::now();
    ui.add_space(4.0);
    let title = match l.tasks {
        0 | 1 => l.label.clone(),
        n => format!("{} ({} of {n})", l.label, l.task),
    };
    ui.label(egui::RichText::new(title).font(theme::semibold(15.0)));
    ui.add_space(4.0);
    if let Some((n, image)) = &l.picture {
        r.picture.give(ui.ctx(), Of::Live(l.task, *n), image);
        r.picture.draw(ui);
        ui.add_space(4.0);
    }
    // No spinner: it would draw the whole window all the time, for hours, on
    // the processor that renders. The time below shows that it goes on.
    if let Some(d) = &mut l.drawing {
        computers::progress(ui, d);
    } else {
        let words = match l.progress.message.as_str() {
            "" => "Starting…",
            m => m,
        };
        ui.add(egui::Label::new(words).wrap());
    }
    let p = &l.progress;
    if p.total > 0 {
        ui.add(
            egui::ProgressBar::new(p.done as f32 / p.total as f32)
                .fill(theme::egui_rgb(theme::ACCENT))
                .desired_height(8.0)
                .corner_radius(4)
                .animate(false),
        );
    }
    let elapsed = l.begun.map_or(0.0, |t| (now - t).as_secs_f64());
    let left = p.seconds_left;
    let left = left.map_or(String::new(), |s| format!(" · about {} left", about(s)));
    weak(ui, format!("{} so far{left}", clock(elapsed)));
    ui.add_space(8.0);
    let stuck = l.stuck(now);
    if l.cancel.is_some() {
        weak(
            ui,
            match l.started {
                _ if l.drawing.is_some() => {
                    "Stopping the other computers. The finished pictures are kept."
                }
                Some(_) => "Stopping. The frame being rendered is finished first.",
                None => "Stopping.",
            },
        );
    } else {
        if l.collecting == Some(true) {
            weak(
                ui,
                "Stopping. The pictures that came back are taken in first.",
            );
        }
        let tip = match l.collecting {
            Some(_) => "Pictures that aren't taken in yet are kept for the next time",
            None => "Finished frames are kept, and it can go on from there",
        };
        if widgets::wide(ui, true, "Cancel")
            .on_hover_text(tip)
            .clicked()
        {
            l.cancel = Some(now);
        }
    }
    if let Some(stuck) = stuck {
        let words = match (stuck, &l.drawing) {
            (Stuck::Silent, Some(d)) => format!("{} hasn't said anything for a while.", d.sharer),
            (Stuck::Silent, None) => {
                format!("{} hasn't said anything for a minute.", r.label())
            }
            (Stuck::NotStopping, Some(_)) => "The other computers haven't all stopped yet.".into(),
            (Stuck::NotStopping, None) => "The frame being rendered isn't finished yet.".into(),
        };
        warning(ui, words);
        let tip = match l.drawing {
            Some(_) => "The others then stop by themselves. The finished pictures stay.",
            None => "That frame is lost; the others stay.",
        };
        let end = ui.button("End it now");
        if end.on_hover_text(tip).clicked() {
            l.cancel.get_or_insert(now);
            l.force = true;
        }
    }
    let folder = l.folder.clone();
    drop(l);
    if let Some(f) = folder
        && ui.button("Open folder").clicked()
    {
        open_dir(r, &f);
    }
}

fn open_dir(r: &mut Renderers, dir: &Path) {
    match renders::dir_to_open(dir) {
        Ok(dir) => open_folder(&dir),
        Err(e) => r.refused = Some(format!("{e:#}")),
    }
}

fn open_file(r: &mut Renderers, folder: &Path, version: &str, file: &str) {
    match renders::to_open(folder, version, file) {
        Ok(path) => open_folder(&path),
        Err(e) => r.refused = Some(format!("{e:#}")),
    }
}

fn state_words(r: &Result<Receipt, String>) -> String {
    match r {
        Err(_) => "can't be read".into(),
        Ok(r) => match (r.status, r.frames.done, r.frames.of) {
            (Outcome::Done, ..) => "done".into(),
            (Outcome::Preview, ..) => "preview".into(),
            (Outcome::Partial, 0, _) => "not rendered".into(),
            (Outcome::Partial, n, of) => format!("{n} of {of} frames"),
        },
    }
}

fn version_name(v: &Version) -> &str {
    let name = v.receipt.as_ref().ok().map(|r| r.about.name.as_str());
    name.filter(|n| !n.is_empty()).unwrap_or(&v.id)
}

/// The looks a version was made with, in the add-on's order, and which of
/// them aren't here any more.
fn made_with(l: Option<&Looks>, r: &Receipt) -> String {
    let look = &r.about.look;
    let mut kinds: Vec<_> = look.keys().collect();
    if let Some(l) = l {
        let at = |k: &String| l.settings.kinds.iter().position(|q| q.id == *k);
        kinds.sort_by_key(|k| at(k).unwrap_or(usize::MAX));
    }
    let names = kinds.into_iter().map(|kind| {
        let p = &look[kind];
        let name = if p.label.is_empty() { &p.id } else { &p.label };
        match l.is_none_or(|l| l.is_here(kind, &p.id)) {
            true => name.clone(),
            false => format!("{name} (not here)"),
        }
    });
    names.collect::<Vec<_>>().join(" · ")
}

/// The shown version: its picture and what can be done with it.
fn result(ui: &mut egui::Ui, r: &mut Renderers) {
    let Some((folder, id)) = r.shown.clone() else {
        return;
    };
    let Ok(listing) = r.listing() else {
        return;
    };
    let Some((shot, v)) = find(&listing, &folder, &id) else {
        return;
    };
    let title = format!("{} · {}", shot.name, version_name(v));
    let note = state_words(&v.receipt);
    let id = "renderer-result";
    widgets::card(ui, id, &title, Some(&note), true, true, |ui| {
        let receipt = match &v.receipt {
            Ok(receipt) => receipt,
            Err(why) => {
                weak(ui, sightline_addons::text::clean(why, 300));
                more_buttons(ui, r, shot, v, None);
                return;
            }
        };
        if let Some(p) = &receipt.picture {
            r.picture.load(ui.ctx(), &shot.folder, &v.id, receipt);
            if let Some(resp) = r.picture.draw(ui)
                && resp.on_hover_text("Open the picture").clicked()
            {
                open_file(r, &shot.folder, &v.id, p);
            }
        }
        if !receipt.about.note.is_empty() {
            weak(ui, &receipt.about.note);
        }
        // The looks of another add-on say nothing here.
        let looks = r.looks();
        let looks = looks.as_deref();
        let ours = r.made_here(receipt);
        let with = made_with(looks.filter(|_| ours), receipt);
        if !with.is_empty() {
            weak(ui, with);
        }
        let mut line = format!("Version {}", v.number());
        for part in [&receipt.about.by, &shot.map] {
            if !part.is_empty() {
                line += &format!(" · {part}");
            }
        }
        weak(ui, line);
        if !ours {
            weak(ui, format!("Made with {}", receipt.producer.id));
        }
        ui.add_space(4.0);
        more_buttons(ui, r, shot, v, Some(receipt));
    });
}

fn find<'a>(l: &'a Listing, folder: &Path, id: &str) -> Option<(&'a Render, &'a Version)> {
    let r = l.renders.iter().find(|r| r.folder == folder)?;
    Some((r, r.versions.iter().find(|v| v.id == id)?))
}

/// What goes on with a version, for the add-on that made it, and what only
/// looks at it, for every one.
fn more_buttons(
    ui: &mut egui::Ui,
    r: &mut Renderers,
    shot: &Render,
    v: &Version,
    receipt: Option<&Receipt>,
) {
    let ours = receipt.filter(|x| r.made_here(x));
    let manifest = r.manifest().cloned();
    let free = !r.busy && r.question.is_none() && r.works();
    let with = |what| Ask::With {
        folder: shot.folder.clone(),
        version: v.id.clone(),
        what,
    };
    if let Some(x) = ours.filter(|x| x.status != Outcome::Done) {
        let some = x.status == Outcome::Partial && x.frames.done > 0;
        let text = if some { "Resume" } else { "Render it" };
        let b = ui.add_enabled_ui(free, |ui| widgets::wide_primary(ui, text));
        let tip = "Render the frames it still lacks, with this version's own settings";
        if b.inner.on_hover_text(tip).clicked() {
            r.ask = Some(with(With::Continue));
        }
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(clip) = receipt.and_then(|x| x.clip.as_ref())
            && ui.button("Play").on_hover_text("Open the video").clicked()
        {
            open_file(r, &shot.folder, &v.id, clip);
        }
        if ui.button("Open folder").clicked() {
            open_dir(r, &shot.folder.join("versions").join(&v.id));
        }
        if let (Some(x), Some(m)) = (ours, &manifest) {
            for a in fitting(m, x) {
                let mut b = ui.add_enabled(free, egui::Button::new(&a.label));
                if let Some(help) = &a.help {
                    b = b.on_hover_text(help);
                }
                if !b.clicked() {
                    continue;
                }
                if let Some(makes) = &a.makes {
                    let what = Open::Make {
                        action: a.id.clone(),
                        kind: makes.preset.clone(),
                        folder: shot.folder.clone(),
                        version: v.id.clone(),
                    };
                    r.field = Field::new(what, version_name(v).to_owned());
                } else {
                    r.ask = Some(with(With::Action {
                        id: a.id.clone(),
                        label: a.label.clone(),
                    }));
                }
            }
            if m.guide.is_some() {
                let tip = "Text for a coding assistant: where this render is and how to change \
                           it. Paste it and add what you want.";
                let b = ui.add_enabled(free, egui::Button::new("Copy brief for an AI"));
                if b.on_hover_text(tip).clicked() {
                    r.ask = Some(with(With::Brief));
                }
            }
        }
        if ui.button("Close").clicked() {
            r.shown = None;
        }
    });
    name_for_action(ui, r, shot, v);
}

/// The add-on's actions that fit a version now.
fn fitting<'a>(m: &'a Renderer, x: &'a Receipt) -> impl Iterator<Item = &'a Action> {
    let only = x.about.actions.as_ref();
    let all = m.actions.iter();
    all.filter(move |a| only.is_none_or(|only| only.contains(&a.id)))
}

/// The name for the look that an action makes from this version.
fn name_for_action(ui: &mut egui::Ui, r: &mut Renderers, shot: &Render, v: &Version) {
    let looks = r.looks();
    let free = !r.busy && r.works();
    let Some(f) = &mut r.field else { return };
    let Open::Make {
        action,
        kind,
        folder,
        version,
    } = &f.what
    else {
        return;
    };
    let Some(l) = looks.filter(|_| (folder, version) == (&shot.folder, &v.id)) else {
        return;
    };
    ui.add_space(4.0);
    let over = replaces(&l, kind, &f.name);
    let typed = name_field(ui, &mut f.name, save_button(over.as_ref()), free);
    let kind = l.settings.kind(kind).map_or("", |k| &k.label);
    weak(ui, format!("It is then under {kind}, for other shots too."));
    if let Some(why) = &f.error {
        ui.colored_label(theme::ERROR, why);
    }
    match typed {
        Typed::Still => {}
        Typed::Cancelled => r.field = None,
        Typed::Done => {
            r.ask = Some(Ask::With {
                folder: folder.clone(),
                version: version.clone(),
                what: With::MakeLook {
                    action: action.clone(),
                    name: f.name.clone(),
                    over,
                },
            });
        }
    }
}

/// What to paste into an assistant.
pub fn brief(folder: &Path, version: &str, guide: &str) -> String {
    format!(
        "This folder is a Counter-Strike 2 camera shot rendered by an add-on of Sightline:\n{}\n\n\
         Read {guide} in it first, then make a new version starting from {version}, preview it, \
         look at the pictures, and render it when it looks right. Never change the versions that \
         are already there.\n\nWhat I want changed: ",
        folder.display()
    )
}

/// How many renders the left panel's heading counts.
pub fn count(r: &Renderers) -> usize {
    r.listing().map_or(0, |l| l.renders.len() + l.more)
}

/// The left panel's list: each render with its versions.
pub fn list(ui: &mut egui::Ui, r: &mut Renderers) {
    let listing = match r.listing() {
        Ok(l) => l,
        Err(why) => {
            weak(ui, format!("The render folder can't be read: {why}."));
            return;
        }
    };
    if listing.renders.is_empty() {
        let label = r.label();
        weak(
            ui,
            format!("Renders with {label} are kept here, each with its versions."),
        );
    }
    let id = egui::Id::new("renderer-list");
    let show = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(AT_ONCE);
    for shot in listing.renders.iter().take(show) {
        ui.add_space(2.0);
        ui.add(egui::Label::new(&shot.name).truncate())
            .on_hover_text(format!("{} · {:.1} s", shot.map, shot.seconds));
        if shot.versions.is_empty() {
            weak(ui, "Nothing rendered yet");
        }
        for v in shot.versions.iter().take(AT_ONCE) {
            let on = r.shown.as_ref();
            let on = on.is_some_and(|(f, id)| *f == shot.folder && *id == v.id);
            let dot = match v.receipt.as_ref().map(|x| (x.status, x.frames.done)) {
                Ok((Outcome::Done, _)) => theme::OK,
                Ok((Outcome::Partial, 1..)) => theme::WARN,
                Err(_) => theme::ERROR,
                _ => theme::egui_rgb(theme::MUTED),
            };
            ui.push_id((&shot.folder, &v.id), |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    let size = egui::vec2(10.0, 16.0);
                    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 3.5, dot);
                    let text = format!("{} · {}", version_name(v), state_words(&v.receipt));
                    let row = ui.add(egui::Button::selectable(on, text).truncate());
                    if row.clicked() {
                        r.shown = Some((shot.folder.clone(), v.id.clone()));
                    }
                });
            });
        }
        let more = shot.versions.len().saturating_sub(AT_ONCE) + shot.more;
        if more > 0 {
            weak(ui, format!("{more} older versions are in its folder."));
        }
    }
    let left = listing.renders.len().saturating_sub(show);
    if left > 0
        && ui
            .button(format!("Show {} more", left.min(AT_ONCE)))
            .clicked()
    {
        ui.data_mut(|d| d.insert_temp(id, show + AT_ONCE));
    }
    if left == 0 && listing.more > 0 {
        weak(ui, format!("{} older ones aren't listed.", listing.more));
    }
    if listing.unreadable > 0 {
        weak(ui, format!("{} can't be read.", listing.unreadable));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_like_speech() {
        assert_eq!(about(40.2), "40 s");
        assert_eq!(about(61.0), "2 min");
        assert_eq!(about(3900.0), "1 h 05 min");
        assert_eq!(about(-3.0), "0 s");
        assert_eq!((&*clock(7.9), &*clock(127.0)), ("0:07", "2:07"));
        assert_eq!(clock(3909.0), "1:05:09");
    }

    /// One that nobody takes up asks for no frames for ever.
    #[test]
    fn a_picture_loads_until_it_is_read() {
        let mut p = Picture::default();
        assert!(!p.is_loading());
        let slot = Loading::default();
        p.loading = Some(slot.clone());
        assert!(p.is_loading());
        *lock_tolerant(&slot) = Some(None);
        assert!(!p.is_loading());
    }

    #[test]
    fn the_brief_says_where_and_what_not_to_touch() {
        let b = brief(Path::new("D:/r/x"), "002-night", "READ_ME.md");
        assert!(b.contains("D:/r/x") && b.contains("READ_ME.md") && b.contains("002-night"));
        assert!(b.contains("Never change the versions"));
    }

    #[test]
    fn a_number_stays_what_is_shown_and_inside_its_limits() {
        assert_eq!(rounded(0.126, 0.0, 1.0), 0.13);
        assert_eq!(rounded(0.012_34, 0.0, 0.05), 0.0123);
        // Rounding must not carry it over an edge.
        assert_eq!(rounded(0.336, 0.0, 0.336), 0.336);
        assert_eq!(rounded(1.336, 0.0, 1.336), 1.336);
    }
}
