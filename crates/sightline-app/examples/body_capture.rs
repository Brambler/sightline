//! Captures one death's body in CS2 the way the app's "Capture body in CS2"
//! does (research §30.6), and writes it to the demo's bodies cache. Dev only.
//!
//! **This launches CS2** through HLAE (`Cs2CommandLine`: windowed,
//! `-insecure`; the settings guard). Tell the owner first.
//!
//! ```text
//! cargo run -p sightline-app --example body_capture -- <demo.dem> <from_tick> [project <out.sightline>]
//! ```
//!
//! With `project <out.sightline>` it launches nothing and writes a project
//! with one follow shot of that death that stays on the body (5 s either
//! side of it), selected, for a headless `--render`. The file names the
//! player's SteamID: keep it local and delete it after.
//!
//! It takes the first death after `from_tick` of a player with a SteamID
//! who lived at least 400 ticks, runs [`sightline_hlae::body::run_capture`]
//! for it, prints what came back (no names, SteamIDs or file names) and
//! saves the track with [`sightline_demo::ragdoll::save`].

use anyhow::{Context as _, Result, bail};
use sightline_core::Tick;
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_demo::ragdoll::{self, ATTACHMENTS, BodyFrame, BodyTrack, HEAD, Points};
use sightline_hlae::body::{BodyJob, LEAD_TICKS, end_reason, run_capture};
use sightline_hlae::launch::{InstallPaths, Installs};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        bail!("usage: body_capture <demo.dem> <from_tick>");
    }
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let from: i32 = args[1].parse().context("from_tick")?;
    let cache = default_cache_dir().context("no cache folder")?;
    let tl = load_or_parse(&demo, Some(&cache))?.timeline;
    let rate = tl.tick_rate().hz();
    let (player, steamid, death) = tl
        .kills
        .iter()
        .filter(|k| k.tick >= from)
        .find_map(|k| {
            let v = k.victim?;
            let id = tl.players[usize::from(v)].steamid?;
            let life = tl.life_at(v, Tick::new(f64::from(k.tick - 1)))?;
            (k.tick - life.start >= 400).then_some((v, id, k.tick))
        })
        .context("no suitable death")?;
    // As editor::body_end: 10 s, not into the next round's freeze time (the
    // round whose official end is at or after the death), nor past the demo.
    let round_end = tl
        .rounds
        .iter()
        .find(|r| r.official_end_tick.is_none_or(|o| o >= death))
        .and_then(|r| r.official_end_tick)
        .map(|next| next - 1);
    let last = tl.tick_range().map(|(_, l)| l.0.floor() as i32);
    let until = [
        Some(death + (ragdoll::BODY_SECONDS * rate).round() as i32),
        round_end,
        last,
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(death)
    .max(death);
    println!("player index {player}, death at tick {death}, capture to tick {until}");
    if args.get(2).map(String::as_str) == Some("project") {
        let out = args.get(3).context("project needs a file")?;
        let demo_ron = demo
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");
        let ron = format!(
            "(\n    version: 4,\n    demo: Some(\"{demo_ron}\"),\n    shots: [\n        (\n            name: \"Body\",\n            player: {steamid},\n            start: {}.0,\n            end: {}.0,\n            follow: Some((body: Some(Head))),\n        ),\n    ],\n    view: Some((shot: Some(0))),\n)\n",
            death - 320,
            (death + 320).min(until)
        );
        std::fs::write(out, ron)?;
        println!("wrote the project");
        return Ok(());
    }
    let job = BodyJob {
        steamid,
        death_tick: death,
        from_tick: death - LEAD_TICKS,
        until_tick: until,
    };
    let installs = Installs::locate(&InstallPaths::default())?;
    let dir = std::env::temp_dir()
        .join("Sightline")
        .join(format!("body-capture-example-{}", std::process::id()));
    println!("launching CS2 through HLAE");
    // Sightline's own guard folder: a snapshot another session left (or
    // still holds while its CS2 runs) is honoured as the app honours it.
    let pending = sightline_hlae::guard::default_pending_dir();
    let result = run_capture(&installs, &demo, rate, &ATTACHMENTS, &[job], &dir, &pending);
    let _ = std::fs::remove_dir_all(&dir);
    let c = result?.pop().context("no result")??;
    println!(
        "ended: {} ({}); {} frames, eye seen alive: {}",
        c.end,
        end_reason(&c.end),
        c.frames.len(),
        c.eye.is_some()
    );
    let eye = c.eye.context("the player wasn't seen alive")?;
    let f32s = |p: [f64; 3]| p.map(|v| v as f32);
    let pts = |v: &[Option<[f64; 3]>]| -> Points {
        std::array::from_fn(|k| v.get(k).copied().flatten().map(f32s))
    };
    let track = BodyTrack {
        player,
        death_tick: death,
        eye: f32s(eye),
        alive: pts(&c.alive),
        frames: c
            .frames
            .iter()
            .map(|(tick, p)| BodyFrame {
                tick: *tick,
                points: pts(p),
            })
            .collect(),
    };
    if let (Some(a), Some(b)) = (track.start_tick(), track.end_tick()) {
        println!(
            "frames from {:+.1} to {:+.1} ticks after the death",
            a - f64::from(death),
            b - f64::from(death)
        );
        for s in [0.0, 0.25, 0.5, 1.0, 2.0, 3.0, 5.0, 9.0] {
            let t = f64::from(death) + s * rate;
            if let (Some(h), Some(m)) = (track.point(HEAD, t), track.mount(HEAD, t)) {
                println!(
                    "  +{s:>4} s head ({:.0}, {:.0}, {:.0}) mount ({:.0}, {:.0}, {:.0})",
                    h[0] - f64::from(eye[0] as f32),
                    h[1] - f64::from(eye[1] as f32),
                    h[2] - f64::from(eye[2] as f32),
                    m[0] - f64::from(eye[0] as f32),
                    m[1] - f64::from(eye[1] as f32),
                    m[2] - f64::from(eye[2] as f32),
                );
            }
        }
    }
    let mut bodies = ragdoll::load(&cache, &demo)?;
    bodies.insert(track);
    ragdoll::save(&cache, &demo, &bodies)?;
    println!("saved; {} bodies cached for this demo", bodies.tracks.len());
    Ok(())
}
