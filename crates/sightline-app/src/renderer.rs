//! Rendering a shot with an add-on instead of recording it in CS2
//! (`docs/addons.md`, research §38). Whatever renderer the player installed:
//! stock Sightline names none.
//!
//! Sightline decides what the shot is and writes it down once ([`shot`]): the
//! camera and every player, frame by frame. The add-on turns that into
//! pictures ([`job`] runs it). Everything is kept in one folder per shot with
//! numbered versions, so another look, an assistant or the player can go on
//! from it.
//!
//! What reads a disk, waits for a lock or starts a program is on a thread of
//! its own and leaves its answer in [`Answers`]; [`look`] takes them once a
//! frame. [`desk`] does the reading, every few seconds while the Render
//! workspace is open. The add-on's program is only asked for its setup rows
//! when the player has its column open, and never for a `--screenshot`.
//!
//! What the player picked is in `renderers.json` beside `settings.ron`; which
//! render folders were made here, in `%LOCALAPPDATA%\Sightline\renders.json`.

pub mod computers;
pub mod desk;
pub mod job;
pub mod moments;
pub mod panel;
pub mod shot;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bevy::app::AppExit;
use bevy::prelude::{
    App, IntoScheduleConfigs, Last, MessageReader, MessageWriter, Plugin, Res, ResMut, Resource,
    Startup, Update, info, warn,
};
use bevy::window::WindowFocused;
use sightline_addons::install::Saved;
use sightline_addons::look::{Choice, Choices, Looks, Preset, name_key};
use sightline_addons::manifest::Renderer;
use sightline_addons::render::{Paths, Said};
use sightline_addons::renders::{self, Listing, May};
use sightline_addons::setup::{self, Reply};
use sightline_addons::store::{self, Stored};
use sightline_addons::text::is_folder_name;
use sightline_addons::{Installed, Key};
use sightline_core::Tick;
use sightline_demo::Timeline;

use self::computers::Computers;
use self::desk::{Eye, Its, Offer, Seen, Want};
use self::job::{Bench, Did, Fail, Live, Previewed, Shared, Task, Work};
use self::shot::{Kind, ShotFiles, ShotInput};
use crate::addons::{AddonPage, Engine};
use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::Selection;
use crate::map_import::{lock_tolerant, spawn_worker};
use crate::menu::{Toasts, Windows};
use crate::player_models::{ASSET_SOURCE, ModelsState, PlayerModels};
use crate::project::{Document, Item};

/// How often everything is looked at again while the Render workspace is
/// open.
const LOOK_AGAIN: Duration = Duration::from_secs(5);
/// A choice is written once it has stood for this long.
const SETTLED: Duration = Duration::from_millis(500);
/// A picked add-on that wasn't there for this long was removed; an update by
/// another Sightline takes it away for a moment.
const GONE: Duration = Duration::from_secs(3);

/// What the panel asks for; done by [`act`] in the next frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// The selected item: a few quick frames.
    Preview,
    /// The selected item, whole.
    Render,
    /// The same, with its scene made again from the start.
    Again,
    /// Every ticked item.
    Queue,
    /// Something with a version that exists.
    With {
        folder: PathBuf,
        version: String,
        what: With,
    },
    /// Keep what is on the screen as a look of the player's; `over` is the
    /// one it replaces.
    SaveLook {
        kind: String,
        name: String,
        over: Option<String>,
    },
    RenameLook {
        kind: String,
        id: String,
        name: String,
    },
    RemoveLook {
        kind: String,
        id: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum With {
    /// Render the frames it lacks.
    Continue,
    /// One of the add-on's actions, by its id and label.
    Action { id: String, label: String },
    /// An action that makes a look called `name`.
    MakeLook {
        action: String,
        name: String,
        over: Option<String>,
    },
    /// Copy the words for an assistant.
    Brief,
}

/// `--render-with`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AtStart {
    /// The add-on's key; for one on the list, its id.
    pub renderer: String,
    /// Presets by id. What is named wins over what another one brings.
    pub looks: Vec<String>,
    pub quality: Option<String>,
    pub preview: bool,
    /// Every ticked item.
    pub queue: bool,
    /// Quit once it has ended (not with `--screenshot`).
    pub quit: bool,
}

/// Where the two files are. Tests have their own.
#[derive(Clone, Debug, Default)]
pub struct Files {
    pub choices: Option<PathBuf>,
    pub known: Option<PathBuf>,
}

impl Files {
    fn usual() -> Files {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        Files {
            choices: crate::settings::default_file().map(|f| f.with_file_name("renderers.json")),
            known: local.map(|d| d.join("Sightline").join("renders.json")),
        }
    }
}

/// What the add-on's setup says.
#[derive(Clone, Debug, PartialEq)]
enum Rows {
    Asking,
    Said(Result<Reply, String>),
}

impl Rows {
    fn fine(&self) -> bool {
        matches!(self, Rows::Said(Ok(r)) if r.blocks().is_none())
    }
}

/// A change to the player's looks that is done.
struct Changed {
    /// Whose looks they are: the add-on's key and the install's stamp.
    of: (Key, String),
    /// What was picked when it began.
    choice: Choice,
    did: Result<Change, String>,
    looks: Option<Arc<Looks>>,
}

enum Change {
    Saved(Saved),
    Renamed,
    Removed(Box<Preset>),
}

/// What was clicked, as it was at the click.
struct Clicked {
    bench: Bench,
    tasks: Vec<Task>,
    /// The add-on, and what it is called.
    runs: (Key, String),
}

/// What the background threads found out. Each is taken once.
#[derive(Default)]
struct Answers {
    /// `renderers.json`, which was busy at the start.
    read: Option<Result<Stored<Choices>, String>>,
    /// With the number of the look it was.
    seen: Option<(u64, Result<Seen, String>)>,
    rows: Option<(Key, String, Result<Reply, String>)>,
    /// What was written, or why it wasn't.
    choices: Option<Result<(Choices, Option<PathBuf>), String>>,
    changed: Option<Changed>,
    /// What the player has to say yes to first, if anything.
    gate: Option<(Ask, Result<Option<May>, String>)>,
    computers: Option<computers::Answer>,
    /// The yes is saved.
    yes: Option<(Ask, Result<(), String>)>,
}

/// Why nothing can be rendered now, and the button beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub why: String,
    pub fix: Option<Fix>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Settings > Add-ons.
    Settings,
    LookAgain,
}

/// What [`Renderers::missing`] was worked out from.
#[derive(PartialEq)]
struct MissingOf {
    /// The loaded timeline and the wall geometry, by address.
    from: (usize, Option<usize>),
    size: (u32, u32),
    lacks: Vec<String>,
    label: String,
    path: Option<sightline_core::CameraPath>,
    shot: Option<sightline_core::PovShot>,
}

#[derive(Resource)]
pub struct Renderers {
    engine: Arc<Engine>,
    files: Files,
    doors: job::Doors,
    /// No add-on is asked for its rows: nobody is there (`--screenshot`).
    quiet: bool,
    answers: Arc<Mutex<Answers>>,
    eye: Arc<Mutex<Eye>>,

    seen: Option<Seen>,
    looked: Option<Instant>,
    looking: bool,
    /// The number of the look whose answer counts.
    turn: u64,
    /// Since when the picked one isn't there.
    absent: Option<Instant>,
    /// The picked one's setup, for one install.
    rows: Option<(Key, String, Rows)>,
    /// The player's other computers, if an add-on shares its renders out.
    computers: Option<Computers>,
    /// The Render workspace is open.
    open: bool,
    settings_open: bool,

    /// `None` is CS2.
    picked: Option<Key>,
    choices: Choices,
    /// As they are in the file.
    saved: Choices,
    read: bool,
    reading: bool,
    /// Why they can't be read yet.
    unread: Option<String>,
    touched: Option<Instant>,
    saving: bool,
    /// Changes of the player's that no longer fit.
    pub dropped: usize,

    pub ask: Option<Ask>,
    /// An [`Ask::With`] that may go ahead.
    go: Option<Ask>,
    /// Something is being saved or looked up for the player.
    pub busy: bool,
    /// Going on with a folder from elsewhere: yes or no?
    pub question: Option<(Ask, May)>,
    /// What can start as soon as nothing is in the way.
    ready: Option<Box<Clicked>>,
    /// To be copied by the panel.
    pub copy: Option<String>,

    pub live: Shared,
    /// Why the selected item can't be rendered now.
    pub blocked: Option<Blocked>,
    /// What the renderer can't show of the selected item, and when.
    pub missing: Option<String>,
    missing_of: Option<MissingOf>,
    /// Ticked items that can be rendered, and how many ticked ones can't.
    pub queue: (usize, usize),
    /// Nothing but the selected item is in the way.
    queue_ok: bool,
    /// The add-on at work, and what it is called.
    runs: Option<(Key, String)>,
    /// Why the last thing that was asked for didn't happen.
    pub refused: Option<String>,

    /// The version whose card is shown: its folder and name.
    pub shown: Option<(PathBuf, String)>,
    pub picture: panel::Picture,
    /// The name field or question that is open.
    pub field: Option<panel::Field>,

    at_start: Option<AtStart>,
    /// The at-start render has been asked for, and has ended.
    began: bool,
    ended: bool,
    /// Its exit code. In a queue a failure counts more than a cancel.
    code: u8,
}

impl Renderers {
    pub fn new(engine: Arc<Engine>, files: Files, at_start: Option<AtStart>, quiet: bool) -> Self {
        Self {
            engine,
            files,
            doors: job::Doors::default(),
            quiet,
            answers: Arc::default(),
            eye: Arc::default(),
            seen: None,
            looked: None,
            looking: false,
            turn: 0,
            absent: None,
            rows: None,
            computers: None,
            open: false,
            settings_open: false,
            picked: None,
            choices: Choices::default(),
            saved: Choices::default(),
            read: false,
            reading: false,
            unread: None,
            touched: None,
            saving: false,
            dropped: 0,
            ask: None,
            go: None,
            busy: false,
            question: None,
            ready: None,
            copy: None,
            live: Shared::default(),
            blocked: None,
            missing: None,
            missing_of: None,
            queue: (0, 0),
            queue_ok: false,
            runs: None,
            refused: None,
            shown: None,
            picture: panel::Picture::default(),
            field: None,
            at_start,
            began: false,
            ended: false,
            code: 0,
        }
    }

    /// The Render column is an add-on's.
    pub fn on(&self) -> bool {
        self.picked.is_some()
    }

    pub fn running(&self) -> bool {
        job::lock(&self.live).running
    }

    /// Something a screenshot has to wait for.
    pub fn is_working(&self, rendering: bool) -> bool {
        let first_look = rendering && self.seen.is_none();
        first_look
            || (self.on() && self.its().is_none() && self.offer().is_some())
            || self.running()
            || self.ask.is_some()
            || self.ready.is_some()
            || (self.at_start.is_some() && !self.ended)
    }

    /// Why Sightline can't close now.
    pub fn blocks_closing(&self) -> Option<String> {
        if self.running() {
            let label = self.at_work().unwrap_or("An add-on");
            return Some(format!(
                "{label} is rendering; cancel it in the Render workspace first. Finished frames \
                 are kept, and it can go on from there later."
            ));
        }
        (self.busy || self.saving).then(|| "Sightline is saving something; try again.".into())
    }

    /// As Cancel in the column.
    pub fn stop(&self) {
        job::lock(&self.live)
            .cancel
            .get_or_insert_with(Instant::now);
    }

    /// Those in the switch: what can be used, and the picked one.
    /// While one works there is no other.
    pub fn offers(&self) -> Vec<&Offer> {
        let all = self.seen.iter().flat_map(|s| &s.offers);
        let works = self.runs.as_ref().filter(|_| self.running());
        all.filter(|o| works.is_none_or(|(key, _)| *key == o.key))
            .filter(|o| o.problem.is_none() || self.picked.as_ref() == Some(&o.key))
            .collect()
    }

    /// What the picked one is called.
    pub fn label(&self) -> String {
        let label = self.offer().map(|o| o.label.clone());
        label.unwrap_or_else(|| "the add-on".into())
    }

    /// The label of the one that renders now.
    pub fn at_work(&self) -> Option<&str> {
        let (_, label) = self.runs.as_ref().filter(|_| self.running())?;
        Some(label)
    }

    /// Something that was clicked hasn't begun yet.
    pub fn clicked(&self) -> bool {
        self.on_the_way()
    }

    fn on_the_way(&self) -> bool {
        self.ask.is_some() || self.go.is_some() || self.ready.is_some()
    }

    /// Something was clicked or read that the next frame takes up.
    pub fn wants_frames(&self) -> bool {
        self.on_the_way() || self.busy || self.picture.is_loading()
    }

    /// The add-on itself can be used now.
    fn works(&self) -> bool {
        self.addon_problem().is_none()
    }

    fn ready_for_queue(&self) -> bool {
        self.queue_ok && !self.busy
    }

    /// The picked add-on made this version.
    fn made_here(&self, r: &sightline_addons::render::Receipt) -> bool {
        self.installed()
            .is_some_and(|i| renders::made_by(r, &i.manifest))
    }

    /// The picked renderer, once it was looked at.
    pub fn offer(&self) -> Option<&Offer> {
        let mut all = self.seen.iter().flat_map(|s| &s.offers);
        all.find(|o| Some(&o.key) == self.picked.as_ref())
    }

    fn installed(&self) -> Option<&Installed> {
        self.offer()?.installed.as_ref()
    }

    fn manifest(&self) -> Option<&Renderer> {
        self.installed()?.manifest.renderer.as_ref()
    }

    fn its(&self) -> Option<&Its> {
        let its = self.seen.as_ref()?.its.as_ref()?;
        (Some(&its.key) == self.picked.as_ref()).then_some(its)
    }

    pub fn looks(&self) -> Option<Arc<Looks>> {
        self.its()?.looks.as_ref().ok().cloned()
    }

    pub fn listing(&self) -> Result<Arc<Listing>, String> {
        self.its()
            .map_or_else(|| Ok(Arc::default()), |i| i.renders.clone())
    }

    /// What the player picked for the picked renderer.
    pub fn choice(&self) -> Choice {
        let of = |k: &Key| self.choices.of.get(k.as_str()).cloned();
        self.picked.as_ref().and_then(of).unwrap_or_default()
    }

    pub fn set_choice(&mut self, c: Choice) {
        if let Some(k) = &self.picked
            && self.choices.of.get(k.as_str()) != Some(&c)
        {
            self.choices.of.insert(k.as_str().to_owned(), c);
            self.touched = Some(Instant::now());
        }
    }

    /// Another renderer, or CS2.
    pub fn pick(&mut self, key: Option<Key>) {
        if self.picked == key {
            return;
        }
        self.choices.picked = key.as_ref().map(|k| k.as_str().to_owned());
        self.picked = key;
        self.touched = Some(Instant::now());
        (self.shown, self.field, self.question) = (None, None, None);
        (self.refused, self.missing_of, self.blocked) = (None, None, None);
        (self.dropped, self.absent) = (0, None);
        self.look_again();
    }

    /// Look at everything at once, whatever a look that is under way says.
    pub fn look_again(&mut self) {
        self.turn += 1;
        self.looked = None;
    }

    /// The same, and ask the add-on for its setup again.
    pub fn check_again(&mut self) {
        self.rows = None;
        self.look_again();
    }

    /// The name of the picked one's folder for its renders.
    fn folder(&self) -> Option<String> {
        let key = self.picked.as_ref()?;
        if let Some(f) = self.choice().folder {
            return Some(f);
        }
        let label = &self.manifest()?.label;
        let mut others = self.choices.of.iter().filter(|(k, _)| *k != key.as_str());
        let taken = others.any(|(_, c)| {
            let f = c.folder.as_ref();
            f.is_some_and(|f| name_key(f) == name_key(label))
        });
        Some(if is_folder_name(label) && !taken {
            label.clone()
        } else {
            key.as_str().to_owned()
        })
    }

    /// Where the picked one's render folders are.
    pub fn root(&self, chosen: &Path) -> Option<PathBuf> {
        Some(desk::root(chosen, &self.folder()?))
    }

    /// Why the add-on can't be used now.
    fn addon_problem(&self) -> Option<Blocked> {
        let plain = |why: String| Some(Blocked { why, fix: None });
        if self.seen.is_none() {
            return plain("Looking for add-ons…".into());
        }
        let Some(o) = self.offer() else {
            return plain("That add-on isn't installed any more.".into());
        };
        if let Some(why) = &o.problem {
            let fix = Some(Fix::Settings);
            let why = why.clone();
            return Some(Blocked { why, fix });
        }
        let Some(its) = self.its() else {
            return plain(format!("Reading {}'s settings…", o.label));
        };
        let again = |why| {
            let fix = Some(Fix::LookAgain);
            Some(Blocked { why, fix })
        };
        if let Err(why) = &its.looks {
            return again(format!("{}'s settings can't be read: {why}", o.label));
        }
        if !self.has_setup() || (self.quiet && self.at_start.is_none()) {
            return None;
        }
        match self.rows_now() {
            None | Some(Rows::Asking) => plain(format!("Checking what {} needs…", o.label)),
            Some(Rows::Said(Err(why))) => again(why.clone()),
            Some(Rows::Said(Ok(r))) => r.blocks().map(|row| Blocked {
                why: format!("{}: {}", o.label, row_words(&row.label, &row.detail)),
                fix: Some(Fix::Settings),
            }),
        }
    }

    fn has_setup(&self) -> bool {
        self.installed().is_some_and(|i| i.manifest.has("setup"))
    }

    /// What was asked of the install that is there now.
    fn rows_now(&self) -> Option<&Rows> {
        let (key, stamp, rows) = self.rows.as_ref()?;
        let o = self.offer()?;
        ((key, stamp) == (&o.key, &o.stamp)).then_some(rows)
    }

    /// The paths it asked for, or what is missing.
    fn paths(&self, models: Result<PathBuf, String>) -> Result<Paths, String> {
        let (Some(m), Some(its)) = (self.manifest(), self.its()) else {
            return Ok(Paths::default());
        };
        let get = |name: &str, path: Result<PathBuf, String>| match m.needs(name) {
            true => path.map(Some),
            false => Ok(None),
        };
        Ok(Paths {
            models: get("models", models)?,
            game: get("game", its.places.game.clone())?,
            source2viewer: get("source2viewer", its.places.source2viewer.clone())?,
        })
    }

    // -- on threads of their own -------------------------------------------

    fn start_look(&mut self, cfg: &crate::config::Config, output: Option<&Path>) {
        self.looking = true;
        self.looked = Some(Instant::now());
        let want = Want {
            picked: self.picked.clone(),
            root: self.root(&cfg.render_root(output)),
            installs: cfg.installs.clone(),
            source2viewer: cfg.source2viewer_cli.clone(),
            only_look: self.quiet && self.at_start.is_none(),
        };
        let (engine, eye) = (self.engine.clone(), self.eye.clone());
        let (answers, turn) = (self.answers.clone(), self.turn);
        spawn_worker(
            "look at renderers",
            move || lock_tolerant(&eye).look(&engine, &want),
            move |seen| lock_tolerant(&answers).seen = Some((turn, seen)),
        );
    }

    fn start_rows(&mut self) {
        let Some(i) = self.installed().cloned() else {
            return;
        };
        self.rows = Some((i.key.clone(), i.stamp.clone(), Rows::Asking));
        let (engine, answers) = (self.engine.clone(), self.answers.clone());
        let (key, stamp) = (i.key.clone(), i.stamp.clone());
        spawn_worker(
            "add-on's setup",
            move || engine.with_rules(|rules| setup::list(&engine.addons, &i, rules)),
            move |r| {
                let r = r.and_then(|r| r.map_err(|e| format!("{e:#}")));
                lock_tolerant(&answers).rows = Some((key, stamp, r));
            },
        );
    }

    /// Take what was picked the last time. Not while the file is busy: until it
    /// was read nothing can be picked, and nothing is written over it.
    fn take_choices(&mut self, stored: Stored<Choices>) {
        let then = match stored {
            Stored::Busy(why) => {
                // It is tried again and again; said once.
                if self.unread.as_ref() != Some(&why) {
                    warn!("renderers.json: {why}");
                }
                self.unread = Some(why);
                return;
            }
            Stored::Here(c) => c,
            Stored::Damaged(why) => {
                warn!("renderers.json can't be used, so it starts anew: {why}");
                Choices::default()
            }
        };
        (self.read, self.unread) = (true, None);
        self.saved = then.clone();
        self.choices = then;
        self.picked = self.choices.picked.as_deref().and_then(Key::from_folder);
        self.look_again();
    }

    fn start_reading(&mut self) {
        let Some(file) = self.files.choices.clone() else {
            return;
        };
        self.reading = true;
        let answers = self.answers.clone();
        spawn_worker(
            "reading choices",
            move || store::read_soon(&file),
            move |r| lock_tolerant(&answers).read = Some(r),
        );
    }

    /// Write what differs from what is saved, and nothing else: a second
    /// Sightline may have written its own.
    fn write_choices(&mut self) {
        let Some(file) = self.files.choices.clone() else {
            return;
        };
        (self.saving, self.touched) = (true, None);
        let (now, old) = (self.choices.clone(), self.saved.clone());
        let answers = self.answers.clone();
        let work = move || save_choices(&file, now, &old);
        spawn_worker("saving choices", work, move |r| {
            let r = r.and_then(|r| r.map_err(|e| format!("{e:#}")));
            lock_tolerant(&answers).choices = Some(r);
        });
    }

    /// As [`Renderers::write_choices`], right here.
    fn save_now(&self) -> Result<()> {
        let theirs = self.at_start.is_none() && !self.quiet;
        if let Some(file) = &self.files.choices
            && self.read
            && theirs
            && self.choices != self.saved
        {
            save_choices(file, self.choices.clone(), &self.saved)?;
        }
        Ok(())
    }

    /// Save, rename or remove a look of the player's.
    fn change_look(&mut self, ask: Ask) {
        let (Some(i), Some(looks)) = (self.installed().cloned(), self.looks()) else {
            self.refused = Some("The looks aren't read yet.".into());
            return;
        };
        self.busy = true;
        // What a look that is under way says of the looks is old by then.
        self.turn += 1;
        let (engine, answers) = (self.engine.clone(), self.answers.clone());
        let choice = self.choice();
        let of = (i.key.clone(), i.stamp.clone());
        let (theirs, begun) = (of.clone(), choice.clone());
        let work = move || {
            let a = &engine.addons;
            let did = match &ask {
                Ask::SaveLook { kind, name, over } => a
                    .save_look(&i, &choice, kind, name, over.as_deref())
                    .map(Change::Saved),
                Ask::RenameLook { kind, id, name } => {
                    a.rename_look(&i, kind, id, name).map(|()| Change::Renamed)
                }
                Ask::RemoveLook { kind, id } => {
                    let gone = looks.of_kind(kind).find(|p| p.id == *id).cloned();
                    let gone = gone.context("That look isn't here any more.");
                    gone.and_then(|p| {
                        a.remove_look(&i, kind, id)?;
                        Ok(Change::Removed(Box::new(p)))
                    })
                }
                _ => Err(anyhow::anyhow!("that isn't a change to a look")),
            };
            Changed {
                of: theirs,
                choice,
                did: did.map_err(|e| format!("{e:#}")),
                looks: Looks::of(a, &i).ok().map(Arc::new),
            }
        };
        spawn_worker("saving a look", work, move |r| {
            lock_tolerant(&answers).changed = Some(r.unwrap_or_else(|why| Changed {
                of,
                choice: begun,
                did: Err(why),
                looks: None,
            }));
        });
    }

    /// See whether the player has to be asked before going on with a folder.
    fn start_gate(&mut self, ask: Ask) {
        let Ask::With { folder, .. } = &ask else {
            return;
        };
        let (Some(list), Some(key)) = (self.files.known.clone(), self.picked.clone()) else {
            return;
        };
        self.busy = true;
        let (folder, answers) = (folder.clone(), self.answers.clone());
        spawn_worker(
            "look at a render folder",
            move || job::question(&list, &folder, &key),
            move |r| {
                let r = r.and_then(|r| r.map_err(|e| format!("{e:#}")));
                lock_tolerant(&answers).gate = Some((ask, r));
            },
        );
    }

    /// The player's answer to [`Renderers::question`].
    pub fn answer(&mut self, yes: bool) {
        let Some((ask, may)) = self.question.take().filter(|_| yes) else {
            return;
        };
        let Some(list) = self.files.known.clone() else {
            return;
        };
        self.busy = true;
        let answers = self.answers.clone();
        spawn_worker(
            "saving an answer",
            move || renders::remember_yes(&list, may),
            move |r| {
                let r = r.and_then(|r| r.map_err(|e| format!("{e:#}")));
                lock_tolerant(&answers).yes = Some((ask, r));
            },
        );
    }

    /// What was asked for doesn't happen, and why; `private` as in
    /// [`job::Ended`].
    fn refuse(&mut self, why: String, private: bool) {
        let ended = job::Ended {
            label: String::new(),
            folder: None,
            version: None,
            result: Err(Fail::Why(why.clone())),
            private,
        };
        // One from the command line is logged when it ends.
        if self.at_start.is_none() {
            warn!("render with an add-on: {}", ended.for_log(&why));
        } else {
            job::lock(&self.live).ended.push(ended);
        }
        self.refused = Some(why);
    }

    /// Start what was clicked.
    fn start(&mut self, c: Clicked) -> Result<()> {
        // Making a look leaves the shown version where it is.
        let makes_look = |t: &Task| matches!(t.work, Work::MakeLook { .. });
        if !c.tasks.iter().any(makes_look) {
            self.shown = None;
        }
        self.field = None;
        anyhow::ensure!(
            job::start(&self.live, c.bench, c.tasks),
            "Something is being rendered already."
        );
        self.runs = Some(c.runs);
        Ok(())
    }

    /// Whether this shot has a scene already that the add-on can make again.
    /// Only for the button: by the shot's name and length, so a shot that
    /// was changed since can look like one. That one gets a new scene anyway.
    fn is_prepared(&self, name: &str, seconds: f64) -> bool {
        let (Some(m), Ok(all)) = (self.manifest(), self.listing()) else {
            return false;
        };
        let name = renders::shown_name(name);
        let same = |r: &&renders::Render| r.name == name && (r.seconds - seconds).abs() < 0.1;
        let scene = |v: &renders::Version| {
            let r = v.receipt.as_ref();
            r.is_ok_and(|r| r.scene && self.made_here(r))
        };
        m.prepares_again()
            && all
                .renders
                .iter()
                .filter(same)
                .any(|r| r.versions.iter().any(scene))
    }

    /// Take what the threads found out.
    fn collect(&mut self, toasts: &mut Toasts) {
        let a = std::mem::take(&mut *lock_tolerant(&self.answers));
        if let Some(r) = a.read {
            self.reading = false;
            match r {
                Ok(stored) => self.take_choices(stored),
                Err(why) => warn!("{why}"),
            }
        }
        if let Some((turn, seen)) = a.seen {
            self.looking = false;
            match seen {
                // Something changed since it began, so it looks again.
                Ok(_) if turn != self.turn => self.looked = None,
                Ok(seen) => self.take_seen(seen),
                Err(why) => warn!("{why}"),
            }
        }
        if let Some((key, stamp, r)) = a.rows {
            self.rows = Some((key, stamp, Rows::Said(r)));
        }
        if let Some(r) = a.choices {
            self.saving = false;
            match r {
                Ok((written, aside)) => {
                    self.saved = written;
                    if let Some(f) = aside {
                        let name = f.file_name().unwrap_or_default().to_string_lossy();
                        toasts.push(
                            format!(
                                "What you had picked for add-on renderers couldn't be read, so it \
                                 starts fresh. The old file is kept as {name}."
                            ),
                            true,
                        );
                    }
                }
                Err(why) => {
                    warn!("the render choices weren't saved: {why}");
                    // Again in a while.
                    self.touched = Some(Instant::now() + LOOK_AGAIN);
                }
            }
        }
        if let Some(c) = a.changed {
            self.busy = false;
            self.take_change(c, toasts);
        }
        if let Some((ask, r)) = a.gate {
            self.busy = false;
            match r {
                Ok(None) => self.go = Some(ask),
                Ok(Some(may)) => self.question = Some((ask, may)),
                Err(why) => self.refused = Some(why),
            }
        }
        if let Some(answer) = a.computers {
            self.take_computers(answer);
        }
        if let Some((ask, r)) = a.yes {
            self.busy = false;
            match r {
                // It is looked at once more, now with the yes in the list.
                Ok(()) => self.ask = Some(ask),
                Err(why) => self.refused = Some(why),
            }
        }
    }

    fn take_seen(&mut self, seen: Seen) {
        let first =
            self.its().map(|i| (&i.key, &i.stamp)) != seen.its.as_ref().map(|i| (&i.key, &i.stamp));
        self.seen = Some(seen);
        if let Some(looks) = self.looks() {
            let mut c = self.choice();
            let dropped = looks.fit(&mut c);
            if first {
                self.dropped = 0;
            }
            self.dropped += dropped;
            // Nothing is written for a renderer the player only looked at.
            if self
                .choices
                .of
                .contains_key(self.picked.as_ref().map_or("", Key::as_str))
            {
                self.set_choice(c);
            }
        }
        // The list, for a renderer that was picked before anything was seen,
        // was looked for without its folder's name.
        if first && self.its().is_some() {
            self.looked = None;
        }
    }

    fn take_change(&mut self, c: Changed, toasts: &mut Toasts) {
        // What is on the screen may be another add-on's by now.
        let its = self.its().map(|i| (&i.key, &i.stamp));
        if its != Some((&c.of.0, &c.of.1)) {
            if let Err(why) = c.did {
                toasts.push(why, true);
            }
            self.look_again();
            return;
        }
        if let (Some(new), Some(its)) = (&c.looks, self.seen.as_mut().and_then(|s| s.its.as_mut()))
        {
            its.looks = Ok(new.clone());
        }
        self.look_again();
        let change = match c.did {
            Ok(change) => change,
            Err(why) => {
                match &mut self.field {
                    Some(f) => f.error = Some(why),
                    None => self.refused = Some(why),
                }
                return;
            }
        };
        self.field = None;
        let Some(looks) = c.looks else {
            return;
        };
        let mut choice = self.choice();
        match change {
            Change::Saved(s) => {
                if let Some(p) = looks.of_kind(&s.kind).find(|p| p.id == s.id) {
                    // Whatever the player picked meanwhile stays picked.
                    if choice == c.choice {
                        looks.saved(&mut choice, p);
                    }
                    toasts.push(format!("{} is saved", p.name()), false);
                }
                for f in s.left {
                    warn!("still in use, so it stayed: {}", f.display());
                }
            }
            Change::Renamed => {}
            Change::Removed(p) => {
                looks.removed(&mut choice, &p);
                let words = format!(
                    "{} is in Removed files now, under Settings > Add-ons",
                    p.name()
                );
                toasts.push(words, false);
            }
        }
        self.set_choice(choice);
    }
}

fn row_words(label: &str, detail: &str) -> String {
    match detail {
        "" => format!("{label} isn't set up yet."),
        detail => format!("{label}: {detail}"),
    }
}

pub struct RendererPlugin {
    pub at_start: Option<AtStart>,
    pub quiet: bool,
}

impl Plugin for RendererPlugin {
    fn build(&self, app: &mut App) {
        let engine = app.world().resource::<AddonPage>().engine();
        app.insert_resource(Renderers::new(
            engine,
            Files::usual(),
            self.at_start.clone(),
            self.quiet,
        ))
        .add_systems(Startup, |mut r: ResMut<Renderers>| r.begin())
        .add_systems(Update, (look, check, begin_at_start, act, finish).chain())
        .add_systems(Last, save_on_exit);
    }
}

impl Renderers {
    fn begin(&mut self) {
        // Before the first frame, like the settings. A command has only this
        // one try, so it waits a moment for a busy file.
        let read = match self.at_start {
            Some(_) => store::read_soon,
            None => store::read,
        };
        match self.files.choices.as_deref().map(read) {
            Some(stored) => self.take_choices(stored),
            None => self.read = true,
        }
        let Some(at) = &self.at_start else {
            return;
        };
        // If it couldn't be read now it isn't read later either: that would
        // put the player's pick in the place of what was asked for.
        self.read = true;
        // Its own first looks and default quality, not the saved ones, and
        // nothing of it is saved. Only the folder stays where it was.
        self.picked = Key::from_folder(&at.renderer);
        let folder = self.choice().folder;
        if let Some(k) = &self.picked {
            let fresh = Choice {
                folder,
                ..Choice::default()
            };
            self.choices.of.insert(k.as_str().to_owned(), fresh);
        }
    }
}

/// Write what `now` has and `old` hadn't. Returns what is saved then, and where
/// a file that couldn't be read went.
fn save_choices(file: &Path, now: Choices, old: &Choices) -> Result<(Choices, Option<PathBuf>)> {
    let sent = now.clone();
    let (_, aside) = store::change(file, |c: &mut Choices| {
        if now.picked != old.picked {
            c.picked = now.picked;
        }
        let new = now.of.into_iter();
        c.of.extend(new.filter(|(k, choice)| old.of.get(k) != Some(choice)));
    })?;
    Ok((sent, aside))
}

/// What goes on around the column.
#[derive(Clone, Copy, Debug, Default)]
struct Around {
    /// The Render workspace is open.
    rendering: bool,
    /// Settings are open.
    settings: bool,
    /// The window just got the focus.
    back: bool,
    /// The Add-ons page installs or removes something.
    page_works: bool,
}

impl Renderers {
    /// Take what the threads found, look again when it is time, keep the
    /// choice.
    fn tick(
        &mut self,
        cfg: &crate::config::Config,
        output: Option<&Path>,
        around: Around,
        toasts: &mut Toasts,
    ) {
        let looked = self.looking;
        self.collect(toasts);
        if !self.read && !self.reading {
            self.start_reading();
        }
        // What a render from the command line or a screenshot picks isn't the
        // player's choice.
        let theirs = self.at_start.is_none() && !self.quiet;
        let settled = self.touched.is_some_and(|t| Instant::now() >= t + SETTLED);
        if settled && self.read && !self.saving && theirs {
            if self.choices == self.saved {
                self.touched = None;
            } else {
                self.write_choices();
            }
        }
        let closed =
            std::mem::replace(&mut self.settings_open, around.settings) && !around.settings;
        if !around.rendering && self.at_start.is_none() {
            self.open = false;
            return;
        }
        let opened = !std::mem::replace(&mut self.open, true);
        // One that stays away was removed. While the page, or another
        // Sightline, works on add-ons it may be between two folders.
        if looked && !self.looking && self.on() && self.at_start.is_none() {
            let sure = self.seen.as_ref().is_some_and(|s| !s.unsure) && !around.page_works;
            if self.offer().is_some() || !sure {
                self.absent = None;
            } else if self.absent.is_some_and(|t| t.elapsed() >= GONE) {
                self.pick(None);
            } else {
                self.absent.get_or_insert_with(Instant::now);
            }
        }
        if closed || around.back {
            self.looked = None;
            // The player may just have done what a row asked for.
            let rows = self.rows_now();
            if rows.is_some_and(|rows| !rows.fine() && *rows != Rows::Asking) {
                self.rows = None;
            }
        }
        if !self.looking && self.looked.is_none_or(|t| t.elapsed() >= LOOK_AGAIN) {
            self.start_look(cfg, output);
        }
        let asks = self.has_setup()
            && self.offer().is_some_and(|o| o.problem.is_none())
            && self.rows_now().is_none()
            && (!self.quiet || self.at_start.is_some());
        if asks && !matches!(self.rows, Some((_, _, Rows::Asking))) {
            self.start_rows();
        }
        // Settings are where another computer is connected.
        self.see_computers(opened || closed);
    }

    /// Begin with what was asked. What needs no question goes on at once.
    fn take_ask(&mut self) {
        let Some(ask) = self.ask.take() else { return };
        (self.refused, self.question) = (None, None);
        match ask {
            _ if self.busy => {}
            Ask::SaveLook { .. } | Ask::RenameLook { .. } | Ask::RemoveLook { .. } => {
                self.change_look(ask);
            }
            Ask::With { .. } => self.start_gate(ask),
            Ask::Preview | Ask::Render | Ask::Again | Ask::Queue => self.go = Some(ask),
        }
    }
}

fn look(
    mut r: ResMut<Renderers>,
    cfg: Res<AppConfig>,
    doc: Res<Document>,
    windows: Res<Windows>,
    page: Res<AddonPage>,
    mut toasts: ResMut<Toasts>,
    mut focus: MessageReader<WindowFocused>,
) {
    let around = Around {
        rendering: windows.rendering(),
        settings: windows.settings,
        back: focus.read().filter(|f| f.focused).count() > 0,
        page_works: page.blocks_closing(),
    };
    r.tick(
        &cfg.0,
        doc.render.output_dir.as_deref(),
        around,
        &mut toasts,
    );
}

/// What was picked in the last moment before Sightline closed.
fn save_on_exit(mut exit: MessageReader<AppExit>, r: Res<Renderers>) {
    if exit.read().next().is_some()
        && let Err(e) = r.save_now()
    {
        warn!("the render choices weren't saved: {e:#}");
    }
}

/// The selected item: the POV or follow shot, else the active path.
fn selected(doc: &Document, sel: &Selection) -> Option<Item> {
    match sel.active_shot(doc) {
        Some(_) => sel.shot.map(Item::Shot),
        None => sel.active(doc).map(|_| Item::Path(sel.path)),
    }
}

/// The picked renderer, as far as it decides what can be rendered.
struct Able<'a> {
    label: &'a str,
    m: &'a Renderer,
}

impl Able<'_> {
    /// Why it can't render an item.
    fn problem(&self, doc: &Document, item: Item, tl: &Timeline) -> Option<Blocked> {
        let label = self.label;
        let plain = |why| Some(Blocked { why, fix: None });
        let s = match item {
            Item::Path(i) => {
                let p = doc.paths.get(i)?;
                if !p.can_eval() {
                    return plain(format!(
                        "{} needs more keys before it can be rendered.",
                        p.name
                    ));
                }
                if !self.m.renders("path") {
                    return plain(format!("{label} doesn't render camera paths."));
                }
                return None;
            }
            Item::Shot(i) => doc.shots.get(i)?,
        };
        if !s.is_follow() {
            return plain(format!("{label} doesn't render a player's own view."));
        }
        if !self.m.renders("follow") {
            return plain(format!("{label} doesn't render follow shots."));
        }
        let there = crate::editor::player_index(tl, s.player)
            .is_some_and(|p| tl.aim_at(p, s.start).is_some());
        if !there {
            return plain(format!(
                "{}: its player isn't alive when it starts.",
                s.name
            ));
        }
        None
    }
}

/// Everything that can be in the way of a render.
#[derive(Default)]
struct Facts {
    addon: Option<Blocked>,
    demo: bool,
    look: Option<String>,
    models: Option<String>,
    path: Option<String>,
    cs2: Option<String>,
    /// Nothing is selected.
    no_shot: bool,
    shot: Option<Blocked>,
}

/// The first of them, in the order the player can do something about it.
fn first_reason(f: &Facts) -> Option<Blocked> {
    if f.addon.is_some() {
        return f.addon.clone();
    }
    let why = (!f.demo)
        .then(|| "Open a demo first.".to_owned())
        .or_else(|| f.look.clone())
        .or_else(|| f.models.clone())
        .or_else(|| f.path.clone())
        .or_else(|| f.cs2.clone())
        .or_else(|| {
            f.no_shot
                .then(|| "Add a camera path or a shot first.".into())
        });
    match why {
        Some(why) => Some(Blocked { why, fix: None }),
        None => f.shot.clone(),
    }
}

/// What has CS2 open, or is about to.
#[derive(bevy::ecs::system::SystemParam)]
struct Cs2<'w> {
    rec: Res<'w, crate::record::Recorder>,
    preview: Res<'w, crate::preview::Preview>,
    capture: Res<'w, crate::bodies::CaptureJob>,
}

impl Cs2<'_> {
    /// Also for a render that needs no CS2: both want the graphics card.
    fn refusal(&self) -> Option<String> {
        let users = crate::cs2::Users {
            render: Some(&self.rec),
            play: Some(&self.preview),
            capture: Some(&self.capture),
        };
        users.refusal()
    }
}

fn models_problem(models: &PlayerModels) -> Option<String> {
    if models.is_working() {
        return Some("The player models are still being prepared.".into());
    }
    match &models.state {
        ModelsState::Ready(_) => None,
        ModelsState::Failed(why) => Some(format!("The player models couldn't be made: {why}")),
        _ => Some("There are no player models yet.".into()),
    }
}

/// Keep [`Renderers::blocked`], [`Renderers::queue`] and
/// [`Renderers::missing`] up to date.
#[allow(clippy::too_many_arguments)]
fn check(
    mut r: ResMut<Renderers>,
    cfg: Res<AppConfig>,
    doc: Res<Document>,
    sel: Res<Selection>,
    windows: Res<Windows>,
    demo: Option<Res<DemoTimeline>>,
    status: Res<DemoStatus>,
    models: Res<PlayerModels>,
    cs2: Cs2,
    walls: Res<crate::wall_check::WallCheck>,
    bodies: Res<crate::bodies::DemoBodies>,
    mut aims: ResMut<crate::follow_aim::FollowAims>,
) {
    if !r.on() || !(windows.rendering() || r.at_start.is_some()) {
        return;
    }
    let ready = matches!(*status, DemoStatus::Ready { .. });
    let tl = demo.as_ref().filter(|_| ready).map(|d| d.0.clone());
    let item = selected(&doc, &sel);
    let label = r.offer().map(|o| o.label.clone()).unwrap_or_default();
    let manifest = r.manifest().cloned();
    let manifest = manifest.as_ref();
    let with = manifest.map(|m| Able { label: &label, m });
    let problem = |item, tl: &Timeline| with.as_ref()?.problem(&doc, item, tl);
    let models_path = models_folder(cfg.0.models_dir.as_deref(), &models);
    let mut facts = Facts {
        addon: r.addon_problem(),
        demo: tl.is_some(),
        look: r
            .looks()
            .and_then(|l| l.wait(&r.choice()))
            .map(|w| w.words()),
        models: manifest
            .filter(|m| m.needs("models"))
            .and_then(|_| models_problem(&models)),
        path: r.paths(models_path).err(),
        cs2: cs2.refusal(),
        no_shot: false,
        shot: None,
    };
    r.queue_ok = first_reason(&facts).is_none();
    facts.no_shot = item.is_none();
    facts.shot = tl.as_ref().zip(item).and_then(|(tl, i)| problem(i, tl));
    r.blocked = first_reason(&facts);
    let of = tl.as_ref().zip(item).zip(manifest);
    let of = of.map(|((tl, item), m)| MissingOf {
        from: (
            Arc::as_ptr(tl) as usize,
            walls.geometry().map(|g| std::ptr::from_ref(g) as usize),
        ),
        size: (doc.render.width, doc.render.height),
        lacks: m.lacks.clone(),
        label: label.clone(),
        path: match item {
            Item::Path(i) => doc.paths.get(i).cloned(),
            Item::Shot(_) => None,
        },
        shot: match item {
            Item::Path(_) => None,
            Item::Shot(i) => doc.shots.get(i).cloned(),
        },
    });
    if r.missing_of != of {
        r.missing = tl
            .as_ref()
            .zip(item)
            .zip(manifest)
            .and_then(|((tl, item), m)| {
                if m.lacks.is_empty() || problem(item, tl).is_some() {
                    return None;
                }
                let walls = walls.geometry().map(|g| &g.bvh);
                let mut found = missing(&doc, item, tl, walls, &bodies.lock(), &mut aims);
                found.retain(|f| m.lacks.iter().any(|l| l == f.what.word()));
                moments::warning(&label, &found)
            });
        r.missing_of = of;
    }
    r.queue = tl.map_or((0, 0), |tl| {
        let all = ticked(&doc);
        let ok = all.iter().filter(|&&i| problem(i, &tl).is_none()).count();
        (ok, all.len() - ok)
    });
}

/// The moments in an item that a renderer may not show.
fn missing(
    doc: &Document,
    item: Item,
    tl: &Timeline,
    walls: Option<&sightline_core::bvh::Bvh>,
    held: &crate::bodies::BodyState,
    aims: &mut crate::follow_aim::FollowAims,
) -> Vec<moments::Moment> {
    let aspect = f64::from(doc.render.width) / f64::from(doc.render.height.max(1));
    let found = match item {
        Item::Path(i) => doc.paths.get(i).and_then(|p| {
            let eval = p.evaluator(tl.tick_rate())?;
            let range = p.tick_range()?;
            Some(moments::find(tl, range, aspect, walls, |t| {
                eval.eval_tick(t)
            }))
        }),
        Item::Shot(i) => doc.shots.get(i).and_then(|s| {
            let player = crate::editor::player_index(tl, s.player)?;
            Some(moments::find(tl, (s.start, s.end), aspect, walls, |t| {
                crate::editor::shot_pose_with(aims, tl, Some(&held.bodies), s, player, t)
            }))
        }),
    };
    found.unwrap_or_default()
}

fn ticked(doc: &Document) -> Vec<Item> {
    doc.ordered()
        .into_iter()
        .filter(|&i| match i {
            Item::Path(i) => !doc.paths[i].left_out,
            Item::Shot(i) => !doc.shots[i].left_out,
        })
        .collect()
}

/// The choice `--render-with` asks for.
fn choice_at_start(looks: &Looks, at: &AtStart, choice: &mut Choice) -> Result<()> {
    let mut named = Vec::new();
    for id in &at.looks {
        let p = looks.presets.iter().find(|p| p.id == *id);
        named.push(p.with_context(|| format!("there is no look called {id}"))?);
    }
    // Twice, so that what is named wins over what another one brings.
    for p in named.iter().chain(&named) {
        if choice.look.get(&p.kind).map(|w| &w.id) != Some(&p.id) {
            looks.pick(choice, p);
        }
    }
    if let Some(id) = &at.quality {
        let q = looks.settings.quality(id);
        looks.pick_quality(
            choice,
            q.with_context(|| format!("there is no quality called {id}"))?,
        );
    }
    match looks.wait(choice) {
        Some(w) => bail!("{}", w.words()),
        None => Ok(()),
    }
}

/// Once the demo and the add-on are ready, ask for the render that
/// `--render-with` wants.
fn begin_at_start(
    mut r: ResMut<Renderers>,
    status: Res<DemoStatus>,
    demo: Option<Res<DemoTimeline>>,
    models: Res<PlayerModels>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(at) = r.at_start.clone().filter(|_| !r.began) else {
        return;
    };
    let begin = (|| -> Result<Option<()>> {
        match &*status {
            // The timeline comes a moment after the status.
            DemoStatus::Ready { .. } if demo.is_some() => {}
            DemoStatus::Failed { error, .. } => bail!("the demo did not load: {error}"),
            _ => return Ok(None),
        }
        let missing = || format!("there is no add-on called {}", at.renderer);
        anyhow::ensure!(r.picked.is_some(), missing());
        if r.seen.is_none() {
            return Ok(None);
        }
        let offer = r.offer().with_context(missing)?;
        if let Some(why) = &offer.problem {
            bail!("{} (Settings > Add-ons)", why.trim_end_matches('.'));
        }
        let Some(its) = r.its() else {
            return Ok(None);
        };
        if let Err(why) = &its.looks {
            bail!("{}'s settings can't be read: {why}", offer.label);
        }
        if r.has_setup() && matches!(r.rows_now(), None | Some(Rows::Asking)) {
            return Ok(None);
        }
        let waits = matches!(models.state, ModelsState::Idle) || models.is_working();
        if r.manifest().is_some_and(|m| m.needs("models")) && waits {
            return Ok(None);
        }
        let mut choice = r.choice();
        choice_at_start(&*r.looks().context("no looks")?, &at, &mut choice)?;
        r.set_choice(choice);
        if let Some(b) = r.addon_problem() {
            let place = match b.fix {
                Some(Fix::Settings) => " (Settings > Add-ons)",
                _ => "",
            };
            bail!("{}{place}", b.why);
        }
        Ok(Some(()))
    })();
    match begin {
        Ok(None) => {}
        Ok(Some(())) => {
            r.began = true;
            r.ask = Some(match (at.queue, at.preview) {
                (true, _) => Ask::Queue,
                (_, true) => Ask::Preview,
                _ => Ask::Render,
            });
        }
        Err(e) => {
            eprintln!("--render-with: {e:#}");
            (r.began, r.ended) = (true, true);
            r.refused = Some(format!("{e:#}"));
            if at.quit {
                exit.write(AppExit::from_code(2));
            }
        }
    }
}

/// What goes on with a version.
fn going_on(folder: &Path, version: &str, what: With) -> Option<Task> {
    let (folder, version) = (folder.to_owned(), version.to_owned());
    let (label, work) = match what {
        With::Continue => (version.clone(), Work::Finish { folder, version }),
        With::Action { id, label } => (
            label,
            Work::Action {
                id,
                folder,
                version,
            },
        ),
        With::MakeLook { action, name, over } => (
            name.clone(),
            Work::MakeLook {
                action,
                folder,
                version,
                name,
                over,
            },
        ),
        With::Brief => return None,
    };
    Some(Task { label, work })
}

/// Do what the panel asked.
#[allow(clippy::too_many_arguments)]
fn act(
    mut r: ResMut<Renderers>,
    cfg: Res<AppConfig>,
    doc: Res<Document>,
    sel: Res<Selection>,
    (demo, status): (Option<Res<DemoTimeline>>, Res<DemoStatus>),
    models: Res<PlayerModels>,
    cs2: Cs2,
    bodies: Res<crate::bodies::DemoBodies>,
    mut aims: ResMut<crate::follow_aim::FollowAims>,
    mut toasts: ResMut<Toasts>,
) {
    r.take_ask();
    if let Some(c) = r.ready.take() {
        // Minutes can lie between the click and here.
        let started = match (r.running(), cs2.refusal(), r.addon_problem()) {
            (true, ..) => Err(("Something is being rendered already.".into(), false)),
            (_, Some(why), _) => Err((why, false)),
            // It can be in the add-on's words.
            (.., Some(b)) if r.picked.as_ref() == Some(&c.runs.0) => Err((b.why, true)),
            _ => r.start(*c).map_err(|e| (format!("{e:#}"), false)),
        };
        if let Err((why, private)) = started {
            r.refuse(why, private);
        }
        return;
    }
    let Some(ask) = r.go.take() else {
        return;
    };
    if let Ask::With {
        folder,
        version,
        what: With::Brief,
    } = &ask
    {
        if let Some(guide) = r.manifest().and_then(|m| m.guide.as_deref()) {
            r.copy = Some(panel::brief(folder, version, guide));
            toasts.push(
                "Copied. Paste it to your assistant and add what you want",
                false,
            );
        }
        return;
    }
    let made = (|| -> Result<()> {
        anyhow::ensure!(!r.running(), "Something is being rendered already.");
        // Also for what goes on with a version, whose shot isn't the selected
        // one.
        if let Some(why) = cs2.refusal() {
            bail!("{why}");
        }
        if let Some(b) = r.addon_problem() {
            bail!(Said(b.why));
        }
        let (offer, manifest) = r
            .offer()
            .zip(r.manifest())
            .context("No add-on is picked.")?;
        let (offer, manifest) = (offer.clone(), manifest.clone());
        if manifest.needs("models")
            && let Some(why) = models_problem(&models)
        {
            bail!("{why}");
        }
        let models_path = models_folder(cfg.0.models_dir.as_deref(), &models);
        let paths = r.paths(models_path).map_err(anyhow::Error::msg)?;
        let items = match &ask {
            Ask::Preview | Ask::Render | Ask::Again => selected(&doc, &sel).into_iter().collect(),
            Ask::Queue => ticked(&doc),
            _ => vec![],
        };
        let sharing = match &ask {
            Ask::Render | Ask::Again | Ask::Queue => r.sharing(),
            Ask::With { what, .. } if *what == With::Continue => r.sharing(),
            _ => Ok(None),
        };
        let sharing = sharing.map_err(anyhow::Error::msg)?;
        let choice = r.choice();
        // Right here, since it needs the project as it is at the click: about
        // 8 ms for ten seconds of film (research §38).
        let mut tasks = Vec::new();
        let with = Able {
            label: &offer.label,
            m: &manifest,
        };
        for item in items {
            let tl = &demo.as_ref().context("Open a demo first.")?.0;
            if let Some(Blocked { why, .. }) = with.problem(&doc, item, tl) {
                if ask == Ask::Queue {
                    // The panel says how many before the click.
                    if r.at_start.is_some() {
                        let name = match item {
                            Item::Path(i) => &doc.paths[i].name,
                            Item::Shot(i) => &doc.shots[i].name,
                        };
                        let why = why.strip_prefix(&format!("{name}: ")).unwrap_or(&why);
                        eprintln!("--render-with: left out \"{name}\": {why}");
                        // An installed Sightline has nowhere to print to.
                        warn!("render with an add-on: left out \"{name}\": {why}");
                    }
                    continue;
                }
                bail!("{why}");
            }
            let files = shot_files(&doc, item, tl, &models, &bodies.lock(), &mut aims, &choice)?;
            // Render right after a preview goes on with it.
            let after: Option<Box<Previewed>> = match ask {
                Ask::Render => job::lock(&r.live).previewed.clone(),
                _ => None,
            };
            tasks.push(Task {
                label: files.shot.name.clone(),
                work: Work::Make {
                    files: Box::new(files),
                    choice: choice.clone(),
                    preview: ask == Ask::Preview,
                    after,
                    anew: ask == Ask::Again,
                },
            });
        }
        if let Ask::With {
            folder,
            version,
            what,
        } = &ask
        {
            tasks.extend(going_on(folder, version, what.clone()));
        }
        if tasks.is_empty() {
            bail!("Nothing to render.");
        }
        let chosen = cfg.0.render_root(doc.render.output_dir.as_deref());
        let runs = (offer.key.clone(), offer.label.clone());
        let bench = Bench {
            engine: r.engine.clone(),
            key: offer.key,
            stamp: offer.stamp,
            root: r.root(&chosen).context("There is no render folder.")?,
            known: r.files.known.clone().context("LOCALAPPDATA isn't set.")?,
            paths,
            installs: cfg.0.installs.clone(),
            demo: match &*status {
                DemoStatus::Ready { path, of, .. } => of.map(|of| (path.clone(), of)),
                _ => None,
            },
            doors: r.doors.clone(),
            sharing,
        };
        // An update with another label goes on in the same folder.
        if choice.folder.is_none() {
            let folder = r.folder();
            r.set_choice(Choice { folder, ..choice });
        }
        r.ready = Some(Box::new(Clicked { bench, tasks, runs }));
        Ok(())
    })();
    if let Err(e) = made {
        r.refuse(format!("{e:#}"), e.is::<Said>());
    }
}

/// `models://14202-move2/agents/x.glb` → the game build's folder, and the
/// model's own path, which is the same as in the game.
fn split_asset(asset: &str) -> Option<(&str, &str)> {
    asset
        .strip_prefix(ASSET_SOURCE)?
        .strip_prefix("://")?
        .split_once('/')
}

/// The folder the player models in use are in: one per game build.
fn models_folder(root: Option<&Path>, models: &PlayerModels) -> Result<PathBuf, String> {
    let root = root.ok_or("There is no folder for player models.")?;
    let build = match &models.state {
        ModelsState::Ready(m) => m.files().first().and_then(|f| {
            let (build, _) = split_asset(f)?;
            Some(root.join(build))
        }),
        _ => None,
    };
    Ok(build.unwrap_or_else(|| root.to_owned()))
}

/// Write down one item: its camera from the code that previews it.
fn shot_files(
    doc: &Document,
    item: Item,
    tl: &Timeline,
    models: &PlayerModels,
    held: &crate::bodies::BodyState,
    aims: &mut crate::follow_aim::FollowAims,
    choice: &Choice,
) -> Result<ShotFiles> {
    let ready = match &models.state {
        ModelsState::Ready(m) => Some(m),
        _ => None,
    };
    let rel = |asset: &str| split_asset(asset).map(|(_, file)| file.to_owned());
    let agent = |a, t| ready.and_then(|m| m.usable_for(a, t, |_| false).and_then(rel));
    let weapon = |w, t| ready.and_then(|m| m.weapon_for(w, t).and_then(rel));
    let input = |name, kind, start, end| ShotInput {
        name,
        kind,
        start,
        end,
        fps: choice.fps(doc.render.fps),
        size: (doc.render.width, doc.render.height),
        tl,
        agent_model: &agent,
        weapon_model: &weapon,
    };
    match item {
        Item::Path(i) => {
            let p = doc.paths.get(i).context("That path is gone.")?;
            let (from, to): (Tick, Tick) = p.tick_range().context("The path has no keys.")?;
            let eval = p
                .evaluator(tl.tick_rate())
                .context("The path needs more keys.")?;
            shot::make(&input(&p.name, Kind::Path, from, to), |t| eval.eval_tick(t))
        }
        Item::Shot(i) => {
            let s = doc.shots.get(i).context("That shot is gone.")?;
            let player = crate::editor::player_index(tl, s.player)
                .context("That shot's player isn't in this demo.")?;
            let input = input(&s.name, Kind::Follow, s.start, s.end);
            shot::make(&input, |t| {
                crate::editor::shot_pose_with(aims, tl, Some(&held.bodies), s, player, t)
            })
        }
    }
}

/// Take what ended: show it and say so.
fn finish(mut r: ResMut<Renderers>, mut toasts: ResMut<Toasts>, mut exit: MessageWriter<AppExit>) {
    let (ended, running) = {
        let mut l: std::sync::MutexGuard<'_, Live> = job::lock(&r.live);
        (std::mem::take(&mut l.ended), l.running)
    };
    if !ended.is_empty() {
        r.look_again();
    }
    let at_start = r.at_start.is_some();
    for e in ended {
        let new = e.folder.clone().zip(e.version.clone());
        if let Err(Fail::Why(why)) = &e.result {
            warn!("render with an add-on: {}", e.for_log(why));
        }
        match e.result {
            Ok((did, words)) => {
                info!("a render with an add-on ended well");
                if at_start {
                    let folder = e.folder.as_deref().unwrap_or(Path::new(""));
                    println!("{}\nfolder: {}", or(&words, "Done."), folder.display());
                }
                toasts.push(
                    match did {
                        Did::Rendered => format!("{} is rendered", e.label),
                        Did::Previewed => format!("{}: preview ready", e.label),
                        Did::Acted => or(&words, &format!("{}: done", e.label)).to_owned(),
                        Did::Saved(name) => format!("{name} is saved. Pick it for any shot"),
                    },
                    false,
                );
                if new.is_some() {
                    r.shown = new;
                }
            }
            Err(Fail::Cancelled) => {
                toasts.push(format!("{}: cancelled", e.label), false);
                if new.is_some() {
                    r.shown = new;
                }
                if r.code == 0 {
                    r.code = 3;
                }
            }
            Err(Fail::Why(why)) => {
                if at_start {
                    eprintln!("--render-with: {why}");
                }
                toasts.push(why.clone(), true);
                r.refused = Some(why);
                r.code = 1;
            }
        }
    }
    if r.began
        && !r.ended
        && !running
        && !r.on_the_way()
        && let Some(at) = r.at_start.clone()
    {
        r.ended = true;
        if at.quit {
            exit.write(AppExit::from_code(r.code));
        }
    }
}

fn or<'a>(words: &'a str, otherwise: &'a str) -> &'a str {
    if words.is_empty() { otherwise } else { words }
}

#[cfg(test)]
#[path = "renderer/tests.rs"]
pub(crate) mod tests;
