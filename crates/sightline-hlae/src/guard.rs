//! Game settings a render must not leave changed (research §13).
//!
//! CS2 saves some settings when it quits, so a render can outlive itself:
//!
//! - `cs2_video.txt` keeps the render window's size and windowed mode
//!   (observed after the Phase 3 renders).
//! - `cs2_machine_convars.vcfg` keeps cvars such as `spec_show_xray`, and
//!   `cs2_user_convars_0_slot0.vcfg` the user's own, such as the crosshair
//!   (research §23.1). The render script puts back every cvar it changed
//!   before CS2 quits, and says so with a `restored` marker. If CS2 closed
//!   before that (a crash, or the user closed it), these files are put back
//!   instead.
//!
//! All three live in every Steam account's `userdata\<account>\730\local\cfg\`.
//! [`SettingsGuard::snapshot`] copies them before the launch;
//! [`SettingsGuard::restore`] writes back the ones that changed, through a
//! temporary file and a rename, only after CS2 has exited.
//!
//! **Kept on disk** (owner, 2026-12-06: "We should always make a priority
//! to preserve the user's previous settings"). A Play in CS2 session can
//! stay open for hours, so a Sightline that crashes or is killed in that
//! time would lose a snapshot held only in memory. [`SettingsGuard::persist`]
//! writes the copies and a [`GuardRecord`] to a folder
//! ([`default_pending_dir`]) before CS2 starts; [`clear_pending`] removes it
//! once the files are back. On its next start Sightline finds a left-over
//! folder and puts the files back with [`recover_pending`]: at once if CS2
//! isn't running, else once the CS2 it started has exited. A file changed
//! later than Sightline last saw its own CS2 running (plus
//! [`RECOVER_SLACK_SECS`]) was probably written by a CS2 the user started
//! since, so it is left alone and its copy kept (research §27.5), and so is
//! every changed file once another CS2 was seen running
//! ([`GuardRecord::other_cs2`], research §27.11).
//!
//! A snapshot that hasn't been put back is never replaced: every launch
//! (render, Play in CS2, body capture) calls [`recover_then_persist`]
//! (recover, snapshot, persist), and `persist` refuses a folder that still
//! holds a record.
//!
//! **One at a time** (batch 6, 2026-12-21). The app's start-up waiter
//! ([`wait_tick`]) puts a left-over snapshot back once the CS2 that was
//! running at start has closed. [`RECOVERY_LOCK`] is held around its every
//! step and around every launch's recover-snapshot-persist, and the waiter
//! acts only while the record is still the one it started with (its
//! `created` stamp), so it never touches a later session's snapshot.
//!
//! **One Sightline at a time.** That no CS2 runs doesn't mean the copy is
//! left over: another Sightline may have made it a moment ago, with HLAE
//! still starting CS2, or be about to put it back. So whoever makes a copy
//! holds a [`Lease`] on the folder from before the copy until it is done
//! with it ([`KeptSettings`]), and nobody else puts back, changes, removes
//! or replaces it meanwhile: a launch is refused, a waiter waits
//! ([`Waited::Busy`]). Windows frees the lease of a Sightline that dies, and
//! then the copy really is left over. A Sightline before this rule (0.1.9
//! and older) doesn't know the lease.

use std::fs::{self, File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

pub const VIDEO: &str = "cs2_video.txt";
pub const MACHINE_CONVARS: &str = "cs2_machine_convars.vcfg";
pub const USER_CONVARS: &str = "cs2_user_convars_0_slot0.vcfg";

/// Copies of the files above, as they were before a render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsGuard {
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl SettingsGuard {
    /// Copy every account's settings files under `steam_dir`. A file that
    /// isn't there is left out; one that is but can't be read is an error,
    /// so CS2 isn't started without a copy of everything it may change.
    pub fn snapshot(steam_dir: &Path) -> Result<Self> {
        let mut files = Vec::new();
        let userdata = steam_dir.join("userdata");
        let Some(accounts) =
            there(fs::read_dir(&userdata)).with_context(|| folder_refused(&userdata))?
        else {
            return Ok(Self { files });
        };
        let mut dirs = Vec::new();
        for a in accounts {
            dirs.push(a.with_context(|| folder_refused(&userdata))?.path());
        }
        dirs.sort();
        for account in dirs {
            for name in [VIDEO, MACHINE_CONVARS, USER_CONVARS] {
                let p = account.join("730").join("local").join("cfg").join(name);
                if let Some(bytes) =
                    read_settled(&p).with_context(|| match closed_folder(&account) {
                        Some(folder) => folder_refused(&folder),
                        None => file_refused(&p),
                    })?
                {
                    files.push((p, bytes));
                }
            }
        }
        Ok(Self { files })
    }

    /// How many files were copied.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Write back the files that changed. The machine and user convars only
    /// when `convars` is true (the script didn't put its cvars back itself).
    /// Returns the files written. Call only once CS2 has exited.
    pub fn restore(&self, convars: bool) -> Result<Vec<PathBuf>> {
        let mut written = Vec::new();
        for (path, before) in &self.files {
            if !convars && is_convars(path) {
                continue;
            }
            if fs::read(path).ok().as_deref() == Some(before.as_slice()) {
                continue;
            }
            let tmp = path.with_extension("sightline-tmp");
            fs::write(&tmp, before).with_context(|| format!("writing {}", tmp.display()))?;
            fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
            written.push(path.clone());
        }
        Ok(written)
    }

    /// Write the copies and a record to `dir` (made if missing), the record
    /// last through a rename, so a record on disk always has its copies.
    ///
    /// Refused while `dir` holds a record: that snapshot hasn't been put back
    /// yet, and replacing it would lose the user's settings for good. Call
    /// [`recover_before_launch`] first. A folder without a record (a snapshot
    /// that was never finished) is replaced.
    pub fn persist(&self, dir: &Path, what: &str, cs2_pid: Option<u32>) -> Result<()> {
        if dir.join(RECORD).is_file() {
            bail!(
                "an earlier copy of CS2's settings in {} hasn't been put back yet; \
                 close CS2, then try again",
                dir.display()
            );
        }
        if dir.exists() {
            fs::remove_dir_all(dir).with_context(|| format!("clearing {}", dir.display()))?;
        }
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        for (i, (_, bytes)) in self.files.iter().enumerate() {
            let p = dir.join(format!("{i}.bak"));
            fs::write(&p, bytes).with_context(|| format!("writing {}", p.display()))?;
        }
        let now = unix_now();
        let record = GuardRecord {
            version: 1,
            what: what.to_string(),
            files: self.files.iter().map(|(p, _)| p.clone()).collect(),
            created: now,
            seen: now,
            cs2_pid,
            other_cs2: false,
            convars_are_back: false,
        };
        record.write(dir)
    }

    /// The copies in `dir` and their record, if a record is there.
    pub fn load_pending(dir: &Path) -> Result<Option<(Self, GuardRecord)>> {
        let file = dir.join(RECORD);
        if !file.is_file() {
            return Ok(None);
        }
        let text =
            fs::read_to_string(&file).with_context(|| format!("reading {}", file.display()))?;
        let record: GuardRecord =
            serde_json::from_str(&text).with_context(|| format!("reading {}", file.display()))?;
        let mut files = Vec::new();
        for (i, path) in record.files.iter().enumerate() {
            let p = dir.join(format!("{i}.bak"));
            let bytes = fs::read(&p).with_context(|| format!("reading {}", p.display()))?;
            files.push((path.clone(), bytes));
        }
        Ok(Some((Self { files }, record)))
    }
}

fn is_convars(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n == MACHINE_CONVARS || n == USER_CONVARS)
}

/// `None` when there is nothing at that path.
fn there<T>(r: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The outermost of an account's folders that is there but can't be opened,
/// if that is why its settings can't be read.
fn closed_folder(account: &Path) -> Option<PathBuf> {
    ["", "730", "730/local", "730/local/cfg"]
        .iter()
        .map(|d| account.join(d).components().collect::<PathBuf>())
        .find(|d| there(fs::read_dir(d)).is_err())
}

/// Why CS2 wasn't started: a folder under Steam's `userdata`. The reason
/// Windows gives follows.
fn folder_refused(folder: &Path) -> String {
    format!(
        "Sightline copies every Steam account's CS2 settings before it starts CS2, and couldn't \
         open the folder {}. So CS2 wasn't started. Check that you can open that folder in File \
         Explorer, then try again",
        folder.display()
    )
}

/// As [`folder_refused`], for one settings file.
fn file_refused(file: &Path) -> String {
    format!(
        "Sightline copies every Steam account's CS2 settings before it starts CS2, and couldn't \
         read {}. So CS2 wasn't started. Close programs that may be using that file, then try \
         again",
        file.display()
    )
}

/// The file's bytes, `None` if it isn't there. Tried three times: Steam's
/// cloud sync can hold a file for a moment.
fn read_settled(p: &Path) -> std::io::Result<Option<Vec<u8>>> {
    for _ in 0..2 {
        if let Ok(v) = there(fs::read(p)) {
            return Ok(v);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    there(fs::read(p))
}

/// The record beside a persisted snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardRecord {
    pub version: u32,
    /// "render", "preview" or "capture", for the log and the notice.
    pub what: String,
    /// The settings files, in the order of the copies `0.bak`, `1.bak`, …
    pub files: Vec<PathBuf>,
    /// Unix seconds when the snapshot was taken.
    pub created: u64,
    /// Unix seconds when Sightline last saw its CS2 running.
    pub seen: u64,
    /// The process id of the CS2 Sightline started, once known.
    pub cs2_pid: Option<u32>,
    /// A CS2 that isn't Sightline's ran too, so nobody can tell which of
    /// them changed the files: they are asked about, never written over.
    #[serde(default)]
    pub other_cs2: bool,
    /// The recording script has put its own settings back, so what the two
    /// convars files hold now is right and only the video file goes back.
    #[serde(default)]
    pub convars_are_back: bool,
}

impl GuardRecord {
    fn write(&self, dir: &Path) -> Result<()> {
        let tmp = dir.join(format!("{RECORD}.tmp"));
        let text = serde_json::to_string_pretty(self).expect("GuardRecord serialises");
        fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, dir.join(RECORD))
            .with_context(|| format!("replacing {}", dir.join(RECORD).display()))
    }
}

/// The record's file name in a pending folder.
pub const RECORD: &str = "guard.json";

/// How long after Sightline last saw its CS2 a settings file may still have
/// been written by that CS2 (it writes them as it quits; closing took 4.3 s
/// in the 2026-12-06 probe, and the record is refreshed every few seconds).
pub const RECOVER_SLACK_SECS: u64 = 120;

/// The right to look after the copy in a pending folder, one Sightline at a
/// time (see the module docs): an open lock on the empty file `<folder>.lock`
/// beside it. Windows ends it with the process, however that ends. The file
/// is never removed: a new one of that name would be another lock.
#[derive(Debug)]
struct Lease {
    _file: File,
}

impl Lease {
    /// `None` while another holds it.
    fn try_take(dir: &Path) -> Result<Option<Self>> {
        let mut name = dir.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let path = dir.with_file_name(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let mut options = File::options();
        options.write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ | FILE_SHARE_WRITE: nobody can delete it while
            // it is held, and so take a second one.
            options.share_mode(0x1 | 0x2);
        }
        let file = options
            .open(&path)
            .with_context(|| format!("opening {}", path.display()))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => {
                Err(e).with_context(|| format!("locking {}", path.display()))
            }
        }
    }

    /// Before a launch: refused if another Sightline still holds it after
    /// [`LEASE_WAIT`]. A waiter's look holds it only for a moment.
    fn take(dir: &Path) -> Result<Self> {
        let began = Instant::now();
        loop {
            if let Some(lease) = Self::try_take(dir)? {
                return Ok(lease);
            }
            if began.elapsed() >= LEASE_WAIT {
                bail!(
                    "Another Sightline window is using CS2 or putting its settings back; wait \
                     until it has finished, or close CS2 there, then try again"
                );
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// How long a launch waits for another Sightline's look at the copy.
const LEASE_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });

/// The player's settings with their copy on disk, for one CS2 session. While
/// this lives no other Sightline touches that copy, so drop it as soon as
/// the files are back, or once a waiter (or the next start) is to put them
/// back.
#[derive(Debug)]
pub struct KeptSettings {
    guard: SettingsGuard,
    _lease: Lease,
}

impl std::ops::Deref for KeptSettings {
    type Target = SettingsGuard;
    fn deref(&self) -> &SettingsGuard {
        &self.guard
    }
}

/// `%LOCALAPPDATA%\Sightline\guard`, else the temp folder's `Sightline\guard`.
pub fn default_pending_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Sightline")
        .join("guard")
}

/// Note that Sightline saw its CS2 running just now (and, once known, its
/// process id). For the copy's own session ([`KeptSettings`]) and
/// [`wait_tick`] only, like [`note_other_cs2`] and [`clear_pending`].
pub fn touch_pending(dir: &Path, cs2_pid: Option<u32>) -> Result<()> {
    let Some((_, mut record)) = SettingsGuard::load_pending(dir)? else {
        return Ok(());
    };
    record.seen = unix_now();
    if cs2_pid.is_some() {
        record.cs2_pid = cs2_pid;
    }
    record.write(dir)
}

/// Note that a CS2 which isn't Sightline's runs ([`GuardRecord::other_cs2`]).
pub fn note_other_cs2(dir: &Path) -> Result<()> {
    match SettingsGuard::load_pending(dir)? {
        Some((_, mut record)) if !record.other_cs2 => {
            record.other_cs2 = true;
            record.write(dir)
        }
        _ => Ok(()),
    }
}

/// Note that only the video file has to go back
/// ([`GuardRecord::convars_are_back`]), for whoever puts the files back if
/// the session itself can't.
pub fn note_convars_back(dir: &Path) -> Result<()> {
    let Some((_, mut record)) = SettingsGuard::load_pending(dir)? else {
        return Ok(());
    };
    record.convars_are_back = true;
    record.write(dir)
}

/// Remove a persisted snapshot once its files are back (or were never
/// changed). The record goes first: without it, whatever a failure leaves is
/// no snapshot, and the next one replaces it.
pub fn clear_pending(dir: &Path) -> Result<()> {
    let record = dir.join(RECORD);
    if record.exists() {
        fs::remove_file(&record).with_context(|| format!("removing {}", record.display()))?;
    }
    if dir.exists() {
        fs::remove_dir_all(dir).with_context(|| format!("removing {}", dir.display()))?;
    }
    Ok(())
}

/// What [`recover_pending`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    pub what: String,
    /// When the copy was made (unix seconds).
    pub created: u64,
    /// Files put back.
    pub restored: Vec<PathBuf>,
    /// Files changed after Sightline's CS2 was last seen, or while another
    /// CS2 ran too: left alone.
    pub kept: Vec<PathBuf>,
    /// Where their copies were moved (`guard-kept-<created>` beside the
    /// pending folder), so the next start doesn't ask again.
    pub kept_dir: Option<PathBuf>,
}

/// Put back a snapshot a previous Sightline left on disk. Call only while no
/// CS2 runs. Files unchanged since the snapshot are skipped; a file changed
/// after `record.seen + RECOVER_SLACK_SECS` is left alone (see the module
/// docs). A missing file is written back (its folder made if needed); a file
/// that can't be read for another reason is an error, and the folder and
/// its record stay for the next try. The folder is removed, or, if a file was left alone, renamed to
/// [`Recovery::kept_dir`]. `None` if there was nothing pending.
pub fn recover_pending(dir: &Path) -> Result<Option<Recovery>> {
    let Some((guard, record)) = SettingsGuard::load_pending(dir)? else {
        return Ok(None);
    };
    recover_loaded(dir, &guard, &record).map(Some)
}

/// [`recover_pending`] with the snapshot and record already read from `dir`.
fn recover_loaded(dir: &Path, guard: &SettingsGuard, record: &GuardRecord) -> Result<Recovery> {
    let limit = record.seen.saturating_add(RECOVER_SLACK_SECS);
    let mut out = Recovery {
        what: record.what.clone(),
        created: record.created,
        ..Recovery::default()
    };
    for (path, before) in &guard.files {
        if record.convars_are_back && is_convars(path) {
            continue;
        }
        match fs::read(path) {
            Ok(now) if now == *before => continue,
            Ok(_) => {
                let modified = fs::metadata(path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                if record.other_cs2 || modified > limit {
                    out.kept.push(path.clone());
                    continue;
                }
            }
            // Gone: written back like a changed file.
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
            }
            // Can't tell: the copy and its record stay for the next try.
            Err(e) => {
                return Err(e).with_context(|| {
                    format!(
                        "reading {}; the copy stays in {} for the next try",
                        path.display(),
                        dir.display()
                    )
                });
            }
        }
        let tmp = path.with_extension("sightline-tmp");
        fs::write(&tmp, before).with_context(|| format!("writing {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        out.restored.push(path.clone());
    }
    if out.kept.is_empty() {
        // Without its record, what is left of the copy is none.
        if let Err(e) = clear_pending(dir)
            && dir.join(RECORD).exists()
        {
            return Err(e);
        }
    } else {
        // Never over another: a second Sightline may just have moved it.
        let kept = (1u32..)
            .map(|n| match n {
                1 => dir.with_file_name(format!("guard-kept-{}", record.created)),
                n => dir.with_file_name(format!("guard-kept-{}-{n}", record.created)),
            })
            .find(|p| !p.exists())
            .expect("a free name");
        fs::rename(dir, &kept).with_context(|| format!("moving {}", dir.display()))?;
        out.kept_dir = Some(kept);
    }
    Ok(out)
}

/// The player chose the settings from before the session, for files that
/// [`recover_pending`] had left as they were ([`Recovery::kept_dir`]). What
/// is replaced is copied into the same folder first, as `<n>.now.bak`, so
/// neither version is lost. Only `files` ([`Recovery::kept`]). Refused while
/// a CS2 runs, or while `pending` holds a later session's copy. Returns the
/// files put back.
pub fn put_kept_back(
    kept: &Path,
    files: &[PathBuf],
    pending: &Path,
    cs2_running: impl FnOnce() -> bool,
) -> Result<Vec<PathBuf>> {
    let _one = recovery_lock();
    let lease = Lease::try_take(pending)?;
    if lease.is_none() || cs2_running() || pending.join(RECORD).is_file() {
        bail!("CS2 is in use; close it first");
    }
    let (guard, _) = SettingsGuard::load_pending(kept)?
        .with_context(|| format!("the copies in {} are gone", kept.display()))?;
    let mut out = Vec::new();
    for (i, (path, before)) in guard.files.iter().enumerate() {
        if !files.contains(path) {
            continue;
        }
        let now = there(fs::read(path)).with_context(|| format!("reading {}", path.display()))?;
        match now {
            Some(now) if now == *before => continue,
            Some(now) => {
                // Never over an earlier try's.
                let p = (1u32..)
                    .map(|n| match n {
                        1 => kept.join(format!("{i}.now.bak")),
                        n => kept.join(format!("{i}.now-{n}.bak")),
                    })
                    .find(|p| !p.exists())
                    .expect("a free name");
                fs::write(&p, now).with_context(|| format!("writing {}", p.display()))?;
            }
            None => {}
        }
        write_back(path, before)?;
        out.push(path.clone());
    }
    Ok(out)
}

/// Write `bytes` to `path` through a temporary file and a rename.
fn write_back(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    let tmp = path.with_extension("sightline-tmp");
    fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// Before starting CS2: put back a snapshot an earlier session left
/// ([`recover_pending`]), refusing if a CS2 runs (or Sightline can't tell),
/// since that CS2 may still write the files as it quits. Every launch calls
/// this before [`SettingsGuard::persist`].
pub fn recover_before_launch(dir: &Path) -> Result<Option<Recovery>> {
    let _one = recovery_lock();
    let _lease = Lease::take(dir)?;
    recover_if_closed(dir, crate::launch::cs2_running())
}

/// Held around every recover-then-persist and every step of the start-up
/// waiter ([`wait_tick`]), so they never interleave within one Sightline.
/// Between Sightlines the [`Lease`] does that.
pub static RECOVERY_LOCK: Mutex<()> = Mutex::new(());

/// [`RECOVERY_LOCK`], also after a panic elsewhere held it.
pub fn recovery_lock() -> MutexGuard<'static, ()> {
    RECOVERY_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Before starting CS2, under [`RECOVERY_LOCK`]: put back what an earlier
/// session left ([`recover_before_launch`]'s rule: refused while a CS2
/// runs), then snapshot the settings in `steam_dir` and persist the copy to
/// `dir` as `what`. `told` gets what was done with the earlier copy, also
/// when the launch is refused after it. Refused while another Sightline has
/// its copy there. Keep what is returned until CS2 has closed.
pub fn recover_then_persist(
    dir: &Path,
    steam_dir: &Path,
    what: &str,
    told: impl FnOnce(Option<Recovery>),
) -> Result<KeptSettings> {
    let running = crate::launch::cs2_running;
    recover_then_persist_if(dir, steam_dir, what, running, told)
}

/// [`recover_then_persist`], for a caller that looks itself whether a CS2
/// runs (or can't tell). `running` is asked only once the [`Lease`] is held.
pub(crate) fn recover_then_persist_if(
    dir: &Path,
    steam_dir: &Path,
    what: &str,
    running: impl FnOnce() -> bool,
    told: impl FnOnce(Option<Recovery>),
) -> Result<KeptSettings> {
    let _one = recovery_lock();
    recover_and_persist_if_closed(dir, steam_dir, what, running, told)
}

/// The `created` stamp of the last copy made here for a launch.
static OWN_COPY: Mutex<Option<u64>> = Mutex::new(None);

/// The stamp of the copy in `dir`, if this Sightline made it: another
/// Sightline looks after its own. One that can't be read just now may be
/// this one's, and counts as it.
pub fn own_pending(dir: &Path) -> Option<u64> {
    let own = *OWN_COPY.lock().unwrap_or_else(PoisonError::into_inner);
    own.filter(|_| pending_stamp(dir).map_or(true, |there| there == own))
}

/// [`recover_then_persist`] without [`RECOVERY_LOCK`], told whether a CS2
/// runs. For it and the tests only.
pub fn recover_and_persist_if_closed(
    dir: &Path,
    steam_dir: &Path,
    what: &str,
    cs2_running: impl FnOnce() -> bool,
    told: impl FnOnce(Option<Recovery>),
) -> Result<KeptSettings> {
    // Looked at only with the lease: another Sightline may just have started
    // a CS2.
    let lease = Lease::take(dir)?;
    told(recover_if_closed(dir, cs2_running())?);
    let guard = SettingsGuard::snapshot(steam_dir)?;
    guard
        .persist(dir, what, None)
        .context("keeping a copy of CS2's settings")?;
    *OWN_COPY.lock().unwrap_or_else(PoisonError::into_inner) = pending_stamp(dir)?;
    Ok(KeptSettings {
        guard,
        _lease: lease,
    })
}

/// What the start-up waiter does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitStep {
    /// The record went or is another session's: leave everything alone.
    Stop,
    /// The record's own CS2 still runs: note it was seen, so what it writes
    /// as it quits counts as Sightline's and is put back, not kept.
    Touch,
    /// A CS2 that may not be the record's runs, or Sightline can't tell:
    /// wait without touching.
    Wait,
    /// No CS2 runs: put the snapshot back.
    Recover,
}

/// The waiter's choice. `started` is the record's `created` stamp when the
/// waiter began; `record` the one on disk now; `cs2` the running CS2s'
/// process ids (`Err`: can't tell, which counts as running). A record
/// without a process id is never touched: any CS2 that runs may not be its
/// own, so the waiter waits until none runs.
pub fn wait_step(started: u64, record: Option<&GuardRecord>, cs2: Result<&[u32], ()>) -> WaitStep {
    let Some(record) = record.filter(|r| r.created == started) else {
        return WaitStep::Stop;
    };
    match cs2 {
        Err(()) => WaitStep::Wait,
        Ok([]) => WaitStep::Recover,
        Ok(pids) if record.cs2_pid.is_some_and(|p| pids.contains(&p)) => WaitStep::Touch,
        Ok(_) => WaitStep::Wait,
    }
}

/// What one [`wait_tick`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Waited {
    Stopped,
    Touched,
    Waiting,
    /// Whether a CS2 runs can't be told: as if one did, but don't say so.
    CantTell,
    /// Another Sightline looks after the copy: nothing was done. Should it
    /// die, a later look finds the copy free.
    Busy,
    /// Touching the record failed (why): the waiter goes on, and tries again
    /// next time.
    TouchFailed(String),
    /// The snapshot was put back.
    Recovered(Recovery),
}

/// One step of the start-up waiter, under [`RECOVERY_LOCK`] and the
/// [`Lease`]: re-read the record in `dir` and act on [`wait_step`]. `cs2`
/// gives the running CS2s' process ids (`launch::cs2_pids`), asked only once
/// both are held.
/// The record is read once, so what is put back is the snapshot whose stamp
/// was checked. An `Err` (a record that can't be read, or files that can't
/// be put back) leaves the snapshot for the next look, launch or start.
pub fn wait_tick(
    dir: &Path,
    started: u64,
    cs2: impl FnOnce() -> Result<Vec<u32>>,
) -> Result<Waited> {
    let _one = recovery_lock();
    let Some(_lease) = Lease::try_take(dir)? else {
        // Its record may be half replaced just now: can't read is "busy".
        return Ok(match pending_stamp(dir) {
            Ok(s) if s != Some(started) => Waited::Stopped,
            _ => Waited::Busy,
        });
    };
    let pending = SettingsGuard::load_pending(dir)?;
    let cs2 = cs2();
    let cs2 = cs2.as_deref().map_err(|_| ());
    // One beside the record's own, or after it. Without a noted id nobody
    // can tell whose it is.
    if let (Some((_, r)), Ok(pids)) = (&pending, cs2)
        && r.created == started
        && !r.other_cs2
        && pids.iter().any(|p| r.cs2_pid != Some(*p))
    {
        note_other_cs2(dir)?;
    }
    Ok(
        match wait_step(started, pending.as_ref().map(|(_, r)| r), cs2) {
            WaitStep::Stop => Waited::Stopped,
            WaitStep::Wait if cs2.is_err() => Waited::CantTell,
            WaitStep::Wait => Waited::Waiting,
            WaitStep::Touch => match touch_pending(dir, None) {
                Ok(()) => Waited::Touched,
                Err(e) => Waited::TouchFailed(format!("{e:#}")),
            },
            WaitStep::Recover => {
                let (guard, record) = pending.as_ref().expect("Recover only with a record");
                Waited::Recovered(
                    recover_loaded(dir, guard, record)
                        .context("putting back CS2's settings from an earlier session")?,
                )
            }
        },
    )
}

/// The `created` stamp of the snapshot pending in `dir`, if any: where the
/// start-up waiter begins.
pub fn pending_stamp(dir: &Path) -> Result<Option<u64>> {
    Ok(SettingsGuard::load_pending(dir)?.map(|(_, r)| r.created))
}

fn recover_if_closed(dir: &Path, cs2_running: bool) -> Result<Option<Recovery>> {
    if cs2_running {
        bail!("CS2 is already running; close it first so HLAE can start it");
    }
    recover_pending(dir).context("putting back CS2's settings from an earlier session")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    /// A copy that can't be deleted right now (a virus scanner reads it)
    /// must not block the next launch.
    #[cfg(windows)]
    #[test]
    fn a_snapshot_removed_only_in_part_is_no_snapshot() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = crate::test_dir::TestDir::new("guard-part");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        let guard = SettingsGuard::snapshot(&root.join("steam")).unwrap();
        let dir = root.join("guard");
        guard.persist(&dir, "render", None).unwrap();
        // Shared for reading only, so it can't be deleted.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join("0.bak"))
            .unwrap();
        assert!(clear_pending(&dir).is_err());
        assert!(dir.join("0.bak").exists());
        assert!(SettingsGuard::load_pending(&dir).unwrap().is_none());
        drop(held);
        guard.persist(&dir, "render", None).unwrap();
        assert!(SettingsGuard::load_pending(&dir).unwrap().is_some());
        clear_pending(&dir).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn a_persisted_snapshot_is_put_back_on_the_next_start() {
        let root = std::env::temp_dir()
            .join("sightline-tests")
            .join(format!("guard-pending-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "before video").unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "before machine").unwrap();
        fs::write(cfg.join(USER_CONVARS), "before user").unwrap();
        let pending = root.join("guard");
        let guard = SettingsGuard::snapshot(&root.join("steam")).unwrap();
        guard.persist(&pending, "preview", None).unwrap();
        touch_pending(&pending, Some(42)).unwrap();
        let (loaded, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!(loaded, guard);
        assert_eq!(record.cs2_pid, Some(42));
        assert_eq!(record.what, "preview");

        // CS2 wrote two files and Sightline died before putting them back.
        fs::write(cfg.join(VIDEO), "cs2 video").unwrap();
        fs::write(cfg.join(USER_CONVARS), "cs2 user").unwrap();
        let r = recover_pending(&pending).unwrap().unwrap();
        assert_eq!(r.restored, vec![cfg.join(VIDEO), cfg.join(USER_CONVARS)]);
        assert!(r.kept.is_empty());
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "before video");
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "before user"
        );
        assert!(!pending.exists(), "the folder goes once all is back");
        assert_eq!(recover_pending(&pending).unwrap(), None);

        // A file written long after Sightline last saw its CS2 is the user's.
        guard.persist(&pending, "render", None).unwrap();
        let (_, mut record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        record.seen = 1_000;
        record.write(&pending).unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "user's later change").unwrap();
        let r = recover_pending(&pending).unwrap().unwrap();
        assert!(r.restored.is_empty());
        assert_eq!(r.kept, vec![cfg.join(MACHINE_CONVARS)]);
        assert_eq!(
            fs::read_to_string(cfg.join(MACHINE_CONVARS)).unwrap(),
            "user's later change"
        );
        let kept = r.kept_dir.unwrap();
        assert!(kept.join(RECORD).is_file(), "the copy is kept");
        assert!(!pending.exists(), "and not offered again");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_waiter_touches_only_its_own_cs2_and_recovers_once_none_runs() {
        let rec = |created, pid| GuardRecord {
            version: 1,
            what: "preview".into(),
            files: Vec::new(),
            created,
            seen: created,
            cs2_pid: pid,
            other_cs2: false,
            convars_are_back: false,
        };
        let ours = rec(100, Some(42));
        let no_pid = rec(100, None);
        let later = rec(200, Some(42));
        let ok = |p: &'static [u32]| -> Result<&'static [u32], ()> { Ok(p) };
        // Gone, or another session's record: never touched.
        assert_eq!(wait_step(100, None, ok(&[])), WaitStep::Stop);
        assert_eq!(wait_step(100, Some(&later), ok(&[])), WaitStep::Stop);
        assert_eq!(wait_step(100, Some(&later), ok(&[42])), WaitStep::Stop);
        // Its own CS2 runs: touched, so its quit-time writes are put back.
        assert_eq!(wait_step(100, Some(&ours), ok(&[7, 42])), WaitStep::Touch);
        // Another CS2, a record without a process id, or can't tell: wait,
        // untouched.
        assert_eq!(wait_step(100, Some(&no_pid), ok(&[7])), WaitStep::Wait);
        assert_eq!(wait_step(100, Some(&ours), ok(&[7])), WaitStep::Wait);
        assert_eq!(wait_step(100, Some(&ours), Err(())), WaitStep::Wait);
        assert_eq!(wait_step(100, Some(&no_pid), Err(())), WaitStep::Wait);
        // None runs: put back.
        assert_eq!(wait_step(100, Some(&ours), ok(&[])), WaitStep::Recover);
    }

    #[test]
    fn a_record_without_a_process_id_waits_while_a_cs2_runs_then_recovers() {
        let no_pid = GuardRecord {
            version: 1,
            what: "render".into(),
            files: Vec::new(),
            created: 100,
            seen: 100,
            cs2_pid: None,
            other_cs2: false,
            convars_are_back: false,
        };
        let running: Result<&[u32], ()> = Ok(&[42]);
        assert_eq!(wait_step(100, Some(&no_pid), running), WaitStep::Wait);
        let none: Result<&[u32], ()> = Ok(&[]);
        assert_eq!(wait_step(100, Some(&no_pid), none), WaitStep::Recover);
    }

    #[test]
    fn the_waiter_never_recovers_a_later_sessions_snapshot() {
        let root = TestDir::new("guard-waiter");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "preview", Some(7))
            .unwrap();
        let started = pending_stamp(&pending).unwrap().unwrap();
        // The orphaned CS2 (its own, process 7) runs; nothing goes back yet, and it is touched.
        let (_, mut r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        r.seen = 1_000;
        r.write(&pending).unwrap();
        fs::write(cfg.join(VIDEO), "cs2 video").unwrap();
        assert_eq!(
            wait_tick(&pending, started, || Ok(vec![7])).unwrap(),
            Waited::Touched
        );
        let (_, r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert!(r.seen > 1_000, "seen moved on");
        assert!(matches!(
            wait_tick(&pending, started, || Err(anyhow::anyhow!("tasklist"))).unwrap(),
            Waited::CantTell
        ));
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "cs2 video");

        // A later session took over (its own record, another stamp): the
        // waiter stops and leaves its snapshot and the files alone.
        let (_, mut r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        r.created = started + 5;
        r.write(&pending).unwrap();
        assert_eq!(
            wait_tick(&pending, started, || Ok(Vec::new())).unwrap(),
            Waited::Stopped
        );
        assert!(pending.join(RECORD).is_file());
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "cs2 video");

        // Its own record, once no CS2 runs: put back.
        r.created = started;
        r.write(&pending).unwrap();
        let Waited::Recovered(done) = wait_tick(&pending, started, || Ok(Vec::new())).unwrap()
        else {
            panic!("recovered")
        };
        assert_eq!(done.restored, vec![cfg.join(VIDEO)]);
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "user video");
        assert!(!pending.exists());
        assert_eq!(
            wait_tick(&pending, started, || Ok(Vec::new())).unwrap(),
            Waited::Stopped
        );
    }

    #[test]
    fn recover_then_persist_puts_back_first_then_keeps_a_new_copy() {
        let root = TestDir::new("guard-then-persist");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "render", None)
            .unwrap();
        fs::write(cfg.join(VIDEO), "cs2 video").unwrap();
        // A CS2 runs (or can't tell): refused, nothing put back or replaced.
        let steam = root.join("steam");
        let untold = |_| panic!("nothing was done");
        assert!(
            recover_and_persist_if_closed(&pending, &steam, "preview", || true, untold).is_err()
        );
        let (_, r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!(r.what, "render");
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "cs2 video");
        // None runs: the old copy goes back first, then the new one is kept.
        let mut recovered = None;
        let told = |r| recovered = r;
        let guard =
            recover_and_persist_if_closed(&pending, &steam, "preview", || false, told).unwrap();
        assert_eq!(recovered.unwrap().restored, vec![cfg.join(VIDEO)]);
        assert_eq!(guard.files[0].1, b"user video");
        let (_, r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!(r.what, "preview");
    }

    #[test]
    fn a_pending_snapshot_is_never_replaced_but_recovered_first() {
        let root = TestDir::new("guard-replace");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        let pending = root.join("guard");
        let first = SettingsGuard::snapshot(&root.join("steam")).unwrap();
        first.persist(&pending, "render", None).unwrap();

        // The earlier CS2 changed the file and Sightline died. A new snapshot
        // would copy CS2's file; it must not replace the user's.
        fs::write(cfg.join(VIDEO), "cs2 video").unwrap();
        let second = SettingsGuard::snapshot(&root.join("steam")).unwrap();
        let e = second.persist(&pending, "preview", None).unwrap_err();
        assert!(e.to_string().contains("hasn't been put back"), "{e}");
        let (kept, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!((kept, record.what.as_str()), (first, "render"));

        // While a CS2 may run nothing is touched.
        assert!(recover_if_closed(&pending, true).is_err());
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "cs2 video");
        // Once none runs, the earlier snapshot goes back first.
        let r = recover_if_closed(&pending, false).unwrap().unwrap();
        assert_eq!(r.restored, vec![cfg.join(VIDEO)]);
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "user video");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "preview", None)
            .unwrap();

        // A folder without a record (never finished) is replaced.
        clear_pending(&pending).unwrap();
        fs::create_dir_all(&pending).unwrap();
        fs::write(pending.join("0.bak"), "half").unwrap();
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "capture", None)
            .unwrap();
    }

    #[test]
    fn a_missing_file_is_written_back_and_an_unreadable_one_kept_for_later() {
        let root = TestDir::new("guard-unreadable");
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        fs::write(cfg.join(USER_CONVARS), "user convars").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&steam)
            .unwrap()
            .persist(&pending, "preview", None)
            .unwrap();

        // A file that can't be read (here a folder in its place): an error,
        // and the copy and its record stay.
        fs::remove_file(cfg.join(USER_CONVARS)).unwrap();
        fs::create_dir(cfg.join(USER_CONVARS)).unwrap();
        let e = recover_pending(&pending).unwrap_err();
        assert!(format!("{e:#}").contains("stays in"), "{e:#}");
        assert!(SettingsGuard::load_pending(&pending).unwrap().is_some());

        // Missing files, even with their folder gone, are written back.
        fs::remove_dir_all(steam.join("userdata")).unwrap();
        let r = recover_pending(&pending).unwrap().unwrap();
        assert_eq!(r.restored, vec![cfg.join(VIDEO), cfg.join(USER_CONVARS)]);
        assert_eq!(fs::read_to_string(cfg.join(VIDEO)).unwrap(), "user video");
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "user convars"
        );
        assert!(!pending.exists());
    }

    #[test]
    fn a_settings_file_that_cant_be_read_refuses_the_start() {
        let root = TestDir::new("guard-refuse");
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(steam.join("userdata/a file"), "").unwrap();
        fs::write(cfg.join(VIDEO), "user video").unwrap();
        assert_eq!(SettingsGuard::snapshot(&steam).unwrap().len(), 1);
        // A folder in the file's place can't be read as a file.
        fs::create_dir(cfg.join(USER_CONVARS)).unwrap();
        let pending = root.join("guard");
        let e = recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| ())
            .unwrap_err();
        assert!(format!("{e:#}").contains(USER_CONVARS), "{e:#}");
        assert!(!pending.exists(), "and nothing is left behind");

        // An earlier copy whose files changed later is still told about.
        let guard = SettingsGuard {
            files: vec![(cfg.join(VIDEO), b"user video".to_vec())],
        };
        guard.persist(&pending, "render", None).unwrap();
        let (_, mut r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        r.seen = 1_000;
        r.write(&pending).unwrap();
        fs::write(cfg.join(VIDEO), "changed later").unwrap();
        // A folder of that name is there already: it stays.
        let taken = pending.with_file_name(format!("guard-kept-{}", r.created));
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("0.bak"), "another's").unwrap();
        let mut done = None;
        let told = |r| done = r;
        recover_and_persist_if_closed(&pending, &steam, "render", || false, told).unwrap_err();
        let kept = done.unwrap().kept_dir.unwrap();
        assert_ne!(kept, taken);
        assert_eq!(
            fs::read_to_string(kept.join("0.bak")).unwrap(),
            "user video"
        );
        assert_eq!(
            fs::read_to_string(taken.join("0.bak")).unwrap(),
            "another's"
        );
    }

    #[test]
    fn choosing_the_settings_from_before_keeps_the_later_ones_too() {
        let root = TestDir::new("guard-choice");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "video before").unwrap();
        fs::write(cfg.join(USER_CONVARS), "convars before").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "render", Some(7))
            .unwrap();
        let (_, mut r) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        r.seen = 1_000;
        r.write(&pending).unwrap();
        fs::write(cfg.join(USER_CONVARS), "convars now").unwrap();
        let kept = recover_pending(&pending)
            .unwrap()
            .unwrap()
            .kept_dir
            .unwrap();

        // Not while a CS2 runs or a session has its own copy.
        let files = [cfg.join(USER_CONVARS)];
        assert!(put_kept_back(&kept, &files, &pending, || true).is_err());
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "render", None)
            .unwrap();
        assert!(put_kept_back(&kept, &files, &pending, || false).is_err());
        clear_pending(&pending).unwrap();
        let read = |n: &str| fs::read_to_string(cfg.join(n)).unwrap();
        assert_eq!(read(USER_CONVARS), "convars now");

        let back = put_kept_back(&kept, &files, &pending, || false).unwrap();
        assert_eq!(back, vec![cfg.join(USER_CONVARS)]);
        assert_eq!(read(USER_CONVARS), "convars before");
        assert_eq!(read(VIDEO), "video before");
        assert_eq!(
            fs::read_to_string(kept.join("1.now.bak")).unwrap(),
            "convars now",
            "the other version is kept"
        );
        // Again: nothing to do, and the later version is still there.
        assert!(
            put_kept_back(&kept, &files, &pending, || false)
                .unwrap()
                .is_empty()
        );
        // Changed once more and answered again: neither earlier version goes.
        fs::write(cfg.join(USER_CONVARS), "convars later").unwrap();
        put_kept_back(&kept, &files, &pending, || false).unwrap();
        let copy = |n: &str| fs::read_to_string(kept.join(n)).unwrap();
        assert_eq!(copy("1.now.bak"), "convars now");
        assert_eq!(copy("1.now-2.bak"), "convars later");
    }

    #[test]
    fn settings_a_players_own_cs2_may_have_changed_are_never_written_over() {
        let root = TestDir::new("guard-other");
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join(VIDEO), "video before").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "render", Some(7))
            .unwrap();
        let stamp = pending_stamp(&pending).unwrap().unwrap();
        // Ours is gone and the player's own runs, then quits, all within
        // the 120 s.
        assert_eq!(
            wait_tick(&pending, stamp, || Ok(vec![8])).unwrap(),
            Waited::Waiting
        );
        fs::write(cfg.join(VIDEO), "the player's change").unwrap();
        let Waited::Recovered(r) = wait_tick(&pending, stamp, || Ok(Vec::new())).unwrap() else {
            panic!("settled")
        };
        assert_eq!(r.kept, vec![cfg.join(VIDEO)]);
        assert_eq!(
            fs::read_to_string(cfg.join(VIDEO)).unwrap(),
            "the player's change"
        );
        assert!(r.kept_dir.unwrap().join("0.bak").is_file(), "to ask about");
    }

    #[test]
    fn puts_back_only_what_changed() {
        let steam = TestDir::new("guard");
        let cfg = steam
            .join("userdata")
            .join("123")
            .join("730")
            .join("local")
            .join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(steam.join("userdata").join("456")).unwrap();
        fs::write(cfg.join(VIDEO), "setting.defaultres \"2560\"").unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "\"spec_show_xray\" \"1\"").unwrap();
        fs::write(cfg.join(USER_CONVARS), "\"cl_crosshairstyle\" \"4\"").unwrap();
        fs::write(cfg.join("cs2_user_keys_0_slot0.vcfg"), "keys").unwrap();

        let guard = SettingsGuard::snapshot(&steam).unwrap();
        assert_eq!(guard.len(), 3);
        assert!(guard.restore(true).unwrap().is_empty(), "nothing changed");

        fs::write(cfg.join(VIDEO), "setting.defaultres \"1920\"").unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "\"spec_show_xray\" \"0\"").unwrap();
        fs::write(cfg.join(USER_CONVARS), "\"cl_crosshairstyle\" \"2\"").unwrap();
        assert_eq!(guard.restore(false).unwrap(), vec![cfg.join(VIDEO)]);
        assert_eq!(
            fs::read_to_string(cfg.join(VIDEO)).unwrap(),
            "setting.defaultres \"2560\""
        );
        assert_eq!(
            fs::read_to_string(cfg.join(MACHINE_CONVARS)).unwrap(),
            "\"spec_show_xray\" \"0\"",
            "left alone: the script restored its cvars"
        );
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "\"cl_crosshairstyle\" \"2\"",
            "left alone too"
        );
        assert_eq!(
            guard.restore(true).unwrap(),
            vec![cfg.join(MACHINE_CONVARS), cfg.join(USER_CONVARS)]
        );
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "\"cl_crosshairstyle\" \"4\"",
            "the user's crosshair is back"
        );
        assert!(!cfg.join("cs2_video.sightline-tmp").exists());

        assert!(
            SettingsGuard::snapshot(&steam.join("missing"))
                .unwrap()
                .is_empty()
        );
        let _ = fs::remove_dir_all(&steam);
    }

    /// One look of another Sightline's waiter, with these CS2s running.
    fn tick(dir: &Path, stamp: u64, cs2: Vec<u32>) -> Waited {
        wait_tick(dir, stamp, || Ok(cs2)).unwrap()
    }

    /// A Steam folder with one settings file, and a pending folder.
    fn one_setting(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        fs::create_dir_all(&cfg).unwrap();
        let video = cfg.join(VIDEO);
        fs::write(&video, "user video").unwrap();
        (steam, video, root.join("guard"))
    }

    /// The script had put its own settings back, then the first try failed:
    /// a setting changed in that CS2 isn't written over by the next one.
    #[test]
    fn a_later_try_leaves_the_convars_the_script_has_put_back() {
        let root = TestDir::new("guard-convars-back");
        let (steam, video, pending) = one_setting(&root);
        let convars = video.with_file_name(MACHINE_CONVARS);
        for (noted, after) in [(false, "before"), (true, "changed in CS2")] {
            fs::write(&video, "user video").unwrap();
            fs::write(&convars, "before").unwrap();
            let guard = SettingsGuard::snapshot(&steam).unwrap();
            guard.persist(&pending, "render", None).unwrap();
            if noted {
                note_convars_back(&pending).unwrap();
            }
            fs::write(&video, "cs2 video").unwrap();
            fs::write(&convars, "changed in CS2").unwrap();
            recover_pending(&pending).unwrap();
            assert_eq!(fs::read_to_string(&video).unwrap(), "user video");
            assert_eq!(fs::read_to_string(&convars).unwrap(), after);
            assert!(!pending.exists());
        }
    }

    /// The files are back; a virus scanner still reads one of the copies.
    #[cfg(windows)]
    #[test]
    fn files_that_are_back_count_though_the_copy_cant_be_removed_whole() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = TestDir::new("guard-copy-held");
        let (steam, video, pending) = one_setting(&root);
        let guard = SettingsGuard::snapshot(&steam).unwrap();
        guard.persist(&pending, "render", None).unwrap();
        fs::write(&video, "cs2 video").unwrap();
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(pending.join("0.bak"))
            .unwrap();
        let done = recover_pending(&pending).unwrap().unwrap();
        assert_eq!(done.restored, std::slice::from_ref(&video));
        assert_eq!(fs::read_to_string(&video).unwrap(), "user video");
        assert!(SettingsGuard::load_pending(&pending).unwrap().is_none());
        drop(held);
    }

    /// The first Sightline has kept its copy and HLAE is starting: no CS2
    /// runs yet when a second Sightline opens.
    #[test]
    fn a_second_sightline_opening_leaves_the_firsts_copy_alone() {
        let root = TestDir::new("guard-second-open");
        let (steam, video, pending) = one_setting(&root);
        let first =
            recover_and_persist_if_closed(&pending, &steam, "preview", || false, |_| ()).unwrap();
        let before = SettingsGuard::load_pending(&pending).unwrap();
        let stamp = pending_stamp(&pending).unwrap().unwrap();

        let second = tick(&pending, stamp, vec![]);
        assert_eq!(SettingsGuard::load_pending(&pending).unwrap(), before);
        // The first one's CS2 is there but not noted yet: the second must
        // not take it for the player's own.
        tick(&pending, stamp, vec![7]);
        assert_eq!(SettingsGuard::load_pending(&pending).unwrap(), before);
        assert_eq!(second, Waited::Busy);

        // CS2 saved the preview's settings as it quit: the copy is there.
        fs::write(&video, "cs2 video").unwrap();
        assert_eq!(first.restore(true).unwrap(), vec![video.clone()]);
        assert_eq!(fs::read_to_string(&video).unwrap(), "user video");
    }

    /// As above, and the second Sightline starts CS2 itself.
    #[test]
    fn a_second_sightline_cant_launch_over_the_firsts_copy() {
        let root = TestDir::new("guard-second-launch");
        let (steam, _, pending) = one_setting(&root);
        let first =
            recover_and_persist_if_closed(&pending, &steam, "preview", || false, |_| ()).unwrap();
        let before = SettingsGuard::load_pending(&pending).unwrap();
        let mut told = false;
        let second =
            recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| told = true);
        assert_eq!(SettingsGuard::load_pending(&pending).unwrap(), before);
        let e = second.unwrap_err();
        assert!(format!("{e:#}").contains("Another Sightline"), "{e:#}");
        assert!(!told, "nothing was done with the first one's");
        drop(first);
    }

    /// However the first one's session ends, the next launch isn't refused.
    #[test]
    fn a_session_that_is_over_blocks_nobody() {
        let root = TestDir::new("guard-lease-ends");
        let (steam, video, pending) = one_setting(&root);
        let launch = |what: &str| {
            recover_and_persist_if_closed(&pending, &steam, what, || false, |_| ()).unwrap()
        };
        // Its files are back and the copy is gone.
        let kept = launch("preview");
        kept.restore(true).unwrap();
        clear_pending(&pending).unwrap();
        drop(kept);
        // It couldn't put them back: the next launch does.
        let kept = launch("render");
        fs::write(&video, "cs2 video").unwrap();
        drop(kept);
        let kept = launch("capture");
        assert_eq!(fs::read_to_string(&video).unwrap(), "user video");
        // Refused: another CS2 runs, or the settings can't be copied.
        drop(kept);
        let refused =
            recover_and_persist_if_closed(&pending, &steam, "render", || true, |_| panic!());
        assert!(format!("{:#}", refused.unwrap_err()).contains("already running"));
        // The copy left by "capture" goes to whoever waits for it.
        let stamp = pending_stamp(&pending).unwrap().unwrap();
        assert!(matches!(
            tick(&pending, stamp, vec![]),
            Waited::Recovered(_)
        ));
        drop(launch("render"));
    }

    /// The copy is gone or a later session's: the waiter stops, whoever
    /// holds the lease.
    #[test]
    fn a_waiter_stops_once_another_sightline_has_a_new_copy() {
        let root = TestDir::new("guard-lease-later");
        let (steam, _, pending) = one_setting(&root);
        let kept =
            recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| ()).unwrap();
        let stamp = pending_stamp(&pending).unwrap().unwrap();
        assert_eq!(tick(&pending, stamp - 1, vec![]), Waited::Stopped);
        assert_eq!(tick(&pending, stamp, vec![]), Waited::Busy);
        clear_pending(&pending).unwrap();
        assert_eq!(tick(&pending, stamp, vec![]), Waited::Stopped);
        drop(kept);
    }

    /// Not a test: the other process of
    /// `a_sightline_that_dies_leaves_its_copy_to_the_next`.
    #[test]
    #[ignore = "run by another test"]
    fn another_process_keeps_a_copy() {
        let Some(root) = std::env::var_os("SIGHTLINE_TEST_LEASE") else {
            return;
        };
        let root = PathBuf::from(root);
        let _kept = recover_and_persist_if_closed(
            &root.join("guard"),
            &root.join("steam"),
            "render",
            || false,
            |_| (),
        )
        .unwrap();
        touch_pending(&root.join("guard"), Some(7)).unwrap();
        fs::write(root.join("ready"), "").unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_sightline_that_dies_leaves_its_copy_to_the_next() {
        let root = TestDir::new("guard-two-processes");
        let (steam, video, pending) = one_setting(&root);
        let mut other = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "guard::tests::another_process_keeps_a_copy"])
            .arg("--ignored")
            .env("SIGHTLINE_TEST_LEASE", &*root)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let began = Instant::now();
        while !root.join("ready").exists() && began.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let stamp = pending_stamp(&pending);
        let alive = wait_tick(&pending, 1, || Ok(vec![]));
        let busy = stamp
            .as_ref()
            .ok()
            .copied()
            .flatten()
            .map(|s| wait_tick(&pending, s, || panic!("nothing is looked at")));
        let refused = recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| ());
        other.kill().unwrap();
        other.wait().unwrap();

        let stamp = stamp.unwrap().unwrap();
        assert_eq!(alive.unwrap(), Waited::Stopped);
        assert_eq!(busy.unwrap().unwrap(), Waited::Busy);
        refused.unwrap_err();
        // It died with its CS2 (7) open, which then saved its settings.
        // Windows may take a moment to free what a dead process held.
        let look = |cs2: &[u32]| {
            (0..50)
                .map(|_| tick(&pending, stamp, cs2.to_vec()))
                .find(|w| {
                    let free = *w != Waited::Busy;
                    if !free {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    free
                })
                .expect("the lease is free")
        };
        assert_eq!(look(&[7]), Waited::Touched);
        fs::write(&video, "cs2 video").unwrap();
        let Waited::Recovered(r) = look(&[]) else {
            panic!("put back")
        };
        assert_eq!(r.restored, vec![video.clone()]);
        assert_eq!(fs::read_to_string(&video).unwrap(), "user video");
    }

    #[test]
    fn the_players_answer_waits_while_another_sightline_has_a_copy() {
        let root = TestDir::new("guard-lease-answer");
        let (steam, _, pending) = one_setting(&root);
        let kept =
            recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| ()).unwrap();
        // Even between its record's removal and the lease's end.
        clear_pending(&pending).unwrap();
        let e = put_kept_back(&root.join("kept"), &[], &pending, || false).unwrap_err();
        assert!(format!("{e:#}").contains("in use"), "{e:#}");
        drop(kept);
        let e = put_kept_back(&root.join("kept"), &[], &pending, || false).unwrap_err();
        assert!(format!("{e:#}").contains("are gone"), "{e:#}");
    }

    /// Windows lets nobody list or read what is in `dir`, until dropped.
    #[cfg(windows)]
    struct Closed(PathBuf);

    #[cfg(windows)]
    impl Closed {
        fn new(dir: &Path) -> Self {
            let inherited = if dir.is_dir() { "(OI)(CI)" } else { "" };
            Self::icacls(dir, &["/deny", &format!("*S-1-1-0:{inherited}(RD)")]);
            Self(dir.to_path_buf())
        }

        fn icacls(dir: &Path, args: &[&str]) {
            let ok = crate::launch::quiet("icacls")
                .arg(dir)
                .args(args)
                .stdout(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "icacls {args:?}");
        }
    }

    #[cfg(windows)]
    impl Drop for Closed {
        fn drop(&mut self) {
            Self::icacls(&self.0, &["/remove:d", "*S-1-1-0"]);
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_account_folder_that_cant_be_opened_is_named() {
        let root = TestDir::new("guard-closed");
        let (steam, _, _) = one_setting(&root);
        let account = steam.join("userdata").join("1");
        let refusal = |closed: &Path| {
            let _closed = Closed::new(closed);
            format!("{:#}", SettingsGuard::snapshot(&steam).unwrap_err())
        };
        let e = refusal(&account);
        let named = format!("open the folder {}. So", account.display());
        assert!(e.contains(&named), "{e}");
        let e = refusal(&steam.join("userdata"));
        assert!(e.contains(r"steam\userdata. So"), "{e}");
        // One file in a folder that opens.
        let video = account.join("730").join("local").join("cfg").join(VIDEO);
        let _closed = Closed::new(&video);
        let e = format!("{:#}", SettingsGuard::snapshot(&steam).unwrap_err());
        assert!(e.contains(&format!("read {}. So", video.display())), "{e}");
    }
}
