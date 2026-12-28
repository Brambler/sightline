//! Follow-shots probe (research §24): one in-game test of a camera that
//! follows a player from a script, run once by a developer. Dev only.
//!
//! **This launches CS2** through HLAE, the same way a render does
//! (`Cs2CommandLine`: windowed, `-insecure`; `+mirv_script_load`; settings
//! snapshot and restore). Tell the owner first.
//!
//! ```text
//! cargo run -p sightline-app --example follow_probe -- <demo.dem> <steamid64|auto> <from_tick> [<out_dir>]
//! ```
//!
//! It finds the player's first death at or after `from_tick` and, in CS2,
//! returns a view from `mirv.events.cViewRenderSetupView` every frame, built
//! from the player's pawn (`getRenderEyeOrigin`, `getRenderEyeAngles`,
//! `getAttachment`). HLAE's own campath code sets `rX` from pitch, `rY` from
//! yaw and `rZ` from roll (`main.cpp` at `d732556b`), so that order is used;
//! phase E checks it against the game's own in-eye view.
//!
//! - E: spectates the player in eye (`spec_mode 2` and `spec_player`, re-sent
//!   every 25 frames until the spectator is on the player, then
//!   `spec_lock_to_current_player`), leaves the view alone for 40 frames
//!   more, then 96 ticks each from behind, the chest and the eyes: is the
//!   followed body drawn while in eye?
//! - S: in eye again, then CS2's own `thirdperson` on the spectated player
//!   for 96 ticks each, no view returned: `cam_idealdist 40`, then
//!   `cam_idealyaw 30`, then `cam_idealpitch 15` (set through the script's
//!   cvar API). Where does the game put its camera? `sv_cheats 1` first;
//!   every cvar is put back and `firstperson` sent after.
//! - R: roaming (`spec_mode 4`), 96 ticks each from behind, over the
//!   shoulder, the chest (`c4` attachment), the head (`clip_limit`) and the
//!   eyes exactly.
//! - D: roaming, from behind, from 2 s before the death to 5 s after: does
//!   the pawn (and its attachments) follow the ragdoll?
//!
//! Each phase records a take at 30 fps. At the start of each phase (and once
//! after the death) it asks the pawn for each attachment in [`ATTACHMENTS`]
//! (names read from the agents' model files, research §24) and marks which
//! exist. Every frame is logged to campath files (the only files a
//! mirv-script can write). The summary printed at the end names no player,
//! SteamID or demo file. The takes' frames show the game: check them
//! locally only.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use sightline_core::time::Tick;
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_hlae::campath::{CampathPoint, read_campath};
use sightline_hlae::cmdline::Cs2CommandLine;
use sightline_hlae::guard::SettingsGuard;
use sightline_hlae::launch::{InstallPaths, Installs, cs2_running, launch};

/// Attachments asked for: the ones the agents' models have (research §24),
/// and one that doesn't exist, to see what a missing one returns.
const ATTACHMENTS: &[&str] = &[
    "c4",
    "clip_limit",
    "grenade0",
    "weapon_hand_r",
    "knife",
    "primary",
    "pistol",
    "eholster",
    "sightline_no_such_attachment",
];

/// The per-frame log files, `<channel>-<phase>.campath.xml`.
const CHANNELS: &[&str] = &[
    "t", "eye", "ang", "org", "c4", "head", "set", "setang", "last", "lastang", "cur", "curang",
    "pawn",
];

/// Variants, as logged in the `t` channel's FOV.
const VARIANTS: &[&str] = &[
    "game",
    "behind",
    "shoulder",
    "chest",
    "head",
    "eyes",
    "cs2-thirdperson-dist40",
    "cs2-thirdperson-yaw30",
    "cs2-thirdperson-pitch15",
];

/// A missing value in the logs.
const NONE: f64 = -1e6;

const TIMEOUT: Duration = Duration::from_secs(15 * 60);

const SCRIPT: &str = r#"// Sightline follow-shots probe (dev only).
(function () {
	'use strict';
	var cfg = __CFG__;
	var ID = 'sightline/follow-probe';
	var ev = mirv.events;
	var want = BigInt(cfg.steamid), wantIdx = -1;
	var CH = __CHANNELS__;
	var NONE = -1e6;
	var state = 'start', since = Date.now(), frames = 0;
	var saved = [];
	var phase = null, ch = null, n = 0, phaseTick = 0, eyeFrom = -1, eOn = -1;
	var target = 0, held = null, afterDeath = false, sVar = -1, third = false;
	var QI = new AdvancedfxMathQuaternion(1, 0, 0, 0);

	function log(m) { mirv.message('[follow] ' + m + '\n'); }
	function mark(name) { new AdvancedfxCampath().save(cfg.dir + '\\' + name + '.campath.xml'); }
	function go(s) { state = s; since = Date.now(); frames = 0; mark('state-' + s); }

	var failedOnce = false;
	function fail(where, err) {
		if (failedOnce) return;
		failedOnce = true;
		var s = (where + ' in state ' + state + ': ' + String(err) + ' | ' + String(err && err.stack ? err.stack : '')).slice(0, 600);
		try {
			var cp = new AdvancedfxCampath();
			for (var i = 0; i < s.length; i++)
				cp.add(i * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(s.charCodeAt(i), 0, 0), QI, 90, false));
			cp.save(cfg.dir + '\\error.campath.xml');
		} catch (e) {}
		mirv.warning('[follow] ' + s + '\n');
		try { done('error'); } catch (e) { go('quit'); }
	}

	function findCvar(name) {
		try { return AdvancedfxCVar.getIndexFromName(name); } catch (e) { return undefined; }
	}
	function save(name) {
		var idx = findCvar(name);
		if (idx === undefined) return;
		saved.push({ name: name, idx: idx, value: new AdvancedfxCVar(idx).value });
	}
	function restore() {
		if (third) mirv.exec('firstperson');
		var failed = [];
		for (var i = saved.length - 1; i >= 0; i--) {
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { failed.push(saved[i].name); }
		}
		if (failed.length) log('could not put back: ' + failed.join(', '));
		mark('restored');
	}

	function num(x) { x = Number(x); return isFinite(x) ? x : NONE; }
	function v3(v) {
		if (!v) return null;
		return [num(v.x !== undefined ? v.x : v[0]), num(v.y !== undefined ? v.y : v[1]), num(v.z !== undefined ? v.z : v[2])];
	}
	function q4(q) {
		if (!q) return null;
		return [num(q.w !== undefined ? q.w : q[0]), num(q.x !== undefined ? q.x : q[1]), num(q.y !== undefined ? q.y : q[2]), num(q.z !== undefined ? q.z : q[3])];
	}
	function put(name, p, fov, q) {
		var a = p || [0, 0, NONE];
		var qq = q && q[0] !== NONE ? new AdvancedfxMathQuaternion(q[0], q[1], q[2], q[3]) : QI;
		ch[name].add(n * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(a[0], a[1], a[2]), qq, fov === undefined ? 90 : fov, false));
	}

	function pawnOf(c) {
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) ? mirv.getEntityFromIndex(mirv.getHandleEntryIndex(h)) : null;
	}
	function wanted() {
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var sid;
			try { sid = c.getSteamId(); } catch (e) { continue; }
			if (sid === want) { wantIdx = i; return { c: c, p: pawnOf(c) }; }
		}
		return null;
	}
	function attachment(p, name) {
		try {
			var a = p.getAttachment(name);
			if (!a) return { kind: 'null' };
			return { kind: 'ok', pos: v3(a.position), q: q4(a.angles) };
		} catch (e) { return { kind: 'threw' }; }
	}
	function testAttachments(p, tag) {
		var cp = new AdvancedfxCampath();
		for (var i = 0; i < cfg.atts.length; i++) {
			var r = attachment(p, cfg.atts[i]);
			mark('att-' + tag + '-' + cfg.atts[i] + '-' + r.kind);
			var a = r.pos || [0, 0, NONE];
			var q = r.q && r.q[0] !== NONE ? new AdvancedfxMathQuaternion(r.q[0], r.q[1], r.q[2], r.q[3]) : QI;
			cp.add(i * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(a[0], a[1], a[2]), q, i, false));
		}
		cp.save(cfg.dir + '\\atts-' + tag + '.campath.xml');
	}

	function seek(tick, next) {
		log('seek to ' + tick + ' for ' + next);
		target = tick;
		mirv.exec('demo_gototick ' + tick);
		go('seek_' + next);
	}
	function landed() {
		var t = mirv.getDemoTick();
		return frames >= 10 && t !== undefined && t >= target - 2 && t <= target + 64;
	}

	function begin(name) {
		phase = name;
		ch = {};
		for (var i = 0; i < CH.length; i++) ch[CH[i]] = new AdvancedfxCampath();
		n = 0;
		eOn = -1;
		phaseTick = mirv.getDemoTick();
		eyeFrom = -1;
		held = null;
		var w = wanted();
		if (!w) { mark('failed-no-wanted-controller'); done('player not found'); return; }
		sVar = -1;
		if (name === 'E' || name === 'S') {
			mirv.exec('spec_autodirector 0');
			mirv.exec('cl_obs_interp_enable 0');
			mirv.exec('spec_mode 2');
			mirv.exec('spec_player ' + wantIdx);
		} else {
			mirv.exec('spec_mode 4');
		}
		if (w.p) testAttachments(w.p, name);
		mirv.exec('mirv_streams record name "' + cfg.dir + '\\takes"');
		mirv.exec('mirv_streams record screen enabled 1');
		mirv.exec('mirv_streams record fps 30');
		mirv.exec('mirv_streams record start');
		log('phase ' + name + ' at tick ' + phaseTick);
	}
	function finish() {
		mirv.exec('mirv_streams record end');
		var ok = true;
		for (var i = 0; i < CH.length; i++) ok = ch[CH[i]].save(cfg.dir + '\\' + CH[i] + '-' + phase + '.campath.xml') && ok;
		log('phase ' + phase + ': ' + n + ' frames' + (ok ? '' : ', could not save'));
		phase = null;
	}
	function done(why) {
		if (phase) finish();
		restore();
		log('done: ' + why);
		mark('done');
		go('quit');
	}

	ev.clientFrameStageNotify.on(ID, function (e) {
		try { frameStage(e); } catch (err) { fail('frame', err); }
	});
	ev.cViewRenderSetupView.on(ID, function (e) {
		try { return setupView(e); } catch (err) { fail('view', err); }
		return undefined;
	});

	function frameStage(e) {
		if (e.curStage !== 5 || e.isBefore) return;
		frames++;
		var waited = Date.now() - since;
		if (state.indexOf('seek_') === 0) {
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			if (landed()) {
				var next = state.substring(5);
				go('watch_' + next);
				begin(next);
			} else if (waited > 60000) {
				mark('failed-seek-' + state.substring(5));
				done('seek did not land');
			}
			return;
		}
		if (state.indexOf('watch_') === 0) {
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			if (waited > 180000) { mark('failed-stuck-' + phase); done('phase took too long'); }
			return;
		}
		switch (state) {
		case 'start':
			if (frames < 30) return;
			mirv.exec('playdemo "' + cfg.demo + '"');
			go('wait_demo');
			return;
		case 'wait_demo':
			if (!mirv.isPlayingDemo() || mirv.getDemoTick() === undefined) {
				if (waited > 120000) { mark('failed-demo'); done('demo did not start'); }
				return;
			}
			log('demo playing');
			save('spec_autodirector');
			save('cl_obs_interp_enable');
			save('cl_draw_only_deathnotices');
			mirv.exec('cl_draw_only_deathnotices 1');
			seek(cfg.start, 'E');
			return;
		case 'quit':
			if (waited < 3000) return;
			ev.clientFrameStageNotify.off(ID);
			ev.cViewRenderSetupView.off(ID);
			log('quitting');
			mirv.exec('quit');
			return;
		}
	}

	function cvarMark(tag) {
		var names = ['sv_cheats', 'cam_idealdist', 'cam_idealyaw', 'cam_idealpitch'];
		for (var i = 0; i < names.length; i++) {
			var idx = findCvar(names[i]);
			mark(tag + '-' + names[i] + '-' + (idx === undefined ? 'missing' : String(new AdvancedfxCVar(idx).value)));
		}
	}
	// Set through the script API: `cam_ideal*` typed in the console didn't
	// take in run 4 (hidden cvars).
	function setCvar(name, value) {
		var idx = findCvar(name);
		if (idx === undefined) { mark('S-missing-' + name); return; }
		try { new AdvancedfxCVar(idx).value = value; } catch (e) { mark('S-set-failed-' + name); }
	}
	// Phase S: CS2's own `thirdperson` on the spectated player, with the
	// camera offsets set after it, one change per variant.
	function enterS(v) {
		if (v === sVar) return;
		if (sVar >= 6) cvarMark('S' + sVar + '-end');
		sVar = v;
		if (v === 6) {
			var names = ['sv_cheats', 'cam_idealdist', 'cam_idealyaw', 'cam_idealpitch', 'cam_collision'];
			for (var i = 0; i < names.length; i++) save(names[i]);
			mirv.exec('sv_cheats 1');
			mirv.exec('thirdperson');
			third = true;
			setCvar('cam_idealdist', 40);
			setCvar('cam_idealyaw', 0);
			setCvar('cam_idealpitch', 0);
		} else if (v === 7) {
			setCvar('cam_idealyaw', 30);
		} else if (v === 8) {
			setCvar('cam_idealyaw', 0);
			setCvar('cam_idealpitch', 15);
		} else if (v < 0 && third) {
			mirv.exec('firstperson');
			third = false;
		}
		log('S variant ' + v);
	}

	// 0 game's view, 1 behind, 2 shoulder, 3 chest, 4 head, 5 eyes,
	// 6-8 the game's own `thirdperson`: distance 40, then yaw 30, then pitch 15.
	function variant(t) {
		if (phase === 'S') {
			if (eOn < 0 ? n < 300 : n < eOn + 20) return 0;
			if (eyeFrom < 0) eyeFrom = t;
			var s = Math.floor((t - eyeFrom) / 96);
			return s < 3 ? 6 + s : -1;
		}
		if (phase === 'E') {
			// The game's view until 40 frames after the spectator is on the
			// player (at most 300 frames), then behind, chest and eyes.
			if (eOn < 0 ? n < 300 : n < eOn + 40) return 0;
			if (eyeFrom < 0) eyeFrom = t;
			var k = Math.floor((t - eyeFrom) / 96);
			return k === 0 ? 1 : k === 1 ? 3 : k === 2 ? 5 : -1;
		}
		if (phase === 'R') {
			var j = Math.floor((t - phaseTick) / 96);
			return j < 5 ? j + 1 : -1;
		}
		return t <= cfg.death + 320 ? 1 : -1;
	}

	function viewFor(v, eye, ang, c4, head) {
		var yaw = ang[1] * Math.PI / 180;
		var fx = Math.cos(yaw), fy = Math.sin(yaw), rx = Math.sin(yaw), ry = -Math.cos(yaw);
		if (v === 1) return { x: eye[0] - fx * 110, y: eye[1] - fy * 110, z: eye[2] + 25, rX: 10, rY: ang[1], rZ: 0 };
		if (v === 2) return { x: eye[0] - fx * 45 + rx * 22, y: eye[1] - fy * 45 + ry * 22, z: eye[2] + 4, rX: ang[0], rY: ang[1], rZ: 0 };
		if (v === 3) {
			if (c4) return { x: c4[0] + fx * 18, y: c4[1] + fy * 18, z: c4[2], rX: 0, rY: ang[1], rZ: 0 };
			return { x: eye[0] + fx * 8, y: eye[1] + fy * 8, z: eye[2] - 18, rX: 0, rY: ang[1], rZ: 0 };
		}
		if (v === 4) {
			if (head) return { x: head[0] + fx * 6, y: head[1] + fy * 6, z: head[2], rX: ang[0], rY: ang[1], rZ: 0 };
			return { x: eye[0] + fx * 4, y: eye[1] + fy * 4, z: eye[2], rX: ang[0], rY: ang[1], rZ: 0 };
		}
		return { x: eye[0], y: eye[1], z: eye[2], rX: ang[0], rY: ang[1], rZ: ang[2] };
	}

	function setupView(e) {
		if (!phase || state.indexOf('watch_') !== 0) return undefined;
		var t = mirv.getDemoTick();
		if (t === undefined) return undefined;
		if ((phase === 'R' || phase === 'D') && n === 30) mirv.exec('spec_mode 4');

		var w = wanted();
		var p = w ? w.p : null;
		var valid = p ? 1 : 0;
		var eye = null, ang = null, org = null, health = NONE, isPawn = -1, entry = -1;
		var c4 = { kind: 'none' }, head = { kind: 'none' };
		if (p) {
			eye = v3(p.getRenderEyeOrigin());
			ang = v3(p.getRenderEyeAngles());
			org = v3(p.getOrigin());
			health = num(p.getHealth());
			isPawn = p.isPlayerPawn() ? 1 : 0;
			entry = mirv.getHandleEntryIndex(w.c.getPlayerPawnHandle());
			c4 = attachment(p, 'c4');
			head = attachment(p, 'clip_limit');
		}
		if (!afterDeath && phase === 'D' && t >= cfg.death + 32 && p) {
			afterDeath = true;
			testAttachments(p, 'Ddead');
		}
		var mode = NONE, onTarget = NONE;
		var l = mirv.getEntityFromSplitScreenPlayer(0);
		var lp = l && l.isPlayerController() ? pawnOf(l) : l && l.isPlayerPawn() ? l : null;
		if (lp) {
			mode = lp.getObserverMode();
			var th = lp.getObserverTargetHandle();
			onTarget = w && mirv.isHandleValid(th) && mirv.isHandleValid(w.c.getPlayerPawnHandle()) &&
				mirv.getHandleEntryIndex(th) === entry ? 1 : 0;
		}
		// As the render script does: re-send every 25 frames until the
		// spectator is on the player in eye, then lock.
		if ((phase === 'E' || phase === 'S') && eOn < 0) {
			if (onTarget === 1 && mode === 2) {
				eOn = n;
				mirv.exec('spec_lock_to_current_player');
				mark('E-on-target-frame-' + n);
			} else if (n % 25 === 24) {
				mirv.exec('spec_mode 2');
				mirv.exec('spec_player ' + wantIdx);
			}
		}

		var v = variant(t);
		if (phase === 'S') enterS(v);
		if (v < 0) {
			finish();
			if (state === 'watch_E') seek(cfg.start, 'S');
			else if (state === 'watch_S') seek(cfg.start, 'R');
			else if (state === 'watch_R') seek(cfg.death - 128, 'D');
			else done('all phases run');
			return undefined;
		}
		var out;
		if (v > 0 && v < 6) {
			if (eye && ang && eye[2] !== NONE) {
				out = viewFor(v, eye, ang, c4.pos || null, head.pos || null);
				out.fov = e.currentView.fov;
				held = out;
			} else {
				out = held || undefined;
			}
		}

		put('t', [t, mode, health], v);
		put('eye', eye);
		put('ang', ang);
		put('org', org);
		put('c4', c4.pos || null, 90, c4.q || null);
		put('head', head.pos || null, 90, head.q || null);
		put('set', out ? [out.x, out.y, out.z] : null, out ? out.fov : 0);
		put('setang', out ? [out.rX, out.rY, out.rZ] : null);
		var lv = e.lastView, cv = e.currentView;
		put('last', [lv.x, lv.y, lv.z], lv.fov);
		put('lastang', [lv.rX, lv.rY, lv.rZ]);
		put('cur', [cv.x, cv.y, cv.z], cv.fov);
		put('curang', [cv.rX, cv.rY, cv.rZ]);
		put('pawn', [valid, entry, isPawn], onTarget === NONE ? 0 : 90 + onTarget);
		n++;
		if (n % 60 === 1)
			log(phase + ' tick ' + t + ' variant ' + v + ' mode ' + mode + ' onTarget ' + onTarget + ' hp ' + health + ' c4 ' + c4.kind);
		return out;
	}

	ev.recordStart.on(ID, function (e) { log('recording to ' + e.takeFolder); });
	ev.recordEnd.on(ID, function () { log('take closed'); });

	log('probe loaded');
})();
"#;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        bail!("usage: follow_probe <demo.dem> <steamid64|auto> <from_tick> [<out_dir>]");
    }
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let from: i32 = args[2].parse().context("from_tick")?;

    let loaded = load_or_parse(&demo, default_cache_dir().as_deref())?;
    let tl = loaded.timeline;
    // A player's first death at or after `from`, with the life it ends.
    let death_of = |player: u16| {
        let death = tl
            .kills
            .iter()
            .filter(|k| k.victim == Some(player) && k.tick >= from)
            .map(|k| k.tick)
            .min()?;
        let life = tl.life_at(player, Tick(f64::from(death - 1)))?;
        Some((death, life))
    };
    // `auto`: the first player (with a SteamID) to die after `from` having
    // lived at least 704 ticks, so the SteamID never passes through a shell.
    let (steamid, player) = if args[1] == "auto" {
        (0..tl.players.len() as u16)
            .filter_map(|p| {
                let id = tl.players[usize::from(p)].steamid?;
                let (death, life) = death_of(p)?;
                (death - life.start >= 704).then_some((death, id, p))
            })
            .min()
            .map(|(_, id, p)| (id, p))
            .context("no player dies after from_tick with a long enough life")?
    } else {
        let id: u64 = args[1].parse().context("steamid64")?;
        let p = tl
            .players
            .iter()
            .position(|p| p.steamid == Some(id))
            .context("no player with that SteamID in the demo")?;
        (id, p as u16)
    };
    let (death, life) = death_of(player).context("the player doesn't die after from_tick")?;
    let start = (life.start + 64).max(death - 640);
    println!(
        "demo loaded; player index {player}; life {}..{}, death {death}, probe start {start}",
        life.start, life.end
    );

    let out = match args.get(3) {
        Some(d) => PathBuf::from(d),
        None => {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            std::env::temp_dir()
                .join("Sightline")
                .join(format!("follow-probe-{secs}"))
        }
    };
    std::fs::create_dir_all(&out)?;
    let out = std::fs::canonicalize(&out)?;

    let list = |items: &[&str]| {
        let quoted: Vec<String> = items.iter().map(|s| json(s)).collect();
        format!("[{}]", quoted.join(","))
    };
    let mut cfg = String::from("{");
    let _ = write!(
        cfg,
        "\"dir\":{},\"demo\":{},\"steamid\":\"{steamid}\",\"start\":{start},\"death\":{death},\"atts\":{}}}",
        json(&plain(&out)),
        json(&plain(&demo)),
        list(ATTACHMENTS),
    );
    let script = out.join("probe.js");
    std::fs::write(
        &script,
        SCRIPT
            .replace("__CFG__", &cfg)
            .replace("__CHANNELS__", &list(CHANNELS)),
    )?;

    let installs = Installs::locate(&InstallPaths::default())?;
    let mut cmd = Cs2CommandLine::new();
    cmd.push("+mirv_script_load").push_quoted(&plain(&script))?;
    println!("probe folder {}", out.display());
    println!("launching CS2 through HLAE");
    let guard = SettingsGuard::snapshot(&installs.steam_dir)?;
    launch(&installs, &cmd, &guard)?;

    let began = Instant::now();
    let mut seen = false;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        if out.join("done.campath.xml").is_file() {
            break;
        }
        let running = cs2_running();
        seen |= running;
        if (seen && !running) || began.elapsed() > TIMEOUT {
            println!("CS2 closed or the probe timed out before it finished");
            break;
        }
    }
    while cs2_running() {
        std::thread::sleep(Duration::from_secs(2));
    }
    let restored = out.join("restored.campath.xml").is_file();
    for p in guard.restore(!restored)? {
        println!("put back {}", p.display());
    }

    report(&out, start, death)
}

/// A path without Windows' `\\?\` prefix.
fn plain(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn json(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn points(dir: &Path, name: &str) -> Result<Vec<CampathPoint>> {
    let xml = std::fs::read_to_string(dir.join(name)).with_context(|| name.to_string())?;
    Ok(read_campath(&xml)?.points)
}

/// One phase's logs, channel by channel, frame by frame.
struct Phase(BTreeMap<&'static str, Vec<CampathPoint>>);

impl Phase {
    fn read(dir: &Path, phase: &str) -> Result<Self> {
        let mut m = BTreeMap::new();
        for c in CHANNELS {
            m.insert(*c, points(dir, &format!("{c}-{phase}.campath.xml"))?);
        }
        Ok(Self(m))
    }
    fn len(&self) -> usize {
        self.0.values().map(Vec::len).min().unwrap_or(0)
    }
    fn at(&self, c: &str, i: usize) -> &CampathPoint {
        &self.0[c][i]
    }
    fn has(&self, c: &str, i: usize) -> bool {
        self.at(c, i).pos[2] != NONE
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn flat(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// The difference of two angles in degrees, in -180..180.
fn wrap(d: f64) -> f64 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

/// Median, 95th percentile and max, or "-" with no values.
fn spread(mut v: Vec<f64>) -> String {
    if v.is_empty() {
        return "-".into();
    }
    v.sort_by(f64::total_cmp);
    let q = |f: f64| v[((v.len() - 1) as f64 * f).round() as usize];
    format!("med {:.3} p95 {:.3} max {:.3}", q(0.5), q(0.95), q(1.0))
}

fn report(dir: &Path, start: i32, death: i32) -> Result<()> {
    println!("\n== markers");
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter_map(|n| n.strip_suffix(".campath.xml").map(str::to_string))
        .filter(|n| {
            !n.starts_with("state-")
                && !CHANNELS
                    .iter()
                    .any(|c| n.strip_prefix(c).is_some_and(|r| r.starts_with('-')))
        })
        .collect();
    names.sort();
    for n in &names {
        println!("  {n}");
    }
    if let Ok(p) = points(dir, "error.campath.xml") {
        let text: String = p
            .iter()
            .filter_map(|q| char::from_u32(q.pos[0].round() as u32))
            .collect();
        println!("  SCRIPT ERROR: {text}");
    }
    for tag in ["E", "S", "R", "D", "Ddead"] {
        if let Ok(p) = points(dir, &format!("atts-{tag}.campath.xml")) {
            println!("  attachments at {tag} (distance from the first, yaw):");
            let base = p.first().map(|q| q.pos).unwrap_or_default();
            for (q, name) in p.iter().zip(ATTACHMENTS) {
                if q.pos[2] == NONE {
                    continue;
                }
                println!(
                    "    {name:<14} {:>7.2} u, yaw {:>7.2}",
                    dist(q.pos, base),
                    q.rot.to_euler().yaw
                );
            }
        }
    }

    for phase in ["E", "S", "R", "D"] {
        println!("\n== phase {phase} (start {start}, death {death})");
        let p = match Phase::read(dir, phase) {
            Ok(p) => p,
            Err(e) => {
                println!("  no log: {e:#}");
                continue;
            }
        };
        let n = p.len();
        if n == 0 {
            println!("  empty");
            continue;
        }
        println!(
            "  {n} frames, ticks {}..{}",
            p.at("t", 0).pos[0],
            p.at("t", n - 1).pos[0]
        );
        for (vi, vname) in VARIANTS.iter().enumerate() {
            let idx: Vec<usize> = (0..n)
                .filter(|&i| p.at("t", i).fov.round() as usize == vi)
                .collect();
            if idx.is_empty() {
                continue;
            }
            let mut modes: Vec<i64> = idx.iter().map(|&i| p.at("t", i).pos[1] as i64).collect();
            modes.dedup();
            let on: usize = idx
                .iter()
                .filter(|&&i| p.at("pawn", i).fov.round() as i64 == 91)
                .count();
            println!(
                "  -- {vname}: {} frames, ticks {}..{}, modes {modes:?}, observer on the player {on}",
                idx.len(),
                p.at("t", idx[0]).pos[0],
                p.at("t", idx[idx.len() - 1]).pos[0],
            );
            // Was last frame's returned view the one shown?
            let (mut applied, mut asked) = (0, 0);
            for &i in &idx {
                if i == 0 || !p.has("set", i - 1) {
                    continue;
                }
                asked += 1;
                let pos = dist(p.at("last", i).pos, p.at("set", i - 1).pos);
                let ang = (0..3)
                    .map(|k| wrap(p.at("lastang", i).pos[k] - p.at("setang", i - 1).pos[k]).abs())
                    .fold(0.0, f64::max);
                if pos < 0.5 && ang < 0.5 {
                    applied += 1;
                }
            }
            if asked > 0 {
                println!("     returned view shown next frame: {applied} of {asked}");
            }
            if vi >= 6 {
                // Where the game put its camera, in the eye's yaw frame.
                let ok: Vec<usize> = idx.iter().copied().filter(|&i| p.has("eye", i)).collect();
                let part = |f: &dyn Fn(usize) -> f64| spread(ok.iter().map(|&i| f(i)).collect());
                let local = |i: usize| {
                    let (c, e) = (p.at("cur", i).pos, p.at("eye", i).pos);
                    let yaw = p.at("ang", i).pos[1].to_radians();
                    let (dx, dy) = (c[0] - e[0], c[1] - e[1]);
                    [
                        dx * yaw.cos() + dy * yaw.sin(),
                        dx * yaw.sin() - dy * yaw.cos(),
                        c[2] - e[2],
                    ]
                };
                println!("     camera forward of the eye {}", part(&|i| local(i)[0]));
                println!("     camera right of the eye {}", part(&|i| local(i)[1]));
                println!("     camera above the eye {}", part(&|i| local(i)[2]));
                println!(
                    "     camera yaw minus eye yaw {}",
                    part(&|i| wrap(p.at("curang", i).pos[1] - p.at("ang", i).pos[1]))
                );
            }
            if vi == 0 || vi >= 6 {
                // The game's own view against the pawn's eyes.
                let d: Vec<f64> = idx
                    .iter()
                    .filter(|&&i| p.has("eye", i))
                    .map(|&i| dist(p.at("cur", i).pos, p.at("eye", i).pos))
                    .collect();
                println!("     game view to eye origin: {}", spread(d));
                for (k, axis) in ["rX", "rY", "rZ"].iter().enumerate() {
                    let best: Vec<String> = (0..3)
                        .map(|j| {
                            let d: Vec<f64> = idx
                                .iter()
                                .filter(|&&i| p.has("eye", i))
                                .map(|&i| {
                                    wrap(p.at("curang", i).pos[k] - p.at("ang", i).pos[j]).abs()
                                })
                                .collect();
                            format!("eye[{j}] {}", spread(d))
                        })
                        .collect();
                    println!("     {axis} against {}", best.join("; "));
                }
            }
            // Frame-to-frame steps (jitter) of the eye angles and the shown view.
            let pairs: Vec<(usize, usize)> = idx
                .windows(2)
                .filter(|w| w[1] == w[0] + 1 && p.has("eye", w[0]) && p.has("eye", w[1]))
                .map(|w| (w[0], w[1]))
                .collect();
            let step = |c: &str, k: usize| -> Vec<f64> {
                pairs
                    .iter()
                    .map(|&(a, b)| wrap(p.at(c, b).pos[k] - p.at(c, a).pos[k]).abs())
                    .collect()
            };
            println!("     eye yaw step {}", spread(step("ang", 1)));
            println!("     eye pitch step {}", spread(step("ang", 0)));
            let accel: Vec<f64> = idx
                .windows(3)
                .filter(|w| w[2] == w[0] + 2 && w.iter().all(|&i| p.has("eye", i)))
                .map(|w| {
                    let [a, b, c] = [w[0], w[1], w[2]].map(|i| p.at("eye", i).pos);
                    let second = [0, 1, 2].map(|k| a[k] - 2.0 * b[k] + c[k]);
                    dist(second, [0.0; 3])
                })
                .collect();
            println!("     eye origin second difference {}", spread(accel));
            let org: Vec<f64> = idx
                .iter()
                .filter(|&&i| p.has("eye", i) && p.has("org", i))
                .map(|&i| flat(p.at("org", i).pos, p.at("eye", i).pos))
                .collect();
            println!("     origin to eye, horizontal {}", spread(org));
            for att in ["c4", "head"] {
                let ok: Vec<usize> = idx
                    .iter()
                    .copied()
                    .filter(|&i| p.has(att, i) && p.has("eye", i))
                    .collect();
                if ok.is_empty() {
                    println!("     {att}: never found");
                    continue;
                }
                let d: Vec<f64> = ok
                    .iter()
                    .map(|&i| dist(p.at(att, i).pos, p.at("eye", i).pos))
                    .collect();
                let yaw: Vec<f64> = ok
                    .iter()
                    .map(|&i| wrap(p.at(att, i).rot.to_euler().yaw - p.at("ang", i).pos[1]))
                    .collect();
                println!(
                    "     {att}: {} frames; to eye {}; its yaw minus eye yaw {}",
                    ok.len(),
                    spread(d),
                    spread(yaw)
                );
            }
        }
        if phase == "D" {
            println!("  around the death (relative to the eye at the first frame):");
            let base = (0..n)
                .find(|&i| p.has("eye", i))
                .map(|i| p.at("eye", i).pos)
                .unwrap_or_default();
            let rel = |q: &CampathPoint| {
                if q.pos[2] == NONE {
                    "-".to_string()
                } else {
                    format!(
                        "({:.0},{:.0},{:.0})",
                        q.pos[0] - base[0],
                        q.pos[1] - base[1],
                        q.pos[2] - base[2]
                    )
                }
            };
            let mut last_tick = f64::MIN;
            for i in 0..n {
                let tick = p.at("t", i).pos[0];
                if tick < f64::from(death) - 32.0 || tick - last_tick < 12.0 {
                    continue;
                }
                last_tick = tick;
                println!(
                    "    tick {tick:>6} hp {:>4} pawn {:?} eye {} org {} c4 {} head {} view {}",
                    p.at("t", i).pos[2],
                    p.at("pawn", i).pos,
                    rel(p.at("eye", i)),
                    rel(p.at("org", i)),
                    rel(p.at("c4", i)),
                    rel(p.at("head", i)),
                    rel(p.at("set", i)),
                );
            }
        }
    }

    println!("\n== takes");
    let takes = dir.join("takes");
    let mut list: Vec<PathBuf> = std::fs::read_dir(&takes)
        .map(|r| r.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    list.sort();
    for t in list {
        let frames = std::fs::read_dir(&t)
            .map(|r| {
                r.flatten()
                    .filter(|e| {
                        e.path()
                            .extension()
                            .is_some_and(|x| x.eq_ignore_ascii_case("tga"))
                    })
                    .count()
            })
            .unwrap_or(0);
        println!(
            "  {}: {frames} TGA frames",
            t.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}
