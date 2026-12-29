//! Hand camera paths to HLAE and check what CS2 recorded (Phase 3, batches
//! in Phase 4).
//!
//! - **Export campath** writes the active path as an HLAE campath file
//!   (`sightline_hlae::campath`, research §1) beside the open project, or in
//!   the render folder when no project is open.
//! - **Render** runs on a background thread: find HLAE, Steam and CS2
//!   (`Installs::locate`), write a batch folder with one shot per path
//!   (`RenderBatch::prepare`), copy the game's settings files
//!   (`SettingsGuard::snapshot`), start CS2 through HLAE (`launch::launch`,
//!   with the command line from `RenderBatch::command_line`, which is always
//!   a `Cs2CommandLine` and so always carries `-insecure`), then watch the
//!   folder until the in-game script reports done or failed, or CS2 exits.
//!   Once CS2 has exited, the settings files it changed are put back
//!   (`SettingsGuard::restore`, research §13).
//! - **Frames then video** (Phase 6): when the format is an image sequence
//!   and "Also make a video" is on, HLAE's FFmpeg turns each shot's frames
//!   into a video once CS2 has closed (`sightline_hlae::ffmpeg`, research
//!   §15), and with "Delete frames afterwards" the frames then go.
//! - `--render` starts a render of the active path once the demo has
//!   loaded, `--render-all` one of every path. Both print the report and
//!   quit: exit code 0 if every shot passed, 1 if not.
//! - **Test look** (0.1.7, research §34) is a render too: each take's
//!   window (`sightline_hlae::look_test`) with its look and plain, as TGAs
//!   in the session's test folder, retouched, then turned into preview PNGs.
//!   It can be cancelled (`Recorder::cancel`); it never reaches the past
//!   renders (`crate::look_test` collects it).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::prelude::{
    App, AppExit, IntoScheduleConfigs, Message, MessageReader, MessageWriter, Plugin, Res, ResMut,
    Resource, Update, info,
};
use sightline_core::{CameraPath, PovShot, Tick, TickRate};
use sightline_hlae::campath::write_campath;
use sightline_hlae::ffmpeg::{add_audio, convert_to_png, find_ffmpeg, make_video, retouch};
use sightline_hlae::guard::{default_pending_dir, recover_then_persist, touch_pending};
use sightline_hlae::launch::{
    DEFAULT_HLAE_DIR, InstallPaths, Installs, ReShadeLaunch, cs2_running, launch_with,
};
use sightline_hlae::output::{ImageType, RenderFormat, free_space_for, in_game_folder, volume_dir};
use sightline_hlae::render::{
    BatchReport, BatchState, FrameProgress, MAX_ANGLE_ERROR_DEG, MAX_CLOCK_DRIFT_TICKS,
    MAX_FOV_ERROR, MAX_POS_ERROR, MAX_STEP_ERROR_FRAMES, RenderBatch, RenderReport, RenderSettings,
    RenderState, ShotKind, ShotResult,
};
use sysinfo::Disks;

use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::{Notice, ProjectState, Selection};
use crate::preview::WaiterEnd;
use crate::project::Document;

/// How often the watcher looks at the render folder.
const POLL: Duration = Duration::from_millis(500);
/// How often it checks that CS2 is still running.
const CS2_CHECK: Duration = Duration::from_secs(2);
/// How long CS2 may take to show up in the process list after HLAE returns.
const CS2_GRACE: Duration = Duration::from_secs(20);

pub struct RecordPlugin;

impl Plugin for RecordPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Recorder>()
            .init_resource::<RenderEnv>()
            .init_resource::<RenderAsk>()
            .add_message::<ExportCampath>()
            .add_message::<StartRender>()
            .add_systems(
                Update,
                (export_campath, start_render, remember_past).chain(),
            );
    }
}

/// `--render` / `--render-all`: render once the demo is loaded, report,
/// quit.
pub struct HeadlessRenderPlugin;

impl Plugin for HeadlessRenderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Headless>()
            .add_systems(Update, headless_render.after(start_render));
    }
}

/// Export the active path as a campath file.
#[derive(Message, Clone, Debug, Default)]
pub struct ExportCampath;

/// What a render records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderScope {
    /// The selected POV shot, else the active path (`--render`).
    #[default]
    Selected,
    /// Every path and POV shot (`--render-all`).
    All,
    /// The paths and shots ticked in the Render queue (not `left_out`).
    Queued,
}

/// Record through HLAE.
#[derive(Message, Clone, Debug, Default)]
pub struct StartRender {
    pub scope: RenderScope,
    /// A look test of `scope` (research §34) rather than a render.
    pub test: bool,
}

/// A render waiting on the recording options prompt.
#[derive(Resource, Debug, Default)]
pub struct RenderAsk(pub Option<RenderScope>);

/// A render that ended this session (newest first in
/// [`Recorder::past`]). Kept in memory only: the folders hold the rest.
#[derive(Clone, Debug)]
pub struct PastRender {
    pub label: String,
    pub ended: Instant,
    /// `Finished` or `Failed` (with a folder).
    pub stage: RenderStage,
    pub demo: PathBuf,
    /// Only failures are retained, in the same order as their receipts.
    pub retry: Vec<ShotKind>,
}

fn failed_takes(stage: &RenderStage, input: &[ShotKind]) -> Vec<ShotKind> {
    match stage {
        // No individual receipts: only offer the entire interrupted batch.
        RenderStage::Failed { .. } => input.to_vec(),
        RenderStage::Finished { report, .. }
            if report.shots.len() == input.len()
                && report
                    .shots
                    .iter()
                    .zip(input)
                    .all(|(s, t)| s.name == t.name()) =>
        {
            report
                .shots
                .iter()
                .zip(input)
                .filter(|(s, _)| !matches!(&s.state,RenderState::Finished(r) if r.passed()))
                .map(|(_, t)| t.clone())
                .collect()
        }
        _ => vec![],
    }
}

/// How many past renders the Render workspace lists.
pub const PAST_RENDERS: usize = 20;

/// Where the current render stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum RenderStage {
    #[default]
    Idle,
    /// Finding installs and writing the render folder.
    Preparing,
    /// HLAE is starting CS2.
    Launching {
        dir: PathBuf,
    },
    /// CS2 is running the render script; `finished` of `shots` are done,
    /// `frames` of the batch's frames are recorded, and about `left`
    /// seconds of recording remain (`Pace`), once that can be told.
    Recording {
        dir: PathBuf,
        shots: usize,
        finished: usize,
        frames: FrameProgress,
        left: Option<f64>,
    },
    /// CS2 has closed; FFmpeg is making shot `done + 1`'s PNGs (`pngs`)
    /// or its video.
    MakingVideo {
        dir: PathBuf,
        shots: usize,
        done: usize,
        pngs: bool,
    },
    Failed {
        dir: Option<PathBuf>,
        error: String,
    },
    Finished {
        dir: PathBuf,
        report: Box<BatchReport>,
    },
}

impl RenderStage {
    pub fn busy(&self) -> bool {
        matches!(
            self,
            Self::Preparing
                | Self::Launching { .. }
                | Self::Recording { .. }
                | Self::MakingVideo { .. }
        )
    }
}

/// What happened to the game's settings files around a render.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum GuardStage {
    #[default]
    Idle,
    /// This many files were copied; they are checked once CS2 has closed.
    Waiting(usize),
    /// These files were put back (empty: none had changed).
    Restored(Vec<PathBuf>),
    /// CS2 couldn't be closed: `preview::put_back_when_closed` waits for it.
    Left,
    /// Not at the first try (why): `preview::settings_back`'s waiter goes on.
    Failed(String),
}

#[derive(Default)]
struct Shared {
    stage: Mutex<RenderStage>,
    guard: Mutex<GuardStage>,
    /// Stop the run: CS2 is closed and its settings put back.
    cancel: AtomicBool,
}

/// Render and export state for the UI.
#[derive(Resource, Default)]
pub struct Recorder {
    shared: Arc<Shared>,
    started: Option<Instant>,
    /// What is being rendered: a path name, or "N paths".
    pub label: String,
    /// Result of the last campath export.
    pub export: Option<Notice>,
    /// Renders that ended this session, newest first.
    pub past: Vec<PastRender>,
    demo: PathBuf,
    pub takes: Vec<ShotKind>,
    pub output: PathBuf,
    pub settings: RenderSettings,
    /// The current stage has been added to `past`.
    remembered: bool,
    /// The current run is a look test (research §34).
    pub test: bool,
    /// For a look test, each take's window, as `takes`.
    pub windows: Vec<Option<(Tick, Tick)>>,
    /// A look test that ended, for `crate::look_test` to collect.
    pub test_done: Option<RenderStage>,
}

impl Recorder {
    /// The demo the current or last run recorded from.
    pub fn demo(&self) -> &Path {
        &self.demo
    }

    pub fn stage(&self) -> RenderStage {
        lock(&self.shared.stage).clone()
    }

    pub fn guard(&self) -> GuardStage {
        lock(&self.shared.guard).clone()
    }

    /// A render is running, or is waiting for CS2 to close to put the
    /// game's settings back.
    pub fn busy(&self) -> bool {
        self.stage().busy() || matches!(self.guard(), GuardStage::Waiting(_))
    }

    /// Seconds since the render started.
    pub fn elapsed(&self) -> Option<f64> {
        self.started.map(|t| t.elapsed().as_secs_f64())
    }

    fn set(&self, s: RenderStage) {
        set(&self.shared.stage, s);
    }

    /// Stop the running look test: CS2 is closed and its settings go back.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }

    /// Cancel was pressed and the run hasn't ended yet.
    pub fn cancelling(&self) -> bool {
        self.shared.cancel.load(Ordering::Relaxed) && self.busy()
    }
}

/// How often the render thread logs the frames recorded and the time left.
const PACE_LOG: Duration = Duration::from_secs(5);

/// Seconds of steady recording before `Pace` gives a time left.
const PACE_SETTLE: f64 = 3.0;

/// The time left while CS2 records, from the frames the render script
/// reports (`progress.campath.xml`, `RenderBatch::frame_progress`).
///
/// The pace is the frames recorded since the first report over the time
/// since then, so CS2 loading the demo doesn't count, but the seeks
/// between shots do. FFmpeg's work afterwards is not in it.
#[derive(Debug, Default)]
struct Pace {
    /// When frames were first reported (seconds since launch), and how many.
    first: Option<(f64, usize)>,
    /// The most frames reported yet: a file being rewritten can read as
    /// none for a moment, and the count never goes back.
    done: usize,
}

impl Pace {
    /// Seconds of recording left at `now` (seconds since launch), or `None`
    /// until frames have come in steadily for `PACE_SETTLE` seconds.
    fn left(&mut self, now: f64, p: FrameProgress) -> Option<f64> {
        self.done = self.done.max(p.done).min(p.total);
        if self.done == 0 {
            return None;
        }
        let (t0, n0) = *self.first.get_or_insert((now, self.done));
        let (secs, frames) = (now - t0, self.done - n0);
        if secs < PACE_SETTLE || frames == 0 {
            return None;
        }
        Some((p.total - self.done) as f64 * secs / frames as f64)
    }
}

/// How often the Render tab re-checks free space and FFmpeg.
const ENV_CHECK: Duration = Duration::from_secs(5);

/// What the Render tab shows about the machine: free space where renders
/// go, HLAE's FFmpeg, and whether the folder is inside CS2's game folder.
/// Checked every `ENV_CHECK`, or at once when the folder changes, on a
/// background thread: listing disks and finding the installs takes tens of
/// milliseconds, which hitched the UI every 5 s while the drawer was open.
/// Until the first check for the current folder is back, `ready` is false
/// and the values are the last folder's (or the defaults).
#[derive(Resource, Default)]
pub struct RenderEnv {
    key: Option<PathBuf>,
    checked: Option<Instant>,
    /// The check running on its thread; filled when it is done.
    pending: Option<Arc<Mutex<Option<EnvCheck>>>>,
    /// A check of the current folder has come back.
    pub ready: bool,
    /// Free bytes on the render folder's volume.
    pub free: Option<u64>,
    /// HLAE's FFmpeg (`sightline_hlae::ffmpeg::find_ffmpeg`).
    pub ffmpeg: Option<PathBuf>,
    /// The render folder is inside CS2's game folder.
    pub in_game_folder: bool,
    /// Why HLAE, Steam or CS2 weren't found (`None` once all three are).
    pub installs_error: Option<String>,
    /// HLAE was found but is older than `update::MIN_VERSION`: why.
    pub hlae_too_old: Option<String>,
    /// A `ReShade.ini` beside `cs2.exe` (`reshade::game_ini`): depth of
    /// field is refused while it is there.
    pub game_reshade_ini: Option<PathBuf>,
}

/// One finished check, for the folder `root`.
struct EnvCheck {
    root: PathBuf,
    free: Option<u64>,
    ffmpeg: Option<PathBuf>,
    in_game_folder: bool,
    installs_error: Option<String>,
    hlae_too_old: Option<String>,
    game_reshade_ini: Option<PathBuf>,
}

impl EnvCheck {
    /// The slow part: disks, installs, FFmpeg. Runs off the main thread.
    fn run(root: PathBuf, installs: &InstallPaths) -> Self {
        let volumes: Vec<(PathBuf, u64)> = Disks::new_with_refreshed_list()
            .list()
            .iter()
            .map(|d| (d.mount_point().to_path_buf(), d.available_space()))
            .collect();
        let free = volume_dir(&root).and_then(|d| free_space_for(&d, &volumes));
        let (located, installs_error, hlae_too_old) = match Installs::locate(installs) {
            // HLAE 2.191 is the minimum (owner, 2026-12-06; research §27.6),
            // offered as an update.
            Ok(i) => {
                let old = sightline_hlae::update::check_min_version(&i.hlae_dir)
                    .err()
                    .map(|e| format!("{e:#}"));
                (Some(i), None, old)
            }
            Err(e) => (None, Some(format!("{e:#}")), None),
        };
        let hlae = located.as_ref().map_or_else(
            || {
                installs
                    .hlae_dir
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(DEFAULT_HLAE_DIR))
            },
            |i| i.hlae_dir.clone(),
        );
        let ffmpeg = find_ffmpeg(&hlae);
        let game_reshade_ini = located
            .as_ref()
            .and_then(|i| sightline_hlae::reshade::game_ini(&i.cs2_exe));
        let in_game_folder = located.is_some_and(|i| in_game_folder(&root, &i.cs2_exe));
        Self {
            root,
            free,
            ffmpeg,
            in_game_folder,
            installs_error,
            hlae_too_old,
            game_reshade_ini,
        }
    }
}

impl RenderEnv {
    /// Picks up a finished check and starts the next one when it is due.
    /// Never blocks; call it every frame the drawer is shown.
    pub fn refresh(&mut self, root: &Path, installs: &InstallPaths) {
        if self.key.as_deref() != Some(root) {
            self.key = Some(root.to_path_buf());
            self.checked = None;
            self.ready = false;
        }
        if let Some(slot) = &self.pending {
            let done = lock(slot).take();
            match done {
                Some(c) => {
                    self.pending = None;
                    self.ready = self.key.as_deref() == Some(c.root.as_path());
                    self.free = c.free;
                    self.ffmpeg = c.ffmpeg;
                    self.in_game_folder = c.in_game_folder;
                    self.installs_error = c.installs_error;
                    self.hlae_too_old = c.hlae_too_old;
                    self.game_reshade_ini = c.game_reshade_ini;
                }
                // The thread is gone without an answer (it panicked).
                None if Arc::strong_count(slot) == 1 => self.pending = None,
                None => return,
            }
        }
        if self.checked.is_some_and(|t| t.elapsed() < ENV_CHECK) {
            return;
        }
        self.checked = Some(Instant::now());
        let slot = Arc::new(Mutex::new(None));
        let (out, root, installs) = (slot.clone(), root.to_path_buf(), installs.clone());
        let spawned = std::thread::Builder::new()
            .name("render-env".into())
            .spawn(move || set(&out, Some(EnvCheck::run(root, &installs))));
        if spawned.is_ok() {
            self.pending = Some(slot);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn set<T>(shared: &Mutex<T>, value: T) {
    *lock(shared) = value;
}

/// Everything the render thread needs, copied out of the ECS.
struct Request {
    /// The paths and shots in the shot list's order (`render_order`).
    takes: Vec<ShotKind>,
    /// For a look test, the part of each take to record.
    windows: Vec<Option<(Tick, Tick)>>,
    /// A look test: preview frames after CS2 closes.
    test: bool,
    /// The project's custom player names.
    names: sightline_core::names::PlayerNames,
    rate: TickRate,
    demo: PathBuf,
    settings: RenderSettings,
    root: PathBuf,
    installs: InstallPaths,
    /// Play in CS2's session, closed before the render (owner, 2026-12-06).
    preview: crate::preview::PreviewHandle,
}

/// ReShade for a render with depth of field: the verified install and a
/// `reshade` folder in the render folder with this launch's settings.
fn reshade_for(
    dir: &Path,
    dof: &sightline_core::visuals::DepthOfField,
) -> anyhow::Result<ReShadeLaunch> {
    use sightline_hlae::reshade;
    let inst = match reshade::state(&reshade::default_tools_dir()) {
        reshade::State::Installed(i) => i,
        reshade::State::NotInstalled => anyhow::bail!(
            "depth of field needs ReShade: install it in the HLAE window (Help > Install or \
             update HLAE)"
        ),
        reshade::State::Broken(why) => anyhow::bail!(
            "ReShade needs reinstalling (HLAE window) before depth of field can render: {why}"
        ),
    };
    reshade::prepare_session(&dir.join(sightline_hlae::render::RESHADE_DIR), &inst, dof)
}

fn run_render(req: Request, shared: &Shared) {
    let fail = |dir: Option<&Path>, e: anyhow::Error| {
        set(
            &shared.stage,
            RenderStage::Failed {
                dir: dir.map(Path::to_path_buf),
                error: format!("{e:#}"),
            },
        );
    };
    let installs = match Installs::locate(&req.installs) {
        Ok(i) => i,
        Err(e) => return fail(None, e),
    };
    if let Err(e) = sightline_hlae::update::check_min_version(&installs.hlae_dir) {
        return fail(None, e);
    }
    // A look test's previews are FFmpeg's: without it CS2 would record for
    // nothing (`--test-look`, Test again and the buttons all come here).
    if req.test && find_ffmpeg(&installs.hlae_dir).is_none() {
        return fail(None, anyhow::anyhow!(TEST_NEEDS_FFMPEG));
    }
    // A render relaunches CS2 at its own size: the preview closes first and
    // its settings go back before this render's snapshot.
    if !req.preview.close_and_wait(Duration::from_secs(90)) {
        return fail(
            None,
            anyhow::anyhow!("the Play in CS2 window didn't close; close CS2, then render again"),
        );
    }
    if in_game_folder(&req.root, &installs.cs2_exe) {
        return fail(
            None,
            anyhow::anyhow!(
                "the render folder {} is inside CS2's game folder; choose another in the \
                 Render tab",
                req.root.display()
            ),
        );
    }
    let takes = req.takes.into_iter().zip(req.windows).collect();
    let batch = match RenderBatch::prepare_takes(
        takes,
        &req.names,
        req.rate,
        &req.demo,
        &req.settings,
        &req.root,
    ) {
        Ok(b) => b,
        Err(e) => return fail(None, e),
    };
    let dir = batch.dir.clone();
    // A look test's TGAs all exist before they become previews.
    if req.test {
        let need =
            sightline_hlae::look_test::tga_bytes(&req.settings, &batch.shots) + TEST_SPACE_SLACK;
        let volumes: Vec<(PathBuf, u64)> = Disks::new_with_refreshed_list()
            .list()
            .iter()
            .map(|d| (d.mount_point().to_path_buf(), d.available_space()))
            .collect();
        if let Some(free) = volume_dir(&dir).and_then(|d| free_space_for(&d, &volumes))
            && free < need
        {
            return fail(
                Some(&dir),
                anyhow::anyhow!(
                    "a look test needs about {:.1} GB free on the drive with {}, and it has {:.1} \
                     GB",
                    need as f64 / 1e9,
                    dir.display(),
                    free as f64 / 1e9
                ),
            );
        }
    }
    let cmd = match batch.command_line() {
        Ok(c) => c,
        Err(e) => return fail(Some(&dir), e),
    };
    // Depth of field: ReShade from Sightline's tools folder, with this
    // launch's preset in the render folder (research §33.9).
    let reshade = match batch.dof.as_ref().map(|dof| reshade_for(&dir, dof)) {
        None => None,
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => return fail(Some(&dir), e),
    };
    info!("render folder {}", dir.display());
    info!("CS2 command line: {cmd}");
    set(&shared.stage, RenderStage::Launching { dir: dir.clone() });
    // On disk too, so a Sightline that dies mid-render still puts the
    // settings back on its next start (`preview::recover_at_start`), and one
    // that lives on once a CS2 it couldn't close has. A copy
    // an earlier session left goes back first (refused while a CS2 runs),
    // also in headless renders, which skip the recovery at start.
    let pending = default_pending_dir();
    if shared.cancel.load(Ordering::Relaxed) {
        return fail(Some(&dir), anyhow::anyhow!("Cancelled before CS2 started"));
    }
    let told = crate::preview::note_recovery;
    let guard = match recover_then_persist(&pending, &installs.steam_dir, "render", told) {
        Ok(guard) => guard,
        Err(e) => return fail(Some(&dir), e),
    };
    if let Err(e) = launch_with(&installs, &cmd, reshade.as_ref(), &pending) {
        // Before the failure shows: a headless render waits for it.
        drop(guard);
        crate::preview::put_back_when_closed();
        return fail(Some(&dir), e);
    }
    set(&shared.guard, GuardStage::Waiting(guard.len()));
    let shots = batch.shots.len();
    set(
        &shared.stage,
        RenderStage::Recording {
            dir: dir.clone(),
            shots,
            finished: 0,
            frames: batch.frame_progress(),
            left: None,
        },
    );

    let launched = Instant::now();
    let mut pace = Pace::default();
    let mut last_log = launched;
    let mut last_check = launched;
    let mut seen_cs2 = false;
    // The CS2 this run started: no CS2 ran before the launch (refused while
    // one does), so the first one seen is ours. Only it is ever closed.
    let mut cs2_pid: Option<u32> = None;
    // Closing failed (no process id, or it wouldn't go): the snapshot stays
    // on disk until CS2 has closed.
    let mut stuck = false;
    let outcome = loop {
        std::thread::sleep(POLL);
        if shared.cancel.load(Ordering::Relaxed) {
            info!("cancelled: closing CS2");
            // HLAE may still be starting CS2: wait for it as the loop
            // would, so it is closed rather than left recording unguarded.
            while !seen_cs2 && !cs2_running() && launched.elapsed() <= CS2_GRACE {
                std::thread::sleep(Duration::from_millis(500));
            }
            note_pid(&mut cs2_pid, &pending);
            if !close_cs2(cs2_pid) {
                stuck = true;
                break RenderStage::Failed {
                    dir: Some(dir.clone()),
                    error: format!("Cancelled. {CS2_STUCK}"),
                };
            }
            break RenderStage::Failed {
                dir: Some(dir.clone()),
                error: "Cancelled".into(),
            };
        }
        match batch.poll() {
            BatchState::Running { finished } => {
                let frames = batch.frame_progress();
                let left = pace.left(launched.elapsed().as_secs_f64(), frames);
                if frames.done > 0 && last_log.elapsed() >= PACE_LOG {
                    last_log = Instant::now();
                    info!(
                        "recorded {} of {} frames, {}",
                        frames.done,
                        frames.total,
                        left.map_or("estimating time left".to_owned(), |l| format!(
                            "about {l:.0} s left"
                        ))
                    );
                }
                set(
                    &shared.stage,
                    RenderStage::Recording {
                        dir: dir.clone(),
                        shots,
                        finished,
                        frames,
                        left,
                    },
                )
            }
            other => break settled(&batch, other),
        }
        if last_check.elapsed() < CS2_CHECK {
            continue;
        }
        last_check = Instant::now();
        if cs2_running() {
            seen_cs2 = true;
            note_pid(&mut cs2_pid, &pending);
            // Only with its process id: the start-up waiter never touches
            // a record for a CS2 it can't name (`guard::wait_step`).
            if cs2_pid.is_some() {
                let _ = touch_pending(&pending, cs2_pid);
            }
        } else if seen_cs2 || launched.elapsed() > CS2_GRACE {
            // The script may have finished just before CS2 quit.
            break match batch.poll() {
                BatchState::Running { .. } => closed_early(&batch),
                other => settled(&batch, other),
            };
        }
    };
    // With TGAs to turn into PNGs or frames to turn into videos, the
    // render isn't finished until that is done.
    let png = req.settings.image_type == ImageType::Png
        && RenderFormat::of(&req.settings) == RenderFormat::Png;
    let video = req.settings.frames_video;
    let after = ((png || video.is_some()) && needs_video(&outcome))
        || needs_audio(&outcome)
        || needs_retouch(&outcome)
        || (req.test && matches!(outcome, RenderStage::Finished { .. }));
    if after {
        set(
            &shared.stage,
            RenderStage::MakingVideo {
                dir: dir.clone(),
                shots,
                done: 0,
                pngs: png,
            },
        );
    } else {
        set(&shared.stage, outcome.clone());
    }

    // CS2 writes its settings files as it quits, so wait for that (a
    // Cancel now closes it rather than waiting for the script).
    let mut closing = false;
    while !stuck && cs2_running() {
        note_pid(&mut cs2_pid, &pending);
        // It may stay open long after the last take: still ours to put back.
        if cs2_pid
            .is_some_and(|p| sightline_hlae::launch::cs2_pids().is_ok_and(|all| all.contains(&p)))
        {
            let _ = touch_pending(&pending, cs2_pid);
        }
        if !closing && shared.cancel.load(Ordering::Relaxed) {
            closing = true;
            stuck = !close_cs2(cs2_pid);
            continue;
        }
        std::thread::sleep(CS2_CHECK);
    }
    if stuck {
        // Putting the files back while CS2 runs would be undone as it quits.
        if batch.restored() {
            let _ = sightline_hlae::guard::note_convars_back(&pending);
        }
        drop(guard);
        crate::preview::put_back_when_closed();
        set(&shared.guard, GuardStage::Left);
        set(
            &shared.stage,
            RenderStage::Failed {
                dir: Some(dir),
                error: format!("Cancelled. {CS2_STUCK}"),
            },
        );
        return;
    }
    // Another Sightline may use CS2 from here on, while FFmpeg runs here.
    let restored = crate::preview::settings_back(guard, !batch.restored());
    set(
        &shared.guard,
        match restored {
            Ok(files) => GuardStage::Restored(files),
            Err(e) => GuardStage::Failed(format!("{e:#}")),
        },
    );

    if !after {
        return;
    }
    let RenderStage::Finished { dir, mut report } = outcome else {
        return;
    };
    let ffmpeg = find_ffmpeg(&installs.hlae_dir);
    match &ffmpeg {
        Some(f) => info!("running {} on the frames", f.display()),
        None => info!("HLAE's FFmpeg wasn't found; the frames are kept"),
    }
    for (i, shot) in report.shots.iter_mut().enumerate() {
        // A look test cancelled after CS2 closed stops before the next shot.
        if req.test && shared.cancel.load(Ordering::Relaxed) {
            set(
                &shared.stage,
                RenderStage::Failed {
                    dir: Some(dir),
                    error: "Cancelled".into(),
                },
            );
            return;
        }
        let RenderState::Finished(r) = &mut shot.state else {
            continue;
        };
        let stage = |pngs| RenderStage::MakingVideo {
            dir: dir.clone(),
            shots,
            done: i,
            pngs,
        };
        // The grade and the crosshair go on first, in one FFmpeg pass: on
        // HLAE's own frames (before PNGs or a video are made from them) or
        // on its video (before the sound). Research §23.12-§23.13.
        if r.crosshair.is_some() || r.grade.is_some() {
            set(&shared.stage, stage(false));
            retouch(
                r,
                ffmpeg.as_deref(),
                RenderFormat::of(&req.settings),
                req.settings.mp4_crf,
                req.settings.height,
            );
        }
        if png {
            set(&shared.stage, stage(true));
            convert_to_png(r, ffmpeg.as_deref(), req.settings.keep_tga);
        }
        if let Some(kind) = video {
            set(&shared.stage, stage(false));
            let fps = if r.fps > 0.0 { r.fps } else { req.settings.fps };
            make_video(
                r,
                ffmpeg.as_deref(),
                fps,
                kind,
                req.settings.mp4_crf,
                req.settings.delete_frames,
            );
        }
        if r.audio_wanted && r.audio.is_some() {
            set(&shared.stage, stage(false));
            add_audio(r, ffmpeg.as_deref());
        }
        // A look test plays scaled PNGs; the TGAs go. A conversion that
        // fails or falls short fails the take, with the reason.
        if !req.test {
            continue;
        }
        let expected = r.expected_frames;
        let preview_error = match (r.sequence.clone(), ffmpeg.as_deref()) {
            (_, None) => Some("HLAE's FFmpeg wasn't found, so there are no previews".to_string()),
            (None, _) => Some("No recorded frames to preview".to_string()),
            (Some(frames), Some(f)) => {
                set(&shared.stage, stage(true));
                let run = sightline_hlae::look_test::PreviewFrames {
                    ffmpeg: f.to_path_buf(),
                    frames,
                    shot_dir: shot.dir.clone(),
                };
                match run.run() {
                    Err(e) => Some(format!(
                        "Preview frames failed: {e:#}; see {}",
                        shot.dir
                            .join(sightline_hlae::look_test::PREVIEW_LOG)
                            .display()
                    )),
                    Ok(made) => sightline_hlae::look_test::preview_shortfall(made, expected),
                }
            }
        };
        if let Some(e) = preview_error {
            bevy::prelude::warn!("look test preview for {}: {e}", shot.name);
            shot.state = RenderState::Failed(e);
        }
    }
    // A cancel during the last take's conversion ends as Cancelled too (the
    // check above only runs before each take).
    if req.test && shared.cancel.load(Ordering::Relaxed) {
        set(
            &shared.stage,
            RenderStage::Failed {
                dir: Some(dir),
                error: "Cancelled".into(),
            },
        );
        return;
    }
    set(&shared.stage, RenderStage::Finished { dir, report });
}

/// Why a look test is refused without HLAE's FFmpeg (as the Test look
/// button says, `look_test::blocker`).
pub const TEST_NEEDS_FFMPEG: &str =
    "Test look needs HLAE's FFmpeg to make its preview; install it from the HLAE window";

/// Free space a look test keeps beyond its TGAs.
const TEST_SPACE_SLACK: u64 = 1 << 30;

/// Why a run's CS2 was left running.
const CS2_STUCK: &str = "CS2 didn't close; close it, and Sightline puts its settings back";

/// Note the process id of the CS2 this run started, the first time one is
/// seen, and keep it in the settings snapshot's record.
fn note_pid(pid: &mut Option<u32>, pending: &Path) {
    if pid.is_some() {
        return;
    }
    *pid = sightline_hlae::launch::cs2_pids()
        .ok()
        .and_then(|p| p.first().copied());
    if let Some(p) = *pid {
        info!("CS2 started: process {p}");
        let _ = touch_pending(pending, Some(p));
    }
}

/// Close the CS2 this run started, by its process id only: asked first,
/// like closing the window, then forced after `CLOSE_GRACE`. True once no
/// CS2 runs. Without its process id nothing is closed (by name it could be
/// a CS2 the user started): false, and the snapshot stays on disk.
fn close_cs2(pid: Option<u32>) -> bool {
    use sightline_hlae::launch::quiet;
    let began = Instant::now();
    let mut asked: Option<Instant> = None;
    let mut forced: Option<Instant> = None;
    while cs2_running() {
        let since = |t: Option<Instant>| t.map(|t| t.elapsed());
        match close_step(pid, since(asked), since(forced)) {
            CloseStep::Ask(p) => {
                asked = Some(Instant::now());
                let _ = quiet("taskkill").args(["/PID", &p.to_string()]).status();
            }
            CloseStep::Force(p) => {
                forced = Some(Instant::now());
                let _ = quiet("taskkill")
                    .args(["/F", "/PID", &p.to_string()])
                    .status();
            }
            CloseStep::Wait => {}
            CloseStep::GiveUp => {
                bevy::prelude::warn!(
                    "CS2 didn't close after {:.0} s{}",
                    began.elapsed().as_secs_f64(),
                    if pid.is_none() {
                        " (its process id isn't known)"
                    } else {
                        ""
                    }
                );
                return false;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    true
}

/// What [`close_cs2`] does next.
#[derive(Debug, PartialEq, Eq)]
enum CloseStep {
    Ask(u32),
    Force(u32),
    Wait,
    GiveUp,
}

/// `asked`/`forced`: how long ago CS2 was asked to close, or forced.
fn close_step(pid: Option<u32>, asked: Option<Duration>, forced: Option<Duration>) -> CloseStep {
    let Some(pid) = pid else {
        return CloseStep::GiveUp;
    };
    match (asked, forced) {
        (None, _) => CloseStep::Ask(pid),
        (Some(a), None) if a > CLOSE_GRACE => CloseStep::Force(pid),
        (Some(_), None) => CloseStep::Wait,
        (_, Some(f)) if f > KILL_GRACE => CloseStep::GiveUp,
        (_, Some(_)) => CloseStep::Wait,
    }
}

/// How long a cancelled run's CS2 gets to close before it is forced.
const CLOSE_GRACE: Duration = Duration::from_secs(10);
/// How long a forced CS2 gets to go before Sightline gives up on it.
const KILL_GRACE: Duration = Duration::from_secs(10);

/// A finished render with a shot whose frames have no video yet.
fn needs_video(stage: &RenderStage) -> bool {
    let RenderStage::Finished { report, .. } = stage else {
        return false;
    };
    report.shots.iter().any(|s| {
        matches!(&s.state, RenderState::Finished(r) if r.sequence.is_some() && r.video.is_none())
    })
}

/// A finished render with a shot that asked for sound and got an
/// `audio.wav` (it goes into the video once there is one, research §22.6).
fn needs_audio(stage: &RenderStage) -> bool {
    let RenderStage::Finished { report, .. } = stage else {
        return false;
    };
    report.shots.iter().any(
        |s| matches!(&s.state, RenderState::Finished(r) if r.audio_wanted && r.audio.is_some()),
    )
}

/// A finished render with a shot whose chosen crosshair isn't drawn or
/// whose colour grade isn't applied yet (research §23.12-§23.13).
fn needs_retouch(stage: &RenderStage) -> bool {
    let RenderStage::Finished { report, .. } = stage else {
        return false;
    };
    report.shots.iter().any(|s| {
        matches!(&s.state, RenderState::Finished(r)
            if (r.crosshair.is_some() && !r.crosshair_drawn) || (r.grade.is_some() && !r.graded))
    })
}

/// The stage for a batch that is over.
fn settled(batch: &RenderBatch, state: BatchState) -> RenderStage {
    match state {
        BatchState::Running { .. } => closed_early(batch),
        BatchState::Failed(error) => RenderStage::Failed {
            dir: Some(batch.dir.clone()),
            error,
        },
        BatchState::Finished(report) => RenderStage::Finished {
            dir: batch.dir.clone(),
            report: Box::new(report),
        },
    }
}

/// CS2 closed while the batch was still running.
fn closed_early(batch: &RenderBatch) -> RenderStage {
    let any = batch
        .shots
        .iter()
        .any(|s| !matches!(s.poll(), RenderState::Running));
    if !any {
        return RenderStage::Failed {
            dir: Some(batch.dir.clone()),
            error: "CS2 closed before the recording finished (see its console)".into(),
        };
    }
    let mut report = batch.report();
    report
        .notes
        .insert(0, "CS2 closed before the last shot finished".into());
    RenderStage::Finished {
        dir: batch.dir.clone(),
        report: Box::new(report),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn start_render(
    mut requests: MessageReader<StartRender>,
    mut rec: ResMut<Recorder>,
    cfg: Res<AppConfig>,
    status: Res<DemoStatus>,
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    preview: Res<crate::preview::Preview>,
    capture: Res<crate::bodies::CaptureJob>,
    playback: Res<crate::playback::Playback>,
    renderers: Res<crate::renderer::Renderers>,
) {
    let Some(req) = requests.read().last().cloned() else {
        return;
    };
    if rec.busy() {
        // A test asked for now ends at once, so its asker isn't left waiting.
        if req.test {
            rec.test_done = Some(RenderStage::Failed {
                dir: None,
                error: "A render is running; test once it has finished.".into(),
            });
        }
        return;
    }
    // A refusal below ends a test too (`remember_past`), named after what
    // it was asked for.
    rec.test = req.test;
    rec.remembered = false;
    let (paths, shots) = render_scope(req.scope, &doc, &sel);
    rec.label = if paths.is_empty() && shots.is_empty() {
        "Nothing selected".into()
    } else {
        render_label(&paths, &shots)
    };
    let users = crate::cs2::Users {
        render: None,
        play: None,
        capture: Some(&capture),
    };
    if let Some(error) = users.refusal() {
        rec.set(RenderStage::Failed { dir: None, error });
        return;
    }
    // Both want the graphics card and most of the memory.
    if let Some(label) = renderers.at_work() {
        rec.set(RenderStage::Failed {
            dir: None,
            error: format!("{label} is rendering; render in CS2 once it has finished."),
        });
        return;
    }
    let refuse = |rec: &Recorder, error: String| {
        rec.set(RenderStage::Failed { dir: None, error });
    };
    let (
        DemoStatus::Ready {
            path: demo_file, ..
        },
        Some(demo),
    ) = (&*status, demo)
    else {
        return refuse(&rec, "Open a demo first.".into());
    };
    if let Some(why) = status.recording_refusal() {
        return refuse(&rec, why.into());
    }
    if paths.is_empty() && shots.is_empty() {
        let error = if req.scope == RenderScope::Queued {
            "Tick a path or a POV shot in the queue first."
        } else {
            "Add a camera path or a POV shot first."
        };
        return refuse(&rec, error.into());
    }
    let rate = demo.0.tick_rate();
    if let Some(p) = paths.iter().find(|p| p.evaluator(rate).is_none()) {
        return refuse(
            &rec,
            format!(
                "Camera path \"{}\" needs more keyframes before it can render.",
                p.name
            ),
        );
    }
    let order = render_order(req.scope, &doc, &sel);
    let (takes, windows, settings, root) = if req.test {
        use sightline_hlae::look_test;
        let (takes, windows): (Vec<_>, Vec<_>) = look_test::takes(&order, playback.tick, rate)
            .into_iter()
            .map(|(k, w)| (k, Some(w)))
            .unzip();
        let root = match crate::look_test::session_root() {
            Ok(r) => r,
            Err(e) => return refuse(&rec, format!("{e:#}")),
        };
        (takes, windows, look_test::settings(&doc.render), root)
    } else {
        let n = order.len();
        (
            order,
            vec![None; n],
            doc.render.clone(),
            cfg.0.render_root(doc.render.output_dir.as_deref()),
        )
    };
    let req = Request {
        takes,
        windows,
        test: req.test,
        names: doc.names.clone(),
        rate,
        demo: demo_file.clone(),
        settings,
        root,
        installs: cfg.0.installs.clone(),
        preview: preview.handle(),
    };
    rec.test = req.test;
    rec.windows = req.windows.clone();
    rec.shared.cancel.store(false, Ordering::Relaxed);
    rec.demo = req.demo.clone();
    rec.takes = req.takes.clone();
    rec.output = req.root.clone();
    rec.settings = req.settings.clone();
    rec.remembered = false;
    rec.started = Some(Instant::now());
    rec.set(RenderStage::Preparing);
    set(&rec.shared.guard, GuardStage::Idle);
    let shared = rec.shared.clone();
    let spawned = std::thread::Builder::new()
        .name("sightline-render".into())
        .spawn(move || run_render(req, &shared));
    if let Err(e) = spawned {
        refuse(&rec, format!("could not start the render thread: {e}"));
    }
}

fn export_campath(
    mut requests: MessageReader<ExportCampath>,
    mut rec: ResMut<Recorder>,
    cfg: Res<AppConfig>,
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    project: Res<ProjectState>,
) {
    if requests.read().last().is_none() {
        return;
    }
    let Some(path) = sel.active(&doc) else {
        rec.export = Some(Notice::Error("Add a camera path first.".into()));
        return;
    };
    let rate = demo.map_or(TickRate::CS2_DEMO, |d| d.0.tick_rate());
    let dir = project.file.as_deref().and_then(Path::parent).map_or_else(
        || cfg.0.render_root(doc.render.output_dir.as_deref()),
        Path::to_path_buf,
    );
    let file = dir.join(format!("{}.campath.xml", slug(&path.name)));
    let result = write_campath(path, rate)
        .map_err(anyhow::Error::from)
        .and_then(|xml| {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&file, xml)?;
            Ok(())
        });
    rec.export = Some(match result {
        Ok(()) => Notice::Info(format!("Exported {}", file.display())),
        Err(e) => Notice::Error(format!("Export failed: {e:#}")),
    });
}

/// What a render is called while it runs: the one shot's name, or how many
/// of each.
/// The paths and POV shots a render of `scope` records.
pub fn render_scope(
    scope: RenderScope,
    doc: &Document,
    sel: &Selection,
) -> (Vec<CameraPath>, Vec<PovShot>) {
    match scope {
        RenderScope::All => (doc.paths.clone(), doc.shots.clone()),
        RenderScope::Queued => (
            doc.paths.iter().filter(|p| !p.left_out).cloned().collect(),
            doc.shots.iter().filter(|s| !s.left_out).cloned().collect(),
        ),
        // A selected POV shot is "this shot"; otherwise the active path.
        RenderScope::Selected => match sel.active_shot(doc) {
            Some(shot) => (vec![], vec![shot.clone()]),
            None => (sel.active(doc).cloned().into_iter().collect(), vec![]),
        },
    }
}

/// What a render of `scope` records, in the shot list's order (project
/// version 5): the batch's folders are numbered as the list shows them.
pub fn render_order(scope: RenderScope, doc: &Document, sel: &Selection) -> Vec<ShotKind> {
    use crate::project::Item;
    let kind = |item| match item {
        Item::Path(i) => ShotKind::Path(doc.paths[i].clone()),
        Item::Shot(i) => ShotKind::Pov(doc.shots[i].clone()),
    };
    match scope {
        RenderScope::Selected => {
            let (paths, shots) = render_scope(scope, doc, sel);
            ShotKind::ordered(&paths, &shots)
        }
        RenderScope::All => doc.ordered().into_iter().map(kind).collect(),
        RenderScope::Queued => doc
            .ordered()
            .into_iter()
            .filter(|&item| match item {
                Item::Path(i) => !doc.paths[i].left_out,
                Item::Shot(i) => !doc.shots[i].left_out,
            })
            .map(kind)
            .collect(),
    }
}

/// Add a render that just ended to [`Recorder::past`]. Refusals before
/// anything started (no folder) aren't renders and aren't kept.
fn remember_past(mut rec: ResMut<Recorder>) {
    let stage = rec.stage();
    let ended = match &stage {
        RenderStage::Finished { .. } | RenderStage::Failed { dir: Some(_), .. } => true,
        // A refused test still ends: `crate::look_test` lists it.
        RenderStage::Failed { dir: None, .. } => rec.test,
        RenderStage::Idle => false,
        _ => {
            rec.remembered = false;
            return;
        }
    };
    if !ended || rec.remembered {
        return;
    }
    rec.remembered = true;
    // A look test is shown by `crate::look_test`, not kept as a render.
    if rec.test {
        rec.test_done = Some(stage);
        return;
    }
    let label = rec.label.clone();
    let demo = rec.demo.clone();
    let retry = failed_takes(&stage, &rec.takes);
    rec.past.insert(
        0,
        PastRender {
            demo,
            retry,
            label,
            ended: Instant::now(),
            stage,
        },
    );
    rec.past.truncate(PAST_RENDERS);
}

pub fn render_label(paths: &[CameraPath], shots: &[PovShot]) -> String {
    match (paths, shots) {
        ([one], []) => one.name.clone(),
        ([], [one]) => one.name.clone(),
        _ => crate::ui::scope_words(paths.len(), shots.len()),
    }
}

/// A file-name-safe version of a path name.
pub fn slug(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    if s.is_empty() { "path".into() } else { s }
}

/// One shot's verdict in a line, and its problems.
pub fn shot_verdict(s: &ShotResult) -> (bool, String, Vec<String>) {
    match &s.state {
        RenderState::Finished(r) => {
            let problems = r.problems();
            let pass = problems.is_empty();
            let word = if pass {
                "PASS".to_string()
            } else {
                format!("FAIL ({} problem(s))", problems.len())
            };
            (pass, format!("\"{}\": {word}", s.name), problems)
        }
        RenderState::Failed(e) => (false, format!("\"{}\": FAIL", s.name), vec![e.clone()]),
        RenderState::Running => (false, format!("\"{}\": not finished", s.name), Vec::new()),
    }
}

/// The report as lines of text, for the UI and `--render`.
pub fn report_lines(r: &RenderReport) -> Vec<String> {
    let frames = format!(
        "Frames: {} recorded, {} expected ({} clock receipts)",
        r.frames, r.expected_frames, r.clock_frames
    );
    let mut l = if r.pov {
        vec![
            frames,
            format!(
                "Recorded t {:.4} to {:.4} s (shot {:.4} to {:.4} s)",
                r.first_frame, r.last_frame, r.start_time, r.end_time
            ),
            "View: on the player's eyes every frame, apart from CS2's short dip after a landing"
                .into(),
        ]
    } else {
        vec![frames]
    };
    if !r.pov {
        l.extend([
        format!(
            "Recorded t {:.4} to {:.4} s (keys {:.4} to {:.4} s)",
            r.first_frame, r.last_frame, r.start_time, r.end_time
        ),
        format!(
            "Lead-in: {:.2} frames before the first key",
            r.lead_in_frames
        ),
        format!(
            "Pose vs preview: position {:.4} u (limit {MAX_POS_ERROR}), angle {:.4}° (limit {MAX_ANGLE_ERROR_DEG}), FOV {:.4}° (limit {MAX_FOV_ERROR})",
            r.max_pos_error, r.max_angle_error, r.max_fov_error
        ),
        ]);
        if let Some(t) = r.worst_frame {
            l.push(format!("Worst frame at t {t:.4} s"));
        }
    }
    l.push(format!(
        "Clock drift: {:.3} ticks (limit {MAX_CLOCK_DRIFT_TICKS})",
        r.max_clock_drift
    ));
    l.push(format!(
        "Frame step error: {:.3} frames (limit {MAX_STEP_ERROR_FRAMES})",
        r.max_step_error
    ));
    if !r.pov {
        l.push(if r.roundtrip.is_empty() {
            "HLAE round trip: identical".into()
        } else {
            format!("HLAE round trip: {} differences", r.roundtrip.len())
        });
    }
    if let Some(seq) = &r.sequence {
        l.push(format!(
            "Frames: {} {} files in {}",
            seq.frames,
            seq.ext.to_uppercase(),
            seq.dir.display()
        ));
    }
    if let Some(n) = r.tga_deleted {
        l.push(format!(
            "Deleted {n} TGA files after converting them to PNG"
        ));
    }
    if let Some(e) = &r.png_error {
        l.push(format!("PNGs not made: {e}"));
    }
    if let Some(n) = r.frames_deleted {
        l.push(format!("Deleted {n} frame files after making the video"));
    }
    if let Some(v) = &r.video {
        l.push(format!("Video: {}", v.display()));
    } else if let Some(e) = &r.video_error {
        l.push(format!("Video not made: {e}"));
    } else if let (Some(t), None) = (&r.take, &r.sequence) {
        l.push(format!("Take: {} (no video file found)", t.display()));
    }
    if r.graded {
        l.push("Colour grade: applied to every frame".into());
    } else if let Some(e) = &r.grade_error {
        l.push(format!("Colour grade not applied: {e}"));
    }
    if r.crosshair_drawn {
        l.push("Crosshair: drawn on every frame".into());
    } else if let Some(e) = &r.crosshair_error {
        l.push(format!("Crosshair not drawn: {e}"));
    }
    if r.audio_muxed {
        l.push("Sound: added to the video".into());
    } else if let Some(e) = &r.audio_error {
        l.push(format!("Sound not added: {e}"));
    } else if let Some(a) = &r.audio {
        l.push(format!("Sound: {}", a.display()));
    }
    l
}

/// The settings guard's result in words. File names only: the folders name
/// the Steam account.
pub fn guard_line(g: &GuardStage) -> Option<String> {
    let name = |p: &PathBuf| {
        p.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    };
    match g {
        GuardStage::Idle => None,
        GuardStage::Waiting(n) => Some(format!(
            "Game settings: {n} file(s) copied; checked once CS2 closes"
        )),
        GuardStage::Restored(files) if files.is_empty() => Some("Game settings: unchanged".into()),
        GuardStage::Restored(files) => Some(format!(
            "Game settings: put back {}",
            files.iter().map(name).collect::<Vec<_>>().join(", ")
        )),
        GuardStage::Left => {
            Some("Game settings: CS2 was left open; they go back once it closes".into())
        }
        GuardStage::Failed(e) => Some(format!(
            "Game settings: the first try to put them back failed ({}); Sightline tries again by \
             itself; the log says how that went",
            crate::log_file::redact_accounts(e)
        )),
    }
}

/// A headless render's last word on the settings, once nothing is still
/// being put back, and whether they are as they were. `copy_left`: where this
/// Sightline's copy still is, if it is.
fn settings_end(
    g: &GuardStage,
    copy_left: Option<&Path>,
    waiter: Option<WaiterEnd>,
) -> (Option<String>, bool) {
    if !matches!(g, GuardStage::Failed(_) | GuardStage::Left) {
        return (guard_line(g), true);
    }
    if let Some(dir) = copy_left {
        let line = format!(
            "Game settings: NOT put back (the log says why); the copy is in {}, and Sightline \
             puts it back at its next start",
            dir.display()
        );
        return (Some(line), false);
    }
    let (line, back) = match waiter {
        Some(WaiterEnd::PutBack) => ("put back, later than usual", true),
        Some(WaiterEnd::LeftAlone) => (
            "left as they are, because another CS2 may have changed them; the log says where the \
             copies from before are",
            false,
        ),
        Some(WaiterEnd::TakenOver) | None => (
            "nothing is left to put back; this Sightline didn't see it happen, and another \
             Sightline's log may say more",
            false,
        ),
    };
    (Some(format!("Game settings: {line}")), back)
}

#[derive(Resource, Default)]
struct Headless {
    started: bool,
    reported: bool,
    waiting_said: bool,
    /// The exit has been asked for.
    done: bool,
    code: u8,
}

fn headless_render(
    mut h: ResMut<Headless>,
    cfg: Res<AppConfig>,
    status: Res<DemoStatus>,
    rec: Res<Recorder>,
    models: Res<crate::player_models::PlayerModels>,
    mut start: MessageWriter<StartRender>,
    mut exit: MessageWriter<AppExit>,
) {
    if h.done {
        return;
    }
    if !h.started {
        match &*status {
            DemoStatus::Ready { patch, .. } => {
                h.started = true;
                println!("demo patch: {patch}");
                if let Some(w) = patch.warning() {
                    // Warn only: CS2 decides whether it plays the demo.
                    println!("  warning: {w}");
                }
                start.write(StartRender {
                    test: false,
                    scope: if cfg.0.render_all {
                        RenderScope::All
                    } else {
                        RenderScope::Selected
                    },
                });
            }
            DemoStatus::Failed { error, .. } => {
                eprintln!("render: the demo did not load: {error}");
                h.done = true;
                exit.write(AppExit::from_code(2));
            }
            // `main` refuses `--render` without a demo, so `NoDemo` only
            // means the load hasn't started yet.
            DemoStatus::NoDemo | DemoStatus::Loading { .. } => {}
        }
        return;
    }
    if !h.reported {
        match rec.stage() {
            RenderStage::Finished { dir, report } => {
                h.reported = true;
                println!("render folder: {}", dir.display());
                let n = report.shots.len();
                let mut failed = 0;
                for (i, s) in report.shots.iter().enumerate() {
                    let (pass, line, problems) = shot_verdict(s);
                    println!("shot {}/{n} {line}", i + 1);
                    if let RenderState::Finished(r) = &s.state {
                        for l in report_lines(r) {
                            println!("  {l}");
                        }
                    }
                    for p in &problems {
                        println!("  problem: {p}");
                    }
                    failed += usize::from(!pass);
                }
                for note in &report.notes {
                    println!("note: {note}");
                }
                if report.passed() {
                    println!("PASS: every shot matches the preview");
                } else {
                    println!("FAIL: {failed} of {n} shot(s)");
                    h.code = 1;
                }
            }
            RenderStage::Failed { dir, error } => {
                h.reported = true;
                if let Some(d) = dir {
                    eprintln!("render folder: {}", d.display());
                }
                eprintln!("FAIL: {error}");
                h.code = 1;
            }
            _ => return,
        }
    }
    // A player model export still going would leave its CLI and scratch
    // folder behind: stop it, and quit once it has cleaned up.
    if models.exporting() {
        models.cancel();
        return;
    }
    // Quit only once the game's settings are back.
    match rec.guard() {
        g if matches!(g, GuardStage::Waiting(_)) || crate::preview::putting_back() => {
            if !h.waiting_said {
                h.waiting_said = true;
                println!("waiting until CS2 has closed and its settings are back");
            }
            return;
        }
        g => {
            let dir = default_pending_dir();
            let left = sightline_hlae::guard::own_pending(&dir).map(|_| dir.as_path());
            let (line, back) = settings_end(&g, left, crate::preview::waiter_end());
            if let Some(line) = line {
                println!("{line}");
            }
            // A CS2 that was left open is a failed render anyway.
            if !back || matches!(g, GuardStage::Left) {
                h.code = 1;
            }
        }
    }
    h.done = true;
    exit.write(if h.code == 0 {
        AppExit::Success
    } else {
        AppExit::from_code(h.code)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_headless_render_says_put_back_only_when_they_are() {
        let failed = GuardStage::Failed("held".into());
        let end = |g: &GuardStage, left, waiter| {
            let (line, back) = settings_end(g, left, waiter);
            (line.unwrap_or_default().contains("put back,"), back)
        };
        assert_eq!(end(&failed, None, Some(WaiterEnd::PutBack)), (true, true));
        assert_eq!(
            end(&failed, None, Some(WaiterEnd::LeftAlone)),
            (false, false)
        );
        assert_eq!(
            end(&failed, None, Some(WaiterEnd::TakenOver)),
            (false, false)
        );
        assert_eq!(end(&failed, None, None), (false, false));
        let dir = Some(Path::new("guard"));
        for waiter in [None, Some(WaiterEnd::PutBack)] {
            assert_eq!(end(&failed, dir, waiter), (false, false));
            assert_eq!(end(&GuardStage::Left, dir, waiter), (false, false));
        }
        assert!(settings_end(&GuardStage::Restored(Vec::new()), None, None).1);
        assert_eq!(settings_end(&GuardStage::Idle, None, None), (None, true));
    }

    #[test]
    fn cs2_is_closed_by_its_process_id_only_and_never_by_name() {
        let s = Duration::from_secs;
        // No process id: never closed (by name it could be the user's CS2).
        assert_eq!(close_step(None, None, None), CloseStep::GiveUp);
        assert_eq!(close_step(None, Some(s(60)), None), CloseStep::GiveUp);
        // Asked first, forced after the grace, then given up on.
        assert_eq!(close_step(Some(9), None, None), CloseStep::Ask(9));
        assert_eq!(close_step(Some(9), Some(s(3)), None), CloseStep::Wait);
        assert_eq!(close_step(Some(9), Some(s(11)), None), CloseStep::Force(9));
        assert_eq!(
            close_step(Some(9), Some(s(15)), Some(s(4))),
            CloseStep::Wait
        );
        assert_eq!(
            close_step(Some(9), Some(s(25)), Some(s(11))),
            CloseStep::GiveUp
        );
    }

    #[test]
    fn a_batch_records_in_the_shot_lists_order_leaving_out_unticked() {
        use sightline_core::Tick;
        let mut doc = Document::default();
        for (name, t) in [("late", 900), ("early", 100), ("middle", 500)] {
            doc.shots.push(PovShot::new(
                name,
                7,
                Tick::from_int(t),
                Tick::from_int(t + 64),
            ));
        }
        doc.tidy(None);
        // Time order first, then "late" moved to the top.
        doc.move_step(crate::project::Item::Shot(0), false);
        doc.move_step(crate::project::Item::Shot(0), false);
        doc.shots[2].left_out = true;
        let names = |scope| {
            render_order(scope, &doc, &Selection::default())
                .iter()
                .map(|k| k.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(RenderScope::All), ["late", "early", "middle"]);
        assert_eq!(names(RenderScope::Queued), ["late", "early"]);
    }

    #[test]
    fn render_env_checks_in_the_background_and_resets_on_a_new_folder() {
        let installs = InstallPaths::default();
        let a = std::env::temp_dir();
        let b = a.join("sightline-env-test-missing");
        let mut env = RenderEnv::default();
        env.refresh(&a, &installs);
        assert!(!env.ready);
        let start = Instant::now();
        while !env.ready {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "check never came back"
            );
            std::thread::sleep(Duration::from_millis(5));
            env.refresh(&a, &installs);
        }
        assert!(
            env.free.is_some(),
            "the temp folder's volume has free space"
        );
        // Another folder: not ready until its own check is back.
        env.refresh(&b, &installs);
        assert!(!env.ready);
        while !env.ready {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "check never came back"
            );
            std::thread::sleep(Duration::from_millis(5));
            env.refresh(&b, &installs);
        }
    }

    #[test]
    fn only_finished_frames_without_a_video_need_ffmpeg() {
        use sightline_hlae::output::Sequence;
        let frames = RenderReport {
            sequence: Some(Sequence {
                dir: "t/screen".into(),
                frames: 3,
                ext: "tga".into(),
            }),
            ..Default::default()
        };
        let stage = |r: RenderReport| RenderStage::Finished {
            dir: "b".into(),
            report: Box::new(BatchReport {
                shots: vec![ShotResult {
                    name: "a".into(),
                    dir: "b/01-a".into(),
                    state: RenderState::Finished(Box::new(r)),
                }],
                notes: vec![],
                restored: true,
            }),
        };
        assert!(needs_video(&stage(frames.clone())));
        let made = RenderReport {
            video: Some("t/video.mp4".into()),
            ..frames
        };
        assert!(!needs_video(&stage(made)));
        assert!(!needs_video(&stage(RenderReport::default())));
        assert!(!needs_video(&RenderStage::Failed {
            dir: None,
            error: String::new(),
        }));
    }

    #[test]
    fn slugs_are_file_safe() {
        assert_eq!(slug("Door shot #2"), "Door_shot__2");
        assert_eq!(slug(""), "path");
        assert_eq!(slug(&"x".repeat(60)).len(), 40);
    }

    #[test]
    fn report_lines_name_every_check() {
        let r = RenderReport {
            frames: 241,
            expected_frames: 241,
            clock_frames: 241,
            worst_frame: Some(32.5),
            lead_in_frames: 2.5,
            ..RenderReport::default()
        };
        let text = report_lines(&r).join("\n");
        for word in [
            "Frames: 241",
            "Lead-in: 2.50",
            "Pose vs preview",
            "Clock drift",
            "Frame step",
            "round trip",
        ] {
            assert!(text.contains(word), "{word} missing from\n{text}");
        }
    }

    #[test]
    fn retry_skips_completed_takes_and_refuses_mismatched_receipts() {
        let input = [
            ShotKind::Path(CameraPath::new("First")),
            ShotKind::Path(CameraPath::new("Second")),
        ];
        let mut report = BatchReport::default();
        report.shots.push(ShotResult {
            name: "First".into(),
            dir: PathBuf::new(),
            state: RenderState::Finished(Box::new(RenderReport {
                video: Some("video.mp4".into()),
                ..Default::default()
            })),
        });
        report.shots.push(ShotResult {
            name: "Second".into(),
            dir: PathBuf::new(),
            state: RenderState::Failed("failed".into()),
        });
        let stage = RenderStage::Finished {
            dir: PathBuf::new(),
            report: Box::new(report),
        };
        assert_eq!(failed_takes(&stage, &input), input[1..]);
        assert!(failed_takes(&stage, &input[..1]).is_empty());
        assert!(failed_takes(&stage, &[input[1].clone(), input[0].clone()]).is_empty());
    }

    #[test]
    fn shot_verdicts_and_guard_lines() {
        let failed = ShotResult {
            name: "Door".into(),
            dir: PathBuf::new(),
            state: RenderState::Failed("the seek did not land".into()),
        };
        let (pass, line, problems) = shot_verdict(&failed);
        assert!(!pass);
        assert_eq!(line, "\"Door\": FAIL");
        assert_eq!(problems, ["the seek did not land"]);

        assert_eq!(guard_line(&GuardStage::Idle), None);
        let put_back = GuardStage::Restored(vec![
            PathBuf::from("userdata").join("1").join("cs2_video.txt"),
        ]);
        let line = guard_line(&put_back).unwrap();
        assert_eq!(line, "Game settings: put back cs2_video.txt");
        assert!(!line.contains("userdata"), "no account folders");
    }

    #[test]
    fn pace_tells_the_time_left_once_frames_come_in() {
        let p = |done| FrameProgress { done, total: 600 };
        let mut pace = Pace::default();
        // CS2 loading the demo: nothing yet, and it doesn't count.
        assert_eq!(pace.left(20.0, p(0)), None);
        assert_eq!(pace.left(25.0, p(60)), None, "first report");
        assert_eq!(pace.left(26.0, p(90)), None, "not settled yet");
        // 120 frames in 4 s: 30 a second, 420 to go.
        assert_eq!(pace.left(29.0, p(180)), Some(14.0));
        // A file read half-written counts as no change.
        assert_eq!(pace.left(31.0, p(0)), Some(420.0 * 6.0 / 120.0));
        assert_eq!(pace.left(35.0, p(600)), Some(0.0));
        let mut stuck = Pace::default();
        stuck.left(0.0, p(60));
        assert_eq!(stuck.left(10.0, p(60)), None, "no frames since");
    }

    #[test]
    fn only_running_stages_are_busy() {
        assert!(!RenderStage::Idle.busy());
        assert!(RenderStage::Preparing.busy());
        assert!(
            RenderStage::Recording {
                dir: PathBuf::new(),
                shots: 2,
                finished: 1,
                frames: FrameProgress::default(),
                left: None,
            }
            .busy()
        );
        assert!(
            !RenderStage::Failed {
                dir: None,
                error: String::new()
            }
            .busy()
        );
        let rec = Recorder::default();
        assert!(!rec.busy());
        set(&rec.shared.guard, GuardStage::Waiting(2));
        assert!(rec.busy(), "still waiting to put the settings back");
    }
}
