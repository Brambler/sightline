//! Crosshair and world-look probe (research §23.7), run once by a developer.
//! Dev only.
//!
//! **This launches CS2** through HLAE, the same way a render does
//! (`Cs2CommandLine`: windowed, `-insecure`; `+mirv_script_load`; settings
//! snapshot, and every saved settings file put back afterwards whatever
//! happened). Tell the owner first.
//!
//! ```text
//! cargo run -p sightline-app --example look_probe -- <demo.dem> [<tick>] [<out_dir>]
//! ```
//!
//! It picks a living player with a SteamID at `tick` (default: 15 s after
//! the second round's freeze time), gets onto their eyes with
//! `spec_player <controller index>`, and then for each variant below sets its
//! leaves the eyes, replays the same stretch of the demo (a paused demo shows
//! no change), sets the variant's commands, gets back onto the player (the
//! render script's order: seek, look, `spec_player`), reads back the cvars
//! it touched,
//! records a few frames (`mirv_streams`), and puts the cvars back:
//!
//! - crosshair: `cl_show_observer_crosshair` 2 and 0, a crosshair set by
//!   cvars, and two share codes built here (`apply_crosshair_code`), with
//!   every crosshair cvar read back after each code;
//! - look: each fog, sky, post-processing, exposure and DOF cvar of §23.4-23.6,
//!   once as is and once after `mirv_cvar_unhide_all` and
//!   `mirv_cvar_unlock_sv_cheats`.
//!
//! The script's log is written as a campath (the only file a mirv-script can
//! write), one character per point, and printed here with each take's
//! difference from its pass's baseline frame (whole frame, and the centre
//! where the crosshair is). The log names no player, SteamID or demo file;
//! the takes' frames show the game: check them locally only.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use sightline_core::time::Tick;
use sightline_core::{CameraKey, CameraPath, QEulerAngles};
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_hlae::campath::{read_campath, write_campath};
use sightline_hlae::cmdline::Cs2CommandLine;
use sightline_hlae::guard::SettingsGuard;
use sightline_hlae::launch::{InstallPaths, Installs, cs2_running, launch};

const TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Every crosshair cvar of §23.1, saved before and read back after a code.
const CROSSHAIR: &[&str] = &[
    "cl_crosshairstyle",
    "cl_crosshair_length",
    "cl_crosshair_gap",
    "cl_crosshair_thickness",
    "cl_crosshair_screen_height",
    "cl_crosshaircolor_r",
    "cl_crosshaircolor_g",
    "cl_crosshaircolor_b",
    "cl_crosshaircolor_a",
    "cl_crosshairoutline_r",
    "cl_crosshairoutline_g",
    "cl_crosshairoutline_b",
    "cl_crosshairoutline_a",
    "cl_crosshair_drawoutline",
    "cl_crosshair_t",
    "cl_crosshairdot",
    "cl_crosshair_recoil",
    "cl_crosshair_dynamic_splitdist",
    "cl_crosshair_dynamic_splitalpha_innermod",
    "cl_crosshair_dynamic_splitalpha_outermod",
    "cl_crosshair_dynamic_maxdist_splitratio",
    "cl_crosshair_dynamic_spread_limit",
    "cl_ironsight_dot_scale",
    "cl_ironsight_usecrosshaircolor",
    "cl_show_observer_crosshair",
];

/// Look variants: a name and the commands that set it. Every cvar named in
/// the commands is saved first, read back after, and put back.
const LOOK: &[(&str, &[&str])] = &[
    ("sky-off", &["r_drawskybox 0"]),
    ("blank-world", &["r_drawblankworld 1"]),
    ("fog-enable-0", &["fog_enable 0"]),
    (
        "fog-override-red",
        &[
            "fog_override_enable 1",
            "fog_override_color 255 0 0 255",
            "fog_override_start 0",
            "fog_override_end 600",
            "fog_override_max_density 1",
            "fog_override_exponent 1",
        ],
    ),
    (
        "fog-client-red",
        &[
            "fog_override 1",
            "fog_color 255 0 0",
            "fog_start 0",
            "fog_end 600",
            "fog_maxdensity 1",
        ],
    ),
    ("volume-fog-0", &["r_csgo_enable_volume_fog 0"]),
    ("cubemap-fog-0", &["r_csgo_enable_cubemap_fog 0"]),
    ("gradient-fog-0", &["r_csgo_enable_gradient_fog 0"]),
    ("player-fog-x0.1", &["r_player_fog_distance_multiplier 0.1"]),
    ("postprocess-0", &["r_csgo_postprocess_enable 0"]),
    ("cl-disable-pp", &["cl_disable_postprocessing 1"]),
    ("tonemapping-0", &["r_csgo_enable_tonemapping 0"]),
    (
        "colorcorrection-0",
        &["r_csgo_render_post_colorcorrection 0"],
    ),
    ("cc-entities-off", &["mat_colcorrection_disableentities 1"]),
    ("bloom-0", &["r_csgo_render_post_bloom 0"]),
    ("bloom-strength-8", &["r_csgo_render_post_bloom_strength 8"]),
    ("effects-bloom-0", &["r_csgo_effects_bloom 0"]),
    ("film-grain-0", &["r_csgo_render_post_film_grain 0"]),
    ("local-contrast-0", &["r_csgo_render_post_local_contrast 0"]),
    ("fxaa-0", &["r_csgo_render_post_fxaa 0"]),
    ("ssao-0", &["r_ssao 0"]),
    (
        "exposure-fixed-3",
        &["mat_tonemap_force_min 3", "mat_tonemap_force_max 3"],
    ),
    ("exposure-scale-3", &["mat_tonemap_force_scale 3"]),
    (
        "dof-override",
        &[
            "r_dof_override 1",
            "r_dof_override_near_blurry 0",
            "r_dof_override_near_crisp 40",
            "r_dof_override_far_crisp 150",
            "r_dof_override_far_blurry 500",
        ],
    ),
    ("mirror-h", &["r_csgo_render_post_mirror_horizontal 1"]),
];

/// The base every variant starts from: crosshair and kill feed only, the
/// observed player's own crosshair.
const BASE: &[&str] = &[
    "cl_draw_only_deathnotices 1",
    "cl_show_observer_crosshair 2",
];

const SCRIPT: &str = r#"// Sightline crosshair and look probe (dev only).
(function () {
	'use strict';
	var cfg = __CFG__;
	var ID = 'sightline/look-probe';
	var ev = mirv.events;
	var want = BigInt(cfg.steamid), wantIdx = -1;
	var state = 'start', since = Date.now(), frames = 0;
	var saved = [], lines = [], vi = 0, takes = 0, lastStep = 0, onPlayer = 0, t0 = 0;

	function log(m) { mirv.message('[look] ' + m + '\n'); lines.push(m); }
	// The fixed camera for `cam` variants (looking up from the player's
	// eyes, so the sky is in the frame), and the sky's defaults (§23.9).
	var cam = null;
	// HLAE drives the view from its main campath only; a `new
	// AdvancedfxCampath()` is just data (the render script uses this too).
	if (cfg.cam) { cam = mirv.getMainCampath(); cam.enabled = false; cam.clear(); if (!cam.load(cfg.cam)) { log('camera campath did not load'); cam = null; } }
	function skyReset() {
		mirv.exec('mirv_sky material default');
		mirv.exec('mirv_sky color default');
		mirv.exec('mirv_sky clouds color default');
		mirv.exec('mirv_sky clouds draw 1');
	}
	function camOff() { if (cam) cam.enabled = false; }
	function camClear() { if (cam) { cam.enabled = false; cam.clear(); } }
	function mark(name) { new AdvancedfxCampath().save(cfg.dir + '\\' + name + '.campath.xml'); }
	function go(s) { state = s; since = Date.now(); frames = 0; }

	// The log, one character code per point (decoded by the Rust side).
	function flush() {
		try {
			var s = lines.join('\n');
			var cp = new AdvancedfxCampath();
			var id = new AdvancedfxMathQuaternion(1, 0, 0, 0);
			for (var i = 0; i < s.length; i++)
				cp.add(i * 0.01, new AdvancedfxCampathValue(new AdvancedfxMathVector3(s.charCodeAt(i), 0, 0), id, 90, false));
			cp.save(cfg.dir + '\\log.campath.xml');
		} catch (e) {}
	}

	var failedOnce = false;
	function fail(where, err) {
		if (failedOnce) return;
		failedOnce = true;
		log('ERROR ' + where + ' in state ' + state + ': ' + String(err) + ' | ' + String(err && err.stack ? err.stack : ''));
		try { done('error'); } catch (e) { flush(); go('quit'); }
	}

	function findCvar(name) {
		try { return AdvancedfxCVar.getIndexFromName(name); } catch (e) { return undefined; }
	}
	function show(v) {
		if (typeof v === 'bigint') return v.toString();
		if (typeof v === 'number') return String(Math.round(v * 10000) / 10000);
		if (Array.isArray(v)) return v.map(show).join(' ');
		return String(v);
	}
	// Save a cvar's value once, before anything changes it.
	function save(name) {
		var idx = findCvar(name);
		if (idx === undefined) return 'missing';
		for (var i = 0; i < saved.length; i++) if (saved[i].idx === idx) return 'ok';
		var v;
		try { v = new AdvancedfxCVar(idx).value; } catch (e) { return 'unreadable'; }
		saved.push({ name: name, idx: idx, value: v });
		return 'ok';
	}
	function read(name) {
		var idx = findCvar(name);
		if (idx === undefined) return '<missing>';
		try { return show(new AdvancedfxCVar(idx).value); } catch (e) { return '<unreadable>'; }
	}
	function savedValue(name) {
		for (var i = 0; i < saved.length; i++) if (saved[i].name === name) return show(saved[i].value);
		return '<not saved>';
	}
	function putBack() {
		var failed = [];
		for (var i = saved.length - 1; i >= 0; i--) {
			try { new AdvancedfxCVar(saved[i].idx).value = saved[i].value; } catch (e) { failed.push(saved[i].name); }
		}
		if (failed.length) log('could not put back: ' + failed.join(', '));
		return failed.length === 0;
	}
	function cvarOf(cmd) { return cmd.split(' ')[0]; }

	function pawnOf(c) {
		var h = c.getPlayerPawnHandle();
		return mirv.isHandleValid(h) ? mirv.getEntityFromIndex(mirv.getHandleEntryIndex(h)) : null;
	}
	// Is the spectator in eyes mode on the wanted player's pawn?
	function onWanted() {
		wantIdx = -1;
		for (var i = 1; i <= 64; i++) {
			var c = mirv.getEntityFromIndex(i);
			if (!c || !c.isPlayerController()) continue;
			var sid;
			try { sid = c.getSteamId(); } catch (e) {}
			if (sid === want) wantIdx = i;
		}
		if (wantIdx < 0) return false;
		var l = mirv.getEntityFromSplitScreenPlayer(0);
		var lp = l && l.isPlayerController() ? pawnOf(l) : (l && l.isPlayerPawn() ? l : null);
		if (!lp) return false;
		var th = lp.getObserverTargetHandle();
		var wp = mirv.getEntityFromIndex(wantIdx).getPlayerPawnHandle();
		return lp.getObserverMode() === 2 && mirv.isHandleValid(th) && mirv.isHandleValid(wp) &&
			mirv.getHandleEntryIndex(th) === mirv.getHandleEntryIndex(wp);
	}

	function base() { for (var i = 0; i < cfg.base.length; i++) mirv.exec(cfg.base[i]); }

	function done(why) {
		mirv.exec('mirv_streams record end');
		camClear();
		if (cfg.cam) skyReset();
		var ok = putBack();
		mirv.exec('mirv_streams record startMovieWav 1');
		log('done: ' + why);
		flush();
		if (ok) mark('restored');
		mark('done');
		go('quit');
	}

	// Stage 5 stops while the demo is paused (the first run froze on
	// `demo_pause`); FRAME_RENDER_PASS (12, prop.d.ts) runs for every frame
	// drawn. Stage 5 drives the script only until a render pass is seen.
	var renderPass = false, lastFlush = 0;
	// Campath time is the view event's `curTime` less the offset (the render
	// script's way); keep the camera on the demo clock while it is on.
	var camLogged = false;
	ev.cViewRenderSetupView.on(ID, function (e) {
		if (!cam || !cam.enabled) return undefined;
		var dt = mirv.getDemoTime();
		if (dt === undefined) return undefined;
		if (!camLogged) {
			camLogged = true;
			log('  cam: view curTime - mirv.getCurTime() = ' + (e.curTime - mirv.getCurTime()).toFixed(4) +
				', campath t before = ' + (e.curTime - cam.offset).toFixed(3) + ', demo time ' + dt.toFixed(3));
		}
		cam.offset = e.curTime - dt;
		return undefined;
	});
	ev.clientFrameStageNotify.on(ID, function (e) {
		if (e.isBefore) return;
		if (e.curStage === 12) renderPass = true;
		else if (e.curStage !== 5 || renderPass) return;
		try { frame(); } catch (err) { fail('frame', err); }
		// Keep the log on disk current, so a stuck run still says where.
		if (Date.now() - lastFlush > 5000) { lastFlush = Date.now(); flush(); }
	});

	function frame() {
		frames++;
		var waited = Date.now() - since;
		var v = cfg.variants[vi];
		switch (state) {
		case 'start':
			if (frames < 30) return;
			mirv.exec('playdemo "' + cfg.demo + '"');
			go('wait_demo');
			return;
		case 'wait_demo':
			if (!mirv.isPlayingDemo() || mirv.getDemoTick() === undefined) {
				if (waited > 120000) done('demo did not start');
				return;
			}
			log('demo playing');
			var all = cfg.save.concat(['spec_autodirector', 'cl_obs_interp_enable', 'cl_draw_only_deathnotices']);
			for (var i = 0; i < all.length; i++) {
				var r = save(all[i]);
				if (r !== 'ok') log('save ' + all[i] + ': ' + r);
			}
			mirv.exec('mirv_streams record name "' + cfg.dir + '\\takes"');
			mirv.exec('mirv_streams record screen enabled 1');
			mirv.exec('mirv_streams record fps 30');
			mirv.exec('mirv_streams record startMovieWav 0');
			mirv.exec('demo_gototick ' + cfg.tick);
			go('seek');
			return;
		case 'seek':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var t = mirv.getDemoTick();
			if (frames >= 10 && t !== undefined && t >= cfg.tick - 2 && t <= cfg.tick + 64) {
				mirv.exec('spec_autodirector 0');
				mirv.exec('cl_obs_interp_enable 0');
				go('acquire');
			} else if (waited > 60000) done('seek did not land');
			return;
		case 'acquire':
			if (onWanted()) {
				if (++onPlayer >= 30) {
					mirv.exec('spec_lock_to_current_player');
					t0 = mirv.getDemoTick();
					log('on the player at tick ' + t0);
					base();
					go('settle');
				}
				return;
			}
			onPlayer = 0;
			if (frames - lastStep >= 25 || lastStep === 0) {
				lastStep = frames;
				mirv.exec('spec_mode 2');
				if (wantIdx >= 0) mirv.exec('spec_player ' + wantIdx);
			}
			if (waited > 60000) done('could not get onto the player');
			return;
		case 'settle':
			if (frames < 60) return;
			go('apply');
			return;
		case 'apply':
			if (!v) { done('all variants run'); return; }
			// The render script's order (script.rs arm()): seek, then the
			// look, then spec_player. Leave the eyes first so the spectator
			// target changes for every variant. A paused demo doesn't show
			// cvar changes (run 2): replay the same stretch and record it
			// while playing.
			mirv.exec('spec_mode 3');
			mirv.exec('demo_gototick ' + t0);
			go('wait_seek');
			return;
		case 'wait_seek':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var at = mirv.getDemoTick();
			if (waited > 60000) { log('variant ' + v.name + ' skipped: seek did not land'); vi++; go('between'); return; }
			if (frames < 10 || at === undefined || at < t0 || at > t0 + 64) return;
			var notes = [];
			for (var j = 0; j < v.cmds.length; j++) {
				var c = v.cmds[j];
				if (c.indexOf('mirv_') === 0 || c.indexOf('apply_crosshair_code') === 0) { mirv.exec(c); continue; }
				var s = save(cvarOf(c));
				if (s !== 'ok') notes.push(cvarOf(c) + ' ' + s);
				mirv.exec(c);
			}
			log('variant ' + v.name + (notes.length ? ' (' + notes.join(', ') + ')' : ''));
			mirv.exec('spec_mode 2');
			if (wantIdx >= 0) mirv.exec('spec_player ' + wantIdx);
			onPlayer = 0;
			go('wait_set');
			return;
		case 'wait_set':
			if (mirv.isDemoPaused()) mirv.exec('demo_resume');
			var now = mirv.getDemoTick();
			if (onWanted()) onPlayer++;
			else {
				onPlayer = 0;
				if (frames % 25 === 0) { mirv.exec('spec_mode 2'); if (wantIdx >= 0) mirv.exec('spec_player ' + wantIdx); }
			}
			if (waited > 60000 || (now !== undefined && now > t0 + 320)) {
				log('  skipped: not back on the player in time (tick ' + now + ')');
				if (cfg.cam) skyReset();
				if (!putBack()) log('  (put back incomplete)');
				base();
				vi++;
				go('between');
				return;
			}
			if (onPlayer < 20 || now === undefined || now < t0 + 96) return;
			var names = v.read.slice();
			for (var k = 0; k < v.cmds.length; k++) {
				var n = cvarOf(v.cmds[k]);
				if (n.indexOf('mirv_') !== 0 && n !== 'apply_crosshair_code' && names.indexOf(n) < 0) names.push(n);
			}
			for (var m = 0; m < names.length; m++)
				log('  ' + names[m] + ': ' + savedValue(names[m]) + ' -> ' + read(names[m]));
			takes++;
			log('  take ' + takes + ' ' + v.name + ' at tick ' + now + (onWanted() ? '' : ' (NOT on the player)'));
			if (v.cam) {
				if (!cam) log('  (no camera: POV instead)');
				else { cam.offset = mirv.getCurTime() - mirv.getDemoTime(); camLogged = false; cam.enabled = true; }
			}
			mirv.exec('mirv_streams record start');
			go('recording');
			return;
		case 'recording':
			if (frames < (v.cam ? 10 : 6)) return;
			mirv.exec('mirv_streams record end');
			camOff();
			if (cfg.cam && !v.keep) skyReset();
			if (!putBack()) log('  (put back incomplete)');
			base();
			flush();
			vi++;
			go('between');
			return;
		case 'between':
			if (frames < 10) return;
			go('apply');
			return;
		case 'quit':
			if (waited < 3000) return;
			ev.clientFrameStageNotify.off(ID);
			ev.cViewRenderSetupView.off(ID);
			mirv.exec('quit');
			return;
		}
	}

	log('probe loaded');
	flush();
})();
"#;

/// One variant for the script.
struct Variant {
    name: String,
    cmds: Vec<String>,
    read: Vec<String>,
    /// Record through the fixed camera looking up, not the player's eyes.
    cam: bool,
    /// Leave the sky as this variant set it for the next one (to see if it
    /// survives the next variant's `demo_gototick`).
    keep: bool,
}

fn variant(name: &str, cmds: &[&str], read: &[&str]) -> Variant {
    Variant {
        name: name.into(),
        cmds: cmds.iter().map(|s| s.to_string()).collect(),
        read: read.iter().map(|s| s.to_string()).collect(),
        cam: false,
        keep: false,
    }
}

/// A sky variant (research §23.9): `-cam` through the camera looking up,
/// `-pov` through the player's eyes.
fn sky(name: &str, cmds: &[&str], cam: bool) -> Variant {
    let suffix = if cam { "cam" } else { "pov" };
    Variant {
        cam,
        ..variant(&format!("{name}-{suffix}"), cmds, &[])
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        bail!("usage: look_probe <demo.dem> [<tick>] [<out_dir>]");
    }
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let loaded = load_or_parse(&demo, default_cache_dir().as_deref())?;
    let tl = loaded.timeline;
    let tick: i32 = match args.get(1) {
        Some(t) => t.parse().context("tick")?,
        None => {
            let r = tl
                .rounds
                .iter()
                .filter_map(|r| r.freeze_end_tick)
                .nth(1)
                .context("no second round")?;
            r + 15 * 64
        }
    };
    // The player with a SteamID who stays alive longest after `tick`.
    let (player, steamid, _) = tl
        .players
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let life = tl.life_at(i as u16, Tick(f64::from(tick)))?;
            Some((i, p.steamid?, life.end))
        })
        .max_by_key(|&(_, _, end)| end)
        .context("no living player with a SteamID at that tick")?;
    println!("demo loaded; tick {tick}; player index {player}");

    let codes = [
        CodeFields {
            screen_height: 1080,
            style: 4,
            recoil: false,
            dot: true,
            t: false,
            color: [0, 255, 0, 255],
            outline: [0, 0, 0, 255],
            thickness: 10,
            outline_mode: 1,
            gap: 30,
            length: 100,
            spread_limit: 25,
            split: 3 | (20 << 14) | (30 << 21),
            scope_dot: 90,
        },
        CodeFields {
            screen_height: 720,
            style: 2,
            recoil: false,
            dot: false,
            t: true,
            color: [0, 128, 255, 200],
            outline: [255, 255, 255, 128],
            thickness: 20,
            outline_mode: 2,
            gap: -25,
            length: 55,
            spread_limit: 40,
            split: 7 | (50 << 7) | (50 << 14) | (100 << 21) | (1 << 28),
            scope_dot: 40,
        },
    ];
    let codes: Vec<String> = codes.iter().map(|c| encode(&c.bytes())).collect();
    for (i, c) in codes.iter().enumerate() {
        println!("code {}: {c}", i + 1);
    }

    let mut variants = vec![
        variant("xh-own-2", &[], CROSSHAIR),
        variant("xh-own-0", &["cl_show_observer_crosshair 0"], CROSSHAIR),
    ];
    let magenta = [
        "cl_crosshairstyle 4",
        "cl_crosshair_length 15",
        "cl_crosshair_gap 4",
        "cl_crosshair_thickness 3",
        "cl_crosshaircolor_r 255",
        "cl_crosshaircolor_g 0",
        "cl_crosshaircolor_b 255",
        "cl_crosshaircolor_a 255",
        "cl_crosshairdot 1",
        "cl_crosshair_t 0",
        "cl_crosshair_drawoutline 0",
    ];
    let mut set0 = vec!["cl_show_observer_crosshair 0"];
    set0.extend(magenta);
    variants.push(variant("xh-cvars-0", &set0, &[]));
    variants.push(variant("xh-cvars-2", &magenta, &[]));
    for (i, code) in codes.iter().enumerate() {
        let cmd = format!("apply_crosshair_code {code}");
        variants.push(variant(
            &format!("xh-code{}-0", i + 1),
            &["cl_show_observer_crosshair 0", &cmd],
            CROSSHAIR,
        ));
    }
    // Code 2 as Sightline's decoder would set it: the raw sizes at the
    // code's own screen height, no `apply_crosshair_code` (research §23.2).
    let decoded2 = [
        "cl_show_observer_crosshair 0",
        "cl_crosshair_screen_height 720",
        "cl_crosshairstyle 2",
        "cl_crosshair_thickness 20",
        "cl_crosshair_gap -25",
        "cl_crosshair_length 55",
        "cl_crosshaircolor_r 0",
        "cl_crosshaircolor_g 128",
        "cl_crosshaircolor_b 255",
        "cl_crosshaircolor_a 200",
        "cl_crosshair_t 1",
        "cl_crosshairdot 0",
        "cl_crosshair_drawoutline 2",
    ];
    variants.push(variant("xh-dec2-0", &decoded2, CROSSHAIR));
    // A focused run (run 4): the crosshair, a known-good control and the
    // three world cvars whose picture was unclear.
    if std::env::var("LOOK_PROBE_ONLY").as_deref() == Ok("xh") {
        variants.retain(|v| !v.name.starts_with("xh-code"));
        variants.push(variant(
            "xh-code1-0q",
            &[
                "cl_show_observer_crosshair 0",
                &format!("apply_crosshair_code \"{}\"", codes[0]),
            ],
            CROSSHAIR,
        ));
        variants.push(variant("base-1", &[], &[]));
        for (name, cmds) in LOOK {
            if ["sky-off", "exposure-scale-3", "dof-override", "mirror-h"].contains(name) {
                variants.push(variant(name, cmds, &[]));
            }
        }
        variants.push(variant("base-1-end", &[], &[]));
    } else {
        variants.push(variant("base-1", &[], &[]));
        for (name, cmds) in LOOK {
            variants.push(variant(name, cmds, &[]));
        }
        variants.push(variant("base-1-end", &[], &[]));
        variants.push(variant(
            "unlock",
            &["mirv_cvar_unhide_all", "mirv_cvar_unlock_sv_cheats"],
            &[],
        ));
        variants.push(variant("base-2", &[], &[]));
        for (name, cmds) in LOOK {
            variants.push(variant(&format!("{name}+cheats"), cmds, &[]));
        }
        for (i, code) in codes.iter().enumerate() {
            variants.push(variant(
                &format!("xh-code{}-0+cheats", i + 1),
                &[
                    "cl_show_observer_crosshair 0",
                    &format!("apply_crosshair_code \"{code}\""),
                ],
                CROSSHAIR,
            ));
        }
        variants.push(variant("xh-cvars-0+cheats", &set0, &[]));
        variants.push(variant("base-2-end", &[], &[]));
    }
    // The sky run (research §23.9): `mirv_sky` swap, tint and clouds, each
    // through a camera looking up and some through the eyes; then whether a
    // swap survives the next variant's `demo_gototick`, and that the reset
    // brings the map's sky back.
    let only_sky = std::env::var("LOOK_PROBE_ONLY").as_deref() == Ok("sky");
    if only_sky {
        const BLACK: &str = "mirv_sky material materials/skybox/sky_black.vmat_c";
        const NIGHT: &str = "mirv_sky material materials/skybox/sky_rain_night_01.vmat_c";
        const DUST2: &str = "mirv_sky material materials/skybox/sky_de_dust2.vmat_c";
        const RED: &str = "mirv_sky color 255 0 0 255";
        variants = vec![
            sky("base", &[], true),
            sky("base", &[], false),
            sky("black", &[BLACK], true),
            sky("black", &[BLACK], false),
            sky("night", &[NIGHT], true),
            sky("dust2", &[DUST2], true),
            sky("tint-red", &[RED], true),
            sky("tint-red", &[RED], false),
            sky("dim", &["mirv_sky color 255 255 255 40"], true),
            sky("clouds-off", &["mirv_sky clouds draw 0"], true),
            sky("clouds-red", &["mirv_sky clouds color 255 0 0"], true),
            Variant {
                keep: true,
                ..sky("black-kept", &[BLACK], true)
            },
            sky("after-seek", &[], true),
            sky("end", &[], true),
        ];
    }

    let out = match args.get(2) {
        Some(d) => PathBuf::from(d),
        None => {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            std::env::temp_dir()
                .join("Sightline")
                .join(format!("look-probe-{secs}"))
        }
    };
    std::fs::create_dir_all(&out)?;
    let out = std::fs::canonicalize(&out)?;

    // The sky run's camera: still, above the player's eyes at `tick`,
    // pitched up (Source pitch is positive downwards) along their view, for
    // the whole stretch the variants replay.
    let cam = if only_sky {
        let mut poses = Vec::new();
        tl.players_at(Tick(f64::from(tick)), &mut poses);
        let p = poses
            .iter()
            .find(|p| usize::from(p.player) == player)
            .context("the player's pose at the tick")?;
        let eye = p.eye();
        let pos = [eye[0], eye[1], eye[2] + 150.0];
        let angles = QEulerAngles::new(-25.0, p.angles.yaw, 0.0);
        let mut path = CameraPath::new("sky probe");
        // Four keys: HLAE evaluates a cubic campath only from 4 points (two
        // keys left the view on the player's eyes, 2026-12-02).
        for t in [
            tick - 64 * 10,
            tick - 64 * 5,
            tick + 64 * 60,
            tick + 64 * 120,
        ] {
            path.insert(CameraKey::from_euler(Tick(f64::from(t)), pos, angles, 90.0));
        }
        anyhow::ensure!(path.can_eval(), "HLAE could not evaluate the sky camera");
        let file = out.join("sky.campath.xml");
        std::fs::write(&file, write_campath(&path, tl.tick_rate())?)?;
        json(&plain(&file))
    } else {
        "null".into()
    };

    let mut cfg = String::from("{");
    let _ = write!(
        cfg,
        "\"dir\":{},\"demo\":{},\"steamid\":\"{steamid}\",\"tick\":{tick},\"base\":{},\"save\":{},\"cam\":{cam},\"variants\":[",
        json(&plain(&out)),
        json(&plain(&demo)),
        json_list(BASE.iter().copied()),
        json_list(CROSSHAIR.iter().copied()),
    );
    for (i, v) in variants.iter().enumerate() {
        if i > 0 {
            cfg.push(',');
        }
        let _ = write!(
            cfg,
            "{{\"name\":{},\"cmds\":{},\"read\":{},\"cam\":{},\"keep\":{}}}",
            json(&v.name),
            json_list(v.cmds.iter().map(String::as_str)),
            json_list(v.read.iter().map(String::as_str)),
            v.cam,
            v.keep,
        );
    }
    cfg.push_str("]}");
    let script = out.join("probe.js");
    std::fs::write(&script, SCRIPT.replace("__CFG__", &cfg))?;

    let installs = Installs::locate(&InstallPaths::default())?;
    let mut cmd = Cs2CommandLine::new();
    cmd.push("+mirv_script_load").push_quoted(&plain(&script))?;
    println!("probe folder {}", out.display());
    println!("launching CS2 through HLAE ({} variants)", variants.len());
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
    // A probe changes more than a render: put every saved file back.
    for p in guard.restore(true)? {
        println!(
            "put back {}",
            p.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    println!(
        "script put its cvars back: {}",
        out.join("restored.campath.xml").is_file()
    );

    report(&out)
}

/// The fields of a `cs2-v1` crosshair code (research §23.2), raw.
struct CodeFields {
    screen_height: u16,
    style: u8,
    recoil: bool,
    dot: bool,
    t: bool,
    color: [u8; 4],
    outline: [u8; 4],
    thickness: u8,
    outline_mode: u8,
    gap: i16,
    length: u8,
    spread_limit: u8,
    split: u32,
    scope_dot: u8,
}

impl CodeFields {
    fn bytes(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[1] = 1;
        b[2..4].copy_from_slice(&self.screen_height.to_le_bytes());
        b[4] = self.style
            | (u8::from(self.recoil) << 5)
            | (u8::from(self.dot) << 6)
            | (u8::from(self.t) << 7);
        b[5..9].copy_from_slice(&self.color);
        b[9..13].copy_from_slice(&self.outline);
        b[13] = self.thickness | (self.outline_mode << 6);
        b[14..16].copy_from_slice(&self.gap.to_le_bytes());
        b[16] = self.length;
        b[17] = self.spread_limit;
        b[18..22].copy_from_slice(&self.split.to_le_bytes());
        b[22] = self.scope_dot;
        b[0] = b[1..].iter().fold(0u8, |s, &x| s.wrapping_add(x));
        b
    }
}

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNOPQRSTUVWXYZabcdefhijkmnopqrstuvwxyz23456789";

/// 32 bytes (big-endian number) to `CS` + 44 base-57 digits, least
/// significant first.
fn encode(bytes: &[u8; 32]) -> String {
    let mut n = bytes.to_vec();
    let mut s = String::from("CS");
    for _ in 0..44 {
        let mut rem = 0u32;
        for d in n.iter_mut() {
            let cur = (rem << 8) | u32::from(*d);
            *d = (cur / 57) as u8;
            rem = cur % 57;
        }
        s.push(ALPHABET[rem as usize] as char);
    }
    assert!(n.iter().all(|&d| d == 0), "fits in 44 digits");
    assert_eq!(decode(&s).as_ref(), Some(bytes), "round trip");
    s
}

fn decode(code: &str) -> Option<[u8; 32]> {
    let digits = code.strip_prefix("CS")?;
    let mut n = [0u8; 32];
    for c in digits.bytes().rev() {
        let d = ALPHABET.iter().position(|&a| a == c)? as u32;
        let mut carry = d;
        for x in n.iter_mut().rev() {
            let cur = u32::from(*x) * 57 + carry;
            *x = cur as u8;
            carry = cur >> 8;
        }
        if carry != 0 {
            return None;
        }
    }
    Some(n)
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

fn json_list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let v: Vec<String> = items.map(json).collect();
    format!("[{}]", v.join(","))
}

fn report(dir: &Path) -> Result<()> {
    let log = match std::fs::read_to_string(dir.join("log.campath.xml")) {
        Ok(xml) => read_campath(&xml)?
            .points
            .iter()
            .filter_map(|p| char::from_u32(p.pos[0].round() as u32))
            .collect::<String>(),
        Err(_) => "(no log)".into(),
    };
    println!("\n== script log\n{log}");

    // Takes in order, each named by the log's `take k name` lines.
    let names: Vec<String> = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("take "))
        .map(|l| {
            let n = l.split_once(' ').map_or(l, |(_, n)| n);
            n.split_once(" at tick").map_or(n, |(n, _)| n).to_string()
        })
        .collect();
    let mut takes: Vec<PathBuf> = std::fs::read_dir(dir.join("takes"))
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    takes.sort();
    println!(
        "\n== takes ({} folders, {} named)",
        takes.len(),
        names.len()
    );
    // Baselines: `base-cam` for camera takes, else the latest `base-*`.
    let mut base: Option<Image> = None;
    let mut base_cam: Option<Image> = None;
    let mut first: Option<Image> = None;
    for (i, take) in takes.iter().enumerate() {
        let name = names.get(i).map_or("?", String::as_str);
        let Some(img) = last_frame(take) else {
            println!("{name}: no frame");
            continue;
        };
        if name == "base-cam" {
            base_cam = Some(img.clone());
        } else if name.starts_with("base-") && !name.ends_with("-end") {
            base = Some(img.clone());
        }
        if first.is_none() {
            first = Some(img.clone());
        }
        let against = if name.starts_with("xh-") {
            &first
        } else if name.ends_with("-cam") {
            &base_cam
        } else {
            &base
        };
        match against {
            Some(b) if b.w == img.w && b.h == img.h => println!(
                "{name:24} {}  whole {:6.2}  centre {:6.2}",
                take.file_name().unwrap_or_default().to_string_lossy(),
                img.diff(b, false),
                img.diff(b, true)
            ),
            _ => println!("{name:24} (no baseline)"),
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Image {
    w: usize,
    h: usize,
    /// RGB, rows in file order.
    px: Vec<u8>,
}

impl Image {
    /// Mean absolute difference per channel (0-255), whole frame or the
    /// centre 96 x 96 pixels.
    fn diff(&self, o: &Image, centre: bool) -> f64 {
        let (x0, y0, x1, y1) = if centre {
            let (cx, cy) = (self.w / 2, self.h / 2);
            (cx - 48, cy - 48, cx + 48, cy + 48)
        } else {
            (0, 0, self.w, self.h)
        };
        let mut sum = 0u64;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y * self.w + x) * 3;
                for c in 0..3 {
                    sum += u64::from(self.px[i + c].abs_diff(o.px[i + c]));
                }
            }
        }
        sum as f64 / ((x1 - x0) * (y1 - y0) * 3) as f64
    }
}

fn last_frame(take: &Path) -> Option<Image> {
    let mut frames: Vec<PathBuf> = walk(take)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("tga")))
        .collect();
    frames.sort();
    read_tga(&std::fs::read(frames.last()?).ok()?)
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Uncompressed (2) or RLE (10) true-colour TGA, 24 or 32 bpp.
fn read_tga(b: &[u8]) -> Option<Image> {
    let id_len = usize::from(*b.first()?);
    let kind = *b.get(2)?;
    let w = usize::from(u16::from_le_bytes([*b.get(12)?, *b.get(13)?]));
    let h = usize::from(u16::from_le_bytes([*b.get(14)?, *b.get(15)?]));
    let bpp = usize::from(*b.get(16)?) / 8;
    if !(bpp == 3 || bpp == 4) || !(kind == 2 || kind == 10) {
        return None;
    }
    let mut src = b.get(18 + id_len..)?.iter().copied();
    let mut px = Vec::with_capacity(w * h * 3);
    let pixel = |src: &mut dyn Iterator<Item = u8>| -> Option<[u8; 3]> {
        let mut p = [0u8; 4];
        for x in p.iter_mut().take(bpp) {
            *x = src.next()?;
        }
        Some([p[2], p[1], p[0]])
    };
    while px.len() < w * h * 3 {
        if kind == 2 {
            px.extend(pixel(&mut src)?);
        } else {
            let head = src.next()?;
            let n = usize::from(head & 0x7f) + 1;
            if head & 0x80 != 0 {
                let p = pixel(&mut src)?;
                for _ in 0..n {
                    px.extend(p);
                }
            } else {
                for _ in 0..n {
                    px.extend(pixel(&mut src)?);
                }
            }
        }
    }
    px.truncate(w * h * 3);
    Some(Image { w, h, px })
}
