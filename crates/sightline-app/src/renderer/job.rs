//! Runs a renderer add-on on the asked-for work and follows it.
//!
//! One background thread takes the work in order. Before each piece the
//! add-on is checked as always and its looks are read from the very install
//! that is started; the rest goes through files in the render folder
//! (`sightline_addons::render`). An add-on that can't be used any more, or
//! was replaced meanwhile, ends the queue; one shot that fails doesn't. Every
//! run holds its render folder ([`Site`]), which also takes a render to the
//! player's other computers and back.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use bevy_egui::egui;
use sightline_addons::fetch::CANCELLED;
use sightline_addons::look::{Asked, Choice, Looks, Preset};
use sightline_addons::render::{self, Outcome, Paths, Progress, Request, Run, Said, Task as Do};
use sightline_addons::renders::{self, ID_FILE, May, Picture, Trust};
use sightline_addons::run::Rules;
use sightline_addons::share::{Draw, Follow, On, Site, Status, Step, is_noted};
use sightline_addons::{Installed, Key};
use sightline_demo::cache::{Stamp, stamp};
use sightline_demo::doors::Door;
use sightline_hlae::launch::{InstallPaths, Installs};
use sightline_hlae::output::in_game_folder;

pub use sightline_addons::renders::known;

use super::shot::ShotFiles;
use crate::addons::Engine;
use crate::map_import::{lock_tolerant, spawn_worker};

/// How often a run is looked at.
const POLL: Duration = Duration::from_millis(300);
/// A program that hasn't said anything by then, or hasn't stopped by then
/// when asked to, may be ended by force.
pub const PATIENCE: Duration = Duration::from_secs(60);
/// The newest frame is shown at most this wide.
const PICTURE_WIDTH: usize = 720;

/// One thing for the add-on to do.
pub enum Work {
    /// A new version of a shot, in the folder that already holds this shot,
    /// else in a new one.
    Make {
        files: Box<ShotFiles>,
        choice: Choice,
        preview: bool,
        /// Goes on with this one if it is the same shot and look.
        after: Option<Box<Previewed>>,
        /// Make the shot's scene again from the start.
        anew: bool,
    },
    /// The frames an existing version still lacks.
    Finish { folder: PathBuf, version: String },
    /// One of the manifest's actions.
    Action {
        id: String,
        folder: PathBuf,
        version: String,
    },
    /// One that makes a look of the player's, called `name`.
    MakeLook {
        action: String,
        folder: PathBuf,
        version: String,
        name: String,
        over: Option<String>,
    },
}

impl Work {
    /// Never a quick preview or an action.
    fn can_be_shared(&self) -> bool {
        matches!(
            self,
            Work::Make { preview: false, .. } | Work::Finish { .. }
        )
    }
}

pub struct Task {
    pub label: String,
    pub work: Work,
}

/// A preview that ended well. [`Work::Make`] goes on with its version if
/// nothing changed: the shot, what is asked for, the install, and what is in
/// the presets.
#[derive(Clone, Debug, PartialEq)]
pub struct Previewed {
    stamp: String,
    asked: Asked,
    presets: Vec<Preset>,
    files: ShotFiles,
    folder: PathBuf,
    version: String,
}

/// What every task of a run needs.
pub struct Bench {
    pub engine: Arc<Engine>,
    pub key: Key,
    /// The install the player sees.
    pub stamp: String,
    /// Where new render folders go.
    pub root: PathBuf,
    /// `renders.json`: which folders were made here.
    pub known: PathBuf,
    pub paths: Paths,
    /// Where CS2 is, whose folder nothing is written into.
    pub installs: InstallPaths,
    /// The demo the shots are from. `None` when the file itself is gone.
    pub demo: Option<Demo>,
    pub doors: Doors,
    /// Who draws besides this PC. Not for quick previews and actions.
    pub sharing: Option<Sharing>,
}

/// The add-on that shares renders out, and who draws, as at the click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sharing {
    pub key: Key,
    pub stamp: String,
    pub on: On,
    /// They draw as this PC does, so they can go on with what it drew.
    pub as_here: bool,
}

/// A demo as it was when it was opened. Another file can take its place.
pub type Demo = (PathBuf, Stamp);

/// The doors of the demo that was read last, so that each is read once.
/// `None` for one whose doors can't be read, which the next run tries again.
pub type Doors = Arc<Mutex<Option<(Demo, Option<Vec<Door>>)>>>;

/// What a finished task was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    Rendered,
    Previewed,
    Acted,
    /// The look's name and kind.
    Saved(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    Cancelled,
    Why(String),
}

/// How a task ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Ended {
    pub label: String,
    pub folder: Option<PathBuf>,
    pub version: Option<String>,
    /// Its words, if it has any.
    pub result: Result<(Did, String), Fail>,
    /// What went wrong is told in an add-on's words, which can have a
    /// player's name in them: for the player to read, never for the log.
    pub private: bool,
}

impl Ended {
    /// What the log says about a failure.
    pub fn for_log<'a>(&self, why: &'a str) -> &'a str {
        match self.private {
            true => "it failed; why is only on screen",
            false => why,
        }
    }
}

/// The run in progress, shared with the panel.
#[derive(Default)]
pub struct Live {
    pub running: bool,
    pub label: String,
    /// This task's number, from 1, and how many there are.
    pub task: usize,
    pub tasks: usize,
    /// When the first program was started for it.
    pub begun: Option<Instant>,
    /// When the one at work now was started: a render that is shared out
    /// takes several.
    pub started: Option<Instant>,
    /// It has said something.
    pub heard: bool,
    pub folder: Option<PathBuf>,
    /// The version it makes or goes on with, once a program has said it.
    pub version: Option<String>,
    pub progress: Progress,
    /// While the other computers draw.
    pub drawing: Option<Drawing>,
    /// While pictures that came back are taken in: whether Cancel was
    /// pressed before that.
    pub collecting: Option<bool>,
    pub cancel: Option<Instant>,
    /// End it now.
    pub force: bool,
    /// The newest picture, small, and its number.
    pub picture: Option<(u64, Arc<egui::ColorImage>)>,
    pub ended: Vec<Ended>,
    pub previewed: Option<Box<Previewed>>,
}

/// The sharing add-on at work.
#[derive(Clone, Debug, Default)]
pub struct Drawing {
    pub sharer: String,
    pub status: Option<Status>,
    /// It hasn't said anything for too long.
    pub silent: bool,
    /// The rest is to be drawn on this PC.
    pub finish_here: bool,
}

/// Why the panel offers "End it now".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stuck {
    Silent,
    NotStopping,
}

impl Live {
    pub fn stuck(&self, now: Instant) -> Option<Stuck> {
        let long = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) >= PATIENCE);
        let started = self.started?;
        // Cancelled before it was up: it can't have ignored that yet.
        if long(self.cancel.map(|c| c.max(started))) {
            Some(Stuck::NotStopping)
        } else {
            let silent = match &self.drawing {
                Some(d) => d.silent,
                None => !self.heard && long(self.started),
            };
            silent.then_some(Stuck::Silent)
        }
    }

    /// The other computers are done. No program runs while Sightline checks
    /// what came back, so there is nothing to end either.
    pub fn drawn(&mut self) {
        (self.drawing, self.started) = (None, None);
        self.progress.message = "Checking the pictures that came back…".into();
    }
}

pub type Shared = Arc<Mutex<Live>>;

pub fn lock(s: &Shared) -> MutexGuard<'_, Live> {
    lock_tolerant(s)
}

fn anew(t: &Task) -> bool {
    matches!(t.work, Work::Make { anew: true, .. })
}

/// Start `tasks` on a background thread. False when a run is going on.
pub fn start(shared: &Shared, bench: Bench, tasks: Vec<Task>) -> bool {
    {
        let mut l = lock(shared);
        if l.running || tasks.is_empty() {
            return false;
        }
        *l = Live {
            running: true,
            label: tasks[0].label.clone(),
            task: 1,
            tasks: tasks.len(),
            ended: std::mem::take(&mut l.ended),
            // Its scene is about to be replaced.
            previewed: l.previewed.take().filter(|_| !tasks.iter().any(anew)),
            ..Live::default()
        };
    }
    let (theirs, ours) = (shared.clone(), shared.clone());
    spawn_worker(
        "render",
        move || run_all(&bench, tasks, &theirs),
        // Also after a panic, or it would show as working for ever.
        move |out| {
            let mut l = lock(&ours);
            l.running = false;
            if let Err(why) = out {
                let label = l.label.clone();
                l.ended.push(failed(label, why));
            }
        },
    );
    true
}

fn failed(label: String, why: String) -> Ended {
    Ended {
        label,
        folder: None,
        version: None,
        result: Err(Fail::Why(why)),
        private: false,
    }
}

/// Why a task didn't work.
enum Stop {
    /// The add-on or the render folder can't be used as it is now: nor for
    /// the tasks after it.
    AddOn(anyhow::Error),
    /// Only this one.
    This(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(e: anyhow::Error) -> Self {
        Stop::This(e)
    }
}

fn run_all(bench: &Bench, tasks: Vec<Task>, shared: &Shared) {
    lock_tolerant(&bench.doors).take_if(|(_, doors)| doors.is_none());
    let all = tasks.len();
    for (i, task) in tasks.into_iter().enumerate() {
        {
            let mut l = lock(shared);
            if l.cancel.is_some() {
                return;
            }
            l.label.clone_from(&task.label);
            l.task = i + 1;
            (l.begun, l.started, l.picture) = (None, None, None);
            (l.folder, l.version) = (None, None);
            (l.heard, l.force) = (false, false);
            l.progress = Progress::default();
        }
        let result = run_one(bench, task.work, shared);
        let mut l = lock(shared);
        let last = matches!(result, Err(Stop::AddOn(_)));
        let private = matches!(&result, Err(Stop::AddOn(e) | Stop::This(e)) if e.is::<Said>());
        let result = result.map_err(|(Stop::AddOn(e) | Stop::This(e))| {
            let left = all - i - 1;
            match format!("{e:#}") {
                w if w == CANCELLED => Fail::Cancelled,
                w if last && left == 1 => {
                    Fail::Why(format!("{w} The one after it wasn't started."))
                }
                w if last && left > 1 => Fail::Why(format!("{w} {left} more weren't started.")),
                w => Fail::Why(w),
            }
        });
        let ended = Ended {
            label: task.label,
            folder: l.folder.clone(),
            version: l.version.clone(),
            result,
            private,
        };
        l.ended.push(ended);
        if last {
            return;
        }
    }
}

/// What a new version is made with, to compare a preview with.
fn used(looks: &Looks, asked: &Asked) -> Vec<Preset> {
    let all = looks.presets.iter();
    all.filter(|p| asked.look.get(&p.kind) == Some(&p.id))
        .cloned()
        .collect()
}

/// Put the demo's doors into a shot. Reading them takes seconds, the first
/// time. A shot is rendered without them too.
fn add_doors(bench: &Bench, files: &mut ShotFiles, shared: &Shared) {
    let Some(demo) = &bench.demo else {
        return;
    };
    let mut kept = lock_tolerant(&bench.doors);
    if kept.as_ref().is_none_or(|(of, _)| of != demo) {
        lock(shared).progress.message = "Reading the doors from the demo…".into();
        let doors = doors_of(demo);
        if let Err(e) = &doors {
            bevy::log::warn!("shots go without their doors: {e:#}");
        }
        *kept = Some((demo.clone(), doors.ok()));
        lock(shared).progress = Progress::default();
    }
    if let Some((_, Some(doors))) = &*kept {
        files.shot.add_doors(doors);
    }
}

fn doors_of((path, of): &Demo) -> Result<Vec<Door>> {
    // Before and after: the shots are from the match that was opened.
    let same = || -> Result<()> {
        ensure!(stamp(path)? == *of, "the demo file was replaced");
        Ok(())
    };
    same()?;
    // The parser can panic on a damaged file, and the shots go on without.
    let doors = std::panic::catch_unwind(|| sightline_demo::doors::read(path))
        .map_err(|_| anyhow!("the parser stopped over the demo"))??;
    same()?;
    Ok(doors)
}

fn run_one(bench: &Bench, mut work: Work, shared: &Shared) -> Result<(Did, String), Stop> {
    if let Work::Make { files, .. } = &mut work {
        add_doors(bench, files, shared);
        if lock(shared).cancel.is_some() {
            return Err(Stop::This(anyhow!(CANCELLED)));
        }
    }
    bench.engine.with_rules(|rules| {
        let still = |key: &Key, stamp: &str| -> Result<Installed, Stop> {
            let i = rules
                .ready(&bench.engine.addons, key)
                .map_err(Stop::AddOn)?;
            if i.stamp != stamp {
                return Err(Stop::AddOn(anyhow!(
                    "{} was replaced meanwhile. Look at your choices and start again.",
                    i.manifest.name
                )));
            }
            Ok(i)
        };
        let i = still(&bench.key, &bench.stamp)?;
        let sharing = bench.sharing.as_ref().filter(|_| work.can_be_shared());
        let sharer = match sharing {
            Some(s) => Some((still(&s.key, &s.stamp)?, s)),
            None => None,
        };
        let turn = Turn {
            bench,
            rules,
            i: &i,
            sharer: sharer.as_ref().map(|(i, s)| (i, *s)),
            shared,
        };
        turn.work(work)
    })
}

/// One task, with the add-ons as they were checked for it.
struct Turn<'a> {
    bench: &'a Bench,
    rules: &'a Rules<'a>,
    i: &'a Installed,
    /// Who shares it out, and to whom.
    sharer: Option<(&'a Installed, &'a Sharing)>,
    shared: &'a Shared,
}

impl Turn<'_> {
    fn work(&self, work: Work) -> Result<(Did, String), Stop> {
        let (bench, addons) = (self.bench, &self.bench.engine.addons);
        match work {
            Work::Make {
                files,
                choice,
                preview,
                after,
                anew,
            } => {
                not_in_the_game(bench, &bench.root).map_err(Stop::AddOn)?;
                let looks = Looks::of(addons, self.i).map_err(|e| {
                    let name = &self.i.manifest.name;
                    Stop::AddOn(anyhow!("{name}'s settings can't be read: {e:#}"))
                })?;
                let asked = looks.ask(&choice)?;
                let presets = used(&looks, &asked);
                let go_on = after.filter(|p| {
                    !preview
                        && !anew
                        && (&p.stamp, &p.asked, &p.presets, &p.files)
                            == (&self.i.stamp, &asked, &presets, &*files)
                        // The player may have chosen another folder since.
                        && p.folder.parent() == Some(&bench.root)
                        && can_go_on(bench, self.i, &p.folder, &p.version)
                        && self.sharer.is_none_or(|(_, s)| {
                            // This PC drew its frames.
                            s.as_here && self.may_leave(&p.folder, &p.version)
                        })
                });
                if let Some(p) = go_on {
                    return self.finish(&p.folder, &p.version);
                }
                let folder = folder_for(&bench.root, &files, &bench.known, &bench.key)?;
                let task = if preview { Do::Preview } else { Do::Make };
                let mut r = Request::new(&folder, task);
                r.look.clone_from(&asked.look);
                r.quality = Some(asked.quality.clone());
                r.settings.clone_from(&asked.settings);
                r.paths = bench.paths.clone();
                r.anew = anew;
                let words = self.render(&r)?;
                if !preview {
                    return Ok((Did::Rendered, words));
                }
                let mut l = lock(self.shared);
                if let Some(version) = l.version.clone() {
                    l.previewed = Some(Box::new(Previewed {
                        stamp: self.i.stamp.clone(),
                        asked,
                        presets,
                        files: *files,
                        folder,
                        version,
                    }));
                }
                Ok((Did::Previewed, words))
            }
            Work::Finish { folder, version } => {
                may_go_on(bench, &folder)?;
                self.finish(&folder, &version)
            }
            Work::Action {
                id,
                folder,
                version,
            } => {
                let (_site, mut hands) = self.version(&folder, &version)?;
                let mut run = render::action(addons, self.i, self.rules, &id, &folder, &version)?;
                let words = hands.follow(&mut run, &mut |_| {})?;
                Ok((Did::Acted, words))
            }
            Work::MakeLook {
                action,
                folder,
                version,
                name,
                over,
            } => {
                let (_site, mut hands) = self.version(&folder, &version)?;
                let mut making = addons.make_look(
                    self.i,
                    self.rules,
                    &action,
                    &folder,
                    &version,
                    &name,
                    over.as_deref(),
                )?;
                let words = hands.follow(&mut making.run, &mut |_| {})?;
                for file in making.place()?.left {
                    bevy::log::warn!("still in use, so it stayed: {}", file.display());
                }
                Ok((Did::Saved(name), words))
            }
        }
    }

    /// Take a render folder for this task. The panel can show it from here.
    fn site(&self, folder: &Path) -> Result<Site<'_>> {
        lock(self.shared).folder = Some(folder.to_path_buf());
        let bench = self.bench;
        // Asked again and again while an earlier render still ends there.
        let cancelled = || {
            let mut l = lock(self.shared);
            l.progress.message = "Waiting until an earlier render of this clip has ended".into();
            l.cancel.is_some()
        };
        let addons = &bench.engine.addons;
        Site::open(addons, self.rules, self.i, &bench.known, folder, &cancelled)
    }

    fn hands<'a>(&'a self, folder: &'a Path) -> Hands<'a> {
        Hands {
            bench: self.bench,
            folder,
            shared: self.shared,
            by: &self.i.manifest.name,
            sharer: self.sharer.map(|(i, _)| i.manifest.name.as_str()),
            cancelled: false,
        }
    }

    /// A version that something is done with, in its folder.
    fn version<'a>(&'a self, folder: &'a Path, version: &str) -> Result<(Site<'a>, Hands<'a>)> {
        may_go_on(self.bench, folder)?;
        own_version(self.i, folder, version)?;
        Ok((self.site(folder)?, self.hands(folder)))
    }

    /// Whether a version's scene may go to other computers.
    fn may_leave(&self, folder: &Path, version: &str) -> bool {
        is_noted(&self.bench.known, folder, &self.bench.key, version).unwrap_or(false)
    }

    fn finish(&self, folder: &Path, version: &str) -> Result<(Did, String), Stop> {
        own_version(self.i, folder, version)?;
        let version = version.to_owned();
        let mut r = Request::new(folder, Do::Finish { version });
        r.paths = self.bench.paths.clone();
        Ok((Did::Rendered, self.render(&r)?))
    }

    /// Have it rendered: by the renderer alone, or by the player's other
    /// computers too.
    fn render(&self, request: &Request) -> Result<String> {
        let folder = &request.folder;
        let mut site = self.site(folder)?;
        let mut hands = self.hands(folder);
        self.go(&mut site, request, &mut hands)
    }

    fn go(&self, site: &mut Site, request: &Request, hands: &mut Hands) -> Result<String> {
        if let Some((sharer, s)) = self.sharer {
            return site.share(request, sharer, &s.on, hands);
        }
        if let Do::Finish { version } = &request.task {
            site.leftovers(version, &request.paths, hands)?;
            ensure!(!hands.cancelled(), CANCELLED);
        }
        let ran = site.run(Step::Render, request, hands)?;
        if let Err(e) = ran.note {
            // It can still be drawn here.
            bevy::log::warn!("a version's scene wasn't noted: {e:#}");
        }
        ran.words
    }
}

/// What our own run made in a folder from elsewhere is no reason to ask the
/// player again.
fn remember(bench: &Bench, folder: &Path, version: &str) {
    let foreign = known(&bench.known).is_ok_and(|k| k.trust(folder, &bench.key) != Trust::MadeHere);
    if foreign && let Err(e) = renders::remember_version(&bench.known, folder, version) {
        bevy::log::warn!("a render's version wasn't noted: {e:#}");
    }
}

/// Only the add-on that made a version works on it.
fn own_version(i: &Installed, folder: &Path, version: &str) -> Result<()> {
    let r = render::receipt(folder, version)?;
    ensure!(
        renders::made_by(&r, &i.manifest),
        "That version was made with another add-on, not with {}.",
        i.manifest.name
    );
    Ok(())
}

/// The previewed version is still there, in a folder made here.
fn can_go_on(bench: &Bench, i: &Installed, folder: &Path, version: &str) -> bool {
    let here = known(&bench.known).is_ok_and(|k| k.trust(folder, &bench.key) == Trust::MadeHere);
    here && render::receipt(folder, version)
        .is_ok_and(|r| r.status != Outcome::Done && renders::made_by(&r, &i.manifest))
}

/// What the player has to say yes to before going on with `folder`, if
/// anything.
pub fn question(list: &Path, folder: &Path, key: &Key) -> Result<Option<May>> {
    Ok(match known(list)?.trust(folder, key) {
        Trust::Ask => Some(May::of(folder)?),
        Trust::MadeHere | Trust::May => None,
    })
}

/// The last look before a program starts in a folder. The panel has asked
/// by then, so this fails only if the folder changed in between.
fn may_go_on(bench: &Bench, folder: &Path) -> Result<()> {
    not_in_the_game(bench, folder)?;
    ensure!(
        question(&bench.known, folder, &bench.key)?.is_none(),
        "That render folder has changed just now. Look at it again."
    );
    Ok(())
}

/// As for a render in CS2. Where there is no CS2 there is nothing to spare.
fn not_in_the_game(bench: &Bench, folder: &Path) -> Result<()> {
    let cs2 = Installs::locate_cs2(&bench.installs);
    ensure!(
        !cs2.is_ok_and(|exe| in_game_folder(folder, &exe)),
        "The render folder {} is inside CS2's game folder. Choose another one.",
        folder.display()
    );
    Ok(())
}

/// Follows the programs of one task, for the panel and with its buttons.
struct Hands<'a> {
    bench: &'a Bench,
    folder: &'a Path,
    shared: &'a Shared,
    /// What the renderer is called.
    by: &'a str,
    /// What the sharing add-on is called.
    sharer: Option<&'a str>,
    /// Cancel was pressed, and what it was meant for has ended.
    cancelled: bool,
}

impl Hands<'_> {
    /// Another program was started.
    fn begin(&self, drawing: Option<Drawing>) {
        let mut l = lock(self.shared);
        let now = Instant::now();
        l.begun.get_or_insert(now);
        (l.started, l.heard, l.force) = (Some(now), false, false);
        (l.progress, l.drawing) = (Progress::default(), drawing);
    }

    fn follow(&mut self, run: &mut Run, each: &mut dyn FnMut(&Run)) -> Result<String> {
        self.begin(None);
        let mut seen: Option<String> = None;
        let mut forced = false;
        let end = loop {
            let end = run.poll();
            each(run);
            {
                let mut l = lock(self.shared);
                l.heard |= !run.progress.status.is_empty();
                l.progress.clone_from(&run.progress);
                if !l.progress.message.is_empty() {
                    l.progress.message = format!("{}: {}", self.by, l.progress.message);
                }
                if run.progress.version.is_some() {
                    l.version.clone_from(&run.progress.version);
                }
            }
            if let Some(new) = run
                .progress
                .latest
                .clone()
                .filter(|l| seen.as_ref() != Some(l))
            {
                // One that can't be shown leaves the last one up.
                let image = renders::latest(self.folder, &new).ok();
                if let Some(image) = image.as_ref().and_then(small) {
                    let mut l = lock(self.shared);
                    let n = l.picture.as_ref().map_or(0, |(n, _)| n + 1);
                    l.picture = Some((n, Arc::new(image)));
                }
                seen = Some(new);
            }
            if let Some(end) = end {
                break end;
            }
            let (cancel, force) = buttons(self.shared);
            if cancel {
                run.cancel();
            }
            if force {
                run.force();
                forced = true;
            }
            std::thread::sleep(POLL);
        };
        if let Some(v) = &run.progress.version {
            remember(self.bench, self.folder, v);
        }
        theirs(self.by, ended(end, forced))
    }
}

impl Follow for Hands<'_> {
    fn run(&mut self, step: Step, run: &mut Run, each: &mut dyn FnMut(&Run)) -> Result<String> {
        if step != Step::Collect {
            return self.follow(run, each);
        }
        // The press that ended the drawing isn't meant for this one, so the
        // button is there for another.
        {
            let mut l = lock(self.shared);
            self.cancelled |= l.cancel.take().is_some();
            l.collecting = Some(self.cancelled);
        }
        let end = self.follow(run, each);
        let mut l = lock(self.shared);
        l.collecting = None;
        if self.cancelled {
            l.cancel.get_or_insert_with(Instant::now);
        }
        end
    }

    fn draw(&mut self, draw: &mut Draw) -> Result<String> {
        self.begin(Some(Drawing {
            sharer: self.sharer.unwrap_or_default().to_owned(),
            ..Drawing::default()
        }));
        let mut forced = false;
        let end = loop {
            let end = draw.poll();
            let here = {
                let mut l = lock(self.shared);
                let d = l.drawing.get_or_insert_default();
                d.status.clone_from(&draw.status);
                d.silent = draw.silent();
                d.finish_here
            };
            if let Some(end) = end {
                break end;
            }
            let (cancel, force) = buttons(self.shared);
            if cancel {
                draw.cancel();
            }
            if here {
                draw.finish_here();
            }
            if force {
                draw.force();
                forced = true;
            }
            std::thread::sleep(POLL);
        };
        lock(self.shared).drawn();
        theirs(self.sharer.unwrap_or_default(), ended(end, forced))
    }

    fn cancelled(&self) -> bool {
        self.cancelled || lock(self.shared).cancel.is_some()
    }
}

/// Whether Cancel was pressed, and End it now, which counts once.
fn buttons(shared: &Shared) -> (bool, bool) {
    let mut l = lock(shared);
    (l.cancel.is_some(), std::mem::take(&mut l.force))
}

/// How it ended, in the words of the add-on called `name`: they are shown
/// with its name before them, so they can't pass for Sightline's.
fn theirs(name: &str, end: Result<String>) -> Result<String> {
    match end {
        Ok(words) if words.is_empty() => Ok(words),
        Ok(words) => Ok(format!("{name}: {words}")),
        Err(e) => Err(match e.downcast::<Said>() {
            Ok(Said(words)) => Said(format!("{name}: {words}")).into(),
            Err(e) => e,
        }),
    }
}

/// One that was ended by force says nothing useful itself.
fn ended(end: Result<String>, forced: bool) -> Result<String> {
    match end {
        Err(_) if forced => bail!(CANCELLED),
        end => end,
    }
}

/// A picture, scaled down to at most [`PICTURE_WIDTH`] wide.
pub fn small(p: &Picture) -> Option<egui::ColorImage> {
    let image = crate::look_test::decode_png(&p.png)?;
    let (w, h) = (image.width() as usize, image.height() as usize);
    Some(shrink(image.data.as_ref()?, w, h, PICTURE_WIDTH))
}

/// RGBA8 pixels averaged in blocks down to at most `most` wide.
fn shrink(data: &[u8], w: usize, h: usize, most: usize) -> egui::ColorImage {
    let k = w.div_ceil(most).max(1);
    let (nw, nh) = ((w / k).max(1), (h / k).max(1));
    let mut out = Vec::with_capacity(nw * nh);
    for y in 0..nh {
        for x in 0..nw {
            let mut sum = [0usize; 3];
            let mut n = 0;
            for yy in (y * k..(y * k + k)).take_while(|&v| v < h) {
                for xx in (x * k..(x * k + k)).take_while(|&v| v < w) {
                    let i = (yy * w + xx) * 4;
                    for (s, v) in sum.iter_mut().zip(&data[i..i + 3]) {
                        *s += usize::from(*v);
                    }
                    n += 1;
                }
            }
            let [r, g, b] = sum.map(|s| (s / n) as u8);
            out.push(egui::Color32::from_rgb(r, g, b));
        }
    }
    egui::ColorImage::new([nw, nh], out)
}

/// `08 / Red box` → `08-red-box`.
fn slug(name: &str) -> String {
    let words = name.split(|c: char| !c.is_ascii_alphanumeric());
    let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
    let mut s = words.join("-").to_lowercase();
    s.truncate(40);
    s.trim_end_matches('-').to_owned()
}

/// `YYYY-MM-DD`, UTC, for a render folder's name.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d, ..) = crate::log_file::utc(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The folder made here with this add-on that holds exactly this shot. Never
/// one from elsewhere, whatever is in it.
pub(super) fn find_folder(
    root: &Path,
    files: &ShotFiles,
    list: &Path,
    key: &Key,
) -> Result<Option<PathBuf>> {
    if !root.is_dir() {
        return Ok(None);
    }
    let made = known(list)?;
    let have: Vec<PathBuf> = std::fs::read_dir(root)
        .with_context(|| format!("reading {}", root.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|d| d.join(ID_FILE).is_file())
        .filter(|d| made.trust(d, key) == Trust::MadeHere)
        .collect();
    files.find_in(have)
}

/// The folder for a shot: [`find_folder`]'s, so its scene is used again,
/// else a new one with the shot written into it.
pub(super) fn folder_for(
    root: &Path,
    files: &ShotFiles,
    list: &Path,
    key: &Key,
) -> Result<PathBuf> {
    std::fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    if let Some(d) = find_folder(root, files, list, key)? {
        return Ok(d);
    }
    let name = match slug(&files.shot.name) {
        s if s.is_empty() => "shot".into(),
        s => s,
    };
    let day = today();
    for n in 1..1000 {
        let dir = root.join(if n == 1 {
            format!("{day}-{name}")
        } else {
            format!("{day}-{name}-{n}")
        });
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                if let Err(e) = renders::remember_made(list, &dir, key) {
                    // Both were made just now; a folder with more in it stays.
                    let _ = std::fs::remove_file(dir.join(ID_FILE));
                    let _ = std::fs::remove_dir(&dir);
                    return Err(e.context("The new render folder couldn't be noted"));
                }
                files.write(&dir.join("shot"))?;
                return Ok(dir);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
    }
    bail!("There are too many renders called {name} today.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_add_ons_words_carry_its_name_and_stay_out_of_the_log() {
        let of = |end| theirs("Example", end);
        assert_eq!(of(Ok("Done.".into())).unwrap(), "Example: Done.");
        assert_eq!(of(Ok(String::new())).unwrap(), "");
        let e = of(Err(Said("Someone's scene is gone.".into()).into())).unwrap_err();
        assert!(e.is::<Said>());
        assert_eq!(e.to_string(), "Example: Someone's scene is gone.");
        let e = of(Err(anyhow!(CANCELLED))).unwrap_err();
        assert!(!e.is::<Said>() && e.to_string() == CANCELLED);
        let mut ended = super::failed("a".into(), e.to_string());
        assert_eq!(ended.for_log("why"), "why");
        ended.private = true;
        assert!(!ended.for_log("Someone").contains("Someone"));
    }
    use crate::renderer::shot;
    use crate::test_dir::TestDir;

    #[test]
    fn folder_names_are_plain() {
        assert_eq!(slug("08 / Red box"), "08-red-box");
        assert_eq!(slug(" ?? "), "");
        assert_eq!(slug("Ünï café"), "n-caf");
        let d = today();
        assert_eq!(
            (d.len(), d.as_bytes()[4], d.as_bytes()[7]),
            (10, b'-', b'-')
        );
    }

    #[test]
    fn the_same_shot_goes_into_the_same_folder_if_it_was_made_here() {
        let dir = TestDir::new("renderer-folder");
        let (root, list) = (dir.join("renders"), dir.join("renders.json"));
        let (key, other) = (Key::listed("tool").unwrap(), Key::listed("else").unwrap());
        let a = shot::tests::files(60);
        let to = |files: &ShotFiles, key: &Key| folder_for(&root, files, &list, key).unwrap();
        let first = to(&a, &key);
        assert!(first.join("shot/shot.json").is_file());
        assert_eq!(to(&a, &key), first);
        let second = to(&shot::tests::files(30), &key);
        assert_ne!(second, first);
        assert!(second.to_string_lossy().ends_with("-2"));
        // Another add-on's, though it holds the same shot.
        assert_ne!(to(&a, &other), first);

        // Somebody else's folder with exactly this shot, id and all.
        let foreign = root.join("2099-01-01-test");
        std::fs::create_dir(&foreign).unwrap();
        a.write(&foreign.join("shot")).unwrap();
        std::fs::copy(first.join(ID_FILE), foreign.join(ID_FILE)).unwrap();
        assert_eq!(to(&a, &key), first);
        assert!(question(&list, &first, &key).unwrap().is_none());
        let may = question(&list, &foreign, &key).unwrap().unwrap();
        renders::remember_yes(&list, may).unwrap();
        assert!(question(&list, &foreign, &key).unwrap().is_none());
        assert_eq!(to(&a, &key), first, "a yes doesn't make it ours");
        // Another version in it: ask again.
        std::fs::create_dir_all(foreign.join("versions/009-x")).unwrap();
        assert!(question(&list, &foreign, &key).unwrap().is_some());
    }

    /// Doors are only taken from the very file the match was opened from.
    #[test]
    fn a_replaced_demo_gives_no_doors() {
        let dir = TestDir::new("renderer-doors");
        let path = dir.join("match.dem");
        std::fs::write(&path, "first").unwrap();
        let first = (path.clone(), stamp(&path).unwrap());
        std::fs::write(&path, "the second one").unwrap();
        let second = (path.clone(), stamp(&path).unwrap());
        let still: Vec<_> = (1..=200).map(|t| (t, 0.0)).collect();
        let door = sightline_demo::doors::made_up([0.0; 3], 1..=200, &still);
        let mut bench = Bench {
            engine: Arc::new(Engine::new(dir.join("addons"), None, None)),
            key: Key::listed("tool").unwrap(),
            stamp: String::new(),
            root: dir.join("renders"),
            known: dir.join("renders.json"),
            paths: Paths::default(),
            installs: InstallPaths::default(),
            demo: Some(first.clone()),
            doors: Arc::new(Mutex::new(Some((first.clone(), Some(vec![door]))))),
            sharing: None,
        };
        let doors = |bench: &Bench| {
            let mut files = shot::tests::files(60);
            add_doors(bench, &mut files, &Shared::default());
            files.shot.doors
        };
        // Still open and read already: they are its own.
        assert_eq!(doors(&bench).unwrap().len(), 1);
        // The new one is opened; it isn't a demo. Nor are the old ones used.
        bench.demo = Some(second.clone());
        assert_eq!(doors(&bench), None);
        assert_eq!(*lock_tolerant(&bench.doors), Some((second, None)));
        // The old one is still open and wasn't read before the change.
        bench.demo = Some(first.clone());
        assert_eq!(doors(&bench), None);
        let why = doors_of(&first).unwrap_err().to_string();
        assert!(why.contains("replaced"), "{why}");
        // The next run tries again.
        run_all(&bench, vec![], &Shared::default());
        assert_eq!(*lock_tolerant(&bench.doors), None);
    }

    /// Nothing is left behind by a folder that can't be noted.
    #[test]
    fn a_folder_that_cant_be_noted_isnt_used() {
        let dir = TestDir::new("renderer-unnoted");
        let root = dir.join("renders");
        // A file where the list's folder should be.
        std::fs::write(dir.join("data"), "").unwrap();
        let list = dir.join("data").join("renders.json");
        let key = Key::listed("tool").unwrap();
        let e = folder_for(&root, &shot::tests::files(60), &list, &key);
        assert!(e.is_err());
        assert_eq!(std::fs::read_dir(&root).map_or(0, Iterator::count), 0);
    }

    #[test]
    fn what_can_be_ended_by_force() {
        let t = Instant::now();
        let after = |s| t + Duration::from_secs(s);
        let mut l = Live::default();
        assert_eq!(l.stuck(after(500)), None);
        l.started = Some(t);
        assert_eq!(l.stuck(after(59)), None);
        assert_eq!(l.stuck(after(60)), Some(Stuck::Silent));
        // One frame can take minutes.
        l.heard = true;
        assert_eq!(l.stuck(after(5000)), None);
        l.cancel = Some(after(100));
        assert_eq!(l.stuck(after(159)), None);
        assert_eq!(l.stuck(after(160)), Some(Stuck::NotStopping));
        l.started = Some(after(150));
        assert_eq!(l.stuck(after(160)), None);
        // The other computers at work: it knows itself how long is too long.
        (l.cancel, l.heard) = (None, false);
        l.drawing = Some(Drawing::default());
        assert_eq!(l.stuck(after(5000)), None);
        l.drawing.as_mut().unwrap().silent = true;
        assert_eq!(l.stuck(after(5000)), Some(Stuck::Silent));
    }

    #[test]
    fn pictures_shrink_by_averaging() {
        let data: Vec<u8> = (0..4 * 2).flat_map(|i| [i * 10, 0, 0, 255]).collect();
        let c = shrink(&data, 4, 2, 2);
        assert_eq!(c.size, [2, 1]);
        // Pixels 0, 1, 4 and 5: 0, 10, 40, 50.
        assert_eq!(c.pixels[0].r(), 25);
        assert_eq!(shrink(&data, 4, 2, 100).size, [4, 2]);
    }
}
