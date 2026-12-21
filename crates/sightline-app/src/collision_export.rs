//! Getting a map's collision from CS2 for the wall check (research §26.2).
//!
//! The map's collision mesh is `maps/<map>/world_physics.vmdl_c` in the map's
//! VPK. Source2Viewer-CLI turns it into a glb the same way the importer
//! exports the map, with `-o` naming a file (the CLI then writes
//! `<name>_physics.glb` for the physics model):
//!
//! ```text
//! Source2Viewer-CLI.exe -i <CS2>\game\csgo\maps\<map>.vpk
//!     -f maps/<map>/world_physics.vmdl_c
//!     -o <maps>\.collision-<map>\<map>_world.glb --gltf_export_format glb
//! ```
//!
//! That writes `<map>_world_physics.glb` (the sidecar, kept in the map folder
//! next to `<map>.glb`) and a near-empty `<map>_world.glb` with no meshes
//! (deleted). Same limits as the map import (the CLI is stopped above 6 GiB,
//! after 20 minutes or on Cancel), and a disk guard: it doesn't start unless
//! the map folder's drive has [`RESERVE`] (2 GiB) free, and is stopped, like
//! Cancel with the scratch folder removed, if free space drops under [`FLOOR`]
//! (1 GiB) while it runs (`run_cli_watching`). The main map glb is never
//! touched. Two ways to run it:
//!
//! - [`ImportJob::run`] does it after a map import ([`CollisionJob::after_import`]).
//!   A failure there is logged and never fails the import.
//! - [`CollisionImport`], "Get collision from CS2", for a map that has none.
//!   The wall check offers it when it has no collision; it never starts by
//!   itself, and not at all in `quiet` runs (`--screenshot`, headless
//!   renders): nothing runs the CLI unasked.
//!
//! Either way it runs only for a map exported from CS2's package as the
//! package is now: `<map>.glb.from-vpk` must match the map glb and the VPK
//! ([`CollisionJob::check_source`], before the CLI and again before install).
//! Otherwise it refuses with [`IMPORT_AGAIN`] in the reason (or, when the VPK
//! can't be read at all, with what's missing), so collision from one build
//! never sits beside a map from another.
//!
//! Only one CLI export runs at a time, this one or the map import: both hold
//! the process-wide [`ExportPermit`], and a second start is refused with
//! [`EXPORT_BUSY`]. Closing the window waits for either (`files::Exports`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bevy::prelude::{App, Plugin, ResMut, Resource, Update, info, warn};
use sightline_hlae::launch::Installs;

use crate::collision::{self, SIDECAR_SUFFIX};
use crate::config::Config;
use crate::map_import::{
    Completion, ImportJob, Shared, default_tools_dir, find_cli, free_on, game_dir, gib,
    lock_tolerant, run_cli_watching, valid_map_name,
};
use crate::wall_check::WallCheck;

/// Free space the map folder's drive must have before the export starts
/// (2 GiB: the sidecar is 0.3-0.5 GB, and the CLI writes scratch files while
/// it decodes the physics model).
pub const RESERVE: u64 = 2 << 30;
/// While it runs the CLI is stopped, like Cancel, if free space drops under
/// this (1 GiB), so the drive is never filled.
pub const FLOOR: u64 = 1 << 30;

/// What the disk messages call the volume of the map folder.
pub const VOLUME: &str = "the map folder's drive";

/// The disk rule for everything that writes into the map folder: the map
/// import, its collision step, "Get collision from CS2" and a picked `.glb`
/// copied in (`loading::copy_map`).
///
/// - To start, the map folder's drive needs the file's size, when known, plus
///   [`RESERVE`] free ([`check_start`], [`start_need`]).
/// - A CLI export that is running is stopped, like Cancel, when free space
///   drops under [`FLOOR`], or would by the next reading at the pace of the
///   last one (`disk_projected_short`, read every 250 ms in
///   `map_import::run_cli_watching`).
///
/// Free space that can't be read (the folder can't be resolved, or no volume
/// holds it) refuses, with that reason.
///
/// Bytes that must be free for a start: `source` (the size of a file about to
/// be copied, `None` when it isn't known) plus [`RESERVE`], never wrapping.
pub fn start_need(source: Option<u64>) -> u64 {
    RESERVE.saturating_add(source.unwrap_or(0))
}

/// Why a start is refused, or `Ok` when `free` (bytes on the map folder's
/// drive, `None` if unknown, which refuses) covers [`start_need`]. Pure.
pub fn check_start(free: Option<u64>, source: Option<u64>) -> Result<(), String> {
    let need = start_need(source);
    let Some(free) = free else {
        return Err(format!("Sightline can't read the free space on {VOLUME}"));
    };
    if free >= need {
        return Ok(());
    }
    Err(match source {
        Some(size) => format!(
            "only {} free on {VOLUME}; the {} file and the {} kept free need {}",
            gib(free),
            gib(size),
            gib(RESERVE),
            gib(need)
        ),
        None => format!(
            "only {} free on {VOLUME}, under the {} kept free",
            gib(free),
            gib(need)
        ),
    })
}

/// [`check_start`] against the real free space of `dir`'s drive.
pub fn check_start_on(dir: &Path, source: Option<u64>) -> Result<(), String> {
    check_start(free_on(dir), source)
}

/// Refuse to start when `free` (bytes on the map folder's drive) is under
/// [`RESERVE`] or unknown.
pub fn check_reserve(free: Option<u64>) -> Result<()> {
    check_start(free, None).map_err(|why| anyhow::anyhow!(why))
}

/// Only one Source2Viewer-CLI export into the map folder runs at a time: the
/// map import (with its collision step) or "Get collision from CS2", never two,
/// so changing demos can't start a second one beside the first.
static EXPORT_RUNNING: AtomicBool = AtomicBool::new(false);

/// The right to run an export, held by its thread until it ends.
#[must_use = "the export may run only while the permit is held"]
pub struct ExportPermit(&'static AtomicBool);

impl ExportPermit {
    /// The permit, or `None` while another export holds it.
    pub fn try_acquire() -> Option<Self> {
        Self::try_acquire_on(&EXPORT_RUNNING)
    }

    fn try_acquire_on(flag: &'static AtomicBool) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(flag))
    }
}

impl Drop for ExportPermit {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// What a refused start says.
pub const EXPORT_BUSY: &str = "Another export from CS2 is running (a map import or a collision export); wait for it or cancel it.";

/// The step a source refusal ends with when the map glb doesn't match CS2's
/// VPK ([`CollisionJob::check_source`]); the Path card hides "Get collision
/// from CS2" while its error says it.
pub const IMPORT_AGAIN: &str = "import the map from CS2 again";

pub struct CollisionExportPlugin;

impl Plugin for CollisionExportPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CollisionImport>()
            .add_systems(Update, poll_collision);
    }
}

/// One collision export: which map, with which CLI, from which game folder,
/// into which map folder.
#[derive(Clone, Debug, PartialEq)]
pub struct CollisionJob {
    pub map: String,
    pub cli: PathBuf,
    /// `<CS2>\game\csgo`.
    pub game: PathBuf,
    pub maps_dir: PathBuf,
}

impl CollisionJob {
    /// Check the name and that CS2 has the map's VPK.
    pub fn new(map: &str, cli: PathBuf, cs2_exe: &Path, maps_dir: PathBuf) -> Result<Self> {
        if !valid_map_name(map) {
            bail!(
                "can't get the collision of a map called \"{map}\": only plain names like de_dust2"
            );
        }
        let game = game_dir(cs2_exe)
            .with_context(|| format!("{} is not inside a CS2 install", cs2_exe.display()))?;
        let job = Self {
            map: map.to_string(),
            cli,
            game,
            maps_dir,
        };
        if !job.vpk().is_file() {
            bail!(
                "CS2 has no {} (a workshop map, or one CS2 no longer ships)",
                job.vpk().display()
            );
        }
        Ok(job)
    }

    /// The same CLI, game and map folder as a map import.
    pub fn after_import(import: &ImportJob) -> Self {
        Self {
            map: import.map.clone(),
            cli: import.cli.clone(),
            game: import.game.clone(),
            maps_dir: import.maps_dir.clone(),
        }
    }

    pub fn vpk(&self) -> PathBuf {
        self.game.join("maps").join(format!("{}.vpk", self.map))
    }

    /// `<maps>\<map>_world_physics.glb`, the sidecar the wall check reads.
    pub fn target(&self) -> PathBuf {
        self.maps_dir.join(format!("{}{SIDECAR_SUFFIX}", self.map))
    }

    /// `<maps>\<map>.glb`, the map glb the sidecar beside it is made for
    /// (the same file a map import installs).
    pub fn map_glb(&self) -> PathBuf {
        self.maps_dir.join(format!("{}.glb", self.map))
    }

    /// Whether the map glb was exported from CS2's VPK as it is now (its
    /// `map_import::source_record`), so collision exported from the VPK now
    /// matches the map drawn. A missing or stale record, or a VPK changed
    /// since (a CS2 update), is refused with the reason and [`IMPORT_AGAIN`];
    /// a VPK that can't be read is refused without it (importing again
    /// wouldn't help).
    pub fn check_source(&self) -> Result<()> {
        let glb = self.map_glb();
        // The map shown can't be replaced while Sightline runs (the map
        // folder is read at startup and File > Import map is only for a
        // missing map), so the way back starts with closing Sightline.
        let again = format!(
            "To get matching collision, {IMPORT_AGAIN}: close Sightline, delete {}, \
             then start Sightline, open this demo and choose Import from CS2.",
            glb.display()
        );
        let record = crate::map_import::read_source(&glb);
        let glb_now = crate::map_import::fingerprint(&glb);
        let Some((_, vpk_was)) = record.filter(|(g, _)| glb_now.as_ref() == Some(g)) else {
            bail!(
                "Sightline can't tell whether CS2's collision for {} matches the map you see: \
                 this map file wasn't imported from CS2 by this version of Sightline, or has \
                 changed since. {again}",
                self.map
            );
        };
        // A VPK that can't be read (CS2 moved, or the map gone from it) isn't
        // fixed by importing again: say what's missing, and the button stays.
        let Some(vpk_now) = crate::map_import::fingerprint(&self.vpk()) else {
            bail!(
                "Can't read {} in CS2, so Sightline can't check that its collision matches \
                 the map you see. Check where CS2 is installed (Settings > Paths), then try again.",
                self.vpk().display()
            );
        };
        if vpk_now != vpk_was {
            bail!(
                "The map in CS2 has changed since {} was imported, so its collision may not \
                 match the map you see. {again}",
                self.map
            );
        }
        Ok(())
    }

    /// The CLI's `-o` file: its name decides the exported files' names.
    fn output_name(&self) -> String {
        format!("{}_world.glb", self.map)
    }

    pub fn work_dir(&self) -> PathBuf {
        self.maps_dir.join(format!(".collision-{}", self.map))
    }

    /// The CLI's arguments (module docs).
    pub fn args(&self) -> Vec<OsString> {
        vec![
            "-i".into(),
            self.vpk().into(),
            "-f".into(),
            format!("maps/{0}/world_physics.vmdl_c", self.map).into(),
            "-o".into(),
            self.work_dir().join(self.output_name()).into(),
            "--gltf_export_format".into(),
            "glb".into(),
        ]
    }

    /// Export, then move the sidecar into the map folder (replacing an old
    /// one). Returns where it went. Blocks; runs on its own thread.
    pub fn run(&self, shared: &Arc<Shared>) -> Result<PathBuf> {
        // Never start on a nearly full drive (the scratch folder and the
        // sidecar are 0.3-0.5 GB, the CLI's temporary files more). Skipped
        // with a reason, nothing written; the main map glb is never touched.
        // Only for a map exported from the VPK as it is now, before anything
        // is written (and again before the sidecar goes in, below).
        self.check_source()?;
        check_reserve(free_on(&self.maps_dir))?;
        let work = self.work_dir();
        if work.exists() {
            std::fs::remove_dir_all(&work)
                .with_context(|| format!("removing an old {}", work.display()))?;
        }
        std::fs::create_dir_all(&work).with_context(|| format!("creating {}", work.display()))?;
        let out = run_cli_watching(
            &self.cli,
            self.args(),
            &work,
            shared,
            Some((&self.maps_dir, FLOOR)),
        )
        .and_then(|()| self.check_source())
        .and_then(|()| self.install(&work));
        if let Err(e) = std::fs::remove_dir_all(&work) {
            warn!("collision export: could not remove {}: {e}", work.display());
        }
        out
    }

    fn install(&self, work: &Path) -> Result<PathBuf> {
        let made = work.join(format!("{}{SIDECAR_SUFFIX}", self.map));
        if !made.is_file() {
            bail!(
                "Source2Viewer-CLI finished but wrote no {}{SIDECAR_SUFFIX}",
                self.map
            );
        }
        let to = self.target();
        // The old record goes first, so an old sidecar is never left beside
        // a record for the new one. Then the old sidecar, so a failed delete
        // is reported as such rather than as a failed move.
        let record = collision::sidecar_record(&to);
        if record.exists() {
            std::fs::remove_file(&record)
                .with_context(|| format!("replacing {}", record.display()))?;
        }
        if to.exists() {
            std::fs::remove_file(&to).with_context(|| format!("replacing {}", to.display()))?;
        }
        std::fs::rename(&made, &to)
            .with_context(|| format!("moving {} to {}", made.display(), to.display()))?;
        // Bind it to the map glb as it is now (research §26.7).
        collision::record_sidecar(&to, &self.map_glb());
        Ok(to)
    }
}

/// "Get collision from CS2": at most one at a time.
#[derive(Resource, Default)]
pub struct CollisionImport {
    running: Option<Running>,
    /// The last run's map and result, for the Path card.
    pub last: Option<(String, Result<(), String>)>,
}

struct Running {
    map: String,
    started: Instant,
    shared: Arc<Shared>,
    outcome: Arc<Outcome>,
}

/// A running export, for the UI.
pub struct Progress {
    pub map: String,
    pub elapsed: Duration,
    pub last_line: Option<String>,
    pub cancelling: bool,
}

impl CollisionImport {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn progress(&self) -> Option<Progress> {
        self.running.as_ref().map(|r| Progress {
            map: r.map.clone(),
            elapsed: r.started.elapsed(),
            last_line: r.shared.last_line(),
            cancelling: r.shared.cancel.load(Ordering::Relaxed),
        })
    }

    /// Find the CLI and CS2, check the job and start it on its own thread.
    /// A problem found before starting goes to [`CollisionImport::last`].
    pub fn start(&mut self, cfg: &Config, map: &str) {
        if self.running.is_some() {
            return;
        }
        let job = match prepare(cfg, map) {
            Ok(job) => job,
            Err(e) => {
                self.last = Some((map.to_string(), Err(format!("{e:#}"))));
                return;
            }
        };
        let Some(permit) = ExportPermit::try_acquire() else {
            self.last = Some((map.to_string(), Err(EXPORT_BUSY.to_owned())));
            return;
        };
        info!("collision export: {map} with Source2Viewer-CLI");
        let shared = Arc::new(Shared::default());
        let outcome = Arc::new(Mutex::new(None));
        let thread_shared = Arc::clone(&shared);
        // A result is published on every way out, a panic included.
        let done = Completion::new(Arc::clone(&outcome), outcome_slot, "the collision export");
        let spawned = std::thread::Builder::new()
            .name("collision-export".into())
            .spawn(move || {
                // Held until the export, scratch cleanup included, is over.
                let _permit = permit;
                let out = job.run(&thread_shared).map_err(|e| format!("{e:#}"));
                done.finish(out);
            });
        match spawned {
            Ok(_) => {
                self.last = None;
                self.running = Some(Running {
                    map: map.to_string(),
                    started: Instant::now(),
                    shared,
                    outcome,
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

type Outcome = Mutex<Option<Result<PathBuf, String>>>;

fn outcome_slot(m: &Outcome) -> &Outcome {
    m
}

fn prepare(cfg: &Config, map: &str) -> Result<CollisionJob> {
    let maps_dir = cfg
        .map_root
        .clone()
        .context("no map folder: set maps_dir in sightline.local.ron or pass --maps-dir")?;
    let cli = find_cli(
        cfg.source2viewer_cli.as_deref(),
        default_tools_dir().as_deref(),
    )?;
    let cs2 = Installs::locate_cs2(&cfg.installs)?;
    let job = CollisionJob::new(map, cli, &cs2, maps_dir)?;
    job.check_source()?;
    Ok(job)
}

/// Pick up a finished export; on success the wall check looks again.
fn poll_collision(mut import: ResMut<CollisionImport>, mut wall: ResMut<WallCheck>) {
    let Some(r) = &import.running else {
        return;
    };
    let Some(outcome) = lock_tolerant(&r.outcome).take() else {
        return;
    };
    let map = r.map.clone();
    let secs = r.started.elapsed().as_secs_f64();
    let peak = r.shared.peak.load(Ordering::Relaxed);
    import.running = None;
    match outcome {
        Ok(file) => {
            info!(
                "collision export: {map} done in {secs:.0} s (peak {}), {}",
                gib(peak),
                file.display()
            );
            import.last = Some((map, Ok(())));
            wall.reload_geometry();
        }
        Err(e) => {
            warn!("collision export: {map} failed: {e}");
            import.last = Some((map, Err(e)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_import::disk_short;
    use crate::test_dir::TestDir;

    fn temp_dir(name: &str) -> TestDir {
        TestDir::new(&format!("collision-export-{name}"))
    }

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
    fn the_job_asks_for_the_physics_model() {
        let dir = temp_dir("args");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = CollisionJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let game = dir.join("CS2").join("game").join("csgo");
        let want: Vec<OsString> = vec![
            "-i".into(),
            game.join("maps").join("de_x.vpk").into(),
            "-f".into(),
            "maps/de_x/world_physics.vmdl_c".into(),
            "-o".into(),
            maps.join(".collision-de_x").join("de_x_world.glb").into(),
            "--gltf_export_format".into(),
            "glb".into(),
        ];
        assert_eq!(job.args(), want);
        assert_eq!(job.target(), maps.join("de_x_world_physics.glb"));

        let err = |r: Result<CollisionJob>| format!("{:#}", r.unwrap_err());
        let s2v = || PathBuf::from("s2v.exe");
        assert!(err(CollisionJob::new("de_y", s2v(), &cs2, maps.clone())).contains("CS2 has no"));
        assert!(err(CollisionJob::new("../de_x", s2v(), &cs2, maps.clone())).contains("plain"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_keeps_the_sidecar_and_drops_the_empty_world() {
        let dir = temp_dir("install");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = CollisionJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("exceptions.txt"), b"x").unwrap();
        std::fs::write(work.join("de_x_world.glb"), b"empty").unwrap();
        assert!(job.install(&work).is_err(), "no sidecar written");
        std::fs::write(work.join("de_x_world_physics.glb"), b"new").unwrap();
        std::fs::write(maps.join("de_x_world_physics.glb"), b"old").unwrap();
        let to = job.install(&work).unwrap();
        assert_eq!(to, maps.join("de_x_world_physics.glb"));
        assert_eq!(
            std::fs::read(&to).unwrap(),
            b"new",
            "an old sidecar is replaced"
        );
        assert!(!maps.join("de_x_world.glb").exists());
        // No map glb beside it: no record, so the wall check won't use it.
        assert!(!collision::sidecar_record(&to).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The installed sidecar is bound to the map glb it was made for: it
    /// matches that file, not one put there since, and a re-install with the
    /// record write failing never leaves the old record behind.
    #[test]
    fn an_installed_sidecar_is_bound_to_its_map_glb() {
        let dir = temp_dir("bound");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = CollisionJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(job.map_glb(), b"map one").unwrap();
        std::fs::write(work.join("de_x_world_physics.glb"), b"side").unwrap();
        let to = job.install(&work).unwrap();
        assert!(collision::sidecar_matches(&to, &job.map_glb()));
        // The map glb replaced (another length): the record no longer matches.
        std::fs::write(job.map_glb(), b"map number two").unwrap();
        assert!(!collision::sidecar_matches(&to, &job.map_glb()));
        // A fresh export for the new map matches again.
        std::fs::write(work.join("de_x_world_physics.glb"), b"side 2").unwrap();
        let to = job.install(&work).unwrap();
        assert!(collision::sidecar_matches(&to, &job.map_glb()));
        // A re-install with no map glb to record drops the old record.
        std::fs::remove_file(job.map_glb()).unwrap();
        std::fs::write(work.join("de_x_world_physics.glb"), b"side 3").unwrap();
        job.install(&work).unwrap();
        assert!(!collision::sidecar_record(&to).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Get collision from CS2" reads CS2's VPK as it is now, so it binds a
    /// sidecar only to a map glb an import exported from that same VPK:
    /// a map imported before a CS2 update, before this record existed, or
    /// replaced since is refused with the reason and what to do, and an
    /// old sidecar is left as it was.
    #[test]
    fn collision_is_got_only_for_a_map_exported_from_the_vpk_as_it_is_now() {
        let dir = temp_dir("source");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        std::fs::create_dir_all(&maps).unwrap();
        let import = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let job = CollisionJob::after_import(&import);
        let refused = |why: &str| {
            let e = format!("{:#}", job.check_source().unwrap_err());
            assert!(e.contains(why) && e.contains(IMPORT_AGAIN), "{e}");
        };
        // A map imported before 0.1.5: the install record only.
        std::fs::write(job.map_glb(), b"map one").unwrap();
        crate::map_import::record_install(&job.map_glb());
        refused("can't tell");
        // Imported now: the import's own collision step passes.
        let before = crate::map_import::fingerprint(&job.vpk());
        import.record_source(before.as_deref());
        job.check_source().unwrap();
        // CS2 updated the map since.
        std::fs::write(job.vpk(), b"moved a wall").unwrap();
        refused("has changed since");
        // The map file replaced since (another length).
        import.record_source(crate::map_import::fingerprint(&job.vpk()).as_deref());
        job.check_source().unwrap();
        std::fs::write(job.map_glb(), b"map number two").unwrap();
        refused("can't tell");
        // A VPK that changed while the import read it leaves no record.
        import.record_source(Some("0 0"));
        assert!(!crate::map_import::source_record(&job.map_glb()).exists());
        refused("can't tell");
        // The export itself refuses before it runs, and keeps the old sidecar.
        std::fs::write(job.target(), b"old").unwrap();
        let e = job.run(&Arc::new(Shared::default())).unwrap_err();
        assert!(format!("{e:#}").contains(IMPORT_AGAIN), "{e:#}");
        assert_eq!(std::fs::read(job.target()).unwrap(), b"old");
        assert!(!job.work_dir().exists());
        // A VPK that can't be read (CS2 moved, or the map gone) isn't called
        // changed, and importing again isn't offered as the fix.
        std::fs::write(job.map_glb(), b"map one").unwrap();
        import.record_source(crate::map_import::fingerprint(&job.vpk()).as_deref());
        job.check_source().unwrap();
        std::fs::remove_file(job.vpk()).unwrap();
        let e = format!("{:#}", job.check_source().unwrap_err());
        assert!(e.contains("Can't read") && e.contains("de_x.vpk"), "{e}");
        assert!(
            !e.contains("has changed since") && !e.contains(IMPORT_AGAIN),
            "{e}"
        );
        assert!(job.run(&Arc::new(Shared::default())).is_err());
        assert_eq!(std::fs::read(job.target()).unwrap(), b"old");
        assert!(!job.work_dir().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_one_export_holds_the_permit() {
        static FLAG: AtomicBool = AtomicBool::new(false);
        let first = ExportPermit::try_acquire_on(&FLAG).expect("free at first");
        assert!(ExportPermit::try_acquire_on(&FLAG).is_none(), "taken");
        drop(first);
        let again = ExportPermit::try_acquire_on(&FLAG);
        assert!(again.is_some(), "free again once the first ended");
        assert!(EXPORT_BUSY.contains("map import"));
    }

    #[test]
    fn the_export_needs_free_space_to_start() {
        assert!(check_reserve(Some(RESERVE)).is_ok());
        assert!(check_reserve(Some(RESERVE + 1)).is_ok());
        let e = check_reserve(Some(RESERVE - 1)).unwrap_err().to_string();
        assert!(e.contains("free on the map folder's drive"), "{e}");
        assert!(check_reserve(Some(0)).is_err());
        // The running floor is below the start reserve.
        const { assert!(FLOOR < RESERVE) };
        assert!(disk_short(Some(FLOOR - 1), FLOOR, "x").is_some());
        assert!(disk_short(Some(FLOOR), FLOOR, "x").is_none());
    }

    #[test]
    fn a_start_needs_the_file_plus_the_reserve() {
        let size = 300 << 20;
        let need = RESERVE + size;
        assert_eq!(start_need(None), RESERVE);
        assert_eq!(start_need(Some(size)), need);
        // No overflow, ever: a huge size saturates rather than wraps.
        assert_eq!(start_need(Some(u64::MAX)), u64::MAX);
        assert!(check_start(Some(need), Some(size)).is_ok());
        assert!(check_start(Some(need + 1), Some(size)).is_ok());
        let why = check_start(Some(need - 1), Some(size)).unwrap_err();
        assert!(why.contains("free on the map folder's drive"), "{why}");
        assert!(why.contains("file"), "names the file's size: {why}");
        // The file's size is what pushes it over.
        assert!(check_start(Some(RESERVE), Some(1)).is_err());
        assert!(check_start(Some(RESERVE), None).is_ok());
        assert!(check_start(Some(0), None).is_err());
        assert!(check_start(Some(u64::MAX - 1), Some(u64::MAX)).is_err());
    }

    #[test]
    fn a_running_export_stops_under_the_floor() {
        // The poll in `map_import::run_cli_watching` makes this call, with the
        // `FLOOR` both callers pass.
        let crossed = |free| disk_short(free, FLOOR, VOLUME);
        assert!(crossed(Some(FLOOR)).is_none());
        assert!(crossed(Some(FLOOR + 1)).is_none());
        let why = crossed(Some(FLOOR - 1)).expect("stops");
        assert!(why.contains("free on the map folder's drive"), "{why}");
        assert!(crossed(Some(0)).is_some());
    }

    #[test]
    fn the_start_check_reads_the_real_drive_of_a_folder() {
        // A folder that doesn't exist yet is judged by its nearest parent;
        // the answer is only that it doesn't panic and agrees with itself.
        let dir = temp_dir("startdrive");
        let a = check_start_on(&dir.join("not").join("yet"), None);
        let b = check_start(free_on(&dir), None);
        assert_eq!(a.is_ok(), b.is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn free_space_that_cannot_be_read_refuses_with_the_reason() {
        let start = check_start(None, None).unwrap_err();
        assert!(start.contains("can't read the free space"), "{start}");
        assert!(check_start(None, Some(1)).is_err());
        assert!(check_reserve(None).is_err());
        let running = disk_short(None, FLOOR, VOLUME).expect("stops");
        assert!(running.contains("can't read the free space"), "{running}");
        assert!(running.contains(VOLUME), "{running}");
    }

    #[test]
    fn a_job_after_an_import_shares_its_paths() {
        let dir = temp_dir("after");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let import = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let job = CollisionJob::after_import(&import);
        assert_eq!((job.map.as_str(), &job.maps_dir), ("de_x", &maps));
        assert_eq!(job.vpk(), import.vpk());
        assert_ne!(job.work_dir(), import.work_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
