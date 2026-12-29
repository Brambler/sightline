//! Installing, checking, updating and removing. The only code that writes
//! under the add-ons folder.
//!
//! **Nothing the player made or changed is destroyed unless they press
//! Empty.** So a removal, an update and a repair all do the same with what is
//! there: move the add-on's whole folder to the trash, in one rename. Files
//! are never compared to decide what to delete, and never put back one by one.
//!
//! An add-on's files are only ever in one of three places:
//!
//! - `.work\<key>\part-…`: an install that isn't finished;
//! - `<key>`: installed;
//! - `.trash\<key>-…\addon`: removed or replaced ([`Addons::trash`]).
//!
//! The looks a player saved are in the add-on's data folder and go to the
//! trash the same way (`own_looks.rs`).
//!
//! Three kinds of folders are deleted whole ([`What`]): an unfinished install,
//! the add-on's cache if the player leaves its box ticked, and an entry of
//! the trash after Empty. Sightline makes each of them itself, new, with a
//! marker in it that says what it is, whose it is and what it is called
//! ([`Mark`]). The marker is read again right before the folder is deleted
//! ([`Addons::delete`]) and goes last, so a deletion that was cut short can go
//! on. A folder without the right marker is somebody else's, whatever it is
//! called, and stays.
//!
//! A folder in an add-on's place without a record of ours isn't an add-on of
//! Sightline's: it isn't shown, replaced or removed ([`Addons::ours`]).
//!
//! Each install has a random id in its record, so its stamp
//! ([`Addons::stamp`]) is no other's, not even of the same version. What the
//! player switched on is saved for that stamp ([`States`]): when a folder
//! takes another's place, so do its switches, and nothing has to be undone.
//!
//! Before anything under the root is made, moved or deleted, every folder on
//! the way to it is checked for links ([`Addons::own`]), so a junction there
//! never leads the work somewhere else.
//!
//! Three locks per add-on, all dropped by Windows if a Sightline dies, and
//! always taken in this order: [`Addons::lock`] for a whole install or
//! removal, also while its question is open; [`Addons::setup_turn`] while its
//! setup runs, so that an answer never lands in another install;
//! [`Addons::brief`] for a moment in which the folder, the switches or the
//! trash must not change.
//!
//! **Out of scope:** another program, running as the same Windows user, that
//! swaps folders in the moment between a look and what follows it. It could
//! delete the same files itself.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, Entry, Release};
use crate::fetch::{self, CANCELLED, Place, Web, hash_file, sha256};
use crate::github::Linked;
use crate::key::{Key, Repo};
use crate::manifest::{self, Fit, Manifest, Sockets};
use crate::run::Rules;
use crate::setup::{self, Registered};
use crate::unpack::{points_elsewhere, unpack, walk};
use crate::version::Version;

#[path = "own_looks.rs"]
mod own_looks;
pub use own_looks::{Making, Saved};

const RECORD: &str = "installed.json";
const RECORD_FORMAT: &str = "sightline-addon-install";
const STATE_FORMAT: &str = "sightline-addon-switches";
/// In every folder that Sightline may delete whole.
pub(crate) const MARK: &str = "sightline-folder.json";
const MARK_FORMAT: &str = "sightline-addon-folder";
/// In an entry of the trash: the add-on's folder as it was, and its cache for
/// as long as it takes to delete it.
const ADDON: &str = "addon";
const CACHE: &str = "cache";
const MAX_RECORD: u64 = 16 * 1024 * 1024;
/// How long to wait for another start, switch or swap to be done.
const WAIT: Duration = Duration::from_secs(20);
/// How long an install or a removal waits for a look at the add-on
/// ([`Addons::look_live`]), and a look for the next one.
const MOMENT: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(100);

/// Where an installed add-on came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// The approved list.
    List,
    /// A GitHub link the player gave. Not reviewed.
    Github(Repo),
    /// A folder on this PC (`addons_dir`): never checked, updated or
    /// removed.
    #[serde(skip)]
    Local,
}

/// `installed.json`: what the install put there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    format: String,
    record: u32,
    /// Random, so that no two installs have the same record.
    install: String,
    key: Key,
    origin: Origin,
    /// GitHub's number for the repository a linked one came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repository: Option<u64>,
    id: String,
    name: String,
    version: Version,
    /// What this version asks for, so that it is known also when the
    /// manifest is damaged.
    asks: Vec<String>,
    /// The package it came from.
    package_sha256: String,
    /// Its cache folder below the add-ons folder. Sightline chooses it
    /// ([`cache_path`]), never the add-on; a record with another one isn't
    /// valid.
    cache: String,
    /// Unix seconds.
    installed: u64,
    files: BTreeMap<String, Sum>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Sum {
    size: u64,
    sha256: String,
}

/// What a folder that Sightline may delete whole is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum What {
    /// An install that isn't finished.
    Part,
    Cache,
    /// An entry of the trash.
    Trash,
}

/// [`MARK`]: proof that Sightline made the folder it is in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    format: String,
    what: What,
    key: Key,
    /// The folder's own name, so that a copy of the marker proves nothing
    /// elsewhere.
    folder: String,
}

impl Mark {
    fn of(what: What, key: &Key, dir: &Path) -> Mark {
        Mark {
            format: MARK_FORMAT.into(),
            what,
            key: key.clone(),
            folder: name_of(dir),
        }
    }
}

/// An installed add-on whose files are as they were installed.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub key: Key,
    pub dir: PathBuf,
    pub origin: Origin,
    pub manifest: Manifest,
    /// Which install this is ([`Addons::stamp`]). Empty for a local copy.
    pub stamp: String,
    /// Bytes of its files.
    pub size: u64,
    /// The program's own SHA-256, as installed (not the package's). What a
    /// live-channel client is recognised by.
    pub program_sha256: String,
    pub program_size: u64,
}

impl Installed {
    pub fn program(&self) -> PathBuf {
        self.dir.join(&self.manifest.program)
    }

    pub fn repo(&self) -> Option<&Repo> {
        match &self.origin {
            Origin::Github(r) => Some(r),
            _ => None,
        }
    }
}

/// Why an install can't be used.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Missing,
    /// It isn't what was installed. The name is the record's.
    Changed {
        /// The id its record gives, else the one in its switches.
        id: Option<String>,
        name: String,
        /// From the record, else from its manifest.
        version: Option<Version>,
        /// From the record, else from the key, so a linked one stays marked.
        origin: Box<Origin>,
        why: String,
        /// Something couldn't be read right now, which says nothing about
        /// what is in it.
        for_now: bool,
        /// Which install this is ([`Addons::stamp`]). Empty if its record
        /// can't be read.
        stamp: String,
    },
}

/// What the player chose for the install that is there, and what the add-on's
/// setup did. Missing or unreadable means off and nothing allowed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub on: bool,
    /// Of what the add-on asks for ([`manifest::ASKS`]); all off at first.
    /// Counts only for what the installed version asks for.
    pub allowed: BTreeSet<String>,
    /// What setup put into other programs, as it told Sightline.
    pub registered: Vec<Registered>,
}

/// `.state\<key>.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct States {
    /// [`STATE_FORMAT`], by which Sightline knows its own file.
    format: String,
    /// The add-on's own id and its repository's number, for when its record
    /// can't be read.
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    repository: Option<u64>,
    registered: Vec<Registered>,
    /// By the install's stamp, so that a choice never counts for another one.
    chosen: BTreeMap<String, Chosen>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Chosen {
    on: bool,
    allowed: BTreeSet<String>,
    /// Unix milliseconds, rounded up: when this install was in its place. A
    /// program that started by then is an older copy ([`Addons::since`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<u64>,
}

/// What [`Addons::look_live`] sees.
pub(crate) enum Look {
    /// No install that could be used.
    Gone,
    /// Somebody is working on it, or it can't be read right now.
    Busy,
    There {
        /// The add-on's lock, unless it is a local copy.
        held: Option<Held>,
        stamp: String,
        chosen: State,
    },
}

/// One folder with add-ons in it, and optionally a second one with copies
/// the player works on (`addons_dir`).
#[derive(Clone, Debug)]
pub struct Addons {
    root: PathBuf,
    local: Option<PathBuf>,
}

/// One row of [`Addons::scan`].
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub key: Key,
    pub installed: Result<Installed, Problem>,
    pub state: State,
}

impl Found {
    /// Which install was looked at. It was read together with the rest, not
    /// afterwards, when it could be another one's.
    pub fn stamp(&self) -> &str {
        match &self.installed {
            Ok(i) => &i.stamp,
            Err(Problem::Changed { stamp, .. }) => stamp,
            Err(Problem::Missing) => "",
        }
    }
}

/// A package to install. Two are the same only if everything the list or the
/// repository said about them is.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    key: Key,
    origin: Origin,
    /// GitHub's number for the repository, if it is a linked one.
    repository: Option<u64>,
    place: Place,
    size: u64,
    sha256: String,
    version: Version,
    /// What the list says the manifest holds.
    listed: Option<(Entry, Release)>,
}

impl Package {
    pub fn listed(catalog: &Catalog, entry: &Entry, release: &Release) -> Result<Package> {
        Ok(Package {
            key: Key::listed(&entry.id)?,
            origin: Origin::List,
            repository: None,
            place: release.place(&catalog.folder)?,
            size: release.size,
            sha256: release.sha256.clone(),
            version: release.version,
            listed: Some((entry.clone(), release.clone())),
        })
    }

    pub fn linked(l: &Linked) -> Package {
        Package {
            key: Key::github(&l.repo),
            origin: Origin::Github(l.repo.clone()),
            repository: Some(l.number),
            place: l.place.clone(),
            size: l.size,
            sha256: l.sha256.clone(),
            version: l.version,
            listed: None,
        }
    }

    pub fn key(&self) -> &Key {
        &self.key
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn version(&self) -> Version {
        self.version
    }
}

/// Held while this Sightline works on one add-on. Windows drops it when the
/// file closes, also after a crash, so there is no stale lock.
#[derive(Debug)]
pub(crate) struct Held(#[allow(dead_code)] File);

/// A checked, unpacked package that isn't installed yet. Dropping it removes
/// it.
#[derive(Debug)]
pub struct Staged {
    pub manifest: Manifest,
    addons: Addons,
    key: Key,
    repository: Option<u64>,
    part: PathBuf,
    // After `part`'s removal in `drop`.
    _held: Held,
}

/// An entry of the trash.
#[derive(Clone, Debug, PartialEq)]
pub struct Trashed {
    pub key: Key,
    pub name: String,
    pub dir: PathBuf,
    pub bytes: u64,
    /// Files in it that were changed, or that Sightline didn't put there.
    /// With `/`, inside `dir`. All of them if the add-on's record is damaged.
    pub changed: Vec<String>,
    /// A look the player removed, which can go back to where it was
    /// ([`Addons::put_back`]).
    pub look: bool,
}

/// A finished install.
#[derive(Debug)]
pub struct Done {
    pub installed: Installed,
    /// The copy it replaced is still running somewhere.
    pub old_still_runs: bool,
    /// The copy it replaced.
    pub trash: Option<Trashed>,
}

/// A finished removal.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Removed {
    /// What the add-on's setup put into other programs and didn't take out.
    pub left: Vec<Registered>,
    /// Why the setup couldn't be undone, or not all of it, in the add-on's
    /// or Sightline's words.
    pub undo_failed: Option<String>,
    /// The folders with files it made itself that stay, if there are any.
    pub kept: Vec<PathBuf>,
    /// Why its cache, which was to go, stays. Names the folder.
    pub cache_stays: Option<String>,
    /// Where it is now.
    pub trash: Option<Trashed>,
}

/// Where an add-on's cache is, below the add-ons folder.
fn cache_path(key: &Key) -> String {
    format!(".cache/{key}")
}

pub(crate) fn random_id() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0; 16];
    let done = SystemRandom::new().fill(&mut bytes);
    ensure!(done.is_ok(), "Windows gave no random number");
    Ok(fetch::hex(&bytes))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Now in Unix milliseconds, rounded up.
fn millis_now() -> u64 {
    millis(SystemTime::now())
}

fn millis(t: SystemTime) -> u64 {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    u64::try_from(d.as_nanos().div_ceil(1_000_000)).unwrap_or(u64::MAX)
}

fn at_millis(ms: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms))
}

/// From when on a program can only have been started from this file: the later
/// of when it was made and when it was changed (a copied file keeps its old
/// time of change). Never in the future.
pub(crate) fn since_of(program: &Path) -> Result<SystemTime> {
    let meta = fs::metadata(program)?;
    let last = meta.modified()?.max(meta.created()?);
    at_millis(millis(last).min(millis_now())).context("its time can't be right")
}

/// A name nothing else has, `<what>-<number>-<number>-<number>`.
pub(crate) fn unique(what: &str) -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let t = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    format!("{what}-{t}-{}-{n}", std::process::id())
}

/// Give a folder a new name that nothing has yet, trying again for a moment:
/// a virus scanner often holds a new program for a second. (`fs::rename`
/// alone would take the place of a file or an empty folder.)
pub(crate) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        if !is_missing(to) {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                format!("{} is already there", to.display()),
            ));
        }
        match fs::rename(from, to) {
            Err(e) if e.kind() == ErrorKind::PermissionDenied && tries < 15 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// Write a new file, all the way to the disk.
pub(crate) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    File::create_new(path)
        .and_then(|mut f| {
            std::io::Write::write_all(&mut f, bytes)?;
            f.sync_all()
        })
        .with_context(|| format!("writing {}", path.display()))
}

/// Write one of Sightline's own small files, over the one before, whole or
/// not at all.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_file_name(unique("new"));
    let done = write_new(&temp, bytes).and_then(|()| {
        fs::rename(&temp, path).with_context(|| format!("writing {}", path.display()))
    });
    if done.is_err() {
        let _ = fs::remove_file(&temp);
    }
    done
}

fn read_small(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta =
        fs::symlink_metadata(path).with_context(|| format!("{} is missing", name_of(path)))?;
    ensure!(
        meta.is_file() && !points_elsewhere(&meta),
        "{} isn't a file",
        name_of(path)
    );
    ensure!(meta.len() <= max, "{} is too big", name_of(path));
    fs::read(path).with_context(|| format!("reading {}", name_of(path)))
}

/// The reason is that something can't be read right now, not what it holds.
fn for_now(e: &anyhow::Error) -> bool {
    e.chain()
        .filter_map(|c| c.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() != ErrorKind::NotFound)
}

/// Nothing is there, not even a link.
pub(crate) fn is_missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

fn in_use(dir: &Path) -> String {
    format!(
        "Something is using {}. Close it and try again",
        dir.display()
    )
}

/// The add-on in `dir` is running: Windows lets nobody open a program that is
/// for writing (error 32, `ERROR_SHARING_VIOLATION`; tried on Windows 11, for
/// appending it does). Nothing is written here.
fn runs(dir: &Path) -> bool {
    let program = read_manifest(dir).map(|m| dir.join(m.program));
    program.is_ok_and(|p| {
        let open = File::options().write(true).open(p);
        open.is_err_and(|e| e.raw_os_error() == Some(32))
    })
}

pub(crate) fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Everything under `dir` but its folders: the name with `/`, where it is, and
/// what it is. A link counts as a file: nothing goes through it.
fn files_of(dir: &Path) -> Result<Vec<(String, PathBuf, Metadata)>> {
    let mut out = Vec::new();
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, above)) = todo.pop() {
        for e in fs::read_dir(&dir)? {
            let path = e?.path();
            let name = above.clone() + &name_of(&path);
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() && !points_elsewhere(&meta) {
                todo.push((path, name + "/"));
            } else {
                out.push((name, path, meta));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// Bytes of the files under `dir`, but not of its marker.
fn size_of(dir: &Path) -> u64 {
    let files = files_of(dir).unwrap_or_default().into_iter();
    files
        .filter(|(name, _, meta)| name != MARK && meta.is_file())
        .map(|(_, _, meta)| meta.len())
        .sum()
}

/// Delete a file, a folder with all that is in it, or a link itself, never
/// what is behind one.
pub(crate) fn delete_any(path: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        // (To Windows a junction is a folder, a linked file isn't.)
        fs::remove_file(path).or_else(|_| fs::remove_dir(path))
    }
}

/// Delete a folder; the file named `last` goes when all the rest is gone.
pub(crate) fn delete_all(dir: &Path, last: &str) -> Result<()> {
    let mut held = None;
    for e in fs::read_dir(dir)? {
        let path = e?.path();
        if name_of(&path) != last {
            held = delete_any(&path).err().or(held);
        }
    }
    if let Some(e) = held {
        return Err(e).with_context(|| format!("Something is using files in {}", dir.display()));
    }
    if !is_missing(&dir.join(last)) {
        fs::remove_file(dir.join(last))?;
    }
    Ok(fs::remove_dir(dir)?)
}

impl Addons {
    /// `root` is made when something is installed. `local` is `addons_dir`:
    /// a folder of add-on folders, or one add-on's own folder.
    pub fn new(root: PathBuf, local: Option<PathBuf>) -> Addons {
        Addons { root, local }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn dir(&self, key: &Key) -> PathBuf {
        self.root.join(key.as_str())
    }

    fn work(&self, key: &Key) -> PathBuf {
        self.root.join(".work").join(key.as_str())
    }

    /// The add-on's own files that stay when it is removed.
    pub fn data_dir(&self, key: &Key) -> PathBuf {
        self.root.join(".data").join(key.as_str())
    }

    /// Where the looks the player saved are, `<kind>\<id>.json`. No link is
    /// on the way there.
    pub(crate) fn own_presets(&self, key: &Key) -> Result<PathBuf> {
        let dir = self.data_dir(key).join("presets");
        self.own(&dir)?;
        Ok(dir)
    }

    /// The add-on's own files that can be made again.
    pub fn cache_dir(&self, key: &Key) -> PathBuf {
        self.root.join(".cache").join(key.as_str())
    }

    /// Where removed and replaced add-ons are until the player empties it.
    pub fn trash_dir(&self) -> PathBuf {
        self.root.join(".trash")
    }

    fn state_file(&self, key: &Key) -> PathBuf {
        self.root.join(".state").join(format!("{key}.json"))
    }

    /// `path`, which is under the root, can be worked on: no folder on the
    /// way to it, nor itself, is a link or a junction. The root itself may
    /// be one; that is the player's own arrangement.
    fn own(&self, path: &Path) -> Result<()> {
        let mut at = self.root.clone();
        for part in path.strip_prefix(&self.root)?.components() {
            at.push(part);
            match fs::symlink_metadata(&at) {
                Ok(m) => ensure!(
                    !points_elsewhere(&m),
                    "{} is a link, so Sightline leaves it alone. Move it away first.",
                    at.display()
                ),
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e).with_context(|| format!("reading {}", at.display())),
            }
        }
        Ok(())
    }

    /// Make a folder under the root.
    pub(crate) fn make(&self, dir: &Path) -> Result<()> {
        self.own(dir)?;
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))
    }

    /// Make a folder that Sightline may delete whole later. It must be a new
    /// one, which nobody else has something in.
    fn make_marked(&self, dir: &Path, mark: &Mark) -> Result<()> {
        self.make(dir.parent().context("no folder")?)?;
        fs::create_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
        let done = write_new(&dir.join(MARK), &serde_json::to_vec(mark)?);
        if done.is_err() {
            let _ = fs::remove_file(dir.join(MARK));
            let _ = fs::remove_dir(dir);
        }
        done
    }

    /// Whose folder `dir` is, if Sightline made it for `what`.
    fn made(&self, what: What, dir: &Path) -> Result<Key> {
        self.own(dir)?;
        let mark =
            read_small(&dir.join(MARK), 4096).and_then(|b| Ok(serde_json::from_slice::<Mark>(&b)?));
        match mark {
            Ok(m) if m == Mark::of(what, &m.key, dir) => Ok(m.key),
            Err(e) if for_now(&e) => Err(e).context(in_use(dir)),
            _ => bail!(
                "{} hasn't got Sightline's marker, {MARK}, so Sightline leaves it alone",
                dir.display()
            ),
        }
    }

    /// Sightline made `dir` for `what` of this add-on.
    fn made_for(&self, what: What, key: &Key, dir: &Path) -> Result<()> {
        let whose = self.made(what, dir)?;
        ensure!(whose == *key, "{} is another add-on's", dir.display());
        Ok(())
    }

    /// Delete a folder that Sightline made, with all that is in it. The only
    /// place that deletes a folder with something in it, but for a cache that
    /// is already in the trash ([`Addons::drop_cache`]).
    fn delete(&self, what: What, key: &Key, dir: &Path) -> Result<()> {
        self.made_for(what, key, dir)?;
        let addon = dir.join(ADDON);
        if what == What::Trash && !is_missing(&addon) {
            // Its record says which of its files are its own; without it a
            // second try couldn't tell.
            self.own(&addon)?;
            delete_all(&addon, RECORD)?;
        }
        own_looks::delete_files(what, dir)?;
        delete_all(dir, MARK)
    }

    /// Delete an add-on's folder in `.work` or `.data` if it is empty, never a
    /// link. Its lock is held. `.work` and the like stay: they are everyone's,
    /// and another Sightline may be about to use one.
    fn remove_empty(&self, dir: &Path) {
        if self.own(dir).is_ok() {
            let _ = fs::remove_dir(dir);
        }
    }

    /// The add-on's cache folder, made if there is none. One that Sightline
    /// didn't make isn't used.
    pub(crate) fn make_cache(&self, key: &Key) -> Result<PathBuf> {
        let dir = self.cache_dir(key);
        self.own(&dir)?;
        if is_missing(&dir) {
            // With its marker from the first moment on.
            let new = dir.with_file_name(unique(".new"));
            self.make_marked(&new, &Mark::of(What::Cache, key, &dir))?;
            rename(&new, &dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        self.made_for(What::Cache, key, &dir)?;
        Ok(dir)
    }

    /// The cache folder is the one Sightline made for this install.
    fn check_cache(&self, key: &Key) -> Result<()> {
        let dir = self.cache_dir(key);
        read_record(key, &self.dir(key))
            .with_context(|| format!("nothing says that {} is its cache", dir.display()))?;
        self.made_for(What::Cache, key, &dir)
    }

    /// Bytes in the add-on's cache. `None`: there is none that Sightline may
    /// delete.
    pub fn cache_size(&self, key: &Key) -> Option<u64> {
        self.check_cache(key).ok()?;
        Some(size_of(&self.cache_dir(key)))
    }

    /// Delete the cache of an add-on that was just moved to `bin`. It goes
    /// there first, whole or not at all; what is still in use by then waits
    /// for Empty like the rest.
    fn drop_cache(&self, key: &Key, bin: &Path) -> Result<()> {
        let dir = self.cache_dir(key);
        self.made_for(What::Cache, key, &dir)?;
        rename(&dir, &bin.join(CACHE))
            .with_context(|| format!("something is using files in {}", dir.display()))?;
        let _ = delete_any(&bin.join(CACHE));
        Ok(())
    }

    /// The folder under `key` is an install of Sightline's: its record says
    /// so, or, when the record is damaged, there is one and Sightline
    /// remembers installing it.
    fn ours(&self, key: &Key) -> Result<()> {
        let dir = self.dir(key);
        self.own(&dir)?;
        ensure!(
            read_record(key, &dir).is_ok()
                || (dir.join(RECORD).is_file() && !self.read_state(key)?.id.is_empty()),
            "{} wasn't made by Sightline, so it is left alone. Move it away first.",
            dir.display()
        );
        Ok(())
    }

    /// The folder that is in the way of installing `key`: it has the name,
    /// but isn't Sightline's.
    pub fn in_the_way(&self, key: &Key) -> Option<PathBuf> {
        let dir = self.dir(key);
        (!key.is_local() && !is_missing(&dir) && self.ours(key).is_err()).then_some(dir)
    }

    /// Tells one install from the next under the same key: what a question or
    /// a switch on the page was about. The hash of its record.
    pub fn stamp(&self, key: &Key) -> Option<String> {
        let dir = self.dir(key);
        self.own(&dir).ok()?;
        Some(sha256(&record_bytes(&dir).ok()?))
    }

    /// `stamp`, if there is one, is of the install that is there now.
    pub fn same_install(&self, key: &Key, stamp: Option<&str>) -> Result<()> {
        ensure!(
            stamp.is_none() || key.is_local() || self.stamp(key).as_deref() == stamp,
            "The add-on was changed by another Sightline just now. Look again before you go on."
        );
        Ok(())
    }

    fn lock_file(&self, name: &str) -> Result<File> {
        let dir = self.root.join(".locks");
        self.make(&dir)?;
        let file = dir.join(name);
        self.own(&file)?;
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(file)
            .context("opening the add-on's lock")
    }

    fn lock(&self, key: &Key) -> Result<Held> {
        self.wait_for(
            key.as_str(),
            MOMENT,
            "This add-on is being changed, here or in another Sightline. Try again when that is done.",
        )
    }

    fn wait_for(&self, name: &str, time: Duration, busy: &str) -> Result<Held> {
        let file = self.lock_file(name)?;
        let until = Instant::now() + time;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Held(file)),
                Err(TryLockError::WouldBlock) => ensure!(Instant::now() < until, "{busy}"),
                Err(TryLockError::Error(e)) => return Err(e).context("locking the add-on"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Held while the add-on's setup runs. No key has an `@`.
    pub(crate) fn setup_turn(&self, key: &Key) -> Result<Held> {
        self.wait_for(
            &format!("{key}@setup"),
            WAIT,
            "The add-on is being set up right now. Try again when that is done.",
        )
    }

    /// Held by every run of its program that renders, by as many as there
    /// are. Until they are done nothing takes its files away.
    pub(crate) fn run_turn(&self, key: &Key) -> Result<Held> {
        let file = self.lock_file(&format!("{key}@run"))?;
        let until = Instant::now() + WAIT;
        while let Err(e) = file.try_lock_shared() {
            match e {
                TryLockError::WouldBlock => ensure!(
                    Instant::now() < until,
                    "This add-on is being updated or removed. Try again when that is done."
                ),
                TryLockError::Error(e) => return Err(e).context("locking the add-on"),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Held(file))
    }

    /// No run is at work, and none starts while this is held.
    fn no_run(&self, key: &Key) -> Result<Held> {
        self.wait_for(
            &format!("{key}@run"),
            Duration::ZERO,
            "It is rendering, here or in another Sightline. Try again when that is done.",
        )
    }

    /// The short lock.
    pub(crate) fn brief(&self, key: &Key) -> Result<Held> {
        self.wait_for(
            &format!("{key}@"),
            WAIT,
            "This add-on is busy, here or in another Sightline. Try again.",
        )
    }

    /// Delete what installs that were cut short left behind. Run once at the
    /// start. What another Sightline is working on is left alone.
    pub fn sweep(&self) {
        let work = self.root.join(".work");
        if self.own(&work).is_err() {
            return;
        }
        for e in fs::read_dir(&work).into_iter().flatten().flatten() {
            let Some(key) = e.file_name().to_str().and_then(Key::from_folder) else {
                continue;
            };
            if self.own(&e.path()).is_err() {
                continue;
            }
            let Ok(_held) = self.lock(&key) else { continue };
            // A shared render has a folder here, and no lock but this.
            let Ok(_no_run) = self.no_run(&key) else {
                continue;
            };
            for part in fs::read_dir(e.path()).into_iter().flatten().flatten() {
                // Only with the marker; if it can't now, the next start does.
                let _ = self.delete(What::Part, &key, &part.path());
            }
            self.remove_empty(&e.path());
        }
    }

    /// A new folder for one step of a shared render ([`crate::share`]), which
    /// is deleted when this is dropped, or at the next start.
    pub(crate) fn scratch(&self, key: &Key) -> Result<Scratch> {
        let turn = self.run_turn(key)?;
        let part = self.work(key).join(unique("part"));
        self.make_marked(&part, &Mark::of(What::Part, key, &part))?;
        Ok(Scratch {
            addons: self.clone(),
            key: key.clone(),
            part,
            _turn: turn,
        })
    }

    /// Move what is installed to the trash, all of it in one rename. An error
    /// means that nothing has changed. Call it with the short lock.
    fn discard(&self, key: &Key) -> Result<PathBuf> {
        self.ours(key)?;
        let dir = self.dir(key);
        let bin = self.new_bin(key)?;
        if let Err(e) = rename(&dir, &bin.join(ADDON)) {
            let _ = self.delete(What::Trash, key, &bin);
            return Err(e).context(in_use(&dir));
        }
        Ok(bin)
    }

    /// A new entry of the trash.
    fn new_bin(&self, key: &Key) -> Result<PathBuf> {
        let name = format!("{key}-{}", &random_id()?[..12]);
        let bin = self.trash_dir().join(name);
        self.make_marked(&bin, &Mark::of(What::Trash, key, &bin))?;
        Ok(bin)
    }

    /// Undo [`Addons::discard`].
    fn restore(&self, key: &Key, bin: &Path) -> Result<()> {
        let addon = bin.join(ADDON);
        rename(&addon, &self.dir(key)).with_context(|| {
            let at = addon.display();
            format!("The version you had is in {at}, and couldn't be put back")
        })?;
        let _ = self.delete(What::Trash, key, bin);
        Ok(())
    }

    /// The entries of the trash: what Sightline moved there itself.
    fn bins(&self) -> Vec<(Key, PathBuf)> {
        let all = fs::read_dir(self.trash_dir()).into_iter().flatten();
        let mut out: Vec<_> = all
            .flatten()
            .filter_map(|e| Some((self.made(What::Trash, &e.path()).ok()?, e.path())))
            // More than the marker.
            .filter(|(_, dir)| fs::read_dir(dir).is_ok_and(|d| d.count() > 1))
            .collect();
        out.sort();
        out
    }

    /// The player's looks in the trash. Reads their lists only.
    pub fn removed_looks(&self) -> Vec<Trashed> {
        let look = |(key, bin): (Key, PathBuf)| {
            self.made_for(What::Trash, &key, &bin).ok()?;
            self.look_at_look(&key, &bin).ok()?.filter(|t| t.look)
        };
        self.bins().into_iter().filter_map(look).collect()
    }

    /// Bytes in the trash.
    pub fn trash_size(&self) -> u64 {
        self.bins().iter().map(|(_, dir)| size_of(dir)).sum()
    }

    /// What Empty would delete. Reads all of it, to name the files that aren't
    /// as they were installed.
    pub fn trash(&self) -> Result<Vec<Trashed>> {
        let look = |(key, dir): (Key, PathBuf)| self.look(&key, &dir);
        self.bins().into_iter().map(look).collect()
    }

    fn look(&self, key: &Key, bin: &Path) -> Result<Trashed> {
        self.made_for(What::Trash, key, bin)?;
        if let Some(t) = self.look_at_look(key, bin)? {
            return Ok(t);
        }
        let record = read_record(key, &bin.join(ADDON)).ok();
        let (mut bytes, mut changed) = (0, Vec::new());
        for (name, path, meta) in files_of(bin)? {
            let file = meta.is_file() && !points_elsewhere(&meta);
            bytes += if file { meta.len() } else { 0 };
            let (top, inside) = name.split_once('/').unwrap_or(("", &name));
            let as_installed = |r: &Record| {
                let sum = r.files.get(inside).filter(|s| file && s.size == meta.len());
                inside == RECORD
                    || sum.is_some_and(|s| hash_file(&path).is_ok_and(|h| h.1 == s.sha256))
            };
            let known = match top {
                CACHE => true,
                ADDON => record.as_ref().is_some_and(as_installed),
                _ => name == MARK,
            };
            if !known {
                changed.push(name);
            }
        }
        Ok(Trashed {
            key: key.clone(),
            name: record.map_or_else(|| key.to_string(), |r| format!("{} {}", r.name, r.version)),
            dir: bin.to_path_buf(),
            bytes,
            changed,
            look: false,
        })
    }

    /// Delete these entries of the trash for good, each only if it is still
    /// as it was shown.
    pub fn empty(&self, shown: &[Trashed]) -> Result<()> {
        let one = |t: &Trashed| {
            let _now = self.brief(&t.key)?;
            ensure!(
                self.look(&t.key, &t.dir)? == *t,
                "It has changed since you were asked, so it wasn't deleted. Look again"
            );
            ensure!(
                !runs(&t.dir.join(ADDON)),
                "It is still running. Restart the app that uses it, then press Empty again"
            );
            self.delete(What::Trash, &t.key, &t.dir)
        };
        let not: Vec<_> = shown
            .iter()
            .filter_map(|t| Some(format!("{}: {:#}.", t.name, one(t).err()?)))
            .collect();
        ensure!(not.is_empty(), "{}", not.join(" "));
        Ok(())
    }

    /// Everything that is installed, checked file by file, then the local
    /// copies.
    pub fn scan(&self) -> Vec<Found> {
        let keys = self.installed_keys().unwrap_or_default();
        let mut out: Vec<Found> = keys
            .into_iter()
            .map(|key| Found {
                installed: self.check(&key),
                state: self.state(&key),
                key,
            })
            .collect();
        for dir in self.local_dirs() {
            if let Ok(i) = read_local(&dir)
                && !out.iter().any(|f| f.key == i.key)
            {
                out.push(Found {
                    state: self.state(&i.key),
                    key: i.key.clone(),
                    installed: Ok(i),
                });
            }
        }
        out
    }

    fn installed_keys(&self) -> Result<Vec<Key>> {
        let all = match fs::read_dir(&self.root) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            all => all.with_context(|| format!("reading {}", self.root.display()))?,
        };
        let mut keys: Vec<Key> = all
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| Key::from_folder(e.file_name().to_str()?))
            .filter(|k| !k.is_local() && self.ours(k).is_ok())
            .collect();
        keys.sort();
        Ok(keys)
    }

    /// What tells whether [`Addons::scan`] would find something else than
    /// before, without reading the add-ons' files: which installs are there,
    /// and which are on.
    pub fn marks(&self) -> Result<Vec<(Key, Option<String>, bool)>> {
        let keys = self.keys()?.into_iter();
        Ok(keys
            .map(|k| (k.clone(), self.stamp(&k), self.state(&k).on))
            .collect())
    }

    /// Everything that is there, unchecked.
    pub(crate) fn keys(&self) -> Result<Vec<Key>> {
        let mut keys = self.installed_keys()?;
        let ids = self.local_dirs().into_iter();
        keys.extend(ids.filter_map(|d| Key::local(&read_manifest(&d).ok()?.id).ok()));
        Ok(keys)
    }

    /// Where the add-on's program is, if its manifest can be read.
    pub(crate) fn program_path(&self, key: &Key) -> Option<PathBuf> {
        let dirs = if key.is_local() {
            self.local_dirs()
        } else {
            vec![self.dir(key)]
        };
        dirs.into_iter().find_map(|d| {
            let m = read_manifest(&d).ok()?;
            let it = !key.is_local() || Key::local(&m.id).ok()? == *key;
            (it && m.has("live")).then(|| d.join(&m.program))
        })
    }

    /// Which install is there and what the player chose for it, without a
    /// look at its files. Nobody can install, update or remove it while the
    /// answer is held.
    pub(crate) fn look_live(&self, key: &Key) -> Look {
        if key.is_local() {
            return Look::There {
                held: None,
                stamp: String::new(),
                chosen: self.state(key),
            };
        }
        if is_missing(&self.dir(key)) {
            return Look::Gone;
        }
        let Ok(held) = self.wait_for(key.as_str(), LOOK, "busy") else {
            return Look::Busy;
        };
        let read = || {
            self.own(&self.dir(key))?;
            let bytes = record_bytes(&self.dir(key))?;
            parse_record(key, &bytes)?;
            self.read_state(key)?;
            anyhow::Ok(sha256(&bytes))
        };
        match read() {
            Ok(stamp) => Look::There {
                held: Some(held),
                stamp,
                chosen: self.state(key),
            },
            Err(e) if for_now(&e) => Look::Busy,
            Err(_) => Look::Gone,
        }
    }

    /// A program that started at or before this isn't from the install with
    /// this stamp. Set when it was put in place. Without one (a crash right
    /// then), or with one in the future (somebody changed the clock), it is
    /// set to now, once. `None`: somebody is busy with it just now. Call it
    /// with the add-on's lock, for which others wait only [`MOMENT`].
    pub(crate) fn since(&self, key: &Key, stamp: &str) -> Result<Option<SystemTime>> {
        let valid = |s: &States| {
            let ms = s.chosen.get(stamp)?.since?;
            at_millis(ms).filter(|_| ms <= millis_now())
        };
        if let Some(t) = valid(&self.read_state(key)?) {
            return Ok(Some(t));
        }
        let Ok(_now) = self.wait_for(&format!("{key}@"), LOOK, "busy") else {
            return Ok(None);
        };
        self.same_install(key, Some(stamp))?;
        let mut state = self.read_state(key)?;
        if let Some(t) = valid(&state) {
            return Ok(Some(t));
        }
        let ms = millis_now();
        let chosen = state.chosen.get_mut(stamp);
        chosen.context("it isn't switched on any more")?.since = Some(ms);
        self.write_state(key, &state)?;
        at_millis(ms).context("the clock can't be right").map(Some)
    }

    /// The program of a stopped version of this add-on, which was replaced or
    /// removed, is still running. What can't be told counts as running. (Only
    /// for turning somebody away, so an entry of the trash is known by its
    /// name here.)
    pub(crate) fn withdrawn_runs(&self, key: &Key, list: &Catalog) -> bool {
        let bins: Vec<PathBuf> = match fs::read_dir(self.trash_dir())
            .and_then(|all| all.map(|e| Ok(e?.path())).collect())
        {
            Ok(all) => all,
            Err(e) => return e.kind() != ErrorKind::NotFound,
        };
        let whose = |bin: &PathBuf| {
            let name = name_of(bin);
            let id = name.strip_prefix(key.as_str());
            let id = id.and_then(|r| r.strip_prefix('-'));
            id.is_some_and(|id| id.len() == 12 && !id.contains('-'))
        };
        bins.into_iter().filter(whose).any(|bin| {
            let addon = bin.join(ADDON);
            let mut files: Vec<PathBuf> = match read_record(key, &addon) {
                Ok(r) => {
                    let repo = Repo::from_key(key);
                    if list.stopped(&r.id, repo.as_ref(), r.version).is_none() {
                        return false;
                    }
                    r.files.keys().map(|f| addon.join(f)).collect()
                }
                Err(_) if is_missing(&addon) => return false,
                // Nothing says which version it was.
                Err(_) => match files_of(&addon) {
                    Ok(all) => all.into_iter().map(|(_, path, _)| path).collect(),
                    Err(_) => return true,
                },
            };
            files.retain(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")));
            files.iter().any(|f| {
                let open = File::options().write(true).open(f);
                open.is_err_and(|e| e.kind() != ErrorKind::NotFound)
            })
        })
    }

    fn local_dirs(&self) -> Vec<PathBuf> {
        let Some(local) = &self.local else {
            return Vec::new();
        };
        if local.join(manifest::FILE).is_file() {
            return vec![local.clone()];
        }
        let mut dirs: Vec<_> = fs::read_dir(local)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join(manifest::FILE).is_file())
            .collect();
        dirs.sort();
        dirs
    }

    /// Folders in `addons_dir` that can't be used, and why.
    pub fn bad_local(&self) -> Vec<(String, String)> {
        let bad = |d: PathBuf| Some((name_of(&d), format!("{:#}", read_local(&d).err()?)));
        self.local_dirs().into_iter().filter_map(bad).collect()
    }

    /// The add-on under `key`, if every file is as it was installed and none
    /// was added. Reads them all, so not for every frame.
    pub fn check(&self, key: &Key) -> Result<Installed, Problem> {
        if key.is_local() {
            let find = |d: &PathBuf| read_local(d).ok().filter(|i| i.key == *key);
            return self
                .local_dirs()
                .iter()
                .find_map(find)
                .ok_or(Problem::Missing);
        }
        if self.ours(key).is_err() {
            return Err(Problem::Missing);
        }
        self.check_dir(key, &self.dir(key))
    }

    fn check_dir(&self, key: &Key, dir: &Path) -> Result<Installed, Problem> {
        if is_missing(dir) {
            return Err(Problem::Missing);
        }
        // The stamp is of the very bytes that are gone by.
        let bytes = record_bytes(dir);
        let stamp = bytes.as_deref().map(sha256).unwrap_or_default();
        let record = bytes.and_then(|b| parse_record(key, &b));
        let known = record.as_ref().ok().cloned();
        let id = known.as_ref().map(|r| r.id.clone()).or_else(|| {
            let id = self.read_state(key).unwrap_or_default().id;
            Some(id).filter(|id| !id.is_empty())
        });
        let version = known.as_ref().map(|r| r.version).or_else(|| {
            let m = read_manifest(dir).ok()?;
            (Some(&m.id) == id.as_ref()).then_some(m.version)
        });
        record
            .and_then(|r| check_files(dir, r, stamp.clone()))
            .map_err(|e| Problem::Changed {
                id,
                name: known
                    .as_ref()
                    .map_or_else(|| key.to_string(), |r| r.name.clone()),
                version,
                origin: Box::new(match (known, Repo::from_key(key)) {
                    (Some(r), _) => r.origin,
                    (None, Some(repo)) => Origin::Github(repo),
                    (None, None) => Origin::List,
                }),
                why: format!("{e:#}"),
                for_now: for_now(&e),
                stamp,
            })
    }

    /// What was allowed was allowed to the add-on that is there, not to
    /// whatever its repository holds next.
    fn same_add_on(&self, key: &Key, m: &Manifest) -> Result<()> {
        let dir = self.dir(key);
        if is_missing(&dir) {
            return Ok(());
        }
        let (id, name) = match read_record(key, &dir) {
            Ok(r) => (r.id, r.name),
            Err(e) if for_now(&e) => return Err(e).context(in_use(&dir)),
            // The switches still tell which it was.
            Err(_) => (self.read_state(key)?.id, "that one".into()),
        };
        ensure!(
            id == m.id,
            "This is another add-on ({}) than the one you have from there. Remove {name} first.",
            m.name
        );
        Ok(())
    }

    /// A linked add-on is only ever replaced from the repository it came
    /// from. `number`: GitHub's, of the one that is at its address now.
    pub fn same_repository(&self, key: &Key, number: Option<u64>) -> Result<()> {
        let dir = self.dir(key);
        let Some(repo) = Repo::from_key(key).filter(|_| !is_missing(&dir)) else {
            return Ok(());
        };
        let known = match read_record(key, &dir) {
            Ok(r) => r.repository,
            Err(e) if for_now(&e) => return Err(e).context(in_use(&dir)),
            Err(_) => self.read_state(key)?.repository,
        };
        ensure!(
            known.is_some() && known == number,
            "{repo} on GitHub isn't the repository this add-on came from, or nobody can tell \
             any more, so nothing was changed. If you trust what is there now, remove the add-on \
             and add it again."
        );
        Ok(())
    }

    /// Under which stamp the switches of the install that is there are.
    fn switches(&self, key: &Key) -> Option<String> {
        if key.is_local() {
            Some(String::new())
        } else {
            self.stamp(key)
        }
    }

    pub fn state(&self, key: &Key) -> State {
        let s = self.read_state(key).unwrap_or_default();
        let c = self.switches(key).and_then(|k| s.chosen.get(&k).cloned());
        let c = c.unwrap_or_default();
        State {
            on: c.on,
            allowed: c.allowed,
            registered: s.registered,
        }
    }

    /// What it said it has in other places, or an error if that can't be
    /// read.
    pub(crate) fn registered(&self, key: &Key) -> Result<Vec<Registered>> {
        Ok(self.read_state(key)?.registered)
    }

    /// What is saved, or an error if there is a file that isn't Sightline's,
    /// or can't be read right now.
    fn read_state(&self, key: &Key) -> Result<States> {
        let file = self.state_file(key);
        self.own(&file)?;
        if is_missing(&file) {
            return Ok(States::default());
        }
        let bytes = read_small(&file, 1024 * 1024)
            .context("Something is using the add-on's switches. Try again")?;
        let state = serde_json::from_slice::<States>(&bytes).ok();
        state.filter(|s| s.format == STATE_FORMAT).with_context(|| {
            format!(
                "{} is damaged or isn't Sightline's, so it is left alone. Move it away first",
                file.display()
            )
        })
    }

    /// After [`Addons::read_state`]: only over nothing or Sightline's own.
    fn write_state(&self, key: &Key, state: &States) -> Result<()> {
        let file = self.state_file(key);
        self.make(&self.root.join(".state"))?;
        self.own(&file)?;
        write_whole(&file, &serde_json::to_vec_pretty(state)?)
    }

    /// Delete a removed add-on's switches. Should it fail, they are of a stamp
    /// that no other install will have.
    pub(crate) fn forget(&self, key: &Key) {
        if self.read_state(key).is_ok() {
            let _ = fs::remove_file(self.state_file(key));
        }
    }

    /// Change an installed add-on's state. The only way to: it reads and
    /// writes under the short lock, so two Sightlines never undo each
    /// other's switches. `stamp`: only if that install is still there.
    pub fn change_state(
        &self,
        key: &Key,
        stamp: Option<&str>,
        change: impl FnOnce(&mut State),
    ) -> Result<()> {
        let _now = self.brief(key)?;
        self.same_install(key, stamp)?;
        let at = self.switches(key);
        let at = at.context("That add-on isn't installed any more.")?;
        let before = self.read_state(key)?;
        let mut state = self.state(key);
        change(&mut state);
        let chosen = Chosen {
            on: state.on,
            allowed: state.allowed,
            since: before.chosen.get(&at).and_then(|c| c.since),
        };
        let after = States {
            format: STATE_FORMAT.into(),
            id: before.id.clone(),
            repository: before.repository,
            registered: state.registered,
            // Those of earlier installs are of no use any more.
            chosen: [(at, chosen)].into(),
        };
        if after != before {
            self.write_state(key, &after)?;
        }
        Ok(())
    }

    /// Bytes in the add-on's folder.
    pub fn footprint(&self, key: &Key) -> u64 {
        size_of(&self.dir(key))
    }

    /// Get a package, check it and unpack it beside the others. Nothing of
    /// it runs and nothing that is installed changes until
    /// [`Staged::commit`].
    pub fn stage(
        &self,
        package: &Package,
        catalog: &Catalog,
        sockets: &Sockets,
        web: &dyn Web,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Staged> {
        let key = package.key.clone();
        let held = self.lock(&key)?;
        let there = self.dir(&key);
        if !is_missing(&there) {
            self.ours(&key)?;
        }
        // Not only after a long download.
        self.read_state(&key)?;
        self.same_repository(&key, package.repository)?;
        let part = self.work(&key).join(unique("part"));
        self.make_marked(&part, &Mark::of(What::Part, &key, &part))?;
        // From here on `Staged`'s drop cleans up.
        let mut staged = Staged {
            manifest: placeholder(),
            addons: self.clone(),
            key,
            repository: package.repository,
            part: part.clone(),
            _held: held,
        };
        let content = part.join("content");
        self.make(&content)?;
        let zip = part.join("package.zip");
        let pin = (package.size, package.sha256.as_str());
        fetch::fetch(&package.place, web, pin, &zip, cancel, progress)?;
        let files = unpack(&zip, &content, cancel).context("The add-on wasn't installed")?;

        ensure!(
            !files.keys().any(|f| f.eq_ignore_ascii_case(RECORD)),
            "the package has a file named {RECORD}, which is Sightline's"
        );
        let m = read_manifest(&content)?;
        parts_exist(&m, &content)?;
        package.matches(&m)?;
        may_install(catalog, &package.key, &m)?;
        self.same_add_on(&package.key, &m)?;
        match sockets.fits(&m) {
            Fit::Fits => {}
            Fit::AddonTooOld => {
                bail!("It was made for an older Sightline. Its publisher has to update it.")
            }
            Fit::SightlineTooOld => bail!("It needs a newer Sightline."),
        }

        let mut sums = BTreeMap::new();
        for f in files.keys() {
            if cancel.load(Ordering::Relaxed) {
                bail!(CANCELLED);
            }
            let (size, sha256) = hash_file(&content.join(f))?;
            sums.insert(f.clone(), Sum { size, sha256 });
        }
        let record = Record {
            format: RECORD_FORMAT.into(),
            record: 1,
            install: random_id()?,
            key: package.key.clone(),
            origin: package.origin.clone(),
            repository: package.repository,
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version,
            asks: m.asks().to_vec(),
            package_sha256: package.sha256.clone(),
            cache: cache_path(&package.key),
            installed: unix_now(),
            files: sums,
        };
        write_new(&content.join(RECORD), &serde_json::to_vec_pretty(&record)?)?;
        staged.manifest = m;
        Ok(staged)
    }

    /// Remove an add-on: move it to the trash. `undo` runs its `setup undo`
    /// first, and why that couldn't be done is in the result if something is
    /// left; leave it out for one that was stopped. Its program is only ever
    /// run if its files are unchanged. `cache`: its cache is deleted. `stamp`:
    /// only if that install is still there.
    pub fn remove(
        &self,
        key: &Key,
        undo: Option<&Rules>,
        cache: bool,
        stamp: Option<&str>,
    ) -> Result<Removed> {
        ensure!(!key.is_local(), "A local copy isn't Sightline's to delete.");
        let _held = self.lock(key)?;
        let _turn = self.setup_turn(key)?;
        let _no_run = self.no_run(key)?;
        ensure!(
            !is_missing(&self.dir(key)),
            "That add-on isn't installed any more."
        );
        self.ours(key)?;
        self.same_install(key, stamp)?;
        let mut left = self.registered(key)?;
        let (mut undone, mut undo_failed) = ("", None);
        let found = undo.map(|rules| (rules, self.check(key)));
        if let Some((rules, Ok(i))) = &found
            && i.manifest.has("setup")
        {
            // There and back: if it can't be moved now, nothing in other
            // programs is taken out either.
            {
                let _now = self.brief(key)?;
                self.restore(key, &self.discard(key)?)?;
            }
            // Whether it worked or not, what is left is what it said last.
            undo_failed = setup::undo(self, i, rules).err().map(|e| format!("{e:#}"));
            let now = self.state(key).registered;
            if undo_failed.is_none() {
                undone =
                    "It isn't removed, but what it had set up in other apps is already taken out";
            } else if now != left {
                undone = "It isn't removed, but part of what it had set up in other apps is \
                          already taken out";
            }
            left = now;
        } else if let Some((rules, found)) = &found
            && !left.is_empty()
        {
            // Passed over, which the player has to hear.
            undo_failed = setup::stuck(found, rules).map(|why| why.to_string());
        }
        let _now = self.brief(key)?;
        // While the record that names it is there.
        let its_cache = (!is_missing(&self.cache_dir(key))).then(|| self.check_cache(key));
        let bin = self.discard(key).map_err(|e| match undone {
            "" => e,
            undone => e.context(undone),
        })?;
        self.forget(key);
        let cache_stays = match its_cache {
            Some(Ok(())) if cache => self.drop_cache(key, &bin).err(),
            Some(Err(e)) => Some(e),
            _ => None,
        };
        let mut kept = vec![self.data_dir(key)];
        self.remove_empty(&kept[0]);
        if cache_stays.is_none() && size_of(&self.cache_dir(key)) > 0 {
            kept.push(self.cache_dir(key));
        }
        kept.retain(|d| self.own(d).is_ok() && !is_missing(d));
        Ok(Removed {
            left,
            undo_failed,
            kept,
            cache_stays: cache_stays.map(|e| format!("{e:#}")),
            trash: self.look(key, &bin).ok(),
        })
    }
}

impl Package {
    /// The manifest inside is the one that was promised.
    fn matches(&self, m: &Manifest) -> Result<()> {
        ensure!(
            m.version == self.version,
            "The package holds version {}, not {}, so it wasn't used.",
            m.version,
            self.version
        );
        if let Some((e, r)) = &self.listed {
            let asks = |a: &[String]| a.iter().cloned().collect::<BTreeSet<_>>();
            let same = m.id == e.id
                && m.name == e.name
                && m.publisher == e.publisher
                && m.uses == r.uses
                && asks(m.asks()) == asks(&r.asks)
                && m.needs == r.needs;
            ensure!(
                same,
                "The package doesn't match the list, so it wasn't used."
            );
        }
        Ok(())
    }
}

impl Staged {
    pub fn key(&self) -> &Key {
        &self.key
    }

    /// The folder with its files, until it is put in place.
    pub(crate) fn content(&self) -> PathBuf {
        self.part.join("content")
    }

    /// Put it in place, and what was there in the trash. If that fails, what
    /// was installed before is still there; a crash between the two moves
    /// leaves it whole in the trash and nothing installed.
    ///
    /// Nothing the add-on asks for is allowed by an install: it starts by
    /// only looking, and an update keeps
    /// what the player had switched on, if the new version still asks for it.
    ///
    /// `catalog`: the list as it is now. It may have been a while.
    pub fn commit(self, catalog: &Catalog) -> Result<Done> {
        let (a, key) = (&self.addons, &self.key);
        let (dir, new) = (a.dir(key), self.part.join("content"));
        may_install(catalog, key, &self.manifest)?;
        let _turn = a.setup_turn(key)?;
        let _no_run = a.no_run(key)?;
        let _now = a.brief(key)?;
        // Before anything moves.
        a.made_for(What::Part, key, &self.part)?;
        let i = a.check_dir(key, &new).map_err(|p| {
            let why = match p {
                Problem::Changed { why, .. } => why,
                Problem::Missing => "it is gone".into(),
            };
            anyhow!(
                "The add-on changed before it was installed ({why}). Is a virus scanner at work?"
            )
        })?;
        let before = a.read_state(key)?;
        let mut chosen = Chosen {
            on: true,
            ..Chosen::default()
        };
        let had = !is_missing(&dir);
        if had {
            // Looked at when it was staged; that may be a while ago.
            a.ours(key)?;
            a.same_add_on(key, &self.manifest)?;
            a.same_repository(key, self.repository)?;
            let bytes = record_bytes(&dir).with_context(|| in_use(&dir))?;
            match parse_record(key, &bytes) {
                Ok(r) => {
                    let old = before.chosen.get(&sha256(&bytes)).cloned();
                    chosen = old.unwrap_or_default();
                    let asks = self.manifest.asks();
                    let both = |x: &String| r.asks.contains(x) && asks.contains(x);
                    chosen.allowed.retain(both);
                    chosen.since = None;
                }
                // Nothing says what the switches were for, only that it was
                // off.
                Err(_) => chosen.on = before.chosen.values().all(|c| c.on),
            }
        }
        let mut after = States {
            format: STATE_FORMAT.into(),
            id: self.manifest.id.clone(),
            repository: self.repository,
            registered: before.registered.clone(),
            chosen: [(i.stamp.clone(), chosen)].into(),
        };

        let bin = had.then(|| a.discard(key)).transpose()?;
        let placed = a
            .write_state(key, &after)
            .and_then(|()| rename(&new, &dir).context("The add-on couldn't be put in its place"));
        if let Err(e) = placed {
            if before == States::default() {
                a.forget(key);
            } else {
                let _ = a.write_state(key, &before);
            }
            return Err(match bin.map(|b| a.restore(key, &b)) {
                Some(Err(back)) => e.context(format!("{back:#}")),
                _ => e,
            });
        }
        // Only now: until the folder was there, the old program could still
        // be started. If this can't be saved, `Addons::since` does it later.
        for c in after.chosen.values_mut() {
            c.since = Some(millis_now());
        }
        let _ = a.write_state(key, &after);
        Ok(Done {
            installed: Installed { dir, ..i },
            old_still_runs: bin.as_ref().is_some_and(|b| runs(&b.join(ADDON))),
            trash: bin.and_then(|b| a.look(key, &b).ok()),
        })
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = self.addons.delete(What::Part, &self.key, &self.part);
        self.addons.remove_empty(&self.addons.work(&self.key));
    }
}

/// The list has nothing against installing `m` under `key`.
fn may_install(catalog: &Catalog, key: &Key, m: &Manifest) -> Result<()> {
    let repo = Repo::from_key(key);
    if let Some(reason) = catalog.stopped(&m.id, repo.as_ref(), m.version) {
        bail!("This version was stopped: {reason}");
    }
    if repo.is_some()
        && let Some(e) = catalog.claims(m)
    {
        bail!(
            "It calls itself {}, which is another add-on's name, so it can't be added.",
            e.name
        );
    }
    Ok(())
}

/// See [`Addons::scratch`].
#[derive(Debug)]
pub(crate) struct Scratch {
    addons: Addons,
    key: Key,
    part: PathBuf,
    /// As long as it is held no other Sightline clears the folder away.
    /// After `part`'s removal in `drop`.
    _turn: Held,
}

impl Scratch {
    /// A new, empty folder in it.
    pub fn folder(&self, name: &str) -> Result<PathBuf> {
        let dir = self.part.join(name);
        fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.addons.delete(What::Part, &self.key, &self.part);
    }
}

/// Stands in until the real one is read.
fn placeholder() -> Manifest {
    Manifest {
        format: String::new(),
        manifest: 0,
        id: String::new(),
        name: String::new(),
        publisher: String::new(),
        version: Version([0; 3]),
        about: String::new(),
        program: String::new(),
        uses: BTreeMap::new(),
        live: None,
        renderer: None,
        share: None,
        needs: Vec::new(),
    }
}

/// The files the manifest names are there.
fn parts_exist(m: &Manifest, dir: &Path) -> Result<()> {
    ensure!(
        dir.join(&m.program).is_file(),
        "the package lacks its program, {}",
        m.program
    );
    if let Some(r) = &m.renderer {
        ensure!(
            dir.join(&r.settings).is_file(),
            "the package lacks {}",
            r.settings
        );
        if let Some(p) = &r.presets {
            ensure!(dir.join(p).is_dir(), "the package lacks {p}");
        }
    }
    Ok(())
}

fn read_local(dir: &Path) -> Result<Installed> {
    let m = read_manifest(dir)?;
    parts_exist(&m, dir)?;
    let (program_size, program_sha256) = hash_file(&dir.join(&m.program))?;
    Ok(Installed {
        key: Key::local(&m.id)?,
        origin: Origin::Local,
        stamp: String::new(),
        size: 0,
        program_sha256,
        program_size,
        dir: std::path::absolute(dir)?,
        manifest: m,
    })
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    Manifest::parse(&read_small(&dir.join(manifest::FILE), manifest::MAX_BYTES)?)
}

fn record_bytes(dir: &Path) -> Result<Vec<u8>> {
    ensure!(
        !points_elsewhere(&fs::symlink_metadata(dir)?),
        "its folder is a link"
    );
    read_small(&dir.join(RECORD), MAX_RECORD)
}

fn read_record(key: &Key, dir: &Path) -> Result<Record> {
    parse_record(key, &record_bytes(dir)?)
}

fn parse_record(key: &Key, bytes: &[u8]) -> Result<Record> {
    let r: Record = serde_json::from_slice(bytes).with_context(|| format!("reading {RECORD}"))?;
    let place = match &r.origin {
        Origin::List => Key::listed(&r.id)?,
        Origin::Github(repo) => Key::github(repo),
        Origin::Local => bail!("{RECORD} is another folder's"),
    };
    ensure!(
        r.format == RECORD_FORMAT
            && r.record == 1
            && r.key == *key
            && place == *key
            && r.cache == cache_path(key),
        "{RECORD} is another folder's"
    );
    Ok(r)
}

fn check_files(dir: &Path, r: Record, stamp: String) -> Result<Installed> {
    let mut found = walk(dir)?.files;
    found.remove(RECORD);
    for f in found.keys() {
        ensure!(r.files.contains_key(f), "{f} was added");
    }
    for (f, sum) in &r.files {
        let size = found.get(f).with_context(|| format!("{f} is missing"))?;
        ensure!(
            *size == sum.size && hash_file(&dir.join(f))?.1 == sum.sha256,
            "{f} was changed"
        );
    }
    let m = read_manifest(dir)?;
    ensure!(
        m.id == r.id && m.version == r.version,
        "{RECORD} is another add-on's"
    );
    let program = r.files.get(&m.program).context("its program is missing")?;
    Ok(Installed {
        key: r.key,
        dir: dir.to_path_buf(),
        origin: r.origin,
        stamp,
        size: r.files.values().map(|s| s.size).sum(),
        program_sha256: program.sha256.clone(),
        program_size: program.size,
        manifest: m,
    })
}
