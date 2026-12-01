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
//! - **Exit codes** (CLI docs): 0 success, 2 a file failed, 1 bad arguments
//!   or nothing matched the filter.
//! - **Limits.** The CLI is killed when its working set passes
//!   [`MEMORY_CAP`] (read with `tasklist` every [`MEMORY_POLL`]), after
//!   [`TIMEOUT`], or when the user cancels.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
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

use crate::config::Config;
use crate::demo::AppConfig;
use crate::scene::{MapStatus, ReloadMap};

/// The CLI's file name, looked for under [`default_tools_dir`].
pub const CLI_EXE: &str = "Source2Viewer-CLI.exe";
/// Kill the CLI above this working set (6 GiB), the same cap the app runs
/// under on large maps.
pub const MEMORY_CAP: u64 = 6 << 30;
const MEMORY_POLL: Duration = Duration::from_secs(1);
/// Kill the CLI after this long. de_inferno takes about a minute.
pub const TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// Output lines kept for the UI and error messages.
const LOG_LINES: usize = 8;

const GET_CLI: &str = "Get Source2Viewer-CLI from the ValveResourceFormat releases on GitHub, \
     then set source2viewer_cli in sightline.local.ron or unpack it into a folder under \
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
}

impl ImportJob {
    /// Check the name, that CS2 has the map's VPK and that the map folder
    /// doesn't already have `<map>.glb`.
    pub fn new(map: &str, cli: PathBuf, cs2_exe: &Path, maps_dir: PathBuf) -> Result<Self> {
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
        };
        if !job.vpk().is_file() {
            bail!(
                "CS2 has no {} (a workshop map, or one CS2 no longer ships)",
                job.vpk().display()
            );
        }
        if job.target().exists() {
            bail!("{} already exists", job.target().display());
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
        let work = self.work_dir();
        if work.exists() {
            std::fs::remove_dir_all(&work)
                .with_context(|| format!("removing an old {}", work.display()))?;
        }
        std::fs::create_dir_all(&work).with_context(|| format!("creating {}", work.display()))?;
        let out = self
            .export(&work, shared)
            .and_then(|()| self.install(&work));
        if let Err(e) = std::fs::remove_dir_all(&work) {
            warn!("map import: could not remove {}: {e}", work.display());
        }
        out
    }

    fn export(&self, work: &Path, shared: &Arc<Shared>) -> Result<()> {
        run_cli(&self.cli, self.args(), work, shared)
    }

    fn install(&self, work: &Path) -> Result<Vec<PathBuf>> {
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
        Ok(out)
    }
}

/// Run Source2Viewer-CLI with `work` as its working directory (it appends
/// to `exceptions.txt` there), feeding its output to `shared` and stopping
/// it on cancel, after [`TIMEOUT`] or above [`MEMORY_CAP`]. Exit codes
/// from the CLI docs (module docs).
pub fn run_cli(cli: &Path, args: Vec<OsString>, work: &Path, shared: &Arc<Shared>) -> Result<()> {
    let mut child = quiet(cli)
        .args(args)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", cli.display()))?;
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
        } else if polled.elapsed() >= MEMORY_POLL {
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
        if let Some(why) = stop {
            let _ = child.kill();
            let _ = child.wait();
            for r in readers {
                let _ = r.join();
            }
            bail!("Source2Viewer-CLI was stopped: {why}");
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    for r in readers {
        let _ = r.join();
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
    outcome: Mutex<Option<Result<Vec<PathBuf>, String>>>,
}

impl Shared {
    fn push_line(&self, line: String) {
        let line = line.trim().to_string();
        if line.is_empty() {
            return;
        }
        let mut lines = self.lines.lock().expect("map import log");
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    pub fn last_line(&self) -> Option<String> {
        self.lines.lock().expect("map import log").back().cloned()
    }

    fn tail(&self) -> Vec<String> {
        self.lines
            .lock()
            .expect("map import log")
            .iter()
            .cloned()
            .collect()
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
    format!("{:.1} GB", bytes as f64 / f64::from(1u32 << 30))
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
}

struct Running {
    map: String,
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
        info!("map import: exporting {map} with Source2Viewer-CLI");
        let shared = Arc::new(Shared::default());
        let thread_shared = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("map-import".into())
            .spawn(move || {
                let out = job.run(&thread_shared).map_err(|e| format!("{e:#}"));
                *thread_shared.outcome.lock().expect("map import outcome") = Some(out);
            });
        match spawned {
            Ok(_) => {
                self.last = None;
                self.running = Some(Running {
                    map: map.to_string(),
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

fn prepare(cfg: &Config, map: &str) -> Result<ImportJob> {
    if cfg.map.is_some() {
        bail!("a map file is set (--map or map), so maps aren't looked up by name");
    }
    let maps_dir = cfg
        .map_root
        .clone()
        .context("no map folder: set maps_dir in sightline.local.ron or pass --maps-dir")?;
    let cli = find_cli(
        cfg.source2viewer_cli.as_deref(),
        default_tools_dir().as_deref(),
    )?;
    let cs2 = Installs::locate_cs2(&cfg.installs)?;
    ImportJob::new(map, cli, &cs2, maps_dir)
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

/// Pick up a finished import; on success, load the map.
fn poll_import(mut import: ResMut<MapImport>, mut reload: MessageWriter<ReloadMap>) {
    let Some(r) = &import.running else {
        return;
    };
    let Some(outcome) = r.shared.outcome.lock().expect("map import outcome").take() else {
        return;
    };
    let map = r.map.clone();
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
            import.last = Some((map, Ok(())));
            reload.write(ReloadMap);
        }
        Err(e) => {
            warn!("map import: {map} failed: {e}");
            import.last = Some((map, Err(e)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sightline-import-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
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
    fn install_moves_the_glbs_and_never_replaces_the_map() {
        let dir = temp_dir("install");
        let cs2 = fake_cs2(&dir.join("CS2"), "de_x");
        let maps = dir.join("maps");
        let job = ImportJob::new("de_x", PathBuf::from("s2v.exe"), &cs2, maps.clone()).unwrap();
        let work = job.work_dir();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("exceptions.txt"), b"x").unwrap();
        std::fs::write(work.join("de_x_physics.glb"), b"p").unwrap();
        assert!(job.install(&work).is_err(), "no de_x.glb written");
        std::fs::write(work.join("de_x.glb"), b"m").unwrap();
        std::fs::write(maps.join("de_x_physics.glb"), b"old").unwrap();
        let moved = job.install(&work).unwrap();
        assert_eq!(
            moved,
            vec![maps.join("de_x_physics.glb"), maps.join("de_x.glb")],
            "the map goes last"
        );
        assert_eq!(std::fs::read(maps.join("de_x.glb")).unwrap(), b"m");
        assert_eq!(std::fs::read(maps.join("de_x_physics.glb")).unwrap(), b"p");
        assert!(!maps.join("exceptions.txt").exists());

        std::fs::write(work.join("de_x.glb"), b"new").unwrap();
        assert!(job.install(&work).is_err(), "an existing map is kept");
        assert_eq!(std::fs::read(maps.join("de_x.glb")).unwrap(), b"m");
        let _ = std::fs::remove_dir_all(&dir);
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
        assert_eq!(gib(MEMORY_CAP), "6.0 GB");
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
}
