//! Play in CS2: a CS2 that stays open beside Sightline and shows a camera
//! path, POV shot or follow shot with its look, recording nothing
//! (research §27).
//!
//! **How Sightline reaches the game** (research §27.1 A, probed in §27.5).
//! CS2 is started once, through HLAE like a render ([`Session::command_line`]:
//! [`Cs2CommandLine::with_window`], always `-insecure`, plus
//! `+mirv_script_load "<resident.js>"`). The resident script polls the
//! session folder with `AdvancedfxFs.readDir` every [`POLL_MS`] and
//! `mirv.load`s the newest `msg-<n>.js` it hasn't seen (older unseen ones are
//! skipped). A message file only calls `SightlinePreview.send({...})` with a
//! [`Message`] as JSON. Sightline writes each file under another name and
//! renames it into place, because the probe saw a half-written file loaded,
//! failing, and never retried (§27.5).
//!
//! **Answers** come back as empty campath files, the only files a script
//! can write: `ack-<n>-<what>.campath.xml` ([`Ack`]), `ready.campath.xml`
//! once the script runs and `restored.campath.xml` once it put the cvars
//! back before quitting.
//!
//! **The loop runs every frame from `clientFrameStageNotify` stage 5, and from
//! `cViewRenderSetupView` when stage 5 didn't run since the last view:**
//! while the demo is paused stage 5 doesn't fire (probed, §27.5), and a
//! paused demo is exactly where a Stop leaves it.
//!
//! **A Play** ([`Play`]): `playdemo` only if another demo (or none) is
//! playing (`mirv.getDemoFilePath()`, HLAE 2.191+). Right after `playdemo`
//! the old demo still reports playing, so the new one counts as loaded only
//! once its path is the one asked for. Then the look's seek commands,
//! `demo_gototick` to the pre-roll ([`PREROLL_SECS`] before the start), and
//! once the tick lands: the look, then the camera: the campath (holding its
//! first key during the pre-roll), or the spectator on the player (`spec_mode
//! 2` and `spec_player`, re-sent every 25 frames until the observer target is
//! the player's pawn, then `spec_lock_to_current_player`), or a follow
//! camera returned from `cViewRenderSetupView` (the render script's
//! `followPose`, research §24). Past the end tick the demo pauses
//! ([`AtEnd::Pause`]) or goes back to the pre-roll ([`AtEnd::Loop`]).
//!
//! **The look** ([`ShotLook`], the same one a render of that shot gets).
//! Each cvar is saved the first time a message sets it; a cvar the previous
//! look set and this one doesn't goes back to its saved value; the previous
//! look's HLAE commands are undone (last first) before this one's run; panels
//! and alerts are shown again unless this look hides them. [`Message::Look`]
//! swaps the look of what is playing without seeking (Sightline's live
//! tweaking); its seek commands (`mirv_noflash`) act only from the next Play.
//! Stop and Quit put every saved cvar back. The drawn crosshair and the
//! colour grade are FFmpeg passes after a render, so the preview has neither
//! (research §23.12-§23.13).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sightline_core::names::PlayerNames;
use sightline_core::time::{Tick, TickRate};
use sightline_core::visuals::TakeKind;
use sightline_core::{CameraPath, FollowCamera, PovShot};

use crate::Cs2CommandLine;
use crate::campath::write_campath;
use crate::render::{RenderSettings, look, look_for};
use crate::script::{ALERT_PANELS, CvarSet, FOLLOW_FOV, HIDDEN_PANELS, POV_CVARS, ShotLook};

/// The resident script's file name in the session folder.
pub const RESIDENT: &str = "resident.js";
/// Every callback is registered under this name.
pub const PREVIEW_ID: &str = "sightline/preview";
/// How often the script lists the folder.
pub const POLL_MS: u32 = 100;
/// Seconds of demo before a shot's start that a Play seeks to: a POV lock
/// took 260-460 ms after the seek landed (§27.5).
pub const PREROLL_SECS: f64 = 1.0;
/// Seconds before the demo's last tick where a Play stops: a demo that
/// plays out stops and unloads, and the next Play then reloads it (§27.5).
pub const END_MARGIN_SECS: f64 = 1.0;
/// A demo load blocked the script 5-9 s in the probe; give it 2 minutes.
pub const DEMO_TIMEOUT_MS: u32 = 120_000;
/// How long a seek may take to land.
pub const SEEK_TIMEOUT_MS: u32 = 20_000;
/// After this long without reaching the player a POV Play says so (and
/// keeps trying).
pub const POV_SLOW_MS: u32 = 3_000;
/// The cvar that stops CS2 sleeping while it isn't focused (HLAE zeroes it
/// only while recording, research §13).
pub const FOCUS_SLEEP_CVAR: &str = "engine_no_focus_sleep";
/// The preview window's size unless Settings > Preview gives another
/// (owner, 2026-12-06; research §27.6).
pub const PREVIEW_WIDTH: u32 = 1280;
pub const PREVIEW_HEIGHT: u32 = 720;

/// What a Play does when it reaches its end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AtEnd {
    /// Pause the demo on the last frame.
    #[default]
    Pause,
    /// Go back to the pre-roll and play it again.
    Loop,
}

/// Preview options (Settings > Preview).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PreviewOptions {
    pub width: u32,
    pub height: u32,
    /// `engine_no_focus_sleep 0` while a Play runs, so CS2 doesn't slow down
    /// while Sightline has the focus.
    pub keep_awake: bool,
    pub at_end: AtEnd,
}

impl Default for PreviewOptions {
    fn default() -> Self {
        Self {
            width: PREVIEW_WIDTH,
            height: PREVIEW_HEIGHT,
            keep_awake: true,
            at_end: AtEnd::Pause,
        }
    }
}

/// The camera of a Play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Camera {
    /// A campath file Sightline wrote beside the message.
    Path { campath: String },
    /// In the player's eyes.
    Pov { steamid: String, fov: Option<f64> },
    /// Hung off the player's eyes (research §24).
    Follow {
        steamid: String,
        fov: Option<f64>,
        follow: FollowCamera,
    },
}

/// One shot to show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Play {
    /// For the log and Sightline's status line.
    pub name: String,
    /// Absolute.
    pub demo: String,
    pub seek_tick: i64,
    pub start_tick: f64,
    pub end_tick: f64,
    pub camera: Camera,
    pub look: ShotLook,
    /// Cvars set for the Play besides the look (`engine_no_focus_sleep 0`).
    pub extra: Vec<CvarSet>,
    pub at_end: AtEnd,
    /// The project's custom player names, as a render applies them
    /// ([`crate::script::ScriptConfig::names`]): SteamID64 in decimal to a
    /// sanitised name, with `mirv_replace_name byXuid` and undone with the
    /// look.
    #[serde(default)]
    pub names: BTreeMap<String, String>,
    /// Come up paused at the shot's start (a list stepped while paused).
    #[serde(default)]
    pub paused: bool,
    /// Leave another demo playing in CS2 alone and answer
    /// [`Ack::OtherDemo`], instead of loading this one over it.
    #[serde(default)]
    pub keep_other_demo: bool,
}

/// A changed look for what is playing (live tweaking).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveLook {
    pub look: ShotLook,
    /// A POV or follow shot's FOV.
    pub fov: Option<f64>,
    /// A follow shot's camera.
    pub follow: Option<FollowCamera>,
    pub extra: Vec<CvarSet>,
    pub at_end: AtEnd,
    /// As [`Play::names`].
    #[serde(default)]
    pub names: BTreeMap<String, String>,
}

/// What Sightline sends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Message {
    Play(Box<Play>),
    Look(Box<LiveLook>),
    /// Pause the shot in force or let it go on. While its seek or pre-roll
    /// runs, a pause waits for the shot's start.
    Hold {
        paused: bool,
    },
    /// Undo the look, put the cvars back and pause.
    Stop,
    /// As Stop, then quit CS2.
    Quit,
}

/// What the script said about a message, read from `ack-<n>-<what>` files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ack {
    /// Loaded, but a newer message came in the same poll.
    Skipped,
    /// `mirv.load` threw (a message Sightline wrote should never).
    LoadFailed,
    /// Taken in.
    Received,
    /// `playdemo` was sent.
    LoadingDemo,
    /// The demo asked for is playing.
    DemoLoaded,
    Seeking,
    /// The seek landed and the camera is on.
    Playing,
    /// A POV shot is in the player's eyes.
    OnPlayer,
    /// The player wasn't found in the demo.
    NoPlayer,
    /// The spectator hasn't reached the player after [`POV_SLOW_MS`].
    PlayerSlow,
    /// The campath didn't load.
    CampathFailed,
    /// Past the end tick.
    Ended,
    /// Went back to the pre-roll.
    Looped,
    /// The demo didn't load in time.
    DemoTimeout,
    /// The seek didn't land in time.
    SeekTimeout,
    /// The demo stopped playing.
    DemoGone,
    /// A Look was applied.
    LookApplied,
    /// A Look came with nothing playing.
    NothingPlaying,
    Stopped,
    Quitting,
    /// A newer Play took over.
    Replaced,
    /// A follow shot staying on the body lost it (its pawn removed, or the
    /// attachment gone); the camera holds its last view.
    BodyLost,
    /// Another demo is playing in CS2 (loaded there by hand).
    OtherDemo,
    /// To a Hold, or a Play sent paused: the demo stands still.
    Paused,
    /// To a Hold: the demo goes on.
    Resumed,
}

impl Ack {
    pub const ALL: [Ack; 25] = [
        Ack::Skipped,
        Ack::LoadFailed,
        Ack::Received,
        Ack::LoadingDemo,
        Ack::DemoLoaded,
        Ack::Seeking,
        Ack::Playing,
        Ack::OnPlayer,
        Ack::NoPlayer,
        Ack::PlayerSlow,
        Ack::CampathFailed,
        Ack::Ended,
        Ack::Looped,
        Ack::DemoTimeout,
        Ack::SeekTimeout,
        Ack::DemoGone,
        Ack::LookApplied,
        Ack::NothingPlaying,
        Ack::Stopped,
        Ack::Quitting,
        Ack::Replaced,
        Ack::BodyLost,
        Ack::OtherDemo,
        Ack::Paused,
        Ack::Resumed,
    ];

    /// The word in the file name (the script's spelling).
    pub fn word(self) -> &'static str {
        match self {
            Ack::Skipped => "skipped",
            Ack::LoadFailed => "loadfailed",
            Ack::Received => "received",
            Ack::LoadingDemo => "playdemo",
            Ack::DemoLoaded => "demoloaded",
            Ack::Seeking => "seeking",
            Ack::Playing => "playing",
            Ack::OnPlayer => "onplayer",
            Ack::NoPlayer => "noplayer",
            Ack::PlayerSlow => "playerslow",
            Ack::CampathFailed => "campathfailed",
            Ack::Ended => "ended",
            Ack::Looped => "looped",
            Ack::DemoTimeout => "demotimeout",
            Ack::SeekTimeout => "seektimeout",
            Ack::DemoGone => "demogone",
            Ack::LookApplied => "lookapplied",
            Ack::NothingPlaying => "nothingplaying",
            Ack::Stopped => "stopped",
            Ack::Quitting => "quitting",
            Ack::Replaced => "replaced",
            Ack::BodyLost => "bodylost",
            Ack::OtherDemo => "otherdemo",
            Ack::Paused => "paused",
            Ack::Resumed => "resumed",
        }
    }

    fn from_word(w: &str) -> Option<Ack> {
        Ack::ALL.into_iter().find(|a| a.word() == w)
    }

    /// A problem the user should see.
    pub fn is_problem(self) -> bool {
        matches!(
            self,
            Ack::LoadFailed
                | Ack::NoPlayer
                | Ack::PlayerSlow
                | Ack::CampathFailed
                | Ack::DemoTimeout
                | Ack::SeekTimeout
                | Ack::DemoGone
                | Ack::BodyLost
                | Ack::OtherDemo
        )
    }
}

/// What the resident script is told when it is written.
#[derive(Clone, Debug, Serialize)]
struct ResidentConfig {
    dir: String,
    poll_ms: u32,
    demo_timeout_ms: u32,
    seek_timeout_ms: u32,
    pov_slow_ms: u32,
    pause_again_ms: u32,
    beat_ms: u32,
    follow_fov: f64,
    max_pitch: f64,
    hidden_panels: [&'static str; 2],
    alert_panels: [&'static str; 1],
    pov_cvars: [&'static str; 2],
    /// The attachment each body mount reads, as the render script's
    /// `POV.body` (research §30).
    body: BTreeMap<String, &'static str>,
}

/// Where Play in CS2's session folders go: `%TEMP%\Sightline\preview`.
pub fn sessions_root() -> PathBuf {
    std::env::temp_dir().join("Sightline").join("preview")
}

/// A session folder of this launch's own under `root`,
/// `<Sightline's pid>-<unix secs>`, so two Sightlines never share one.
pub fn new_session_dir(root: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    root.join(format!("{}-{secs}", std::process::id()))
}

/// A session folder unchanged this long was left by a Sightline that
/// didn't clean up (it crashed or was killed); a Play removes it.
pub const STALE_SESSION: Duration = Duration::from_secs(24 * 60 * 60);

/// Remove the session folders under `root` (named like
/// [`new_session_dir`]'s) that last changed more than [`STALE_SESSION`]
/// before `now`, except `keep`. Returns how many were removed.
pub fn remove_stale_sessions(root: &Path, now: SystemTime, keep: &Path) -> usize {
    let is_session = |name: &str| {
        name.split_once('-').is_some_and(|(a, b)| {
            [a, b]
                .iter()
                .all(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()))
        })
    };
    let mut removed = 0;
    for e in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = e.path();
        let stale = e.file_type().is_ok_and(|t| t.is_dir())
            && is_session(&e.file_name().to_string_lossy())
            && path != keep
            && e.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > STALE_SESSION);
        if stale && fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The message number in a session file's name: `msg-<n>.js`,
/// `ack-<n>-<what>.campath.xml` or `path-<n>.campath.xml`, or one of those
/// with `.part` after it (a write that never finished its rename).
fn message_number(name: &str) -> Option<u64> {
    let name = name.strip_suffix(".part").unwrap_or(name);
    let n = if let Some(r) = name.strip_prefix("msg-") {
        r.strip_suffix(".js")?
    } else if let Some(r) = name.strip_prefix("ack-") {
        r.strip_suffix(".campath.xml")?.split_once('-')?.0
    } else {
        name.strip_prefix("path-")?.strip_suffix(".campath.xml")?
    };
    n.parse().ok()
}

/// The session folder and the next message number.
#[derive(Clone, Debug)]
pub struct Session {
    pub dir: PathBuf,
    next: u64,
}

impl Session {
    /// Make `dir` empty (removing what an earlier session left) and write
    /// the resident script into it.
    pub fn create(dir: &Path) -> Result<Self> {
        if dir.exists() {
            fs::remove_dir_all(dir).with_context(|| format!("clearing {}", dir.display()))?;
        }
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let dir = std::path::absolute(dir).context("resolving the session folder")?;
        if dir.to_string_lossy().contains('"') {
            bail!(
                "{} contains '\"', which CS2's console can't take",
                dir.display()
            );
        }
        let s = Self { dir, next: 1 };
        write_atomic(&s.dir.join(RESIDENT), &resident_script(&s.dir))?;
        Ok(s)
    }

    /// CS2's command line: windowed at `width` x `height`, always
    /// `-insecure`, loading the resident script.
    pub fn command_line(&self, width: u32, height: u32) -> Result<Cs2CommandLine> {
        let mut cmd = Cs2CommandLine::with_window(width, height)?;
        cmd.push("+mirv_script_load")
            .push_quoted(&self.dir.join(RESIDENT).to_string_lossy())?;
        Ok(cmd)
    }

    /// Hand the script a message; returns its number.
    pub fn send(&mut self, msg: &Message) -> Result<u64> {
        let n = self.next;
        self.next += 1;
        // Names go inside quoted console arguments: only a SteamID64 and a
        // sanitised name get through, whatever built the message.
        let mut msg = msg.clone();
        match &mut msg {
            Message::Play(p) => crate::script::keep_safe_names(&mut p.names),
            Message::Look(l) => crate::script::keep_safe_names(&mut l.names),
            Message::Hold { .. } | Message::Stop | Message::Quit => {}
        }
        let json = serde_json::json!({ "n": n, "msg": msg }).to_string();
        write_atomic(
            &self.dir.join(format!("msg-{n}.js")),
            &format!("SightlinePreview.send({json});\n"),
        )?;
        Ok(n)
    }

    /// Write a path's campath for a Play and return its path (for
    /// [`Camera::Path`]).
    pub fn write_campath(&mut self, path: &CameraPath, rate: TickRate) -> Result<String> {
        let mut shot = path.clone();
        shot.hold = true;
        let xml = write_campath(&shot, rate)?;
        let file = self.dir.join(format!("path-{}.campath.xml", self.next));
        write_atomic(&file, &xml)?;
        Ok(file.to_string_lossy().into_owned())
    }

    /// Has the script started?
    pub fn ready(&self) -> bool {
        self.dir.join("ready.campath.xml").is_file()
    }

    /// When the script last gave a sign of life: it writes `beat` over about
    /// every [`BEAT_MS`](crate::play_list::BEAT_MS).
    pub fn beat(&self) -> Option<std::time::SystemTime> {
        let beat = fs::metadata(self.dir.join("beat.campath.xml")).ok()?;
        beat.modified().ok()
    }

    /// Did the script put its cvars back before quitting?
    pub fn restored(&self) -> bool {
        self.dir.join("restored.campath.xml").is_file()
    }

    /// Remove the files of every message before `below` (the message, its
    /// answers and its campath) except those in `keep`, such as the Play (or
    /// Stop) in force: the script answers it while it runs and loads its
    /// campath again on a loop or a seek back. Call once `below` has an answer: the
    /// script has listed every earlier message by then, and `below` and
    /// later ones stay, so what it has seen doesn't change. Keeps the folder
    /// small (the script lists at most 4096 entries).
    pub fn prune(&self, below: u64, keep: &[u64]) {
        for e in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if message_number(&e.file_name().to_string_lossy())
                .is_some_and(|m| m < below && !keep.contains(&m))
            {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    /// Every answer to message `n` so far.
    pub fn acks(&self, n: u64) -> Vec<Ack> {
        let prefix = format!("ack-{n}-");
        let mut out: Vec<Ack> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let w = name.strip_prefix(&prefix)?.strip_suffix(".campath.xml")?;
                Ack::from_word(w)
            })
            .collect();
        out.sort();
        out
    }
}

/// Write `text` to `path` under another name first, then rename it into
/// place, so the script never reads half a file.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

/// The extra cvars a Play sets besides its look.
pub fn extra_cvars(options: &PreviewOptions) -> Vec<CvarSet> {
    if options.keep_awake {
        vec![CvarSet {
            name: FOCUS_SLEEP_CVAR.into(),
            value: 0.0,
            what: "CS2's sleep while unfocused".into(),
        }]
    } else {
        Vec::new()
    }
}

/// The pre-roll tick for a shot starting at `start`, inside `[first, start]`.
pub fn seek_tick(start: Tick, rate: TickRate, first: Tick) -> i64 {
    let pre = (start.0 - PREROLL_SECS * rate.hz()).floor();
    pre.max(first.0.ceil()).max(0.0).min(start.0.floor()) as i64
}

/// A Play of camera path `path`, its look the one a render of it gets
/// (`settings.visuals_of`). `campath` is from [`Session::write_campath`].
/// `demo_range` is the demo's first and last tick: the Play is kept inside
/// it (a tick past the end played the demo out and stopped it, §27.5).
#[allow(clippy::too_many_arguments)]
pub fn play_path(
    path: &CameraPath,
    campath: String,
    rate: TickRate,
    demo: &Path,
    demo_range: (Tick, Tick),
    settings: &RenderSettings,
    options: &PreviewOptions,
    names: &PlayerNames,
) -> Result<Play> {
    let Some((first, last)) = path.tick_range() else {
        bail!("camera path {:?} has no keys", path.name);
    };
    if path.evaluator(rate).is_none() {
        bail!(
            "camera path {:?} has too few keys for its interpolation",
            path.name
        );
    }
    let (start, end) = clamp_range(first, last, playable(demo_range, rate), &path.name)?;
    Ok(Play {
        name: path.name.clone(),
        demo: absolute(demo)?,
        seek_tick: seek_tick(start, rate, demo_range.0),
        start_tick: start.0,
        end_tick: end.0,
        camera: Camera::Path { campath },
        look: look(
            &settings.visuals_of(path.visuals.as_ref(), TakeKind::Path),
            None,
        ),
        extra: extra_cvars(options),
        at_end: options.at_end,
        names: crate::script::script_names(names),
        paused: false,
        keep_other_demo: false,
    })
}

/// A Play of POV or follow shot `shot` (see [`play_path`]).
pub fn play_shot(
    shot: &PovShot,
    rate: TickRate,
    demo: &Path,
    demo_range: (Tick, Tick),
    settings: &RenderSettings,
    options: &PreviewOptions,
    names: &PlayerNames,
) -> Result<Play> {
    let mut shot = shot.clone();
    shot.normalize();
    if shot.account_id().is_none() {
        bail!(
            "{:?} has no player SteamID (bots can't be watched)",
            shot.name
        );
    }
    let (start, end) = clamp_range(shot.start, shot.end, playable(demo_range, rate), &shot.name)?;
    let live = live_shot(&shot, settings, options, names);
    let steamid = shot.player.to_string();
    let camera = match shot.follow {
        Some(follow) => Camera::Follow {
            steamid,
            fov: shot.fov,
            follow,
        },
        None => Camera::Pov {
            steamid,
            fov: shot.fov,
        },
    };
    Ok(Play {
        name: shot.name.clone(),
        demo: absolute(demo)?,
        seek_tick: seek_tick(start, rate, demo_range.0),
        start_tick: start.0,
        end_tick: end.0,
        camera,
        look: live.look,
        extra: live.extra,
        at_end: live.at_end,
        names: live.names,
        paused: false,
        keep_other_demo: false,
    })
}

/// The live look of camera path `path` (see [`Message::Look`]).
pub fn live_path(
    path: &CameraPath,
    settings: &RenderSettings,
    options: &PreviewOptions,
    names: &PlayerNames,
) -> LiveLook {
    LiveLook {
        look: look(
            &settings.visuals_of(path.visuals.as_ref(), TakeKind::Path),
            None,
        ),
        fov: None,
        follow: None,
        extra: extra_cvars(options),
        at_end: options.at_end,
        names: crate::script::script_names(names),
    }
}

/// The live look of POV or follow shot `shot`.
pub fn live_shot(
    shot: &PovShot,
    settings: &RenderSettings,
    options: &PreviewOptions,
    names: &PlayerNames,
) -> LiveLook {
    LiveLook {
        look: look_for(
            &settings.visuals_of(shot.visuals.as_ref(), shot.take_kind()),
            Some(shot.player),
            !shot.is_follow(),
        ),
        fov: shot.fov,
        follow: shot.follow,
        extra: extra_cvars(options),
        at_end: options.at_end,
        names: crate::script::script_names(names),
    }
}

/// The part of the demo a Play may cover: up to [`END_MARGIN_SECS`] before
/// its last tick.
fn playable((first, last): (Tick, Tick), rate: TickRate) -> (Tick, Tick) {
    (
        first,
        Tick((last.0 - END_MARGIN_SECS * rate.hz()).max(first.0)),
    )
}

fn clamp_range(a: Tick, b: Tick, demo: (Tick, Tick), name: &str) -> Result<(Tick, Tick)> {
    let (lo, hi) = (demo.0.0.min(demo.1.0), demo.0.0.max(demo.1.0));
    let start = a.0.clamp(lo, hi);
    let end = b.0.clamp(lo, hi);
    if !(start.is_finite() && end.is_finite()) || end <= start {
        bail!("{name:?} isn't inside the demo (ticks {lo} to {hi})");
    }
    Ok((Tick(start), Tick(end)))
}

/// The demo as CS2's `playdemo` takes it: absolute (CS2's working folder
/// isn't ours) and without `\\?\` (from `canonicalize`), which `playdemo`
/// can't open (probed 2026-12-21: the demo never loaded).
fn absolute(p: &Path) -> Result<String> {
    let p =
        crate::output::strip_verbatim(&std::path::absolute(p).context("resolving the demo path")?);
    let s = p.to_string_lossy().into_owned();
    if s.contains('"') {
        bail!(
            "{} contains '\"', which CS2's console can't take",
            p.display()
        );
    }
    Ok(s)
}

/// The resident script for session folder `dir`.
pub fn resident_script(dir: &Path) -> String {
    let cfg = ResidentConfig {
        dir: dir.to_string_lossy().into_owned(),
        poll_ms: POLL_MS,
        demo_timeout_ms: DEMO_TIMEOUT_MS,
        seek_timeout_ms: SEEK_TIMEOUT_MS,
        pov_slow_ms: POV_SLOW_MS,
        pause_again_ms: crate::play_list::PAUSE_AGAIN_MS,
        beat_ms: crate::play_list::BEAT_MS,
        follow_fov: FOLLOW_FOV,
        max_pitch: sightline_core::pov::MAX_PITCH,
        hidden_panels: HIDDEN_PANELS,
        alert_panels: ALERT_PANELS,
        pov_cvars: POV_CVARS,
        body: crate::script::body_attachments(),
    };
    let json = serde_json::to_string_pretty(&cfg).expect("ResidentConfig serialises");
    let id = serde_json::to_string(PREVIEW_ID).expect("a string serialises");
    RESIDENT_TEMPLATE
        .replacen("__SIGHTLINE_ID__", &id, 1)
        .replacen("__SIGHTLINE_CONFIG__", &json, 1)
}

const RESIDENT_TEMPLATE: &str = r#"// Generated by Sightline: Play in CS2 (research §27). Shows camera paths
// and POV shots sent as msg-<n>.js files in this folder; records nothing.
(function () {
	'use strict';
	var cfg = __SIGHTLINE_CONFIG__;
	var ID = __SIGHTLINE_ID__;
	var POV = cfg;
	var ev = mirv.events;
	var cp = mirv.getMainCampath();
	var firstPoll = true, lastN = 0, known = {};
	var pending = null, cur = null, state = 'idle', since = 0, frames = 0;
	// Cvars: saved the first time a message sets them, put back on Stop/Quit.
	var saved = [], savedBy = {};
	// What the current look set, so the next one can undo it.
	var lookCvars = {}, undo = [], seekUndo = [], fovSet = false, panelsHidden = false, alertsHidden = false;
	var povIdx = -1, povOn = false, slowSaid = false, noSaid = false, aim = null, lastDemoTime = null, held = null;
	// Staying on the body (research §30), as the render script: the pawn's
	// handle and the eye's offset from the mount attachment while alive,
	// whether the player has died, whether the body was lost, and the demo
	// time of the death (a seek back before it means alive again).
	var bodyHandle = null;
	var bodyOffset = null;
	var bodyDead = false;
	var bodyLost = false, bodySaid = false;
	var bodyAt = null;
	var lastPoll = 0, lastTick = null, lastBeat = 0;
	// Pausing (Hold): wanted, the message to answer (0 once answered), when
	// demo_pause was last sent, and the tick and time the demo stood at.
	var hold = false, holdFor = 0, pauseSent = 0, stoodTick = null, stoodAt = 0;
	// A Stop while the demo loads: pause it once it has.
	var pauseLoaded = null;
	// The tick last seen while seeking, whether it shows where the seek came
	// out, and whether the seek was sent a second time.
	var seekTick, seekShows = true, seekAgain = false;

	function now() { return Date.now(); }
	function log(m) { mirv.message('[sightline preview] ' + m + '\n'); }
	function mark(name) { try { new AdvancedfxCampath().save(cfg.dir + '\\' + name + '.campath.xml'); } catch (e) {} }
	function ack(n, what) { mark('ack-' + n + '-' + what); }
	function go(s) { state = s; since = now(); frames = 0; }

	function findCvar(name) {
		try {
			var idx = AdvancedfxCVar.getIndexFromName(name);
			if (idx !== undefined) return idx;
		} catch (e) {}
		for (var i = 0; i < 8192; i++) {
			try { if (new AdvancedfxCVar(i).name === name) return i; } catch (e) {}
		}
		return undefined;
	}
	function valueFor(idx, v) {
		var t = new AdvancedfxCVar(idx).getType();
		if (t === 0) return v === 0 ? false : v === 1 ? true : undefined;
		if (t >= 1 && t <= 4 || t === 7 || t === 8) return v;
		if (t === 5 || t === 6) return BigInt(v);
		return undefined;
	}
	var cvarIdx = {};
	function idxOf(name) {
		if (!(name in cvarIdx)) cvarIdx[name] = findCvar(name);
		return cvarIdx[name];
	}
	function setCvar(name, value) {
		var idx = idxOf(name);
		if (idx === undefined) { log('no cvar ' + name); return false; }
		var v;
		try { v = valueFor(idx, value); } catch (e) {}
		if (v === undefined) { log('cannot set ' + name); return false; }
		if (!savedBy[name]) { savedBy[name] = true; saved.push({ name: name, idx: idx, value: new AdvancedfxCVar(idx).value }); }
		try { new AdvancedfxCVar(idx).value = v; } catch (e) { log('could not set ' + name); return false; }
		return true;
	}
	function putBack(name) {
		for (var i = 0; i < saved.length; i++) {
			if (saved[i].name !== name) continue;
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { log('could not put back ' + name); }
		}
	}
	function restoreCvars() {
		for (var i = saved.length - 1; i >= 0; i--) {
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { log('could not put back ' + saved[i].name); }
		}
		lookCvars = {};
	}

	function panels(opacity) {
		for (var i = 0; i < cfg.hidden_panels.length; i++)
			mirv.exec('mirv_panorama panelStyle panelId=' + cfg.hidden_panels[i] + ' opacity=' + opacity);
	}
	function alerts(hide) {
		for (var i = 0; i < cfg.alert_panels.length; i++)
			mirv.exec('mirv_panorama panelStyle panelId=' + cfg.alert_panels[i] + ' opacity=' + (hide ? 0 : 1));
	}
	// The project's names for players (`map`, SteamID64 to a sanitised
	// name), else (with Replace names) "Player 1", "Player 2", ... in entity
	// order; bots keep theirs. As the render script's names().
	function names(replace, map) {
		var k = 0, n = 0;
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var id;
			try { id = c.getSteamId(); } catch (e) { continue; }
			if (!id) continue;
			k++;
			var key = String(id);
			var name = Object.prototype.hasOwnProperty.call(map, key) ? map[key] : null;
			if (name === null) {
				if (!replace) continue;
				name = 'Player ' + k;
			}
			mirv.exec('mirv_replace_name byXuid add x' + key + ' "' + name + '"');
			undo.push('mirv_replace_name byXuid remove x' + key);
			n++;
		}
		log('replaced ' + n + ' names');
	}
	function unCommands() {
		for (var i = undo.length - 1; i >= 0; i--) mirv.exec(undo[i]);
		undo = [];
	}
	function unSeekLook() {
		for (var i = seekUndo.length - 1; i >= 0; i--) mirv.exec(seekUndo[i]);
		seekUndo = [];
	}
	function seekLook(l) {
		unSeekLook();
		for (var i = 0; i < l.seek_commands.length; i++) mirv.exec(l.seek_commands[i]);
		seekUndo = l.seek_undo.slice();
	}
	function unFov() { if (fovSet) { mirv.exec('mirv_fov default'); fovSet = false; } }

	// The look: cvars (one the last look set and this one doesn't goes back),
	// commands (the last look's undone first), panels, alerts, names.
	function applyLook(l, extra, pov, map) {
		var want = {}, i;
		for (i = 0; i < l.options.length; i++) want[l.options[i].name] = l.options[i].value;
		for (i = 0; i < extra.length; i++) want[extra[i].name] = extra[i].value;
		if (pov) for (i = 0; i < cfg.pov_cvars.length; i++) want[cfg.pov_cvars[i]] = 0;
		for (var name in lookCvars) if (!(name in want)) putBack(name);
		lookCvars = {};
		for (var name2 in want) if (setCvar(name2, want[name2])) lookCvars[name2] = true;
		unCommands();
		for (i = 0; i < l.commands.length; i++) mirv.exec(l.commands[i]);
		undo = l.undo.slice();
		if (l.hide_panels !== panelsHidden) { panels(l.hide_panels ? 0 : 1); panelsHidden = l.hide_panels; }
		if (l.hide_alerts !== alertsHidden) { alerts(l.hide_alerts); alertsHidden = l.hide_alerts; }
		map = map || {};
		if (l.replace_names || Object.keys(map).length > 0) names(l.replace_names, map);
	}
	function unLook() {
		cp.enabled = false;
		unFov();
		unCommands();
		if (panelsHidden) { panels(1); panelsHidden = false; }
		if (alertsHidden) { alerts(false); alertsHidden = false; }
		povIdx = -1; povOn = false; aim = null; held = null; lastDemoTime = null;
		bodyHandle = null; bodyOffset = null; bodyDead = false; bodyLost = false; bodySaid = false; bodyAt = null;
	}

	function controllerOf(steamid) {
		var want = BigInt(steamid);
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			try { if (c.getSteamId() === want) return i; } catch (e) {}
		}
		return -1;
	}
	function pawnIndex(c) {
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) ? mirv.getHandleEntryIndex(h) : undefined;
	}
	function observer() {
		var l = mirv.getEntityFromSplitScreenPlayer(0);
		var p = null;
		if (l && l.isPlayerController()) {
			var i = pawnIndex(l);
			if (i !== undefined) p = mirv.getEntityFromIndex(i);
		} else if (l && l.isPlayerPawn()) {
			p = l;
		}
		if (!p) return { mode: -1, target: -1 };
		var h = p.getObserverTargetHandle();
		return { mode: p.getObserverMode(), target: mirv.isHandleValid(h) ? mirv.getHandleEntryIndex(h) : -1 };
	}

	function norm(s) { return String(s).toLowerCase().replace(/\//g, '\\'); }
	// Is the demo playing the one asked for? (getDemoFilePath, HLAE 2.191+;
	// absolute in the probe, a suffix is accepted too.)
	function demoIs(want) {
		var got = null;
		try { got = mirv.getDemoFilePath(); } catch (e) { return false; }
		if (got === null || got === undefined) return false;
		var a = norm(got), b = norm(want);
		return a === b || b.length > a.length && b.slice(b.length - a.length - 1) === '\\' + a;
	}

	// The folder: the newest unseen msg-<n>.js is loaded, older ones skipped.
	function poll() {
		var it;
		try { it = AdvancedfxFs.readDir(cfg.dir); } catch (e) { return; }
		var found = [];
		for (var g = 0; g < 4096; g++) {
			var en;
			try { en = it.next(); } catch (e) { break; }
			if (!en) break;
			var p = en.path(), s = p.toString(), name = s.split(/[\\\/]/).pop();
			var m = /^msg-(\d+)\.js$/.exec(name);
			if (!m || known[s]) continue;
			known[s] = true;
			found.push({ n: Number(m[1]), path: p.isAbsolute() ? s : cfg.dir + '\\' + name });
		}
		if (firstPoll) {
			firstPoll = false;
			mark('ready');
			log('ready');
		}
		var fresh = [];
		for (var i = 0; i < found.length; i++) {
			if (found[i].n <= lastN) ack(found[i].n, 'skipped');
			else fresh.push(found[i]);
		}
		if (!fresh.length) return;
		fresh.sort(function (a, b) { return a.n - b.n; });
		for (var j = 0; j < fresh.length - 1; j++) ack(fresh[j].n, 'skipped');
		var top = fresh[fresh.length - 1];
		lastN = top.n;
		try { mirv.load(top.path); } catch (e) { ack(top.n, 'loadfailed'); log('could not load message ' + top.n + ': ' + e); }
	}

	globalThis.SightlinePreview = {
		version: 1,
		send: function (m) { ack(m.n, 'received'); pending = m; }
	};

	function handle(m) {
		var msg = m.msg;
		if (msg.type === 'look') {
			if (!cur) { ack(m.n, 'nothingplaying'); return; }
			cur.look = msg.look; cur.extra = msg.extra; cur.at_end = msg.at_end; cur.names = msg.names || {};
			var c = cur.camera;
			if (c.kind !== 'path') {
				c.fov = msg.fov;
				if (c.kind === 'follow' && msg.follow) c.follow = msg.follow;
			}
			if (state === 'running' || state === 'ended') {
				applyLook(cur.look, cur.extra, c.kind !== 'path', cur.names);
				if (c.kind === 'pov') {
					if (c.fov) { mirv.exec('mirv_fov ' + c.fov); fovSet = true; } else unFov();
				}
			}
			ack(m.n, 'lookapplied');
			return;
		}
		if (msg.type === 'hold') {
			if (!cur) { ack(m.n, 'nothingplaying'); return; }
			if (state === 'ended') { ack(m.n, msg.paused ? 'paused' : 'nothingplaying'); return; }
			hold = msg.paused; holdFor = m.n; pauseSent = 0;
			return;
		}
		if (cur) ack(cur.n, 'replaced');
		if (msg.type !== 'stop') pauseLoaded = null;
		else if (state === 'loading') pauseLoaded = { demo: cur.demo, since: now() };
		unLook();
		cur = null;
		hold = false; holdFor = 0;
		if (msg.type === 'stop' || msg.type === 'quit') {
			restoreCvars();
			unSeekLook();
			if (mirv.isPlayingDemo() && !mirv.isDemoPaused()) mirv.exec('demo_pause');
			if (msg.type === 'stop') { ack(m.n, 'stopped'); go('idle'); return; }
			mark('restored');
			ack(m.n, 'quitting');
			log('quitting');
			go('quit');
			return;
		}
		cur = msg;
		cur.n = m.n;
		if (cur.keep_other_demo && otherDemo()) { leave(); return; }
		hold = !!cur.paused; holdFor = hold ? m.n : 0; pauseSent = 0;
		log('play ' + m.n + ': ' + cur.name);
		if (!mirv.isPlayingDemo() || !demoIs(cur.demo)) {
			mirv.exec('playdemo "' + cur.demo + '"');
			ack(m.n, 'playdemo');
			go('loading');
			return;
		}
		seek();
	}

	// Is a demo playing that isn't the shot's? Only when HLAE names it.
	function otherDemo() {
		if (!mirv.isPlayingDemo()) return false;
		var got = null;
		try { got = mirv.getDemoFilePath(); } catch (e) {}
		return !!got && !demoIs(cur.demo);
	}
	// Someone loaded another demo: it is theirs, so everything is put back
	// and it plays on.
	function leave() {
		ack(cur.n, 'otherdemo');
		unLook();
		restoreCvars();
		unSeekLook();
		cur = null; hold = false; holdFor = 0;
		go('idle');
	}

	function seek() {
		seekLook(cur.look);
		// From a little past the goal (inside the window `step` takes for
		// it), the old place would look like the goal if CS2 still showed
		// it: so the tick must go back first. Measured, it does at once
		// (§27.13). Not within the first quarter of the run-up: at a low
		// frame rate the first tick after the jump is past the old place
		// again, and there is time left before the start.
		seekTick = mirv.getDemoTick(); seekAgain = false;
		var near = Math.max(4, (cur.start_tick - cur.seek_tick) / 4);
		seekShows = seekTick === undefined || seekTick <= cur.seek_tick + near || seekTick > cur.seek_tick + 64;
		mirv.exec('demo_gototick ' + cur.seek_tick);
		ack(cur.n, 'seeking');
		go('seek');
	}

	// The shot's player, spectated once found. Right after a seek back
	// (Play again) the controllers aren't there yet (probed 2026-12-21), so
	// `step` keeps looking and only says noplayer after pov_slow_ms.
	function findPlayer() {
		var c = cur.camera;
		povIdx = controllerOf(c.steamid);
		if (povIdx < 0) return;
		if (c.kind === 'pov') {
			mirv.exec('spec_mode 2');
			mirv.exec('spec_player ' + povIdx);
			if (c.fov) { mirv.exec('mirv_fov ' + c.fov); fovSet = true; }
		} else {
			mirv.exec('spec_mode 4');
		}
	}

	function arm() {
		var c = cur.camera;
		lastTick = null;
		applyLook(cur.look, cur.extra, c.kind !== 'path', cur.names);
		if (c.kind === 'path') {
			cp.enabled = false;
			if (!cp.load(c.campath)) ack(cur.n, 'campathfailed');
			cp.offset = mirv.getCurTime() - mirv.getDemoTime();
			cp.enabled = true;
		} else {
			findPlayer();
		}
		if (mirv.isDemoPaused()) mirv.exec('demo_resume');
		ack(cur.n, 'playing');
		go('running');
	}

	// Holds the running shot at its start or later. True while held: the shot
	// doesn't end then, even if the demo ran past its end before it stood.
	function held_back() {
		var t = mirv.getDemoTick(), paused = mirv.isDemoPaused();
		if (!hold) {
			if (paused) mirv.exec('demo_resume');
			else if (holdFor) { ack(holdFor, 'resumed'); holdFor = 0; }
			stoodTick = null;
			return false;
		}
		if (t < cur.start_tick) { if (paused) mirv.exec('demo_resume'); return false; }
		if (!paused && now() - pauseSent >= cfg.pause_again_ms) { pauseSent = now(); mirv.exec('demo_pause'); }
		if (paused && t === stoodTick) {
			// The limits for finding the player stand still too.
			since += now() - stoodAt;
			if (holdFor) { ack(holdFor, 'paused'); holdFor = 0; }
		}
		stoodTick = paused ? t : null; stoodAt = now();
		return true;
	}

	function step() {
		var w = now() - since;
		frames++;
		if (pauseLoaded) {
			if (now() - pauseLoaded.since > cfg.demo_timeout_ms) pauseLoaded = null;
			else if (mirv.isPlayingDemo() && mirv.getDemoTick() !== undefined && demoIs(pauseLoaded.demo)) {
				pauseLoaded = null;
				if (!mirv.isDemoPaused()) mirv.exec('demo_pause');
			}
		}
		if ((state === 'running' || state === 'ended') && frames % 16 === 0 && otherDemo()) { leave(); return; }
		if (state === 'loading') {
			if (!mirv.isPlayingDemo() || mirv.getDemoTick() === undefined || !demoIs(cur.demo)) {
				if (w > cfg.demo_timeout_ms) { ack(cur.n, 'demotimeout'); cur = null; go('idle'); }
				return;
			}
			// Let the new demo settle before seeking in it (§27.5).
			if (!cur.loadedAt) { cur.loadedAt = now(); return; }
			if (now() - cur.loadedAt < 500) return;
			ack(cur.n, 'demoloaded');
			seek();
			return;
		}
		if (state === 'seek') {
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var t = mirv.isPlayingDemo() ? mirv.getDemoTick() : undefined;
			if (t !== undefined) { if (t < seekTick) seekShows = true; seekTick = t; }
			// It may have gone back between two frames, unseen. By now the
			// demo has played on, so a second time it shows.
			if (!seekShows && !seekAgain && w > cfg.seek_timeout_ms / 2) {
				seekAgain = true;
				mirv.exec('demo_gototick ' + cur.seek_tick);
			}
			if (seekShows && frames >= 10 && t !== undefined && t >= cur.seek_tick - 2 && t <= cur.seek_tick + 64) {
				if (otherDemo()) leave(); else arm();
				return;
			}
			if (w > cfg.seek_timeout_ms) { ack(cur.n, 'seektimeout'); unLook(); cur = null; go('idle'); }
			return;
		}
		if (state === 'running') {
			if (!mirv.isPlayingDemo()) {
				// Played out at the demo's end, else stopped some other way.
				if (lastTick !== null && lastTick >= cur.end_tick - 2) { ack(cur.n, 'ended'); go('ended'); return; }
				ack(cur.n, 'demogone'); unLook(); cur = null; go('idle'); return;
			}
			var holding = held_back();
			w = now() - since;
			lastTick = mirv.getDemoTick();
			var c = cur.camera;
			if (c.kind !== 'path' && povIdx < 0) {
				if (frames % 5 === 0) findPlayer();
				if (povIdx < 0 && w > cfg.pov_slow_ms && !noSaid) { noSaid = true; ack(cur.n, 'noplayer'); }
			}
			if (c.kind === 'pov' && povIdx >= 0 && !povOn) {
				var pc = mirv.getEntityFromIndex(povIdx), o = observer();
				var pi = pc ? pawnIndex(pc) : undefined;
				if (pi !== undefined && o.mode === 2 && o.target === pi) {
					povOn = true;
					mirv.exec('spec_lock_to_current_player');
					ack(cur.n, 'onplayer');
				} else if (frames % 25 === 24) {
					mirv.exec('spec_mode 2');
					mirv.exec('spec_player ' + povIdx);
				}
				if (w > cfg.pov_slow_ms && !povOn && !slowSaid) { slowSaid = true; ack(cur.n, 'playerslow'); }
			}
			if (c.kind === 'follow' && povIdx >= 0 && frames % 25 === 24) {
				var mode = -1;
				try { mode = observer().mode; } catch (e) {}
				if (mode !== 4) mirv.exec('spec_mode 4');
			}
			if (!holding && mirv.getDemoTick() > cur.end_tick) {
				if (otherDemo()) { leave(); return; }
				// Shots too short for the limit above.
				if (c.kind !== 'path' && povIdx < 0 && !noSaid) { noSaid = true; ack(cur.n, 'noplayer'); }
				if (cur.at_end === 'Loop') {
					ack(cur.n, 'looped');
					unLook();
					seek();
					return;
				}
				// Continued with the demo already past the end.
				if (holdFor) { ack(holdFor, 'resumed'); holdFor = 0; }
				mirv.exec('demo_pause');
				ack(cur.n, 'ended');
				go('ended');
			}
			return;
		}
		if (state === 'quit' && w > 1500) {
			ev.clientFrameStageNotify.off(ID);
			ev.cViewRenderSetupView.off(ID);
			ev.removeEntity.off(ID);
			mirv.exec('quit');
			go('gone');
		}
	}

	function frame() {
		var t = now();
		// Counted from the end of the listing: one that takes longer than
		// poll_ms would otherwise come back every frame (§27.13).
		if (t - lastPoll >= cfg.poll_ms) { poll(); lastPoll = now(); }
		if (pending) { var m = pending; pending = null; slowSaid = false; noSaid = false; handle(m); }
		step();
		if (t - lastBeat >= cfg.beat_ms) { lastBeat = t; mark('beat'); }
	}

	function wrap(d) { return ((d + 180) % 360 + 360) % 360 - 180; }

	// sightline_core::FollowCamera::view: [x, y, z, pitch, yaw, roll] for
	// eyes at eye and the smoothed aim [pitch, yaw].
	function followPose(f, eye, aim) {
		var yaw = aim[1] * Math.PI / 180, s = Math.sin(yaw), co = Math.cos(yaw);
		var x = eye[0] - co * f.back + s * f.right;
		var y = eye[1] - s * f.back - co * f.right;
		var z = eye[2] + f.up;
		var rX = aim[0] * f.follow_pitch, rY = aim[1];
		if (f.look === 'Player') {
			var dx = eye[0] - x, dy = eye[1] - y, dz = eye[2] - z;
			var flat = Math.sqrt(dx * dx + dy * dy);
			if (flat > 1) rY = Math.atan2(dy, dx) * 180 / Math.PI;
			rX = Math.sqrt(flat * flat + dz * dz) > 1 ? -Math.atan2(dz, flat) * 180 / Math.PI : aim[0];
		}
		rX = Math.max(-POV.max_pitch, Math.min(POV.max_pitch, rX + f.tilt));
		return [x, y, z, rX, wrap(rY - f.turn), f.roll];
	}

	function xyz(v) {
		return v.x !== undefined ? [v.x, v.y, v.z] : [v[0], v[1], v[2]];
	}

	// The mount attachment's position on the pawn p, or null.
	function mountPoint(p, f) {
		var a = p.getAttachment(POV.body[f.body]);
		return a ? xyz(a.position) : null;
	}

	// A dead player's body this frame (research §30): the eye's place on it,
	// or null once it is lost.
	function bodyView(f) {
		if (bodyLost || bodyHandle === null || !mirv.isHandleValid(bodyHandle)) { bodyLost = true; return null; }
		var p = mirv.getEntityFromIndex(mirv.getHandleEntryIndex(bodyHandle));
		var m = p && p.isPlayerPawn() ? mountPoint(p, f) : null;
		if (!m) { bodyLost = true; return null; }
		var o = bodyOffset || [0, 0, 0];
		return [m[0] + o[0], m[1] + o[1], m[2] + o[2]];
	}

	// Answer 'bodylost' once per body, however it was lost (the removal
	// callback or bodyView).
	function sayBodyLost() {
		if (bodySaid) return;
		bodySaid = true;
		ack(cur.n, 'bodylost');
		log('the body was lost');
	}

	// A follow Play's camera this frame; the smoothing steps by demo time, so
	// it is the same at any frame rate (restarting after a seek or a pause).
	// A shot that stays on the body rides the dead pawn found by the handle
	// kept while alive (never the controller's pawn after the death, which
	// becomes the observer's), with the aim held, as the render script does.
	function followView() {
		if ((state !== 'running' && state !== 'ended') || !cur || cur.camera.kind !== 'follow' || povIdx < 0) return undefined;
		var c = mirv.getEntityFromIndex(povIdx);
		var pi = c ? pawnIndex(c) : undefined;
		var p = pi === undefined ? null : mirv.getEntityFromIndex(pi);
		var f = cur.camera.follow;
		if (f.body) {
			var bt = mirv.getDemoTime();
			if (bodyDead && bt !== undefined && bodyAt !== null && bt < bodyAt) { bodyDead = false; bodyLost = false; bodySaid = false; bodyAt = null; }
			if (!bodyDead && p && p.getHealth() <= 0 && bodyHandle !== null) { bodyDead = true; bodyAt = bt === undefined ? null : bt; }
			if (bodyDead) {
				var b = bodyView(f);
				if (bodyLost) sayBodyLost();
				if (!b || aim === null) return held || undefined;
				var bv = followPose(f, b, aim);
				held = { x: bv[0], y: bv[1], z: bv[2], rX: bv[3], rY: bv[4], rZ: bv[5], fov: cur.camera.fov || POV.follow_fov };
				return held;
			}
		}
		if (!p || p.getHealth() <= 0) return held || undefined;
		var eye = p.getRenderEyeOrigin(), ang = p.getRenderEyeAngles();
		if (f.body) {
			bodyHandle = c.getPlayerPawnHandle();
			var at = mountPoint(p, f);
			bodyOffset = at ? [eye[0] - at[0], eye[1] - at[1], eye[2] - at[2]] : null;
		}
		var dt = mirv.getDemoTime();
		var step = lastDemoTime === null || dt === undefined ? -1 : dt - lastDemoTime;
		lastDemoTime = dt === undefined ? null : dt;
		if (aim === null || step < 0 || step > 0.5) {
			aim = [ang[0], wrap(ang[1])];
		} else if (step > 0) {
			var a = f.smoothing > 0 ? 1 - Math.exp(-step / f.smoothing) : 1;
			aim = [aim[0] + a * (ang[0] - aim[0]), wrap(aim[1] + a * wrap(ang[1] - aim[1]))];
		}
		var v = followPose(f, eye, aim);
		held = { x: v[0], y: v[1], z: v[2], rX: v[3], rY: v[4], rZ: v[5], fov: cur.camera.fov || POV.follow_fov };
		return held;
	}

	// Keeps a running path on demo time, as the render script does until it
	// records. HLAE evaluates the campath at curtime - offset before it calls
	// this script's view callback (AfxHookSource2/main.cpp L676-748), so an
	// offset set here counts from the next frame.
	function syncPath(e) {
		if (state !== 'running' || !cur || cur.camera.kind !== 'path') return;
		var dt = mirv.getDemoTime();
		if (dt !== undefined) cp.offset = e.curTime - dt;
	}

	var stageRan = false, failed = 0;
	function tick() {
		try { frame(); } catch (err) { if (failed++ < 5) log('error: ' + err); }
	}
	ev.clientFrameStageNotify.on(ID, function (e) {
		if (e.curStage !== 5 || e.isBefore) return;
		stageRan = true;
		tick();
	});
	// A body the camera stays on is gone when CS2 removes its pawn.
	ev.removeEntity.on(ID, function (e) {
		if (bodyHandle !== null && e.handle === bodyHandle && bodyDead) bodyLost = true;
	});
	ev.cViewRenderSetupView.on(ID, function (e) {
		if (!stageRan) tick();
		stageRan = false;
		try { syncPath(e); return followView(); } catch (err) { if (failed++ < 5) log('error: ' + err); }
		return undefined;
	});
	log('loaded');
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::{CameraKey, QEulerAngles};

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join("sightline-tests")
            .join(format!("preview-{name}-{}", std::process::id()))
    }

    fn path() -> CameraPath {
        let mut p = CameraPath::new("Mid");
        for i in 0..4 {
            p.insert(CameraKey::from_euler(
                Tick::from_int(6400 + 64 * i),
                [10.0 * i as f64, 0.0, 64.0],
                QEulerAngles::new(0.0, 90.0, 0.0),
                90.0,
            ));
        }
        p
    }

    #[test]
    fn each_launch_has_its_own_session_folder_and_old_ones_go() {
        let root = crate::test_dir::TestDir::new("preview-sessions");
        let mine = new_session_dir(&root);
        let name = mine.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with(&format!("{}-", std::process::id())),
            "{name}"
        );
        let other = root.join("1234-5678");
        let not_ours = root.join("photos");
        for d in [&mine, &other, &not_ours] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(root.join("9-9"), "a file").unwrap();
        // Today nothing is stale.
        assert_eq!(remove_stale_sessions(&root, SystemTime::now(), &mine), 0);
        // A day later only the other session folder goes.
        let later = SystemTime::now() + STALE_SESSION + Duration::from_secs(60);
        assert_eq!(remove_stale_sessions(&root, later, &mine), 1);
        assert!(mine.is_dir() && !other.exists() && not_ours.is_dir());
        assert!(root.join("9-9").is_file());
        assert_eq!(message_number("ack-12-playing.campath.xml"), Some(12));
        assert_eq!(message_number("msg-3.js"), Some(3));
        assert_eq!(message_number("path-4.campath.xml"), Some(4));
        assert_eq!(message_number("msg-3.js.part"), Some(3));
        assert_eq!(message_number("path-4.campath.xml.part"), Some(4));
        assert_eq!(message_number("resident.js.part"), None);
        assert_eq!(message_number("resident.js"), None);
    }

    #[test]
    fn messages_are_written_whole_and_numbered() {
        let dir = tmp("send");
        let mut s = Session::create(&dir).unwrap();
        assert!(dir.join(RESIDENT).is_file());
        let rate = TickRate::new(64.0).unwrap();
        let campath = s.write_campath(&path(), rate).unwrap();
        assert!(campath.ends_with("path-1.campath.xml"), "{campath}");
        let play = play_path(
            &path(),
            campath,
            rate,
            Path::new("C:\\demos\\a b ä.dem"),
            (Tick(0.0), Tick(200_000.0)),
            &RenderSettings::default(),
            &PreviewOptions::default(),
            &PlayerNames::default(),
        )
        .unwrap();
        assert_eq!(play.seek_tick, 6336, "one second before the first key");
        assert_eq!(play.extra[0].name, FOCUS_SLEEP_CVAR);
        assert_eq!(s.send(&Message::Play(Box::new(play))).unwrap(), 1);
        assert_eq!(s.send(&Message::Stop).unwrap(), 2);
        let text = fs::read_to_string(dir.join("msg-1.js")).unwrap();
        assert!(text.starts_with("SightlinePreview.send({"), "{text}");
        assert!(text.contains(r#""type":"play""#) && text.contains(r#""kind":"path""#));
        let stop = fs::read_to_string(dir.join("msg-2.js")).unwrap();
        assert_eq!(
            stop,
            "SightlinePreview.send({\"msg\":{\"type\":\"stop\"},\"n\":2});\n"
        );
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".part")),
            "no half-written files left"
        );

        // Answers come back as marker files.
        for w in ["received", "seeking", "playing", "bogus"] {
            fs::write(dir.join(format!("ack-1-{w}.campath.xml")), "").unwrap();
        }
        assert_eq!(s.acks(1), vec![Ack::Received, Ack::Seeking, Ack::Playing]);
        assert!(s.acks(2).is_empty());
        assert!(!s.ready());

        // Once message 2 has an answer, earlier files go, but the Play in
        // force (1) keeps its campath and answers.
        fs::write(dir.join("ack-2-received.campath.xml"), "").unwrap();
        s.prune(2, &[1]);
        assert!(dir.join("path-1.campath.xml").is_file());
        assert_eq!(s.acks(1), vec![Ack::Received, Ack::Seeking, Ack::Playing]);
        // Once it isn't (2 is a Stop), they go too, with a write of 1 that
        // never got renamed; 2's stay.
        fs::write(dir.join("msg-1.js.part"), "half").unwrap();
        fs::write(dir.join("msg-2.js.part"), "half").unwrap();
        s.prune(2, &[2]);
        assert!(s.acks(1).is_empty() && !dir.join("msg-1.js").exists());
        assert!(!dir.join("msg-1.js.part").exists() && dir.join("msg-2.js.part").is_file());
        assert!(!dir.join("path-1.campath.xml").exists());
        assert_eq!(s.acks(2), vec![Ack::Received]);
        assert!(dir.join("msg-2.js").is_file() && dir.join(RESIDENT).is_file());

        // A new session starts empty.
        let s = Session::create(&dir).unwrap();
        assert!(s.acks(1).is_empty() && !dir.join("msg-1.js").exists());
        let cmd = s.command_line(1280, 720).unwrap().to_string();
        assert!(
            cmd.contains("-insecure") && cmd.contains("-w 1280 -h 720"),
            "{cmd}"
        );
        assert!(cmd.ends_with("resident.js\""), "{cmd}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_demo_is_sent_as_playdemo_opens_it() {
        // `canonicalize` gives `\\?\C:\..`, which `playdemo` can't open.
        assert_eq!(
            absolute(Path::new("\\\\?\\C:\\replays\\a.dem")).unwrap(),
            "C:\\replays\\a.dem"
        );
        assert!(Path::new(&absolute(Path::new("a.dem")).unwrap()).is_absolute());
        assert!(absolute(Path::new("C:\\a\"b.dem")).is_err());
    }

    #[test]
    fn plays_stay_inside_the_demo() {
        let rate = TickRate::new(64.0).unwrap();
        let demo = (Tick(100.0), Tick(6500.0));
        let p = play_path(
            &path(),
            String::new(),
            rate,
            Path::new("C:\\d.dem"),
            demo,
            &RenderSettings::default(),
            &PreviewOptions::default(),
            &PlayerNames::default(),
        )
        .unwrap();
        assert_eq!(
            (p.start_tick, p.end_tick),
            (6400.0, 6436.0),
            "cut a second before the demo's end"
        );
        let past = (Tick(0.0), Tick(6000.0));
        assert!(
            play_path(
                &path(),
                String::new(),
                rate,
                Path::new("C:\\d.dem"),
                past,
                &RenderSettings::default(),
                &PreviewOptions::default(),
                &PlayerNames::default(),
            )
            .is_err(),
            "wholly past the end"
        );
        assert_eq!(
            seek_tick(Tick(130.0), rate, Tick(100.0)),
            100,
            "not before the demo"
        );
        assert_eq!(seek_tick(Tick(30.0), rate, Tick(0.0)), 0);
    }

    #[test]
    fn pov_and_follow_plays() {
        let rate = TickRate::new(64.0).unwrap();
        let mut shot = PovShot::new("Ace", 76_561_197_960_265_733, Tick(1000.0), Tick(1640.0));
        shot.fov = Some(100.0);
        let opts = PreviewOptions {
            keep_awake: false,
            at_end: AtEnd::Loop,
            ..PreviewOptions::default()
        };
        let demo = (Tick(0.0), Tick(100_000.0));
        let p = play_shot(
            &shot,
            rate,
            Path::new("C:\\d.dem"),
            demo,
            &RenderSettings::default(),
            &opts,
            &PlayerNames::default(),
        )
        .unwrap();
        assert!(p.extra.is_empty());
        assert_eq!(p.at_end, AtEnd::Loop);
        assert_eq!(
            p.camera,
            Camera::Pov {
                steamid: "76561197960265733".into(),
                fov: Some(100.0)
            }
        );
        shot.follow = Some(FollowCamera::default());
        let f = play_shot(
            &shot,
            rate,
            Path::new("C:\\d.dem"),
            demo,
            &RenderSettings::default(),
            &opts,
            &PlayerNames::default(),
        )
        .unwrap();
        assert!(matches!(f.camera, Camera::Follow { .. }));
        let json = serde_json::to_string(&Message::Play(Box::new(f))).unwrap();
        assert!(
            json.contains(r#""kind":"follow""#) && json.contains(r#""follow":{"#),
            "{json}"
        );
        shot.player = 5;
        assert!(
            play_shot(
                &shot,
                rate,
                Path::new("C:\\d.dem"),
                demo,
                &RenderSettings::default(),
                &opts,
                &PlayerNames::default()
            )
            .is_err()
        );
    }

    #[test]
    fn the_follow_camera_matches_the_render_script() {
        // Both scripts must place a follow camera the same way.
        let grab = |s: &str| {
            let a = s.find("function followPose").unwrap();
            let b = a + s[a..].find("\n\t}\n").unwrap();
            s[a..b].to_string()
        };
        let render = crate::script::render_script(&crate::script::ScriptConfig {
            dir: String::new(),
            demo: String::new(),
            tick_rate: 64.0,
            fps: 60.0,
            lead_in: 0.05,
            preset: None,
            setup: Vec::new(),
            image_format: None,
            commands: Vec::new(),
            cvars: Vec::new(),
            options: Vec::new(),
            quit_after: true,
            shots: Vec::new(),
            names: Default::default(),
        });
        assert_eq!(grab(RESIDENT_TEMPLATE), grab(&render));
    }

    #[test]
    fn the_resident_script_parses() {
        // Checked with Node when it is installed (it is on the dev machine);
        // mirv's globals are only referenced inside callbacks.
        let dir = tmp("node");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("resident.js");
        fs::write(&file, resident_script(Path::new("C:\\a b\\ä"))).unwrap();
        match std::process::Command::new("node")
            .arg("--check")
            .arg(&file)
            .output()
        {
            Ok(o) => assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr)),
            Err(_) => eprintln!("node not found; syntax not checked"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The generated script run in Node against `preview_test.js`, a stand-in
    /// for HLAE: `what` is `paths`, `players` or `list`. `None` without Node.
    fn in_node(js: &str, what: &str, name: &str) -> Option<std::process::Output> {
        let dir = crate::test_dir::TestDir::new(name);
        let rate = TickRate::new(64.0).unwrap();
        let demo = (Tick(0.0), Tick(100_000.0));
        let file = Path::new("C:\\d.dem");
        let render = RenderSettings::default();
        let names = PlayerNames::default();
        let opts = |at_end| PreviewOptions {
            at_end,
            ..PreviewOptions::default()
        };
        let mut plays = std::collections::BTreeMap::new();
        let mut later = CameraPath::new("Later");
        let mut still = CameraPath::new("Still");
        for i in 0..4 {
            let key = |tick: i32, x: f64| {
                let rot = QEulerAngles::new(0.0, 90.0, 0.0);
                CameraKey::from_euler(Tick::from_int(tick), [x, 0.0, 64.0], rot, 90.0)
            };
            later.insert(key(9000 + 50 * i, 500.0 + 10.0 * i as f64));
            still.insert(key(3000 + 64 * i, 77.0));
        }
        let mut s = Session::create(&dir.join("s")).unwrap();
        for (key, path, end) in [
            ("path", path(), AtEnd::Pause),
            ("loop", path(), AtEnd::Loop),
            ("later", later, AtEnd::Pause),
            ("still", still, AtEnd::Pause),
        ] {
            let campath = s.write_campath(&path, rate).unwrap();
            // Each needs a file of its own; `send` counts the number up.
            s.send(&Message::Stop).unwrap();
            let play = play_path(
                &path,
                campath,
                rate,
                file,
                demo,
                &render,
                &opts(end),
                &names,
            );
            plays.insert(key, Message::Play(Box::new(play.unwrap())));
        }
        let mut shot = PovShot::new("P", 76_561_197_960_265_733, Tick(5000.0), Tick(5200.0));
        for key in ["pov", "follow"] {
            let play = play_shot(
                &shot,
                rate,
                file,
                demo,
                &render,
                &opts(AtEnd::Pause),
                &names,
            );
            plays.insert(key, Message::Play(Box::new(play.unwrap())));
            shot.follow = Some(FollowCamera::default());
        }
        for (name, text) in [
            ("resident.js", js),
            ("preview_test.js", include_str!("preview_test.js")),
            ("plays.json", &serde_json::to_string(&plays).unwrap()),
        ] {
            fs::write(dir.join(name), text).unwrap();
        }
        let run = std::process::Command::new("node")
            .arg(dir.join("preview_test.js"))
            .arg(dir.join("resident.js"))
            .arg(dir.join("plays.json"))
            .arg(what)
            .output();
        if run.is_err() {
            eprintln!("node not found; the script wasn't run");
        }
        run.ok()
    }

    const SYNC: &str = "try { syncPath(e); return followView(); }";

    /// The script as it was before it re-synced.
    fn without_sync(js: &str) -> String {
        assert_eq!(
            js.matches(SYNC).count(),
            1,
            "called once, in the view callback"
        );
        js.replace(SYNC, "try { return followView(); }")
    }

    #[test]
    fn a_running_path_is_kept_on_demo_time() {
        let js = resident_script(Path::new("C:\\s"));
        let view = &js[js.find("ev.cViewRenderSetupView.on(").unwrap()..];
        assert!(view.contains(SYNC));
        assert!(js.contains("if (dt !== undefined) cp.offset = e.curTime - dt;"));
        // First Play, Play again, Loop, another path and a static one, with
        // clocks that are still off when the seek lands.
        let Some(o) = in_node(&js, "paths", "preview-sync") else {
            return;
        };
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        // The same run catches a script that sets the offset only once.
        let o = in_node(&without_sync(&js), "paths", "preview-no-sync").unwrap();
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(
            !o.status.success() && err.contains("off demo time"),
            "{err}"
        );
    }

    #[test]
    fn pov_and_follow_never_touch_the_campath() {
        let js = resident_script(Path::new("C:\\s"));
        let Some(now) = in_node(&js, "players", "preview-players") else {
            return;
        };
        let err = String::from_utf8_lossy(&now.stderr);
        assert!(now.status.success(), "{err}");
        // Every command, answer and camera as without the re-sync.
        let before = in_node(&without_sync(&js), "players", "preview-players-before").unwrap();
        assert!(now.stdout.len() > 1000, "{}", now.stdout.len());
        assert_eq!(now.stdout, before.stdout);
    }

    #[test]
    fn a_shot_can_be_held_and_another_demo_is_left_alone() {
        let js = resident_script(Path::new("C:\\s"));
        let Some(o) = in_node(&js, "list", "preview-list") else {
            return;
        };
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn a_play_without_the_list_fields_reads_as_before() {
        let old = r#"{"type":"play","name":"A","demo":"d","seek_tick":1,"start_tick":2,"end_tick":3,
            "camera":{"kind":"path","campath":"c"},"look":[],"extra":[],"at_end":"Pause"}"#;
        let Ok(Message::Play(p)) = serde_json::from_str(old) else {
            panic!("not read");
        };
        assert!(!p.paused && !p.keep_other_demo);
    }

    #[test]
    fn every_ack_word_is_one_the_script_writes() {
        for a in Ack::ALL {
            assert_eq!(Ack::from_word(a.word()), Some(a));
            assert!(
                RESIDENT_TEMPLATE.contains(&format!("'{}'", a.word())),
                "the script never writes {}",
                a.word()
            );
        }
    }

    #[test]
    fn the_body_is_followed_as_the_render_script_follows_it() {
        // The same latched-handle read of the dead pawn's attachment (§30).
        let grab = |s: &str, f: &str| {
            let a = s
                .find(&format!("function {f}("))
                .unwrap_or_else(|| panic!("no {f}"));
            let b = a + s[a..].find("\n\t}\n").unwrap();
            s[a..b].to_string()
        };
        let render = crate::script::render_script(&crate::script::ScriptConfig {
            dir: String::new(),
            demo: String::new(),
            tick_rate: 64.0,
            fps: 60.0,
            lead_in: 0.05,
            preset: None,
            setup: Vec::new(),
            image_format: None,
            commands: Vec::new(),
            cvars: Vec::new(),
            options: Vec::new(),
            quit_after: true,
            shots: Vec::new(),
            names: Default::default(),
        });
        for f in ["xyz", "mountPoint", "bodyView"] {
            assert_eq!(grab(RESIDENT_TEMPLATE, f), grab(&render, f), "{f}");
        }
        let js = resident_script(Path::new("C:\\s"));
        assert!(js.contains(r#""body": {"#), "{js}");
        assert!(js.contains(r#""Back": "c4""#) && js.contains(r#""Head": "clip_limit""#));
        for line in [
            "if (!bodyDead && p && p.getHealth() <= 0 && bodyHandle !== null) { bodyDead = true;",
            "bodyHandle = c.getPlayerPawnHandle();",
            "bodyOffset = at ? [eye[0] - at[0], eye[1] - at[1], eye[2] - at[2]] : null;",
            "var bv = followPose(f, b, aim);",
            "if (bodyHandle !== null && e.handle === bodyHandle && bodyDead) bodyLost = true;",
            "ev.removeEntity.off(ID);",
            // A seek back before the death is alive again.
            "if (bodyDead && bt !== undefined && bodyAt !== null && bt < bodyAt)",
            // Lost by the removal callback or by bodyView: answered once.
            "if (bodyLost) sayBodyLost();",
            "if (bodySaid) return;",
        ] {
            assert!(js.contains(line), "missing: {line}");
        }
        // Every new Play, Loop and Stop starts with no body.
        let un = &js[js.find("function unLook()").unwrap()..];
        let un = &un[..un.find("\n\t}\n").unwrap()];
        assert!(
            un.contains("bodyHandle = null;")
                && un.contains("bodyDead = false;")
                && un.contains("bodySaid = false;")
        );
        // The body mount travels in the follow camera.
        let mut shot = PovShot::new("F", 76_561_197_960_265_733, Tick(1000.0), Tick(1640.0));
        shot.follow = Some(FollowCamera {
            body: Some(sightline_core::BodyMount::Back),
            ..FollowCamera::default()
        });
        let play = play_shot(
            &shot,
            TickRate::new(64.0).unwrap(),
            Path::new("C:\\d.dem"),
            (Tick(0.0), Tick(100_000.0)),
            &RenderSettings::default(),
            &PreviewOptions::default(),
            &PlayerNames::default(),
        )
        .unwrap();
        let json = serde_json::to_string(&Message::Play(Box::new(play))).unwrap();
        assert!(json.contains(r#""body":"Back""#), "{json}");
    }

    #[test]
    fn show_on_decides_what_each_kind_plays_with() {
        use sightline_core::visuals::{Visuals, built_in_presets};
        let frag = &built_in_presets()[1];
        let mut s = RenderSettings::new_project();
        s.visuals = Visuals::from_preset(frag);
        let (o, names) = (PreviewOptions::default(), PlayerNames::default());
        let deaths = |l: &ShotLook| l.commands.iter().any(|c| c.starts_with("mirv_deathmsg"));
        let eyes = PovShot::new("P", 76_561_197_960_265_733, Tick(1000.0), Tick(1640.0));
        let behind = PovShot {
            follow: Some(FollowCamera::default()),
            ..eyes.clone()
        };
        let mut own = path();
        own.visuals = Some(Visuals::own_from_preset(frag));
        assert!(deaths(&live_shot(&eyes, &s, &o, &names).look));
        assert!(!deaths(&live_shot(&behind, &s, &o, &names).look));
        assert!(!deaths(&live_path(&path(), &s, &o, &names).look));
        assert!(deaths(&live_path(&own, &s, &o, &names).look));
        // The Play itself has the look its live look has.
        let play = play_path(
            &path(),
            String::new(),
            TickRate::new(64.0).unwrap(),
            Path::new("C:\\d.dem"),
            (Tick(0.0), Tick(100_000.0)),
            &s,
            &o,
            &names,
        )
        .unwrap();
        assert_eq!(play.look, live_path(&path(), &s, &o, &names).look);
    }

    #[test]
    fn custom_names_go_with_plays_and_looks_and_are_undone() {
        let mut names = PlayerNames::default();
        assert!(names.set(76_561_197_960_265_733, "Entry // #1"));
        let shot = PovShot::new("P", 76_561_197_960_265_733, Tick(1000.0), Tick(1640.0));
        let play = play_shot(
            &shot,
            TickRate::new(64.0).unwrap(),
            Path::new("C:\\d.dem"),
            (Tick(0.0), Tick(100_000.0)),
            &RenderSettings::default(),
            &PreviewOptions::default(),
            &names,
        )
        .unwrap();
        let sane = crate::script::script_names(&names);
        assert_eq!(play.names, sane);
        let live = live_shot(
            &shot,
            &RenderSettings::default(),
            &PreviewOptions::default(),
            &names,
        );
        assert_eq!(live.names, sane);
        assert_eq!(
            live_path(
                &path(),
                &RenderSettings::default(),
                &PreviewOptions::default(),
                &names
            )
            .names,
            sane
        );

        // Whatever built the message, only safe names are written.
        let dir = tmp("names");
        let mut s = Session::create(&dir).unwrap();
        let mut bad = live.clone();
        bad.names.insert("not-an-id".into(), "x".into());
        bad.names.insert("7".into(), "a\"; quit; \"".into());
        let n = s.send(&Message::Look(Box::new(bad))).unwrap();
        let text = fs::read_to_string(dir.join(format!("msg-{n}.js"))).unwrap();
        assert!(
            !text.contains("not-an-id") && !text.contains("quit"),
            "{text}"
        );
        assert!(!sane.is_empty());
        for (id, name) in &sane {
            let pair = format!("\"{id}\":{}", serde_json::to_string(name).unwrap());
            assert!(text.contains(&pair), "{pair} in {text}");
        }
        let _ = fs::remove_dir_all(&dir);

        // The script applies them as the render script does, undone with the look.
        for line in [
            "var name = Object.prototype.hasOwnProperty.call(map, key) ? map[key] : null;",
            "mirv.exec('mirv_replace_name byXuid add x' + key + ' \"' + name + '\"');",
            "undo.push('mirv_replace_name byXuid remove x' + key);",
            "if (l.replace_names || Object.keys(map).length > 0) names(l.replace_names, map);",
            "cur.names = msg.names || {};",
        ] {
            assert!(RESIDENT_TEMPLATE.contains(line), "missing: {line}");
        }
        assert_eq!(
            RESIDENT_TEMPLATE
                .matches("applyLook(cur.look, cur.extra, c.kind !== 'path', cur.names)")
                .count(),
            2
        );
        // unLook (Stop, Quit, a new Play, Loop) runs the undo list.
        let un = &RESIDENT_TEMPLATE[RESIDENT_TEMPLATE.find("function unLook()").unwrap()..];
        assert!(un[..un.find("\n\t}\n").unwrap()].contains("unCommands();"));
    }
}
