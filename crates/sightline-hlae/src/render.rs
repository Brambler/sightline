//! Render settings, render folders and the receipt check (research §12).
//!
//! A render is a batch of one or more shots, recorded in one CS2 launch.
//! A shot is a camera path or a POV shot (a player's eyes, research §22). It is one folder under Sightline's render root (never the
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
//!     view-side<u>-down<u>-tick<t>.campath.xml
//!                               a POV shot that failed off the eyes
//!     take\take0000\           HLAE's recording:
//!       video.mp4                a video preset's file, or
//!       00000.tga, ...           an image sequence (research §15)
//!       audio.wav                HLAE's sound, beside either
//!       video.mp4 | video.avi    made from the sequence after CS2 closes
//!       ffmpeg.log               FFmpeg's output for that
//!   02-<shot name>\ ...        a POV shot's folder has no shot or
//!                               roundtrip campath; audio.wav is muxed
//!                               into the video when there is one
//! ```

use sightline_core::names::PlayerNames;
use std::borrow::{Borrow, Cow};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sightline_core::path::{CamPose, CameraPath};
use sightline_core::pov::PovShot;
use sightline_core::quat::Quaternion;
use sightline_core::time::{Tick, TickRate};
pub use sightline_core::visuals::HudMode;
use sightline_core::visuals::{
    DEFAULT_FIXED_EXPOSURE, DepthOfField, EXPOSURE_RANGE, Exposure, Hand, Radar, ShowOn, Sky,
    TakeKind, VisualSettings, Visuals, sky_material_ok,
};

use crate::Cs2CommandLine;
use crate::campath::{self, CampathFile};
use crate::cfg::{self, Verdict};
use crate::cmdline::{WINDOW_HEIGHT, WINDOW_WIDTH, window_size_problem};
use crate::output::{
    FramesVideo, HLAE_MP4_CRF, ImageType, MP4_CRF_RANGE, RenderFormat, Sequence, mp4_setting,
};
use crate::script::{
    self, CvarSet, LEAD_IN_FRAMES, POV_CVARS, PovConfig, ScriptConfig, ShotConfig, ShotLook,
    XRAY_CVAR,
};

pub const BATCH: &str = "batch.json";
pub const JOB: &str = "job.json";
pub const SHOT: &str = "shot.campath.xml";
pub const SCRIPT: &str = "render.js";
pub const ROUNDTRIP: &str = "roundtrip.campath.xml";
pub const RECEIPT_VIEW: &str = "receipt_view.campath.xml";
pub const RECEIPT_CLOCK: &str = "receipt_clock.campath.xml";
pub const DONE: &str = "done.campath.xml";
/// The script's frame count while a shot records (`crate::script`).
pub const PROGRESS: &str = "progress.campath.xml";
pub const RESTORED: &str = "restored.campath.xml";
pub const TAKE: &str = "take";
/// HLAE's sound file in a take folder (`startMovieWav 1`, research §22.6).
pub const AUDIO: &str = "audio.wav";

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
/// older project files still load; files from before [`Visuals`] had the
/// HUD and hide options here, and they are read into
/// [`visuals`](Self::visuals) ([`RenderSettingsRaw`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "RenderSettingsRaw")]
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
    /// The MP4 quality, as libx264's CRF (lower is sharper and bigger):
    /// for the MP4 format, the video made from frames, and every re-encode
    /// (colour grade, drawn crosshair). [`HLAE_MP4_CRF`] is HLAE's own
    /// `afxFfmpegYuv420p`; any other records through a setting Sightline
    /// adds (`output::mp4_setting`, research §15.1).
    pub mp4_crf: u8,
    /// What the shots show besides the scene (HUD, kill feed, ...), unless
    /// a camera path or POV shot has its own (research §17, §22.13).
    pub visuals: Visuals,
    /// Record the game's sound for camera paths too (POV shots have their
    /// own toggle, on by default): `mirv_streams record startMovieWav 1`,
    /// muxed into the video (research §22.6).
    pub path_audio: bool,
}

/// The cvars behind the recording options (research §17).
pub const DRAW_HUD_CVAR: &str = "cl_drawhud";
pub const DEATH_NOTICES_CVAR: &str = "cl_drawhud_force_deathnotices";
pub const OVERHEAD_CVAR: &str = "cl_drawhud_force_teamid_overhead";
pub const BUILD_INFO_CVAR: &str = "r_show_build_info";
pub const FRAMETIME_CVAR: &str = "cl_hud_telemetry_frametime_show";
pub const PING_CVAR: &str = "cl_hud_telemetry_ping_show";
/// `cl_drawhud 1` with this draws only the crosshair and the kill feed
/// (research §22.11).
pub const ONLY_DEATH_NOTICES_CVAR: &str = "cl_draw_only_deathnotices";
pub const RADAR_CVAR: &str = "cl_drawhud_force_radar";
/// CS2's crosshair on/off (research §23.1); set to 0 with the game's HUD
/// when Sightline draws the crosshair or there is none.
pub const CROSSHAIR_CVAR: &str = "crosshair";
pub const TARGET_ID_CVAR: &str = "hud_showtargetid";
pub const VIEWMODEL_CVAR: &str = "r_drawviewmodel";
pub const FOG_OVERRIDE_CVAR: &str = "fog_override";
pub const FOG_ENABLE_CVAR: &str = "fog_enable";
pub const POST_PROCESSING_CVAR: &str = "cl_disable_postprocessing";
/// Fixed exposure pins both (research §23.6, §23.8).
pub const EXPOSURE_MIN_CVAR: &str = "mat_tonemap_force_min";
pub const EXPOSURE_MAX_CVAR: &str = "mat_tonemap_force_max";
/// Voice chat is never recorded (owner decision 6, research §22.6).
pub const VOICE_CVAR: &str = "snd_voipvolume";

/// A SteamID no player has, for `mirv_deathmsg localPlayer` when nobody
/// should be highlighted.
pub const NOBODY_XUID: u64 = 1;

/// The cvars and HLAE commands that give a shot `v`'s look. `pov` is the
/// POV player's SteamID64; the kill feed's player options, the viewmodel
/// and the crosshair choice act only then. The options are set after the
/// configs and commands, so they win (research §17, §22.13). A crosshair
/// other than the player's own hides CS2's (§23.12); a drawn one is
/// carried in [`ShotLook::crosshair`] for after recording, and so is a
/// colour grade that changes anything ([`ShotLook::grade`], §23.13).
pub fn look(v: &VisualSettings, pov: Option<u64>) -> ShotLook {
    look_for(v, pov, pov.is_some())
}

/// [`look`] for a shot of player `pov` seen through their eyes (`eyes`) or
/// not (a follow shot, research §24): without the eyes the viewmodel and
/// crosshair choices don't apply, as for a camera path, while the kill
/// feed's player options still do.
pub fn look_for(v: &VisualSettings, pov: Option<u64>, eyes: bool) -> ShotLook {
    let set = |name: &str, value: i32, what: &str| CvarSet {
        name: name.into(),
        value: f64::from(value),
        what: what.into(),
    };
    let is_pov = pov.is_some() && eyes;
    let hud = v.recorded_hud(is_pov);
    let mut l = ShotLook {
        hide_panels: v.hide_demo_panels,
        // CS2 draws its centre alerts even with `cl_drawhud 0` (script docs).
        hide_alerts: hud != HudMode::Game,
        replace_names: v.replace_names,
        crosshair: v.drawn_crosshair(is_pov).cloned(),
        grade: v.grade.is_set().then(|| v.grade.clone()),
        ..ShotLook::default()
    };
    let o = &mut l.options;
    match hud {
        HudMode::Hidden => {
            o.push(set(DRAW_HUD_CVAR, 0, "the HUD"));
            o.push(set(DEATH_NOTICES_CVAR, -1, "the kill feed"));
        }
        HudMode::KillFeed => {
            o.push(set(DRAW_HUD_CVAR, 0, "the HUD"));
            o.push(set(DEATH_NOTICES_CVAR, 1, "the kill feed"));
        }
        HudMode::CrosshairKillFeed => {
            o.push(set(DRAW_HUD_CVAR, 1, "the HUD"));
            o.push(set(
                ONLY_DEATH_NOTICES_CVAR,
                1,
                "the crosshair and kill feed",
            ));
        }
        HudMode::Game => {
            if v.hides_game_crosshair(is_pov) {
                o.push(set(CROSSHAIR_CVAR, 0, "the crosshair"));
            }
        }
    }
    match v.radar {
        Radar::Game => {}
        Radar::Shown => o.push(set(RADAR_CVAR, 1, "the radar")),
        Radar::Hidden => o.push(set(RADAR_CVAR, -1, "the radar")),
    }
    if v.hide_overhead {
        o.push(set(OVERHEAD_CVAR, -1, "names over players"));
    }
    if v.hide_target_id && matches!(hud, HudMode::Game | HudMode::CrosshairKillFeed) {
        o.push(set(TARGET_ID_CVAR, 0, "the name under the crosshair"));
    }
    if v.hide_xray {
        o.push(set(XRAY_CVAR, 0, "X-ray"));
    }
    if v.hide_build_info {
        o.push(set(BUILD_INFO_CVAR, 0, "the build number"));
    }
    if v.hide_telemetry {
        o.push(set(FRAMETIME_CVAR, 0, "the FPS readout"));
        o.push(set(PING_CVAR, 0, "the ping readout"));
    }
    if is_pov && !v.viewmodel.shown {
        o.push(set(VIEWMODEL_CVAR, 0, "the gun"));
    }
    if v.no_fog {
        o.push(set(FOG_OVERRIDE_CVAR, 1, "the fog"));
        o.push(set(FOG_ENABLE_CVAR, 0, "the fog"));
    }
    if v.no_post_processing {
        o.push(set(POST_PROCESSING_CVAR, 1, "post-processing"));
    }
    if let Exposure::Fixed(e) = v.exposure {
        let e = if e.is_finite() {
            e.clamp(*EXPOSURE_RANGE.start(), *EXPOSURE_RANGE.end())
        } else {
            DEFAULT_FIXED_EXPOSURE
        };
        for name in [EXPOSURE_MIN_CVAR, EXPOSURE_MAX_CVAR] {
            o.push(CvarSet {
                name: name.into(),
                value: e,
                what: "the exposure".into(),
            });
        }
    }
    o.push(set(VOICE_CVAR, 0, "voice chat"));

    // Before the seek: HLAE scales a flash only when the demo sends the
    // pawn's flash alpha, which it does on a seek, so `mirv_noflash` run
    // when the shot is armed changes nothing (research §22.13).
    if v.no_flash {
        l.seek_commands.push("mirv_noflash 1".into());
        l.seek_undo.push("mirv_noflash 0".into());
    }

    // HLAE commands, each with the one that undoes it (research §22.13).
    let mut cmd = |run: String, undo: &str| {
        l.commands.push(run);
        if !l.undo.iter().any(|u| u == undo) {
            l.undo.push(undo.to_string());
        }
    };
    if hud.shows_kill_feed() {
        // CS2 highlights the spectated player's kills by itself, so "no
        // highlight" (and every camera path) points the highlight at
        // `x1`, a SteamID nobody has (bots are 0). Checked in CS2,
        // research §22.13.
        let highlight = match pov {
            Some(id) if v.kill_feed.highlight_pov => id,
            _ => NOBODY_XUID,
        };
        cmd(
            format!("mirv_deathmsg localPlayer x{highlight}"),
            "mirv_deathmsg localPlayer default",
        );
        if let Some(id) = pov.filter(|_| v.kill_feed.only_pov_kills) {
            cmd(
                format!("mirv_deathmsg filter add attackerMatch=!x{id} block=1"),
                "mirv_deathmsg filter clear",
            );
        }
        // No condition, so it applies to every kill. CS2 shows a user id
        // of -1 as "no assister". Never an `x` SteamID here:
        // HLAE turns one it can't find into 0, which can be a real player.
        // Checked in CS2 on 2026-12-29 (research §22.13).
        if v.kill_feed.hide_assists {
            cmd(
                "mirv_deathmsg filter add assisterId=-1 assistedflash=0".into(),
                "mirv_deathmsg filter clear",
            );
        }
        if let Some(t) = v.kill_feed.lifetime.filter(|t| t.is_finite() && *t > 0.0) {
            cmd(
                format!("mirv_deathmsg lifetime {t}"),
                "mirv_deathmsg lifetime default",
            );
            // The highlighted player's kills last `lifetime` times CS2's
            // local-player modifier; 1 makes every kill last `t`.
            cmd(
                "mirv_deathmsg lifetimeMod 1".into(),
                "mirv_deathmsg lifetimeMod default",
            );
        }
    }
    if is_pov && v.viewmodel.shown && v.viewmodel.custom {
        let m = &v.viewmodel;
        let hand = match m.hand {
            Hand::Game => "*",
            Hand::Right => "0",
            Hand::Left => "1",
        };
        let fov = m.fov.clamp(1.0, sightline_core::visuals::MAX_VIEWMODEL_FOV);
        cmd(
            format!(
                "mirv_viewmodel set {} {} {} {fov} {hand}",
                m.offset[0], m.offset[1], m.offset[2]
            ),
            "mirv_viewmodel enabled 0",
        );
        cmd(
            "mirv_viewmodel enabled 1".into(),
            "mirv_viewmodel enabled 0",
        );
    }
    // The sky (research §23.9). A swap survives a seek, so each shot puts
    // the map's back after it.
    if let Some(m) = v.sky.material().filter(|m| sky_material_ok(m)) {
        cmd(
            format!("mirv_sky material {m}"),
            "mirv_sky material default",
        );
    }
    let brightness = if v.sky_brightness.is_finite() {
        v.sky_brightness.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if v.sky != Sky::Off && (v.sky_tint.is_some() || brightness < 1.0) {
        let [r, g, b] = v.sky_tint.unwrap_or([255; 3]);
        // A / 255 is the brightness scale, not transparency.
        let a = (brightness * 255.0).round() as u8;
        cmd(
            format!("mirv_sky color {r} {g} {b} {a}"),
            "mirv_sky color default",
        );
    }
    if !v.sky_clouds {
        cmd("mirv_sky clouds draw 0".into(), "mirv_sky clouds draw 1");
    }
    l
}

/// [`RenderSettings`] as files have it, older ones included.
#[derive(Deserialize)]
#[serde(default)]
struct RenderSettingsRaw {
    fps: f64,
    preroll_ticks: u32,
    preset: Option<String>,
    commands: Vec<String>,
    quit_after: bool,
    width: u32,
    height: u32,
    configs: Vec<PathBuf>,
    output_dir: Option<PathBuf>,
    image_type: ImageType,
    frames_video: Option<FramesVideo>,
    delete_frames: bool,
    keep_tga: bool,
    mp4_crf: u8,
    path_audio: bool,
    visuals: MaybeVisuals,
    // Before visuals (read only when `visuals` is missing).
    hud: HudMode,
    hide_xray: bool,
    hide_overhead: bool,
    hide_build_info: bool,
    hide_telemetry: bool,
    hide_demo_panels: bool,
}

/// `visuals` if the file has it. A newtype rather than `Option`, so RON
/// reads `visuals: (...)` without `Some`.
#[derive(Default)]
struct MaybeVisuals(Option<Visuals>);

impl<'de> Deserialize<'de> for MaybeVisuals {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Visuals::deserialize(d).map(|v| Self(Some(v)))
    }
}

impl Default for RenderSettingsRaw {
    fn default() -> Self {
        let s = RenderSettings::default();
        let v = VisualSettings::default();
        Self {
            fps: s.fps,
            preroll_ticks: s.preroll_ticks,
            preset: s.preset,
            commands: s.commands,
            quit_after: s.quit_after,
            width: s.width,
            height: s.height,
            configs: s.configs,
            output_dir: s.output_dir,
            image_type: s.image_type,
            frames_video: s.frames_video,
            delete_frames: s.delete_frames,
            keep_tga: s.keep_tga,
            mp4_crf: s.mp4_crf,
            path_audio: s.path_audio,
            visuals: MaybeVisuals(None),
            hud: v.hud,
            hide_xray: v.hide_xray,
            hide_overhead: v.hide_overhead,
            hide_build_info: v.hide_build_info,
            hide_telemetry: v.hide_telemetry,
            hide_demo_panels: v.hide_demo_panels,
        }
    }
}

impl From<RenderSettingsRaw> for RenderSettings {
    fn from(r: RenderSettingsRaw) -> Self {
        let visuals = r.visuals.0.unwrap_or_else(|| Visuals {
            preset: None,
            from: None,
            show_on: ShowOn::default(),
            settings: VisualSettings {
                hud: r.hud,
                hide_xray: r.hide_xray,
                hide_overhead: r.hide_overhead,
                hide_build_info: r.hide_build_info,
                hide_telemetry: r.hide_telemetry,
                hide_demo_panels: r.hide_demo_panels,
                // Renders before these options showed the name under the
                // crosshair with the HUD on, and never hid the target id.
                hide_target_id: false,
                ..VisualSettings::default()
            },
        });
        Self {
            fps: r.fps,
            preroll_ticks: r.preroll_ticks,
            preset: r.preset,
            commands: r.commands,
            quit_after: r.quit_after,
            width: r.width,
            height: r.height,
            configs: r.configs,
            output_dir: r.output_dir,
            image_type: r.image_type,
            frames_video: r.frames_video,
            delete_frames: r.delete_frames,
            keep_tga: r.keep_tga,
            mp4_crf: r.mp4_crf,
            visuals,
            path_audio: r.path_audio,
        }
    }
}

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
            configs: Vec::new(),
            output_dir: None,
            image_type: ImageType::default(),
            frames_video: None,
            delete_frames: false,
            keep_tga: false,
            mp4_crf: HLAE_MP4_CRF,
            visuals: Visuals::default(),
            path_audio: false,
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
        if !MP4_CRF_RANGE.contains(&self.mp4_crf) {
            bail!(
                "MP4 quality (CRF) must be between {} and {}, not {}",
                MP4_CRF_RANGE.start(),
                MP4_CRF_RANGE.end(),
                self.mp4_crf
            );
        }
        Ok(())
    }

    /// The window's width over its height.
    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height.max(1) as f32
    }

    /// The visual settings a `kind` shot renders with: its own, else these
    /// settings', without a HUD where "Show on" is off
    /// ([`Visuals::resolve`]).
    pub fn visuals_of<'a>(
        &'a self,
        own: Option<&'a Visuals>,
        kind: TakeKind,
    ) -> Cow<'a, VisualSettings> {
        self.visuals.resolve(own, kind)
    }

    /// What a new project starts with. Not `default()`, which stands for
    /// what an older file leaves out ([`Visuals::new_project`]).
    pub fn new_project() -> Self {
        Self {
            visuals: Visuals::new_project(),
            ..Self::default()
        }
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

    /// First words of the commands that run, once each: what the script
    /// saves and puts back.
    pub fn cvars(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let words = self.run.iter().map(|c| cfg::first_word(c));
        for w in words {
            if !w.is_empty() && w != "alias" && !names.contains(&w) {
                names.push(w);
            }
        }
        names
    }
}

/// What a shot records. Flattened into `job.json` as a `"path"` or `"pov"`
/// key, so folders from before POV shots still open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ShotKind {
    /// A camera path as exported (hold on, so edge frames never show the
    /// game's own view).
    #[serde(rename = "path")]
    Path(CameraPath),
    /// A player's eyes (research §22).
    #[serde(rename = "pov")]
    Pov(PovShot),
}

impl ShotKind {
    /// One order for the job folders, progress display and retry receipts.
    pub fn ordered(paths: &[CameraPath], shots: &[PovShot]) -> Vec<Self> {
        let mut order: Vec<_> = paths
            .iter()
            .cloned()
            .map(Self::Path)
            .chain(shots.iter().cloned().map(Self::Pov))
            .collect();
        order.sort_by(|a, b| a.start().total_cmp(&b.start()));
        order
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Path(p) => &p.name,
            Self::Pov(s) => &s.name,
        }
    }

    /// First recorded tick, for the batch's order.
    fn start(&self) -> f64 {
        match self {
            Self::Path(p) => p.tick_range().map_or(0.0, |r| r.0.0),
            Self::Pov(s) => s.start.0,
        }
    }

    fn normalize(&mut self) {
        match self {
            Self::Path(p) => p.normalize(),
            Self::Pov(s) => s.normalize(),
        }
    }

    /// The visual settings this take records with.
    pub fn visuals_in<'a>(&'a self, settings: &'a RenderSettings) -> Cow<'a, VisualSettings> {
        match self {
            Self::Path(p) => settings.visuals_of(p.visuals.as_ref(), TakeKind::Path),
            Self::Pov(s) => settings.visuals_of(s.visuals.as_ref(), s.take_kind()),
        }
    }
}

/// One shot of a batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderJob {
    pub dir: PathBuf,
    #[serde(flatten)]
    pub kind: ShotKind,
    pub tick_rate: f64,
    pub fps: f64,
    pub shot: ShotConfig,
    /// The shot records with depth of field on, so the launch's ReShade has
    /// to have loaded it ([`RenderReport::dof_error`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dof: bool,
}

/// A render folder's ReShade folder (`ReShade.ini`, the preset and
/// `ReShade.log`), for a batch with depth of field.
pub const RESHADE_DIR: &str = "reshade";

impl RenderJob {
    /// `reshade`: the launch loads ReShade, so the shot switches it on or
    /// off.
    fn prepare(
        kind: &ShotKind,
        rate: TickRate,
        settings: &RenderSettings,
        dir: PathBuf,
        reshade: bool,
    ) -> Result<Self> {
        match kind {
            ShotKind::Path(p) => Self::prepare_path(p, rate, settings, dir, reshade),
            ShotKind::Pov(s) => Self::prepare_pov(s, rate, settings, dir, reshade),
        }
    }

    /// Write a shot folder `dir` (which must exist) for `path`.
    fn prepare_path(
        path: &CameraPath,
        rate: TickRate,
        settings: &RenderSettings,
        dir: PathBuf,
        reshade: bool,
    ) -> Result<Self> {
        let (first, last) = path
            .tick_range()
            .with_context(|| format!("camera path {:?} has no keys", path.name))?;
        let mut shot = path.clone();
        shot.hold = true;
        let xml = campath::write_campath(&shot, rate)?;
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let preroll_tick = preroll_tick(first, path_preroll(settings.preroll_ticks, path.roam));
        let visuals = settings.visuals_of(path.visuals.as_ref(), TakeKind::Path);
        let mut config = ShotConfig {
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
            fps: settings.fps,
            lead_in: LEAD_IN_FRAMES / settings.fps,
            audio: settings.path_audio,
            pov: None,
            roam: path.roam,
            look: look(&visuals, None),
        };
        if reshade {
            switch_reshade(&mut config.look, visuals.dof.on);
        }
        let job = Self {
            dir,
            kind: ShotKind::Path(shot),
            tick_rate: rate.hz(),
            fps: settings.fps,
            shot: config,
            dof: reshade && visuals.dof.on,
        };
        write(&job.dir.join(SHOT), &xml)?;
        job.write()?;
        Ok(job)
    }

    /// Write a shot folder `dir` (which must exist) for a POV shot: no
    /// campath; the script spectates the player in-eye (research §22.11).
    fn prepare_pov(
        pov: &PovShot,
        rate: TickRate,
        settings: &RenderSettings,
        dir: PathBuf,
        reshade: bool,
    ) -> Result<Self> {
        let mut pov = pov.clone();
        pov.normalize();
        let fps = pov.fps.unwrap_or(settings.fps);
        if !(fps.is_finite() && fps > 0.0 && fps <= 1000.0) {
            bail!(
                "POV shot {:?}: fps must be between 0 and 1000, not {fps}",
                pov.name
            );
        }
        if let Some(f) = pov.fov
            && !(f.is_finite() && f > 0.0 && f < 180.0)
        {
            bail!(
                "POV shot {:?}: FOV must be between 0 and 180, not {f}",
                pov.name
            );
        }
        if pov.account_id().is_none() {
            bail!("POV shot {:?} has no player SteamID", pov.name);
        }
        let file = |name: &str| dir.join(name).to_string_lossy().into_owned();
        let preroll_tick = preroll_tick(pov.start, settings.preroll_ticks);
        let visuals = settings.visuals_of(pov.visuals.as_ref(), pov.take_kind());
        let mut config = ShotConfig {
            dir: dir.to_string_lossy().into_owned(),
            shot: String::new(),
            roundtrip: String::new(),
            receipt_view: file(RECEIPT_VIEW),
            receipt_clock: file(RECEIPT_CLOCK),
            record_dir: file(TAKE),
            preroll_tick,
            start_tick: pov.start.0,
            start_time: rate.seconds(pov.start),
            end_time: rate.seconds(pov.end),
            fps,
            lead_in: LEAD_IN_FRAMES / fps,
            audio: pov.audio(),
            pov: Some(PovConfig {
                steamid: pov.player.to_string(),
                fov: pov.fov,
                follow: pov.follow,
            }),
            roam: false,
            look: look_for(&visuals, Some(pov.player), !pov.is_follow()),
        };
        let dof = reshade && visuals.dof.on;
        if reshade {
            switch_reshade(&mut config.look, visuals.dof.on);
        }
        let job = Self {
            dir,
            kind: ShotKind::Pov(pov),
            tick_rate: rate.hz(),
            fps,
            shot: config,
            dof,
        };
        job.write()?;
        Ok(job)
    }

    /// Record only `window` (whole ticks inside the take) of this shot, for
    /// a look test (`crate::look_test`): the preroll, start and end move;
    /// a path keeps its whole campath, so HLAE's curve is the same.
    fn set_window(&mut self, window: (Tick, Tick), rate: TickRate, preroll: u32) -> Result<()> {
        let (start, end) = window;
        self.shot.preroll_tick = preroll_tick(start, path_preroll(preroll, self.shot.roam));
        self.shot.start_tick = start.0;
        self.shot.start_time = rate.seconds(start);
        self.shot.end_time = rate.seconds(end);
        if let ShotKind::Pov(p) = &mut self.kind {
            p.start = start;
            p.end = end;
        }
        self.write()
    }

    fn write(&self) -> Result<()> {
        write(
            &self.dir.join(JOB),
            &serde_json::to_string_pretty(self).expect("RenderJob serialises"),
        )
    }

    pub fn name(&self) -> &str {
        self.kind.name()
    }

    /// Re-open a shot folder.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut job: Self = read_json(&dir.join(JOB))?;
        job.kind.normalize();
        Ok(job)
    }

    /// The shot is retouched after CS2 closes (a colour grade, or a drawn
    /// crosshair): its frames are rewritten through a scratch copy.
    pub fn retouches(&self) -> bool {
        self.shot.look.grade.is_some() || self.shot.look.crosshair.is_some()
    }

    /// Frames this shot records, lead-in included: what the receipt check
    /// expects.
    pub fn expected_frames(&self) -> usize {
        expected_frames(
            self.shot.start_time - self.shot.lead_in,
            self.shot.end_time,
            self.fps,
        )
    }

    /// Frames recorded so far, from the script's `progress.campath.xml`
    /// (rewritten every second of footage): the time of its one key. 0
    /// before the first, or while the file is being rewritten.
    pub fn recorded_frames(&self) -> usize {
        self.read(PROGRESS)
            .ok()
            .and_then(|c| c.points.first().map(|p| p.t))
            .map_or(0, |t| t.max(0.0).round() as usize)
    }

    /// Where this shot is. A shot with no marker is still to come.
    pub fn poll(&self) -> RenderState {
        if let Some(code) = failure(&self.dir) {
            return RenderState::Failed(shot_failure_text(&self.dir, &code));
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

    /// Compare the receipts with the preview. A POV shot has no preview
    /// to compare with: the script checked each frame against the player's
    /// eyes, and failed the shot if it left them.
    pub fn report(&self) -> Result<RenderReport> {
        let rate = TickRate::new(self.tick_rate).context("bad tick rate in job.json")?;
        let (eval, roundtrip) = match &self.kind {
            ShotKind::Path(path) => {
                let eval = path
                    .evaluator(rate)
                    .context("the job's camera path can't be evaluated")?;
                let ours = self.read(SHOT)?;
                let roundtrip = match self.read(ROUNDTRIP) {
                    Ok(hlae) => roundtrip_differences(&ours, &hlae),
                    Err(e) => vec![format!("{e:#}")],
                };
                (Some(eval), roundtrip)
            }
            ShotKind::Pov(_) => (None, Vec::new()),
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
        for p in view.points.iter().filter(|_| eval.is_some()) {
            let want = eval
                .as_ref()
                .expect("filtered")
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
        r.fps = self.fps;
        r.pov = self.shot.pov.is_some();
        r.audio_wanted = self.shot.audio;
        r.crosshair = self.shot.look.crosshair.clone();
        r.grade = self.shot.look.grade.clone();
        r.audio = r
            .take
            .as_deref()
            .map(|t| t.join(AUDIO))
            .filter(|a| a.is_file());
        Ok(r)
    }
}

/// Why a batch can't render: ReShade's preset is written once per CS2
/// launch, so every shot with depth of field in one launch must share its
/// values (research §33.9).
pub const DOF_MISMATCH: &str = "shots with different depth of field need separate renders";

/// The depth of field a launch loads ReShade with: the one every shot with
/// it on shares (values as used, [`DepthOfField::sanitized`]), `None` when
/// no shot has it on. An error when two shots differ ([`DOF_MISMATCH`]).
pub fn batch_dof(
    looks: impl IntoIterator<Item = impl Borrow<VisualSettings>>,
) -> Result<Option<DepthOfField>> {
    let mut found: Option<DepthOfField> = None;
    for d in looks
        .into_iter()
        .map(|v| v.borrow().dof)
        .filter(|d| d.on)
        .map(|d| d.sanitized())
    {
        match found {
            None => found = Some(d),
            Some(f) if f == d => {}
            Some(_) => bail!("{DOF_MISMATCH}"),
        }
    }
    Ok(found)
}

/// In a launch with ReShade: switch it on for a shot with depth of field
/// and off for one without (`mirv_reshade enabled`, on by default in HLAE;
/// research §33.9), put back on after the shot.
pub fn switch_reshade(l: &mut ShotLook, on: bool) {
    l.commands
        .push(format!("mirv_reshade enabled {}", u8::from(on)));
    let undo = "mirv_reshade enabled 1";
    if !l.undo.iter().any(|u| u == undo) {
        l.undo.push(undo.into());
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
    /// In recording order (by first recorded tick).
    pub shots: Vec<RenderJob>,
    /// The depth of field ReShade is loaded with for this launch, if any
    /// shot has it on ([`batch_dof`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dof: Option<DepthOfField>,
}

/// Every cvar any shot's look sets, first per name: what the script saves,
/// puts back and reports on.
fn union_options(shots: &[RenderJob]) -> Vec<CvarSet> {
    let mut out: Vec<CvarSet> = Vec::new();
    for o in shots.iter().flat_map(|s| &s.shot.look.options) {
        if !out.iter().any(|x| x.name == o.name) {
            out.push(o.clone());
        }
    }
    out
}

impl RenderBatch {
    /// Write a render folder under `root` for `paths` and POV `shots` on
    /// `demo`.
    pub fn prepare(
        paths: &[CameraPath],
        shots: &[PovShot],
        rate: TickRate,
        demo: &Path,
        settings: &RenderSettings,
        root: &Path,
    ) -> Result<Self> {
        Self::prepare_in_order(
            ShotKind::ordered(paths, shots),
            &PlayerNames::default(),
            rate,
            demo,
            settings,
            root,
        )
    }

    /// The same, recording the shots in the order given (Sightline's shot
    /// list, project version 5) rather than by first tick. The script seeks
    /// before every shot, backwards as well as forwards (research §22.11).
    /// `names` are the project's custom player names, shown in the
    /// recording's kill feed (`ScriptConfig::names`).
    pub fn prepare_in_order(
        order: Vec<ShotKind>,
        names: &PlayerNames,
        rate: TickRate,
        demo: &Path,
        settings: &RenderSettings,
        root: &Path,
    ) -> Result<Self> {
        let takes = order.into_iter().map(|k| (k, None)).collect();
        Self::prepare_takes(takes, names, rate, demo, settings, root)
    }

    /// The same, each take recording only its window when it has one (a
    /// look test, `crate::look_test`).
    pub fn prepare_takes(
        takes: Vec<(ShotKind, Option<(Tick, Tick)>)>,
        names: &PlayerNames,
        rate: TickRate,
        demo: &Path,
        settings: &RenderSettings,
        root: &Path,
    ) -> Result<Self> {
        let (order, windows): (Vec<ShotKind>, Vec<_>) = takes.into_iter().unzip();
        settings.validate()?;
        if order.is_empty() {
            bail!("there are no camera paths or POV shots to render");
        }
        for kind in &order {
            let ShotKind::Path(p) = kind else {
                continue;
            };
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
        let commands = Commands::gather(settings)?;
        let dof = batch_dof(order.iter().map(|k| k.visuals_in(settings)))?;

        let demo = std::path::absolute(demo).context("resolving the demo path")?;
        let name = if order.len() == 1 {
            order[0].name()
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
        let mut jobs = Vec::new();
        for (i, (kind, window)) in order.iter().zip(windows).enumerate() {
            let shot_dir = dir.join(format!("{:02}-{}", i + 1, slug(kind.name())));
            fs::create_dir(&shot_dir)
                .with_context(|| format!("creating {}", shot_dir.display()))?;
            let mut job = RenderJob::prepare(kind, rate, settings, shot_dir, dof.is_some())?;
            if let Some(w) = window {
                job.set_window(w, rate, settings.preroll_ticks)?;
            }
            jobs.push(job);
        }
        let shots = jobs;
        let mut cvars = commands.cvars();
        if shots.iter().any(|s| s.shot.pov.is_some() || s.shot.roam) {
            for c in POV_CVARS {
                if !cvars.iter().any(|n| n == c) {
                    cvars.push(c.to_string());
                }
            }
        }
        // An MP4 at another CRF than HLAE's records through a setting the
        // script adds first (research §15.1).
        let (preset, setup) = match mp4_setting(settings.mp4_crf) {
            Some((name, add)) if RenderFormat::of(settings) == RenderFormat::Mp4 => {
                (Some(name), vec![add])
            }
            _ => (settings.preset.clone(), Vec::new()),
        };
        let script = ScriptConfig {
            dir: dir.to_string_lossy().into_owned(),
            demo: demo.to_string_lossy().into_owned(),
            tick_rate: rate.hz(),
            fps: settings.fps,
            lead_in: LEAD_IN_FRAMES / settings.fps,
            preset,
            setup,
            image_format: RenderFormat::of(settings)
                .is_sequence()
                .then(|| settings.image_type.recorded().ext().to_string()),
            cvars,
            commands: commands.run,
            options: union_options(&shots),
            quit_after: settings.quit_after,
            shots: shots.iter().map(|s| s.shot.clone()).collect(),
            names: crate::script::script_names(names),
        };
        let batch = Self {
            dir,
            settings: settings.clone(),
            skipped: commands.skipped,
            script,
            shots,
            dof,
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
            s.kind.normalize();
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

    /// Frames recorded so far against the frames the batch records. A shot
    /// that ended (done or failed) counts in full: nothing more is recorded
    /// for it.
    pub fn frame_progress(&self) -> FrameProgress {
        let mut p = FrameProgress::default();
        for s in &self.shots {
            let n = s.expected_frames();
            p.total = p.total.saturating_add(n);
            p.done =
                p.done
                    .saturating_add(if s.dir.join(DONE).is_file() || failure(&s.dir).is_some() {
                        n
                    } else {
                        s.recorded_frames().min(n)
                    });
        }
        p
    }

    /// Did the script put the cvars back?
    pub fn restored(&self) -> bool {
        self.dir.join(RESTORED).is_file()
    }

    /// Every shot's result. Call once the batch is over: a shot still
    /// running then was never finished.
    ///
    /// With depth of field, the launch's `ReShade.log` is read once: a shot
    /// with it on fails unless ReShade, HLAE's add-on and CinematicDOF are
    /// confirmed there (research §33.11).
    pub fn report(&self) -> BatchReport {
        let reshade = if self.shots.iter().any(|s| s.dof) {
            crate::reshade::check_session_log(&self.dir.join(RESHADE_DIR)).err()
        } else {
            None
        };
        let shots = self
            .shots
            .iter()
            .map(|s| ShotResult {
                name: s.name().to_string(),
                dir: s.dir.clone(),
                state: match s.poll() {
                    RenderState::Running => {
                        RenderState::Failed("CS2 stopped before this shot was recorded".into())
                    }
                    RenderState::Finished(mut r) if s.dof => {
                        r.dof_error = reshade.clone();
                        RenderState::Finished(r)
                    }
                    other => other,
                },
            })
            .collect();
        let mut notes = Vec::new();
        if self.dir.join("note-xray.campath.xml").is_file() {
            // Renders from before visual settings.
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

/// Frames recorded so far (`done`) of the frames a batch records
/// (`total`), lead-ins included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameProgress {
    pub done: usize,
    pub total: usize,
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
    /// The shot's frame rate (the project's, or a POV shot's own).
    pub fps: f64,
    /// A POV shot: the script checked every frame was the player's eyes
    /// (or in CS2's short dip under them after a landing, research §22.15),
    /// so there is no pose against the preview (research §22).
    pub pov: bool,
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
    /// The shot asked for sound (`startMovieWav 1`).
    pub audio_wanted: bool,
    /// HLAE's `audio.wav`, if it wrote one.
    pub audio: Option<PathBuf>,
    /// The sound was muxed into [`video`](Self::video) (`crate::ffmpeg`).
    pub audio_muxed: bool,
    /// Why muxing the sound into the video failed.
    pub audio_error: Option<String>,
    /// The crosshair to draw on the frames after CS2 closes (a POV shot's
    /// [`ShotLook::crosshair`], research §23.12).
    pub crosshair: Option<sightline_core::Crosshair>,
    /// It was drawn on every frame (`crate::ffmpeg::retouch`).
    pub crosshair_drawn: bool,
    /// Why drawing it failed.
    pub crosshair_error: Option<String>,
    /// The colour grade to put on the take after CS2 closes
    /// ([`ShotLook::grade`], research §23.13).
    pub grade: Option<sightline_core::ColourGrade>,
    /// It was put on every frame (`crate::ffmpeg::retouch`).
    pub graded: bool,
    /// Why grading failed.
    pub grade_error: Option<String>,
    /// The shot has depth of field on, but the launch's `ReShade.log`
    /// doesn't show ReShade with HLAE's add-on and CinematicDOF ready, so
    /// the frames may have none (`reshade::check_session_log`, research
    /// §33.11).
    pub dof_error: Option<String>,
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
        if let Some(e) = &self.crosshair_error {
            p.push(format!("drawing the crosshair: {e}"));
        }
        if let Some(e) = &self.grade_error {
            p.push(format!("grading the colour: {e}"));
        }
        if let Some(e) = &self.dof_error {
            p.push(format!(
                "depth of field may be missing from the frames: {e}"
            ));
        }
        if self.audio_wanted && self.audio.is_none() {
            p.push("sound was asked for but HLAE wrote no audio.wav".to_string());
        }
        if let Some(e) = &self.audio_error {
            p.push(format!("adding the sound to the video: {e}"));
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
///
/// Saturates: a NaN or absurd span gives 1 or `usize::MAX`, never a panic.
pub fn expected_frames(first: f64, end: f64, fps: f64) -> usize {
    (((end - first) * fps - 1e-6).ceil().max(0.0) as usize).saturating_add(1)
}

/// The tick the script starts playing from before the first recorded one:
/// `preroll` ticks earlier, never below tick 0. Saturating, so a tick of
/// `f64::MIN` or NaN (from a hand-edited project) can't overflow.
fn preroll_tick(first: Tick, preroll: u32) -> i64 {
    (first.0.floor() as i64)
        .saturating_sub(i64::from(preroll))
        .max(0)
}

/// The least pre-roll of a path that roams first (the default pre-roll): the
/// spectator has to have left the player before the first recorded frame.
const ROAM_PREROLL: u32 = 128;

/// A path's pre-roll: the user's, but long enough for one that roams.
fn path_preroll(asked: u32, roam: bool) -> u32 {
    if roam { asked.max(ROAM_PREROLL) } else { asked }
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

/// [`failure_text`], with how far off the view was if the script noted it
/// (`view-side<u>-down<u>-tick<t>.campath.xml`).
fn shot_failure_text(dir: &Path, code: &str) -> String {
    let text = failure_text(code);
    if code != "pov-view" {
        return text;
    }
    let off = fs::read_dir(dir).ok().and_then(|files| {
        files.flatten().find_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let rest = name
                .strip_prefix("view-side")?
                .strip_suffix(".campath.xml")?;
            let (side, rest) = rest.split_once("-down")?;
            let (down, tick) = rest.split_once("-tick")?;
            let number = |s: &str| s.parse::<f64>().ok().filter(|n| n.is_finite());
            Some((number(side)?, number(down)?, number(tick)?))
        })
    });
    match off {
        Some((side, down, tick)) => {
            let way = if down < 0.0 { "above" } else { "below" };
            format!(
                "{text}: {side:.1} units beside and {:.1} {way} them at tick {tick}",
                down.abs()
            )
        }
        None => text,
    }
}

/// Words for a `failed-<code>` marker from the script.
fn failure_text(code: &str) -> String {
    match code {
        "load" => "HLAE could not load the exported campath".into(),
        "demo" => "the demo did not start playing within 2 minutes".into(),
        "seek" => "the seek to just before the first keyframe did not land".into(),
        "pov-player" => "the POV shot's player was not in the demo".into(),
        "pov-acquire" => "the spectator did not reach the POV shot's player in time".into(),
        "pov-target" => "CS2 switched to another player during the POV shot".into(),
        "pov-mode" => "CS2 left the first-person view during the POV shot".into(),
        "pov-view" => "the view left the player's eyes during the POV shot".into(),
        "pov-dead" => "the POV shot's player died during the shot".into(),
        "pov-check" => "the POV shot's per-frame check failed".into(),
        "follow-roam" => "the spectator did not start roaming before the follow shot".into(),
        "path-roam" => "the spectator did not start roaming before the impact shot".into(),
        "follow-mode" => "CS2 went into the player's eyes during the follow shot".into(),
        "follow-target" => "the follow shot's player had no body to follow".into(),
        "follow-check" => "the follow shot's per-frame check failed".into(),
        other => format!("the render script stopped ({other})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_off_the_eyes_says_how_far_and_where() {
        let dir = TestDir::new("render-view-off");
        let plain = "the view left the player's eyes during the POV shot";
        assert_eq!(shot_failure_text(&dir, "pov-view"), plain);
        let mark = |name: &str| fs::write(dir.join(name), "").unwrap();
        mark("view-sideNaN-downNaN-tick5.campath.xml");
        assert_eq!(shot_failure_text(&dir, "pov-view"), plain);
        fs::remove_file(dir.join("view-sideNaN-downNaN-tick5.campath.xml")).unwrap();
        mark("view-side33.4-down10.5-tick66656.campath.xml");
        assert_eq!(
            shot_failure_text(&dir, "pov-view"),
            format!("{plain}: 33.4 units beside and 10.5 below them at tick 66656")
        );
        assert_eq!(
            shot_failure_text(&dir, "pov-dead"),
            failure_text("pov-dead")
        );
        fs::remove_file(dir.join("view-side33.4-down10.5-tick66656.campath.xml")).unwrap();
        mark("view-side0.0-down-1.4-tick9.campath.xml");
        assert_eq!(
            shot_failure_text(&dir, "pov-view"),
            format!("{plain}: 0.0 units beside and 1.4 above them at tick 9")
        );
    }

    use crate::test_dir::TestDir;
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

    /// Removed when the test ends; not made yet (`prepare` makes it).
    fn temp_root(test: &str) -> TestDir {
        let d = TestDir::new(&format!("render-{test}"));
        fs::remove_dir(&d).unwrap();
        d
    }

    fn one(root: &Path, settings: &RenderSettings) -> RenderBatch {
        RenderBatch::prepare(
            &[path()],
            &[],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            settings,
            root,
        )
        .unwrap()
    }

    #[test]
    fn visual_settings_become_cvars_and_commands() {
        let names = |l: &ShotLook| -> Vec<(String, i32)> {
            l.options
                .iter()
                .map(|o| (o.name.clone(), o.value as i32))
                .collect()
        };
        // The defaults hide everything.
        let v = VisualSettings::default();
        let l = look(&v, None);
        assert_eq!(
            names(&l),
            [
                ("cl_drawhud".into(), 0),
                ("cl_drawhud_force_deathnotices".into(), -1),
                ("cl_drawhud_force_teamid_overhead".into(), -1),
                (XRAY_CVAR.into(), 0),
                ("r_show_build_info".into(), 0),
                ("cl_hud_telemetry_frametime_show".into(), 0),
                ("cl_hud_telemetry_ping_show".into(), 0),
                (VOICE_CVAR.into(), 0),
            ]
        );
        assert!(l.hide_panels && l.commands.is_empty() && l.undo.is_empty());
        assert!(l.hide_alerts);

        // Frag clip on a POV shot: crosshair and kill feed, the player's
        // kills only and highlighted, a custom gun, no flash.
        let mut frag = sightline_core::visuals::built_in_presets()
            .into_iter()
            .find(|p| p.name == "Frag clip")
            .unwrap()
            .settings;
        frag.kill_feed.lifetime = Some(4.5);
        frag.viewmodel.custom = true;
        frag.viewmodel.hand = Hand::Left;
        frag.no_flash = true;
        frag.radar = Radar::Hidden;
        let l = look(&frag, Some(7));
        let n = names(&l);
        assert_eq!(
            &n[..3],
            [
                ("cl_drawhud".into(), 1),
                (ONLY_DEATH_NOTICES_CVAR.into(), 1),
                (RADAR_CVAR.into(), -1),
            ]
        );
        assert!(n.contains(&(TARGET_ID_CVAR.into(), 0)));
        assert_eq!(
            l.commands,
            [
                "mirv_deathmsg localPlayer x7",
                "mirv_deathmsg filter add attackerMatch=!x7 block=1",
                "mirv_deathmsg filter add assisterId=-1 assistedflash=0",
                "mirv_deathmsg lifetime 4.5",
                "mirv_deathmsg lifetimeMod 1",
                "mirv_viewmodel set 2 2.5 -2 68 1",
                "mirv_viewmodel enabled 1",
            ]
        );
        assert_eq!(
            l.undo,
            [
                "mirv_deathmsg localPlayer default",
                "mirv_deathmsg filter clear",
                "mirv_deathmsg lifetime default",
                "mirv_deathmsg lifetimeMod default",
                "mirv_viewmodel enabled 0",
            ]
        );
        // No flash runs before the seek, which resends the flash alpha.
        assert_eq!(l.seek_commands, ["mirv_noflash 1"]);
        assert_eq!(l.seek_undo, ["mirv_noflash 0"]);
        // A camera path has no player: nobody highlighted, every kill shown
        // (still without assists), no gun.
        let l = look(&frag, None);
        assert_eq!(
            l.commands,
            [
                "mirv_deathmsg localPlayer x1",
                "mirv_deathmsg filter add assisterId=-1 assistedflash=0",
                "mirv_deathmsg lifetime 4.5",
                "mirv_deathmsg lifetimeMod 1",
            ]
        );
        // Highlight off on a POV shot also points it at nobody, since
        // CS2 highlights the spectated player by itself.
        let mut plain = frag.clone();
        plain.kill_feed.highlight_pov = false;
        assert_eq!(
            look(&plain, Some(7)).commands[0],
            "mirv_deathmsg localPlayer x1"
        );
        // No kill feed, no kill feed commands; a hidden gun is a cvar.
        let mut game = frag.clone();
        game.hud = HudMode::Hidden;
        game.viewmodel.shown = false;
        let l = look(&game, Some(7));
        assert!(l.commands.is_empty());
        assert_eq!(l.seek_commands, ["mirv_noflash 1"]);
        assert!(names(&l).contains(&(VIEWMODEL_CVAR.into(), 0)));
        // The game's HUD sets no HUD cvars.
        let hud = VisualSettings {
            hud: HudMode::Game,
            hide_target_id: false,
            ..VisualSettings::default()
        };
        let n = names(&look(&hud, None));
        assert!(
            !n.iter()
                .any(|(n, _)| n == DRAW_HUD_CVAR || n == DEATH_NOTICES_CVAR)
        );
        // CS2's centre alerts are hidden in every HUD mode but the game's.
        for mode in HudMode::ALL {
            let v = VisualSettings {
                hud: mode,
                ..VisualSettings::default()
            };
            for (pov, eyes) in [(None, false), (Some(7), true), (Some(7), false)] {
                assert_eq!(
                    look_for(&v, pov, eyes).hide_alerts,
                    mode != HudMode::Game,
                    "{mode:?} {pov:?} {eyes}"
                );
            }
        }
    }

    #[test]
    fn hide_assists_adds_one_rule_wherever_the_kill_feed_shows() {
        const HIDE: &str = "mirv_deathmsg filter add assisterId=-1 assistedflash=0";
        const ONLY: &str = "mirv_deathmsg filter add attackerMatch=!x7 block=1";
        const CLEAR: &str = "mirv_deathmsg filter clear";
        // POV, follow and path shots.
        let shots = [(Some(7), true), (Some(7), false), (None, false)];
        for hud in HudMode::ALL {
            for (pov, eyes) in shots {
                for only in [false, true] {
                    for highlight in [false, true] {
                        let mut v = VisualSettings {
                            hud,
                            ..VisualSettings::default()
                        };
                        v.kill_feed.only_pov_kills = only;
                        v.kill_feed.highlight_pov = highlight;
                        let off = look_for(&v, pov, eyes);
                        v.kill_feed.hide_assists = true;
                        let on = look_for(&v, pov, eyes);
                        let what = format!("{hud:?} {pov:?} {eyes} {only} {highlight}");
                        if hud == HudMode::Hidden {
                            assert_eq!(on, off, "{what}");
                            continue;
                        }
                        // Off: as before the option.
                        let only = only && pov.is_some();
                        let who = if highlight { pov.unwrap_or(1) } else { 1 };
                        let local = format!("mirv_deathmsg localPlayer x{who}");
                        let mut want = vec![local.as_str()];
                        want.extend(only.then_some(ONLY));
                        assert_eq!(off.commands, want, "{what}");
                        assert_eq!(off.undo.iter().any(|u| u == CLEAR), only, "{what}");
                        // On: one more rule, and still one undo for both.
                        want.push(HIDE);
                        assert_eq!(on.commands, want, "{what}");
                        assert_eq!(
                            on.undo,
                            ["mirv_deathmsg localPlayer default", CLEAR],
                            "{what}"
                        );
                        // Nothing else about the shot changes.
                        assert_eq!(on.options, off.options, "{what}");
                        assert_eq!(on.seek_commands, off.seek_commands, "{what}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_kind_without_the_kill_feed_gets_no_assist_rule() {
        use sightline_core::visuals::{ShowOn, TakeKind, built_in_presets};
        let frag = built_in_presets()
            .into_iter()
            .find(|p| p.name == "Frag clip")
            .unwrap();
        let mut v = Visuals::from_preset(&frag);
        v.show_on = ShowOn {
            pov: true,
            follow: false,
            paths: false,
        };
        let has_rule = |kind, pov, eyes| {
            look_for(&v.resolve(None, kind), pov, eyes)
                .commands
                .iter()
                .any(|c| c.contains("assisterId"))
        };
        assert!(has_rule(TakeKind::Pov, Some(7), true));
        assert!(!has_rule(TakeKind::Follow, Some(7), false));
        assert!(!has_rule(TakeKind::Path, None, false));
    }

    #[test]
    fn each_shot_gets_its_own_look() {
        let root = temp_root("looks");
        let mut s = RenderSettings::default();
        s.visuals.settings.hide_demo_panels = false;
        let b = one(&root, &s);
        let shot = &b.script.shots[0];
        assert_eq!(shot.look, look(&s.visuals.settings, None));
        assert!(!shot.look.hide_panels);
        // The script saves every option any shot sets.
        assert_eq!(b.script.options, shot.look.options);
        // A path's own visuals win over the project's.
        let mut own = Visuals::default();
        own.settings.sky = Sky::Off;
        assert_eq!(s.visuals_of(Some(&own), TakeKind::Path).sky, Sky::Off);
        assert_eq!(s.visuals_of(None, TakeKind::Path).sky, Sky::Map);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mp4_quality_picks_the_recording_setting() {
        let root = temp_root("mp4-quality");
        // HLAE's own CRF records with HLAE's own setting, nothing added.
        let s = RenderSettings::default();
        assert_eq!(s.mp4_crf, HLAE_MP4_CRF);
        let b = one(&root, &s);
        assert_eq!(b.script.preset.as_deref(), Some(DEFAULT_PRESET));
        assert!(b.script.setup.is_empty());
        // Another CRF adds Sightline's setting first and records with it.
        let high = RenderSettings {
            mp4_crf: 18,
            ..s.clone()
        };
        let b = one(&root, &high);
        assert_eq!(b.script.preset.as_deref(), Some("sightlineMp4Crf18"));
        assert_eq!(b.script.setup, [mp4_setting(18).unwrap().1]);
        let js = fs::read_to_string(b.dir.join(SCRIPT)).unwrap();
        assert!(js.contains("sightlineMp4Crf18"));
        // Other formats keep their preset whatever the CRF.
        let mut tga = high.clone();
        RenderFormat::Tga.apply(&mut tga);
        let b = one(&root, &tga);
        assert_eq!(b.script.preset, tga.preset);
        assert!(b.script.setup.is_empty());
        // Out of range is refused.
        for crf in [0, 52] {
            let bad = RenderSettings {
                mp4_crf: crf,
                ..s.clone()
            };
            assert!(bad.validate().is_err(), "{crf}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_render_settings_migrate() {
        // Before visual settings: the hide options sat in RenderSettings.
        let old: RenderSettings = serde_json::from_str(
            r#"{"hud":"KillFeed","hide_xray":false,"hide_overhead":false,"hide_demo_panels":false}"#,
        )
        .unwrap();
        let v = &old.visuals.settings;
        assert_eq!(old.visuals.preset, None);
        assert_eq!(v.hud, HudMode::KillFeed);
        assert!(!v.hide_xray && !v.hide_overhead && !v.hide_demo_panels);
        assert!(v.hide_build_info && v.hide_telemetry);
        assert!(!v.hide_target_id, "older renders never hid it");
        // Saved again, it reads back the same.
        let again: RenderSettings =
            serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        assert_eq!(again, old);
        // New settings keep their visuals.
        let mut s = RenderSettings::default();
        s.visuals.settings.no_fog = true;
        let back: RenderSettings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn older_render_settings_show_the_hud_on_every_kind() {
        // No visuals at all, visuals without the field, and nothing.
        for old in [
            r#"{"hud":"KillFeed"}"#,
            r#"{"visuals":{"preset":null,"settings":{"hud":"KillFeed"}}}"#,
        ] {
            let s: RenderSettings = serde_json::from_str(old).unwrap();
            for kind in TakeKind::ALL {
                assert_eq!(s.visuals_of(None, kind).hud, HudMode::KillFeed, "{old}");
            }
        }
        let s: RenderSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.visuals.show_on, ShowOn::ALL);
        // A new project has its own start, and keeps it when saved.
        let new = RenderSettings::new_project();
        assert_eq!(new.visuals.show_on, ShowOn::NEW_PROJECT);
        let back: RenderSettings =
            serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!(back, new);
        let rest = RenderSettings {
            visuals: Visuals::default(),
            ..new
        };
        assert_eq!(rest, RenderSettings::default(), "nothing else differs");
    }

    #[test]
    fn show_on_decides_what_each_kind_records() {
        use sightline_core::visuals::{CrosshairChoice, built_in_presets};
        let root = temp_root("show-on");
        let mut s = RenderSettings::new_project();
        s.visuals = Visuals::from_preset(&built_in_presets()[1]);
        s.visuals.settings.radar = Radar::Shown;
        s.visuals.settings.no_fog = true;
        s.visuals.settings.crosshair = CrosshairChoice::Drawn(sightline_core::Crosshair::default());
        let mut follow = pov("Follow", 2500, 2800);
        follow.follow = Some(sightline_core::FollowCamera::default());
        let mut own = path_at("Own", 5000);
        own.visuals = Some(Visuals::own_from_preset(&built_in_presets()[1]));
        let record = |s: &RenderSettings| {
            RenderBatch::prepare(
                &[path_at("Path", 4000), own.clone()],
                &[pov("Eyes", 1500, 1800), follow.clone()],
                TickRate::CS2_DEMO,
                Path::new("demo.dem"),
                s,
                &root,
            )
            .unwrap()
            .shots
            .into_iter()
            .map(|j| j.shot.look)
            .collect::<Vec<_>>()
        };
        let cvar =
            |l: &ShotLook, name: &str| l.options.iter().find(|o| o.name == name).map(|o| o.value);
        let deaths = |l: &ShotLook| l.commands.iter().any(|c| c.starts_with("mirv_deathmsg"));

        let looks = record(&s);
        let [eyes, behind, path, own_path] = &looks[..] else {
            panic!("{} shots", looks.len());
        };
        // The POV shot: only that player's kills, the radar, a crosshair.
        assert!(eyes.commands.contains(
            &"mirv_deathmsg filter add attackerMatch=!x76561197960265750 block=1".to_string()
        ));
        assert_eq!(cvar(eyes, RADAR_CVAR), Some(1.0));
        assert!(eyes.crosshair.is_some());
        // The kinds that are off: no HUD, kill feed, radar or crosshair,
        // but the rest of the look.
        for l in [behind, path] {
            assert_eq!(cvar(l, DRAW_HUD_CVAR), Some(0.0));
            assert_eq!(cvar(l, DEATH_NOTICES_CVAR), Some(-1.0));
            assert_eq!(cvar(l, RADAR_CVAR), Some(-1.0));
            assert!(!deaths(l) && l.crosshair.is_none() && l.hide_alerts);
            assert_eq!(cvar(l, FOG_ENABLE_CVAR), Some(0.0));
        }
        // A path's own look ignores the switches.
        assert!(deaths(own_path));
        assert_eq!(cvar(own_path, DRAW_HUD_CVAR), Some(1.0));

        // All on, as in an older project: every kind shows it.
        s.visuals.show_on = Default::default();
        for l in record(&s) {
            assert!(deaths(&l));
            assert_ne!(cvar(&l, DEATH_NOTICES_CVAR), Some(-1.0));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_follow_shot_sees_no_first_person_settings() {
        use sightline_core::visuals::{CrosshairChoice, HudMode};
        let mut v = VisualSettings {
            hud: HudMode::CrosshairKillFeed,
            crosshair: CrosshairChoice::Drawn(sightline_core::Crosshair::default()),
            ..VisualSettings::default()
        };
        v.viewmodel.shown = false;
        v.kill_feed.highlight_pov = true;
        let l = look_for(&v, Some(7), false);
        assert_eq!(l.crosshair, None, "nothing drawn behind the player");
        assert!(l.options.iter().all(|o| o.name != VIEWMODEL_CVAR));
        assert!(l.options.iter().all(|o| o.name != CROSSHAIR_CVAR));
        // The kill feed still knows the player.
        assert!(
            l.commands
                .contains(&"mirv_deathmsg localPlayer x7".to_string())
        );
        assert_eq!(look_for(&v, Some(7), true), look(&v, Some(7)));
    }

    #[test]
    fn prepares_a_follow_shot() {
        let root = temp_root("follow");
        let mut s = pov("Behind", 1500, 1800);
        s.follow = Some(sightline_core::FollowCamera {
            back: f64::NAN,
            right: -30.0,
            up: 9000.0,
            smoothing: 0.2,
            ..Default::default()
        });
        let batch = RenderBatch::prepare(
            &[],
            &[s],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &RenderSettings::default(),
            &root,
        )
        .unwrap();
        let job = &batch.shots[0];
        let f = job.shot.pov.as_ref().unwrap().follow.unwrap();
        // Normalised: a bad number is the shoulder's, a big one clamped.
        assert_eq!(f.back, sightline_core::pov::SHOULDER.back);
        assert_eq!((f.right, f.up, f.smoothing), (-30.0, 500.0, 0.2));
        let json = fs::read_to_string(job.dir.join(JOB)).unwrap();
        assert!(json.contains("\"follow\": {"), "{json}");
        assert_eq!(&RenderJob::open(&job.dir).unwrap(), job);
        for c in POV_CVARS {
            assert!(batch.script.cvars.iter().any(|n| n == c), "{c} is put back");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_chosen_crosshair_hides_the_games_in_pov_shots() {
        use sightline_core::visuals::{CrosshairChoice, HudMode};
        let cvar =
            |l: &ShotLook, name: &str| l.options.iter().find(|o| o.name == name).map(|o| o.value);
        let drawn = sightline_core::Crosshair::default();
        let v = VisualSettings {
            hud: HudMode::CrosshairKillFeed,
            crosshair: CrosshairChoice::Drawn(drawn.clone()),
            ..VisualSettings::default()
        };
        // POV: kill feed only, and the crosshair carried for afterwards.
        let l = look(&v, Some(7));
        assert_eq!(cvar(&l, DRAW_HUD_CVAR), Some(0.0));
        assert_eq!(cvar(&l, DEATH_NOTICES_CVAR), Some(1.0));
        assert_eq!(cvar(&l, ONLY_DEATH_NOTICES_CVAR), None);
        assert_eq!(l.crosshair, Some(drawn));
        // A camera path ignores the choice.
        let l = look(&v, None);
        assert_eq!(
            l,
            look(
                &VisualSettings {
                    crosshair: CrosshairChoice::Own,
                    ..v.clone()
                },
                None
            )
        );
        assert_eq!(l.crosshair, None);

        // The game's HUD with no crosshair: `crosshair 0`.
        let v = VisualSettings {
            hud: HudMode::Game,
            crosshair: CrosshairChoice::None,
            ..VisualSettings::default()
        };
        let l = look(&v, Some(7));
        assert_eq!(cvar(&l, CROSSHAIR_CVAR), Some(0.0));
        assert_eq!(l.crosshair, None);
        assert_eq!(cvar(&look(&v, None), CROSSHAIR_CVAR), None);
    }

    #[test]
    fn grade_rides_with_the_look_but_sets_nothing_in_game() {
        assert_eq!(look(&VisualSettings::default(), None).grade, None);
        let plain = look(&VisualSettings::default(), Some(7));
        let grade = sightline_core::ColourGrade {
            saturation: 1.3,
            ..Default::default()
        };
        let v = VisualSettings {
            grade: grade.clone(),
            ..VisualSettings::default()
        };
        let l = look(&v, Some(7));
        assert_eq!(l.grade, Some(grade));
        assert_eq!(
            (l.options, l.commands, l.undo),
            (plain.options, plain.commands, plain.undo)
        );
    }

    #[test]
    fn world_look_sets_exposure_and_sky() {
        // Default: no exposure cvars, no sky commands.
        let l = look(&VisualSettings::default(), None);
        assert!(!l.options.iter().any(|o| o.name.starts_with("mat_tonemap")));
        assert!(l.commands.is_empty());

        let v = VisualSettings {
            exposure: Exposure::Fixed(2.5),
            sky: Sky::Swap("materials/skybox/sky_rain_night_01.vmat_c".into()),
            sky_tint: Some([255, 0, 0]),
            sky_brightness: 0.5,
            sky_clouds: false,
            ..VisualSettings::default()
        };
        let l = look(&v, Some(7));
        let exposure: Vec<(&str, f64)> = l
            .options
            .iter()
            .filter(|o| o.what == "the exposure")
            .map(|o| (o.name.as_str(), o.value))
            .collect();
        assert_eq!(
            exposure,
            [(EXPOSURE_MIN_CVAR, 2.5), (EXPOSURE_MAX_CVAR, 2.5)]
        );
        assert_eq!(
            l.commands,
            [
                "mirv_sky material materials/skybox/sky_rain_night_01.vmat_c",
                "mirv_sky color 255 0 0 128",
                "mirv_sky clouds draw 0",
            ]
        );
        assert_eq!(
            l.undo,
            [
                "mirv_sky material default",
                "mirv_sky color default",
                "mirv_sky clouds draw 1",
            ]
        );

        // Off is the black sky, never tinted; out-of-range values are
        // clamped; dimming alone tints white.
        let v = VisualSettings {
            exposure: Exposure::Fixed(99.0),
            sky: Sky::Off,
            sky_tint: Some([1, 2, 3]),
            ..VisualSettings::default()
        };
        let l = look(&v, None);
        assert!(
            l.options
                .iter()
                .any(|o| o.name == EXPOSURE_MAX_CVAR && o.value == 4.0)
        );
        assert_eq!(
            l.commands,
            ["mirv_sky material materials/skybox/sky_black.vmat_c"]
        );
        let v = VisualSettings {
            sky_brightness: 0.2,
            ..VisualSettings::default()
        };
        assert_eq!(look(&v, None).commands, ["mirv_sky color 255 255 255 51"]);

        // A material that could break the console line is never sent.
        let v = VisualSettings {
            sky: Sky::Swap("materials/skybox/x.vmat_c; quit".into()),
            ..VisualSettings::default()
        };
        assert!(look(&v, None).commands.is_empty());
    }

    #[test]
    fn settings_default_and_validate() {
        let s = RenderSettings::default();
        assert!(s.validate().is_ok());
        assert_eq!((s.width, s.height), (1920, 1080));
        assert!(s.visuals.settings.hide_xray);
        // Settings saved before visual settings read as they recorded then.
        let mut old: RenderSettings = serde_json::from_str("{}").unwrap();
        assert!(!old.visuals.settings.hide_target_id);
        old.visuals.settings.hide_target_id = true;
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
    fn a_roaming_path_is_prepared_as_one() {
        let root = temp_root("roam");
        let mut impact = path_at("Impact", 2000);
        impact.roam = true;
        let batch = RenderBatch::prepare(
            &[impact, path_at("Plain", 5000)],
            &[],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &RenderSettings::default(),
            &root,
        )
        .unwrap();
        let roams: Vec<_> = batch.shots.iter().map(|s| s.shot.roam).collect();
        assert_eq!(roams, [true, false]);
        // The spectator cvars it sets are put back at the end.
        for c in POV_CVARS {
            assert!(batch.script.cvars.iter().any(|n| n == c), "{c}");
        }
        // Roaming takes a moment, so its pre-roll has a lower bound.
        let short = RenderSettings {
            preroll_ticks: 8,
            ..RenderSettings::default()
        };
        let mut impact = path_at("Impact", 2000);
        impact.roam = true;
        let batch = RenderBatch::prepare(
            &[impact, path_at("Plain", 5000)],
            &[],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &short,
            &root,
        )
        .unwrap();
        let from: Vec<_> = batch.shots.iter().map(|s| s.shot.preroll_tick).collect();
        assert_eq!(from, [2000 - 128, 5000 - 8]);
        assert_eq!((path_preroll(300, true), path_preroll(8, true)), (300, 128));
        assert!(!failure_text("path-roam").contains("the render script stopped"));
        fs::remove_dir_all(&root).unwrap();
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
            &[],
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
        assert!(
            matches!(&first.kind, ShotKind::Path(p) if p.hold),
            "exported with hold on"
        );
        for f in [SHOT, JOB] {
            assert!(first.dir.join(f).is_file(), "{f}");
        }
        assert_eq!(first.shot.preroll_tick, 2000 - 128);
        assert_eq!(first.shot.start_time, 31.25);
        assert_eq!(first.shot.end_time, 2192.0 / 64.0);
        assert_eq!(batch.script.shots.len(), 2);
        assert_eq!(batch.script.lead_in, 3.0 / 60.0);
        assert!(batch.script.cvars.is_empty());
        assert!(batch.script.options.iter().any(|o| o.name == XRAY_CVAR));

        let cmd = batch.command_line().unwrap().to_string();
        assert!(
            cmd.starts_with(
                "-steam -insecure -novconsole -console -sw -w 2560 -h 1440 +mirv_script_load \""
            ),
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
        let sizes: Vec<usize> = batch.shots.iter().map(RenderJob::expected_frames).collect();
        // 3 lead-in frames, then 192 ticks at 64 tick/s and 60 fps.
        assert_eq!(sizes[0], 3 + 181);
        let total = sizes.iter().sum();
        assert_eq!(batch.frame_progress(), FrameProgress { done: 0, total });
        // The script's progress file: one key, at the frames recorded.
        let progress = |n: usize| {
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>
<campath>
	<points>
		<p t=\"{n}.000000\" x=\"0\" y=\"0\" z=\"0\" fov=\"90\" rx=\"0\" ry=\"0\" rz=\"0\" qw=\"1\" qx=\"0\" qy=\"0\" qz=\"0\"/>
	</points>
</campath>
"
            )
        };
        fs::write(first.dir.join(PROGRESS), progress(60)).unwrap();
        assert_eq!(first.recorded_frames(), 60);
        assert_eq!(batch.frame_progress().done, 60);
        // A half-written file reads as nothing, never as more.
        fs::write(first.dir.join(PROGRESS), "<?xml").unwrap();
        assert_eq!(batch.frame_progress().done, 0);
        fs::write(first.dir.join(PROGRESS), progress(9999)).unwrap();
        assert_eq!(batch.frame_progress().done, sizes[0], "capped at the shot");
        fs::write(first.dir.join("failed-seek.campath.xml"), "").unwrap();
        assert_eq!(batch.poll(), BatchState::Running { finished: 1 });
        assert_eq!(
            batch.frame_progress().done,
            sizes[0],
            "a failed shot counts in full"
        );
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

    fn pov(name: &str, start: i32, end: i32) -> PovShot {
        let mut s = PovShot::new(
            name,
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick::from_int(start),
            Tick::from_int(end),
        );
        s.fps = Some(30.0);
        s.fov = Some(100.0);
        s
    }

    #[test]
    fn a_look_test_records_only_each_takes_window() {
        let root = temp_root("window");
        let p = path_at("Door", 2000);
        let mut held = p.clone();
        held.hold = true;
        let full_campath = campath::write_campath(&held, TickRate::CS2_DEMO).unwrap();
        let batch = RenderBatch::prepare_takes(
            vec![
                (ShotKind::Path(p), Some((Tick(2064.0), Tick(2128.0)))),
                (
                    ShotKind::Pov(pov("Entry", 1500, 1800)),
                    Some((Tick(1600.0), Tick(1664.0))),
                ),
                (ShotKind::Pov(pov("Whole", 1500, 1800)), None),
            ],
            &PlayerNames::default(),
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &RenderSettings::default(),
            &root,
        )
        .unwrap();
        let (door, entry, whole) = (&batch.shots[0], &batch.shots[1], &batch.shots[2]);
        // The path records 1 s of its 3 s, on its whole campath.
        assert_eq!(door.shot.preroll_tick, 2064 - 128);
        assert_eq!(door.shot.start_tick, 2064.0);
        assert_eq!(
            (door.shot.start_time, door.shot.end_time),
            (2064.0 / 64.0, 2128.0 / 64.0)
        );
        assert_eq!(
            fs::read_to_string(door.dir.join(SHOT)).unwrap(),
            full_campath
        );
        // The POV shot is cut to its window, in the job and the script.
        let ShotKind::Pov(e) = &entry.kind else {
            panic!("a POV shot")
        };
        assert_eq!((e.start, e.end), (Tick(1600.0), Tick(1664.0)));
        assert_eq!(entry.shot.preroll_tick, 1600 - 128);
        assert_eq!(batch.script.shots[1].start_tick, 1600.0);
        assert_eq!(RenderJob::open(&entry.dir).unwrap(), *entry);
        // Without a window nothing changes.
        assert_eq!(
            (whole.shot.start_time, whole.shot.end_time),
            (1500.0 / 64.0, 1800.0 / 64.0)
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_look_tests_disk_estimate_counts_each_takes_own_frame_rate() {
        let root = temp_root("tga-bytes");
        let settings = RenderSettings {
            fps: 60.0,
            width: 1920,
            height: 1080,
            ..RenderSettings::default()
        };
        let mut fast = pov("Fast", 1500, 1800);
        fast.fps = Some(240.0);
        let mut plain = pov("Plain", 1500, 1800);
        plain.fps = None;
        // 2 s windows (128 ticks at 64 tps): a 240 fps POV in a 60 fps project.
        let w = Some((Tick(1600.0), Tick(1728.0)));
        let batch = RenderBatch::prepare_takes(
            vec![(ShotKind::Pov(fast), w), (ShotKind::Pov(plain), w)],
            &PlayerNames::default(),
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &settings,
            &root,
        )
        .unwrap();
        let (f, p) = (&batch.shots[0], &batch.shots[1]);
        assert_eq!((f.fps, p.fps), (240.0, 60.0));
        // 2 s plus 3 lead-in frames, both ends counted.
        assert_eq!(f.expected_frames(), 2 * 240 + 3 + 1);
        assert_eq!(p.expected_frames(), 2 * 60 + 3 + 1);
        let frame = 1920 * 1080 * 3;
        let slack = crate::look_test::SLACK_FRAMES;
        assert_eq!(
            crate::look_test::tga_bytes(&settings, &batch.shots),
            frame * (484 + slack) + frame * (124 + slack)
        );
        // The project's rate for both would be a quarter of the fast take.
        assert!(crate::look_test::tga_bytes(&settings, &batch.shots) > frame * 2 * 300);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_graded_look_tests_estimate_counts_the_retouch_scratch_copy() {
        let root = temp_root("tga-bytes-graded");
        let mut settings = RenderSettings {
            fps: 240.0,
            width: 1920,
            height: 1080,
            ..RenderSettings::default()
        };
        let w = Some((Tick(1600.0), Tick(1728.0)));
        let prepare = |settings: &RenderSettings, name: &str| {
            let mut shot = pov("Shot", 1500, 1800);
            shot.fps = None;
            let kind = ShotKind::Pov(shot);
            RenderBatch::prepare_takes(
                vec![(kind.clone(), w), (crate::look_test::plain(&kind), w)],
                &PlayerNames::default(),
                TickRate::CS2_DEMO,
                Path::new("demo.dem"),
                settings,
                &root.join(name),
            )
            .unwrap()
        };
        let plain = prepare(&settings, "plain");
        settings.visuals.settings.grade.contrast = 1.15;
        let graded = prepare(&settings, "graded");
        // Only the look take is retouched; the plain one never is.
        assert!(graded.shots[0].retouches() && !graded.shots[1].retouches());
        assert!(!plain.shots[0].retouches());
        let take = (graded.shots[0].expected_frames() as u64 + crate::look_test::SLACK_FRAMES)
            * 1920
            * 1080
            * 3;
        assert_eq!(
            crate::look_test::tga_bytes(&settings, &graded.shots),
            crate::look_test::tga_bytes(&settings, &plain.shots) + take
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn prepares_pov_shots_beside_paths() {
        let root = temp_root("pov");
        let batch = RenderBatch::prepare(
            &[path_at("Door", 2000)],
            &[pov("Entry", 1500, 1800)],
            TickRate::CS2_DEMO,
            Path::new("demo.dem"),
            &RenderSettings::default(),
            &root,
        )
        .unwrap();
        let names: Vec<_> = batch.shots.iter().map(|s| s.name().to_string()).collect();
        assert_eq!(names, ["Entry", "Door"], "in recording order");
        let (eyes, door) = (&batch.shots[0], &batch.shots[1]);
        assert!(eyes.dir.join(JOB).is_file());
        assert!(!eyes.dir.join(SHOT).exists(), "a POV shot has no campath");
        let cfg = eyes.shot.pov.as_ref().unwrap();
        assert_eq!(cfg.steamid, "76561197960265750");
        assert_eq!(cfg.fov, Some(100.0));
        assert_eq!((eyes.fps, eyes.shot.fps), (30.0, 30.0));
        assert_eq!(eyes.shot.lead_in, LEAD_IN_FRAMES / 30.0);
        assert!(eyes.shot.audio, "POV shots record sound by default");
        assert_eq!(eyes.shot.preroll_tick, 1500 - 128);
        assert_eq!(eyes.shot.start_time, 1500.0 / 64.0);
        assert_eq!(eyes.shot.end_time, 1800.0 / 64.0);
        assert!(!door.shot.audio, "paths record sound only when asked");
        assert_eq!(door.shot.fps, 60.0);
        for c in POV_CVARS {
            assert!(batch.script.cvars.iter().any(|n| n == c), "{c} is put back");
        }
        let json = fs::read_to_string(eyes.dir.join(JOB)).unwrap();
        assert!(json.contains("\"pov\": {"), "{json}");
        let json = fs::read_to_string(door.dir.join(JOB)).unwrap();
        assert!(json.contains("\"path\": {"), "old folders read the same");
        assert_eq!(&RenderJob::open(&eyes.dir).unwrap(), eyes);
        let reopened = RenderJob::open(&door.dir).unwrap();
        assert!(matches!(reopened.kind, ShotKind::Path(_)));
        assert_eq!(reopened.shot, door.shot);
        let reopened = RenderBatch::open(&batch.dir).unwrap();
        assert_eq!(reopened.shots[0], *eyes);
        assert_eq!(reopened.script, batch.script);
        let js = fs::read_to_string(batch.dir.join(SCRIPT)).unwrap();
        assert!(js.contains(r#""steamid": "76561197960265750""#));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_batch_loads_one_depth_of_field_and_switches_reshade_per_shot() {
        let root = temp_root("dof");
        let rate = TickRate::CS2_DEMO;
        let demo = Path::new("demo.dem");
        let dof = DepthOfField {
            on: true,
            focus: 400.0,
            blur: 0.7,
        };
        let mut settings = RenderSettings::default();
        let mut blurred = path_at("Door", 2000);
        let mut own = settings.visuals.clone();
        own.settings.dof = dof;
        blurred.visuals = Some(own.clone());
        let mut eyes = pov("Entry", 1500, 1800);
        eyes.visuals = Some(own.clone());
        let plain = path_at("Long", 3000);
        let batch = RenderBatch::prepare(
            &[blurred.clone(), plain.clone()],
            &[eyes],
            rate,
            demo,
            &settings,
            &root,
        )
        .unwrap();
        assert_eq!(batch.dof, Some(dof));
        let switch = |name: &str| {
            let s = batch.shots.iter().find(|s| s.name() == name).unwrap();
            let on = s
                .shot
                .look
                .commands
                .iter()
                .find(|c| c.starts_with("mirv_reshade"));
            assert!(
                s.shot
                    .look
                    .undo
                    .iter()
                    .any(|u| u == "mirv_reshade enabled 1")
            );
            on.cloned()
        };
        assert_eq!(switch("Door").as_deref(), Some("mirv_reshade enabled 1"));
        assert_eq!(switch("Entry").as_deref(), Some("mirv_reshade enabled 1"));
        assert_eq!(switch("Long").as_deref(), Some("mirv_reshade enabled 0"));
        assert_eq!(RenderBatch::open(&batch.dir).unwrap().dof, Some(dof));
        let flags = |b: &RenderBatch| {
            b.shots
                .iter()
                .map(|s| (s.name().to_owned(), s.dof))
                .collect::<Vec<_>>()
        };
        let mut want = flags(&batch);
        want.sort();
        assert_eq!(
            want,
            [
                ("Door".to_owned(), true),
                ("Entry".to_owned(), true),
                ("Long".to_owned(), false)
            ]
        );
        assert_eq!(
            flags(&RenderBatch::open(&batch.dir).unwrap()),
            flags(&batch)
        );

        // The report: a shot with depth of field fails unless the launch's
        // ReShade.log confirms ReShade, the add-on and CinematicDOF.
        for s in batch.shots.iter().filter(|s| s.name() != "Entry") {
            fake_render(s, LEAD_IN_FRAMES);
            fs::write(s.dir.join(DONE), "").unwrap();
        }
        let verdict = |b: &BatchReport, name: &str| {
            let s = b.shots.iter().find(|s| s.name == name).unwrap();
            let RenderState::Finished(r) = &s.state else {
                panic!("{:?}", s.state);
            };
            (r.passed(), r.dof_error.clone())
        };
        let report = batch.report();
        let (passed, why) = verdict(&report, "Door");
        assert!(!passed);
        assert!(why.unwrap().contains("no log"));
        assert!(
            report
                .shots
                .iter()
                .find(|s| s.name == "Door")
                .map(|s| match &s.state {
                    RenderState::Finished(r) => r.problems().join(" "),
                    _ => String::new(),
                })
                .unwrap()
                .contains("depth of field may be missing")
        );
        assert_eq!(
            verdict(&report, "Long"),
            (true, None),
            "no depth of field, no check"
        );
        let logs = batch.dir.join(RESHADE_DIR);
        fs::create_dir_all(&logs).unwrap();
        fs::write(
            logs.join("ReShade.log"),
            include_str!("../../../fixtures/reshade/render-log.txt"),
        )
        .unwrap();
        let report = batch.report();
        assert_eq!(verdict(&report, "Door"), (true, None));
        assert_eq!(verdict(&report, "Long"), (true, None));

        // Without depth of field nothing changes: no ReShade, no command.
        let batch = RenderBatch::prepare(
            std::slice::from_ref(&plain),
            &[],
            rate,
            demo,
            &settings,
            &root,
        )
        .unwrap();
        assert_eq!(batch.dof, None);
        assert!(
            !batch.shots[0]
                .shot
                .look
                .commands
                .iter()
                .any(|c| c.contains("reshade"))
        );
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(batch.dir.join(BATCH)).unwrap()).unwrap();
        assert!(json.get("dof").is_none(), "no batch-level field without it");

        // Two values in one launch are refused before any folder is made.
        let mut other = own.clone();
        other.settings.dof.focus = 900.0;
        let mut second = path_at("Mid", 4000);
        second.visuals = Some(other);
        let before = fs::read_dir(&root).unwrap().count();
        let err = RenderBatch::prepare(&[blurred, second], &[], rate, demo, &settings, &root)
            .unwrap_err();
        assert!(err.to_string().contains(DOF_MISMATCH), "{err}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), before);
        // The project's look counts for shots without their own.
        settings.visuals.settings.dof = dof;
        assert_eq!(
            batch_dof([&settings.visuals.settings, &VisualSettings::default()]).unwrap(),
            Some(dof)
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_alone_leave_the_spectator_cvars() {
        let root = temp_root("nopov");
        let batch = one(&root, &RenderSettings::default());
        for c in POV_CVARS {
            assert!(!batch.script.cvars.iter().any(|n| n == c), "{c}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_a_pov_shot_it_cannot_render() {
        let root = temp_root("povrefuse");
        let rate = TickRate::CS2_DEMO;
        let demo = Path::new("demo.dem");
        let s = RenderSettings::default();
        let mut bot = pov("Bot", 100, 200);
        bot.player = 0;
        let err = RenderBatch::prepare(&[], &[bot], rate, demo, &s, &root).unwrap_err();
        assert!(err.to_string().contains("SteamID"), "{err}");
        let mut wide = pov("Wide", 100, 200);
        wide.fov = Some(200.0);
        let err = RenderBatch::prepare(&[], &[wide], rate, demo, &s, &root).unwrap_err();
        assert!(err.to_string().contains("FOV"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    /// Write what HLAE would for a POV shot: receipts and a video, and
    /// `audio.wav` if `audio`.
    fn fake_pov_render(job: &RenderJob, audio: bool) {
        let mut view = CameraPath::new("view");
        let mut clock = CameraPath::new("clock");
        let first = job.shot.start_time - job.shot.lead_in;
        let n = expected_frames(first, job.shot.end_time, job.fps);
        for i in 0..n {
            let t = first + i as f64 / job.fps;
            let tick = TickRate::CS2_DEMO.ticks(t);
            view.insert(CameraKey {
                tick,
                pos: [i as f64, 0.0, 64.0],
                rot: Quaternion::IDENTITY,
                fov: 100.0,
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
        let take = job.dir.join(TAKE).join("take0000");
        fs::create_dir_all(&take).unwrap();
        fs::write(take.join("video.mp4"), "").unwrap();
        if audio {
            fs::write(take.join(AUDIO), "").unwrap();
        }
        fs::write(job.dir.join(DONE), "").unwrap();
    }

    #[test]
    fn reports_a_pov_render() {
        let root = temp_root("povreport");
        let rate = TickRate::CS2_DEMO;
        let s = RenderSettings::default();
        let shots = [pov("A", 1000, 1300), pov("B", 2000, 2300)];
        let batch =
            RenderBatch::prepare(&[], &shots, rate, Path::new("demo.dem"), &s, &root).unwrap();
        fake_pov_render(&batch.shots[0], true);
        fake_pov_render(&batch.shots[1], false);
        let RenderState::Finished(a) = batch.shots[0].poll() else {
            panic!("A should be finished");
        };
        assert!(a.passed(), "{:?}", a.problems());
        assert!(a.audio.is_some() && a.audio_wanted);
        assert!((a.lead_in_frames - LEAD_IN_FRAMES).abs() < 1e-6);
        let RenderState::Finished(b) = batch.shots[1].poll() else {
            panic!("B should be finished");
        };
        assert!(
            b.problems().iter().any(|p| p.contains("audio.wav")),
            "{:?}",
            b.problems()
        );
        fs::write(batch.shots[0].dir.join("failed-pov-dead.campath.xml"), "").unwrap();
        assert!(matches!(batch.shots[0].poll(), RenderState::Failed(m) if m.contains("died")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_paths_it_cannot_render() {
        let root = temp_root("refuse");
        let rate = TickRate::CS2_DEMO;
        let demo = Path::new("demo.dem");
        let s = RenderSettings::default();
        let err = RenderBatch::prepare(&[], &[], rate, demo, &s, &root).unwrap_err();
        assert!(err.to_string().contains("no camera paths"));
        let mut short = CameraPath::new("Short");
        short.insert(path().keys()[0]);
        let err = RenderBatch::prepare(&[path(), short], &[], rate, demo, &s, &root).unwrap_err();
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
            c.cvars(),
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
        let eval = match &job.kind {
            ShotKind::Path(p) => p.evaluator(TickRate::CS2_DEMO).unwrap(),
            ShotKind::Pov(_) => panic!("fake_render is for camera paths"),
        };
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
    fn frame_and_preroll_arithmetic_holds_at_the_edges() {
        // Absurd spans saturate; NaN counts as an empty span.
        assert_eq!(expected_frames(0.0, f64::MAX, 60.0), usize::MAX);
        assert_eq!(expected_frames(f64::MIN, f64::MAX, f64::MAX), usize::MAX);
        assert_eq!(expected_frames(0.0, f64::INFINITY, 60.0), usize::MAX);
        assert_eq!(expected_frames(f64::NAN, 1.0, 60.0), 1);
        assert_eq!(expected_frames(0.0, 1.0, f64::NAN), 1);
        // The preroll start is never below tick 0 and never overflows.
        assert_eq!(preroll_tick(Tick::new(1000.0), 128), 872);
        assert_eq!(preroll_tick(Tick::new(100.0), 128), 0);
        assert_eq!(preroll_tick(Tick::new(f64::MIN), u32::MAX), 0);
        assert_eq!(preroll_tick(Tick::new(f64::NAN), 128), 0);
        assert_eq!(preroll_tick(Tick::new(f64::NEG_INFINITY), 128), 0);
        assert_eq!(
            preroll_tick(Tick::new(f64::MAX), 128),
            i64::MAX - 128,
            "a huge tick saturates, it doesn't wrap"
        );
        assert_eq!(
            preroll_tick(Tick::new(f64::INFINITY), u32::MAX),
            i64::MAX - i64::from(u32::MAX)
        );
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
