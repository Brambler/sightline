//! Which `live` add-ons may connect right now, and what each may do.
//!
//! Another app starts such an add-on, not Sightline, so there is no moment
//! before the start to check it in. The channel that it connects to asks
//! this list instead: [`LiveList::now`] at each request and
//! [`LiveList::fresh`] when somebody connects, or when the last look at the
//! disk is over a second old, since a second Sightline may have changed
//! something.
//!
//! **What isn't in [`Live::programs`] gets nothing.** An add-on is in it only
//! if it uses `live`, is switched on, fits this Sightline, isn't stopped, and
//! its whole folder was as installed when this Sightline last checked it
//! ([`LiveList::check_all`], [`LiveList::check_waiting`]). While somebody installs, updates, repairs or
//! removes it, it is in [`Live::unchecked`]: its lock is held for all of
//! that, also by another Sightline.
//!
//! An older copy that was running before an update has the path of the new
//! one, so the path proves nothing. Two things tell them apart: `since`, the
//! time from which on a program can only have been started from this install,
//! and, for a version that was withdrawn, whether its program in the trash is
//! still running, which needs no clock.
//!
//! One lock (`turn`) is held around reading and storing, and around saving
//! and storing. Otherwise a look could read the old switches, the page save
//! "off", and the look put "on" back.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Result;

use crate::catalog::Catalog;
use crate::install::{Addons, Found, Installed, Look, Problem, State, random_id, since_of};
use crate::key::Key;
use crate::manifest::{Fit, Sockets};

const SOCKET: &str = "live";
/// After something couldn't be read; twice as long after each time that it
/// still can't, up to [`LONGEST`].
const PAUSE: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(120);

/// A live add-on that may connect right now.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveProgram {
    /// This install: 32 hex digits, new at every install, update and repair.
    pub install: String,
    pub key: Key,
    pub name: String,
    pub program: PathBuf,
    pub sha256: String,
    pub size: u64,
    /// A process that started at or before this is an older copy.
    pub since: SystemTime,
    /// A withdrawn older copy of it is still running. Nobody is let in as
    /// this add-on until that has ended.
    pub old_runs: bool,
    pub may_move: bool,
    /// Includes moving; the channel sees to that.
    pub may_edit: bool,
    pub may_names: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub programs: Vec<LiveProgram>,
    /// Programs of installs this Sightline hasn't checked yet, or that
    /// somebody is working on right now.
    pub unchecked: Vec<PathBuf>,
}

/// What a switch would have allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    Move,
    Edit,
}

/// What the channel tells the page. Installs as in [`LiveProgram::install`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveStatus {
    pub connected: Option<String>,
    /// Their older copy asked and was turned away.
    pub restart: Vec<String>,
    /// Their program isn't what was installed.
    pub changed: Vec<String>,
    /// They tried something while its switch was off.
    pub held: Vec<(String, Ask)>,
    /// The channel couldn't start, in plain words.
    pub error: Option<String>,
}

/// The last list that could be read, for the versions it stopped.
pub type AskList = Box<dyn Fn() -> Option<Arc<Catalog>> + Send + Sync>;

/// One for the whole of Sightline, shared by the page and the channel.
pub struct LiveList {
    addons: Addons,
    sockets: &'static Sockets,
    list: AskList,
    now: Mutex<Arc<Live>>,
    turn: Mutex<Known>,
    /// When the disk has to be looked at again without anybody asking.
    wants: Mutex<Option<Instant>>,
    /// Counts the checks that were begun.
    rounds: AtomicU64,
    status: Mutex<LiveStatus>,
    retry: AtomicBool,
}

#[derive(Default)]
pub(crate) struct Known {
    checked: BTreeMap<Key, Checked>,
    /// What has to be checked before it can be in the list, and from when on.
    waiting: BTreeMap<Key, Instant>,
    /// Checks up to this one began before something was switched on.
    stale: u64,
    /// What this Sightline is working on.
    busy: BTreeSet<Key>,
    problems: BTreeMap<Key, String>,
}

/// An install's folder as this Sightline found it.
struct Checked {
    /// Which check this was. A longer one can end after a newer one.
    round: u64,
    stamp: String,
    folder: Folder,
}

enum Folder {
    Good(Box<Good>),
    /// It isn't as installed.
    Changed,
    /// It couldn't be read, which says nothing.
    Unread {
        again: Instant,
        pause: Duration,
    },
}

struct Good {
    installed: Installed,
    install: String,
    /// Of a local copy, which has no record of it.
    since: Option<SystemTime>,
}

enum Seen {
    Not,
    Unchecked(PathBuf),
    In(LiveProgram),
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while this Sightline works on an add-on ([`LiveList::working`]).
pub struct Working<'a>(&'a LiveList, Key);

impl Drop for Working<'_> {
    fn drop(&mut self) {
        let mut known = locked(&self.0.turn);
        known.busy.remove(&self.1);
        let _ = self.0.look(&mut known);
    }
}

impl LiveList {
    pub fn new(addons: Addons, sockets: &'static Sockets, list: AskList) -> LiveList {
        LiveList {
            addons,
            sockets,
            list,
            now: Mutex::default(),
            turn: Mutex::default(),
            // Nothing is checked at the start.
            wants: Mutex::new(Some(Instant::now())),
            rounds: AtomicU64::new(0),
            status: Mutex::default(),
            retry: AtomicBool::new(false),
        }
    }

    /// Memory only; never waits for the disk.
    pub fn now(&self) -> Arc<Live> {
        locked(&self.now).clone()
    }

    /// Read records and switches from the disk. After an error nobody is in
    /// the list.
    pub fn fresh(&self) -> Result<Arc<Live>> {
        self.look(&mut locked(&self.turn))
    }

    /// Change an add-on's switches ([`Addons::change_state`]). It counts from
    /// the next [`LiveList::now`] on.
    pub fn change(
        &self,
        key: &Key,
        stamp: Option<&str>,
        change: impl FnOnce(&mut State),
    ) -> Result<()> {
        let mut known = locked(&self.turn);
        let was_on = self.addons.state(key).on;
        let done = self.addons.change_state(key, stamp, change);
        if !was_on && self.addons.state(key).on {
            // Its folder is looked at again before it counts, and a check
            // that has begun already isn't that.
            known.checked.remove(key);
            known.stale = self.rounds.load(Ordering::SeqCst);
        }
        let _ = self.look(&mut known);
        done
    }

    /// Take the add-on off the list until the result is dropped. Call it
    /// before anything of it is touched.
    pub fn working(&self, key: &Key) -> Working<'_> {
        let mut known = locked(&self.turn);
        known.busy.insert(key.clone());
        let _ = self.look(&mut known);
        Working(self, key.clone())
    }

    /// Check the folders of all add-ons. Reads every file.
    pub fn check_all(&self) -> Vec<Found> {
        let round = self.begin();
        // Before the scan, which leaves out what it can't read.
        let mut all: BTreeMap<_, _> = self
            .addons
            .keys()
            .unwrap_or_default()
            .into_iter()
            .map(|k| (k, Err(Problem::Missing)))
            .collect();
        let found = self.addons.scan();
        all.extend(found.iter().map(|f| (f.key.clone(), f.installed.clone())));
        let mut known = locked(&self.turn);
        if round > known.stale {
            known
                .checked
                .retain(|k, c| c.round > round || all.contains_key(k));
        }
        self.store(&mut known, round, all);
        found
    }

    /// Check only the folders that something in the list waits for. `now`:
    /// also those that couldn't be read a moment ago.
    pub fn check_waiting(&self, now: bool) {
        let round = self.begin();
        let mut keys = locked(&self.turn).waiting.clone();
        keys.retain(|_, at| now || *at <= Instant::now());
        if keys.is_empty() {
            return;
        }
        let all = keys.into_keys().map(|k| {
            let i = self.addons.check(&k);
            (k, i)
        });
        let all = all.collect();
        self.store(&mut locked(&self.turn), round, all);
    }

    #[cfg(test)]
    pub(crate) fn known(&self) -> MutexGuard<'_, Known> {
        locked(&self.turn)
    }

    pub(crate) fn begin(&self) -> u64 {
        self.rounds.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn store(
        &self,
        known: &mut Known,
        round: u64,
        all: BTreeMap<Key, Result<Installed, Problem>>,
    ) {
        for (key, i) in all {
            let old = known.checked.get(&key);
            if round <= known.stale || old.is_some_and(|c| c.round > round) {
                continue;
            }
            let stamp = match &i {
                Ok(i) => i.stamp.clone(),
                Err(Problem::Changed { stamp, .. }) => stamp.clone(),
                Err(Problem::Missing) => String::new(),
            };
            let folder = Folder::of(i, old.map(|c| &c.folder));
            known.checked.insert(
                key,
                Checked {
                    round,
                    stamp,
                    folder,
                },
            );
        }
        let _ = self.look(known);
    }

    /// The disk has to be looked at again: [`LiveList::fresh`], then
    /// [`LiveList::check_waiting`].
    pub fn wants_check(&self) -> bool {
        locked(&self.wants).is_some_and(|at| at <= Instant::now())
    }

    /// Why an add-on that is on isn't in the list, if that is something only
    /// the player can put right.
    pub fn problems(&self) -> BTreeMap<Key, String> {
        locked(&self.turn).problems.clone()
    }

    /// The channel tells the page how it is.
    pub fn report(&self, status: LiveStatus) {
        *locked(&self.status) = status;
    }

    pub fn status(&self) -> LiveStatus {
        locked(&self.status).clone()
    }

    /// The page's "Try again" after [`LiveStatus::error`].
    pub fn retry(&self) {
        self.retry.store(true, Ordering::Relaxed);
    }

    /// For the channel: somebody pressed it.
    pub fn take_retry(&self) -> bool {
        self.retry.swap(false, Ordering::Relaxed)
    }

    fn look(&self, known: &mut Known) -> Result<Arc<Live>> {
        let mut live = Live::default();
        // When to look again at what somebody was busy with.
        let mut later = None;
        known.problems.clear();
        known.waiting.clear();
        let keys = self.addons.keys();
        let all: BTreeSet<Key> = match &keys {
            Ok(k) => k.iter().chain(known.checked.keys()).cloned().collect(),
            Err(_) => known.checked.keys().cloned().collect(),
        };
        let list = (self.list)();
        for key in all {
            let seen = if keys.is_err() {
                known.path(&key).map_or(Seen::Not, Seen::Unchecked)
            } else {
                self.one(known, &key, list.as_deref(), &mut later)
            };
            match seen {
                Seen::Not => {}
                Seen::Unchecked(p) => live.unchecked.push(p),
                Seen::In(p) => live.programs.push(p),
            }
        }
        if keys.is_err() {
            later = Some(Instant::now() + PAUSE);
        }
        *locked(&self.wants) = known.waiting.values().copied().chain(later).min();
        let live = Arc::new(live);
        *locked(&self.now) = live.clone();
        keys.map(|_| live)
    }

    fn one(
        &self,
        known: &mut Known,
        key: &Key,
        list: Option<&Catalog>,
        later: &mut Option<Instant>,
    ) -> Seen {
        let path = known.path(key);
        let unchecked = |path: Option<PathBuf>| path.map_or(Seen::Not, Seen::Unchecked);
        if known.busy.contains(key) {
            return unchecked(path.or_else(|| self.addons.program_path(key)));
        }
        // Held until the end of this, so nobody can begin in between.
        let (_held, stamp, chosen) = match self.addons.look_live(key) {
            Look::Gone => return Seen::Not,
            Look::Busy => {
                *later = Some(Instant::now() + PAUSE);
                return unchecked(path.or_else(|| self.addons.program_path(key)));
            }
            Look::There {
                held,
                stamp,
                chosen,
            } => (held, stamp, chosen),
        };
        if !chosen.on {
            return Seen::Not;
        }
        let wait = |known: &mut Known, from: Instant| match self.addons.program_path(key) {
            Some(p) => {
                known.waiting.insert(key.clone(), from);
                Seen::Unchecked(p)
            }
            // Of one that doesn't use the channel nothing has to be known.
            None => Seen::Not,
        };
        let good = match known.checked.get(key) {
            Some(Checked {
                folder: Folder::Unread { again, .. },
                ..
            }) => {
                let again = *again;
                return wait(known, again);
            }
            Some(c) if c.stamp == stamp => match &c.folder {
                Folder::Good(good) => good,
                _ => return Seen::Not,
            },
            _ => return wait(known, Instant::now()),
        };
        let i = &good.installed;
        let m = &i.manifest;
        let stopped = match list {
            Some(l) => l.stopped(&m.id, i.repo(), m.version).is_some(),
            None => !key.is_local(),
        };
        if !m.has(SOCKET) || stopped || self.sockets.fits(m) != Fit::Fits {
            return Seen::Not;
        }
        let since = match good.since {
            Some(t) => Ok(Some(t)),
            None => self.addons.since(key, &stamp),
        };
        let since = match since {
            Ok(Some(t)) => t,
            Ok(None) => {
                *later = Some(Instant::now() + PAUSE);
                return unchecked(path);
            }
            Err(e) => {
                let why = format!("It can't connect: {e:#}.");
                known.problems.insert(key.clone(), why);
                return Seen::Not;
            }
        };
        let may = |ask: &str| chosen.allowed.contains(ask) && m.asks().iter().any(|a| a == ask);
        Seen::In(LiveProgram {
            install: good.install.clone(),
            key: key.clone(),
            name: m.name.clone(),
            program: i.program(),
            sha256: i.program_sha256.clone(),
            size: i.program_size,
            since,
            old_runs: list.is_some_and(|l| self.addons.withdrawn_runs(key, l)),
            may_move: may("move"),
            may_edit: may("edit"),
            may_names: may("names"),
        })
    }
}

impl Known {
    fn path(&self, key: &Key) -> Option<PathBuf> {
        let Folder::Good(good) = &self.checked.get(key)?.folder else {
            return None;
        };
        let i = &good.installed;
        i.manifest.has(SOCKET).then(|| i.program())
    }
}

impl Folder {
    fn of(i: Result<Installed, Problem>, old: Option<&Folder>) -> Folder {
        let was = match old {
            Some(Folder::Good(g)) => Some(&**g),
            _ => None,
        };
        match i {
            Err(Problem::Changed { for_now: false, .. }) => return Folder::Changed,
            Ok(i) => {
                if let Ok(good) = Good::of(&i, was) {
                    return Folder::Good(Box::new(good));
                }
            }
            // It was there when it was asked about.
            Err(_) => {}
        }
        let now = Instant::now();
        let pause = match old {
            // Asked before its time: that isn't another try.
            Some(Folder::Unread { again, pause }) if *again > now => *pause,
            Some(Folder::Unread { pause, .. }) => (*pause * 2).min(LONGEST),
            _ => PAUSE,
        };
        Folder::Unread {
            again: now + pause,
            pause,
        }
    }
}

impl Good {
    fn of(i: &Installed, old: Option<&Good>) -> Result<Good> {
        let (install, since) = if i.key.is_local() {
            // The same one as before, unless it was built again.
            let same = old.filter(|o| {
                o.installed.program_sha256 == i.program_sha256 && o.installed.dir == i.dir
            });
            match same {
                Some(o) => (o.install.clone(), o.since),
                None => (random_id()?, Some(since_of(&i.program())?)),
            }
        } else {
            (i.stamp.chars().take(32).collect(), None)
        };
        Ok(Good {
            installed: i.clone(),
            install,
            since,
        })
    }
}
