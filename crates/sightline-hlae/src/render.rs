//! Render settings, render folders and the receipt check (research §12).
//!
//! A render is a batch of one or more shots (camera paths), recorded in
//! one CS2 launch. It is one folder under Sightline's render root (never the
//! game folder):
//!
//! ```text
//! <root>\<path name, or "batch">-<unix seconds>\
//!   batch.json                  this RenderBatch, so a render can be re-checked
//!   render.js                   the mirv-script (crate::script)
//!   done.campath.xml | failed-<why>.campath.xml
//!   restored.campath.xml        the script put the cvars back
//!   note-<what>.campath.xml     things the report mentions
//!   01-<path name>\             one folder per shot, in recording order
//!     job.json                  this shot's RenderJob
//!     shot.campath.xml          the path, exported with hold on
//!     roundtrip.campath.xml     HLAE's save of shot.campath.xml
//!     receipt_view.campath.xml  the view the game rendered, per frame
//!     receipt_clock.campath.xml demo time / tick / curtime, per frame
//!     done.campath.xml | failed-<why>.campath.xml
//!     take\take0000\           HLAE's recording:
//!       video.mp4                a video preset's file, or
//!       00000.tga, ...           an image sequence (research §15)
//!       audio.wav                HLAE's sound, beside either
//!       video.mp4 | video.avi    made from the sequence after CS2 closes
//!       ffmpeg.log               FFmpeg's output for that
//!   02-<path name>\ ...
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sightline_core::path::{CamPose, CameraPath};
use sightline_core::quat::Quaternion;
use sightline_core::time::TickRate;

use crate::Cs2CommandLine;
use crate::campath::{self, CampathFile};
use crate::cfg::{self, Verdict};
use crate::cmdline::{WINDOW_HEIGHT, WINDOW_WIDTH, window_size_problem};
use crate::output::{FramesVideo, ImageType, RenderFormat, Sequence};
use crate::script::{self, CvarSet, LEAD_IN_FRAMES, ScriptConfig, ShotConfig, XRAY_CVAR};

pub const BATCH: &str = "batch.json";
pub const JOB: &str = "job.json";
pub const SHOT: &str = "shot.campath.xml";
pub const SCRIPT: &str = "render.js";
pub const ROUNDTRIP: &str = "roundtrip.campath.xml";
pub const RECEIPT_VIEW: &str = "receipt_view.campath.xml";
pub const RECEIPT_CLOCK: &str = "receipt_clock.campath.xml";
pub const DONE: &str = "done.campath.xml";
pub const RESTORED: &str = "restored.campath.xml";
pub const TAKE: &str = "take";

/// HLAE's default `mirv_streams record screen settings` choice
/// (`RecordingSettings.cpp` L29): FFmpeg, yuv420p, `video.mp4` in the take.
pub const DEFAULT_PRESET: &str = "afxFfmpegYuv420p";

/// Pass limits for [`RenderReport::problems`].
pub const MAX_POS_ERROR: f64 = 0.05;
pub const MAX_ANGLE_ERROR_DEG: f64 = 0.05;
pub const MAX_FOV_ERROR: f64 = 0.05;
pub const MAX_CLOCK_DRIFT_TICKS: f64 = 0.5;
/// A frame step may be off by this fraction of a frame.
pub const MAX_STEP_ERROR_FRAMES: f64 = 0.1;
pub const MAX_FRAME_COUNT_ERROR: usize = 2;
/// The first frame may come this fraction of a frame after the first key.
pub const MAX_LATE_START_FRAMES: f64 = 0.01;
/// Two campath files agree to `%f` precision.
const XML_EPS: f64 = 1.5e-6;

/// How to record, saved in the project file. Every field has a default, so
/// older project files still load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderSettings {
    /// Recorded frames per second of demo time (`mirv_streams record fps`,
    /// which fixes `host_framerate` while recording).
    pub fps: f64,
    /// Ticks the demo plays before the first key.
    pub preroll_ticks: u32,
    /// `mirv_streams record screen settings <preset>`; `None` keeps what
    /// HLAE or the configs set.
    pub preset: Option<String>,
    /// Console commands run once before the first shot, after the configs.
    pub commands: Vec<String>,
    /// Quit CS2 a few seconds after the last take is written.
    pub quit_after: bool,
    /// CS2's window size. The game is always windowed (`-sw`).
    pub width: u32,
    pub height: u32,
    /// Turn off player outlines through walls (`spec_show_xray 0`) and put
    /// the old value back afterwards.
    pub hide_xray: bool,
    /// The user's own `.cfg` files, run in order before the commands
    /// (`crate::cfg`).
    pub configs: Vec<PathBuf>,
    /// Where render folders go; `None` uses the app's default.
    pub output_dir: Option<PathBuf>,
    /// The image type when [`preset`](Self::preset) is `afxClassic`
    /// (`mirv_streams record format`, PNG recorded as TGA; research §15).
    pub image_type: ImageType,
    /// For an image sequence: make this video from the frames after CS2
    /// closes, with HLAE's FFmpeg.
    pub frames_video: Option<FramesVideo>,
    /// After that video is made, delete the frames it was made from.
    pub delete_frames: bool,
    /// For PNG: keep the TGA frames HLAE recorded once they are converted.
    pub keep_tga: bool,
    /// What of CS2's HUD is recorded (research §17).
    pub hud: HudMode,
    /// Hide the names and team markers over players
    /// (`cl_drawhud_force_teamid_overhead -1`).
    pub hide_overhead: bool,
    /// Hide CS2's build number and date (`r_show_build_info 0`, research
    /// §16).
    pub hide_build_info: bool,
    /// Hide the FPS and ping readouts (`cl_hud_telemetry_*_show 0`).
    pub hide_telemetry: bool,
    /// Hide the demo playback bar and the TrueView row
    /// ([`script::HIDDEN_PANELS`]).
    pub hide_demo_panels: bool,
}

/// What of CS2's HUD is recorded. The options are set after the configs
/// and commands, so they win (research §17).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HudMode {
    /// `cl_drawhud 0`, `cl_drawhud_force_deathnotices -1`.
    #[default]
    Hidden,
    /// `cl_drawhud 0`, `cl_drawhud_force_deathnotices 1`: only the kill
    /// feed.
    KillFeed,
    /// Leave the HUD as CS2, the configs and the commands have it.
    Game,
}

impl HudMode {
    pub const ALL: [Self; 3] = [Self::Hidden, Self::KillFeed, Self::Game];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::KillFeed => "Kill feed only",
            Self::Game => "As CS2 has it",
        }
    }
}

/// The cvars behind the recording options (research §17).
pub const DRAW_HUD_CVAR: &str = "cl_drawhud";
pub const DEATH_NOTICES_CVAR: &str = "cl_drawhud_force_deathnotices";
pub const OVERHEAD_CVAR: &str = "cl_drawhud_force_teamid_overhead";
pub const BUILD_INFO_CVAR: &str = "r_show_build_info";
pub const FRAMETIME_CVAR: &str = "cl_hud_telemetry_frametime_show";
pub const PING_CVAR: &str = "cl_hud_telemetry_ping_show";

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            fps: 60.0,
            preroll_ticks: 128,
            preset: Some(DEFAULT_PRESET.to_string()),
            commands: Vec::new(),
            quit_after: true,
            width: WINDOW_WIDTH,
            height: WINDOW_HEIGHT,
            hide_xray: true,
            configs: Vec::new(),
            output_dir: None,
            image_type: ImageType::default(),
            frames_video: None,
            delete_frames: false,
            keep_tga: false,
            hud: HudMode::default(),
            hide_overhead: true,
            hide_build_info: true,
            hide_telemetry: true,
            hide_demo_panels: true,
        }
    }
}

impl RenderSettings {
    pub fn validate(&self) -> Result<()> {
        if !(self.fps.is_finite() && self.fps > 0.0 && self.fps <= 1000.0) {
            bail!("fps must be between 0 and 1000, not {}", self.fps);
        }
        if let Some(p) = &self.preset
            && (p.is_empty() || !p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            bail!("encoder preset {p:?} must be a plain name like {DEFAULT_PRESET}");
        }
        if let Some(c) = self.commands.iter().find(|c| c.contains(['\n', '\r'])) {
            bail!("console command {c:?} spans lines; give one command per entry");
        }
        if let Some(p) = window_size_problem(self.width, self.height) {
            bail!("{p}");
        }
        Ok(())
    }

    /// The window's width over its height.
    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    /// The cvars the recording options set, in the order they are set.
    pub fn options(&self) -> Vec<CvarSet> {
        let set = |name: &str, value: i32, what: &str| CvarSet {
            name: name.into(),
            value,
            what: what.into(),
        };
        let mut out = Vec::new();
        match self.hud {
            HudMode::Hidden => {
                out.push(set(DRAW_HUD_CVAR, 0, "the HUD"));
                out.push(set(DEATH_NOTICES_CVAR, -1, "the kill feed"));
            }
            HudMode::KillFeed => {
                out.push(set(DRAW_HUD_CVAR, 0, "the HUD"));
                out.push(set(DEATH_NOTICES_CVAR, 1, "the kill feed"));
            }
            HudMode::Game => {}
        }
        if self.hide_overhead {
            out.push(set(OVERHEAD_CVAR, -1, "names over players"));
        }
        if self.hide_build_info {
            out.push(set(BUILD_INFO_CVAR, 0, "the build number"));
        }
        if self.hide_telemetry {
            out.push(set(FRAMETIME_CVAR, 0, "the FPS readout"));
            out.push(set(PING_CVAR, 0, "the ping readout"));
        }
        out
    }
}

/// The commands a render runs before its first shot, from the configs and
/// the Commands box, and the ones it skips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Commands {
    pub run: Vec<String>,
    /// `"<file>:<line>: <command> (<reason>)"`.
    pub skipped: Vec<String>,
    /// How many lines define or call an alias (their contents aren't
    /// checked).
    pub aliases: usize,
}

impl Commands {
    /// Read the configs and the Commands box, in that order.
    pub fn gather(settings: &RenderSettings) -> Result<Self> {
        let mut out = Self::default();
        let mut aliases = Vec::new();
        let take = |source: &str, cmds: Vec<cfg::CfgCommand>, out: &mut Self| {
            for c in cmds {
                if c.alias {
                    out.aliases += 1;
                }
                match c.verdict {
                    Verdict::Run => out.run.push(c.text),
                    Verdict::Skip(why) => out
                        .skipped
                        .push(format!("{source}:{}: {} ({why})", c.line, c.text)),
                }
            }
        };
        for path in &settings.configs {
            let cmds = cfg::read_cfg(path, &mut aliases)?;
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into(),
            );
            take(&name, cmds, &mut out);
        }
        for (i, line) in settings.commands.iter().enumerate() {
            let mut cmds = cfg::parse(line, &mut aliases);
            for c in &mut cmds {
                c.line = i + 1;
            }
            take("Commands", cmds, &mut out);
        }
        Ok(out)
    }

    /// First words of the commands that run, once each, plus the X-ray cvar
    /// when it is hidden: what the script saves and puts back.
    pub fn cvars(&self, hide_xray: bool) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let words = self.run.iter().map(|c| cfg::first_word(c));
        let xray = hide_xray.then(|| XRAY_CVAR.to_string());
        for w in words.chain(xray) {
            if !w.is_empty() && w != "alias" && !names.contains(&w) {
                names.push(w);
            }
        }
        names
    }
}

/// One shot of a batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderJob {
    pub dir: PathBuf,
    /// The path as exported (hold on, so edge frames never show the game's
    /// own view).
    pub path: CameraPath,
    pub tick_rate: f64,
    pub fps: f64,
    pub shot: ShotConfig,
}

impl RenderJob {
    /// Write a shot folder `dir` (which must exist) for `path`.
    fn prepare(
        path: &CameraPath,
        rate: TickRate,
        settings: &RenderSettings,
        dir: PathBuf,
    ) -> Result<Self> {
        let (first, last) = path
            .tick_range()
            .with_context(|| format!("camera path {:?} has no keys", path.name))?;
        let mut shot = path.clone();
        shot.hold = true;
        let xml = campath::write_campath(&shot, rate)?;
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let preroll_tick = (first.0.floor() as i64 - i64::from(settings.preroll_ticks)).max(0);
        let config = ShotConfig {
            dir: dir.to_string_lossy().into_owned(),
            shot: file(SHOT),
            roundtrip: file(ROUNDTRIP),
            receipt_view: file(RECEIPT_VIEW),
            receipt_clock: file(RECEIPT_CLOCK),
            record_dir: file(TAKE),
            preroll_tick,
            start_tick: first.0,
            start_time: rate.seconds(first),
            end_time: rate.seconds(last),
        };
        let job = Self {
            dir,
            path: shot,
            tick_rate: rate.hz(),
            fps: settings.fps,
            shot: config,
        };
        write(&job.dir.join(SHOT), &xml)?;
        write(
            &job.dir.join(JOB),
            &serde_json::to_string_pretty(&job).expect("RenderJob serialises"),
        )?;
        Ok(job)
    }

    /// Re-open a shot folder.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut job: Self = read_json(&dir.join(JOB))?;
        job.path.normalize();
        Ok(job)
    }

    /// Where this shot is. A shot with no marker is still to come.
    pub fn poll(&self) -> RenderState {
        if let Some(code) = failure(&self.dir) {
            return RenderState::Failed(failure_text(&code));
        }
        if !self.dir.join(DONE).is_file() {
            return RenderState::Running;
        }
        match self.report() {
            Ok(r) => RenderState::Finished(Box::new(r)),
            Err(e) => RenderState::Failed(format!("{e:#}")),
        }
    }

    fn read(&self, name: &str) -> Result<CampathFile> {
        let p = self.dir.join(name);
        let xml = fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
        campath::read_campath(&xml).with_context(|| format!("reading {}", p.display()))
    }

    /// Compare the receipts with the preview.
    pub fn report(&self) -> Result<RenderReport> {
        let rate = TickRate::new(self.tick_rate).context("bad tick rate in job.json")?;
        let eval = self
            .path
            .evaluator(rate)
            .context("the job's camera path can't be evaluated")?;
        let ours = self.read(SHOT)?;
        let roundtrip = match self.read(ROUNDTRIP) {
            Ok(hlae) => roundtrip_differences(&ours, &hlae),
            Err(e) => vec![format!("{e:#}")],
        };
        let view = self.read(RECEIPT_VIEW)?;
        let clock = self.read(RECEIPT_CLOCK)?;
        if view.points.is_empty() {
            bail!("CS2 recorded no frames");
        }

        let first_frame = view.points[0].t;
        let mut r = RenderReport {
            frames: view.points.len(),
            expected_frames: expected_frames(first_frame, self.shot.end_time, self.fps),
            start_time: self.shot.start_time,
            end_time: self.shot.end_time,
            first_frame,
            last_frame: view.points[view.points.len() - 1].t,
            lead_in_frames: (self.shot.start_time - first_frame) * self.fps,
            roundtrip,
            ..RenderReport::default()
        };
        for p in &view.points {
            let want = eval
                .eval_seconds(p.t)
                .expect("hold is on, so every time has a pose");
            let got = CamPose {
                pos: p.pos,
                rot: p.rot,
                fov: p.fov,
            };
            let e = pose_error(&want, &got);
            if e.angle_deg > r.max_angle_error || e.pos > r.max_pos_error {
                r.worst_frame = Some(p.t);
            }
            r.max_pos_error = r.max_pos_error.max(e.pos);
            r.max_angle_error = r.max_angle_error.max(e.angle_deg);
            r.max_fov_error = r.max_fov_error.max(e.fov);
        }
        let step = 1.0 / self.fps;
        for w in view.points.windows(2) {
            let off = ((w[1].t - w[0].t) - step).abs() / step;
            r.max_step_error = r.max_step_error.max(off);
        }
        for p in &clock.points {
            let demo_time = p.pos[0];
            r.max_clock_drift = r.max_clock_drift.max((p.t - demo_time).abs() * rate.hz());
        }
        r.clock_frames = clock.points.len();
        r.take = find_take(&self.dir.join(TAKE));
        r.video = r.take.as_deref().and_then(find_video);
        r.sequence = r.take.as_deref().and_then(Sequence::find);
        Ok(r)
    }
}

/// A prepared batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderBatch {
    pub dir: PathBuf,
    pub settings: RenderSettings,
    /// Commands from the configs and the Commands box that were skipped.
    pub skipped: Vec<String>,
    pub script: ScriptConfig,
    /// In recording order (by first key).
    pub shots: Vec<RenderJob>,
}

impl RenderBatch {
    /// Write a render folder under `root` for `paths` on `demo`.
    pub fn prepare(
        paths: &[CameraPath],
        rate: TickRate,
        demo: &Path,
        settings: &RenderSettings,
        root: &Path,
    ) -> Result<Self> {
        settings.validate()?;
        if paths.is_empty() {
            bail!("there are no camera paths to render");
        }
        let mut order: Vec<&CameraPath> = paths.iter().collect();
        for p in &order {
            if p.tick_range().is_none() {
                bail!("camera path {:?} has no keys", p.name);
            }
            if p.evaluator(rate).is_none() {
                bail!(
                    "camera path {:?} has too few keys for its interpolation",
                    p.name
                );
            }
        }
        order.sort_by(|a, b| {
            let fa = a.tick_range().map_or(0.0, |r| r.0.0);
            let fb = b.tick_range().map_or(0.0, |r| r.0.0);
            fa.total_cmp(&fb)
        });
        let commands = Commands::gather(settings)?;

        let demo = std::path::absolute(demo).context("resolving the demo path")?;
        let name = if order.len() == 1 {
            order[0].name.as_str()
        } else {
            "batch"
        };
        let dir = new_render_dir(root, name)?;
        for p in [&demo, &dir] {
            if p.to_string_lossy().contains('"') {
                bail!(
                    "{} contains '\"', which CS2's console can't take",
                    p.display()
                );
            }
        }
        let mut shots = Vec::new();
        for (i, path) in order.into_iter().enumerate() {
            let shot_dir = dir.join(format!("{:02}-{}", i + 1, slug(&path.name)));
            fs::create_dir(&shot_dir)
                .with_context(|| format!("creating {}", shot_dir.display()))?;
            shots.push(RenderJob::prepare(path, rate, settings, shot_dir)?);
        }
        let script = ScriptConfig {
            dir: dir.to_string_lossy().into_owned(),
            demo: demo.to_string_lossy().into_owned(),
            tick_rate: rate.hz(),
            fps: settings.fps,
            lead_in: LEAD_IN_FRAMES / settings.fps,
            preset: settings.preset.clone(),
            image_format: RenderFormat::of(settings)
                .is_sequence()
                .then(|| settings.image_type.recorded().ext().to_string()),
            cvars: commands.cvars(settings.hide_xray),
            commands: commands.run,
            hide_xray: settings.hide_xray,
            hide_panels: settings.hide_demo_panels,
            options: settings.options(),
            quit_after: settings.quit_after,
            shots: shots.iter().map(|s| s.shot.clone()).collect(),
        };
        let batch = Self {
            dir,
            settings: settings.clone(),
            skipped: commands.skipped,
            script,
            shots,
        };
        write(
            &batch.dir.join(SCRIPT),
            &script::render_script(&batch.script),
        )?;
        write(
            &batch.dir.join(BATCH),
            &serde_json::to_string_pretty(&batch).expect("RenderBatch serialises"),
        )?;
        Ok(batch)
    }

    /// Re-open a render folder.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut batch: Self = read_json(&dir.join(BATCH))?;
        for s in &mut batch.shots {
            s.path.normalize();
        }
        Ok(batch)
    }

    /// CS2's command line for this render: [`Cs2CommandLine::with_window`]
    /// (always windowed, always `-insecure`) plus
    /// `+mirv_script_load "<render.js>"`.
    pub fn command_line(&self) -> Result<Cs2CommandLine> {
        let mut cmd = Cs2CommandLine::with_window(self.settings.width, self.settings.height)?;
        cmd.push("+mirv_script_load")
            .push_quoted(&self.dir.join(SCRIPT).to_string_lossy())?;
        Ok(cmd)
    }

    /// Where the batch is.
    pub fn poll(&self) -> BatchState {
        if let Some(code) = failure(&self.dir) {
            return BatchState::Failed(failure_text(&code));
        }
        if self.dir.join(DONE).is_file() {
            return BatchState::Finished(self.report());
        }
        let finished = self
            .shots
            .iter()
            .filter(|s| s.poll() != RenderState::Running)
            .count();
        BatchState::Running { finished }
    }

    /// Did the script put the cvars back?
    pub fn restored(&self) -> bool {
        self.dir.join(RESTORED).is_file()
    }

    /// Every shot's result. Call once the batch is over: a shot still
    /// running then was never finished.
    pub fn report(&self) -> BatchReport {
        let shots = self
            .shots
            .iter()
            .map(|s| ShotResult {
                name: s.path.name.clone(),
                dir: s.dir.clone(),
                state: match s.poll() {
                    RenderState::Running => {
                        RenderState::Failed("CS2 stopped before this shot was recorded".into())
                    }
                    other => other,
                },
            })
            .collect();
        let mut notes = Vec::new();
        if self.dir.join("note-xray.campath.xml").is_file() {
            notes.push(format!(
                "CS2 has no visible {XRAY_CVAR} cvar, so X-ray was left as it was"
            ));
        }
        for o in &self.script.options {
            if self
                .dir
                .join(format!("note-cvar-{}.campath.xml", o.name))
                .is_file()
            {
                notes.push(format!(
                    "CS2 has no {} cvar Sightline could set, so {} was left as it was",
                    o.name, o.what
                ));
            }
        }
        if self.dir.join("note-restore.campath.xml").is_file() {
            notes.push("some cvars could not be put back (see CS2's console)".into());
        }
        if !self.skipped.is_empty() {
            notes.push(format!(
                "{} config command(s) were skipped",
                self.skipped.len()
            ));
        }
        BatchReport {
            shots,
            notes,
            restored: self.restored(),
        }
    }
}

/// Where a batch stands.
#[derive(Clone, Debug, PartialEq)]
pub enum BatchState {
    /// `finished` shots are done or failed.
    Running {
        finished: usize,
    },
    /// The whole batch stopped (the demo didn't play).
    Failed(String),
    Finished(BatchReport),
}

/// Every shot's result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatchReport {
    pub shots: Vec<ShotResult>,
    pub notes: Vec<String>,
    /// The script put its cvars back before CS2 quit.
    pub restored: bool,
}

impl BatchReport {
    pub fn passed(&self) -> bool {
        !self.shots.is_empty()
            && self
                .shots
                .iter()
                .all(|s| matches!(&s.state, RenderState::Finished(r) if r.passed()))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShotResult {
    pub name: String,
    pub dir: PathBuf,
    pub state: RenderState,
}

/// Where a shot stands.
#[derive(Clone, Debug, PartialEq)]
pub enum RenderState {
    Running,
    Failed(String),
    Finished(Box<RenderReport>),
}

/// What the receipts say.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderReport {
    pub frames: usize,
    pub clock_frames: usize,
    /// From the first recorded frame to the last key.
    pub expected_frames: usize,
    /// Campath time of the first and last key, seconds.
    pub start_time: f64,
    pub end_time: f64,
    /// Campath time of the first and last recorded frame.
    pub first_frame: f64,
    pub last_frame: f64,
    /// Frames recorded before the first key (they hold its pose). Negative
    /// if the take started late.
    pub lead_in_frames: f64,
    /// How HLAE's save of our campath differs from it (empty: identical).
    pub roundtrip: Vec<String>,
    pub max_pos_error: f64,
    pub max_angle_error: f64,
    pub max_fov_error: f64,
    /// Campath time of the frame furthest from the preview.
    pub worst_frame: Option<f64>,
    /// Largest |campath time − demo time|, in ticks.
    pub max_clock_drift: f64,
    /// Largest |frame step − 1/fps|, in frames.
    pub max_step_error: f64,
    pub take: Option<PathBuf>,
    pub video: Option<PathBuf>,
    /// The image sequence HLAE wrote, if it wrote one (research §15).
    pub sequence: Option<Sequence>,
    /// Why making a video from the sequence failed (`crate::ffmpeg`).
    pub video_error: Option<String>,
    /// Frames deleted after the video was made.
    pub frames_deleted: Option<usize>,
    /// Why turning the TGAs into PNGs failed (`crate::ffmpeg`).
    pub png_error: Option<String>,
    /// TGA frames deleted after they were converted to PNG.
    pub tga_deleted: Option<usize>,
}

impl RenderReport {
    /// Every check that failed, in words.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        for d in &self.roundtrip {
            p.push(format!("HLAE round trip: {d}"));
        }
        if self.lead_in_frames < -MAX_LATE_START_FRAMES {
            p.push(format!(
                "the take starts {:.2} frames after the first key",
                -self.lead_in_frames
            ));
        }
        if self.max_pos_error > MAX_POS_ERROR {
            p.push(format!(
                "position off by up to {:.4} units (limit {MAX_POS_ERROR})",
                self.max_pos_error
            ));
        }
        if self.max_angle_error > MAX_ANGLE_ERROR_DEG {
            p.push(format!(
                "angle off by up to {:.4}° (limit {MAX_ANGLE_ERROR_DEG}°)",
                self.max_angle_error
            ));
        }
        if self.max_fov_error > MAX_FOV_ERROR {
            p.push(format!(
                "FOV off by up to {:.4}° (limit {MAX_FOV_ERROR}°)",
                self.max_fov_error
            ));
        }
        if self.max_clock_drift > MAX_CLOCK_DRIFT_TICKS {
            p.push(format!(
                "clock drifted {:.3} ticks from the demo (limit {MAX_CLOCK_DRIFT_TICKS})",
                self.max_clock_drift
            ));
        }
        if self.max_step_error > MAX_STEP_ERROR_FRAMES {
            p.push(format!(
                "a frame step was off by {:.3} frames (limit {MAX_STEP_ERROR_FRAMES})",
                self.max_step_error
            ));
        }
        if self.frames.abs_diff(self.expected_frames) > MAX_FRAME_COUNT_ERROR {
            p.push(format!(
                "recorded {} frames, expected about {}",
                self.frames, self.expected_frames
            ));
        }
        if self.clock_frames != self.frames {
            p.push(format!(
                "{} view receipts but {} clock receipts",
                self.frames, self.clock_frames
            ));
        }
        if let Some(seq) = &self.sequence
            && seq.frames.abs_diff(self.expected_frames) > MAX_FRAME_COUNT_ERROR
        {
            p.push(format!(
                "{} frame files, expected about {}",
                seq.frames, self.expected_frames
            ));
        }
        if self.video.is_none() && self.sequence.is_none() {
            p.push("no video or frames found in the take folder".to_string());
        }
        if let Some(e) = &self.png_error {
            p.push(format!("making the PNGs: {e}"));
        }
        if let Some(e) = &self.video_error {
            p.push(format!("making the video: {e}"));
        }
        p
    }

    pub fn passed(&self) -> bool {
        self.problems().is_empty()
    }
}

/// Frames from `first` (the first recorded frame) at `fps` up to and
/// including the first one at or after `end`, where the script ends the
/// take.
pub fn expected_frames(first: f64, end: f64, fps: f64) -> usize {
    ((end - first) * fps - 1e-6).ceil().max(0.0) as usize + 1
}

/// How far apart two poses are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoseError {
    pub pos: f64,
    /// Angle of the rotation between them, degrees.
    pub angle_deg: f64,
    pub fov: f64,
}

pub fn pose_error(a: &CamPose, b: &CamPose) -> PoseError {
    let d = [
        a.pos[0] - b.pos[0],
        a.pos[1] - b.pos[1],
        a.pos[2] - b.pos[2],
    ];
    let na = a.rot.norm();
    let nb = b.rot.norm();
    let dot = (a.rot.dot(b.rot) / (na * nb)).abs().min(1.0);
    PoseError {
        pos: (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt(),
        angle_deg: (2.0 * dot.acos()).to_degrees(),
        fov: (a.fov - b.fov).abs(),
    }
}

fn quat_close(a: Quaternion, b: Quaternion) -> bool {
    let same = [a.w - b.w, a.x - b.x, a.y - b.y, a.z - b.z];
    let flip = [a.w + b.w, a.x + b.x, a.y + b.y, a.z + b.z];
    same.iter().all(|v| v.abs() <= XML_EPS) || flip.iter().all(|v| v.abs() <= XML_EPS)
}

/// How `hlae` (HLAE's save) differs from `ours`.
pub fn roundtrip_differences(ours: &CampathFile, hlae: &CampathFile) -> Vec<String> {
    let mut d = Vec::new();
    if ours.position_interp.unwrap_or_default() != hlae.position_interp.unwrap_or_default() {
        d.push("position interpolation changed".to_string());
    }
    if ours.rotation_interp.unwrap_or_default() != hlae.rotation_interp.unwrap_or_default() {
        d.push("rotation interpolation changed".to_string());
    }
    if ours.fov_interp.unwrap_or_default() != hlae.fov_interp.unwrap_or_default() {
        d.push("FOV interpolation changed".to_string());
    }
    if ours.hold != hlae.hold {
        d.push(format!("hold {} became {}", ours.hold, hlae.hold));
    }
    if (ours.offset - hlae.offset).abs() > XML_EPS {
        d.push(format!("offset {} became {}", ours.offset, hlae.offset));
    }
    if ours.points.len() != hlae.points.len() {
        d.push(format!(
            "{} points became {}",
            ours.points.len(),
            hlae.points.len()
        ));
        return d;
    }
    let mut bad = 0;
    for (i, (a, b)) in ours.points.iter().zip(&hlae.points).enumerate() {
        let close = (a.t - b.t).abs() <= XML_EPS
            && (0..3).all(|k| (a.pos[k] - b.pos[k]).abs() <= XML_EPS)
            && (a.fov - b.fov).abs() <= XML_EPS
            && quat_close(a.rot, b.rot);
        if !close {
            bad += 1;
            if bad <= 3 {
                d.push(format!("point {i} changed: {a:?} became {b:?}"));
            }
        }
    }
    if bad > 3 {
        d.push(format!("{} more points changed", bad - 3));
    }
    d
}

/// Sightline's default render root: `%TEMP%\Sightline\renders`.
pub fn default_render_root() -> PathBuf {
    std::env::temp_dir().join("Sightline").join("renders")
}

/// A file-safe name, at most 40 characters.
fn slug(name: &str) -> String {
    let slug: String = name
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
    if slug.is_empty() { "path".into() } else { slug }
}

fn new_render_dir(root: &Path, name: &str) -> Result<PathBuf> {
    let slug = slug(name);
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let root = std::path::absolute(root).context("resolving the render folder")?;
    for n in 0.. {
        let dir = if n == 0 {
            root.join(format!("{slug}-{secs}"))
        } else {
            root.join(format!("{slug}-{secs}-{n}"))
        };
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
    }
    unreachable!()
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

/// The code of a `failed-<code>` marker file in `dir`.
fn failure(dir: &Path) -> Option<String> {
    fs::read_dir(dir).ok()?.flatten().find_map(|e| {
        if !e.path().is_file() {
            return None;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        Some(
            name.strip_prefix("failed-")?
                .strip_suffix(".campath.xml")?
                .to_string(),
        )
    })
}

/// HLAE makes `takeNNNN` folders under the record name; the newest wins.
fn find_take(record_dir: &Path) -> Option<PathBuf> {
    let mut takes: Vec<PathBuf> = fs::read_dir(record_dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_dir() && e.file_name().to_string_lossy().starts_with("take"))
        .map(|e| e.path())
        .collect();
    takes.sort();
    takes.pop()
}

/// The first video file in the take (`video.mp4`), or one folder deep for
/// a named stream's.
fn find_video(take: &Path) -> Option<PathBuf> {
    let is_video = |p: &Path| {
        p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            ["mp4", "mkv", "avi", "mov"].contains(&e.to_ascii_lowercase().as_str())
        })
    };
    let mut dirs = vec![take.to_path_buf()];
    if let Ok(rd) = fs::read_dir(take) {
        let mut sub: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        sub.sort();
        dirs.extend(sub);
    }
    for d in dirs {
        let mut files: Vec<PathBuf> = fs::read_dir(&d)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && is_video(p))
            .collect();
        files.sort();
        if let Some(f) = files.into_iter().next() {
            return Some(f);
        }
    }
    None
}

/// Words for a `failed-<code>` marker from the script.
fn failure_text(code: &str) -> String {
    match code {
        "load" => "HLAE could not load the exported campath".into(),
        "demo" => "the demo did not start playing within 2 minutes".into(),
        "seek" => "the seek to just before the first keyframe did not land".into(),
        other => format!("the render script stopped ({other})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::path::{CameraKey, DEFAULT_FOV};
    use sightline_core::quat::QEulerAngles;
    use sightline_core::time::Tick;

    fn path_at(name: &str, start: i32) -> CameraPath {
        let mut p = CameraPath::new(name);
        for i in 0..4 {
            p.insert(CameraKey::from_euler(
                Tick::from_int(start + 64 * i),
                [100.0 * i as f64, -50.0, 64.0],
                QEulerAngles::new(10.0, 30.0 * i as f64, 0.0),
                DEFAULT_FOV,
            ));
        }
        p
    }

    fn path() -> CameraPath {
        path_at("Door shot", 2000)
    }

    fn temp_root(test: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join("sightline-tests")
            .join(format!("{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn one(root: &Path, settings: &RenderSettings) -> RenderBatch {
        RenderBatch::prepare(
            &[path()],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            settings,
            root,
        )
        .unwrap()
    }

    #[test]
    fn recording_options_become_cvars() {
        let s = RenderSettings::default();
        let names = |s: &RenderSettings| -> Vec<(String, i32)> {
            s.options().into_iter().map(|o| (o.name, o.value)).collect()
        };
        // New and old projects hide everything by default.
        assert_eq!(
            names(&s),
            [
                ("cl_drawhud".into(), 0),
                ("cl_drawhud_force_deathnotices".into(), -1),
                ("cl_drawhud_force_teamid_overhead".into(), -1),
                ("r_show_build_info".into(), 0),
                ("cl_hud_telemetry_frametime_show".into(), 0),
                ("cl_hud_telemetry_ping_show".into(), 0),
            ]
        );
        let feed = RenderSettings {
            hud: HudMode::KillFeed,
            hide_overhead: false,
            hide_build_info: false,
            hide_telemetry: false,
            ..s.clone()
        };
        assert_eq!(
            names(&feed),
            [
                ("cl_drawhud".into(), 0),
                ("cl_drawhud_force_deathnotices".into(), 1)
            ]
        );
        let game = RenderSettings {
            hud: HudMode::Game,
            ..feed
        };
        assert!(game.options().is_empty());
        // They reach the script, with the panels switch.
        let root = temp_root("options");
        let off = RenderSettings {
            hide_demo_panels: false,
            ..s.clone()
        };
        let b = one(&root, &off);
        assert_eq!(b.script.options, s.options());
        assert!(!b.script.hide_panels);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_default_and_validate() {
        let s = RenderSettings::default();
        assert!(s.validate().is_ok());
        assert_eq!((s.width, s.height), (1920, 1080));
        assert!(s.hide_xray);
        let old: RenderSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old, s);
        let bad = RenderSettings {
            preset: Some("x; quit".into()),
            ..s.clone()
        };
        assert!(bad.validate().is_err());
        let bad = RenderSettings {
            fps: 0.0,
            ..s.clone()
        };
        assert!(bad.validate().is_err());
        let bad = RenderSettings {
            width: 1921,
            ..s.clone()
        };
        assert!(bad.validate().is_err());
        let wide = RenderSettings {
            width: 2560,
            height: 1440,
            ..s
        };
        assert!(wide.validate().is_ok());
        assert!((wide.aspect() - 16.0 / 9.0).abs() < 1e-6);
    }

    #[test]
    fn prepares_a_batch_in_recording_order() {
        let root = temp_root("prepare");
        let settings = RenderSettings {
            width: 2560,
            height: 1440,
            ..RenderSettings::default()
        };
        let batch = RenderBatch::prepare(
            &[path_at("Late", 5000), path_at("Early: door", 2000)],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &settings,
            &root,
        )
        .unwrap();
        assert!(batch.dir.starts_with(std::path::absolute(&root).unwrap()));
        assert!(
            batch
                .dir
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("batch-")
        );
        for f in [SCRIPT, BATCH] {
            assert!(batch.dir.join(f).is_file(), "{f}");
        }
        let names: Vec<_> = batch
            .shots
            .iter()
            .map(|s| s.dir.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["01-Early__door", "02-Late"]);
        let first = &batch.shots[0];
        assert!(first.path.hold, "exported with hold on");
        for f in [SHOT, JOB] {
            assert!(first.dir.join(f).is_file(), "{f}");
        }
        assert_eq!(first.shot.preroll_tick, 2000 - 128);
        assert_eq!(first.shot.start_time, 31.25);
        assert_eq!(first.shot.end_time, 2192.0 / 64.0);
        assert_eq!(batch.script.shots.len(), 2);
        assert_eq!(batch.script.lead_in, 3.0 / 60.0);
        assert_eq!(batch.script.cvars, [XRAY_CVAR]);

        let cmd = batch.command_line().unwrap().to_string();
        assert!(
            cmd.starts_with("-steam -insecure -console -sw -w 2560 -h 1440 +mirv_script_load \""),
            "{cmd}"
        );
        assert!(cmd.ends_with("render.js\""));
        // serde_json's float parsing may differ in the last bit, so compare
        // what matters.
        let back = RenderBatch::open(&batch.dir).unwrap();
        assert_eq!(back.script, batch.script);
        assert_eq!(back.shots.len(), 2);
        assert_eq!(RenderJob::open(&first.dir).unwrap().shot, first.shot);

        assert_eq!(batch.poll(), BatchState::Running { finished: 0 });
        fs::write(first.dir.join("failed-seek.campath.xml"), "").unwrap();
        assert_eq!(batch.poll(), BatchState::Running { finished: 1 });
        assert!(matches!(first.poll(), RenderState::Failed(m) if m.contains("seek")));
        fs::write(batch.dir.join(DONE), "").unwrap();
        let BatchState::Finished(r) = batch.poll() else {
            panic!("{:?}", batch.poll());
        };
        assert!(!r.passed());
        assert!(!r.restored);
        assert!(matches!(&r.shots[1].state, RenderState::Failed(m) if m.contains("stopped")));
        fs::write(batch.dir.join("failed-demo.campath.xml"), "").unwrap();
        assert!(matches!(batch.poll(), BatchState::Failed(m) if m.contains("demo")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_paths_it_cannot_render() {
        let root = temp_root("refuse");
        let rate = TickRate::CS2_DEMO;
        let demo = Path::new("demo.dem");
        let s = RenderSettings::default();
        let err = RenderBatch::prepare(&[], rate, demo, &s, &root).unwrap_err();
        assert!(err.to_string().contains("no camera paths"));
        let mut short = CameraPath::new("Short");
        short.insert(path().keys()[0]);
        let err = RenderBatch::prepare(&[path(), short], rate, demo, &s, &root).unwrap_err();
        assert!(err.to_string().contains("\"Short\""), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gathers_configs_then_commands() {
        let root = temp_root("configs");
        fs::create_dir_all(&root).unwrap();
        let movie = root.join("movie.cfg");
        fs::write(
            &movie,
            "cl_drawhud 0; mirv_campath clear\n// note\nspec_show_xray 1\nalias hud \"cl_drawhud 0\"",
        )
        .unwrap();
        let settings = RenderSettings {
            configs: vec![movie],
            commands: vec![
                "r_drawviewmodel 0; demo_timescale 2".into(),
                "CL_DRAWHUD 1".into(),
            ],
            ..RenderSettings::default()
        };
        let c = Commands::gather(&settings).unwrap();
        assert_eq!(
            c.run,
            [
                "cl_drawhud 0",
                "spec_show_xray 1",
                "alias hud \"cl_drawhud 0\"",
                "r_drawviewmodel 0",
                "CL_DRAWHUD 1"
            ]
        );
        assert_eq!(c.skipped.len(), 2);
        assert!(c.skipped[0].starts_with("movie.cfg:1: mirv_campath clear ("));
        assert!(c.skipped[1].starts_with("Commands:1: demo_timescale 2 ("));
        assert_eq!(c.aliases, 1);
        assert_eq!(
            c.cvars(true),
            ["cl_drawhud", "spec_show_xray", "r_drawviewmodel"]
        );

        let batch = one(&root.join("out"), &settings);
        assert_eq!(batch.skipped, c.skipped);
        assert_eq!(batch.script.commands, c.run);
        assert!(batch.report().notes.iter().any(|n| n.contains("2 config")));

        let missing = RenderSettings {
            configs: vec![root.join("nope.cfg")],
            ..RenderSettings::default()
        };
        assert!(Commands::gather(&missing).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// Write what HLAE would for a render whose first frame is `lead_in`
    /// frames before the first key.
    fn fake_render(job: &RenderJob, lead_in: f64) -> usize {
        fs::copy(job.dir.join(SHOT), job.dir.join(ROUNDTRIP)).unwrap();
        let eval = job.path.evaluator(TickRate::CS2_DEMO).unwrap();
        let mut view = CameraPath::new("view");
        let mut clock = CameraPath::new("clock");
        let first = job.shot.start_time - lead_in / job.fps;
        let n = expected_frames(first, job.shot.end_time, job.fps);
        for i in 0..n {
            let t = first + i as f64 / job.fps;
            let tick = TickRate::CS2_DEMO.ticks(t);
            let p = eval.eval_seconds(t).unwrap();
            view.insert(CameraKey {
                tick,
                pos: p.pos,
                rot: p.rot,
                fov: p.fov,
            });
            clock.insert(CameraKey {
                tick,
                pos: [t, tick.0.floor(), 1000.0 + t],
                rot: Quaternion::IDENTITY,
                fov: 90.0,
            });
        }
        for (p, name) in [(&view, RECEIPT_VIEW), (&clock, RECEIPT_CLOCK)] {
            let xml = campath::write_campath(p, TickRate::CS2_DEMO).unwrap();
            fs::write(job.dir.join(name), xml).unwrap();
        }
        let video = job.dir.join(TAKE).join("take0000");
        fs::create_dir_all(&video).unwrap();
        fs::write(video.join("video.mp4"), "").unwrap();
        n
    }

    #[test]
    fn reports_a_perfect_render() {
        let root = temp_root("perfect");
        let batch = one(&root, &RenderSettings::default());
        let job = &batch.shots[0];
        let n = fake_render(job, 2.0);
        assert_eq!(job.poll(), RenderState::Running, "not done until done");
        fs::write(job.dir.join(DONE), "").unwrap();
        assert_eq!(batch.poll(), BatchState::Running { finished: 1 });
        fs::write(batch.dir.join(RESTORED), "").unwrap();
        fs::write(batch.dir.join(DONE), "").unwrap();
        let BatchState::Finished(b) = batch.poll() else {
            panic!("{:?}", batch.poll());
        };
        assert!(b.passed(), "{b:?}");
        assert!(b.restored);
        assert!(b.notes.is_empty(), "{:?}", b.notes);
        let RenderState::Finished(r) = &b.shots[0].state else {
            panic!("{:?}", b.shots[0].state);
        };
        assert_eq!(r.frames, n);
        assert!(
            (r.lead_in_frames - 2.0).abs() < 1e-3,
            "{}",
            r.lead_in_frames
        );
        assert!(r.max_angle_error < 1e-3, "{}", r.max_angle_error);
        assert_eq!(
            r.video,
            Some(job.dir.join(TAKE).join("take0000").join("video.mp4"))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_late_take_fails() {
        let root = temp_root("late");
        let batch = one(&root, &RenderSettings::default());
        let job = &batch.shots[0];
        fake_render(job, -1.0);
        fs::write(job.dir.join(DONE), "").unwrap();
        let RenderState::Finished(r) = job.poll() else {
            panic!("{:?}", job.poll());
        };
        let p = r.problems();
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].contains("1.00 frames after the first key"), "{p:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counts_frames_to_the_end_key() {
        assert_eq!(expected_frames(0.0, 1.0, 60.0), 61);
        assert_eq!(expected_frames(0.0, 1.0 + 0.3 / 60.0, 60.0), 62);
        assert_eq!(expected_frames(-2.0 / 60.0, 1.0, 60.0), 63);
        assert_eq!(expected_frames(1.0, 1.0, 60.0), 1);
    }

    #[test]
    fn pose_error_ignores_quaternion_sign() {
        let a = CamPose {
            pos: [0.0; 3],
            rot: Quaternion::from_euler(QEulerAngles::new(10.0, 20.0, 0.0)),
            fov: 90.0,
        };
        let q = a.rot;
        let b = CamPose {
            rot: Quaternion::new(-q.w, -q.x, -q.y, -q.z),
            ..a
        };
        assert!(pose_error(&a, &b).angle_deg < 1e-6);
        let c = CamPose {
            rot: Quaternion::from_euler(QEulerAngles::new(10.0, 21.0, 0.0)),
            pos: [3.0, 4.0, 0.0],
            fov: 80.0,
        };
        let e = pose_error(&a, &c);
        assert!((e.pos - 5.0).abs() < 1e-12);
        assert!((e.fov - 10.0).abs() < 1e-12);
        assert!(e.angle_deg > 0.9 && e.angle_deg < 1.1, "{}", e.angle_deg);
    }

    #[test]
    fn roundtrip_notices_changes() {
        let xml = campath::write_campath(&path(), TickRate::CS2_DEMO).unwrap();
        let ours = campath::read_campath(&xml).unwrap();
        assert!(roundtrip_differences(&ours, &ours).is_empty());
        let mut moved = ours.clone();
        moved.points[1].pos[0] += 0.01;
        moved.hold = true;
        let d = roundtrip_differences(&ours, &moved);
        assert_eq!(d.len(), 2, "{d:?}");
    }
}
