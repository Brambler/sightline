//! Settings > Add-ons: finding, installing, setting up, updating and
//! removing add-ons (`sightline_addons`, `docs/addons.md`, research §38).
//!
//! Everything that touches a disk, the network or an add-on's program is one
//! [`Job`] at a time on a background thread ([`Engine`]); each ends with a
//! fresh [`Snapshot`], which is all the page draws from. An add-on's program
//! runs only after a click, or to ask for its setup rows while this page is
//! open. At startup only leftovers of cut-short installs are deleted.
//!
//! Which add-ons may connect to Sightline is in one [`LiveList`]
//! ([`LiveAddons`]), which the channel reads. An install has to be checked
//! before it is in it; [`AddonPage::keep_live`] does that beside the page's
//! jobs, also at the start, and never starts a program. What couldn't be read
//! is tried again after a pause, or when the window gets the focus.
//!
//! Stock Sightline names no add-on anywhere: what the page shows comes from
//! the list and the manifests. The list is the published, signed one
//! ([`sightline_addons::published`]). It is asked for when the page is used,
//! and once in a while if an add-on is installed; a Sightline without add-ons
//! asks nobody. A build with the feature `all-addons` reads the file that
//! `addons_catalog` names instead, and offers every socket ([`Offers`]).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, ensure};
use bevy::prelude::{
    App, IntoScheduleConfigs, Local, MessageReader, Plugin, Res, ResMut, Resource, Startup, Update,
    warn,
};
use bevy::window::WindowFocused;
use bevy_egui::egui::{self, RichText, widgets::text_edit::TextEditState};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass};

use sightline_addons::catalog::Entry;
use sightline_addons::fetch::{CANCELLED, Internet, Web, unhex};
use sightline_addons::github::{self, Linked, StandIn};
use sightline_addons::install::{Done, Package, Removed, Staged, Trashed};
use sightline_addons::key::Repo;
use sightline_addons::live::{Ask, LiveList, LiveStatus};
use sightline_addons::manifest::{Need, OFFERED, SOCKETS, Sockets};
use sightline_addons::published::{Lists, Source};
use sightline_addons::run::Rules;
use sightline_addons::setup::{self, Outside, Row, RowState, Stuck, Typed};
use sightline_addons::status::{Button, By, Line, Status, lines};
use sightline_addons::text::link;
use sightline_addons::{Addons, Catalog, Installed, Key, Origin, Problem, State};
use sightline_remote::switch;

use crate::map_import::{lock_tolerant, spawn_worker};
use crate::menu::{SettingsPage, Windows};
use crate::theme;

pub struct AddonsPlugin {
    /// `addons_catalog`: the list to install from, in a build that reads it.
    pub catalog: Option<PathBuf>,
    /// `addons_dir`: copies used as they are.
    pub local: Option<PathBuf>,
    /// Nobody is there (a screenshot, a headless render): the internet isn't
    /// asked for the list.
    pub quiet: bool,
}

impl Plugin for AddonsPlugin {
    fn build(&self, app: &mut App) {
        let root = default_root();
        if !ALL_ADDONS && self.catalog.is_some() {
            warn!("addons_catalog isn't used: this Sightline reads the published list only");
        }
        let offers = Offers::of_this_build(&root, self.catalog.clone(), !self.quiet);
        let engine = Engine::offering(root, self.local.clone(), offers);
        app.insert_resource(LiveAddons(engine.live.clone()))
            .insert_resource(AddonPage::new(engine))
            .add_systems(Startup, |p: Res<AddonPage>| p.tidy_up())
            .add_systems(Update, (follow_window, follow_live).chain())
            .add_systems(EguiPrimaryContextPass, forget_when_closed);
    }
}

/// Who may connect to Sightline, for the channel.
#[derive(Resource, Clone)]
pub struct LiveAddons(pub Arc<LiveList>);

/// `%LOCALAPPDATA%\Sightline\addons`.
fn default_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("Sightline")
        .join("addons")
}

// ---------------------------------------------------------------------------
// What this Sightline offers.

/// A build for people who make add-ons, never the published one.
pub const ALL_ADDONS: bool = cfg!(feature = "all-addons");

/// Where the published list is.
const LIST_URL: &str = "https://raw.githubusercontent.com/Brambler/sightline-addons/main/list.txt";
/// The public halves of the keys that can sign it, in hex. Two while one
/// takes over from the other.
const LIST_KEYS: &[&str] = &["ea818c1762ef1e66377c7046771a3c268d4bdd68c7c14fdd31340910292cb25a"];
/// A key that can't be read would count as none, so it stops the build.
const _: () = {
    let mut k = 0;
    while k < LIST_KEYS.len() {
        let key = LIST_KEYS[k].as_bytes();
        assert!(key.len() == 64, "a key is 64 hex digits");
        let mut i = 0;
        while i < key.len() {
            assert!(key[i].is_ascii_hexdigit(), "a key is 64 hex digits");
            i += 1;
        }
        k += 1;
    }
};
/// The number of the newest list there was when this Sightline was made.
const LIST_LOWEST: u64 = 1;

/// Where the list of approved add-ons comes from.
pub enum ListFrom {
    /// The signed one. `ask`: also from the internet, not only the last good
    /// copy on this PC.
    Published { lists: Lists, ask: bool },
    /// A file on this PC, as it is.
    File(Option<PathBuf>),
}

pub struct Offers {
    pub sockets: &'static Sockets,
    pub list: ListFrom,
}

impl Offers {
    /// `file`: what `addons_catalog` names. Only a build for people who make
    /// add-ons reads it.
    pub fn of_this_build(root: &Path, file: Option<PathBuf>, ask: bool) -> Offers {
        if ALL_ADDONS {
            return Offers {
                sockets: &SOCKETS,
                list: ListFrom::File(file),
            };
        }
        let keys = LIST_KEYS.iter().filter_map(|k| unhex(k.as_bytes()));
        let source = Source {
            url: LIST_URL.into(),
            keys: keys.collect(),
            lowest: LIST_LOWEST,
        };
        Offers::published(root, source, ask)
    }

    fn published(root: &Path, source: Source, ask: bool) -> Offers {
        // Beside the add-ons folder: everything in that is an add-on's.
        let lists = Lists::new(source, &root.with_file_name("addons-list.txt"));
        Offers {
            sockets: &OFFERED,
            list: ListFrom::Published { lists, ask },
        }
    }
}

/// While the page is used, the list is asked for again after this.
const LIST_AGE: Duration = Duration::from_secs(5 * 60);
/// While an add-on is installed.
const LIST_AGE_BEHIND: Duration = Duration::from_secs(6 * 60 * 60);
/// After it couldn't be loaded.
const LIST_RETRY: Duration = Duration::from_secs(60);

/// How asking for the published list went.
struct Asked {
    when: Instant,
    /// Why there is no newer one.
    problem: Option<String>,
}

// ---------------------------------------------------------------------------
// The work, without any UI.

/// Something the player asked for.
#[derive(Clone, Debug, PartialEq)]
enum Job {
    /// Look again at what is there.
    Read,
    /// Install, update or repair a listed or linked add-on: this package, if
    /// the page showed one.
    Install(Key, Option<Box<Package>>),
    /// Get a linked add-on ready and ask about it.
    AddLink(String),
    /// Yes to that question.
    InstallLinked,
    /// Ask a linked add-on's repository for a newer version.
    CheckLinked(Key),
    /// Look up what the question before a removal says.
    AskRemove(Which),
    Remove {
        which: Which,
        /// Its cache too.
        cache: bool,
    },
    /// Look up what the question before emptying the trash says.
    AskEmpty,
    /// Yes to that question: delete these, as they were shown.
    Empty(Vec<Trashed>),
    /// Put a removed look back where it was.
    PutBack(Trashed),
    SetOn(Which, bool),
    Allow(Which, String, bool),
    /// Press a setup row's button, with what was typed if it asks for it.
    Setup(Which, String, Option<Typed>),
}

/// An install as the page showed it: its key and its stamp. An answer or a
/// switch never counts for another one that has taken its place since.
#[derive(Clone, Debug, PartialEq)]
struct Which(Key, String);

impl Job {
    /// What the page says while it runs.
    fn words(&self) -> &'static str {
        match self {
            Job::Read | Job::AskRemove(_) | Job::AskEmpty => "Looking…",
            Job::Install(..) | Job::InstallLinked => "Installing…",
            Job::AddLink(_) => "Getting it from GitHub…",
            Job::CheckLinked(_) => "Asking GitHub…",
            Job::Remove { .. } => "Removing…",
            Job::Empty(_) => "Emptying…",
            Job::PutBack(_) => "Putting it back…",
            Job::SetOn(..) | Job::Allow(..) => "Saving…",
            Job::Setup(..) => "Working…",
        }
    }

    fn can_cancel(&self) -> bool {
        matches!(self, Job::Install(..) | Job::AddLink(_))
    }
}

/// What the page draws.
#[derive(Clone, Debug, Default)]
struct Snapshot {
    has_list: bool,
    lines: Vec<Line>,
    installed: BTreeMap<Key, (Installed, State)>,
    /// Which install each line is about, also of the damaged ones.
    stamps: BTreeMap<Key, String>,
    /// Setup rows of the add-ons that are on, or why there are none.
    rows: BTreeMap<Key, Result<Vec<Row>, String>>,
    /// What the list says a version needs, for the install question.
    offers: BTreeMap<Key, Offer>,
    /// What Install and Update would install.
    packages: BTreeMap<Key, Box<Package>>,
    /// Those that may connect, by the id the channel knows them by, and
    /// whether a withdrawn copy of them still runs.
    live: BTreeMap<Key, (String, bool)>,
    /// Why one that is on can't connect.
    live_problems: BTreeMap<Key, String>,
    /// Bytes of what was removed or replaced.
    trash: u64,
    /// The looks in it that can go back.
    removed_looks: Vec<Trashed>,
    /// The list, or a local copy, can't be read.
    problems: Vec<String>,
    /// Folders that are in an add-on's place and not Sightline's.
    in_the_way: Vec<(String, PathBuf)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Offer {
    /// The sockets it uses.
    uses: Vec<String>,
    needs: Vec<Need>,
    notes: String,
}

/// How a job ended: a line for the player, and maybe a question.
#[derive(Default)]
struct Outcome {
    note: Option<String>,
    question: Option<Question>,
}

impl From<String> for Outcome {
    fn from(s: String) -> Self {
        Outcome {
            note: Some(s),
            question: None,
        }
    }
}

/// The folder beside a local list that plays GitHub, to try a link out before
/// anything is published.
const STAND_IN: &str = "github-stand-in";

fn stand_in(list: &Path) -> Option<PathBuf> {
    Some(list.with_file_name(STAND_IN)).filter(|d| d.is_dir())
}

pub struct Engine {
    pub addons: Addons,
    sockets: &'static Sockets,
    from: ListFrom,
    /// The last time the published list was asked for.
    asked: Mutex<Option<Asked>>,
    /// The folder that plays GitHub, if `web` is one.
    stand_in: Option<PathBuf>,
    web: Box<dyn Web>,
    /// The last list that could be read.
    catalog: Arc<Mutex<Option<Arc<Catalog>>>>,
    live: Arc<LiveList>,
    /// Newer versions of linked add-ons, once asked for.
    newer: Mutex<BTreeMap<Key, Linked>>,
    /// What the last setup row that was pressed answered. It stays until the
    /// page is opened again: "Close it and open it again" has to be read.
    said: Mutex<Option<(Which, Row)>>,
}

impl Engine {
    /// With every socket and the list in a file, for the tests.
    #[cfg(test)]
    pub fn new(root: PathBuf, local: Option<PathBuf>, catalog_file: Option<PathBuf>) -> Engine {
        let offers = Offers {
            sockets: &SOCKETS,
            list: ListFrom::File(catalog_file),
        };
        Self::offering(root, local, offers)
    }

    pub fn offering(root: PathBuf, local: Option<PathBuf>, offers: Offers) -> Engine {
        let stand_in = match &offers.list {
            ListFrom::File(Some(f)) => stand_in(f),
            _ => None,
        };
        let addons = Addons::new(root, local);
        let catalog = Arc::<Mutex<Option<Arc<Catalog>>>>::default();
        let last = catalog.clone();
        let list = Box::new(move || lock_tolerant(&last).clone());
        Engine {
            live: Arc::new(LiveList::new(addons.clone(), offers.sockets, list)),
            addons,
            sockets: offers.sockets,
            from: offers.list,
            asked: Mutex::default(),
            web: match stand_in.clone() {
                Some(d) => Box::new(StandIn(d)),
                None => Box::new(Internet),
            },
            stand_in,
            catalog,
            newer: Mutex::default(),
            said: Mutex::default(),
        }
    }

    fn list(&self) -> Option<Arc<Catalog>> {
        lock_tolerant(&self.catalog).clone()
    }

    fn need_list(&self) -> Result<Arc<Catalog>> {
        self.list()
            .context("There is no list of add-ons to check this against.")
    }

    /// Do something that may start an add-on. The list is read again right
    /// before each start.
    pub fn with_rules<R>(&self, work: impl FnOnce(&Rules) -> R) -> R {
        let list = || {
            self.refresh();
            self.list()
        };
        work(&Rules {
            sockets: self.sockets,
            list: &list,
        })
    }

    /// Read the list again: it may have stopped an add-on since. If that
    /// doesn't work the last one still counts; returns why it didn't.
    fn refresh(&self) -> Option<String> {
        let got = match &self.from {
            ListFrom::File(f) => Catalog::read(f.as_ref()?).map(Some),
            ListFrom::Published { lists, .. } => lists.kept(),
        };
        match got {
            Ok(Some(c)) => *lock_tolerant(&self.catalog) = Some(Arc::new(c)),
            Ok(None) => {}
            Err(e) => return Some(format!("The list of add-ons can't be read: {e:#}")),
        }
        let why = lock_tolerant(&self.asked).as_ref()?.problem.clone()?;
        let mut words = format!("The newest list of add-ons couldn't be loaded: {why}.");
        if self.list().is_some() {
            words += " The last one still counts.";
        }
        Some(words)
    }

    /// Ask for the published list, unless that was done less than `age` ago.
    /// [`Engine::refresh`] then reads it.
    fn ask_for_list(&self, age: Duration) {
        let ListFrom::Published { lists, ask: true } = &self.from else {
            return;
        };
        {
            let mut asked = lock_tolerant(&self.asked);
            if let Some(a) = &*asked {
                let age = match a.problem {
                    Some(_) => age.min(LIST_RETRY),
                    None => age,
                };
                if a.when.elapsed() < age {
                    return;
                }
            }
            // Not held while waiting for the internet: every start reads it.
            let problem = asked.take().and_then(|a| a.problem);
            let when = Instant::now();
            *asked = Some(Asked { when, problem });
        }
        let problem = lists.load(&*self.web).err().map(|e| format!("{e:#}"));
        if let Some(why) = &problem {
            warn!("the list of add-ons wasn't loaded: {why}");
        }
        let when = Instant::now();
        *lock_tolerant(&self.asked) = Some(Asked { when, problem });
    }

    /// An add-on that the list is about is installed, whole or not.
    fn has_any(&self) -> bool {
        let dirs = std::fs::read_dir(self.addons.root());
        dirs.into_iter().flatten().flatten().any(|d| {
            let key = d.file_name().to_str().and_then(Key::from_folder);
            key.is_some_and(|k| !k.is_local())
        })
    }

    /// Bring the list of those that may connect up to date. A folder is
    /// checked only if something in the list waits for that. `now`: without
    /// a pause after one that couldn't be read.
    fn keep_live(&self, now: bool) {
        self.look_live(now);
        // They needn't wait for the internet, but what the newest list stops
        // has to go.
        if self.has_any() {
            let before = self.list();
            self.ask_for_list(LIST_AGE_BEHIND);
            self.refresh();
            if self.list() != before {
                self.look_live(now);
            }
        }
    }

    fn look_live(&self, now: bool) {
        self.refresh();
        if let Err(e) = self.live.fresh() {
            warn!("add-ons: {e:#}");
        }
        self.live.check_waiting(now);
    }

    /// `shows`: the page is open. Otherwise no add-on is asked for its rows.
    fn read(&self, shows: &AtomicBool) -> Snapshot {
        let mut problems: Vec<_> = self.refresh().into_iter().collect();
        for (name, why) in self.addons.bad_local() {
            problems.push(format!("{name} (local copy) can't be used: {why}"));
        }
        if let Some(dir) = &self.stand_in {
            problems.push(format!(
                "For testing: GitHub links are read from {}, not from the internet.",
                dir.display()
            ));
        }
        let catalog = self.list();
        let catalog = catalog.as_deref();
        let in_the_way = |e: &Entry| {
            let dir = self.addons.in_the_way(&Key::listed(&e.id).ok()?)?;
            Some((e.name.clone(), dir))
        };
        let entries = catalog.map_or(&[][..], |c| &c.addons);
        let in_the_way = entries.iter().filter_map(in_the_way).collect();
        let found = self.live.check_all();
        let newer = lock_tolerant(&self.newer).clone();
        let lines = lines(catalog, &found, self.sockets, &|k| {
            newer.get(k).map(|l| l.version)
        });
        if catalog.is_none() && found.iter().any(|f| !f.key.is_local()) {
            problems.push(
                "Your add-ons don't start: without the list of add-ons nobody can tell whether \
                 one was stopped."
                    .into(),
            );
        }
        let mut rows = BTreeMap::new();
        self.with_rules(|rules| {
            for f in &found {
                if let Ok(i) = &f.installed
                    && i.manifest.has("setup")
                    && shows.load(Ordering::Relaxed)
                    && rules.ready(&self.addons, &f.key).is_ok()
                {
                    let got = setup::list(&self.addons, i, rules);
                    let which = Which(f.key.clone(), i.stamp.clone());
                    let said = lock_tolerant(&self.said).clone();
                    rows.insert(
                        f.key.clone(),
                        got.map(|r| still_said(r.rows, &which, said.as_ref()))
                            .map_err(|e| format!("{e:#}")),
                    );
                }
            }
        });
        let (mut offers, mut packages) = (BTreeMap::new(), BTreeMap::new());
        for e in catalog.map_or(&[][..], |c| &c.addons) {
            if let (Some(c), Ok(key)) = (catalog, Key::listed(&e.id))
                && let Some(r) = c.pick(e, self.sockets).best
            {
                match Package::listed(c, e, r) {
                    Ok(p) => drop(packages.insert(key.clone(), Box::new(p))),
                    Err(why) => problems.push(format!("{} can't be installed: {why:#}", e.name)),
                }
                offers.insert(
                    key,
                    Offer {
                        uses: r.uses.keys().cloned().collect(),
                        needs: r.needs.clone(),
                        notes: r.notes.clone(),
                    },
                );
            }
        }
        for (k, l) in newer {
            packages.insert(k.clone(), Box::new(Package::linked(&l)));
            offers.insert(
                k,
                Offer {
                    notes: l.notes,
                    ..Offer::default()
                },
            );
        }
        let stamps = found
            .iter()
            .map(|f| (f.key.clone(), f.stamp().to_owned()))
            .collect();
        // The states again: asking for rows may have changed what is
        // registered.
        let installed = found.into_iter().filter_map(|f| {
            let state = self.addons.state(&f.key);
            Some((f.key, (f.installed.ok()?, state)))
        });
        let live = self.live.now();
        let live = live.programs.iter();
        Snapshot {
            live: live
                .map(|p| (p.key.clone(), (p.install.clone(), p.old_runs)))
                .collect(),
            live_problems: self.live.problems(),
            in_the_way,
            has_list: catalog.is_some(),
            installed: installed.collect(),
            stamps,
            lines,
            rows,
            offers,
            packages,
            trash: self.addons.trash_size(),
            removed_looks: self.addons.removed_looks(),
            problems,
        }
    }

    fn stage(
        &self,
        p: &Package,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Staged> {
        self.addons.stage(
            p,
            &*self.need_list()?,
            self.sockets,
            &*self.web,
            cancel,
            progress,
        )
    }

    fn run(
        &self,
        job: &Job,
        question: Option<Box<(Staged, Linked)>>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Outcome> {
        let needs_the_list = matches!(
            job,
            Job::Read
                | Job::Install(..)
                | Job::AddLink(_)
                | Job::InstallLinked
                | Job::CheckLinked(_)
        );
        if needs_the_list {
            self.ask_for_list(LIST_AGE);
        }
        // What was stopped since the page was drawn doesn't run any more.
        self.refresh();
        Ok(match job {
            Job::Read => Outcome::default(),
            Job::Install(key, shown) => {
                let _off_the_list = self.live.working(key);
                // Also of one whose files have changed.
                let (had, from) = match self.addons.check(key) {
                    Ok(i) => (Some(i.manifest.version), Some(i.origin)),
                    Err(Problem::Changed {
                        version, origin, ..
                    }) => (version, Some(*origin)),
                    Err(Problem::Missing) => (None, None),
                };
                let repo = match from {
                    Some(Origin::Github(as_written)) => Some(as_written),
                    _ => Repo::from_key(key),
                };
                let package = match &repo {
                    Some(repo) => {
                        let l = github::latest(&*self.web, repo)?;
                        let p = Package::linked(&l);
                        if shown.is_some() {
                            lock_tolerant(&self.newer).insert(key.clone(), l);
                        }
                        p
                    }
                    None => {
                        let c = self.need_list()?;
                        let e = c
                            .entry(key.as_str())
                            .context("It isn't on the list any more.")?;
                        let r = c
                            .pick(e, self.sockets)
                            .best
                            .context("No version of it fits this Sightline.")?;
                        Package::listed(&c, e, r)?
                    }
                };
                ensure!(
                    shown.as_deref().is_none_or(|s| *s == package),
                    "What would be installed has changed just now. Look again before you go on."
                );
                let staged = self.stage(&package, cancel, progress)?;
                if repo.is_some() {
                    ensure!(
                        had.is_none_or(|h| h <= staged.manifest.version),
                        "Its latest release is older than the one you have."
                    );
                }
                // The download may have taken a while.
                self.refresh();
                self.done(staged.commit(&*self.need_list()?)?)
            }
            Job::AddLink(url) => {
                let repo = Repo::from_link(url)?;
                let c = self.need_list()?;
                let key = Key::github(&repo);
                ensure!(
                    self.addons.check(&key) == Err(Problem::Missing),
                    "{repo} is already installed."
                );
                // Before anything is downloaded.
                if let Some(why) = c.stopped("", Some(&repo), sightline_addons::Version([0; 3])) {
                    anyhow::bail!("{repo} was stopped: {why}");
                }
                // Before anything is downloaded, too.
                if let Some(e) = c.from_repo(&repo) {
                    let name = &e.name;
                    anyhow::bail!("{name} is on the approved list above. Install it from there.");
                }
                let l = github::latest(&*self.web, &repo)?;
                let staged = self.stage(&Package::linked(&l), cancel, progress)?;
                Outcome {
                    note: None,
                    question: Some(Question::Linked(Box::new((staged, l)))),
                }
            }
            Job::InstallLinked => {
                let (staged, _) = *question.context("That question isn't open any more.")?;
                let key = staged.key().clone();
                let _off_the_list = self.live.working(&key);
                self.done(staged.commit(&*self.need_list()?)?)
            }
            Job::CheckLinked(key) => {
                let i = self
                    .addons
                    .check(key)
                    .ok()
                    .context("It has to be installed and unchanged.")?;
                let l = github::latest(&*self.web, i.repo().context("It isn't from GitHub.")?)?;
                self.addons.same_repository(key, Some(l.number))?;
                if l.version > i.manifest.version {
                    lock_tolerant(&self.newer).insert(key.clone(), l);
                    Outcome::default()
                } else {
                    format!("{} is up to date.", i.manifest.name).into()
                }
            }
            Job::AskRemove(which) => {
                let Which(key, stamp) = which;
                ensure!(
                    !stamp.is_empty(),
                    "Its files couldn't be read. Look again before you go on."
                );
                self.addons.same_install(key, Some(stamp))?;
                let outside = self.with_rules(|r| setup::outside(&self.addons, key, r))?;
                let question = Question::Remove {
                    which: which.clone(),
                    outside,
                    frees: self.addons.footprint(key),
                    cache: self.addons.cache_size(key).filter(|bytes| *bytes > 0),
                    cache_too: true,
                };
                Outcome {
                    note: None,
                    question: Some(question),
                }
            }
            Job::Remove {
                which: Which(key, stamp),
                cache,
            } => {
                let _off_the_list = self.live.working(key);
                let name = self
                    .addons
                    .check(key)
                    .map_or_else(|_| "The add-on".into(), |i| i.manifest.name);
                let r = self.with_rules(|rules| {
                    self.addons.remove(key, Some(rules), *cache, Some(stamp))
                })?;
                lock_tolerant(&self.newer).remove(key);
                removed_words(&name, &r).into()
            }
            Job::AskEmpty => Outcome {
                note: None,
                question: Some(Question::Empty(self.addons.trash()?)),
            },
            Job::Empty(shown) => {
                self.addons.empty(shown)?;
                Outcome::default()
            }
            Job::PutBack(look) => {
                self.addons.put_back(look)?;
                let name = look.name.trim_start_matches("Look: ");
                format!("{name} is back.").into()
            }
            Job::SetOn(Which(key, stamp), on) => {
                self.live.change(key, Some(stamp), |s| s.on = *on)?;
                Outcome::default()
            }
            Job::Allow(Which(key, stamp), ask, yes) => {
                self.live.change(key, Some(stamp), |s| {
                    if *yes {
                        s.allowed.insert(ask.clone());
                    } else {
                        s.allowed.remove(ask);
                    }
                })?;
                Outcome::default()
            }
            Job::Setup(which, row, typed) => {
                let Which(key, stamp) = which;
                *lock_tolerant(&self.said) = None;
                let reply = self.with_rules(|rules| {
                    let i = rules.ready(&self.addons, key)?;
                    ensure!(
                        i.stamp == *stamp,
                        "{} was changed just now. Look again before you go on.",
                        i.manifest.name
                    );
                    setup::act_with(&self.addons, &i, rules, row, typed.as_ref())
                })?;
                let answer = reply.rows.into_iter().find(|r| r.id == *row);
                *lock_tolerant(&self.said) = answer.map(|r| (which.clone(), r));
                Outcome::default()
            }
        })
    }

    fn done(&self, d: Done) -> Outcome {
        lock_tolerant(&self.newer).remove(&d.installed.key);
        let m = &d.installed.manifest;
        let mut s = format!("{} {} is installed.", m.name, m.version);
        if d.old_still_runs {
            s += " The old version is still running: restart the app that uses it to finish the update.";
        }
        s += &changed_words(d.trash.as_ref());
        s.into()
    }
}

/// The rows, with what the last one that was pressed answered as long as its
/// state is still the same.
fn still_said(mut rows: Vec<Row>, which: &Which, said: Option<&(Which, Row)>) -> Vec<Row> {
    if let Some((_, answer)) = said.filter(|(w, _)| w == which)
        && let Some(r) = rows.iter_mut().find(|r| r.id == answer.id)
        && r.state == answer.state
        && !answer.detail.is_empty()
    {
        r.detail.clone_from(&answer.detail);
    }
    rows
}

fn removed_words(name: &str, r: &Removed) -> String {
    let mut s = format!("{name} is removed.");
    for l in &r.left {
        s += &format!(" Still in {}: {}. Remove it there.", l.app, l.what);
    }
    if let Some(why) = &r.undo_failed {
        s += &format!(" Undoing its setup didn't fully work: {why}");
        if !s.ends_with('.') {
            s.push('.');
        }
    }
    s += &changed_words(r.trash.as_ref());
    if !r.kept.is_empty() {
        let dirs: Vec<_> = r.kept.iter().map(|d| d.display().to_string()).collect();
        s += &format!(" What it made is still in {}.", dirs.join(" and "));
    }
    if let Some(why) = &r.cache_stays {
        s += &format!(" Its cache wasn't deleted: {why}");
        if !s.ends_with('.') {
            s.push('.');
        }
    }
    s
}

/// Which files that went to the trash weren't the add-on's own.
fn changed_words(trash: Option<&Trashed>) -> String {
    match trash {
        Some(t) if !t.changed.is_empty() => format!(
            " Files that were changed, or that Sightline didn't put there, are now in {}: {}.",
            t.dir.display(),
            t.changed.join(", ")
        ),
        _ => String::new(),
    }
}

// ---------------------------------------------------------------------------
// The page's state.

/// A question that takes the page's place until it is answered.
enum Question {
    /// This very package: what the list has by then may be another.
    Install(Key, Box<Package>),
    /// Downloaded and checked, not installed.
    Linked(Box<(Staged, Linked)>),
    Remove {
        which: Which,
        /// What it has in other places, and whether it can take that out.
        outside: Outside,
        /// Bytes of the add-on and of its cache, if there is one to delete.
        frees: u64,
        cache: Option<u64>,
        cache_too: bool,
    },
    /// Delete these for good.
    Empty(Vec<Trashed>),
}

#[derive(Default)]
struct Shared {
    /// `None` until the first look is done.
    now: Option<Arc<Snapshot>>,
    job: Option<Job>,
    /// Bytes so far and in all.
    progress: (u64, u64),
    question: Option<Question>,
    /// The last job's words; true: it failed.
    note: Option<(String, bool)>,
}

#[derive(Resource)]
pub struct AddonPage {
    engine: Arc<Engine>,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    link: String,
    /// The add-on whose details are open.
    open: Option<Key>,
    /// The page was showing last frame.
    showing: Arc<AtomicBool>,
    /// It was opened while a job ran, which may have left the rows out.
    look_again: bool,
    /// [`Engine::keep_live`] runs.
    keeping: Arc<AtomicBool>,
    /// What the channel last said was changed; looked at once.
    changed: Vec<String>,
}

impl AddonPage {
    pub(crate) fn new(engine: Engine) -> Self {
        Self {
            engine: Arc::new(engine),
            shared: Arc::default(),
            cancel: Arc::default(),
            link: String::new(),
            open: None,
            showing: Arc::default(),
            look_again: false,
            keeping: Arc::default(),
            changed: Vec::new(),
        }
    }

    /// The one way to the add-ons, for the Render column too.
    pub fn engine(&self) -> Arc<Engine> {
        self.engine.clone()
    }

    /// Something is being read, installed or removed (`capture`, `redraw`).
    pub fn is_working(&self) -> bool {
        lock_tolerant(&self.shared).job.is_some()
    }

    /// Closing Sightline would cut a job short.
    pub fn blocks_closing(&self) -> bool {
        lock_tolerant(&self.shared)
            .job
            .as_ref()
            .is_some_and(|j| *j != Job::Read)
    }

    fn tidy_up(&self) {
        if self.engine.addons.root().is_dir() {
            let engine = self.engine.clone();
            let done = |r: Result<(), String>| {
                if let Err(e) = r {
                    warn!("add-ons tidy-up: {e}");
                }
            };
            spawn_worker("add-ons tidy-up", move || engine.addons.sweep(), done);
        }
    }

    /// [`Engine::keep_live`] on a worker, one at a time. Returns whether it
    /// was started.
    fn keep_live(&self, now: bool) -> bool {
        if self.keeping.swap(true, Ordering::Relaxed) {
            return false;
        }
        let (engine, keeping) = (self.engine.clone(), self.keeping.clone());
        spawn_worker(
            "add-ons that may connect",
            move || engine.keep_live(now),
            move |r: Result<(), String>| {
                keeping.store(false, Ordering::Relaxed);
                if let Err(e) = r {
                    warn!("add-ons that may connect: {e}");
                }
            },
        );
        true
    }

    /// The channel found a program that isn't what was installed: look at
    /// its folder again, so that the page offers Repair.
    fn look_at_changed(&mut self) {
        let changed = self.engine.live.status().changed;
        if self.showing.load(Ordering::Relaxed) && changed != self.changed && !self.is_working() {
            if !changed.is_empty() {
                self.start(Job::Read);
            }
            self.changed = changed;
        }
    }

    /// Start a job unless one is running. It ends with a fresh snapshot,
    /// also when it failed or panicked.
    fn start(&self, job: Job) {
        let question = {
            let mut s = lock_tolerant(&self.shared);
            if s.job.is_some() {
                return;
            }
            s.job = Some(job.clone());
            s.progress = (0, 0);
            if job != Job::Read {
                s.note = None;
            }
            match s.question.take() {
                Some(Question::Linked(q)) => Some(q),
                _ => None,
            }
        };
        self.cancel.store(false, Ordering::Relaxed);
        let (engine, cancel) = (self.engine.clone(), self.cancel.clone());
        let (to, shared) = (self.shared.clone(), self.shared.clone());
        let shows = self.showing.clone();
        let work = move || {
            let mut progress = |got, all| lock_tolerant(&to).progress = (got, all);
            let r = engine.run(&job, question, &cancel, &mut progress);
            // To ask a question nothing has to be looked at again.
            let asks = matches!(job, Job::AskRemove(_) | Job::AskEmpty) && r.is_ok();
            let now = (!asks).then(|| engine.read(&shows));
            (r, now)
        };
        spawn_worker("add-ons job", work, move |out| {
            let mut s = lock_tolerant(&shared);
            s.job = None;
            match out {
                Ok((r, now)) => {
                    if let Some(now) = now {
                        s.now = Some(Arc::new(now));
                    }
                    match r {
                        Ok(o) => {
                            if let Some(n) = o.note {
                                s.note = Some((n, false));
                            }
                            s.question = o.question;
                        }
                        Err(e) => {
                            let text = format!("{e:#}");
                            // The player cancelled; nothing to tell.
                            if !text.contains(CANCELLED) {
                                s.note = Some((text, true));
                            }
                        }
                    }
                }
                Err(e) => s.note = Some((e, true)),
            }
            s.now.get_or_insert_default();
        });
    }

    /// No to the open question. What was downloaded for it can be large, so
    /// a job deletes that (`start` takes it along), not the UI thread.
    fn no(&self) {
        let linked = matches!(
            lock_tolerant(&self.shared).question,
            Some(Question::Linked(_))
        );
        if linked {
            self.start(Job::Read);
        } else {
            lock_tolerant(&self.shared).question = None;
        }
    }

    /// Look again whenever the page opens, and let an unanswered question go
    /// when it closes, also one that comes up after that. No job for it: that
    /// would end with asking add-ons for their rows, for a page nobody sees.
    fn follow(&mut self, shows: bool) {
        let before = self.showing.swap(shows, Ordering::Relaxed);
        if shows && !before {
            *lock_tolerant(&self.engine.said) = None;
        }
        if shows && (self.look_again || !before) {
            let s = lock_tolerant(&self.shared);
            self.look_again = s.job.is_some() || s.question.is_some();
            drop(s);
            if !self.look_again {
                self.start(Job::Read);
            }
        }
        if !shows {
            self.look_again = false;
            let question = lock_tolerant(&self.shared).question.take();
            if let Some(Question::Linked(q)) = question {
                // If Sightline closes first, the next start deletes the rest.
                spawn_worker("add-on download", move || drop(q), |_| ());
            }
        }
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Do(job) => {
                // A link that didn't work stays, to be corrected.
                if job == Job::InstallLinked {
                    self.link.clear();
                }
                self.start(job);
            }
            Act::Ask(q) => lock_tolerant(&self.shared).question = Some(q),
            Act::No => self.no(),
            Act::Cancel => self.cancel.store(true, Ordering::Relaxed),
            Act::Open(key) => self.open = key,
            Act::ShowTrash => crate::menu::open_folder(&self.engine.addons.trash_dir()),
            Act::ShowFolder(dir) => crate::menu::open_folder(&dir),
            Act::Retry => self.engine.live.retry(),
        }
    }
}

fn follow_window(mut page: ResMut<AddonPage>, windows: Res<Windows>) {
    let shows = windows.settings && windows.settings_page == SettingsPage::Addons;
    page.follow(shows);
}

/// What was typed into a row doesn't outlive the page.
fn forget_when_closed(
    mut contexts: EguiContexts,
    windows: Res<Windows>,
    mut before: Local<bool>,
) -> bevy::prelude::Result {
    let shows = windows.settings && windows.settings_page == SettingsPage::Addons;
    if std::mem::replace(&mut *before, shows) && !shows {
        forget_typed(contexts.ctx_mut()?, |_| false);
    }
    Ok(())
}

/// Another Sightline may have changed something while this one was in the
/// background.
fn follow_live(mut page: ResMut<AddonPage>, mut focus: MessageReader<WindowFocused>) {
    let back = focus.read().filter(|f| f.focused).count() > 0;
    if back || page.engine.live.wants_check() {
        page.keep_live(back);
    }
    page.look_at_changed();
}

pub fn settings_match(query: &str) -> bool {
    "add-ons addons add ons extensions plugins install github".contains(query)
}

// ---------------------------------------------------------------------------
// Drawing.

/// What was clicked.
enum Act {
    Do(Job),
    Ask(Question),
    /// No to the open question.
    No,
    Cancel,
    Open(Option<Key>),
    ShowTrash,
    ShowFolder(PathBuf),
    /// Try to open the channel again.
    Retry,
}

pub fn page(ui: &mut egui::Ui, page: &mut AddonPage) {
    if let Some(act) = draw(ui, page) {
        page.act(act);
    }
}

fn draw(ui: &mut egui::Ui, page: &mut AddonPage) -> Option<Act> {
    let shared = page.shared.clone();
    let s = lock_tolerant(&shared);
    let Some(now) = s.now.clone() else {
        ui.weak("Looking for add-ons…");
        return None;
    };
    let mut act = None;
    if let Some(q) = &s.question {
        card(ui, |ui| question(ui, q, &now, &mut act));
        return act;
    }
    if let Some((text, failed)) = &s.note {
        let colour = if *failed { theme::ERROR } else { theme::OK };
        // It can name a lot of files.
        egui::ScrollArea::vertical()
            .id_salt("add-ons note")
            .max_height(160.0)
            .show(ui, |ui| ui.colored_label(colour, text));
        ui.add_space(6.0);
    }
    for p in &now.problems {
        ui.colored_label(theme::WARN, p);
        ui.add_space(6.0);
    }
    for (name, dir) in &now.in_the_way {
        ui.horizontal_wrapped(|ui| {
            let words = format!(
                "{name} can't be installed: {} isn't Sightline's. Move that folder away first.",
                dir.display()
            );
            ui.colored_label(theme::WARN, words);
            if ui.button("Open folder").clicked() {
                act = Some(Act::ShowFolder(dir.clone()));
            }
        });
        ui.add_space(6.0);
    }
    let live = page.engine.live.status();
    if let Some(job) = s.job.as_ref().filter(|j| **j != Job::Read) {
        working(ui, job, s.progress, &mut act);
        ui.add_space(6.0);
    }
    let free = s.job.is_none();
    if now.lines.is_empty() {
        ui.weak("There are no add-ons to install yet.");
    }
    for line in &now.lines {
        card(ui, |ui| {
            row(
                ui,
                line,
                &now,
                &live,
                page.open.as_ref() == Some(&line.key),
                free,
                &mut act,
            );
        });
        ui.add_space(6.0);
    }
    if now.trash > 0 {
        card(ui, |ui| {
            egui::Sides::new().shrink_left().show(
                ui,
                |ui| ui.label(format!("Removed files: {}", megabytes(now.trash))),
                |ui| {
                    if ui.add_enabled(free, egui::Button::new("Empty")).clicked() {
                        act = Some(Act::Do(Job::AskEmpty));
                    }
                    if ui.button("Show folder").clicked() {
                        act = Some(Act::ShowTrash);
                    }
                },
            );
            removed_looks(ui, &now.removed_looks, free, &mut act);
        });
        ui.add_space(6.0);
    }
    // A link can only be checked against a list: for add-ons that were
    // stopped, and for names that are taken.
    if now.has_list {
        card(ui, |ui| {
            ui.strong("Add from GitHub");
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 60.0).max(80.0);
                let field = egui::TextEdit::singleline(&mut page.link)
                    .desired_width(width)
                    .hint_text("Paste a GitHub link");
                let enter =
                    ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ok = free && !page.link.trim().is_empty();
                if ui.add_enabled(ok, egui::Button::new("Add")).clicked() || (ok && enter) {
                    act = Some(Act::Do(Job::AddLink(page.link.clone())));
                }
            });
        });
    }
    act
}

/// The player's looks among the removed files, each with a way back.
fn removed_looks(ui: &mut egui::Ui, looks: &[Trashed], free: bool, act: &mut Option<Act>) {
    if looks.is_empty() {
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("removed looks")
        .max_height(160.0)
        .show(ui, |ui| {
            for t in looks {
                egui::Sides::new().shrink_left().truncate().show(
                    ui,
                    |ui| ui.label(&t.name),
                    |ui| {
                        let back = egui::Button::new("Put back");
                        if ui.add_enabled(free, back).clicked() {
                            *act = Some(Act::Do(Job::PutBack(t.clone())));
                        }
                    },
                );
            }
        });
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::egui_rgb(theme::S2))
        .corner_radius(theme::CORNER)
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn megabytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    match mb {
        m if m >= 1024.0 => format!("{:.1} GB", m / 1024.0),
        m if m >= 10.0 => format!("{m:.0} MB"),
        m => format!("{:.1} MB", m.max(0.1)),
    }
}

fn working(ui: &mut egui::Ui, job: &Job, (got, all): (u64, u64), act: &mut Option<Act>) {
    ui.horizontal(|ui| {
        if job.can_cancel() && ui.button("Cancel").clicked() {
            *act = Some(Act::Cancel);
        }
        if all > 0 && got < all {
            let text = format!("{} of {}", megabytes(got), megabytes(all));
            ui.add(egui::ProgressBar::new(got as f32 / all as f32).text(text));
        } else {
            ui.spinner();
            ui.label(job.words());
        }
    });
}

/// "By Someone · 5 MB", or where an add-on nobody reviewed is from.
fn from(ui: &mut egui::Ui, line: &Line) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        match &line.by {
            By::Listed(who) => ui.weak(format!("By {who}")),
            By::Github(repo) => {
                ui.colored_label(theme::WARN, "Not reviewed");
                ui.weak(format!("· from github.com/{repo}"))
            }
            By::Local => ui.colored_label(theme::WARN, "Local copy"),
        };
        if let Some(size) = line.size {
            ui.weak(format!("· {}", megabytes(size)));
        }
    });
}

fn which(now: &Snapshot, key: &Key) -> Which {
    Which(
        key.clone(),
        now.stamps.get(key).cloned().unwrap_or_default(),
    )
}

fn button_job(line: &Line, now: &Snapshot, b: Button) -> Act {
    let key = line.key.clone();
    match b {
        Button::Install => match now.packages.get(&key).cloned() {
            Some(p) => Act::Ask(Question::Install(key, p)),
            None => Act::Do(Job::Read),
        },
        Button::Update | Button::Repair => {
            let shown = now.packages.get(&key).cloned();
            Act::Do(Job::Install(key, shown))
        }
        Button::TurnOn => Act::Do(Job::SetOn(which(now, &key), true)),
        Button::Remove => Act::Do(Job::AskRemove(which(now, &key))),
    }
}

fn status_colour(s: &Status) -> egui::Color32 {
    match s {
        Status::Ready => theme::OK,
        Status::Stopped(..) | Status::Changed(_) => theme::ERROR,
        Status::UpdateNeeded(_) | Status::NeedsSightline(_) => theme::WARN,
        _ => theme::egui_rgb(theme::MUTED),
    }
}

/// The status in words: an add-on that is on but has something to set up
/// isn't ready yet.
fn status_words(line: &Line, rows: Option<&Result<Vec<Row>, String>>) -> (String, egui::Color32) {
    let plain = || (line.words(), status_colour(&line.status));
    match (&line.status, rows) {
        (Status::Ready, Some(Err(_))) => ("Not working".into(), theme::ERROR),
        (Status::Ready, Some(Ok(rows))) if !rows.is_empty() => {
            if rows.iter().any(|r| r.state == RowState::Problem) {
                return ("Needs a look".into(), theme::ERROR);
            }
            // One that works is enough: a player connects the app they use.
            if rows.iter().any(|r| r.state == RowState::Ok) {
                return plain();
            }
            ("Set it up below".into(), theme::WARN)
        }
        _ => plain(),
    }
}

/// The one thing about its connection that the player should know, if any.
fn live_line(ui: &mut egui::Ui, key: &Key, now: &Snapshot, live: &LiveStatus) -> Option<Act> {
    if let Some(why) = now.live_problems.get(key) {
        ui.colored_label(theme::ERROR, why);
        return None;
    }
    let (install, old_runs) = now.live.get(key)?;
    let mut act = None;
    if let Some(why) = &live.error {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(theme::ERROR, why);
            if ui.button("Try again").clicked() {
                act = Some(Act::Retry);
            }
        });
    } else if *old_runs {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                theme::WARN,
                "An older copy of it that was stopped is still running, so it can't connect. \
                 Close every app that uses it.",
            );
            if ui.button("Show folder").clicked() {
                act = Some(Act::ShowTrash);
            }
        });
    } else if live.restart.contains(install) {
        ui.colored_label(
            theme::WARN,
            "Restart the app that uses it to finish the update.",
        );
    }
    act
}

/// It tried what this switch would allow while it was off.
fn was_held(ask: &str, install: Option<&(String, bool)>, live: &LiveStatus) -> bool {
    let ask = match ask {
        "move" => Ask::Move,
        "edit" => Ask::Edit,
        _ => return false,
    };
    install.is_some_and(|(id, _)| {
        live.held
            .iter()
            .any(|(who, what)| who == id && *what == ask)
    })
}

#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut egui::Ui,
    line: &Line,
    now: &Snapshot,
    live: &LiveStatus,
    open: bool,
    free: bool,
    act: &mut Option<Act>,
) {
    let rows = now.rows.get(&line.key);
    let (words, colour) = status_words(line, rows);
    let button = line.button();
    let used = [
        width(ui, &line.name),
        width(ui, &words),
        button.map_or(0.0, |b| button_width(ui, b.label())),
    ];
    let one_line = fits(ui, &used);
    egui::Sides::new().shrink_left().show(
        ui,
        |ui| ui.add(egui::Label::new(RichText::new(&line.name).strong()).truncate()),
        |ui| {
            if let Some(b) = button
                && ui.add_enabled(free, egui::Button::new(b.label())).clicked()
            {
                *act = Some(button_job(line, now, b));
            }
            if one_line {
                ui.colored_label(colour, &words);
            }
        },
    );
    if !one_line {
        ui.colored_label(colour, &words);
    }
    if let (Status::Changed(true), Some(p)) = (&line.status, now.packages.get(&line.key)) {
        ui.weak(format!("Repair installs version {}.", p.version()));
    }
    *act = act.take().or(live_line(ui, &line.key, now, live));
    if !line.about.is_empty() {
        ui.label(&line.about);
    }
    from(ui, line);
    match rows {
        Some(Ok(rows)) if !rows.is_empty() => {
            ui.add_space(4.0);
            for r in rows {
                setup_row(ui, &which(now, &line.key), r, free, act);
            }
        }
        Some(Err(why)) => {
            ui.colored_label(theme::ERROR, why);
        }
        _ => {}
    }
    if !line.installed {
        return;
    }
    let turn = if open { "Hide details" } else { "Details" };
    if ui.link(turn).clicked() {
        *act = Some(Act::Open((!open).then(|| line.key.clone())));
    }
    if open {
        details(ui, line, now, live, free, act);
    }
}

/// How wide a text is on one line.
fn width(ui: &egui::Ui, text: &str) -> f32 {
    let mode = Some(egui::TextWrapMode::Extend);
    let text = egui::WidgetText::from(text);
    let galley = text.into_galley(ui, mode, f32::INFINITY, egui::TextStyle::Body);
    galley.size().x
}

pub fn button_width(ui: &egui::Ui, text: &str) -> f32 {
    width(ui, text) + 2.0 * ui.spacing().button_padding.x
}

/// Things this wide fit beside each other. `Sides` doesn't keep a text that is
/// too long away from the button.
pub fn fits(ui: &egui::Ui, widths: &[f32]) -> bool {
    let gaps = widths.len() as f32 * ui.spacing().item_spacing.x;
    widths.iter().sum::<f32>() + gaps <= ui.available_width()
}

/// What stands in the rows' text fields, by the field's id. It can be a
/// code, so it is only here and in the field's own undo, until it is sent or
/// the page closes.
#[derive(Clone, Default)]
struct Typing(HashMap<egui::Id, (Which, String)>);

/// Forget what was typed, except for the installs `keep` says yes to, and
/// what egui keeps to undo it.
fn forget_typed(ctx: &egui::Context, keep: impl Fn(&Which) -> bool) {
    ctx.data_mut(|d| {
        let mut gone = Vec::new();
        let typing: &mut Typing = d.get_temp_mut_or_default(egui::Id::NULL);
        typing.0.retain(|id, (which, _)| {
            let stays = keep(which);
            if !stays {
                gone.push(*id);
            }
            stays
        });
        for id in gone {
            d.remove::<TextEditState>(id);
        }
    });
}

/// The text field of a row that asks for something, and its button.
fn ask_line(
    ui: &mut egui::Ui,
    which: &Which,
    r: &Row,
    (ask, action): (&str, &str),
    free: bool,
    act: &mut Option<Act>,
) {
    let id = egui::Id::new(("add-on row text", &which.0, &which.1, &r.id));
    // Another install of it has nothing to do with what was typed for this.
    forget_typed(ui.ctx(), |w| w.0 != which.0 || w == which);
    let mut text = ui.data_mut(|d| {
        let typing: &mut Typing = d.get_temp_mut_or_default(egui::Id::NULL);
        typing.0.remove(&id).map_or_else(String::new, |t| t.1)
    });
    let (had, mut sent) = (!text.is_empty(), false);
    let indent = 8.0 + ui.spacing().item_spacing.x;
    let typed = ui.horizontal(|ui| {
        ui.add_space(indent);
        let beside = button_width(ui, action) + ui.spacing().item_spacing.x;
        let field = egui::TextEdit::singleline(&mut text)
            .id(id)
            .desired_width((ui.available_width() - beside).max(80.0))
            .hint_text(ask);
        let enter = ui.add(field).lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = Typed::new(&text);
        let ok = free && typed.is_ok();
        sent = ui.add_enabled(ok, egui::Button::new(action)).clicked() || (ok && enter);
        typed
    });
    match typed.inner {
        Ok(typed) if sent => {
            *act = Some(Act::Do(Job::Setup(
                which.clone(),
                r.id.clone(),
                Some(typed),
            )));
            text.clear();
        }
        Err(e) if !text.trim().is_empty() => {
            ui.horizontal(|ui| {
                ui.add_space(indent);
                ui.colored_label(theme::WARN, format!("{e:#}."));
            });
        }
        _ => {}
    }
    ui.data_mut(|d| {
        if text.is_empty() {
            if had {
                // Emptied by hand, too: its undo still has it.
                d.remove::<TextEditState>(id);
            }
        } else {
            let typing: &mut Typing = d.get_temp_mut_or_default(egui::Id::NULL);
            typing.0.insert(id, (which.clone(), text));
        }
    });
}

fn setup_row(ui: &mut egui::Ui, which: &Which, r: &Row, free: bool, act: &mut Option<Act>) {
    // One that asks for something has its button beside the field.
    let asks = r.ask.as_deref().zip(r.action.as_deref());
    let action = r.action.as_deref().filter(|_| asks.is_none());
    let site = r.link.as_deref().and_then(link);
    let used = [
        8.0,
        width(ui, &r.label),
        width(ui, &r.detail),
        action.map_or(0.0, |a| button_width(ui, a)),
        site.map_or(0.0, |(_, host)| width(ui, host)),
    ];
    // Else the detail, which can name a folder, goes below in full.
    let one_line = fits(ui, &used);
    egui::Sides::new().shrink_left().show(
        ui,
        |ui| {
            let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
            let colour = match r.state {
                RowState::Ok => theme::OK,
                RowState::Todo => theme::WARN,
                RowState::Waiting => theme::egui_rgb(theme::MUTED),
                RowState::Problem => theme::ERROR,
            };
            ui.painter().circle_filled(dot.center(), 3.5, colour);
            ui.add(egui::Label::new(&r.label).truncate());
            if one_line {
                ui.weak(&r.detail);
            }
        },
        |ui| {
            if let Some(a) = action
                && ui.add_enabled(free, egui::Button::new(a)).clicked()
            {
                *act = Some(Act::Do(Job::Setup(which.clone(), r.id.clone(), None)));
            }
            if let Some((url, host)) = site.filter(|_| one_line) {
                ui.hyperlink_to(host, url);
            }
        },
    );
    if !one_line {
        ui.horizontal(|ui| {
            ui.add_space(8.0 + ui.spacing().item_spacing.x);
            ui.vertical(|ui| {
                if !r.detail.is_empty() {
                    ui.weak(&r.detail);
                }
                if let Some((url, host)) = site {
                    ui.hyperlink_to(host, url);
                }
            });
        });
    }
    if let Some(asks) = asks {
        ask_line(ui, which, r, asks, free, act);
    }
}

/// What the player can let an add-on do, in words.
fn ask_words(ask: &str) -> &str {
    match ask {
        "move" => switch::STEER,
        "edit" => switch::EDIT,
        "names" => switch::NAMES,
        other => other,
    }
}

fn details(
    ui: &mut egui::Ui,
    line: &Line,
    now: &Snapshot,
    live: &LiveStatus,
    free: bool,
    act: &mut Option<Act>,
) {
    let key = &line.key;
    if let Some(v) = line.version {
        ui.weak(format!("Version {v}"));
    }
    if let Some((i, state)) = now.installed.get(key) {
        for ask in i.manifest.asks() {
            let mut on = state.allowed.contains(ask);
            if ui
                .add_enabled(free, egui::Checkbox::new(&mut on, ask_words(ask)))
                .changed()
            {
                *act = Some(Act::Do(Job::Allow(which(now, key), ask.clone(), on)));
            }
            if ask == "names" {
                ui.weak("Also SteamIDs, and the names you typed for paths, shots and folders.");
            }
            if !on && was_held(ask, now.live.get(key), live) {
                ui.colored_label(theme::WARN, "It tried this while it was off.");
            }
        }
        if !i.manifest.asks().is_empty() {
            ui.weak("These switches limit what Sightline gives it, not what it can do on your PC.");
        }
    }
    if let (Status::Update(_) | Status::UpdateNeeded(_), Some(o)) =
        (&line.status, now.offers.get(key))
        && !o.notes.is_empty()
    {
        ui.add_space(4.0);
        ui.strong("What's new");
        crate::markdown::show(ui, &o.notes);
    }
    ui.horizontal(|ui| {
        if matches!(line.by, By::Github(_))
            && ui
                .add_enabled(free, egui::Button::new("Check for an update"))
                .clicked()
        {
            *act = Some(Act::Do(Job::CheckLinked(key.clone())));
        }
        let on = now.installed.get(key).is_some_and(|(_, s)| s.on);
        if on
            && ui
                .add_enabled(free, egui::Button::new("Turn off"))
                .clicked()
        {
            *act = Some(Act::Do(Job::SetOn(which(now, key), false)));
        }
        if line.by != By::Local && ui.add_enabled(free, egui::Button::new("Remove…")).clicked() {
            *act = Some(Act::Do(Job::AskRemove(which(now, key))));
        }
    });
}

/// What an add-on gets from Sightline, and passes on, for the question
/// before installing.
fn gets(ui: &mut egui::Ui, uses: impl Fn(&str) -> bool) {
    if uses("live") {
        ui.label(
            "It starts by only looking: the match, your shots and pictures of the view. \
             What it sees can leave your PC, for example to an assistant's company.",
        );
    }
    if uses("renderer") {
        ui.label("It gets the shots you render with it, with players numbered, not named.");
    }
    if uses("share") {
        ui.label("It sends files to the computers you connect.");
    }
}

/// What a removal does to what the add-on has in other places. `repair`: it
/// could be repaired from here.
fn outside_lines(ui: &mut egui::Ui, outside: &Outside, repair: bool) {
    if outside.registered.is_empty() {
        return;
    }
    let Some(stuck) = &outside.stuck else {
        let mut places: Vec<&str> = Vec::new();
        for r in &outside.registered {
            if !places.contains(&&*r.app) {
                places.push(&r.app);
            }
        }
        let places = match places.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => places.concat(),
        };
        ui.label(format!("This also takes out what it set up in {places}."));
        return;
    };
    let mut words = match stuck {
        Stuck::Changed => {
            "It can't take out what it set up, because its files have changed.".to_owned()
        }
        Stuck::Because(why) => {
            let end = if why.ends_with('.') { "" } else { "." };
            format!("It can't take out what it set up. {why}{end}")
        }
    };
    if repair {
        words += " Repair it first, or remove it anyway.";
    }
    ui.colored_label(theme::WARN, words);
    ui.label("If you remove it now, this stays:");
    egui::ScrollArea::vertical()
        .id_salt("add-ons outside")
        .max_height(160.0)
        .show(ui, |ui| {
            for r in &outside.registered {
                ui.label(format!("{}: {}", r.app, r.what));
            }
        });
}

fn question(ui: &mut egui::Ui, q: &Question, now: &Snapshot, act: &mut Option<Act>) {
    let title = |ui: &mut egui::Ui, text: String| {
        ui.label(RichText::new(text).strong().size(16.0));
        ui.add_space(4.0);
    };
    let line = |k: &Key| now.lines.iter().find(|l| l.key == *k);
    match q {
        Question::Install(key, package) => {
            let Some(l) = line(key) else {
                *act = Some(Act::No);
                return;
            };
            title(ui, format!("Install {}?", l.name));
            if let By::Listed(who) = &l.by {
                ui.label(format!(
                    "Made by {who}. It runs as a program on your PC, so install it only if you \
                     trust who made it."
                ));
            }
            if let Some(o) = now.offers.get(key) {
                gets(ui, |socket| o.uses.iter().any(|u| u == socket));
                if !o.needs.is_empty() {
                    let names: Vec<_> = o.needs.iter().map(Need::words).collect();
                    ui.label(format!("It also needs {}.", names.join(", ")));
                }
            }
            if let Some(size) = l.size {
                ui.weak(format!("Download: {}", megabytes(size)));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Install").clicked() {
                    let job = Job::Install(key.clone(), Some(package.clone()));
                    *act = Some(Act::Do(job));
                }
                if ui.button("Cancel").clicked() {
                    *act = Some(Act::No);
                }
            });
        }
        Question::Linked(both) => {
            let (staged, l) = &**both;
            let m = &staged.manifest;
            title(ui, format!("Install {}?", m.name));
            ui.label(format!("From github.com/{}, version {}", l.repo, l.version));
            ui.colored_label(theme::WARN, "Not reviewed");
            ui.label(
                "Nobody has checked this add-on for Sightline. It runs as a program on your PC \
                 and can open your files and go online. Install it only if you trust who made it.",
            );
            gets(ui, |socket| m.has(socket));
            if !m.needs.is_empty() {
                let names: Vec<_> = m.needs.iter().map(Need::words).collect();
                ui.label(format!("It also needs {}.", names.join(", ")));
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Install anyway").clicked() {
                    *act = Some(Act::Do(Job::InstallLinked));
                }
                if theme::primary_button(ui, "Cancel").clicked() {
                    *act = Some(Act::No);
                }
            });
        }
        Question::Remove {
            which,
            outside,
            frees,
            cache,
            cache_too,
        } => {
            let name = line(&which.0).map_or("this add-on", |l| &l.name);
            title(ui, format!("Remove {name}?"));
            ui.label(format!(
                "Moves it to Removed files. Press Empty there to free {}.",
                megabytes(*frees)
            ));
            let repair = line(&which.0).is_some_and(|l| l.status == Status::Changed(true));
            outside_lines(ui, outside, repair);
            // What the player isn't asked about isn't deleted.
            let mut too = *cache_too && cache.is_some();
            if let Some(bytes) = cache {
                let words = format!("Also delete its cache ({})", megabytes(*bytes));
                if ui.checkbox(&mut too, words).changed() {
                    *act = Some(Act::Ask(Question::Remove {
                        which: which.clone(),
                        outside: outside.clone(),
                        frees: *frees,
                        cache: *cache,
                        cache_too: too,
                    }));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Remove").clicked() {
                    *act = Some(Act::Do(Job::Remove {
                        which: which.clone(),
                        cache: too,
                    }));
                }
                if ui.button("Cancel").clicked() {
                    *act = Some(Act::No);
                }
            });
        }
        Question::Empty(entries) => {
            title(ui, "Empty removed files?".into());
            let all = entries.iter().map(|t| t.bytes).sum();
            ui.label(format!("This deletes {} for good:", megabytes(all)));
            // It can name a lot of files.
            egui::ScrollArea::vertical()
                .id_salt("add-ons trash")
                .max_height(260.0)
                .show(ui, |ui| {
                    for t in entries {
                        ui.label(format!("{} · {}", t.name, megabytes(t.bytes)));
                        if !t.changed.is_empty() {
                            ui.colored_label(
                                theme::WARN,
                                "With files that were changed, or that Sightline didn't put there:",
                            );
                            ui.label(t.changed.join("\n"));
                        }
                    }
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button("Empty").clicked() {
                    *act = Some(Act::Do(Job::Empty(entries.clone())));
                }
                if theme::primary_button(ui, "Cancel").clicked() {
                    *act = Some(Act::No);
                }
            });
        }
    }
}

#[cfg(test)]
#[path = "addons_tests.rs"]
mod tests;
