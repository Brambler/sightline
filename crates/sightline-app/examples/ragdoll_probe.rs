//! Ragdoll probe (research §30): does CS2 play the same ragdoll every time,
//! and can a mirv-script read it? Run once by a developer. Dev only.
//!
//! **This launches CS2** through HLAE, the same way a render does
//! (`Cs2CommandLine`: windowed, `-insecure`; `+mirv_script_load`; settings
//! snapshot and restore). Tell the owner first.
//!
//! ```text
//! cargo run -p sightline-app --example ragdoll_probe -- <demo.dem> <from_tick> [<deaths>] [<out_dir>]
//! ```
//!
//! It picks the first `deaths` (default 2) deaths after `from_tick` of
//! players with a SteamID, in different rounds, and plays each death in CS2
//! five times ("passes"), roaming with a view returned on the body:
//!
//! - `near1`, `near2`: seek to 3 s before the death, `host_framerate 64`;
//! - `far`: seek to 25 s before, `host_framerate 64`;
//! - `fps128`: seek to 3 s before, `host_framerate 128`;
//! - `after`: seek to 1 s after the death (the ragdoll already falling).
//!
//! In each pass the script latches the dying player's pawn (an entity
//! reference, never looked up again through the controller) and logs, every
//! rendered frame until 10 s after the death: the demo tick and time, the
//! pawn's origin, render eye and health, whether the reference is still
//! valid, the controller's current pawn handle, and every attachment in
//! [`ATTACHMENTS`] (position and rotation). It also notes the classes of
//! entities added around the death and, 0.5 s after it, any entity whose
//! class names a ragdoll. Logs are campath files (the only files a
//! mirv-script can write). The report compares the passes by demo time and
//! names no player, SteamID or demo file. Nothing is recorded to video.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use sightline_core::time::Tick;
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_hlae::campath::{CampathPoint, read_campath};
use sightline_hlae::cmdline::Cs2CommandLine;
use sightline_hlae::guard::{SettingsGuard, default_pending_dir, recover_before_launch};
use sightline_hlae::launch::{InstallPaths, Installs, cs2_running, launch};

/// The agents' attachments (research §24).
const ATTACHMENTS: &[&str] = &[
    "clip_limit",
    "c4",
    "weapon_hand_r",
    "primary",
    "pistol",
    "knife",
    "grenade0",
    "eholster",
];

/// Ragdoll cvars read (never set) at the start, from `client.dll`'s strings.
const CVARS: &[&str] = &[
    "cl_ragdoll_physics_enable",
    "cl_disable_ragdolls",
    "cl_ragdoll_limit",
    "cl_ragdoll_default_scale",
    "cl_player_ragdolls_collide",
    "cl_predict_kill_ragdolls",
    "g_ragdoll_fadespeed",
    "g_ragdoll_lvfadespeed",
    "g_ragdoll_maxcount",
    "g_ragdoll_important_maxcount",
    "ragdoll_gravity_scale",
    "ragdoll_lru_min_age",
];

/// (name, seek ticks relative to the death, host_framerate)
const PASSES: &[(&str, i32, u32)] = &[
    ("near1", -192, 64),
    ("near2", -192, 64),
    ("far", -1600, 64),
    ("fps128", -192, 128),
    ("after", 64, 64),
];

/// Ticks logged after the death.
const AFTER: i32 = 640;
const NONE: f64 = -1e6;
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

const SCRIPT: &str = r#"// Sightline ragdoll probe (dev only).
(function () {
	'use strict';
	var cfg = __CFG__;
	var ID = 'sightline/ragdoll-probe';
	var ev = mirv.events;
	var NONE = -1e6;
	var QI = new AdvancedfxMathQuaternion(1, 0, 0, 0);
	var state = 'start', since = Date.now(), frames = 0;
	var saved = [];
	var pi = -1, pass = null, d = null, ch = null, n = 0, target = 0;
	var pawn = null, latched = false, added = {}, scanned = false, firstInvalid = null, handleSwap = null, firstH = -1;

	function log(m) { mirv.message('[ragdoll] ' + m + '\n'); }
	function mark(name) { new AdvancedfxCampath().save(cfg.dir + '\\' + name.replace(/[^A-Za-z0-9_.+-]/g, '_') + '.campath.xml'); }
	function go(s) { state = s; since = Date.now(); frames = 0; }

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
	function setCvar(name, value) {
		var idx = findCvar(name);
		if (idx === undefined) { mark('missing-' + name); return; }
		new AdvancedfxCVar(idx).value = value;
	}
	function restore() {
		var failed = [];
		for (var i = saved.length - 1; i >= 0; i--) {
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { failed.push(saved[i].name); }
		}
		if (failed.length) mark('not-restored-' + failed.join('-'));
		mark('restored');
	}

	function num(x) { x = Number(x); return isFinite(x) ? x : NONE; }
	function v3(v) {
		if (!v) return null;
		return [num(v.x !== undefined ? v.x : v[0]), num(v.y !== undefined ? v.y : v[1]), num(v.z !== undefined ? v.z : v[2])];
	}
	function put(name, p, fov, q) {
		var a = p || [0, 0, NONE];
		ch[name].add(n * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(a[0], a[1], a[2]), q || QI, fov === undefined ? 90 : fov, false));
	}

	function controller() {
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var sid;
			try { sid = c.getSteamId(); } catch (e) { continue; }
			if (sid === BigInt(d.steamid)) return c;
		}
		return null;
	}

	function seek(tick) {
		target = Math.max(100, tick);
		mirv.exec('demo_gototick ' + target);
		go('seek');
	}
	function landed() {
		var t = mirv.getDemoTick();
		return frames >= 10 && t !== undefined && t >= target - 2 && t <= target + 64;
	}

	function next() {
		pi++;
		if (pi >= cfg.passes.length) { done('all passes'); return; }
		pass = cfg.passes[pi];
		d = cfg.deaths[pass.death];
		seek(d.death + pass.seek);
	}
	function begin() {
		ch = {};
		for (var i = 0; i < cfg.channels.length; i++) ch[cfg.channels[i]] = new AdvancedfxCampath();
		n = 0; pawn = null; latched = false; added = {}; scanned = false; firstInvalid = null; handleSwap = null; firstH = -1;
		setCvar('host_framerate', pass.fps);
		mirv.exec('spec_autodirector 0');
		mirv.exec('spec_mode 4');
		log('pass ' + pass.tag + ' at tick ' + mirv.getDemoTick());
		go('watch');
	}
	function finish() {
		var ok = true;
		for (var i = 0; i < cfg.channels.length; i++) ok = ch[cfg.channels[i]].save(cfg.dir + '\\' + cfg.channels[i] + '-' + pass.tag + '.campath.xml') && ok;
		for (var k in added) mark('add-' + pass.tag + '-' + k + '-' + added[k]);
		mark('pass-' + pass.tag + '-frames' + n + (latched ? '' : '-nopawn') + '-invalid' + firstInvalid + '-swap' + handleSwap + (ok ? '' : '-unsaved'));
		ch = null;
	}
	function done(why) {
		if (ch) finish();
		restore();
		log('done: ' + why);
		mark('done');
		go('quit');
	}

	ev.addEntity.on(ID, function (e) {
		try {
			if (state !== 'watch') return;
			var t = mirv.getDemoTick();
			if (t === undefined || t < d.death - 8 || t > d.death + cfg.after) return;
			var k = 'unknown';
			try { k = e.entity.getClassName() + '_' + (e.entity.getClientClassName() || 'none'); } catch (err) {}
			added[k] = (added[k] || 0) + 1;
		} catch (err) { fail('add', err); }
	});
	ev.clientFrameStageNotify.on(ID, function (e) {
		try { frameStage(e); } catch (err) { fail('frame', err); }
	});
	ev.cViewRenderSetupView.on(ID, function (e) {
		try { return view(e); } catch (err) { fail('view', err); }
		return undefined;
	});

	function frameStage(e) {
		if (e.curStage !== 5 || e.isBefore) return;
		frames++;
		var waited = Date.now() - since;
		switch (state) {
		case 'start':
			if (frames < 30) return;
			for (var i = 0; i < cfg.cvars.length; i++) {
				var idx = findCvar(cfg.cvars[i]);
				var val = 'missing';
				if (idx !== undefined) {
					try { val = String(new AdvancedfxCVar(idx).value); } catch (err) { val = 'unreadable'; }
				}
				mark('cvar-' + cfg.cvars[i] + '-' + val);
			}
			mirv.exec('playdemo "' + cfg.demo + '"');
			go('wait_demo');
			return;
		case 'wait_demo':
			if (!mirv.isPlayingDemo() || mirv.getDemoTick() === undefined) {
				if (waited > 120000) { mark('failed-demo'); done('demo did not start'); }
				return;
			}
			save('host_framerate');
			save('spec_autodirector');
			next();
			return;
		case 'seek':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			if (landed()) begin();
			else if (waited > 90000) { mark('failed-seek-' + pass.tag); pi = cfg.passes.length; done('seek did not land'); }
			return;
		case 'watch':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			if (waited > 240000) { mark('failed-stuck-' + pass.tag); finish(); next(); }
			return;
		case 'quit':
			if (waited < 3000) return;
			ev.clientFrameStageNotify.off(ID);
			ev.cViewRenderSetupView.off(ID);
			ev.addEntity.off(ID);
			mirv.exec('quit');
			return;
		}
	}

	function view(e) {
		if (state !== 'watch') return undefined;
		var tick = mirv.getDemoTick(), time = mirv.getDemoTime();
		if (tick === undefined || time === undefined) return undefined;
		if (tick > d.death + cfg.after) { finish(); next(); return undefined; }
		var c = controller();
		var h = c ? c.getPlayerPawnHandle() : -1;
		if (!latched && c) {
			var hi = mirv.isHandleValid(h) ? mirv.getHandleEntryIndex(h) : -1;
			var p = hi >= 0 ? mirv.getEntityFromIndex(hi) : null;
			if (p && p.isPlayerPawn()) {
				pawn = p; latched = true; firstH = h;
				mark('latch-' + pass.tag + '-rel' + (tick - d.death) + '-hp' + p.getHealth());
			}
		}
		if (latched && h !== firstH && handleSwap === null) handleSwap = tick - d.death;
		put('t', [tick, time, e.curTime], pass.fps);
		put('ctl', [mirv.isHandleValid(h) ? mirv.getHandleEntryIndex(h) : -1, mirv.isHandleValid(h) ? mirv.getHandleSerialNumber(h) : -1, h === firstH ? 1 : 0]);
		var valid = pawn !== null && pawn.isValid();
		if (latched && !valid && firstInvalid === null) firstInvalid = tick - d.death;
		if (valid) {
			put('org', v3(pawn.getOrigin()), pawn.getHealth());
			put('eye', v3(pawn.getRenderEyeOrigin()));
			for (var i = 0; i < cfg.atts.length; i++) {
				var a = null;
				try { a = pawn.getAttachment(cfg.atts[i]); } catch (err) { a = null; }
				if (a) {
					var q = a.angles;
					put('a' + i, v3(a.position), 90, new AdvancedfxMathQuaternion(q.w, q.x, q.y, q.z));
				} else put('a' + i, null);
			}
		} else {
			put('org', null, -1);
			put('eye', null);
			for (var i = 0; i < cfg.atts.length; i++) put('a' + i, null);
		}
		if (!scanned && tick >= d.death + 32) {
			scanned = true;
			var top = mirv.getHighestEntityIndex();
			for (var i = 1; i <= top; i++) {
				var x = mirv.getEntityFromIndex(i);
				if (!x) continue;
				var cn = '', ccn = '';
				try { cn = x.getClassName() || ''; ccn = x.getClientClassName() || ''; } catch (err) { continue; }
				if (/agdoll/i.test(cn + ccn)) {
					var o = v3(x.getOrigin());
					var dd = o ? Math.sqrt(Math.pow(o[0] - d.pos[0], 2) + Math.pow(o[1] - d.pos[1], 2)) : -1;
					var hd = null;
					try { hd = x.getAttachment('clip_limit'); } catch (err) {}
					mark('scan-' + pass.tag + '-' + cn + '_' + ccn + '-dist' + Math.round(dd) + (hd ? '-head' : '-nohead'));
				}
			}
			mark('scan-' + pass.tag + '-top' + top);
		}
		n++;
		return { x: d.pos[0] - 130, y: d.pos[1], z: d.pos[2] + 120, rX: 40, rY: 0, rZ: 0, fov: 90 };
	}
})();
"#;

struct Death {
    steamid: u64,
    tick: i32,
    pos: [f64; 3],
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        bail!("usage: ragdoll_probe <demo.dem> <from_tick> [<deaths>] [<out_dir>]");
    }
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let from: i32 = args[1].parse().context("from_tick")?;
    let want: usize = args.get(2).map_or(Ok(2), |s| s.parse())?;
    let tl = load_or_parse(&demo, default_cache_dir().as_deref())?.timeline;
    let rate = tl.tick_rate().hz();

    // Deaths of players with a SteamID who lived 400+ ticks, one per round.
    let mut deaths: Vec<Death> = Vec::new();
    let mut rounds_used = Vec::new();
    for k in tl.kills.iter().filter(|k| k.tick >= from) {
        let Some(v) = k.victim else { continue };
        let Some(id) = tl.players[usize::from(v)].steamid else {
            continue;
        };
        let round = tl
            .rounds
            .iter()
            .position(|r| r.start_tick.unwrap_or(0) <= k.tick && k.tick <= r.end_tick);
        if rounds_used.contains(&round) {
            continue;
        }
        let Some(d) = tl.death_of(v, k.tick - 1, Tick(f64::from(k.tick))) else {
            continue;
        };
        let Some(life) = tl.life_at(v, Tick(f64::from(k.tick - 1))) else {
            continue;
        };
        if k.tick - life.start < 400 {
            continue;
        }
        rounds_used.push(round);
        deaths.push(Death {
            steamid: id,
            tick: d.tick,
            pos: d.pos,
        });
        if deaths.len() == want {
            break;
        }
    }
    if deaths.is_empty() {
        bail!("no suitable death after from_tick");
    }
    for (i, d) in deaths.iter().enumerate() {
        println!("death {i}: tick {}", d.tick);
    }

    let out = match args.get(3) {
        Some(d) => PathBuf::from(d),
        None => {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            std::env::temp_dir()
                .join("Sightline")
                .join(format!("ragdoll-probe-{secs}"))
        }
    };
    std::fs::create_dir_all(&out)?;
    let out = std::fs::canonicalize(&out)?;

    let list = |items: &[&str]| {
        let quoted: Vec<String> = items.iter().map(|s| json(s)).collect();
        format!("[{}]", quoted.join(","))
    };
    let mut channels = vec!["t".to_string(), "ctl".into(), "org".into(), "eye".into()];
    channels.extend((0..ATTACHMENTS.len()).map(|i| format!("a{i}")));
    let channels: Vec<&str> = channels.iter().map(String::as_str).collect();
    let mut ds = Vec::new();
    for d in &deaths {
        ds.push(format!(
            "{{\"steamid\":\"{}\",\"death\":{},\"pos\":[{},{},{}]}}",
            d.steamid, d.tick, d.pos[0], d.pos[1], d.pos[2]
        ));
    }
    let mut ps = Vec::new();
    for i in 0..deaths.len() {
        for (name, seek, fps) in PASSES {
            ps.push(format!(
                "{{\"tag\":\"d{i}-{name}\",\"death\":{i},\"seek\":{seek},\"fps\":{fps}}}"
            ));
        }
    }
    let mut cfg = String::new();
    let _ = write!(
        cfg,
        "{{\"dir\":{},\"demo\":{},\"after\":{AFTER},\"atts\":{},\"cvars\":{},\"channels\":{},\"deaths\":[{}],\"passes\":[{}]}}",
        json(&plain(&out)),
        json(&plain(&demo)),
        list(ATTACHMENTS),
        list(CVARS),
        list(&channels),
        ds.join(","),
        ps.join(","),
    );
    let script = out.join("probe.js");
    std::fs::write(&script, SCRIPT.replace("__CFG__", &cfg))?;

    if std::env::var_os("SIGHTLINE_PROBE_REPORT_ONLY").is_none() {
        let installs = Installs::locate(&InstallPaths::default())?;
        let mut cmd = Cs2CommandLine::new();
        cmd.push("+mirv_script_load").push_quoted(&plain(&script))?;
        println!("probe folder {}", out.display());
        // Put back what an earlier Sightline left first (refused while a
        // CS2 runs), so the snapshot is of the user's own settings.
        recover_before_launch(&default_pending_dir())?;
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
    }
    report(&out, &deaths, rate)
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

/// One pass: per frame, the demo time and each channel's point.
struct Pass {
    time: Vec<f64>,
    tick: Vec<f64>,
    chans: Vec<Vec<CampathPoint>>,
}

impl Pass {
    fn read(dir: &Path, tag: &str) -> Result<Self> {
        let t = points(dir, &format!("t-{tag}.campath.xml"))?;
        let mut chans = vec![
            points(dir, &format!("org-{tag}.campath.xml"))?,
            points(dir, &format!("eye-{tag}.campath.xml"))?,
        ];
        for i in 0..ATTACHMENTS.len() {
            chans.push(points(dir, &format!("a{i}-{tag}.campath.xml"))?);
        }
        Ok(Self {
            time: t.iter().map(|p| p.pos[1]).collect(),
            tick: t.iter().map(|p| p.pos[0]).collect(),
            chans,
        })
    }
    /// Channel `c`'s position at demo time `s`, linear between frames.
    fn at(&self, c: usize, s: f64) -> Option<[f64; 3]> {
        let i = self.time.partition_point(|&t| t <= s);
        if i == 0 || i >= self.time.len() {
            return None;
        }
        let (a, b) = (&self.chans[c][i - 1], &self.chans[c][i]);
        if a.pos[2] == NONE || b.pos[2] == NONE {
            return None;
        }
        let (ta, tb) = (self.time[i - 1], self.time[i]);
        let f = if tb > ta { (s - ta) / (tb - ta) } else { 0.0 };
        Some(std::array::from_fn(|k| {
            a.pos[k] + (b.pos[k] - a.pos[k]) * f
        }))
    }
    /// The last demo time with channel `c` present.
    fn last(&self, c: usize) -> Option<f64> {
        (0..self.time.len().min(self.chans[c].len()))
            .rev()
            .find(|&i| self.chans[c][i].pos[2] != NONE)
            .map(|i| self.time[i])
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn report(dir: &Path, deaths: &[Death], rate: f64) -> Result<()> {
    println!("\n== markers");
    let mut names: Vec<String> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter_map(|n| n.strip_suffix(".campath.xml").map(str::to_string))
        .filter(|n| {
            [
                "cvar-", "add-", "scan-", "latch-", "pass-", "failed", "missing", "not-",
                "restored", "done",
            ]
            .iter()
            .any(|p| n.starts_with(p))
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
    let mut chan_names = vec!["origin".to_string(), "eye".into()];
    chan_names.extend(ATTACHMENTS.iter().map(|s| (*s).to_string()));
    for (i, d) in deaths.iter().enumerate() {
        let t0 = f64::from(d.tick) / rate;
        // The first of near1/near2 that saw the body after the death (the
        // first pass after loading the demo can lose its pawn reference).
        let found = ["near1", "near2"].into_iter().find_map(|tag| {
            let p = Pass::read(dir, &format!("d{i}-{tag}")).ok()?;
            (p.last(2)? > t0 + 1.0).then_some((tag, p))
        });
        let Some((base_tag, base)) = found else {
            println!("\n== death {i}: no near logs with the body");
            continue;
        };
        println!("\n== death {i} (times from the death), base {base_tag}");
        // Head and origin relative to the death spot, per pass, over time.
        for (tag, ..) in PASSES {
            let Ok(p) = Pass::read(dir, &format!("d{i}-{tag}")) else {
                continue;
            };
            let mut line = format!("  {tag:<7} head:");
            for s in [-0.1, 0.0, 0.1, 0.25, 0.5, 1.0, 1.5, 2.0, 3.0, 5.0, 9.0] {
                match p.at(2, t0 + s) {
                    Some(h) => {
                        let _ = write!(
                            line,
                            " {s:+}s({:.0},{:.0},{:.0})",
                            h[0] - d.pos[0],
                            h[1] - d.pos[1],
                            h[2] - d.pos[2]
                        );
                    }
                    None => {
                        let _ = write!(line, " {s:+}s(-)");
                    }
                }
            }
            if let Some(o) = p.at(0, t0 + 3.0) {
                let _ = write!(
                    line,
                    " | origin@3s ({:.1},{:.1},{:.1})",
                    o[0] - d.pos[0],
                    o[1] - d.pos[1],
                    o[2] - d.pos[2]
                );
            }
            println!("{line}");
        }
        println!(
            "  base: {} frames, ticks {:.0}..{:.0}",
            base.time.len(),
            base.tick.first().unwrap_or(&0.0),
            base.tick.last().unwrap_or(&0.0)
        );
        for (c, name) in chan_names.iter().enumerate() {
            if let Some(l) = base.last(c) {
                let at = |s: f64| base.at(c, t0 + s);
                let fall = match (at(0.0), at(3.0)) {
                    (Some(a), Some(b)) => {
                        format!("moved {:.1} u (dz {:+.1}) 0→3 s", dist(a, b), b[2] - a[2])
                    }
                    _ => "-".into(),
                };
                println!("  {name:<14} present until {:+.2} s; {fall}", l - t0);
            } else {
                println!("  {name:<14} never present");
            }
        }
        for (other, ..) in PASSES.iter().filter(|p| p.0 != base_tag) {
            let Ok(p) = Pass::read(dir, &format!("d{i}-{other}")) else {
                println!("  {other}: no logs");
                continue;
            };
            let mut line = format!("  vs {other:<7}");
            for (c, name) in chan_names
                .iter()
                .enumerate()
                .filter(|(c, _)| [0, 2, 3, 4].contains(c))
            {
                let mut diffs = Vec::new();
                for (k, &s) in base.time.iter().enumerate() {
                    if s < t0 || s > t0 + 3.0 || base.chans[c][k].pos[2] == NONE {
                        continue;
                    }
                    if let Some(q) = p.at(c, s) {
                        diffs.push(dist(base.chans[c][k].pos, q));
                    }
                }
                diffs.sort_by(f64::total_cmp);
                if diffs.is_empty() {
                    let _ = write!(line, " | {name}: -");
                } else {
                    let p95 = diffs[(diffs.len() * 95 / 100).min(diffs.len() - 1)];
                    let _ = write!(
                        line,
                        " | {name}: n{} med {:.2} p95 {:.2} max {:.2}",
                        diffs.len(),
                        diffs[diffs.len() / 2],
                        p95,
                        diffs[diffs.len() - 1]
                    );
                }
            }
            println!("{line}");
        }
    }
    Ok(())
}
