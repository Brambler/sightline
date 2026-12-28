//! Phase A of the POV plan (research §22, §9 item 16): one in-game probe of
//! locked first-person spectating, run once by a developer. Dev only.
//!
//! **This launches CS2** through HLAE, the same way a render does
//! (`Cs2CommandLine`: windowed, `-insecure`; `+mirv_script_load`; settings
//! snapshot and restore). Tell the owner first.
//!
//! ```text
//! cargo run -p sightline-app --example pov_probe -- <demo.dem> <steamid64> <from_tick> [<out_dir>]
//! ```
//!
//! It finds the player's first death at or after `from_tick` and, in CS2:
//!
//! - A: seeks before the shot and tries, in turn, until the spectator is on
//!   the player: `spec_lock_to_accountid` (with `spec_autodirector 0`,
//!   `cl_obs_interp_enable 0`, `spec_mode 2`), `spec_player <controller
//!   index>`, `spec_player <index - 1>`, then up to 12 `spec_next`. The one
//!   that worked is an `acq-*` marker; it then runs
//!   `spec_lock_to_current_player` and watches 2 s;
//! - B: seeks back to the shot's start with no new command: does the target
//!   hold (`B-*` markers)?
//! - C: seeks to 3 s before the death, puts the target back the same way if
//!   the seek lost it (`C-relocked`), and watches until 6 s after the death.
//!
//! Run 3 (2026-12-02) already settled `mirv_fov`, `startMovieWav` and the
//! crosshair takes; `take()` is kept for reruns.
//!
//! Before that it tries to set each cvar in [`CHEAT_TEST`] from the console
//! and reads it back (a cheat-flagged cvar is refused), then puts it back.
//!
//! Every rendered frame of A, B and C is logged to campath files (the only
//! files a mirv-script can write): demo tick, observer mode, observed
//! controller, the view's FOV, the distance from the view to the player's
//! eyes and their health. The summary printed at the end names no player,
//! SteamID or demo file. The takes' frames show the game: check them
//! locally only.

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

/// Cvars the probe tries to change from the console (research §22.3-22.5).
const CHEAT_TEST: &[&str] = &[
    "spec_mode",
    "spec_autodirector",
    "cl_obs_interp_enable",
    "cl_show_observer_crosshair",
    "cl_draw_only_deathnotices",
    "cl_drawhud_force_radar",
    "hud_showtargetid",
    "r_drawviewmodel",
    "viewmodel_fov",
    "r_drawskybox",
    "r_draw3dskybox",
    "fog_override",
    "fog_enable",
    "fog_start",
    "fog_end",
    "cl_disable_postprocessing",
    "mat_colcorrection_disableentities",
    "sv_skyname",
];

/// Ticks of watching before a seek lands is given up.
const TIMEOUT: Duration = Duration::from_secs(15 * 60);

const SCRIPT: &str = r#"// Sightline Phase A probe (dev only): locked first-person spectating.
(function () {
	'use strict';
	var cfg = __CFG__;
	var ID = 'sightline/pov-probe';
	var ev = mirv.events;
	var want = BigInt(cfg.steamid), wantIdx = -1;
	var state = 'start';
	var since = Date.now();
	var frames = 0;
	var saved = [];
	var tests = [];
	var phase = null;
	var obs, near, aux, n = 0;
	var target = 0;
	var steps = {};
	var relocked = false;

	function log(m) { mirv.message('[probe] ' + m + '\n'); }
	function mark(name) { new AdvancedfxCampath().save(cfg.dir + '\\' + name + '.campath.xml'); }
	function go(s) { state = s; since = Date.now(); frames = 0; mark('state-' + s); }

	// A campath is the only file a script can write, so an error's text is
	// saved one character code per point (decoded by the Rust side).
	var failedOnce = false;
	function fail(where, err) {
		if (failedOnce) return;
		failedOnce = true;
		var s = (where + ' in state ' + state + ': ' + String(err) + ' | ' + String(err && err.stack ? err.stack : '')).slice(0, 600);
		try {
			var cp = new AdvancedfxCampath();
			var id = new AdvancedfxMathQuaternion(1, 0, 0, 0);
			for (var i = 0; i < s.length; i++)
				cp.add(i * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(s.charCodeAt(i), 0, 0), id, 90, false));
			cp.save(cfg.dir + '\\error.campath.xml');
		} catch (e) {}
		mirv.warning('[probe] ' + s + '\n');
		try { done('error'); } catch (e) { go('quit'); }
	}

	// Hidden cvars are not found (getIndexFromName sees non-hidden only).
	function findCvar(name) {
		try { return AdvancedfxCVar.getIndexFromName(name); } catch (e) { return undefined; }
	}

	function save(name) {
		var idx = findCvar(name);
		if (idx === undefined) return undefined;
		for (var i = 0; i < saved.length; i++) if (saved[i].idx === idx) return idx;
		saved.push({ name: name, idx: idx, value: new AdvancedfxCVar(idx).value });
		return idx;
	}

	function restore() {
		var failed = [];
		for (var i = saved.length - 1; i >= 0; i--) {
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { failed.push(saved[i].name); }
		}
		if (failed.length) log('could not put back: ' + failed.join(', '));
		mark('restored');
	}

	function show(v) { return typeof v === 'bigint' ? v.toString() : String(v); }

	function cheatSet() {
		for (var i = 0; i < cfg.cheat_test.length; i++) {
			var name = cfg.cheat_test[i];
			var idx, c, before, t;
			try {
				idx = save(name);
				if (idx === undefined) { mark('cvar-' + name + '-missing'); continue; }
				c = new AdvancedfxCVar(idx);
				t = c.getType();
				before = c.value;
			} catch (e) {
				var ty = 'x';
				try { ty = String(new AdvancedfxCVar(AdvancedfxCVar.getIndexFromName(name)).getType()); } catch (e2) {}
				log(name + ': value unreadable (type ' + ty + '): ' + e);
				mark('cvar-' + name + '-unreadable-type' + ty);
				continue;
			}
			var v;
			if (t === 0) v = before ? '0' : '1';
			else if (t >= 1 && t <= 8) v = Number(before) === 0 ? '1' : '0';
			else if (t === 9) v = 'sky_sightline_probe';
			else { mark('cvar-' + name + '-type' + t); continue; }
			tests.push({ name: name, idx: idx, before: before, v: v });
			mirv.exec(name + ' ' + v);
		}
	}

	function cheatRead() {
		for (var i = 0; i < tests.length; i++) {
			var x = tests[i];
			var after;
			try { after = new AdvancedfxCVar(x.idx).value; } catch (e) { mark('cvar-' + x.name + '-unreadable-after'); continue; }
			var ok = show(after) !== show(x.before);
			log(x.name + ': ' + show(x.before) + ' -> asked ' + x.v + ' -> ' + show(after) + (ok ? ' (accepted)' : ' (refused)'));
			mark('cvar-' + x.name + (ok ? '-accepted' : '-refused'));
			try { new AdvancedfxCVar(x.idx).value = x.before; } catch (e) { log('could not put back ' + x.name); }
		}
	}

	function lock() {
		mirv.exec('spec_autodirector 0');
		mirv.exec('cl_obs_interp_enable 0');
		mirv.exec('spec_lock_to_accountid ' + cfg.account);
		mirv.exec('spec_mode 2');
	}

	function seek(tick, next) {
		log('seek to ' + tick + ' for ' + next);
		target = tick;
		mirv.exec('demo_gototick ' + tick);
		go('seek_' + next);
	}

	function begin(name) {
		phase = name;
		obs = new AdvancedfxCampath();
		near = new AdvancedfxCampath();
		aux = new AdvancedfxCampath();
		n = 0;
		steps = {};
		log('phase ' + name + ' at tick ' + mirv.getDemoTick());
	}

	function finish() {
		var ok = obs.save(cfg.dir + '\\obs-' + phase + '.campath.xml') &&
			near.save(cfg.dir + '\\near-' + phase + '.campath.xml') &&
			aux.save(cfg.dir + '\\aux-' + phase + '.campath.xml');
		log('phase ' + phase + ': ' + n + ' frames' + (ok ? '' : ', could not save'));
		phase = null;
	}

	function once(key, f) { if (!steps[key]) { steps[key] = true; f(); } }

	function landed() {
		var t = mirv.getDemoTick();
		return frames >= 10 && t !== undefined && t >= target - 2 && t <= target + 64;
	}

	function pawnOf(c) {
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) ? mirv.getEntityFromIndex(mirv.getHandleEntryIndex(h)) : null;
	}

	function players() {
		var out = [];
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var sid;
			try { sid = c.getSteamId(); } catch (e) {}
			out.push({ i: i, p: pawnOf(c), sid: sid });
		}
		return out;
	}

	function dist(a, x, y, z) {
		var dx = a[0] - x, dy = a[1] - y, dz = a[2] - z;
		return Math.sqrt(dx * dx + dy * dy + dz * dz);
	}

	function sample(v) {
		var tick = mirv.getDemoTick();
		if (tick === undefined) return;
		var l = mirv.getEntityFromSplitScreenPlayer(0);
		var kind = 0, lp = null;
		if (l && l.isPlayerController()) { kind = 1; lp = pawnOf(l); }
		else if (l && l.isPlayerPawn()) { kind = 2; lp = l; }
		else if (l) kind = 3;
		var mode = -1, tpi = -1;
		if (lp) {
			mode = lp.getObserverMode();
			var th = lp.getObserverTargetHandle();
			if (mirv.isHandleValid(th)) tpi = mirv.getHandleEntryIndex(th);
		}
		var ps = players();
		var tc = -1, isWanted = -1, dWanted = -1, health = -1, ni = -1, nd = 1e6;
		for (var i = 0; i < ps.length; i++) {
			var p = ps[i];
			if (!p.p) continue;
			var e = p.p.getRenderEyeOrigin();
			var d = dist(e, v.x, v.y, v.z);
			if (d < nd) { nd = d; ni = p.i; }
			if (p.sid === want) { dWanted = d; health = p.p.getHealth(); wantIdx = p.i; }
			if (tpi >= 0 && sameEntity(p, tpi)) { tc = p.i; isWanted = p.sid === want ? 1 : 0; }
		}
		var id = new AdvancedfxMathQuaternion(1, 0, 0, 0);
		var t = n * 0.01;
		obs.add(t, new AdvancedfxCampathValue(new AdvancedfxMathVector3(tick, mode, tc), id, v.fov, false));
		near.add(t, new AdvancedfxCampathValue(new AdvancedfxMathVector3(isWanted, dWanted, ni), id, 90, false));
		aux.add(t, new AdvancedfxCampathValue(new AdvancedfxMathVector3(Math.min(nd, 1e5), health, kind), id, 90, false));
		n++;
		if (n % 30 === 1)
			log(phase + ' tick ' + tick + ' kind ' + kind + ' mode ' + mode + ' target ' + tc + ' wanted ' + isWanted +
				' dEyes ' + dWanted.toFixed(2) + ' fov ' + v.fov.toFixed(2) + ' hp ' + health);
		return { tick: tick, wanted: isWanted };
	}

	// The pawn entity at the observer target's entry index is the one this
	// controller owns.
	function sameEntity(q, tpi) {
		var c = mirv.getEntityFromIndex(q.i);
		if (!c) return false;
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) && mirv.getHandleEntryIndex(h) === tpi;
	}

	function take(name, wav, crosshair) {
		mirv.exec('cl_draw_only_deathnotices 1');
		mirv.exec('cl_show_observer_crosshair ' + crosshair);
		mirv.exec('mirv_streams record name "' + cfg.dir + '\\takes"');
		mirv.exec('mirv_streams record screen enabled 1');
		mirv.exec('mirv_streams record fps 30');
		mirv.exec('mirv_streams record startMovieWav ' + wav);
		log('take ' + name + ' start (startMovieWav ' + wav + ', crosshair ' + crosshair + ')');
		mirv.exec('mirv_streams record start');
	}

	function done(why) {
		if (phase) finish();
		mirv.exec('mirv_fov default');
		mirv.exec('mirv_streams record startMovieWav 1');
		restore();
		log('done: ' + why);
		mark('done');
		go('quit');
	}

	ev.clientFrameStageNotify.on(ID, function (e) {
		try { frameStage(e); } catch (err) { fail('frame', err); }
	});
	ev.cViewRenderSetupView.on(ID, function (e) {
		try { setupView(e); } catch (err) { fail('view', err); }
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
				begin(next);
				if (next === 'A') lock();
				go('watch_' + next);
			} else if (waited > 60000) {
				mark('failed-seek-' + state.substring(5));
				done('seek did not land');
			}
			return;
		}
		if (state.indexOf('watch_') === 0) {
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			if (waited > 120000) { mark('failed-stuck-' + phase); done('phase took too long'); }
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
			go('cheat_read');
			save('spec_autodirector');
			save('cl_obs_interp_enable');
			save('cl_draw_only_deathnotices');
			save('cl_show_observer_crosshair');
			cheatSet();
			return;
		case 'cheat_read':
			if (frames < 5) return;
			cheatRead();
			seek(cfg.start - 64, 'A');
			return;
		case 'quit':
			if (waited < 3000) return;
			ev.clientFrameStageNotify.off(ID);
			ev.cViewRenderSetupView.off(ID);
			ev.recordStart.off(ID);
			ev.recordEnd.off(ID);
			log('quitting');
			mirv.exec('quit');
			return;
		}
	}

	function setupView(e) {
		if (!phase || state.indexOf('watch_') !== 0) return;
		var s = sample(e.currentView);
		if (!s) return;
		var t = s.tick;
		if (phase === 'A') {
			// Find a command that puts the spectator on the wanted player.
			if (acquiredAt < 0) acquire(s, t);
			else if (t >= acquiredAt + 128) {
				finish();
				seek(cfg.start, 'B');
			}
		} else if (phase === 'B') {
			// Seek with no new command: does the target hold?
			if (n === 20) mark('B-after-seek-' + (s.wanted === 1 ? 'held' : 'lost'));
			if (t >= cfg.start + 128) {
				mark('B-end-' + (s.wanted === 1 ? 'held' : 'lost'));
				finish();
				seek(cfg.death - 192, 'C');
			}
		} else if (phase === 'C') {
			// Through the death, with the target put back if the seek lost it.
			if (n === 20 && s.wanted !== 1 && !relocked) {
				relocked = true;
				mark('C-relocked');
				log('target lost after the seek; acquiring again at ' + t);
				reacquire();
			}
			if (t >= cfg.death + 384) done('all phases run');
		}
	}

	// Each step waits STEP frames, then checks the target.
	var STEP = 25, acquiredAt = -1, method = null, tries = 0, lastStep = 0;
	function acquire(s, t) {
		if (n - lastStep < STEP) return;
		lastStep = n;
		if (s.wanted === 1 && method) {
			acquiredAt = t;
			mark('acq-' + method);
			log('on the wanted player with ' + method + ' at ' + t);
			mirv.exec('spec_lock_to_current_player');
			return;
		}
		if (wantIdx < 0) { mark('failed-no-wanted-controller'); done('wanted player not found'); return; }
		if (!method) { method = 'accountid'; if (s.wanted === 1) { acquiredAt = t; mark('acq-accountid'); return; } }
		if (method === 'accountid') { method = 'spec_player-index'; mirv.exec('spec_player ' + wantIdx); return; }
		if (method === 'spec_player-index') { method = 'spec_player-slot'; mirv.exec('spec_player ' + (wantIdx - 1)); return; }
		if (tries < 12) { tries++; method = 'spec_next-' + tries; mirv.exec('spec_next'); return; }
		mark('acq-none');
		acquiredAt = t;
	}
	function reacquire() {
		if (!method || method === 'accountid') lock();
		else if (method === 'spec_player-index') mirv.exec('spec_player ' + wantIdx);
		else if (method === 'spec_player-slot') mirv.exec('spec_player ' + (wantIdx - 1));
		else mirv.exec('spec_lock_to_accountid ' + cfg.account);
	}

	ev.recordStart.on(ID, function (e) { log('recording to ' + e.takeFolder); });
	ev.recordEnd.on(ID, function () { log('take closed'); });

	log('probe loaded');
})();
"#;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        bail!("usage: pov_probe <demo.dem> <steamid64> <from_tick> [<out_dir>]");
    }
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let steamid: u64 = args[1].parse().context("steamid64")?;
    let from: i32 = args[2].parse().context("from_tick")?;
    let account = steamid
        .checked_sub(sightline_core::pov::STEAMID64_BASE)
        .context("not an individual SteamID64")?;

    let loaded = load_or_parse(&demo, default_cache_dir().as_deref())?;
    let tl = loaded.timeline;
    let player = tl
        .players
        .iter()
        .position(|p| p.steamid == Some(steamid))
        .context("no player with that SteamID in the demo")? as u16;
    let death = tl
        .kills
        .iter()
        .filter(|k| k.victim == Some(player) && k.tick >= from)
        .map(|k| k.tick)
        .min()
        .context("the player doesn't die after from_tick")?;
    let life = tl
        .life_at(player, Tick(f64::from(death - 1)))
        .context("no life before the death")?;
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
                .join(format!("pov-probe-{secs}"))
        }
    };
    std::fs::create_dir_all(&out)?;
    let out = std::fs::canonicalize(&out)?;
    let out_s = plain(&out);

    let mut cfg = String::from("{");
    let _ = write!(
        cfg,
        "\"dir\":{},\"demo\":{},\"steamid\":\"{steamid}\",\"account\":{account},\"start\":{start},\"death\":{death},\"cheat_test\":[",
        json(&out_s),
        json(&plain(&demo)),
    );
    for (i, c) in CHEAT_TEST.iter().enumerate() {
        if i > 0 {
            cfg.push(',');
        }
        cfg.push_str(&json(c));
    }
    cfg.push_str("]}");
    let script = out.join("probe.js");
    std::fs::write(&script, SCRIPT.replace("__CFG__", &cfg))?;

    let installs = Installs::locate(&InstallPaths::default())?;
    let mut cmd = Cs2CommandLine::new();
    cmd.push("+mirv_script_load").push_quoted(&plain(&script))?;
    println!("probe folder {}", out.display());
    println!("CS2 command line: {cmd}");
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

struct Row {
    tick: f64,
    mode: f64,
    target: f64,
    fov: f64,
    wanted: f64,
    d_eyes: f64,
    nearest_dist: f64,
    health: f64,
    kind: f64,
}

fn points(dir: &Path, name: &str) -> Result<Vec<CampathPoint>> {
    let xml = std::fs::read_to_string(dir.join(name)).with_context(|| name.to_string())?;
    Ok(read_campath(&xml)?.points)
}

fn rows(dir: &Path, phase: &str) -> Result<Vec<Row>> {
    let obs = points(dir, &format!("obs-{phase}.campath.xml"))?;
    let near = points(dir, &format!("near-{phase}.campath.xml"))?;
    let aux = points(dir, &format!("aux-{phase}.campath.xml"))?;
    Ok(obs
        .iter()
        .zip(&near)
        .zip(&aux)
        .map(|((o, n), a)| Row {
            tick: o.pos[0],
            mode: o.pos[1],
            target: o.pos[2],
            fov: o.fov,
            wanted: n.pos[0],
            d_eyes: n.pos[1],
            nearest_dist: a.pos[0],
            health: a.pos[1],
            kind: a.pos[2],
        })
        .collect())
}

fn report(dir: &Path, start: i32, death: i32) -> Result<()> {
    println!("\n== markers");
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".campath.xml") && !n.contains('-') || n.starts_with("cvar-"))
        .collect();
    names.sort();
    for n in &names {
        println!("  {}", n.trim_end_matches(".campath.xml"));
    }
    let mut states: Vec<(SystemTime, String)> = Vec::new();
    for n in std::fs::read_dir(dir)?.flatten() {
        let name = n.file_name().to_string_lossy().into_owned();
        if ["failed-", "acq-", "B-", "C-"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            println!("  {}", name.trim_end_matches(".campath.xml"));
        }
        if let Some(s) = name.strip_prefix("state-") {
            let at = n.metadata()?.modified()?;
            states.push((at, s.trim_end_matches(".campath.xml").to_string()));
        }
    }
    states.sort();
    let order: Vec<&str> = states.iter().map(|(_, s)| s.as_str()).collect();
    println!("  states reached (last write order): {}", order.join(" > "));
    if let Ok(p) = points(dir, "error.campath.xml") {
        let text: String = p
            .iter()
            .filter_map(|q| char::from_u32(q.pos[0].round() as u32))
            .collect();
        println!("  SCRIPT ERROR: {text}");
    }

    for phase in ["A", "B", "C"] {
        println!("\n== phase {phase} (start {start}, death {death})");
        let rs = match rows(dir, phase) {
            Ok(r) => r,
            Err(e) => {
                println!("  no log: {e:#}");
                continue;
            }
        };
        let Some(first) = rs.first() else {
            println!("  empty");
            continue;
        };
        let last = rs.last().unwrap_or(first);
        println!("  {} frames, ticks {}..{}", rs.len(), first.tick, last.tick);
        // Print each change of (local kind, mode, wanted, alive, observed).
        let key = |r: &Row| (r.kind, r.mode, r.wanted, r.health > 0.0, r.target);
        let mut prev = None;
        let mut shown = 0;
        for r in &rs {
            let k = key(r);
            if prev != Some(k) {
                prev = Some(k);
                shown += 1;
                if shown <= 25 {
                    println!(
                        "  tick {:>6}: local kind {} mode {} target ctrl {} wanted {} hp {} fov {:.1} dEyes {:.2} nearest {:.2}",
                        r.tick,
                        r.kind,
                        r.mode,
                        r.target,
                        r.wanted,
                        r.health,
                        r.fov,
                        r.d_eyes,
                        r.nearest_dist
                    );
                }
            }
        }
        let locked: Vec<&Row> = rs.iter().filter(|r| r.wanted == 1.0).collect();
        if !locked.is_empty() {
            let mut d: Vec<f64> = locked.iter().map(|r| r.d_eyes).collect();
            d.sort_by(f64::total_cmp);
            println!(
                "  on the player: {} of {} frames; view to their eyes median {:.3}, max {:.3}",
                locked.len(),
                rs.len(),
                d[d.len() / 2],
                d[d.len() - 1]
            );
        }
        let mut fovs: Vec<i64> = rs.iter().map(|r| (r.fov * 10.0).round() as i64).collect();
        fovs.dedup();
        println!(
            "  fov sequence: {:?}",
            fovs.iter().map(|f| *f as f64 / 10.0).collect::<Vec<_>>()
        );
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
        let wav = t.join("audio.wav");
        let audio = match wav_seconds(&wav) {
            Some(s) => format!("audio.wav {s:.3} s"),
            None if wav.exists() => "audio.wav (unreadable)".into(),
            None => "no audio.wav".into(),
        };
        println!(
            "  {}: {frames} TGA frames ({:.3} s at 30 fps), {audio}",
            t.file_name().unwrap_or_default().to_string_lossy(),
            frames as f64 / 30.0
        );
    }
    Ok(())
}

/// Length of a PCM WAV file from its `fmt ` and `data` chunks.
fn wav_seconds(path: &Path) -> Option<f64> {
    let b = std::fs::read(path).ok()?;
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let u32_at =
        |i: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?)) };
    let mut i = 12;
    let mut rate = None;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let size = u32_at(i + 4)? as usize;
        if id == b"fmt " {
            rate = u32_at(i + 16);
        } else if id == b"data" {
            return Some(size as f64 / f64::from(rate?));
        }
        i += 8 + size + (size & 1);
    }
    None
}
