//! Map import (Phase 4): export the demo's map from the user's CS2 install
//! with Source2Viewer-CLI, straight into the map folder, then load it.
//!
//! The command is the official guide's batch map export (research §3). The
//! VPK is given by its path inside the CS2 install that Sightline found
//! (so a configured `cs2_exe` or `steam_dir` is honoured) instead of the
//! guide's `steam:730/…`, which the CLI resolves to the same file. Files the
//! map refers to are loaded from the game the input belongs to (CLI docs):
//!
//! ```text
//! Source2Viewer-CLI.exe -i <CS2>\game\csgo\maps\<map>.vpk -f maps/<map>.vmap_c
//!     -o <maps>\.import-<map>\<map>.glb --gltf_export_format glb
//! ```
//!
//! - **Geometry only**, like every map Sightline loads (textures are
//!   deferred, research §3). The CLI also writes `<map>_physics.glb`.
//! - **Scratch folder.** The export goes to `.import-<map>` inside the map
//!   folder (the lookup by name never matches it), with that folder as the
//!   CLI's working directory, because the CLI appends exceptions to
//!   `exceptions.txt` in its working directory. Only when it exits 0 and
//!   wrote `<map>.glb` are the `.glb` files moved into the map folder,
//!   `<map>.glb` last. The scratch folder is always removed afterwards.
//! - An existing `<map>.glb` is never replaced; the other `.glb` files it
//!   writes (by-products) are.
//! - **Import again** (`MapImport::start_again`, the Map chip) is for a map
//!   that is there, also while it is shown: the same export, checked, then
//!   swapped in. It replaces only a file Sightline installed itself
//!   ([`installed_by_us`]). Any other map file, with what lies beside it for
//!   that map, is kept as `<map>.kept-<unix secs>.glb`, which the lookup by
//!   name never matches. Until the swap, and when anything fails or is
//!   cancelled, the old map stays in place and in use.
//! - **Collision.** After the map is in, a second export of the map's
//!   `world_physics.vmdl_c` writes `<map>_world_physics.glb` for the wall
//!   check (`collision_export`, research §26). It is best effort: if it
//!   fails the import still succeeded.
//! - **Exit codes** (CLI docs): 0 success, 2 a file failed, 1 bad arguments
//!   or nothing matched the filter.
//! - **Limits.** The CLI is killed when its working set passes
//!   [`MEMORY_CAP`] (read with `tasklist` every [`MEMORY_POLL`]), when its
//!   drive's free space would drop under the floor ([`DISK_POLL`]), after
//!   [`TIMEOUT`], or when the user cancels.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bevy::prelude::{
    App, IntoScheduleConfigs, Local, MessageWriter, Plugin, Res, ResMut, Resource, Update, info,
    warn,
};
use sightline_hlae::launch::{Installs, quiet};
use sightline_hlae::output::{free_space_for, volume_dir};
use sysinfo::Disks;

use crate::config::Config;
use crate::demo::AppConfig;
use crate::menu::Toasts;
use crate::scene::{MapStatus, ReloadMap};

/// The CLI's file name, looked for under [`default_tools_dir`].
pub const CLI_EXE: &str = "Source2Viewer-CLI.exe";
/// Kill the CLI above this working set (6 GiB), the same cap the app runs
/// under on large maps.
pub const MEMORY_CAP: u64 = 6 << 30;
const MEMORY_POLL: Duration = Duration::from_secs(1);
/// How often a running export reads its drive's free space. A fast export
/// can write a lot between two readings, so each reading also projects the
/// last interval's drop one more interval ahead ([`disk_projected_short`]).
const DISK_POLL: Duration = Duration::from_millis(250);
/// Kill the CLI after this long. de_inferno takes about a minute.
pub const TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Output lines kept for the UI and error messages.
const LOG_LINES: usize = 8;

const GET_CLI: &str = "Get Source2Viewer-CLI from the ValveResourceFormat releases on GitHub, \
     then name it in Settings > Paths or unpack it into a folder under \
     %LOCALAPPDATA%\\Sightline\\tools";

pub struct MapImportPlugin;

impl Plugin for MapImportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MapImport>()
            .add_systems(Update, (auto_import, poll_import).chain());
    }
}

/// `%LOCALAPPDATA%\Sightline\tools`, when `LOCALAPPDATA` is set.
pub fn default_tools_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Sightline").join("tools"))
}

/// The CLI: `configured` (`source2viewer_cli`) if set, else
/// `<tools>\*\Source2Viewer-CLI.exe`, the most recently modified one.
pub fn find_cli(configured: Option<&Path>, tools: Option<&Path>) -> Result<PathBuf> {
    if let Some(exe) = configured {
        if exe.is_file() {
            return Ok(exe.to_path_buf());
        }
        bail!(
            "source2viewer_cli is set to {}, which is not a file",
            exe.display()
        );
    }
    let Some(tools) = tools else {
        bail!("LOCALAPPDATA is not set. {GET_CLI}");
    };
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    std::fs::read_dir(tools)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path().join(CLI_EXE))
        .filter(|exe| exe.is_file())
        .max_by_key(|exe| (modified(exe), exe.clone()))
        .with_context(|| format!("Source2Viewer-CLI was not found. {GET_CLI}"))
}

/// A map name that is safe as a file name and a VPK filter: a letter or
/// digit, then letters, digits, `_`, `-` or `.`, at most 64 characters. Map
/// names come from the demo file, so they are not trusted.
pub fn valid_map_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && name.len() <= 64
        && !name.contains("..")
}

/// `<CS2>\game\csgo` from `cs2.exe`, which is `<CS2>\game\bin\win64\cs2.exe`
/// (`launch::CS2_UNDER_STEAM`).
pub fn game_dir(cs2_exe: &Path) -> Option<PathBuf> {
    Some(cs2_exe.parent()?.parent()?.parent()?.join("csgo"))
}

/// One export: which map, with which CLI, from which game folder, into
/// which map folder.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportJob {
    pub map: String,
    pub cli: PathBuf,
    /// `<CS2>\game\csgo`.
    pub game: PathBuf,
    pub maps_dir: PathBuf,
    /// Put the new map in place of the one that is there ([`Self::again`]).
    replace: bool,
}

/// What Sightline keeps in the map folder for a map, after its name: the map
/// first.
const MAP_FILES: [&str; 6] = [
    ".glb",
    ".glb.installed",
    ".glb.from-vpk",
    "_physics.glb",
    "_world_physics.glb",
    "_world_physics.glb.for-map",
];

/// A map file that a new import left in the map folder under another name.
#[derive(Debug, Clone, PartialEq)]
pub struct Kept {
    /// Its name, or its collision's when only that was kept.
    pub file: String,
    /// With the collision files that were kept with it.
    pub bytes: u64,
}

impl ImportJob {
    /// Check the name, that CS2 has the map's VPK and that the map folder
    /// doesn't already have `<map>.glb`.
    pub fn new(map: &str, cli: PathBuf, cs2_exe: &Path, maps_dir: PathBuf) -> Result<Self> {
        let job = Self::again(map, cli, cs2_exe, maps_dir)?;
        if job.target().exists() {
            bail!("{} already exists", job.target().display());
        }
        Ok(Self {
            replace: false,
            ..job
        })
    }

    /// An import that takes the place of the map that is there, if any.
    pub fn again(map: &str, cli: PathBuf, cs2_exe: &Path, maps_dir: PathBuf) -> Result<Self> {
        if !valid_map_name(map) {
            bail!("can't import a map called \"{map}\": only plain names like de_dust2");
        }
        let game = game_dir(cs2_exe)
            .with_context(|| format!("{} is not inside a CS2 install", cs2_exe.display()))?;
        let job = Self {
            map: map.to_string(),
            cli,
            game,
            maps_dir,
            replace: true,
        };
        if !job.vpk().is_file() {
            bail!(
                "CS2 has no {} (a workshop map, or one CS2 no longer ships)",
                job.vpk().display()
            );
        }
        Ok(job)
    }

    pub fn vpk(&self) -> PathBuf {
        self.game.join("maps").join(format!("{}.vpk", self.map))
    }

    /// `<maps>\<map>.glb`, what the map lookup finds.
    pub fn target(&self) -> PathBuf {
        self.maps_dir.join(format!("{}.glb", self.map))
    }

    pub fn work_dir(&self) -> PathBuf {
        self.maps_dir.join(format!(".import-{}", self.map))
    }

    /// The CLI's arguments (module docs).
    pub fn args(&self) -> Vec<OsString> {
        vec![
            "-i".into(),
            self.vpk().into(),
            "-f".into(),
            format!("maps/{}.vmap_c", self.map).into(),
            "-o".into(),
            self.work_dir().join(format!("{}.glb", self.map)).into(),
            "--gltf_export_format".into(),
            "glb".into(),
        ]
    }

    /// Export, then move the files into the map folder. Returns where they
    /// went. Blocks; runs on its own thread.
    pub fn run(&self, shared: &Arc<Shared>) -> Result<Vec<PathBuf>> {
        remove_stale_copy(&self.maps_dir, &self.map);
        self.room(free_on(&self.maps_dir))
            .map_err(|why| anyhow::anyhow!("not starting the import: {why}"))?;
        let work = self.work_dir();
        if work.exists() {
            std::fs::remove_dir_all(&work)
                .with_context(|| format!("removing an old {}", work.display()))?;
        }
        std::fs::create_dir_all(&work).with_context(|| format!("creating {}", work.display()))?;
        // The VPK as the export reads it, for the map's source record.
        let vpk_before = fingerprint(&self.vpk());
        let mut out = self
            .export(&work, shared)
            .and_then(|()| self.install(&work, shared));
        if let Err(e) = std::fs::remove_dir_all(&work) {
            warn!("map import: could not remove {}: {e}", work.display());
        }
        if out.is_ok() {
            self.record_source(vpk_before.as_deref());
        }
        // The wall check's collision (research §26.2), after the map is in.
        // Without it the check falls back to the drawn map, so a failure here
        // never fails the import.
        if let Ok(files) = &mut out
            && !shared.cancel.load(Ordering::Relaxed)
        {
            match crate::collision_export::CollisionJob::after_import(self).run(shared) {
                Ok(sidecar) => files.push(sidecar),
                Err(e) => {
                    warn!("map import: no collision for {}: {e:#}", self.map);
                    // Shown on the Path card (poll_import), with the button
                    // that tries again.
                    *lock_tolerant(&shared.collision_note) = Some(format!("{e:#}"));
                }
            }
        }
        out
    }

    /// Write the installed map's [`source_record`]: the VPK's fingerprint
    /// from before the export (`vpk_before`), only when the VPK still has it,
    /// so a VPK that changed while it was read (a CS2 update) leaves no
    /// record and "Get collision from CS2" refuses. A failure is only logged.
    pub(crate) fn record_source(&self, vpk_before: Option<&str>) {
        let target = self.target();
        let record = source_record(&target);
        let _ = std::fs::remove_file(&record);
        let now = fingerprint(&self.vpk());
        let written = match (vpk_before, now.as_deref(), fingerprint(&target)) {
            (Some(before), Some(now), Some(glb)) if before == now => {
                std::fs::write(&record, format!("{glb}\n{now}")).map_err(|e| e.to_string())
            }
            (_, _, None) => Err(format!("can't read {}", target.display())),
            _ => Err(format!(
                "{} changed during the export",
                self.vpk().display()
            )),
        };
        if let Err(e) = written {
            warn!("map import: no source record for {}: {e}", target.display());
        }
    }

    /// The disk rule (`collision_export`) for a start, with `free` bytes on the
    /// map folder's drive, where the scratch folder and the files both land.
    /// The source is the map's VPK. An older map stays until the new one is
    /// in, or for good ([`Self::swap_in`]), so it is never counted as room.
    fn room(&self, free: Option<u64>) -> Result<(), String> {
        let source = std::fs::metadata(self.vpk()).ok().map(|m| m.len());
        crate::collision_export::check_start(free, source)
    }

    fn export(&self, work: &Path, shared: &Arc<Shared>) -> Result<()> {
        // Stopped like Cancel if the drive falls under the floor meanwhile.
        run_cli_watching(
            &self.cli,
            self.args(),
            work,
            shared,
            Some((&self.maps_dir, crate::collision_export::FLOOR)),
        )
    }

    fn install(&self, work: &Path, shared: &Shared) -> Result<Vec<PathBuf>> {
        let main = work.join(format!("{}.glb", self.map));
        let mut files: Vec<PathBuf> = std::fs::read_dir(work)
            .with_context(|| format!("reading {}", work.display()))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "glb"))
            .collect();
        if !files.contains(&main) {
            bail!("Source2Viewer-CLI finished but wrote no {}.glb", self.map);
        }
        // A map that wouldn't load is never put in (it would block the
        // next import under its name).
        check_glb_file(&main).map_err(anyhow::Error::msg)?;
        if self.replace {
            files.retain(|f| *f != main);
            return self.swap_in(&main, files, shared);
        }
        if self.target().exists() {
            bail!(
                "{} appeared during the export; not replacing it",
                self.target().display()
            );
        }
        // By-products first, so the lookup only sees the map once it's all in.
        files.sort_by_key(|p| (*p == main, p.clone()));
        let mut out = Vec::new();
        for from in files {
            let to = self
                .maps_dir
                .join(from.file_name().expect("a file has a name"));
            std::fs::rename(&from, &to)
                .with_context(|| format!("moving {} to {}", from.display(), to.display()))?;
            out.push(to);
        }
        record_install(&self.target());
        Ok(out)
    }

    /// Puts `main` in place of the map that is there, then the files that came
    /// with it. Sightline's own old map goes in the same step as the new one
    /// comes, anything else is moved aside first ([`Shared::kept`]). When that
    /// fails, everything is back where it was.
    fn swap_in(&self, main: &Path, others: Vec<PathBuf>, shared: &Shared) -> Result<Vec<PathBuf>> {
        if shared.cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let target = self.target();
        let file = |suffix: &str| self.maps_dir.join(format!("{}{suffix}", self.map));
        // Not `exists`, which takes a file it can't look at for a missing one.
        let there = |p: &Path| {
            p.try_exists()
                .with_context(|| format!("looking for {}", p.display()))
        };
        let sidecar = crate::collision::sidecar_for(&target).context("no name for the map")?;
        let aside: &[&str] = if there(&target)? && !installed_by_us(&target) {
            &MAP_FILES
        } else if there(&sidecar)? && !there(&crate::collision::sidecar_record(&sidecar))? {
            // Its collision came from somewhere else, and a new one is made
            // after the map.
            &MAP_FILES[4..]
        } else {
            &[]
        };
        let kept = self.kept_name();
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let swapped = (|| {
            for suffix in aside {
                let (from, to) = (file(suffix), self.maps_dir.join(format!("{kept}{suffix}")));
                if there(&from)? {
                    rename_patiently(&from, &to)?;
                    moved.push((from, to));
                }
            }
            rename_patiently(main, &target)
        })();
        if let Err(e) = swapped {
            let stuck = put_back(&moved);
            let name = |p: &Path| {
                p.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            };
            if let Some((_, to)) = stuck.iter().find(|(from, _)| *from == target) {
                *lock_tolerant(&shared.astray) = Some(name(to));
            }
            return Err(stuck.iter().fold(e, |e, (from, to)| {
                e.context(format!(
                    "{} couldn't be put back and is now {}",
                    name(from),
                    name(to)
                ))
            }));
        }
        record_install(&target);
        if let Some((_, to)) = moved.first() {
            info!("map import: kept the earlier file as {}", to.display());
            *lock_tolerant(&shared.kept) = to.file_name().map(|n| Kept {
                file: n.to_string_lossy().into_owned(),
                bytes: (moved
                    .iter()
                    .filter_map(|(_, to)| std::fs::metadata(to).ok()))
                .map(|m| m.len())
                .sum(),
            });
        }
        let mut out = vec![target];
        // The map is in: what came with it is of no use without it, and no
        // reason to call the import failed.
        for from in others {
            let to = self
                .maps_dir
                .join(from.file_name().expect("a file has a name"));
            match rename_patiently(&from, &to) {
                Ok(()) => out.push(to),
                Err(e) => warn!("map import: {e:#}"),
            }
        }
        Ok(out)
    }

    /// `<map>.kept-<unix secs>`: a name nothing in the map folder has.
    fn kept_name(&self) -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let free = |name: &String| {
            MAP_FILES
                .iter()
                .all(|s| !self.maps_dir.join(format!("{name}{s}")).exists())
        };
        (secs..)
            .map(|n| format!("{}.kept-{n}", self.map))
            .find(free)
            .expect("some number is free")
    }
}

/// The type of a glb's JSON chunk, `JSON` in ASCII.
const GLB_JSON: u32 = 0x4E4F_534A;

/// Whether `r`, `len` bytes long, is a whole binary glTF: the magic `glTF`,
/// version 2, a header length equal to `len`, and chunks that tile the rest
/// of the file exactly, the first a JSON chunk that isn't empty. Chunk
/// bodies are skipped, not read, and their lengths needn't be multiples of
/// 4 (bevy_gltf doesn't ask for it). The reason is in words.
pub fn check_glb(r: &mut (impl Read + Seek), len: u64) -> Result<(), String> {
    use std::io::SeekFrom;
    const NOT_GLB: &str = "it is not a binary glTF (.glb) file";
    let word = |b: &[u8]| u32::from_le_bytes(b.try_into().expect("4 bytes"));
    let mut head = [0u8; 12];
    r.read_exact(&mut head)
        .map_err(|_| format!("{NOT_GLB}: it is too short for the header"))?;
    if &head[0..4] != b"glTF" {
        return Err(NOT_GLB.into());
    }
    let version = word(&head[4..8]);
    if version != 2 {
        return Err(format!("it is glTF version {version}, not 2"));
    }
    let stated = u64::from(word(&head[8..12]));
    if stated != len {
        return Err(format!(
            "its header says {stated} bytes but the file has {len}; it is cut short or damaged"
        ));
    }
    let mut at = 12u64;
    let mut chunks = 0u32;
    while at < len {
        if len - at < 8 {
            return Err(format!("it ends inside a chunk header at byte {at}"));
        }
        let mut chunk = [0u8; 8];
        r.seek(SeekFrom::Start(at))
            .and_then(|_| r.read_exact(&mut chunk))
            .map_err(|e| format!("reading byte {at}: {e}"))?;
        let size = u64::from(word(&chunk[0..4]));
        if chunks == 0 && (word(&chunk[4..8]) != GLB_JSON || size == 0) {
            return Err("its first chunk isn't its JSON".into());
        }
        chunks += 1;
        at = at
            .checked_add(8 + size)
            .filter(|&end| end <= len)
            .ok_or_else(|| format!("chunk {chunks} runs past the end of the file"))?;
    }
    if chunks == 0 {
        return Err("it has no chunks".into());
    }
    Ok(())
}

/// Renames `from` to `to`, over a file that is there. Another program that
/// looks at a file for a moment (a virus scanner, Sightline itself reading
/// the map) can stand in the way, so it tries for a few seconds.
fn rename_patiently(from: &Path, to: &Path) -> Result<()> {
    let mut tries = 12;
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if tries > 0 && is_in_use(&e) => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("moving {} to {}", from.display(), to.display()));
            }
        }
    }
}

/// Windows' "access denied", "used by another process" and "locked".
fn is_in_use(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Moves files that were moved aside, `(where from, where to)`, back again, in
/// that order, the map first. Every one is tried; those that are still where
/// they were moved to are returned.
fn put_back(moved: &[(PathBuf, PathBuf)]) -> Vec<(PathBuf, PathBuf)> {
    let mut stuck = moved.to_vec();
    stuck.retain(|(from, to)| {
        let back = rename_patiently(to, from);
        if let Err(e) = &back {
            warn!("map import: putting a file back: {e:#}");
        }
        back.is_err()
    });
    stuck
}

/// [`check_glb`] on a file; the error names it.
pub fn check_glb_file(path: &Path) -> Result<(), String> {
    let read = |e: std::io::Error| format!("reading {}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(read)?;
    let len = file.metadata().map_err(read)?.len();
    check_glb(&mut BufReader::new(file), len)
        .map_err(|why| format!("{} is not a usable map: {why}", path.display()))
}

/// `<file>.installed` beside a map file Sightline installed (an import or a
/// copy): the file's length and modification time when it was put there.
/// It lets a map that fails to load be replaced, and never a file the user
/// put there or changed since.
pub fn install_record(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".installed");
    PathBuf::from(s)
}

/// The length and modification time [`install_record`] holds (and the
/// collision sidecar's record, `collision::record_sidecar`).
pub(crate) fn fingerprint(target: &Path) -> Option<String> {
    let m = std::fs::metadata(target).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{} {t}", m.len()))
}

/// Note that Sightline just installed `target`. A failure is only logged:
/// the map works without it, it just can't be replaced by Sightline later.
pub fn record_install(target: &Path) {
    let written = fingerprint(target)
        .ok_or_else(|| "can't read it".to_owned())
        .and_then(|f| std::fs::write(install_record(target), f).map_err(|e| e.to_string()));
    if let Err(e) = written {
        warn!("map install: no record for {}: {e}", target.display());
    }
}

/// `<map>.glb.from-vpk` beside a map glb an import installed: two lines, the
/// glb's [`fingerprint`] and that of the map's VPK in CS2 it was exported
/// from. "Get collision from CS2" exports from the VPK as it is now, so it
/// binds collision to the glb only while both still match
/// (`CollisionJob::check_source`, research §26.7).
pub fn source_record(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(".from-vpk");
    PathBuf::from(s)
}

/// Whether CS2's package of a map changed after its `glb` was made: by the
/// [`source_record`] if it is this glb's, else by which file is newer (a
/// copied file keeps its time). `false` when that can't be told.
pub fn is_outdated(glb: &Path, vpk: &Path) -> bool {
    if let (Some((of, from)), Some(now)) = (read_source(glb), fingerprint(vpk))
        && fingerprint(glb).is_some_and(|f| f == of)
    {
        return from != now;
    }
    let made = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    made(glb).zip(made(vpk)).is_some_and(|(g, v)| g < v)
}

/// The glb and VPK fingerprints [`source_record`] holds, or `None`.
pub(crate) fn read_source(target: &Path) -> Option<(String, String)> {
    let text = read_record(&source_record(target))?;
    let mut lines = text.lines().map(str::trim);
    let (glb, vpk) = (lines.next()?, lines.next()?);
    Some((glb.to_owned(), vpk.to_owned()))
}

/// Whether Sightline installed `target` and it hasn't changed since.
/// The record is a few dozen bytes; one longer than [`MAX_RECORD`] isn't
/// Sightline's (and is never read whole).
pub fn installed_by_us(target: &Path) -> bool {
    fingerprint(target)
        .is_some_and(|f| read_record(&install_record(target)).is_some_and(|r| r.trim() == f))
}

/// The most bytes of an install record read.
const MAX_RECORD: u64 = 256;

/// The install record at `path`, or `None` when it can't be read, is over
/// [`MAX_RECORD`] bytes or isn't text.
pub(crate) fn read_record(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_RECORD + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECORD {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Remove a map file that failed to load, with its record, so it can be
/// imported or copied again. Only a file Sightline installed and nobody
/// changed since ([`installed_by_us`]); any other file is an `Err` and kept.
/// `Ok(false)` when there is no file.
pub fn remove_failed_install(target: &Path) -> Result<bool, String> {
    let record = install_record(target);
    if !target.exists() {
        let _ = std::fs::remove_file(&record);
        let _ = std::fs::remove_file(source_record(target));
        return Ok(false);
    }
    if !installed_by_us(target) {
        return Err(format!(
            "{} wasn't put there by Sightline, or has changed since; \
             Sightline won't replace it",
            target.display()
        ));
    }
    std::fs::remove_file(target).map_err(|e| format!("removing {}: {e}", target.display()))?;
    let _ = std::fs::remove_file(&record);
    let _ = std::fs::remove_file(source_record(target));
    Ok(true)
}

/// The smallest whole binary glTF: the header and an empty JSON object.
#[cfg(test)]
pub(crate) fn tiny_glb() -> Vec<u8> {
    glb_of("{}")
}

/// A binary glTF of `json` alone.
#[cfg(test)]
fn glb_of(json: &str) -> Vec<u8> {
    let mut json = json.as_bytes().to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let len = json.len() as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"glTF");
    b.extend_from_slice(&2u32.to_le_bytes());
    b.extend_from_slice(&(20 + len).to_le_bytes());
    b.extend_from_slice(&len.to_le_bytes());
    b.extend_from_slice(b"JSON");
    b.extend_from_slice(&json);
    b
}

/// A map with nothing in it but one node called `node`.
#[cfg(test)]
pub(crate) fn scene_glb(node: &str) -> Vec<u8> {
    glb_of(&format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],"nodes":[{{"name":"{node}"}}]}}"#
    ))
}

/// Free bytes on the volume holding `dir` (or its nearest existing parent),
/// with junctions and links followed first ([`volume_dir`]); `None` when the
/// folder can't be resolved or its volume isn't found (then the disk rule
/// refuses, [`disk_short`]).
pub fn free_on(dir: &Path) -> Option<u64> {
    let volumes: Vec<(PathBuf, u64)> = Disks::new_with_refreshed_list()
        .list()
        .iter()
        .map(|d| (d.mount_point().to_path_buf(), d.available_space()))
        .collect();
    volume_dir(dir).and_then(|d| free_space_for(&d, &volumes))
}

/// Why `free` bytes is under `need`, in words, or `None` when it isn't.
/// Free space that can't be read is a reason too: the rule is never taken as
/// kept when it can't be checked. Pure.
pub fn disk_short(free: Option<u64>, need: u64, volume: &str) -> Option<String> {
    let Some(free) = free else {
        return Some(format!("Sightline can't read the free space on {volume}"));
    };
    (free < need).then(|| {
        format!(
            "only {} free on {volume}, under the {} kept free",
            gib(free),
            gib(need)
        )
    })
}

/// [`disk_short`] for a running export, one poll ahead: free space `now`
/// must stay at or over `floor` plus what was written since the `last`
/// reading, so a writer that keeps its pace is stopped before the next
/// reading would find the drive under the floor. Free space that rose (or
/// no last reading) needs only the floor. Pure.
pub fn disk_projected_short(
    last: Option<u64>,
    now: Option<u64>,
    floor: u64,
    volume: &str,
) -> Option<String> {
    let drop = match (last, now) {
        (Some(l), Some(n)) => l.saturating_sub(n),
        _ => 0,
    };
    disk_short(now, floor.saturating_add(drop), volume)
}

/// Remove `<map>.glb.copying` from the map folder: what a copy from Choose a
/// .glb… leaves when Sightline closes or crashes mid-copy. Never a file a
/// running copy is writing (`loading::copy_live`).
pub fn remove_stale_copy(maps_dir: &Path, map: &str) {
    let tmp = maps_dir.join(format!("{map}.glb.copying"));
    if !crate::loading::copy_live(&tmp) {
        let _ = std::fs::remove_file(tmp);
    }
}

/// Kills and waits on a spawned child when dropped, whatever way the scope
/// ends, so no Source2Viewer-CLI is left running (or a zombie) behind an early
/// return or a panic. Killing one that already exited is harmless.
pub struct ChildGuard<'a>(pub &'a mut std::process::Child);

impl std::ops::Deref for ChildGuard<'_> {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl std::ops::DerefMut for ChildGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for ChildGuard<'_> {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// Run Source2Viewer-CLI with `work` as its working directory (it appends
/// to `exceptions.txt` there), feeding its output to `shared` and stopping
/// it on cancel, after [`TIMEOUT`] or above [`MEMORY_CAP`]. Exit codes
/// from the CLI docs (module docs). With `disk` = (a folder, a floor in
/// bytes) it also stops the CLI like Cancel when the free space on that
/// folder's volume drops under the floor (polled with the memory check), and
/// checks it once more after the CLI exits, so a write between two polls is
/// an error too. Its caller removes the scratch folder.
pub fn run_cli_watching(
    cli: &Path,
    args: Vec<OsString>,
    work: &Path,
    shared: &Arc<Shared>,
    disk: Option<(&Path, u64)>,
) -> Result<()> {
    run_cli_watching_with(cli, args, work, shared, disk, &free_on)
}

/// [`run_cli_watching`] with the free-space reading injected, for tests.
fn run_cli_watching_with(
    cli: &Path,
    args: Vec<OsString>,
    work: &Path,
    shared: &Arc<Shared>,
    disk: Option<(&Path, u64)>,
    free_on: &dyn Fn(&Path) -> Option<u64>,
) -> Result<()> {
    let mut spawned = quiet(cli)
        .args(args)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", cli.display()))?;
    // From here every way out (an early `?`, a panic) kills and reaps it.
    let mut child = ChildGuard(&mut spawned);
    let streams: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|s| Box::new(s) as _),
        child.stderr.take().map(|s| Box::new(s) as _),
    ];
    let readers: Vec<_> = streams
        .into_iter()
        .flatten()
        .map(|stream| {
            let shared = Arc::clone(shared);
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    shared.push_line(line);
                }
            })
        })
        .collect();

    let started = Instant::now();
    let mut polled = Instant::now();
    // The disk is read on its own, more often than the memory (whose
    // `tasklist` can take a while), and first.
    let mut disk_polled = Instant::now();
    let mut last_free: Option<u64> = None;
    let status = loop {
        if let Some(status) = child.try_wait().context("waiting for Source2Viewer-CLI")? {
            break status;
        }
        let mut stop = None;
        if shared.cancel.load(Ordering::Relaxed) {
            stop = Some("cancelled".to_string());
        } else if started.elapsed() > TIMEOUT {
            stop = Some(format!(
                "still running after {} minutes",
                TIMEOUT.as_secs() / 60
            ));
        } else {
            if let Some((dir, floor)) = disk
                && disk_polled.elapsed() >= DISK_POLL
            {
                disk_polled = Instant::now();
                let free = free_on(dir);
                stop =
                    disk_projected_short(last_free, free, floor, crate::collision_export::VOLUME);
                last_free = free;
            }
            if stop.is_none() && polled.elapsed() >= MEMORY_POLL {
                polled = Instant::now();
                if let Some(bytes) = working_set(child.id()) {
                    shared.peak.fetch_max(bytes, Ordering::Relaxed);
                    if bytes > MEMORY_CAP {
                        stop = Some(format!(
                            "it used {}, over the {} cap",
                            gib(bytes),
                            gib(MEMORY_CAP)
                        ));
                    }
                }
            }
        }
        if let Some(why) = stop {
            let _ = child.kill();
            let _ = child.wait();
            for r in readers {
                let _ = r.join();
            }
            bail!("Source2Viewer-CLI was stopped: {why}");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    for r in readers {
        let _ = r.join();
    }
    // A CLI can write past the floor and exit between two polls: look again
    // before its caller installs anything (the caller removes the scratch
    // folder on an error).
    if let Some((dir, floor)) = disk
        && let Some(why) = disk_short(free_on(dir), floor, crate::collision_export::VOLUME)
    {
        bail!("Source2Viewer-CLI finished, but nothing is installed: {why}");
    }
    if status.success() {
        return Ok(());
    }
    let meaning = match status.code() {
        Some(2) => "a file failed to export",
        Some(1) => "bad arguments, or nothing matched the filter",
        _ => "unexpected exit",
    };
    let mut detail = shared.tail();
    detail.extend(exceptions_tail(&work.join("exceptions.txt")));
    let detail = if detail.is_empty() {
        String::new()
    } else {
        format!(":\n{}", detail.join("\n"))
    };
    bail!("Source2Viewer-CLI exited with {status} ({meaning}){detail}");
}

/// What the export thread and the UI share.
#[derive(Default, Debug)]
pub struct Shared {
    lines: Mutex<VecDeque<String>>,
    pub cancel: AtomicBool,
    /// Highest working set seen, in bytes.
    pub peak: AtomicU64,
    /// Models exported of those to export (`player_models`; a map import
    /// leaves it at 0 of 0).
    pub progress: crate::loading::Counter,
    outcome: Mutex<Option<Result<Vec<PathBuf>, String>>>,
    /// Why the wall check's collision wasn't exported after a map import that
    /// itself succeeded (too little disk space, a CLI failure).
    pub collision_note: Mutex<Option<String>>,
    /// The name a map file that wasn't Sightline's was kept under when a new
    /// one took its place.
    kept: Mutex<Option<Kept>>,
    /// The name the earlier map file has now, when a new one couldn't take its
    /// place and it couldn't be put back either.
    astray: Mutex<Option<String>>,
}

impl Shared {
    fn push_line(&self, line: String) {
        let line = line.trim().to_string();
        if line.is_empty() {
            return;
        }
        let mut lines = lock_tolerant(&self.lines);
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    pub fn last_line(&self) -> Option<String> {
        lock_tolerant(&self.lines).back().cloned()
    }

    fn tail(&self) -> Vec<String> {
        lock_tolerant(&self.lines).iter().cloned().collect()
    }

    fn outcome_slot(&self) -> &Mutex<Option<Result<Vec<PathBuf>, String>>> {
        &self.outcome
    }
}

/// Lock a mutex even if a thread panicked holding it. What these mutexes
/// guard (a log, a result slot) stays valid after a panic, and a poisoned lock
/// must not take the UI thread down too.
pub fn lock_tolerant<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What a caught panic said.
pub(crate) fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}

/// Run `work` on a thread of its own and hand what it returned to `publish`,
/// once: `Err` when it panicked or the thread couldn't start. So a background
/// worker always ends in a state the UI shows, never "working" forever.
/// `name` says what the work is ("update check").
pub(crate) fn spawn_worker<T, W, P>(name: &str, work: W, publish: P)
where
    T: 'static,
    W: FnOnce() -> T + Send + 'static,
    P: FnOnce(Result<T, String>) + Send + 'static,
{
    let slot = Arc::new(Mutex::new(Some(publish)));
    let theirs = Arc::clone(&slot);
    let what = name.to_owned();
    let started = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .map_err(|p| format!("the {what} stopped unexpectedly: {}", panic_text(&*p)));
            let publish = lock_tolerant(&theirs).take();
            if let Some(publish) = publish {
                publish(out);
            }
        });
    if let Err(e) = started {
        let publish = lock_tolerant(&slot).take();
        if let Some(publish) = publish {
            publish(Err(format!("couldn't start the {name}: {e}")));
        }
    }
}

/// The slot argument of [`Completion::new`] for a result slot that is itself
/// the owner (`Arc<Mutex<Option<Result<T, String>>>>`).
pub fn same_slot<T>(m: &Mutex<Option<Result<T, String>>>) -> &Mutex<Option<Result<T, String>>> {
    m
}

/// How a [`Completion`] finds its result slot inside its owner.
pub type SlotOf<S, T> = fn(&S) -> &Mutex<Option<Result<T, String>>>;

/// What a worker thread owes whoever polls it: a result in its slot on every
/// way out. [`Completion::finish`] writes the real one; if the thread panics
/// or returns without finishing, dropping this writes a failure instead, so a
/// "running" flag is never left set for good. A result already there is never
/// overwritten.
pub struct Completion<S, T> {
    owner: Arc<S>,
    slot: SlotOf<S, T>,
    what: &'static str,
    /// Set once a result was published, so the drop doesn't add a failure
    /// after the poller has already taken the real one.
    published: std::sync::atomic::AtomicBool,
}

impl<S, T> Completion<S, T> {
    /// `slot` names the result slot inside `owner`; `what` fills the failure
    /// text ("<what> stopped unexpectedly").
    pub fn new(owner: Arc<S>, slot: SlotOf<S, T>, what: &'static str) -> Self {
        Self {
            owner,
            slot,
            what,
            published: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Publish the result. The first one wins; later ones are ignored.
    pub fn finish(&self, result: Result<T, String>) {
        if self.published.swap(true, Ordering::SeqCst) {
            return;
        }
        *lock_tolerant((self.slot)(&self.owner)) = Some(result);
    }
}

impl<S, T> Drop for Completion<S, T> {
    fn drop(&mut self) {
        let failed = if std::thread::panicking() {
            format!("{} stopped unexpectedly (an internal error)", self.what)
        } else {
            format!("{} stopped unexpectedly", self.what)
        };
        self.finish(Err(failed));
    }
}

/// The last few lines of the CLI's `exceptions.txt`, if it wrote one.
fn exceptions_tail(file: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let lines: Vec<_> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let skip = lines.len().saturating_sub(4);
    lines[skip..]
        .iter()
        .map(|l| l.chars().take(300).collect())
        .collect()
}

pub fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30))
}

/// A process's working set, from `tasklist /FI "PID eq <pid>" /NH /FO CSV`.
pub fn working_set(pid: u32) -> Option<u64> {
    let out = quiet("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .ok()?;
    parse_tasklist_memory(&String::from_utf8_lossy(&out.stdout))
}

/// Bytes from tasklist's CSV line, whose last field is the working set in
/// KiB with the locale's digit grouping (`"1,234,567 K"`). `None` for
/// tasklist's "no tasks" message.
pub fn parse_tasklist_memory(csv: &str) -> Option<u64> {
    let line = csv.lines().find(|l| l.starts_with('"'))?;
    let field = line
        .trim_end()
        .trim_end_matches('"')
        .rsplit("\",\"")
        .next()?;
    let digits: String = field.chars().filter(char::is_ascii_digit).collect();
    digits.parse::<u64>().ok().map(|kib| kib * 1024)
}

/// The map import the UI drives: at most one at a time.
#[derive(Resource, Default)]
pub struct MapImport {
    running: Option<Running>,
    /// The last import's map and result, for the Map section.
    pub last: Option<(String, Result<(), String>)>,
    /// The map last imported again whose file wasn't Sightline's, and the name
    /// that file has now.
    pub kept: Option<(String, Kept)>,
}

struct Running {
    map: String,
    again: bool,
    started: Instant,
    shared: Arc<Shared>,
}

/// A running import, for the UI.
pub struct ImportProgress {
    pub map: String,
    pub elapsed: Duration,
    pub last_line: Option<String>,
    pub peak: u64,
    pub cancelling: bool,
}

impl MapImport {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn progress(&self) -> Option<ImportProgress> {
        self.running.as_ref().map(|r| ImportProgress {
            map: r.map.clone(),
            elapsed: r.started.elapsed(),
            last_line: r.shared.last_line(),
            peak: r.shared.peak.load(Ordering::Relaxed),
            cancelling: r.shared.cancel.load(Ordering::Relaxed),
        })
    }

    /// Find the CLI and CS2, check the job and start it on its own thread.
    /// A problem found before starting goes to [`MapImport::last`].
    pub fn start(&mut self, cfg: &Config, map: &str) {
        self.begin(cfg, map, false);
    }

    /// [`Self::start`] for a map that is there: the new one takes its place
    /// once it is whole.
    pub fn start_again(&mut self, cfg: &Config, map: &str) {
        self.begin(cfg, map, true);
    }

    fn begin(&mut self, cfg: &Config, map: &str, again: bool) {
        if self.running.is_some() {
            return;
        }
        let job = match prepare(cfg, map, again) {
            Ok(job) => job,
            Err(e) => {
                self.last = Some((map.to_string(), Err(format!("{e:#}"))));
                return;
            }
        };
        // The collision step below is an export too: one at a time, so a
        // "Get collision from CS2" can't run beside it (collision_export).
        let Some(permit) = crate::collision_export::ExportPermit::try_acquire() else {
            self.last = Some((
                map.to_string(),
                Err(crate::collision_export::EXPORT_BUSY.to_owned()),
            ));
            return;
        };
        info!("map import: exporting {map} with Source2Viewer-CLI");
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        let done = Completion::new(Arc::clone(&shared), Shared::outcome_slot, "the map import");
        let spawned = std::thread::Builder::new()
            .name("map-import".into())
            .spawn(move || {
                // Held until the import and its collision step are over.
                let _permit = permit;
                let out = job.run(&thread_shared).map_err(|e| format!("{e:#}"));
                done.finish(out);
            });
        match spawned {
            Ok(_) => {
                self.last = None;
                self.running = Some(Running {
                    map: map.to_string(),
                    again,
                    started: Instant::now(),
                    shared,
                });
            }
            Err(e) => self.last = Some((map.to_string(), Err(format!("starting a thread: {e}")))),
        }
    }

    pub fn cancel(&self) {
        if let Some(r) = &self.running {
            r.shared.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn prepare(cfg: &Config, map: &str, again: bool) -> Result<ImportJob> {
    if cfg.map.is_some() {
        bail!("a map file is set (--map or map), so maps aren't looked up by name");
    }
    let maps_dir = cfg
        .map_root
        .clone()
        .context("no map folder: set it in Settings > Paths or pass --maps-dir")?;
    let cli = find_cli(
        cfg.source2viewer_cli.as_deref(),
        default_tools_dir().as_deref(),
    )?;
    let cs2 = Installs::locate_cs2(&cfg.installs)?;
    if again {
        ImportJob::again(map, cli, &cs2, maps_dir)
    } else {
        ImportJob::new(map, cli, &cs2, maps_dir)
    }
}

/// `--import-map`: import the demo's map once if the map folder lacks it.
fn auto_import(
    cfg: Res<AppConfig>,
    status: Res<MapStatus>,
    mut import: ResMut<MapImport>,
    mut tried: Local<Option<String>>,
) {
    if !cfg.0.import_map || import.is_running() {
        return;
    }
    if let MapStatus::NotFound { map_name } = &*status
        && tried.as_deref() != Some(map_name.as_str())
    {
        *tried = Some(map_name.clone());
        import.start(&cfg.0, map_name);
    }
}

/// What a failed Import again says: whether the earlier file is still in its
/// place, or `astray` under another name.
fn not_again(map: &str, astray: Option<&str>, error: &str) -> String {
    match astray {
        None => format!("{map} wasn't imported again, so the one you had stays: {error}"),
        Some(now) => format!(
            "{map} wasn't imported again, and your map file is now called {now}. Rename it to {map}.glb to use it: {error}"
        ),
    }
}

/// Pick up a finished import; on success, load the map.
fn poll_import(
    mut import: ResMut<MapImport>,
    mut collision: ResMut<crate::collision_export::CollisionImport>,
    mut reload: MessageWriter<ReloadMap>,
    mut toasts: ResMut<Toasts>,
) {
    let Some(r) = &import.running else {
        return;
    };
    let Some(outcome) = lock_tolerant(&r.shared.outcome).take() else {
        return;
    };
    let note = lock_tolerant(&r.shared.collision_note).take();
    if outcome.is_ok()
        && note.is_none()
        && collision.last.as_ref().is_some_and(|(m, _)| *m == r.map)
    {
        // A fresh import of this map: an earlier "Get collision from CS2"
        // refusal or failure for it is over.
        collision.last = None;
    }
    if let Some(note) = note {
        collision.last = Some((r.map.clone(), Err(note)));
    }
    let (map, again) = (r.map.clone(), r.again);
    let kept = lock_tolerant(&r.shared.kept).take();
    let astray = lock_tolerant(&r.shared.astray).take();
    let secs = r.started.elapsed().as_secs_f64();
    let peak = r.shared.peak.load(Ordering::Relaxed);
    import.running = None;
    match outcome {
        Ok(files) => {
            info!(
                "map import: {map} done in {secs:.0} s (peak {}), {} files",
                gib(peak),
                files.len()
            );
            if again {
                toasts.push(format!("Imported {map} again."), false);
                import.kept = kept.map(|k| (map.clone(), k));
                reload.write(ReloadMap::Replaced(map.clone()));
            } else {
                reload.write(ReloadMap::Added);
            }
            import.last = Some((map, Ok(())));
        }
        Err(e) => {
            warn!("map import: {map} failed: {e}");
            if again {
                toasts.push(not_again(&map, astray.as_deref(), &e), true);
            }
            import.last = Some((map, Err(e)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn a_worker_publishes_once_even_when_it_panics() {
        let (tx, rx) = std::sync::mpsc::channel();
        let ok = tx.clone();
        spawn_worker("test", || 7, move |r| ok.send(r).unwrap());
        spawn_worker(
            "test",
            || -> i32 { panic!("boom") },
            move |r| tx.send(r).unwrap(),
        );
        let mut got: Vec<Result<i32, String>> = (0..2)
            .map(|_| rx.recv_timeout(Duration::from_secs(10)).expect("published"))
            .collect();
        got.sort_by_key(Result::is_err);
        assert_eq!(got[0], Ok(7));
        let e = got[1].as_ref().unwrap_err();
        assert!(e.contains("boom"), "{e}");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "once");
    }

    #[cfg(windows)]
    #[test]
    fn an_export_that_ends_under_the_floor_is_refused_before_it_is_installed() {
        use crate::collision_export::FLOOR;
        let dir = temp_dir("floor-after-exit");
        // A CLI that exits at once, before the first poll: only a check after
        // it ends can see what it wrote.
        let run = |free: &dyn Fn(&Path) -> Option<u64>| {
            let shared = Arc::new(Shared::default());
            run_cli_watching_with(
                Path::new("cmd"),
                vec!["/C".into(), "exit 0".into()],
                &dir,
                &shared,
                Some((&dir, FLOOR)),
                free,
            )
        };
        let low = run(&|_| Some(FLOOR - 1)).unwrap_err().to_string();
        assert!(low.contains("free on"), "{low}");
        let unknown = run(&|_| None).unwrap_err().to_string();
        assert!(unknown.contains("can't read the free space"), "{unknown}");
        run(&|_| Some(FLOOR)).expect("room left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The floor is polled, so it is projected: free space that fell by `d`
    /// since the last poll can fall by `d` again before the next, and the CLI
    /// stops while that would still leave the floor. Polled often enough
    /// that a fast writer has little room between two readings.
    #[test]
    fn the_disk_floor_is_polled_often_and_projected_one_poll_ahead() {
        const G: u64 = 1 << 30;
        let floor = crate::collision_export::FLOOR;
        let v = crate::collision_export::VOLUME;
        assert!(DISK_POLL <= Duration::from_millis(250), "{DISK_POLL:?}");
        // 2 GiB written since the last poll, 1 GiB above the floor now: the
        // next 2 GiB would go under it.
        let why = disk_projected_short(Some(floor + 3 * G), Some(floor + G), floor, v).unwrap();
        assert!(why.contains("free on"), "{why}");
        // Less written than the room left: goes on.
        assert_eq!(
            disk_projected_short(Some(floor + 2 * G), Some(floor + G + 1), floor, v),
            None
        );
        // Exactly the room left: still at the floor, goes on.
        assert_eq!(
            disk_projected_short(Some(floor + 2 * G), Some(floor + G), floor, v),
            None
        );
        // Free space that rose, or a first reading: the plain floor.
        assert_eq!(
            disk_projected_short(Some(floor), Some(floor + G), floor, v),
            None
        );
        assert_eq!(disk_projected_short(None, Some(floor), floor, v), None);
        assert!(disk_projected_short(None, Some(floor - 1), floor, v).is_some());
        // A reading that fails stops, whatever came before.
        let why = disk_projected_short(Some(floor + 3 * G), None, floor, v).unwrap();
        assert!(why.contains("can't read the free space"), "{why}");
    }

    /// The install record is a short line; a file much longer than that is
    /// not Sightline's, whatever it starts with, and is never read whole.
    #[test]
    fn an_oversized_install_record_is_not_ours() {
        let dir = temp_dir("record-cap");
        let target = dir.join("de_nuke.glb");
        std::fs::write(&target, b"map").unwrap();
        record_install(&target);
        assert!(installed_by_us(&target));
        // The right fingerprint, padded past 1 MiB with what `trim` drops.
        let mut big = std::fs::read(install_record(&target)).unwrap();
        big.resize(1 << 20, b' ');
        std::fs::write(install_record(&target), &big).unwrap();
        assert!(!installed_by_us(&target));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `<map>.glb.copying` left by a copy that never finished is removed
    /// when an import of that map starts; another map's is kept.
    #[test]
    fn a_stale_copy_is_removed_when_an_import_starts() {
        let dir = temp_dir("stale-copy");
        let stale = dir.join("de_nuke.glb.copying");
        let other = dir.join("de_dust2.glb.copying");
        std::fs::write(&stale, b"half").unwrap();
        std::fs::write(&other, b"half").unwrap();
        remove_stale_copy(&dir, "de_nuke");
        assert!(!stale.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(name: &str) -> TestDir {
        TestDir::new(&format!("import-test-{name}"))
    }

    /// A fake CS2 install with one map VPK; returns cs2.exe.
    fn fake_cs2(root: &Path, map: &str) -> PathBuf {
        let bin = root.join("game").join("bin").join("win64");
        let maps = root.join("game").join("csgo").join("maps");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(bin.join("cs2.exe"), b"").unwrap();
        std::fs::write(maps.join(format!("{map}.vpk")), b"").unwrap();
        bin.join("cs2.exe")
    }

    #[test]
    fn map_names_must_be_plain() {
        for ok in ["de_dust2", "cs_office", "ar_pool_day", "de_x-1.2", "1v1"] {
            assert!(valid_map_name(ok), "{ok}");
        }
        for bad in [
            "",
            "_x",
            "-i",
            "../de_x",
            "de..x",
            "maps/de_x",
            "de_x\\y",
            "c:x",
            "de x",
            "workshop/123/de_x",
            &"a".repeat(65),
        ] {
            assert!(!valid_map_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_job_follows_the_guide_with_the_installs_vpk() {
        let dir = temp_dir("job");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let game = dir.join("CS2").join("game").join("csgo");
        assert_eq!(job.game, game);
        assert_eq!(game_dir(&cs2), Some(game.clone()));
        let args: Vec<_> = job.args();
        let want: Vec<OsString> = vec![
            "-i".into(),
            game.join("maps").join("de_x.vpk").into(),
            "-f".into(),
            "maps/de_x.vmap_c".into(),
            "-o".into(),
            maps.join(".import-de_x").join("de_x.glb").into(),
            "--gltf_export_format".into(),
            "glb".into(),
        ];
        assert_eq!(args, want);
        assert_eq!(job.target(), maps.join("de_x.glb"));

        let err = |r: Result<ImportJob>| format!("{:#}", r.unwrap_err());
        let s2v = || PathBuf::from("s2v.exe");
        assert!(err(ImportJob::new("de_y", s2v(), &cs2, maps.clone())).contains("CS2 has no"));
        assert!(err(ImportJob::new("../de_x", s2v(), &cs2, maps.clone())).contains("plain"));
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(maps.join("de_x.glb"), b"").unwrap();
        assert!(err(ImportJob::new("de_x", s2v(), &cs2, maps.clone())).contains("already exists"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_glb_whose_lengths_tile_the_file_is_accepted() {
        use std::io::Cursor;
        let check = |b: &[u8]| check_glb(&mut Cursor::new(b), b.len() as u64);
        let good = tiny_glb();
        check(&good).expect("a whole glb");
        // A JSON and a BIN chunk, the BIN not a multiple of 4 long.
        let mut two = good.clone();
        two.extend_from_slice(&3u32.to_le_bytes());
        two.extend_from_slice(b"BIN\0");
        two.extend_from_slice(b"abc");
        let n = two.len() as u32;
        two[8..12].copy_from_slice(&n.to_le_bytes());
        check(&two).expect("two chunks");
        let stating = |mut b: Vec<u8>, len: u32| {
            b[8..12].copy_from_slice(&len.to_le_bytes());
            b
        };
        let with = |at: usize, bytes: &[u8]| {
            let mut b = good.clone();
            b[at..at + bytes.len()].copy_from_slice(bytes);
            b
        };
        let bad: Vec<(&str, Vec<u8>)> = vec![
            ("the magic alone", b"glTF".to_vec()),
            ("half a header", b"glTF\x02\0\0\0".to_vec()),
            ("a header alone", stating(good[..12].to_vec(), 12)),
            ("another magic", with(0, b"glTX")),
            ("version 1", with(4, &[1])),
            ("a longer stated length", stating(good.clone(), 25)),
            ("a shorter stated length", stating(good.clone(), 23)),
            ("a cut chunk header", {
                let mut b = good.clone();
                b.extend_from_slice(&[0; 4]);
                stating(b, 28)
            }),
            ("a chunk past the end", with(12, &5u32.to_le_bytes())),
            ("the largest chunk", with(12, &u32::MAX.to_le_bytes())),
            ("BIN first", with(16, b"BIN\0")),
            (
                "an empty JSON",
                stating(with(12, &0u32.to_le_bytes())[..20].to_vec(), 20),
            ),
        ];
        for (what, b) in bad {
            assert!(check(&b).is_err(), "{what} was accepted");
        }
        // The file's length counts, not the header's.
        assert!(check_glb(&mut Cursor::new(&good), good.len() as u64 + 8).is_err());
    }

    #[test]
    fn a_map_is_outdated_once_cs2_changes_its_package() {
        let dir = temp_dir("outdated");
        let (glb, vpk) = (dir.join("de_x.glb"), dir.join("de_x.vpk"));
        let put = |p: &Path, text: &str, secs: u64| {
            std::fs::write(p, text).unwrap();
            let f = std::fs::File::options().write(true).open(p).unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
            f.set_modified(t).unwrap();
        };
        assert!(!is_outdated(&glb, &vpk), "nothing to compare");
        // No record: the newer file says it.
        put(&vpk, "one", 1000);
        put(&glb, "glb", 2000);
        assert!(!is_outdated(&glb, &vpk));
        put(&vpk, "one", 3000);
        assert!(is_outdated(&glb, &vpk));
        // The record wins over the times while it is this glb's.
        let record = |glb: &Path, vpk: &Path| {
            let text = format!(
                "{}\n{}",
                fingerprint(glb).unwrap(),
                fingerprint(vpk).unwrap()
            );
            std::fs::write(source_record(glb), text).unwrap();
        };
        record(&glb, &vpk);
        assert!(!is_outdated(&glb, &vpk));
        put(&vpk, "older", 500);
        assert!(is_outdated(&glb, &vpk));
        put(&glb, "another", 2000);
        assert!(!is_outdated(&glb, &vpk), "the record is another glb's");
    }

    #[test]
    fn a_broken_export_is_never_installed_and_a_whole_one_is_recorded() {
        let dir = temp_dir("install-check");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        std::fs::create_dir_all(&maps).unwrap();
        let job = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("de_x.glb"), b"glTF").unwrap();
        let e = format!("{:#}", job.install(&work, &Shared::default()).unwrap_err());
        assert!(e.contains("not a usable map"), "{e}");
        assert!(!job.target().exists());
        std::fs::write(work.join("de_x.glb"), tiny_glb()).unwrap();
        job.install(&work, &Shared::default()).unwrap();
        assert!(
            installed_by_us(&job.target()),
            "the import records what it installed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_a_file_sightline_installed_and_left_unchanged_is_removed() {
        let dir = temp_dir("remove-failed");
        let map = dir.join("de_x.glb");
        assert_eq!(remove_failed_install(&map), Ok(false), "nothing there");
        // The user's own file: kept.
        std::fs::write(&map, b"theirs").unwrap();
        assert!(!installed_by_us(&map));
        assert!(remove_failed_install(&map).is_err());
        assert!(map.exists());
        // Sightline's: removed with its record.
        record_install(&map);
        assert!(installed_by_us(&map));
        assert_eq!(remove_failed_install(&map), Ok(true));
        assert!(!map.exists());
        assert!(!install_record(&map).exists());
        // Changed since Sightline put it there: kept.
        std::fs::write(&map, b"ours").unwrap();
        record_install(&map);
        std::fs::write(&map, b"changed!").unwrap();
        assert!(!installed_by_us(&map));
        assert!(remove_failed_install(&map).is_err());
        assert!(map.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_moves_the_glbs_and_never_replaces_the_map() {
        let dir = temp_dir("install");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("exceptions.txt"), b"x").unwrap();
        std::fs::write(work.join("de_x_physics.glb"), b"p").unwrap();
        assert!(
            job.install(&work, &Shared::default()).is_err(),
            "no de_x.glb written"
        );
        let map = tiny_glb();
        std::fs::write(work.join("de_x.glb"), &map).unwrap();
        std::fs::write(maps.join("de_x_physics.glb"), b"old").unwrap();
        let moved = job.install(&work, &Shared::default()).unwrap();
        assert_eq!(
            moved,
            vec![maps.join("de_x_physics.glb"), maps.join("de_x.glb")],
            "the map goes last"
        );
        assert_eq!(std::fs::read(maps.join("de_x.glb")).unwrap(), map);
        assert_eq!(std::fs::read(maps.join("de_x_physics.glb")).unwrap(), b"p");
        assert!(!maps.join("exceptions.txt").exists());

        let mut new = tiny_glb();
        new[20..24].copy_from_slice(b"{ } ");
        std::fs::write(work.join("de_x.glb"), &new).unwrap();
        assert!(
            job.install(&work, &Shared::default()).is_err(),
            "an existing map is kept"
        );
        assert_eq!(std::fs::read(maps.join("de_x.glb")).unwrap(), map);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Import again over each kind of file: only Sightline's own goes, any
    /// other is kept with what lies beside it, and nothing changes when the
    /// new map is no good or the user cancelled.
    #[test]
    fn importing_again_replaces_only_sightlines_own_map() {
        let dir = temp_dir("again");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::again("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        let export = |bytes: &[u8]| {
            std::fs::write(work.join("de_x.glb"), bytes).unwrap();
            std::fs::write(work.join("de_x_physics.glb"), b"new").unwrap();
        };
        let names = || {
            let mut all: Vec<String> = std::fs::read_dir(&maps)
                .unwrap()
                .map(|e| e.unwrap())
                .filter(|e| e.path().is_file())
                .map(|e| e.file_name().into_string().unwrap())
                .collect();
            all.sort();
            all
        };
        let read = |name: &str| std::fs::read(maps.join(name)).unwrap();
        let (first, second) = (scene_glb("one"), scene_glb("two"));

        // Sightline's own.
        std::fs::write(job.target(), b"ours").unwrap();
        record_install(&job.target());
        std::fs::write(maps.join("de_x_physics.glb"), b"old").unwrap();
        export(&first);
        let shared = Shared::default();
        let files = job.install(&work, &shared).unwrap();
        assert_eq!(files, [job.target(), maps.join("de_x_physics.glb")]);
        assert_eq!(
            names(),
            ["de_x.glb", "de_x.glb.installed", "de_x_physics.glb"]
        );
        assert_eq!(
            (read("de_x.glb"), read("de_x_physics.glb")),
            (first, b"new".into())
        );
        assert!(installed_by_us(&job.target()));
        assert!(lock_tolerant(&shared.kept).is_none());

        // Nothing is touched by a broken export, or once cancelled.
        let before = names();
        export(b"glTF");
        assert!(job.install(&work, &shared).is_err());
        export(&second);
        shared.cancel.store(true, Ordering::Relaxed);
        assert!(job.install(&work, &shared).is_err());
        assert_eq!(names(), before);
        assert_eq!(read("de_x.glb"), scene_glb("one"));

        // The user's: a file changed since Sightline put it there counts too.
        std::fs::write(job.target(), b"their own").unwrap();
        std::fs::write(maps.join("de_x_world_physics.glb"), b"side").unwrap();
        std::fs::write(maps.join("de_xy.glb"), b"another map").unwrap();
        let shared = Shared::default();
        job.install(&work, &shared).unwrap();
        assert_eq!(read("de_x.glb"), second);
        let Kept { file: kept, bytes } = lock_tolerant(&shared.kept).clone().unwrap();
        assert!(
            kept.starts_with("de_x.kept-") && kept.ends_with(".glb"),
            "{kept}"
        );
        assert_eq!(read(&kept), b"their own");
        let stem = kept.strip_suffix(".glb").unwrap();
        assert_eq!(read(&format!("{stem}_world_physics.glb")), b"side");
        let all = names();
        let with_it = all.iter().filter(|n| n.starts_with(stem));
        assert_eq!(bytes, with_it.map(|n| read(n).len() as u64).sum::<u64>());
        assert_eq!(read("de_xy.glb"), b"another map");
        assert!(!maps.join("de_x_world_physics.glb").exists());
        let cfg = Config {
            map_root: Some(maps.clone()),
            ..Default::default()
        };
        assert_eq!(
            crate::config::find_map(&cfg, "de_x"),
            Some(PathBuf::from("de_x.glb"))
        );
    }

    /// Sightline's own collision for the old map stays beside the new map, not
    /// used, until the export of the new one replaces it.
    #[test]
    fn sightlines_own_collision_is_replaced_too() {
        let dir = temp_dir("again-collision");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::again("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(job.target(), b"ours").unwrap();
        record_install(&job.target());
        let sidecar = maps.join("de_x_world_physics.glb");
        std::fs::write(&sidecar, b"old").unwrap();
        crate::collision::record_sidecar(&sidecar, &job.target());
        let fits = || crate::collision::sidecar_matches(&sidecar, &job.target());
        assert!(fits());

        std::fs::write(work.join("de_x.glb"), scene_glb("new")).unwrap();
        let shared = Shared::default();
        job.install(&work, &shared).unwrap();
        assert!(lock_tolerant(&shared.kept).is_none());
        assert!(sidecar.exists() && !fits());

        std::fs::write(work.join("de_x_world_physics.glb"), b"new").unwrap();
        let collision = crate::collision_export::CollisionJob::after_import(&job);
        collision.install(&work).unwrap();
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"new");
        assert!(fits());
    }

    /// Sightline 0.1.4 and older left no records, so whose such a map is can't
    /// be told: it is kept, with its collision, and the new one gets its
    /// records.
    #[test]
    fn a_map_from_before_the_records_is_kept() {
        let dir = temp_dir("again-old");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::again("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        let old = scene_glb("old");
        std::fs::write(job.target(), &old).unwrap();
        std::fs::write(maps.join("de_x_physics.glb"), b"old").unwrap();
        std::fs::write(work.join("de_x.glb"), scene_glb("new")).unwrap();
        std::fs::write(work.join("de_x_physics.glb"), b"new").unwrap();

        // The old map stays, so its size is no room for the new one.
        let vpk = std::fs::metadata(job.vpk()).unwrap().len();
        let need = crate::collision_export::start_need(Some(vpk));
        assert_eq!(need, crate::collision_export::RESERVE + vpk);
        assert!(job.room(Some(need)).is_ok());
        assert!(job.room(Some(need - 1)).is_err());

        let shared = Shared::default();
        let vpk = fingerprint(&job.vpk());
        job.install(&work, &shared).unwrap();
        std::fs::remove_dir_all(&work).unwrap();
        job.record_source(vpk.as_deref());
        let kept = lock_tolerant(&shared.kept).clone().unwrap();
        assert_eq!(kept.bytes, old.len() as u64 + 3);
        let stem = kept.file.strip_suffix(".glb").unwrap().to_owned();
        let mut names: Vec<String> = std::fs::read_dir(&maps)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        let mut want = [
            "de_x.glb".to_owned(),
            "de_x.glb.from-vpk".to_owned(),
            "de_x.glb.installed".to_owned(),
            "de_x_physics.glb".to_owned(),
            format!("{stem}.glb"),
            format!("{stem}_physics.glb"),
        ];
        want.sort();
        assert_eq!(names, want);
        let read = |name: &str| std::fs::read(maps.join(name)).unwrap();
        assert_eq!(read(&kept.file), old);
        assert_eq!(read(&format!("{stem}_physics.glb")), b"old");
        assert_eq!(read("de_x_physics.glb"), b"new");
        assert!(installed_by_us(&job.target()));
        // The next one is Sightline's own, so nothing more is kept.
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("de_x.glb"), scene_glb("newer")).unwrap();
        let shared = Shared::default();
        job.install(&work, &shared).unwrap();
        assert!(lock_tolerant(&shared.kept).is_none());
        assert_eq!(read(&kept.file), old);
        assert_eq!(read("de_x.glb"), scene_glb("newer"));
    }

    /// When the new map can't be put in, the user's file is back in its place.
    #[test]
    fn a_swap_that_fails_puts_the_users_map_back() {
        let dir = temp_dir("again-fails");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::again("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        std::fs::create_dir_all(&maps).unwrap();
        std::fs::write(job.target(), b"their own").unwrap();
        std::fs::write(maps.join("de_x_physics.glb"), b"theirs too").unwrap();
        let shared = Shared::default();
        let gone = job.work_dir().join("de_x.glb");
        assert!(job.swap_in(&gone, Vec::new(), &shared).is_err());
        assert_eq!(std::fs::read(job.target()).unwrap(), b"their own");
        assert_eq!(
            std::fs::read(maps.join("de_x_physics.glb")).unwrap(),
            b"theirs too"
        );
        assert_eq!(std::fs::read_dir(&maps).unwrap().count(), 2);
        assert!(lock_tolerant(&shared.kept).is_none());
    }

    /// One file that can't go back keeps none of the others away, and the user
    /// is told where the map is.
    #[test]
    fn every_file_is_put_back_that_can_be() {
        let dir = temp_dir("again-astray");
        std::fs::create_dir_all(&dir).unwrap();
        let moved: Vec<(PathBuf, PathBuf)> = MAP_FILES
            .iter()
            .map(|s| {
                (
                    dir.join(format!("de_x{s}")),
                    dir.join(format!("de_x.kept-1{s}")),
                )
            })
            .collect();
        // The map's own can't go back, nor can its `_physics.glb`.
        for missing in [0, 3] {
            for (i, (from, to)) in moved.iter().enumerate() {
                let _ = std::fs::remove_file(from);
                if i == missing {
                    let _ = std::fs::remove_file(to);
                } else {
                    std::fs::write(to, b"theirs").unwrap();
                }
            }
            assert_eq!(put_back(&moved), [moved[missing].clone()]);
            for (i, (from, to)) in moved.iter().enumerate() {
                assert_eq!((from.exists(), to.exists()), (i != missing, false));
            }
        }
        let stays = not_again("de_x", None, "why");
        assert!(stays.contains("stays") && stays.ends_with("why"));
        let gone = not_again("de_x", Some("de_x.kept-1.glb"), "why");
        assert!(gone.contains("de_x.kept-1.glb") && !gone.contains("stays"));
    }

    #[test]
    fn finds_the_cli_configured_or_under_tools() {
        let dir = temp_dir("cli");
        assert!(find_cli(None, Some(&dir)).is_err());
        assert!(find_cli(None, None).is_err());
        std::fs::create_dir_all(dir.join("vrf-cli-21.2")).unwrap();
        std::fs::create_dir_all(dir.join("empty")).unwrap();
        let exe = dir.join("vrf-cli-21.2").join(CLI_EXE);
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(find_cli(None, Some(&dir)).unwrap(), exe);
        let other = dir.join("mine.exe");
        std::fs::write(&other, b"").unwrap();
        assert_eq!(find_cli(Some(&other), Some(&dir)).unwrap(), other);
        assert!(find_cli(Some(&dir.join("missing.exe")), Some(&dir)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_tasklist_memory_in_any_grouping() {
        let line = |mem: &str| {
            format!("\"Source2Viewer-CLI.exe\",\"4242\",\"Console\",\"1\",\"{mem}\"\r\n")
        };
        assert_eq!(
            parse_tasklist_memory(&line("1,234,567 K")),
            Some(1_234_567 * 1024)
        );
        assert_eq!(
            parse_tasklist_memory(&line("1.234.567 K")),
            Some(1_234_567 * 1024)
        );
        assert_eq!(
            parse_tasklist_memory(&line("1\u{a0}234 K")),
            Some(1_234 * 1024)
        );
        assert_eq!(
            parse_tasklist_memory(
                "INFO: No tasks are running which match the specified criteria.\r\n"
            ),
            None
        );
        assert_eq!(gib(MEMORY_CAP), "6.0 GiB");
    }

    #[test]
    fn the_log_keeps_the_last_lines() {
        let s = Shared::default();
        for i in 0..20 {
            s.push_line(format!(" line {i} "));
        }
        s.push_line("   ".into());
        assert_eq!(s.tail().len(), LOG_LINES);
        assert_eq!(s.last_line().as_deref(), Some("line 19"));
    }

    fn slot_of(s: &Shared) -> Option<Result<Vec<PathBuf>, String>> {
        lock_tolerant(&s.outcome).take()
    }

    #[test]
    fn a_worker_that_panics_still_publishes_a_failure() {
        let shared = Arc::new(Shared::default());
        let done = Completion::new(Arc::clone(&shared), Shared::outcome_slot, "the import");
        let t = std::thread::spawn(move || {
            let _done = done;
            panic!("worker bug");
        });
        assert!(t.join().is_err());
        let out = slot_of(&shared).expect("a result was published");
        assert!(out.unwrap_err().contains("stopped unexpectedly"));
    }

    #[test]
    fn a_worker_that_returns_early_publishes_a_failure() {
        let shared = Arc::new(Shared::default());
        {
            let _done = Completion::new(Arc::clone(&shared), Shared::outcome_slot, "the import");
        }
        assert!(slot_of(&shared).expect("published").is_err());
    }

    #[test]
    fn the_real_result_wins_and_is_not_followed_by_a_failure() {
        let shared = Arc::new(Shared::default());
        {
            let done = Completion::new(Arc::clone(&shared), Shared::outcome_slot, "the import");
            done.finish(Ok(vec![PathBuf::from("a.glb")]));
            done.finish(Err("late".into()));
            // The poller takes it before the worker's last line runs.
            assert_eq!(slot_of(&shared).unwrap().unwrap().len(), 1);
        }
        assert!(
            slot_of(&shared).is_none(),
            "no stale failure after the poll"
        );
    }

    #[test]
    fn a_poisoned_slot_still_publishes_and_polls() {
        let shared = Arc::new(Shared::default());
        let s2 = Arc::clone(&shared);
        let _ = std::thread::spawn(move || {
            let _g = s2.outcome.lock().unwrap();
            panic!("poison it");
        })
        .join();
        assert!(shared.outcome.is_poisoned());
        let done = Completion::new(Arc::clone(&shared), Shared::outcome_slot, "the import");
        done.finish(Err("x".into()));
        assert!(slot_of(&shared).expect("published").is_err());
    }

    /// A child that would run for a minute.
    fn long_child() -> std::process::Child {
        let mut cmd = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "60", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("60");
            c
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("a long-running child")
    }

    #[test]
    fn a_child_is_killed_and_reaped_when_its_guard_drops() {
        let mut child = long_child();
        {
            let guard = ChildGuard(&mut child);
            assert!(guard.id() > 0);
        }
        // Reaped: waiting again returns at once with a status.
        assert!(child.try_wait().expect("wait").is_some());
    }

    #[test]
    fn a_child_is_killed_when_the_scope_unwinds() {
        let mut child = long_child();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = ChildGuard(&mut child);
            panic!("early exit");
        }));
        assert!(r.is_err());
        assert!(child.try_wait().expect("wait").is_some());
    }
}
