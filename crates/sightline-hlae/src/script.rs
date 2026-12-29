//! The mirv-script Sightline loads into CS2 to record a batch of camera
//! paths in one launch.
//!
//! Everything it calls is declared in HLAE's mirv-script typings at
//! `d732556b` (`misc/mirv-script/src/types/*.d.ts`; research §12, §13):
//!
//! - events: `mirv.events.clientFrameStageNotify`, `cViewRenderSetupView`,
//!   `recordStart`, `recordEnd`, each with `on(name, cb)` / `off(name)`
//!   (HLAE 2.190.0+);
//! - `mirv.exec`, `mirv.message`, `mirv.warning`, `mirv.isPlayingDemo`,
//!   `mirv.isDemoPaused`, `mirv.getDemoTick`, `mirv.getDemoTime`,
//!   `mirv.getCurTime`, `mirv.getMainCampath`;
//! - `AdvancedfxCampath` (`clear`, `load`, `save`, `add`, `enabled`,
//!   `offset`), `AdvancedfxCampathValue`, `AdvancedfxMathVector3`,
//!   `AdvancedfxMathQuaternion.fromQREulerAngles`,
//!   `AdvancedfxMathQREulerAngles.fromQEulerAngles`,
//!   `AdvancedfxMathQEulerAngles(pitch, yaw, roll)`;
//! - `AdvancedfxCVar.getIndexFromName`, `new AdvancedfxCVar(index)`,
//!   `.value` (`cvar.d.ts` L43-75).
//!
//! The flow: play the demo; save the cvars the commands may change and run
//! the commands once; then for each shot, in start order: seek to its
//! pre-roll, arm (load the shot, hide the demo panels, X-ray off), record
//! from just before the first key to the last, save its receipts. A shot
//! that fails is marked and the batch moves on. At the end every saved cvar
//! is put back, and CS2 quits if asked.
//!
//! The script can't write files except through `AdvancedfxCampath.save`, so
//! everything it reports back is a campath file. In each shot folder:
//!
//! - `roundtrip.campath.xml`: HLAE's own save of the shot it just loaded.
//! - `receipt_view.campath.xml`: one key per rendered frame while recording,
//!   at campath time, holding the view the game rendered (`currentView`, the
//!   view after the campath was applied).
//! - `receipt_clock.campath.xml`: one key per rendered frame, at campath
//!   time, with `x` = demo time, `y` = demo tick, `z` = client curtime.
//! - `progress.campath.xml`: while recording, rewritten every second of
//!   footage with one key whose time is the frames recorded so far (the
//!   time left in Sightline's progress view).
//! - `done.campath.xml`: an empty campath written after the receipts, so
//!   Sightline never reads a half-written receipt.
//! - `failed-<why>.campath.xml`: why the shot was skipped. If it failed while
//!   recording, the receipts up to that frame are saved before it, and
//!   `view-side<u>-down<u>-tick<t>.campath.xml` says how far a POV view was
//!   off the eyes.
//!
//! In the batch folder:
//!
//! - `done.campath.xml` once every shot was tried;
//! - `failed-<why>.campath.xml` if the whole batch stopped (the demo didn't
//!   play);
//! - `restored.campath.xml` once the saved cvars were put back;
//! - `note-<what>.campath.xml` for things the report should mention.
//!
//! **Lead-in.** `mirv_streams record start` takes effect 0-2 frames after it
//! is sent (Phase 3 renders). So it is sent [`ScriptConfig::lead_in`]
//! seconds before the first key; the campath holds the first key's pose
//! until then, and the report counts the lead-in frames.
//!
//! **Fixed frame time from arming on.** `mirv_streams record fps` fixes
//! `host_framerate` only inside HLAE's `RecordStart` (and puts the old value
//! back in `RecordEnd`), so until the take begins the demo clock steps by
//! real frame time, which is long when CS2 is slow or unfocused (HLAE also
//! zeroes `engine_no_focus_sleep` only there). The frames between sending
//! `record start` and the take beginning then ate the lead-in, and a take
//! could begin after the first key (research §15). So the script saves
//! `host_framerate` at setup, sets it to [`ScriptConfig::fps`] when a shot
//! is armed, and puts it back with the other cvars once the batch is done,
//! after HLAE's `RecordEnd`. It is set through `AdvancedfxCVar`, found by
//! index if it is hidden.
//!
//! **Demo panels.** CS2 shows its demo playback bar and a "TrueView" row
//! over the game, and `cl_drawhud 0` doesn't hide them, so they would be in
//! every video. While shots are armed and recording the script sets their
//! opacity to 0 with HLAE's `mirv_panorama panelStyle panelId=<id>
//! opacity=<f>` (help text in `AfxHookSource2/DeathMsg.cpp` L1938-1960,
//! which uses `trueview_row` as its example). The bar is
//! `<CSGOHudDemoController id="HudDemoController" />` in CS2's
//! `panorama/layout/hud/hud.xml` L60. Opacity goes back to 1 when the batch
//! ends or fails (research §12).
//!
//! **Alerts.** CS2 also draws its centre alerts ("The bomb has been
//! planted") and hint text with `cl_drawhud 0`. They sit in
//! `<Panel id="HudBottomCenter">` (`hud.xml` L36-49, with the progress bar,
//! `HudAlerts`, the two `CSGOHudHintText` panels and the health/ammo
//! panel; the kill feed and crosshair are elsewhere). A shot whose HUD
//! isn't the game's ([`ShotLook::hide_alerts`]) sets that panel's opacity
//! to 0 the same way. The script sets it back to 1 only if it hid it: for a
//! game-HUD shot after a hidden one, and when the batch ends or fails
//! (research §12).
//!
//! **Visual settings** ([`ShotLook`], research §16-17, §22.13). Each shot
//! has its own look: cvars (the HUD, radar, X-ray, the build number, names
//! over players, the FPS/ping readouts, sky, fog, ...), HLAE commands with
//! the commands that undo them (kill feed, viewmodel), commands run before
//! the shot's seek with theirs (noflash: HLAE scales the flash only as the
//! demo sends it, and the seek resends it; research §22.13), whether the
//! demo panels are hidden, and whether names are replaced.
//! [`ScriptConfig::options`] is every cvar any shot sets. The script finds
//! each by index like `host_framerate` (so a hidden cvar is found too),
//! saves it with the others before the commands run, and after they ran
//! notes its value as the base. When a shot is armed every one of them is
//! set: to the shot's value, or to the base if the shot doesn't set it. So
//! the options win over the commands, and a shot never inherits the one
//! before. They are put back when the batch ends or fails. A bool cvar
//! takes `false`/`true` for 0/1, a number cvar the number (`cvar.d.ts` type
//! mappings). One it can't find or set is left alone, with a warning and a
//! `note-cvar-<name>` marker. When a shot is armed the previous shot's undo
//! commands run (last first), then this shot's commands; the last undo
//! runs when the batch ends or fails.
//!
//! **Replaced names.** For each controller with a SteamID, numbered in
//! entity order, the script runs `mirv_replace_name byXuid add
//! x<SteamID64> "<name>"` with the project's custom name for them
//! ([`ScriptConfig::names`], every shot), else with
//! [`ShotLook::replace_names`] "Player <k>"; and `byXuid remove
//! x<SteamID64>` after the shot (HLAE `ReplaceName.cpp`, research §22.13).
//! Bots have no SteamID and keep their names. Custom names were sanitised
//! (`sightline_core::names`) when typed and when read, and
//! [`render_script`] keeps only those that still pass, so none can close
//! the quotes or start another command.
//!
//! **Per-shot frame rate and audio.** Each shot may have its own frame rate
//! ([`ShotConfig::fps`], 0 for the batch's): it sets `host_framerate` and
//! `mirv_streams record fps`. `mirv_streams record startMovieWav 0|1`
//! ([`ShotConfig::audio`]) is sent when each shot is armed; it is HLAE's
//! default (1) again once the batch ends (research §22.6).
//!
//! **POV shots** ([`ShotConfig::pov`], research §22.11). No campath is
//! loaded. Once the seek lands the script turns the director and observer
//! smoothing off (`spec_autodirector 0`, `cl_obs_interp_enable 0`, saved
//! with the other cvars when the batch has POV shots), sets
//! `spec_mode 2` (in-eye), then sends `spec_player <index>`, where the index
//! is the entity index of the controller whose `getSteamId()` is the shot's
//! SteamID64 (`spec_lock_to_accountid` doesn't move a demo spectator). Once
//! the local player's observer target is that controller's pawn it sends
//! `spec_lock_to_current_player` and arms. It fails the shot
//! (`failed-pov-acquire`, with a `seen-…` marker of what the spectator was
//! on) only once the demo reaches the shot's lead-in, or after
//! [`POV_ACQUIRE_MS`] of wall-clock time: after a seek the demo can sit on
//! the pre-roll tick for many frames (2026-12-02 run), so a frame count is
//! no deadline.
//! `mirv_fov <fov>` is set when the shot has a FOV and `mirv_fov default`
//! after it. Every recorded frame is checked: observer mode 2, the same
//! target, the rendered view within [`POV_EYE_TOLERANCE`] units of the
//! target's `getRenderEyeOrigin()`, and health above 0. Only CS2's own dip
//! after a landing may take the view further: straight down, at most
//! [`POV_DIP_DEPTH`] units and for at most [`POV_DIP_SECS`] (research
//! §22.15). A frame that fails ends the take and marks the shot
//! `failed-pov-<mode|target|view|dead>`; for `view` a marker
//! `view-side<u>-down<u>-tick<t>` says how far off it was.
//!
//! **Follow shots** ([`PovConfig::follow`], research §24) are POV shots whose
//! camera hangs behind the player instead of in their eyes. Once the seek
//! lands the script turns the director and observer smoothing off as for a
//! POV shot and sets `spec_mode 4` (roaming: the player's body is drawn and
//! the first-person weapon isn't), re-sent every 25 frames until the
//! observer mode reads 4 (a `roam-frames<n>-…` marker records the wait). It
//! never arms in another mode: right after the first seek the spectator stays
//! in-eye while the demo loads, and a stray read of no pawn there armed the
//! first real run in-eye. It fails the shot (`failed-follow-roam`) on the POV
//! deadline. From arming on, every
//! `cViewRenderSetupView` returns the camera: the pawn's
//! `getRenderEyeOrigin()` plus the offset in the frame of the smoothed aim's
//! yaw, looking along the smoothed `getRenderEyeAngles()` (or at the eyes),
//! then turned, tilted and rolled (`followPose`), at the shot's FOV or
//! [`FOLLOW_FOV`] (`sightline_core::FollowCamera::view` and `AimSmoother`
//! are the same sums; the smoothing restarts from the raw aim
//! on every frame before the shot's start, as the app's preview does). The
//! view receipt holds the returned view. Once the player is dead the last
//! view is held. A recorded frame fails the shot (`failed-follow-<mode|target>`)
//! if the spectator is in-eye, or if the player has no pawn before any view.
//!
//! **Roaming paths** ([`ShotConfig::roam`]): a campath shot sets no observer
//! mode, so it inherits whatever the shot before it (or the demo's start,
//! in-eye) left. An impact shot's camera stands beside a player who dies, so
//! the script makes the spectator roam first, with the commands, the wait
//! and the deadline of a follow shot but no player, and fails the shot with
//! `failed-path-roam`. That this keeps the first-person weapon out of a
//! campath's picture is assumed, not measured. Other paths stay as they were.
//!
//! **Staying on the body** ([`sightline_core::FollowCamera::body`], research
//! §30). While the player is alive the script keeps their pawn's handle
//! (from the controller, every frame) and the eye's offset from the mount
//! attachment (`clip_limit` or `c4`). Once their health reads 0 it never
//! goes back to the controller, whose pawn becomes the observer's about
//! 2 s later: it looks the dead pawn up by the kept handle's index, reads
//! the attachment, and returns the camera at the attachment plus that
//! offset, with the aim held at its last smoothed value. CS2 simulates the
//! ragdoll on the client and not quite the same way every run (§30.3), so
//! the camera follows whatever body this run shows. The shot fails
//! (`failed-follow-body`) if the body is lost: the pawn removed
//! (`removeEntity` with the kept handle), no longer a pawn, or the
//! attachment gone.

use serde::{Deserialize, Serialize};

/// What the script needs to know. Paths are absolute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptConfig {
    /// The batch folder (batch markers go here).
    pub dir: String,
    pub demo: String,
    pub tick_rate: f64,
    pub fps: f64,
    /// `mirv_streams record start` is sent this many seconds before the
    /// first key.
    pub lead_in: f64,
    /// `mirv_streams record screen settings <preset>`, if any.
    pub preset: Option<String>,
    /// HLAE commands Sightline itself runs once, before the user's
    /// commands: adding the MP4 setting [`preset`](Self::preset) names when
    /// it isn't HLAE's own (`crate::output::mp4_setting`, research §15.1).
    #[serde(default)]
    pub setup: Vec<String>,
    /// `mirv_streams record format <tga|bmp>`, sent only for an image
    /// sequence (research §15).
    #[serde(default)]
    pub image_format: Option<String>,
    /// Console commands run once, before the first shot (configs, then the
    /// Commands box), already checked by `crate::cfg`.
    pub commands: Vec<String>,
    /// First words of the commands, saved before any command runs and put
    /// back at the end.
    pub cvars: Vec<String>,
    /// Every cvar any shot's [`ShotLook`] sets, first per name (see the
    /// module docs).
    #[serde(default)]
    pub options: Vec<CvarSet>,
    pub quit_after: bool,
    /// In the order they are recorded (the shot list's order).
    pub shots: Vec<ShotConfig>,
    /// The project's custom player names, SteamID64 in decimal to a name
    /// already through `sightline_core::names::sanitize` (see the module
    /// docs). Applied to every shot, Replace names or not.
    #[serde(default)]
    pub names: std::collections::BTreeMap<String, String>,
}

/// One shot of a batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShotConfig {
    /// The shot folder (receipts and shot markers go here).
    pub dir: String,
    pub shot: String,
    pub roundtrip: String,
    pub receipt_view: String,
    pub receipt_clock: String,
    /// `mirv_streams record name`.
    pub record_dir: String,
    pub preroll_tick: i64,
    pub start_tick: f64,
    /// Campath time (= demo time) of the first and last key, seconds.
    pub start_time: f64,
    pub end_time: f64,
    /// This shot's frame rate; 0 means [`ScriptConfig::fps`].
    #[serde(default)]
    pub fps: f64,
    /// This shot's lead-in, seconds; 0 means [`ScriptConfig::lead_in`].
    #[serde(default)]
    pub lead_in: f64,
    /// `mirv_streams record startMovieWav 1` (HLAE writes `audio.wav`).
    #[serde(default)]
    pub audio: bool,
    /// A POV shot: no campath, the spectator is locked to this player.
    #[serde(default)]
    pub pov: Option<PovConfig>,
    /// A camera path during which the spectator roams (impact shots, see
    /// the module docs). Means nothing beside [`Self::pov`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub roam: bool,
    /// What the shot shows besides the scene.
    #[serde(default)]
    pub look: ShotLook,
}

/// A shot's visual settings as cvars and commands
/// (`crate::render::look`, see the module docs).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShotLook {
    /// Cvars set while the shot is armed and recording.
    pub options: Vec<CvarSet>,
    /// Hide [`HIDDEN_PANELS`].
    pub hide_panels: bool,
    /// Hide [`ALERT_PANELS`]: every HUD mode but the game's.
    pub hide_alerts: bool,
    /// HLAE commands run when the shot is armed.
    pub commands: Vec<String>,
    /// What undoes them, run after the shot (last first).
    pub undo: Vec<String>,
    /// HLAE commands that must run before the shot's seek: `mirv_noflash`
    /// changes a value only as the demo sends it, and a seek resends it
    /// (research §22.13).
    pub seek_commands: Vec<String>,
    /// What undoes them, run before the next shot's seek (last first).
    pub seek_undo: Vec<String>,
    /// Show players as "Player 1", "Player 2", ...
    pub replace_names: bool,
    /// The crosshair Sightline draws on the frames after CS2 closes (POV
    /// shots; the script ignores it, research §23.12).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crosshair: Option<sightline_core::Crosshair>,
    /// The colour grade FFmpeg puts on the take after CS2 closes, if it
    /// changes anything (the script ignores it, research §23.13).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grade: Option<sightline_core::ColourGrade>,
}

/// The player a POV shot watches (see the module docs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PovConfig {
    /// SteamID64 in decimal, compared with `BigInt(steamid)` in the script.
    pub steamid: String,
    /// `mirv_fov <fov>` for the shot, else the game's. A follow shot
    /// returns it with its view instead, else [`FOLLOW_FOV`].
    #[serde(default)]
    pub fov: Option<f64>,
    /// A follow shot: the camera hangs off the player's eyes, the spectator
    /// roams (see the module docs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<sightline_core::FollowCamera>,
}

/// A cvar a recording option sets for the length of a batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CvarSet {
    pub name: String,
    /// 0 or 1 for a bool cvar; a whole number for an integer cvar; any
    /// number for a float cvar (fixed exposure).
    pub value: f64,
    /// What it shows, for the report ("the build number").
    pub what: String,
}

/// Name every callback is registered under, so a second load replaces
/// the first.
pub const SCRIPT_ID: &str = "sightline/render";

/// Panorama panels hidden while recording (see the module docs).
pub const HIDDEN_PANELS: [&str; 2] = ["HudDemoController", "trueview_row"];

/// Panorama panels holding CS2's centre alerts and hints, hidden in shots
/// with [`ShotLook::hide_alerts`] (see the module docs).
pub const ALERT_PANELS: [&str; 1] = ["HudBottomCenter"];

/// The X-ray cvar (research §13).
pub const XRAY_CVAR: &str = "spec_show_xray";

/// Frames of lead-in before the first key (see the module docs).
pub const LEAD_IN_FRAMES: f64 = 3.0;

/// The cvars a POV shot sets (as console commands), saved and put back
/// with the others when a batch has POV shots. `spec_mode` can't be read
/// through `AdvancedfxCVar` (research §22.11), so it isn't put back.
pub const POV_CVARS: [&str; 2] = ["spec_autodirector", "cl_obs_interp_enable"];

/// Wall-clock time a POV shot waits for the spectator to reach its player
/// (the real deadline is the demo reaching the shot's lead-in).
pub const POV_ACQUIRE_MS: u32 = 60_000;

/// How far, in Source units, a POV frame's view may be from the player's
/// eyes. Phase A measured 0.000 on every frame on the player and 23 u on the
/// death tick (research §22.11).
pub const POV_EYE_TOLERANCE: f64 = 1.0;

/// How far, in Source units, CS2 may lower a POV view under the player's
/// eyes after a landing. Measured on 13 landings from 256 to 581 u/s: always
/// 3.00, straight down (research §22.15).
pub const POV_DIP_DEPTH: f64 = 4.0;

/// How long, in seconds, the view may stay more than [`POV_EYE_TOLERANCE`]
/// under the eyes. Measured: 0.1 s of a dip that lasts 0.2 s in all.
pub const POV_DIP_SECS: f64 = 0.25;

/// A follow shot's FOV when it has none: the app's Player view's.
pub const FOLLOW_FOV: f64 = 90.0;

const TEMPLATE: &str = r#"// Generated by Sightline. Records camera paths and POV shots through HLAE and saves
// receipts of what the game rendered. Safe to load twice: every callback is
// registered under one name and replaced.
(function () {
	'use strict';
	var cfg = __SIGHTLINE_CONFIG__;
	var ID = __SIGHTLINE_ID__;
	var HIDDEN_PANELS = __SIGHTLINE_PANELS__;
	var ALERT_PANELS = __SIGHTLINE_ALERTS__;
	var ev = mirv.events;
	var cp = mirv.getMainCampath();
	var state = 'start';
	var since = Date.now();
	var frames = 0;
	var n = -1;
	var shot = null;
	var view = null;
	var clock = null;
	var lastLogTick = -1e9;
	var maxDriftTicks = 0;
	var startSent = false;
	var endSent = false;
	var saved = [];
	var restored = false;
	var FRAMERATE = 'host_framerate';
	var frameRateIdx;
	var options = [];
	// The previous shot's undo commands, run before the next shot's.
	var undo = [];
	// The same for the commands run before a shot's seek.
	var seekUndo = [];
	var anyPanels = false;
	for (var si = 0; si < cfg.shots.length; si++) if (cfg.shots[si].look.hide_panels) anyPanels = true;
	// Whether the script has hidden the alerts. Only what it hid is shown
	// again, so a batch with no such shot never touches the panel.
	var alertsHidden = false;
	var POV = __SIGHTLINE_POV__;
	// The shot's controller entity index while a POV shot is armed.
	var pov = null;
	// The demo tick when the spectator was sent to the player.
	var povTick;
	var fovSet = false;
	// Since when a POV shot's view has been off the eyes (campath seconds).
	var dipSince = null;
	// A follow shot's smoothed aim [pitch, yaw], and the last view it returned
	// (held once the player is dead).
	var aim = null;
	var held = null;
	// Staying on the body (research §30): the pawn's handle and the eye's
	// offset from the mount attachment while alive, whether the player has
	// died in this shot, and whether the body was lost.
	var bodyHandle = null;
	var bodyOffset = null;
	var bodyDead = false;
	var bodyLost = false;

	function log(m) { mirv.message('[sightline] ' + m + '\n'); }

	function go(s) { state = s; since = Date.now(); frames = 0; }

	function mark(dir, name) { new AdvancedfxCampath().save(dir + '\\' + name + '.campath.xml'); }

	// CS2's demo playback panels would otherwise be in the video.
	function panels(opacity) {
		if (!anyPanels) return;
		for (var i = 0; i < HIDDEN_PANELS.length; i++)
			mirv.exec('mirv_panorama panelStyle panelId=' + HIDDEN_PANELS[i] + ' opacity=' + opacity);
	}

	// CS2's centre alerts and hints draw even with cl_drawhud 0.
	function alerts(hide) {
		if (hide === alertsHidden) return;
		alertsHidden = hide;
		for (var i = 0; i < ALERT_PANELS.length; i++)
			mirv.exec('mirv_panorama panelStyle panelId=' + ALERT_PANELS[i] + ' opacity=' + (hide ? 0 : 1));
	}

	function detach() {
		ev.clientFrameStageNotify.off(ID);
		ev.cViewRenderSetupView.off(ID);
		ev.recordStart.off(ID);
		ev.recordEnd.off(ID);
		ev.removeEntity.off(ID);
	}

	// Save each cvar the commands may change, once, before any of them runs.
	function saveCvars() {
		var missing = [];
		for (var i = 0; i < cfg.cvars.length; i++) {
			var name = cfg.cvars[i];
			try {
				var idx = AdvancedfxCVar.getIndexFromName(name);
				if (idx === undefined) { missing.push(name); continue; }
				saved.push({ name: name, idx: idx, value: new AdvancedfxCVar(idx).value });
			} catch (e) {
				missing.push(name);
			}
		}
		log('saved ' + saved.length + ' cvars');
		if (missing.length) log('not restored afterwards (not a cvar, or hidden): ' + missing.join(', '));
	}

	function isSaved(name) {
		for (var i = 0; i < saved.length; i++) if (saved[i].name === name) return true;
		return false;
	}

	function restoreCvars() {
		if (restored) return;
		restored = true;
		var failed = [];
		for (var i = saved.length - 1; i >= 0; i--) {
			try {
				new AdvancedfxCVar(saved[i].idx).value = saved[i].value;
			} catch (e) {
				failed.push(saved[i].name);
			}
		}
		if (failed.length) {
			mirv.warning('[sightline] could not put back: ' + failed.join(', ') + '\n');
			mark(cfg.dir, 'note-restore');
		} else {
			log('put back ' + saved.length + ' cvars');
		}
		mark(cfg.dir, 'restored');
	}

	// getIndexFromName skips hidden cvars; an index finds them too.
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

	// Saved with the other cvars, so it is put back at the end.
	function saveFrameRate() {
		var idx = findCvar(FRAMERATE);
		if (idx === undefined) {
			mirv.warning('[sightline] could not look up ' + FRAMERATE + '; the lead-in depends on CS2\'s frame rate\n');
			mark(cfg.dir, 'note-framerate');
			return;
		}
		saved.push({ name: FRAMERATE, idx: idx, value: new AdvancedfxCVar(idx).value });
		frameRateIdx = idx;
	}

	function fixFrameRate() {
		if (frameRateIdx === undefined) return;
		try {
			new AdvancedfxCVar(frameRateIdx).value = shotFps();
		} catch (e) {
			mirv.warning('[sightline] could not set ' + FRAMERATE + '\n');
		}
	}

	// The JS value for v: a bool cvar takes false/true for 0/1, a number
	// cvar the number (cvar.d.ts type mappings); anything else is refused.
	function valueFor(idx, v) {
		var t = new AdvancedfxCVar(idx).getType();
		if (t === 0) return v === 0 ? false : v === 1 ? true : undefined;
		if (t >= 1 && t <= 4 || t === 7 || t === 8) return v;
		if (t === 5 || t === 6) return BigInt(v);
		return undefined;
	}

	// The visual options: saved with the other cvars, so they are put back.
	function saveOptions() {
		for (var i = 0; i < cfg.options.length; i++) {
			var o = cfg.options[i];
			var idx = findCvar(o.name);
			var v;
			try { if (idx !== undefined) v = valueFor(idx, o.value); } catch (e) {}
			if (idx === undefined || v === undefined) {
				mirv.warning('[sightline] could not look up ' + o.name + '; ' + o.what + ' left as it is\n');
				mark(cfg.dir, 'note-cvar-' + o.name);
				continue;
			}
			if (!isSaved(o.name)) saved.push({ name: o.name, idx: idx, value: new AdvancedfxCVar(idx).value });
			options.push({ name: o.name, idx: idx, base: undefined });
		}
	}

	// After the commands ran: what a shot that doesn't set a cvar gets.
	function baseOptions() {
		for (var i = 0; i < options.length; i++) {
			try { options[i].base = new AdvancedfxCVar(options[i].idx).value; } catch (e) {}
		}
	}

	// Every option cvar: the shot's value, else the base.
	function applyOptions() {
		var own = shot ? shot.look.options : [];
		for (var i = 0; i < options.length; i++) {
			var o = options[i], v = o.base;
			for (var j = 0; j < own.length; j++) {
				if (own[j].name !== o.name) continue;
				try { v = valueFor(o.idx, own[j].value); } catch (e) {}
			}
			if (v === undefined) continue;
			try {
				new AdvancedfxCVar(o.idx).value = v;
			} catch (e) {
				mirv.warning('[sightline] could not set ' + o.name + '\n');
			}
		}
	}

	// The previous shot's HLAE commands, undone last first.
	function unLook() {
		for (var i = undo.length - 1; i >= 0; i--) mirv.exec(undo[i]);
		undo = [];
	}

	// The project's names for players, else (with Replace names) "Player 1",
	// "Player 2", ... in entity order; bots keep theirs.
	function names(replace) {
		var k = 0, n = 0;
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var id;
			try { id = c.getSteamId(); } catch (e) { continue; }
			if (!id) continue;
			k++;
			var key = String(id);
			var name = Object.prototype.hasOwnProperty.call(cfg.names, key) ? cfg.names[key] : null;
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

	// Before a shot's seek: the previous shot's seek commands undone, then
	// this shot's (mirv_noflash acts only on values the seek resends).
	function seekLook() {
		unSeekLook();
		var l = shot.look;
		for (var i = 0; i < l.seek_commands.length; i++) mirv.exec(l.seek_commands[i]);
		seekUndo = l.seek_undo.slice();
	}

	function unSeekLook() {
		for (var i = seekUndo.length - 1; i >= 0; i--) mirv.exec(seekUndo[i]);
		seekUndo = [];
	}

	function doLook() {
		unLook();
		var l = shot.look;
		for (var i = 0; i < l.commands.length; i++) mirv.exec(l.commands[i]);
		undo = l.undo.slice();
		if (l.replace_names || Object.keys(cfg.names).length > 0) names(l.replace_names);
	}

	function shotFps() { return shot && shot.fps > 0 ? shot.fps : cfg.fps; }
	// Every second of footage, the frames this shot has recorded so far, as
	// the time of the one key in progress.campath.xml (Sightline's time left).
	function progress() {
		if (view.size % Math.max(1, Math.round(shotFps())) !== 0) return;
		var p = new AdvancedfxCampath();
		p.add(view.size, new AdvancedfxCampathValue(new AdvancedfxMathVector3(0, 0, 0),
			new AdvancedfxMathQuaternion(1, 0, 0, 0), 90, false));
		p.save(shot.dir + '\\progress.campath.xml');
	}

	function leadIn() { return shot && shot.lead_in > 0 ? shot.lead_in : cfg.lead_in; }

	// POV shots: the controller entity whose SteamID64 is the shot's.
	function controllerOf(steamid) {
		var want = BigInt(steamid);
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			try { if (c.getSteamId() === want) return i; } catch (e) {}
		}
		return undefined;
	}

	function pawnIndex(c) {
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) ? mirv.getHandleEntryIndex(h) : undefined;
	}

	// The local player's observer mode and target (a pawn's entry index).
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

	// The shot's pawn entry index if the spectator is in its eyes, else undefined.
	function onPlayer() {
		var c = mirv.getEntityFromIndex(pov);
		var pi = c ? pawnIndex(c) : undefined;
		var o = observer();
		return pi !== undefined && o.mode === 2 && o.target === pi ? pi : undefined;
	}

	// What is wrong with this recorded frame of a POV shot, or null.
	function povCheck(v, t) {
		var c = mirv.getEntityFromIndex(pov);
		var pi = c ? pawnIndex(c) : undefined;
		var p = pi === undefined ? null : mirv.getEntityFromIndex(pi);
		if (!p) return ['target', 'the player has no pawn'];
		var o = observer();
		if (o.mode !== 2) return ['mode', 'observer mode ' + o.mode + ', not in-eye'];
		if (o.target !== pi) return ['target', 'the spectator moved to another player'];
		if (p.getHealth() <= 0) return ['dead', 'the player died'];
		return eyesCheck(p.getRenderEyeOrigin(), v, t);
	}

	// Is the view v on the eyes e (at time t, in seconds)? CS2 lowers it
	// after a landing, straight down and back; anything else is wrong.
	function eyesCheck(e, v, t) {
		var dx = e[0] - v.x, dy = e[1] - v.y, down = e[2] - v.z;
		var d = Math.sqrt(dx * dx + dy * dy + down * down);
		if (d <= POV.tolerance) { dipSince = null; return null; }
		if (dipSince === null) dipSince = t;
		var side = Math.sqrt(dx * dx + dy * dy);
		if (side <= POV.tolerance && down > 0 && down <= POV.dip_depth && t - dipSince <= POV.dip_secs) return null;
		return ['view', 'the view is ' + d.toFixed(2) + ' u from the eyes',
			'view-side' + side.toFixed(1) + '-down' + down.toFixed(1)];
	}

	function wrap(d) { return ((d + 180) % 360 + 360) % 360 - 180; }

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

	// A follow shot's camera this frame (research §24), or the held view.
	function followView(demoTime) {
		var f = shot.pov.follow;
		var c = mirv.getEntityFromIndex(pov);
		var pi = c ? pawnIndex(c) : undefined;
		var p = pi === undefined ? null : mirv.getEntityFromIndex(pi);
		if (f.body && !bodyDead && p && p.getHealth() <= 0 && bodyHandle !== null) bodyDead = true;
		if (f.body && bodyDead) {
			var b = bodyView(f);
			if (!b || aim === null) return null;
			var bv = followPose(f, b, aim);
			held = { x: bv[0], y: bv[1], z: bv[2], rX: bv[3], rY: bv[4], rZ: bv[5], fov: shot.pov.fov || POV.follow_fov };
			return held;
		}
		if (!p || p.getHealth() <= 0) return held;
		var eye = p.getRenderEyeOrigin(), ang = p.getRenderEyeAngles();
		if (f.body) {
			bodyHandle = c.getPlayerPawnHandle();
			var at = mountPoint(p, f);
			bodyOffset = at ? [eye[0] - at[0], eye[1] - at[1], eye[2] - at[2]] : null;
		}
		if (aim === null || demoTime < shot.start_time) {
			aim = [ang[0], wrap(ang[1])];
		} else {
			var a = f.smoothing > 0 ? 1 - Math.exp(-1 / shotFps() / f.smoothing) : 1;
			aim = [aim[0] + a * (ang[0] - aim[0]), wrap(aim[1] + a * wrap(ang[1] - aim[1]))];
		}
		var v = followPose(f, eye, aim);
		held = { x: v[0], y: v[1], z: v[2], rX: v[3], rY: v[4], rZ: v[5], fov: shot.pov.fov || POV.follow_fov };
		return held;
	}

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

	// What is wrong with this recorded frame of a follow shot, or null.
	function followCheck(fv) {
		if (bodyLost) return ['body', 'the body was lost'];
		if (!fv) return ['target', 'the player has no pawn'];
		var o = observer();
		if (o.mode === 2) return ['mode', 'the spectator is in-eye, not roaming'];
		return null;
	}

	function unFov() {
		if (!fovSet) return;
		fovSet = false;
		mirv.exec('mirv_fov default');
	}

	function setup() {
		saveCvars();
		saveFrameRate();
		saveOptions();
		for (var i = 0; i < cfg.setup.length; i++) mirv.exec(cfg.setup[i]);
		for (var i = 0; i < cfg.commands.length; i++) mirv.exec(cfg.commands[i]);
		log('ran ' + cfg.commands.length + ' commands');
		baseOptions();
	}

	// The whole batch stops (the demo didn't play).
	function failAll(code, m) {
		mirv.warning('[sightline] render failed: ' + m + '\n');
		var wasRecording = state === 'recording';
		go('failed');
		if (wasRecording) mirv.exec('mirv_streams record end');
		cp.enabled = false;
		unFov();
		unLook();
		unSeekLook();
		mirv.exec('mirv_streams record startMovieWav 1');
		panels(1);
		alerts(false);
		restoreCvars();
		mark(cfg.dir, 'failed-' + code);
		detach();
	}

	// One shot is skipped; the batch goes on.
	function failShot(code, m) {
		mirv.warning('[sightline] shot ' + (n + 1) + ' failed: ' + m + '\n');
		var wasRecording = state === 'recording';
		go('next');
		if (wasRecording) {
			mirv.exec('mirv_streams record end');
			// Up to the frame that failed, to see what happened.
			try { view.save(shot.receipt_view); clock.save(shot.receipt_clock); } catch (err) {}
		}
		cp.enabled = false;
		unFov();
		pov = null;
		mark(shot.dir, 'failed-' + code);
	}

	function nextShot() {
		cp.enabled = false;
		n++;
		if (n >= cfg.shots.length) {
			unLook();
			unSeekLook();
			mirv.exec('mirv_streams record startMovieWav 1');
			panels(1);
			alerts(false);
			restoreCvars();
			// Written last: Sightline reads the shots once this exists.
			mark(cfg.dir, 'done');
			log('batch done');
			go('done');
			return;
		}
		shot = cfg.shots[n];
		log('shot ' + (n + 1) + ' of ' + cfg.shots.length + ': seeking to tick ' + shot.preroll_tick);
		seekLook();
		mirv.exec('demo_gototick ' + shot.preroll_tick);
		go('seek');
	}

	function arm() {
		cp.enabled = false;
		cp.clear();
		pov = null;
		if (shot.pov) {
			var idx = controllerOf(shot.pov.steamid);
			if (idx === undefined) { failShot('pov-player', 'the player is not in the demo at tick ' + mirv.getDemoTick()); return; }
			pov = idx;
		} else {
			if (!cp.load(shot.shot)) { failShot('load', 'HLAE could not load ' + shot.shot); return; }
			if (!cp.save(shot.roundtrip)) log('could not save the round-trip copy');
		}
		cp.offset = mirv.getCurTime() - mirv.getDemoTime();
		cp.enabled = !shot.pov;
		panels(shot.look.hide_panels ? 0 : 1);
		alerts(shot.look.hide_alerts);
		applyOptions();
		doLook();
		fixFrameRate();
		mirv.exec('mirv_streams record name "' + shot.record_dir + '"');
		mirv.exec('mirv_streams record screen enabled 1');
		if (cfg.preset) mirv.exec('mirv_streams record screen settings ' + cfg.preset);
		if (cfg.image_format) mirv.exec('mirv_streams record format ' + cfg.image_format);
		mirv.exec('mirv_streams record fps ' + shotFps());
		mirv.exec('mirv_streams record startMovieWav ' + (shot.audio ? 1 : 0));
		startSent = false;
		endSent = false;
		maxDriftTicks = 0;
		dipSince = null;
		lastLogTick = -1e9;
		if (shot.pov && shot.pov.follow) {
			aim = null;
			held = null;
			bodyHandle = null;
			bodyOffset = null;
			bodyDead = false;
			bodyLost = false;
			mirv.exec('spec_autodirector 0');
			mirv.exec('cl_obs_interp_enable 0');
			mirv.exec('spec_mode 4');
			log('follow: roaming for entity ' + pov + ' at tick ' + mirv.getDemoTick());
			povTick = mirv.getDemoTick();
			go('roam');
			return;
		}
		if (shot.pov) {
			if (shot.pov.fov) { mirv.exec('mirv_fov ' + shot.pov.fov); fovSet = true; }
			mirv.exec('spec_autodirector 0');
			mirv.exec('cl_obs_interp_enable 0');
			mirv.exec('spec_mode 2');
			mirv.exec('spec_player ' + pov);
			log('POV: spectating entity ' + pov + ' at tick ' + mirv.getDemoTick());
			povTick = mirv.getDemoTick();
			go('acquire');
			return;
		}
		if (shot.roam) {
			mirv.exec('spec_autodirector 0');
			mirv.exec('cl_obs_interp_enable 0');
			mirv.exec('spec_mode 4');
			log('path: roaming from tick ' + mirv.getDemoTick() + ', offset ' + cp.offset.toFixed(6));
			povTick = mirv.getDemoTick();
			go('roam');
			return;
		}
		log('armed at tick ' + mirv.getDemoTick() + ', offset ' + cp.offset.toFixed(6));
		go('armed');
	}

	ev.clientFrameStageNotify.on(ID, function (e) {
		if (e.curStage !== 5 || e.isBefore) return;
		frames++;
		var waited = Date.now() - since;
		switch (state) {
		case 'start':
			if (frames < 30) return;
			log('playdemo ' + cfg.demo);
			mirv.exec('playdemo "' + cfg.demo + '"');
			go('wait_demo');
			return;
		case 'wait_demo':
			if (!mirv.isPlayingDemo() || mirv.getDemoTick() === undefined) {
				if (waited > 120000) failAll('demo', 'the demo did not start within 2 minutes');
				return;
			}
			log('demo playing');
			setup();
			nextShot();
			return;
		case 'seek':
			if (frames < 10) return;
			var tick = mirv.getDemoTick();
			if (tick !== undefined && tick >= shot.preroll_tick - 1 && tick < shot.start_tick) {
				if (mirv.isDemoPaused()) mirv.exec('demo_resume');
				arm();
				return;
			}
			// A seek back from the last shot can take a moment to land.
			if (tick !== undefined && tick >= shot.start_tick && waited > 10000) {
				failShot('seek', 'the demo is at tick ' + tick + ', past the first keyframe (' + shot.start_tick + ')');
				return;
			}
			if (waited > 60000) failShot('seek', 'the seek to tick ' + shot.preroll_tick + ' did not land');
			return;
		case 'acquire':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var on, seen = 'unread';
			try {
				on = onPlayer();
				var o = observer(), c = mirv.getEntityFromIndex(pov), pi = c ? pawnIndex(c) : undefined;
				seen = 'mode' + o.mode + '-target' + o.target + '-pawn' + pi + '-tick' + povTick + 'to' + mirv.getDemoTick();
			} catch (err) {}
			if (on !== undefined) {
				// Keeps the target through seeks (research §22.11).
				mirv.exec('spec_lock_to_current_player');
				log('POV: on the player after ' + frames + ' frames; armed at tick ' + mirv.getDemoTick());
				mark(shot.dir, 'pov-on-frames' + frames + '-tick' + povTick + 'to' + mirv.getDemoTick());
				go('armed');
				return;
			}
			var dt = mirv.getDemoTime();
			if (waited > POV.acquire_ms || dt !== undefined && dt >= shot.start_time - leadIn()) {
				// What the spectator was on when it gave up, for the report.
				mark(shot.dir, 'seen-' + seen + '-frames' + frames);
				failShot('pov-acquire', 'the spectator did not reach the player before the shot');
				return;
			}
			if (frames % 25 === 0) { mirv.exec('spec_mode 2'); mirv.exec('spec_player ' + pov); }
			return;
		case 'roam':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var mode = -1;
			try { mode = observer().mode; } catch (err) {}
			if (mode === 4) {
				log('roaming after ' + frames + ' frames; armed at tick ' + mirv.getDemoTick());
				mark(shot.dir, 'roam-frames' + frames + '-tick' + povTick + 'to' + mirv.getDemoTick());
				go('armed');
				return;
			}
			var rt = mirv.getDemoTime();
			if (waited > POV.acquire_ms || rt !== undefined && rt >= shot.start_time - leadIn()) {
				mark(shot.dir, 'seen-mode' + mode + '-frames' + frames);
				failShot(shot.pov ? 'follow-roam' : 'path-roam', 'the spectator did not start roaming before the shot');
				return;
			}
			if (frames % 25 === 0) mirv.exec('spec_mode 4');
			return;
		case 'armed':
		case 'recording':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			return;
		case 'next':
			// Give the last take a moment to close before seeking.
			if (waited < 1000) return;
			nextShot();
			return;
		case 'done':
			if (waited < 3000) return;
			detach();
			if (cfg.quit_after) { log('quitting'); mirv.exec('quit'); }
			return;
		}
	});

	ev.cViewRenderSetupView.on(ID, function (e) {
		if (state !== 'armed' && state !== 'recording') return undefined;
		var demoTime = mirv.getDemoTime();
		var demoTick = mirv.getDemoTick();
		if (demoTime === undefined || demoTick === undefined) return undefined;
		var t = e.curTime - cp.offset;
		var follow = pov !== null && shot.pov && shot.pov.follow;
		var fv = null;
		if (follow) {
			try { fv = followView(demoTime); } catch (err) { fv = null; }
		}
		if (state === 'armed') {
			// Keep campath time on the demo clock until recording starts.
			cp.offset = e.curTime - demoTime;
			if (demoTime >= shot.start_time - leadIn() && !startSent) {
				startSent = true;
				mirv.exec('mirv_streams record start');
			}
			return fv || undefined;
		}
		// A follow shot's receipt is the view it returns.
		var v = fv || e.currentView;
		var rot = AdvancedfxMathQuaternion.fromQREulerAngles(
			AdvancedfxMathQREulerAngles.fromQEulerAngles(
				new AdvancedfxMathQEulerAngles(v.rX, v.rY, v.rZ)));
		view.add(t, new AdvancedfxCampathValue(new AdvancedfxMathVector3(v.x, v.y, v.z), rot, v.fov, false));
		clock.add(t, new AdvancedfxCampathValue(
			new AdvancedfxMathVector3(demoTime, demoTick, e.curTime),
			new AdvancedfxMathQuaternion(1, 0, 0, 0), 90, false));
		progress();
		var drift = Math.abs(t - demoTime) * cfg.tick_rate;
		if (drift > maxDriftTicks) maxDriftTicks = drift;
		if (demoTick - lastLogTick >= cfg.tick_rate) {
			lastLogTick = demoTick;
			log('tick ' + demoTick + ' t ' + t.toFixed(4) + ' pos ' + v.x.toFixed(2) + ' ' + v.y.toFixed(2) + ' ' + v.z.toFixed(2) +
				' ang ' + v.rX.toFixed(2) + ' ' + v.rY.toFixed(2) + ' ' + v.rZ.toFixed(2) + ' fov ' + v.fov.toFixed(2) +
				' drift ' + drift.toFixed(3) + ' ticks');
		}
		// Frames after record end is sent may reach the death tick.
		if (pov !== null && !endSent) {
			var bad;
			try { bad = follow ? followCheck(fv) : povCheck(v, t); } catch (err) { bad = ['check', 'could not read the player']; }
			if (bad && bad[2]) mark(shot.dir, bad[2] + '-tick' + demoTick);
			if (bad) { failShot((follow ? 'follow-' : 'pov-') + bad[0], bad[1] + ' at tick ' + demoTick); return undefined; }
		}
		if (t >= shot.end_time && !endSent) {
			endSent = true;
			mirv.exec('mirv_streams record end');
		}
		return fv || undefined;
	});

	// A body the camera stays on is gone when CS2 removes its pawn.
	ev.removeEntity.on(ID, function (e) {
		if (bodyHandle !== null && e.handle === bodyHandle && bodyDead) bodyLost = true;
	});

	ev.recordStart.on(ID, function (e) {
		if (state !== 'armed') return;
		view = new AdvancedfxCampath();
		clock = new AdvancedfxCampath();
		log('recording to ' + e.takeFolder);
		go('recording');
	});

	ev.recordEnd.on(ID, function () {
		if (state !== 'recording') return;
		cp.enabled = false;
		unFov();
		pov = null;
		var ok = view.save(shot.receipt_view) && clock.save(shot.receipt_clock);
		log('shot ' + (n + 1) + ': recorded ' + view.size + ' frames; max clock drift ' + maxDriftTicks.toFixed(3) + ' ticks' +
			(ok ? '' : '; could not save the receipts'));
		// Written last: Sightline reads the receipts once this exists.
		mark(shot.dir, 'done');
		go('next');
	});

	log('render script loaded: ' + cfg.shots.length + ' shots');
})();
"#;

/// The project's custom names as the scripts take them: SteamID64 in
/// decimal to a name through `sightline_core::names` (render and Play in
/// CS2 alike).
pub fn script_names(
    names: &sightline_core::names::PlayerNames,
) -> std::collections::BTreeMap<String, String> {
    names
        .sanitized()
        .iter()
        .map(|(id, name)| (id.to_string(), name.to_owned()))
        .collect()
}

/// Keep only the names that may go inside a quoted console argument: a
/// SteamID64 and a name that is already sanitised, whatever built them.
pub(crate) fn keep_safe_names(names: &mut std::collections::BTreeMap<String, String>) {
    names.retain(|id, name| {
        id.parse::<u64>().is_ok()
            && sightline_core::names::sanitize(name).as_deref() == Some(name.as_str())
    });
}

/// The model attachment each [`sightline_core::BodyMount`] reads, by its
/// name in the scripts' JSON (`POV.body`, research §30).
pub(crate) fn body_attachments() -> std::collections::BTreeMap<String, &'static str> {
    sightline_core::BodyMount::ALL
        .iter()
        .map(|m| (format!("{m:?}"), m.attachment()))
        .collect()
}

/// The script for one batch.
pub fn render_script(cfg: &ScriptConfig) -> String {
    // A name goes inside a quoted console argument: only a SteamID64 and a
    // name that is already sanitised get through, whatever built `cfg`.
    let mut cfg = cfg.clone();
    keep_safe_names(&mut cfg.names);
    let json = serde_json::to_string_pretty(&cfg).expect("ScriptConfig serialises");
    let id = serde_json::to_string(SCRIPT_ID).expect("a string serialises");
    let panels = serde_json::to_string(&HIDDEN_PANELS).expect("strings serialise");
    let alerts = serde_json::to_string(&ALERT_PANELS).expect("strings serialise");
    let pov = serde_json::json!({
        "acquire_ms": POV_ACQUIRE_MS,
        "tolerance": POV_EYE_TOLERANCE,
        "dip_depth": POV_DIP_DEPTH,
        "dip_secs": POV_DIP_SECS,
        "follow_fov": FOLLOW_FOV,
        "max_pitch": sightline_core::pov::MAX_PITCH,
        "body": body_attachments(),
    })
    .to_string();
    TEMPLATE
        .replacen("__SIGHTLINE_ID__", &id, 1)
        .replacen("__SIGHTLINE_PANELS__", &panels, 1)
        .replacen("__SIGHTLINE_ALERTS__", &alerts, 1)
        .replacen("__SIGHTLINE_POV__", &pov, 1)
        // Last, so a shot or folder name holding a token stays as written.
        .replacen("__SIGHTLINE_CONFIG__", &json, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(n: u32, start: f64) -> ShotConfig {
        let dir = format!("C:\\r\\batch\\{n:02}-shot");
        ShotConfig {
            shot: format!("{dir}\\shot.campath.xml"),
            roundtrip: format!("{dir}\\roundtrip.campath.xml"),
            receipt_view: format!("{dir}\\receipt_view.campath.xml"),
            receipt_clock: format!("{dir}\\receipt_clock.campath.xml"),
            record_dir: format!("{dir}\\take"),
            dir,
            preroll_tick: (start * 64.0) as i64 - 128,
            start_tick: start * 64.0,
            start_time: start,
            end_time: start + 4.0,
            fps: 0.0,
            lead_in: 0.0,
            audio: false,
            pov: None,
            roam: false,
            look: ShotLook {
                hide_panels: true,
                ..ShotLook::default()
            },
        }
    }

    fn pov_shot(n: u32, start: f64) -> ShotConfig {
        ShotConfig {
            fps: 30.0,
            lead_in: LEAD_IN_FRAMES / 30.0,
            audio: true,
            pov: Some(PovConfig {
                steamid: "76561197960265733".into(),
                fov: Some(100.0),
                follow: None,
            }),
            ..shot(n, start)
        }
    }

    fn follow_shot(n: u32, start: f64) -> ShotConfig {
        let mut s = pov_shot(n, start);
        if let Some(p) = &mut s.pov {
            p.fov = None;
            p.follow = Some(sightline_core::FollowCamera::default());
        }
        s
    }

    fn cfg() -> ScriptConfig {
        ScriptConfig {
            dir: "C:\\r\\batch".into(),
            demo: "D:\\demos\\a b.dem".into(),
            tick_rate: 64.0,
            fps: 60.0,
            lead_in: LEAD_IN_FRAMES / 60.0,
            preset: Some("afxFfmpegYuv420p".into()),
            setup: Vec::new(),
            image_format: None,
            commands: vec!["cl_drawhud 0".into()],
            cvars: vec!["cl_drawhud".into()],
            options: vec![CvarSet {
                name: "r_show_build_info".into(),
                value: 0.0,
                what: "the build number".into(),
            }],
            quit_after: true,
            shots: vec![shot(1, 31.25), shot(2, 50.0)],
            names: Default::default(),
        }
    }

    #[test]
    fn embeds_config_as_json() {
        let js = render_script(&cfg());
        assert!(!js.contains("__SIGHTLINE_"));
        assert!(js.contains("var ID = \"sightline/render\";"));
        // Backslashes are escaped, so the paths survive as JS strings.
        assert!(js.contains(r#""demo": "D:\\demos\\a b.dem""#));
        assert!(js.contains(r#""preroll_tick": 1872"#));
        assert!(js.contains(r#""start_time": 31.25"#));
        assert!(js.contains(r#""preset": "afxFfmpegYuv420p""#));
        assert_eq!(js.matches(r#""record_dir": "#).count(), 2);
    }

    #[test]
    fn reports_frames_for_the_time_left() {
        let js = render_script(&cfg());
        // The file name matches what `RenderJob::recorded_frames` reads.
        assert!(js.contains(&format!(
            r"p.save(shot.dir + '\\{}');",
            crate::render::PROGRESS
        )));
        assert!(js.contains("p.add(view.size, "));
    }

    #[test]
    fn registers_and_removes_every_callback() {
        let js = render_script(&cfg());
        for ev in [
            "clientFrameStageNotify",
            "cViewRenderSetupView",
            "recordStart",
            "recordEnd",
            "removeEntity",
        ] {
            assert!(js.contains(&format!("ev.{ev}.on(ID")), "{ev} on");
            assert!(js.contains(&format!("ev.{ev}.off(ID)")), "{ev} off");
        }
    }

    #[test]
    fn hides_the_demo_panels_while_recording() {
        let js = render_script(&cfg());
        assert!(js.contains(r#"var HIDDEN_PANELS = ["HudDemoController","trueview_row"];"#));
        assert!(
            js.contains("'mirv_panorama panelStyle panelId=' + HIDDEN_PANELS[i] + ' opacity='")
        );
        // Hidden when a shot is armed, shown again when the batch ends or fails.
        assert!(js.contains("panels(shot.look.hide_panels ? 0 : 1);"));
        assert_eq!(js.matches("panels(1);").count(), 2);
    }

    #[test]
    fn hides_the_alerts_in_shots_that_ask() {
        let mut c = cfg();
        c.shots[0].look.hide_alerts = true;
        let js = render_script(&c);
        assert!(js.contains(r#"var ALERT_PANELS = ["HudBottomCenter"];"#));
        assert!(js.contains("'mirv_panorama panelStyle panelId=' + ALERT_PANELS[i] + ' opacity='"));
        // Per shot when armed; shown again when the batch ends or fails, and
        // only ever if the script hid them.
        assert!(js.contains("var alertsHidden = false;"));
        assert!(js.contains("if (hide === alertsHidden) return;"));
        assert!(js.contains("alerts(shot.look.hide_alerts);"));
        assert_eq!(js.matches("alerts(false);").count(), 2);
        assert!(js.contains(r#""hide_alerts": true"#));
        assert!(js.contains(r#""hide_alerts": false"#));
        assert!(!js.contains("__SIGHTLINE_ALERTS__"));
    }

    #[test]
    fn names_holding_a_token_stay_as_written() {
        let mut c = cfg();
        c.shots[0].shot = "__SIGHTLINE_ALERTS__ __SIGHTLINE_ID__".into();
        c.shots[0].dir = "__SIGHTLINE_PANELS__ __SIGHTLINE_POV__".into();
        let js = render_script(&c);
        assert!(js.contains(r#"var ALERT_PANELS = ["HudBottomCenter"];"#));
        assert!(js.contains("var ID = \"sightline/render\";"));
        assert!(js.contains("var HIDDEN_PANELS = ["));
        assert!(js.contains("var POV = {"));
        assert!(js.contains(r#""shot": "__SIGHTLINE_ALERTS__ __SIGHTLINE_ID__""#));
        assert!(js.contains(r#""dir": "__SIGHTLINE_PANELS__ __SIGHTLINE_POV__""#));
        assert!(!js.contains("__SIGHTLINE_CONFIG__"));
    }

    #[test]
    fn puts_cvars_back_before_quitting() {
        let js = render_script(&cfg());
        // Saved before the commands run, and restored on both ways out.
        let setup = js.find("function setup()").unwrap();
        let save = js[setup..].find("saveCvars();").unwrap();
        let run = js[setup..].find("mirv.exec(cfg.commands[i])").unwrap();
        assert!(save < run);
        assert_eq!(js.matches("restoreCvars();").count(), 2);
        let done = js.find("mark(cfg.dir, 'done');").unwrap();
        let restore = js[..done].rfind("restoreCvars();").unwrap();
        assert!(restore < done);
        // The last shot's HLAE commands are undone on both ways out too.
        let undo = js[..done].rfind("unLook();").unwrap();
        assert!(undo < restore);
    }

    #[test]
    fn sets_the_recording_options_and_puts_them_back() {
        let js = render_script(&cfg());
        assert!(js.contains(r#""name": "r_show_build_info""#));
        // Found by index (it may be hidden), saved with the other cvars, so
        // restoreCvars() puts it back on both ways out.
        assert!(js.contains("var idx = findCvar(o.name);"));
        assert!(js.contains(
            "if (!isSaved(o.name)) saved.push({ name: o.name, idx: idx, value: new AdvancedfxCVar(idx).value });"
        ));
        let setup = js.find("function setup()").unwrap();
        let save = setup + js[setup..].find("saveOptions();").unwrap();
        let run = setup + js[setup..].find("mirv.exec(cfg.commands[i])").unwrap();
        let base = setup + js[setup..].find("baseOptions();").unwrap();
        assert!(
            save < run && run < base,
            "saved first, the base noted after the commands"
        );
        // Set when each shot is armed (the shot's value, else the base), so
        // the options win over the commands and no shot keeps another's.
        let arm = js.find("function arm()").unwrap();
        let armed = arm + js[arm..].find("go('armed');").unwrap();
        let set = arm + js[arm..].find("applyOptions();").unwrap();
        assert!(set < armed);
        // Set the way HLAE sets cvars, never as a console command; a bool
        // takes only 0 or 1.
        assert!(!js.contains("mirv.exec(o.name"));
        assert!(js.contains("if (t === 0) return v === 0 ? false : v === 1 ? true : undefined;"));
        assert!(js.contains("mark(cfg.dir, 'note-cvar-' + o.name);"));
    }

    #[test]
    fn the_demo_panels_can_stay() {
        let mut c = cfg();
        for s in &mut c.shots {
            s.look.hide_panels = false;
        }
        let js = render_script(&c);
        assert!(js.contains(r#""hide_panels": false"#));
        assert!(js.contains(
            "function panels(opacity) {
\t\tif (!anyPanels) return;"
        ));
    }

    #[test]
    fn runs_each_shots_commands_and_undoes_them() {
        let mut c = cfg();
        c.shots[0].look.commands = vec!["mirv_viewmodel enabled 1".into()];
        c.shots[0].look.undo = vec!["mirv_viewmodel enabled 0".into()];
        c.shots[0].look.seek_commands = vec!["mirv_noflash 1".into()];
        c.shots[0].look.seek_undo = vec!["mirv_noflash 0".into()];
        c.shots[1].look.replace_names = true;
        let js = render_script(&c);
        assert!(js.contains(r#""mirv_viewmodel enabled 1""#));
        assert!(js.contains(r#""mirv_noflash 1""#));
        assert!(js.contains(r#""replace_names": true"#));
        // Seek commands: the previous shot's undone, this shot's run, then
        // the seek; undone too when the batch ends or fails.
        let next = js.find("function nextShot()").unwrap();
        let seek = next + js[next..].find("seekLook();").unwrap();
        let goto = next + js[next..].find("demo_gototick").unwrap();
        assert!(seek < goto);
        let sl = js.find("function seekLook()").unwrap();
        let un = sl + js[sl..].find("unSeekLook();").unwrap();
        let run = sl + js[sl..].find("mirv.exec(l.seek_commands[i])").unwrap();
        assert!(un < run);
        assert_eq!(js.matches("unSeekLook();").count(), 3);
        // The previous shot's undo runs before this shot's commands.
        let look = js.find("function doLook()").unwrap();
        let un = look + js[look..].find("unLook();").unwrap();
        let run = look + js[look..].find("mirv.exec(l.commands[i])").unwrap();
        assert!(un < run);
        assert!(js.contains("for (var i = undo.length - 1; i >= 0; i--) mirv.exec(undo[i]);"));
        // Names: SteamID players only, each removed afterwards.
        assert!(js.contains("undo.push('mirv_replace_name byXuid remove x' + key);"));
        // Applied after the cvars when a shot is armed.
        let arm = js.find("function arm()").unwrap();
        let set = arm + js[arm..].find("applyOptions();").unwrap();
        let cmds = arm + js[arm..].find("doLook();").unwrap();
        assert!(set < cmds);
    }

    #[test]
    fn custom_names_reach_the_script_only_when_safe() {
        let mut c = cfg();
        c.names
            .insert("76561197960265733".into(), "Entry fragger".into());
        // Neither can get into the console command: not sanitised, not an id.
        c.names
            .insert("76561197960265734".into(), "x\"; quit; \"".into());
        c.names.insert("not-an-id".into(), "Bad key".into());
        let js = render_script(&c);
        assert!(js.contains(r#""76561197960265733": "Entry fragger""#));
        assert!(!js.contains("quit;"));
        assert!(!js.contains("Bad key"));
        // Applied every shot when there are any, Replace names or not, and
        // "Player k" only for the rest with Replace names on.
        assert!(js.contains(
            "if (l.replace_names || Object.keys(cfg.names).length > 0) names(l.replace_names);"
        ));
        assert!(js.contains("if (!replace) continue;"));
        assert!(
            js.contains("mirv.exec('mirv_replace_name byXuid add x' + key + ' \"' + name + '\"');")
        );
    }

    #[test]
    fn starts_recording_before_the_first_key() {
        let js = render_script(&cfg());
        assert!(js.contains("demoTime >= shot.start_time - leadIn()"));
        assert!(js.contains("t >= shot.end_time"));
    }

    #[test]
    fn fixes_the_frame_time_from_arming_on() {
        let js = render_script(&cfg());
        assert!(js.contains("var FRAMERATE = 'host_framerate';"));
        // Saved at setup (so it is put back), set to the record fps when armed.
        let setup = js.find("function setup()").unwrap();
        assert!(js[setup..].contains("saveFrameRate();"));
        assert!(js.contains("new AdvancedfxCVar(frameRateIdx).value = shotFps();"));
        let arm = js.find("function arm()").unwrap();
        let fix = arm + js[arm..].find("fixFrameRate();").unwrap();
        let armed = arm + js[arm..].find("go('armed');").unwrap();
        assert!(fix < armed);
        // Never a console command: it is set the way HLAE sets it.
        assert!(!js.contains("mirv.exec('host_framerate"));
    }

    #[test]
    fn each_shot_has_its_own_frame_rate_and_audio() {
        let mut c = cfg();
        c.shots[1] = pov_shot(2, 50.0);
        let js = render_script(&c);
        assert!(js.contains(r#""fps": 30.0"#));
        assert!(js.contains(r#""audio": true"#));
        assert!(js.contains("return shot && shot.fps > 0 ? shot.fps : cfg.fps;"));
        assert!(js.contains("mirv.exec('mirv_streams record fps ' + shotFps());"));
        let arm = js.find("function arm()").unwrap();
        let wav = arm
            + js[arm..]
                .find("'mirv_streams record startMovieWav ' + (shot.audio ? 1 : 0)")
                .unwrap();
        let start = js.find("mirv.exec('mirv_streams record start');").unwrap();
        assert!(wav < start);
        // HLAE's default again on both ways out.
        assert_eq!(
            js.matches("mirv.exec('mirv_streams record startMovieWav 1');")
                .count(),
            2
        );
    }

    #[test]
    fn locks_a_pov_shot_to_its_player() {
        let mut c = cfg();
        c.shots = vec![pov_shot(1, 31.25)];
        let js = render_script(&c);
        assert!(js.contains(r#""steamid": "76561197960265733""#));
        assert!(js.contains(
            r#"var POV = {"acquire_ms":60000,"body":{"Back":"c4","Head":"clip_limit"},"dip_depth":4.0,"dip_secs":0.25,"follow_fov":90.0,"max_pitch":89.0,"tolerance":1.0};"#
        ));
        // A plain POV shot has no follow camera in its config.
        assert!(!js.contains(r#""follow""#));
        // Found by SteamID64 at run time; spec_lock_to_accountid doesn't
        // move a demo spectator (research §22.11).
        assert!(js.contains("var want = BigInt(steamid);"));
        assert!(!js.contains("spec_lock_to_accountid"));
        let arm = js.find("function arm()").unwrap();
        let order = [
            "mirv.exec('spec_autodirector 0');",
            "mirv.exec('cl_obs_interp_enable 0');",
            "mirv.exec('spec_mode 2');",
            "mirv.exec('spec_player ' + pov);",
            "go('acquire');",
        ];
        let mut at = arm;
        for o in order {
            at += js[at..].find(o).unwrap_or_else(|| panic!("{o}"));
        }
        // Locked once the spectator is in the player's eyes, then armed.
        let acq = js.find("case 'acquire':").unwrap();
        let lock = acq + js[acq..].find("spec_lock_to_current_player").unwrap();
        let armed = acq + js[acq..].find("go('armed');").unwrap();
        assert!(lock < armed);
        assert!(js.contains("failShot('pov-acquire'"));
        // No campath for a POV shot.
        assert!(js.contains("cp.enabled = !shot.pov;"));
    }

    #[test]
    fn checks_every_pov_frame() {
        let js = render_script(&cfg());
        for f in [
            "return ['mode',",
            "return ['target', 'the spectator moved to another player'];",
            "return ['dead',",
            "return eyesCheck(p.getRenderEyeOrigin(), v, t);",
            "if (d <= POV.tolerance) { dipSince = null; return null; }",
            "if (side <= POV.tolerance && down > 0 && down <= POV.dip_depth && t - dipSince <= POV.dip_secs) return null;",
            "return ['view',",
        ] {
            assert!(js.contains(f), "{f}");
        }
        assert!(js.contains("failShot((follow ? 'follow-' : 'pov-') + bad[0]"));
        // Not after record end is sent: those frames may reach the death tick.
        assert!(js.contains("if (pov !== null && !endSent) {"));
        // Each shot starts with no dip under way.
        let arm = js.find("function arm()").unwrap();
        assert!(js[arm..].contains("dipSince = null;"));
    }

    #[test]
    fn a_failed_shot_says_how_far_off_the_view_was_and_keeps_its_receipts() {
        let js = render_script(&cfg());
        let from = js.find("function failShot(").unwrap();
        let fail = &js[from..from + js[from..].find("\n\t}").unwrap()];
        let at = |s: &str| fail.find(s).unwrap_or_else(|| panic!("{s}"));
        // The failure marker last: Sightline reads the folder once it is there.
        let save =
            "try { view.save(shot.receipt_view); clock.save(shot.receipt_clock); } catch (err) {}";
        assert!(at(save) < at("mark(shot.dir, 'failed-' + code);"));
        let detail = js
            .find("mark(shot.dir, bad[2] + '-tick' + demoTick);")
            .unwrap();
        assert!(detail < js.find("failShot((follow ?").unwrap());
    }

    /// The script's own `eyesCheck` on measured frames (research §22.15).
    /// `cargo test -p sightline-hlae -- --ignored eyes_check`
    #[test]
    #[ignore = "runs the script's function in Node.js"]
    fn eyes_check_allows_landings_and_nothing_else() {
        let js = render_script(&cfg());
        let from = js.find("\tfunction eyesCheck(").unwrap();
        let function = &js[from..from + js[from..].find("\n\t}\n").unwrap() + 3];
        let from = js.find("\tvar POV = ").unwrap();
        let pov = js[from..].lines().next().unwrap();
        let program = format!(
            r#"{pov}
var dipSince = null;
{function}
// The first frame that fails, or -1. Each frame: how far the view is under
// the eyes and beside them, in units.
function run(fps, frames) {{
	dipSince = null;
	for (var i = 0; i < frames.length; i++) {{
		var f = frames[i];
		if (eyesCheck([10, 20, 160], {{ x: 10 + f[1], y: 20, z: 160 - f[0] }}, 100 + i / fps)) return i;
	}}
	return -1;
}}
function down(a) {{ return a.map(function (d) {{ return [d, 0]; }}); }}
function many(n, f) {{ return Array.from({{ length: n }}, function (_, i) {{ return f(i); }}); }}
// Measured at 60 fps, the same after every fall from 256 to 581 u/s.
var dip = [0, 0.06, 0.44, 1.50, 2.55, 2.94, 3.00, 2.94, 2.56, 1.50, 0.44, 0.06, 0];
var slow = many(150, function (i) {{ var k = i / 150 * 12, a = Math.floor(k); return dip[a] + (dip[a + 1] - dip[a]) * (k - a); }});
// Measured on the first frames after a death: under and beside the eyes.
var death = [[10.53, 19.6], [10.68, 22.5], [12.45, 24.0]];
var out = {{
	landing: run(60, down(dip)),
	twice: run(60, down(dip.concat(dip))),
	starts_in_a_dip: run(60, down(dip.slice(5))),
	at_720_fps: run(720, down(slow)),
	at_24_fps: run(24, down([0, 1.5, 3, 1.5, 0])),
	on_the_eyes: run(60, down(many(300, function () {{ return 0; }}))),
	stays_down: run(60, down(many(300, function () {{ return 3; }}))),
	too_deep: run(60, down([0, 2, 4.5])),
	sinks: run(60, down(many(60, function (i) {{ return i * 0.1; }}))),
	upwards: run(60, down([0, -0.9, -1.1])),
	beside: run(60, [[0, 0], [0, 1.1]]),
	beside_in_a_dip: run(60, [[0, 0], [2.5, 0.5], [3, 1.2]]),
	death: run(60, death),
	broken: run(60, [[NaN, 0]])
}};
console.log(JSON.stringify(out));"#
        );
        let run = std::process::Command::new("node")
            .args(["-e", &program])
            .output()
            .expect("Node.js runs");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let out: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        let first = |name: &str| out[name].as_i64().unwrap_or_else(|| panic!("{name}"));
        for fine in [
            "landing",
            "twice",
            "starts_in_a_dip",
            "at_720_fps",
            "at_24_fps",
            "on_the_eyes",
        ] {
            assert_eq!(first(fine), -1, "{fine}");
        }
        // 3 units down for good: allowed for 0.25 s, 15 frames after the first.
        assert_eq!(first("stays_down"), 16);
        assert_eq!(first("too_deep"), 2);
        // Over 1 unit from frame 11 on.
        assert_eq!(first("sinks"), 27);
        assert_eq!(first("upwards"), 2);
        assert_eq!(first("beside"), 1);
        assert_eq!(first("beside_in_a_dip"), 2);
        assert_eq!(first("death"), 0);
        assert_eq!(first("broken"), 0);
    }

    #[test]
    fn puts_the_fov_back_after_a_pov_shot() {
        let js = render_script(&cfg());
        assert!(js.contains("mirv.exec('mirv_fov ' + shot.pov.fov); fovSet = true;"));
        assert!(js.contains("mirv.exec('mirv_fov default');"));
        // After a take, a failed shot and a failed batch.
        assert_eq!(js.matches("unFov();").count(), 3);
    }

    #[test]
    fn a_roaming_path_waits_for_the_spectator_without_a_player() {
        let mut c = cfg();
        c.shots = vec![shot(1, 31.25)];
        assert!(!render_script(&c).contains(r#""roam":"#), "other paths");
        c.shots[0].roam = true;
        let js = render_script(&c);
        assert!(js.contains(r#""roam": true"#));
        // After the campath is loaded and the POV branches, before the plain
        // path's way out.
        let mut at = js.find("function arm()").unwrap();
        for o in [
            "if (!cp.load(shot.shot))",
            "cp.enabled = !shot.pov;",
            "if (shot.pov) {",
            "if (shot.roam) {",
            "mirv.exec('spec_autodirector 0');",
            "mirv.exec('cl_obs_interp_enable 0');",
            "mirv.exec('spec_mode 4');",
            "go('roam');",
            "return;",
            "go('armed');",
        ] {
            at += js[at..].find(o).unwrap_or_else(|| panic!("{o}"));
        }
        // The wait looks at the observer mode only, not at a player.
        let roam = js.find("case 'roam':").unwrap();
        let end = roam + js[roam..].find("case 'armed':").unwrap();
        assert!(!js[roam..end].contains("shot.pov."));
        assert!(!js[roam..end].contains("onPlayer"));
    }

    #[test]
    fn a_follow_shot_roams_and_places_the_camera() {
        let mut c = cfg();
        c.shots = vec![follow_shot(1, 31.25)];
        let js = render_script(&c);
        assert!(js.contains(r#""follow": {"#));
        assert!(js.contains(r#""back": 45.0"#));
        assert!(js.contains(r#""look": "Aim""#));
        assert!(js.contains(r#""follow_pitch": 1.0"#));
        // Roaming, not in-eye, and no mirv_fov: the FOV comes with the view.
        let arm = js.find("function arm()").unwrap();
        let order = [
            "if (shot.pov && shot.pov.follow) {",
            "mirv.exec('spec_autodirector 0');",
            "mirv.exec('cl_obs_interp_enable 0');",
            "mirv.exec('spec_mode 4');",
            "go('roam');",
            "if (shot.pov.fov) { mirv.exec('mirv_fov '",
        ];
        let mut at = arm;
        for o in order {
            at += js[at..].find(o).unwrap_or_else(|| panic!("{o}"));
        }
        let roam = js.find("case 'roam':").unwrap();
        let armed = roam + js[roam..].find("go('armed');").unwrap();
        let wait = roam + js[roam..].find("if (mode === 4) {").unwrap();
        assert!(wait < armed);
        assert!(js.contains("failShot(shot.pov ? 'follow-roam' : 'path-roam'"));
        assert!(js[roam..].contains("if (frames % 25 === 0) mirv.exec('spec_mode 4');"));
        // The same sums as sightline_core::FollowCamera::place and AimSmoother.
        for f in [
            "var x = eye[0] - co * f.back + s * f.right;",
            "var y = eye[1] - s * f.back - co * f.right;",
            "var z = eye[2] + f.up;",
            "var rX = aim[0] * f.follow_pitch, rY = aim[1];",
            "if (f.look === 'Player') {",
            "if (flat > 1) rY = Math.atan2(dy, dx) * 180 / Math.PI;",
            "rX = Math.sqrt(flat * flat + dz * dz) > 1 ? -Math.atan2(dz, flat) * 180 / Math.PI : aim[0];",
            "rX = Math.max(-POV.max_pitch, Math.min(POV.max_pitch, rX + f.tilt));",
            "return [x, y, z, rX, wrap(rY - f.turn), f.roll];",
            "var v = followPose(f, eye, aim);",
            "rX: v[3], rY: v[4], rZ: v[5]",
            "var a = f.smoothing > 0 ? 1 - Math.exp(-1 / shotFps() / f.smoothing) : 1;",
            "aim = [aim[0] + a * (ang[0] - aim[0]), wrap(aim[1] + a * wrap(ang[1] - aim[1]))];",
            "if (aim === null || demoTime < shot.start_time) {",
            "fov: shot.pov.fov || POV.follow_fov",
        ] {
            assert!(js.contains(f), "{f}");
        }
        // Returned while armed and recording; the receipt is what was returned.
        assert_eq!(js.matches("return fv || undefined;").count(), 2);
        assert!(js.contains("var v = fv || e.currentView;"));
        // Held once the player is dead; checked every recorded frame.
        assert!(js.contains("if (!p || p.getHealth() <= 0) return held;"));
        assert!(js.contains("bad = follow ? followCheck(fv) : povCheck(v, t);"));
        assert!(js.contains("failShot((follow ? 'follow-' : 'pov-') + bad[0]"));
    }

    #[test]
    fn a_follow_shot_can_stay_on_the_body() {
        let mut shot = follow_shot(1, 31.25);
        if let Some(pov) = &mut shot.pov {
            pov.follow = Some(sightline_core::FollowCamera {
                body: Some(sightline_core::BodyMount::Back),
                ..Default::default()
            });
        }
        let mut c = cfg();
        c.shots = vec![shot];
        let js = render_script(&c);
        // The mount and the attachment names come from core.
        assert!(js.contains(r#""body": "Back""#));
        assert!(js.contains(r#""body":{"Back":"c4","Head":"clip_limit"}"#));
        // Alive: the pawn's handle and the eye's offset from the mount are kept.
        let follow = js.find("function followView(demoTime) {").unwrap();
        let tail = &js[follow..];
        let order = [
            "if (f.body && !bodyDead && p && p.getHealth() <= 0 && bodyHandle !== null) bodyDead = true;",
            "if (f.body && bodyDead) {",
            "var b = bodyView(f);",
            "var bv = followPose(f, b, aim);",
            "if (!p || p.getHealth() <= 0) return held;",
            "bodyHandle = c.getPlayerPawnHandle();",
            "bodyOffset = at ? [eye[0] - at[0], eye[1] - at[1], eye[2] - at[2]] : null;",
        ];
        let mut at = 0;
        for o in order {
            at += tail[at..].find(o).unwrap_or_else(|| panic!("{o}"));
        }
        // Dead: the pawn by the kept handle, never the controller again.
        for f in [
            "var p = mirv.getEntityFromIndex(mirv.getHandleEntryIndex(bodyHandle));",
            "var m = p && p.isPlayerPawn() ? mountPoint(p, f) : null;",
            "return [m[0] + o[0], m[1] + o[1], m[2] + o[2]];",
            "var a = p.getAttachment(POV.body[f.body]);",
            "if (bodyLost) return ['body', 'the body was lost'];",
            "if (bodyHandle !== null && e.handle === bodyHandle && bodyDead) bodyLost = true;",
        ] {
            assert!(js.contains(f), "{f}");
        }
        // Reset for every follow shot.
        let arm = js.find("function arm()").unwrap();
        assert!(js[arm..].contains("bodyHandle = null;"));
        assert!(js[arm..].contains("bodyLost = false;"));
    }

    #[test]
    fn follow_camera_sums_match_core() {
        // The script's followPose, done in Rust, against sightline_core's
        // FollowCamera::view, for every framing and a turned, tilted,
        // rolled, half-level camera.
        use sightline_core::pov::{FRAMINGS, MAX_PITCH};
        use sightline_core::{FollowCamera, FollowLook};
        let wrap = |d: f64| ((d + 180.0) % 360.0 + 360.0) % 360.0 - 180.0;
        let script_pose = |f: &FollowCamera, eye: [f64; 3], aim: (f64, f64)| {
            let (s, co) = aim.1.to_radians().sin_cos();
            let x = eye[0] - co * f.back + s * f.right;
            let y = eye[1] - s * f.back - co * f.right;
            let z = eye[2] + f.up;
            let (mut rx, mut ry) = (aim.0 * f.follow_pitch, aim.1);
            if f.look == FollowLook::Player {
                let (dx, dy, dz) = (eye[0] - x, eye[1] - y, eye[2] - z);
                let flat = (dx * dx + dy * dy).sqrt();
                if flat > 1.0 {
                    ry = dy.atan2(dx) * 180.0 / std::f64::consts::PI;
                }
                rx = if (flat * flat + dz * dz).sqrt() > 1.0 {
                    -dz.atan2(flat) * 180.0 / std::f64::consts::PI
                } else {
                    aim.0
                };
            }
            rx = (-MAX_PITCH).max(MAX_PITCH.min(rx + f.tilt));
            [x, y, z, rx, wrap(ry - f.turn), f.roll]
        };
        let mut cams: Vec<FollowCamera> = FRAMINGS.iter().map(|(_, _, f)| *f).collect();
        cams.push(FollowCamera {
            turn: 135.0,
            tilt: -20.0,
            roll: 7.0,
            follow_pitch: 0.5,
            ..FollowCamera::default()
        });
        cams.push(FollowCamera {
            back: 60.0,
            right: -30.0,
            up: 40.0,
            look: FollowLook::Player,
            turn: -15.0,
            tilt: 5.0,
            ..FollowCamera::default()
        });
        let eye = [100.0, -50.0, 64.0];
        for f in &cams {
            for aim in [
                (0.0f64, 0.0f64),
                (12.0, 37.0),
                (-30.0, 90.0),
                (45.0, -135.0),
                (5.0, 179.0),
            ] {
                let script = script_pose(f, eye, aim);
                let v = f.view(eye, aim);
                let core = [v.pos[0], v.pos[1], v.pos[2], v.pitch, v.yaw, v.roll];
                for i in 0..6 {
                    // Yaw may land either side of the seam.
                    let d = if i == 4 {
                        wrap(script[i] - core[i])
                    } else {
                        script[i] - core[i]
                    };
                    assert!(d.abs() < 1e-9, "{f:?} {aim:?}: {script:?} {core:?}");
                }
            }
        }
        let f = FollowCamera::default();
        let mut core = sightline_core::AimSmoother::default();
        let dt = 1.0 / 30.0;
        let mut aim = core.step(5.0, 170.0, dt, f.smoothing);
        for (p, y) in [(6.0, -170.0), (8.0, -160.0), (2.0, 175.0)] {
            let a = 1.0 - (-dt / f.smoothing).exp();
            let script = (aim.0 + a * (p - aim.0), wrap(aim.1 + a * wrap(y - aim.1)));
            aim = core.step(p, y, dt, f.smoothing);
            assert!((script.0 - aim.0).abs() < 1e-9 && (script.1 - aim.1).abs() < 1e-9);
        }
    }

    #[test]
    fn old_shot_configs_still_read() {
        let old = r#"{"dir":"d","shot":"s","roundtrip":"r","receipt_view":"v","receipt_clock":"c",
            "record_dir":"t","preroll_tick":0,"start_tick":64.0,"start_time":1.0,"end_time":2.0}"#;
        let s: ShotConfig = serde_json::from_str(old).unwrap();
        assert_eq!((s.fps, s.audio, s.roam, s.pov), (0.0, false, false, None));
    }
}
