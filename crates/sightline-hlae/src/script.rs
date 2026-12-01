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
//! - `done.campath.xml`: an empty campath written after the receipts, so
//!   Sightline never reads a half-written receipt.
//! - `failed-<why>.campath.xml`: why the shot was skipped.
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
//! `panorama/layout/hud/hud.xml` L59. Opacity goes back to 1 when the batch
//! ends or fails (research §12).
//!
//! **X-ray.** `spec_show_xray 0` hides player outlines through walls
//! (research §13). It is a saved cvar, so it is put back with the others.
//!
//! **Recording options.** The HUD, the build number, names over players
//! and the FPS/ping readouts are cvars ([`ScriptConfig::options`], research
//! §16-17). The script finds each by index like `host_framerate` (so a
//! hidden cvar is found too), saves it with the others, sets it through
//! `AdvancedfxCVar` after the commands (so the options win) and again
//! whenever a shot is armed, and puts it back when the batch ends or fails.
//! A bool cvar takes `false`/`true` for 0/1, a number cvar the number
//! (`cvar.d.ts` type mappings). One it can't find or set is left alone, with
//! a warning and a `note-cvar-<name>` marker.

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
    /// `mirv_streams record format <tga|bmp>`, sent only for an image
    /// sequence (research §15).
    #[serde(default)]
    pub image_format: Option<String>,
    /// Console commands run once, before the first shot (configs, then the
    /// Commands box), already checked by `crate::cfg`.
    pub commands: Vec<String>,
    /// First words of the commands (and `spec_show_xray`), saved before
    /// any command runs and put back at the end.
    pub cvars: Vec<String>,
    /// Run `spec_show_xray 0` after the commands.
    pub hide_xray: bool,
    /// Hide [`HIDDEN_PANELS`] while shots are armed and recording.
    #[serde(default = "yes")]
    pub hide_panels: bool,
    /// Cvars the recording options set (see the module docs).
    #[serde(default)]
    pub options: Vec<CvarSet>,
    pub quit_after: bool,
    /// In the order they are recorded (by first key).
    pub shots: Vec<ShotConfig>,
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
}

fn yes() -> bool {
    true
}

/// A cvar a recording option sets for the length of a batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CvarSet {
    pub name: String,
    /// 0 or 1 for a bool cvar; any whole number for a number cvar.
    pub value: i32,
    /// What it shows, for the report ("the build number").
    pub what: String,
}

/// Name every callback is registered under, so a second load replaces
/// the first.
pub const SCRIPT_ID: &str = "sightline/render";

/// Panorama panels hidden while recording (see the module docs).
pub const HIDDEN_PANELS: [&str; 2] = ["HudDemoController", "trueview_row"];

/// The X-ray cvar (research §13).
pub const XRAY_CVAR: &str = "spec_show_xray";

/// Frames of lead-in before the first key (see the module docs).
pub const LEAD_IN_FRAMES: f64 = 3.0;

const TEMPLATE: &str = r#"// Generated by Sightline. Records camera paths through HLAE and saves
// receipts of what the game rendered. Safe to load twice: every callback is
// registered under one name and replaced.
(function () {
	'use strict';
	var cfg = __SIGHTLINE_CONFIG__;
	var ID = __SIGHTLINE_ID__;
	var HIDDEN_PANELS = __SIGHTLINE_PANELS__;
	var XRAY = __SIGHTLINE_XRAY__;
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

	function log(m) { mirv.message('[sightline] ' + m + '\n'); }

	function go(s) { state = s; since = Date.now(); frames = 0; }

	function mark(dir, name) { new AdvancedfxCampath().save(dir + '\\' + name + '.campath.xml'); }

	// CS2's demo playback panels would otherwise be in the video.
	function panels(opacity) {
		if (!cfg.hide_panels) return;
		for (var i = 0; i < HIDDEN_PANELS.length; i++)
			mirv.exec('mirv_panorama panelStyle panelId=' + HIDDEN_PANELS[i] + ' opacity=' + opacity);
	}

	function detach() {
		ev.clientFrameStageNotify.off(ID);
		ev.cViewRenderSetupView.off(ID);
		ev.recordStart.off(ID);
		ev.recordEnd.off(ID);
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

	function xray() {
		if (cfg.hide_xray && isSaved(XRAY)) mirv.exec(XRAY + ' 0');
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
			new AdvancedfxCVar(frameRateIdx).value = cfg.fps;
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

	// The recording options: saved with the other cvars, so they are put back.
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
			options.push({ name: o.name, idx: idx, value: v });
		}
	}

	function applyOptions() {
		for (var i = 0; i < options.length; i++) {
			try {
				new AdvancedfxCVar(options[i].idx).value = options[i].value;
			} catch (e) {
				mirv.warning('[sightline] could not set ' + options[i].name + '\n');
			}
		}
	}

	function setup() {
		saveCvars();
		saveFrameRate();
		saveOptions();
		for (var i = 0; i < cfg.commands.length; i++) mirv.exec(cfg.commands[i]);
		log('ran ' + cfg.commands.length + ' commands');
		if (cfg.hide_xray && !isSaved(XRAY)) {
			mirv.warning('[sightline] could not look up ' + XRAY + '; X-ray left as it is\n');
			mark(cfg.dir, 'note-xray');
		}
		xray();
		applyOptions();
	}

	// The whole batch stops (the demo didn't play).
	function failAll(code, m) {
		mirv.warning('[sightline] render failed: ' + m + '\n');
		var wasRecording = state === 'recording';
		go('failed');
		if (wasRecording) mirv.exec('mirv_streams record end');
		cp.enabled = false;
		panels(1);
		restoreCvars();
		mark(cfg.dir, 'failed-' + code);
		detach();
	}

	// One shot is skipped; the batch goes on.
	function failShot(code, m) {
		mirv.warning('[sightline] shot ' + (n + 1) + ' failed: ' + m + '\n');
		var wasRecording = state === 'recording';
		go('next');
		if (wasRecording) mirv.exec('mirv_streams record end');
		cp.enabled = false;
		mark(shot.dir, 'failed-' + code);
	}

	function nextShot() {
		cp.enabled = false;
		n++;
		if (n >= cfg.shots.length) {
			panels(1);
			restoreCvars();
			// Written last: Sightline reads the shots once this exists.
			mark(cfg.dir, 'done');
			log('batch done');
			go('done');
			return;
		}
		shot = cfg.shots[n];
		log('shot ' + (n + 1) + ' of ' + cfg.shots.length + ': seeking to tick ' + shot.preroll_tick);
		mirv.exec('demo_gototick ' + shot.preroll_tick);
		go('seek');
	}

	function arm() {
		cp.enabled = false;
		cp.clear();
		if (!cp.load(shot.shot)) { failShot('load', 'HLAE could not load ' + shot.shot); return; }
		if (!cp.save(shot.roundtrip)) log('could not save the round-trip copy');
		cp.offset = mirv.getCurTime() - mirv.getDemoTime();
		cp.enabled = true;
		panels(0);
		xray();
		applyOptions();
		fixFrameRate();
		mirv.exec('mirv_streams record name "' + shot.record_dir + '"');
		mirv.exec('mirv_streams record screen enabled 1');
		if (cfg.preset) mirv.exec('mirv_streams record screen settings ' + cfg.preset);
		if (cfg.image_format) mirv.exec('mirv_streams record format ' + cfg.image_format);
		mirv.exec('mirv_streams record fps ' + cfg.fps);
		startSent = false;
		endSent = false;
		maxDriftTicks = 0;
		lastLogTick = -1e9;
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
		if (state === 'armed') {
			// Keep campath time on the demo clock until recording starts.
			cp.offset = e.curTime - demoTime;
			if (demoTime >= shot.start_time - cfg.lead_in && !startSent) {
				startSent = true;
				mirv.exec('mirv_streams record start');
			}
			return undefined;
		}
		var v = e.currentView;
		var rot = AdvancedfxMathQuaternion.fromQREulerAngles(
			AdvancedfxMathQREulerAngles.fromQEulerAngles(
				new AdvancedfxMathQEulerAngles(v.rX, v.rY, v.rZ)));
		view.add(t, new AdvancedfxCampathValue(new AdvancedfxMathVector3(v.x, v.y, v.z), rot, v.fov, false));
		clock.add(t, new AdvancedfxCampathValue(
			new AdvancedfxMathVector3(demoTime, demoTick, e.curTime),
			new AdvancedfxMathQuaternion(1, 0, 0, 0), 90, false));
		var drift = Math.abs(t - demoTime) * cfg.tick_rate;
		if (drift > maxDriftTicks) maxDriftTicks = drift;
		if (demoTick - lastLogTick >= cfg.tick_rate) {
			lastLogTick = demoTick;
			log('tick ' + demoTick + ' t ' + t.toFixed(4) + ' pos ' + v.x.toFixed(2) + ' ' + v.y.toFixed(2) + ' ' + v.z.toFixed(2) +
				' ang ' + v.rX.toFixed(2) + ' ' + v.rY.toFixed(2) + ' ' + v.rZ.toFixed(2) + ' fov ' + v.fov.toFixed(2) +
				' drift ' + drift.toFixed(3) + ' ticks');
		}
		if (t >= shot.end_time && !endSent) {
			endSent = true;
			mirv.exec('mirv_streams record end');
		}
		return undefined;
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

/// The script for one batch.
pub fn render_script(cfg: &ScriptConfig) -> String {
    let json = serde_json::to_string_pretty(cfg).expect("ScriptConfig serialises");
    let id = serde_json::to_string(SCRIPT_ID).expect("a string serialises");
    let panels = serde_json::to_string(&HIDDEN_PANELS).expect("strings serialise");
    let xray = serde_json::to_string(XRAY_CVAR).expect("a string serialises");
    TEMPLATE
        .replacen("__SIGHTLINE_CONFIG__", &json, 1)
        .replacen("__SIGHTLINE_ID__", &id, 1)
        .replacen("__SIGHTLINE_PANELS__", &panels, 1)
        .replacen("__SIGHTLINE_XRAY__", &xray, 1)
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
        }
    }

    fn cfg() -> ScriptConfig {
        ScriptConfig {
            dir: "C:\\r\\batch".into(),
            demo: "D:\\demos\\a b.dem".into(),
            tick_rate: 64.0,
            fps: 60.0,
            lead_in: LEAD_IN_FRAMES / 60.0,
            preset: Some("afxFfmpegYuv420p".into()),
            image_format: None,
            commands: vec!["cl_drawhud 0".into()],
            cvars: vec!["cl_drawhud".into(), XRAY_CVAR.into()],
            hide_xray: true,
            hide_panels: true,
            options: vec![CvarSet {
                name: "r_show_build_info".into(),
                value: 0,
                what: "the build number".into(),
            }],
            quit_after: true,
            shots: vec![shot(1, 31.25), shot(2, 50.0)],
        }
    }

    #[test]
    fn embeds_config_as_json() {
        let js = render_script(&cfg());
        assert!(!js.contains("__SIGHTLINE_"));
        assert!(js.contains("var ID = \"sightline/render\";"));
        assert!(js.contains("var XRAY = \"spec_show_xray\";"));
        // Backslashes are escaped, so the paths survive as JS strings.
        assert!(js.contains(r#""demo": "D:\\demos\\a b.dem""#));
        assert!(js.contains(r#""preroll_tick": 1872"#));
        assert!(js.contains(r#""start_time": 31.25"#));
        assert!(js.contains(r#""preset": "afxFfmpegYuv420p""#));
        assert!(js.contains(r#""hide_xray": true"#));
        assert_eq!(js.matches(r#""record_dir": "#).count(), 2);
    }

    #[test]
    fn registers_and_removes_every_callback() {
        let js = render_script(&cfg());
        for ev in [
            "clientFrameStageNotify",
            "cViewRenderSetupView",
            "recordStart",
            "recordEnd",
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
        assert_eq!(js.matches("panels(0);").count(), 1);
        assert_eq!(js.matches("panels(1);").count(), 2);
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
        // X-ray goes off only if it can be put back.
        assert!(js.contains("if (cfg.hide_xray && isSaved(XRAY)) mirv.exec(XRAY + ' 0');"));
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
        let set = setup + js[setup..].find("applyOptions();").unwrap();
        assert!(
            save < run && run < set,
            "saved first, set after the commands so the options win"
        );
        // Set again when each shot is armed (a config may turn one back on).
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
        c.hide_panels = false;
        let js = render_script(&c);
        assert!(js.contains(r#""hide_panels": false"#));
        assert!(js.contains(
            "function panels(opacity) {
\t\tif (!cfg.hide_panels) return;"
        ));
    }

    #[test]
    fn starts_recording_before_the_first_key() {
        let js = render_script(&cfg());
        assert!(js.contains("demoTime >= shot.start_time - cfg.lead_in"));
        assert!(js.contains("t >= shot.end_time"));
    }

    #[test]
    fn fixes_the_frame_time_from_arming_on() {
        let js = render_script(&cfg());
        assert!(js.contains("var FRAMERATE = 'host_framerate';"));
        // Saved at setup (so it is put back), set to the record fps when armed.
        let setup = js.find("function setup()").unwrap();
        assert!(js[setup..].contains("saveFrameRate();"));
        assert!(js.contains("new AdvancedfxCVar(frameRateIdx).value = cfg.fps;"));
        let arm = js.find("function arm()").unwrap();
        let fix = arm + js[arm..].find("fixFrameRate();").unwrap();
        let armed = arm + js[arm..].find("go('armed');").unwrap();
        assert!(fix < armed);
        // Never a console command: it is set the way HLAE sets it.
        assert!(!js.contains("mirv.exec('host_framerate"));
    }
}
