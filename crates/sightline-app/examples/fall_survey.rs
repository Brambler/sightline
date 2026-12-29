//! Measures how bodies fall relative to the shot (research §40). Dev only.
//!
//! ```text
//! cargo run -p sightline-app --example fall_survey -- <demo.dem> list
//! cargo run -p sightline-app --example fall_survey -- <demo.dem> run <out.csv>
//! ```
//!
//! `list` starts nothing: it prints the deaths it would capture. **`run`
//! launches CS2 once** through HLAE as "Capture body in CS2" does. It reads
//! the demo and its timeline cache, and leaves the bodies cache alone.
//!
//! Its results are player indices, map positions and numbers only: no names,
//! SteamIDs or file names. An error may name a file on this computer: don't
//! publish those lines.
//!
//! Axes: `along` is the horizontal shot direction (killer to victim),
//! `across` is to its left, `up` is up; all from the victim's feet at the
//! last tick before the kill.

use std::fmt::Write as _;

use anyhow::{Context as _, Result, bail};
use sightline_core::Tick;
use sightline_demo::cache::{default_cache_dir, load_or_parse};
use sightline_demo::ragdoll::{ATTACHMENTS, BACK, HEAD, HIP};
use sightline_demo::timeline::Timeline;
use sightline_hlae::body::{BodyJob, CapturedBody, LEAD_TICKS, end_reason, read_body, run_capture};
use sightline_hlae::launch::{InstallPaths, Installs};

/// Different deaths, and how many of them are captured a second time.
const DEATHS: usize = 16;
const REPEATS: usize = 4;
/// Seconds logged after each death.
const AFTER: f64 = 2.1;
/// Ticks before the kill the victim's speed is measured over.
const SPEED_TICKS: i32 = 8;
/// Not a gun, so the shot line means nothing (or, the zeus, another kind).
const SKIP: &[&str] = &[
    "hegrenade",
    "inferno",
    "molotov",
    "incgrenade",
    "flashbang",
    "smokegrenade",
    "decoy",
    "world",
    "planted_c4",
    "c4",
];
const KINDS: [&str; 6] = [
    "airborne", "running", "crouched", "headshot", "body", "zeus",
];
/// Taken first, always captured twice, and counted apart from the guns.
const ZEUS: usize = 5;

struct Pick {
    tick: i32,
    steamid: u64,
    kind: usize,
    weapon: String,
    headshot: bool,
    feet: [f64; 3],
    /// Horizontal unit vector, killer to victim.
    dir: [f64; 2],
    /// Killer to victim, units.
    range: f64,
    /// Units per second.
    velocity: [f64; 3],
    until: i32,
}

impl Pick {
    /// `p` as along, across, up.
    fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let v = [0, 1, 2].map(|i| p[i] - self.feet[i]);
        let [dx, dy] = self.dir;
        [v[0] * dx + v[1] * dy, v[1] * dx - v[0] * dy, v[2]]
    }

    /// The victim's velocity as along, across, up.
    fn local_velocity(&self) -> [f64; 3] {
        self.local([0, 1, 2].map(|i| self.feet[i] + self.velocity[i]))
    }
}

fn candidates(tl: &Timeline) -> Vec<Pick> {
    let rate = tl.tick_rate().hz();
    let last = tl.tick_range().map_or(0, |(_, l)| l.0.floor() as i32);
    let (mut at, mut before) = (Vec::new(), Vec::new());
    let mut out = Vec::new();
    for k in &tl.kills {
        let (Some(a), Some(v)) = (k.attacker, k.victim) else {
            continue;
        };
        if a == v || SKIP.contains(&k.weapon.as_str()) {
            continue;
        }
        let zeus = k.weapon == "taser";
        // A zeus kill is rare, so one left out says why.
        let left_out = |why: &str| {
            if zeus {
                println!("zeus kill at {} left out: {why}", k.tick);
            }
        };
        let Some(steamid) = tl.players[usize::from(v)].steamid else {
            left_out("the victim is a bot");
            continue;
        };
        // The capture only needs the victim alive through its lead-in.
        let least = if zeus { LEAD_TICKS + 64 } else { 400 };
        let long_enough = tl
            .life_at(v, Tick::new(f64::from(k.tick - 1)))
            .is_some_and(|l| k.tick - l.start >= least);
        let round_end = tl
            .rounds
            .iter()
            .find(|r| r.official_end_tick.is_none_or(|o| o >= k.tick))
            .and_then(|r| r.official_end_tick)
            .map_or(last, |o| o - 1);
        let until = k.tick + (AFTER * rate).ceil() as i32;
        if !long_enough {
            left_out("the victim wasn't alive for long enough before it");
            continue;
        }
        if until > round_end.min(last) {
            left_out("the round or the demo ends too soon after it");
            continue;
        }
        tl.players_at(Tick::new(f64::from(k.tick - 1)), &mut at);
        tl.players_at(Tick::new(f64::from(k.tick - 1 - SPEED_TICKS)), &mut before);
        let find = |ps: &[sightline_demo::timeline::PlayerPose], who| {
            ps.iter().find(|p| p.player == who).copied()
        };
        let (Some(vp), Some(vb), Some(ap)) = (find(&at, v), find(&before, v), find(&at, a)) else {
            left_out("a player's position is missing");
            continue;
        };
        if !vp.alive || !vb.alive {
            left_out("the victim isn't alive right before it");
            continue;
        }
        let d = [vp.pos[0] - ap.pos[0], vp.pos[1] - ap.pos[1]];
        let flat = d[0].hypot(d[1]);
        if flat < 1.0 {
            left_out("the players stand on top of each other");
            continue;
        }
        let velocity = [0, 1, 2].map(|i| (vp.pos[i] - vb.pos[i]) * rate / f64::from(SPEED_TICKS));
        let kind = if zeus {
            ZEUS
        } else if vp.airborne {
            0
        } else if velocity[0].hypot(velocity[1]) > 100.0 {
            1
        } else if vp.crouched {
            2
        } else if k.headshot {
            3
        } else {
            4
        };
        out.push(Pick {
            tick: k.tick,
            steamid,
            kind,
            weapon: k.weapon.clone(),
            headshot: k.headshot,
            feet: vp.pos,
            dir: [d[0] / flat, d[1] / flat],
            range: flat,
            velocity,
            until,
        });
    }
    out
}

/// Up to `want` deaths, taken in turn from each kind (the zeus first) and
/// spread over the demo within a kind, sorted by tick. No two overlap, so each job seeks
/// forward to a tick CS2 hasn't reached.
fn choose(all: Vec<Pick>, want: usize) -> Vec<Pick> {
    let mut kinds: [Vec<Pick>; KINDS.len()] = Default::default();
    for p in all {
        kinds[p.kind].push(p);
    }
    kinds.rotate_right(KINDS.len() - ZEUS);
    // Golden-ratio steps: any number taken from the front is spread out.
    for k in &mut kinds {
        let n = k.len().max(1) as f64;
        let mut order: Vec<(f64, Pick)> = std::mem::take(k)
            .into_iter()
            .enumerate()
            .map(|(i, p)| ((i as f64 * 0.618_034 * n).rem_euclid(n), p))
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        *k = order.into_iter().rev().map(|(_, p)| p).collect();
    }
    let mut out: Vec<Pick> = Vec::new();
    while out.len() < want && kinds.iter().any(|k| !k.is_empty()) {
        for k in &mut kinds {
            while out.len() < want
                && let Some(p) = k.pop()
            {
                let clear = |o: &Pick| {
                    p.until + 64 < o.tick - LEAD_TICKS || o.until + 64 < p.tick - LEAD_TICKS
                };
                if out.iter().all(clear) {
                    out.push(p);
                    break;
                }
            }
        }
    }
    out.sort_by_key(|p| p.tick);
    out
}

/// Which picks to capture a second time: a zeus kill always, the rest spread
/// over the list.
fn repeats(picks: &[Pick]) -> Vec<usize> {
    let step = picks.len().div_ceil(REPEATS).max(1);
    let mut again: Vec<usize> = (0..picks.len()).step_by(step).collect();
    if let Some(z) = picks.iter().position(|p| p.kind == ZEUS)
        && !again.contains(&z)
    {
        again.pop();
        again.push(z);
        again.sort_unstable();
    }
    again
}

/// Attachment `i` at `tick`, linear between the frames either side.
fn at(c: &CapturedBody, i: usize, tick: f64) -> Option<[f64; 3]> {
    let k = c.frames.partition_point(|f| f.0 <= tick);
    let (a, b) = (c.frames.get(k.checked_sub(1)?)?, c.frames.get(k)?);
    let (pa, pb) = (a.1[i]?, b.1[i]?);
    let f = (tick - a.0) / (b.0 - a.0);
    Some([0, 1, 2].map(|j| pa[j] + (pb[j] - pa[j]) * f))
}

fn row(p: Option<[f64; 3]>) -> String {
    p.map_or("      -      ".into(), |[a, c, u]| {
        format!("{a:>4.0} {c:>4.0} {u:>4.0}")
    })
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let run = match (args.get(1).map(String::as_str), args.get(2)) {
        (Some("list"), None) => None,
        (Some("run"), Some(out)) => Some(out.clone()),
        _ => bail!("usage: fall_survey <demo.dem> list | run <out.csv>"),
    };
    let demo = std::fs::canonicalize(&args[0]).context("demo")?;
    let cache = default_cache_dir().context("no cache folder")?;
    let tl = load_or_parse(&demo, Some(&cache))?.timeline;
    let rate = tl.tick_rate().hz();
    let picks = choose(candidates(&tl), DEATHS);
    if picks.is_empty() {
        bail!("no suitable death");
    }
    println!("map {}, {rate} ticks a second", tl.info.map_name);
    println!(" #  tick    kind      weapon         hs range  speed along/across/up  feet");
    for (i, p) in picks.iter().enumerate() {
        let v = p.local_velocity();
        println!(
            "{i:>2} {:>7} {:<9} {:<14} {:<2} {:>5.0}  {:>5.0} {:>5.0} {:>5.0}  ({:.0}, {:.0}, {:.0})",
            p.tick,
            KINDS[p.kind],
            p.weapon,
            if p.headshot { "y" } else { "n" },
            p.range,
            v[0],
            v[1],
            v[2],
            p.feet[0],
            p.feet[1],
            p.feet[2],
        );
    }
    let Some(out) = run else {
        println!("nothing started");
        return Ok(());
    };
    // Say so now rather than after ten minutes of CS2.
    std::fs::write(&out, "").context("the output file")?;

    // The second pass comes after the first, so a repeat is a fresh seek.
    let which: Vec<usize> = (0..picks.len()).chain(repeats(&picks)).collect();
    let jobs: Vec<BodyJob> = which
        .iter()
        .map(|&i| BodyJob {
            steamid: picks[i].steamid,
            death_tick: picks[i].tick,
            from_tick: picks[i].tick - LEAD_TICKS,
            until_tick: picks[i].until,
        })
        .collect();
    let installs = Installs::locate(&InstallPaths::default())?;
    let dir = std::env::temp_dir()
        .join("Sightline")
        .join(format!("fall-survey-{}", std::process::id()));
    println!("launching CS2 through HLAE for {} captures", jobs.len());
    let began = std::time::Instant::now();
    let pending = sightline_hlae::guard::default_pending_dir();
    let result = run_capture(&installs, &demo, rate, &ATTACHMENTS, &jobs, &dir, &pending);
    println!("CS2 took {} s", began.elapsed().as_secs());
    // A capture that broke off still has the bodies it finished.
    let bodies: Vec<Result<CapturedBody>> = match result {
        Ok(b) => b,
        Err(e) => {
            println!("BROKE OFF: {e:#}");
            (0..jobs.len())
                .map(|i| read_body(&dir, i, ATTACHMENTS.len(), rate))
                .collect()
        }
    };

    let mut csv = String::from("job,pick,seconds");
    for a in ATTACHMENTS {
        write!(csv, ",{a}_along,{a}_across,{a}_up")?;
    }
    csv.push('\n');
    println!("along/across/up from the feet:   head            back            hip");
    let mut landed: Vec<(usize, [f64; 3], [f64; 3])> = Vec::new();
    for (job, (body, &i)) in bodies.iter().zip(&which).enumerate() {
        let p = &picks[i];
        let again = if job >= picks.len() { " again" } else { "" };
        let c = match body {
            Ok(c) => c,
            Err(e) => {
                println!("#{i}{again}: no body: {e:#}");
                continue;
            }
        };
        println!(
            "#{i}{again}: {} ({}), {} frames",
            c.end,
            end_reason(&c.end),
            c.frames.len()
        );
        for (tick, points) in &c.frames {
            write!(csv, "{job},{i},{:.4}", (tick - f64::from(p.tick)) / rate)?;
            for q in points {
                match q.map(|q| p.local(q)) {
                    Some([a, b, u]) => write!(csv, ",{a:.1},{b:.1},{u:.1}")?,
                    None => csv.push_str(",,,"),
                }
            }
            csv.push('\n');
        }
        for s in [0.25, 0.5, 1.0, 1.75] {
            let t = f64::from(p.tick) + s * rate;
            let point = |k| at(c, k, t).map(|q| p.local(q));
            let (head, back) = (point(HEAD), point(BACK));
            println!(
                "   +{s:<4} s                  {}  {}  {}",
                row(head),
                row(back),
                row(point(HIP))
            );
            if s == 1.75
                && let (Some(h), Some(b)) = (head, back)
            {
                landed.push((job, h, b));
            }
        }
    }
    std::fs::write(&out, csv).context("the output file")?;

    let first: Vec<_> = landed
        .iter()
        .filter(|l| l.0 < picks.len() && picks[l.0].kind != ZEUS)
        .collect();
    let share = |ok: &dyn Fn([f64; 3]) -> bool| first.iter().filter(|l| ok(l.1) && ok(l.2)).count();
    println!(
        "\nhead and back at +1.75 s, of {} bodies (no zeus), from the feet at the kill (research \
         §40 takes 0.15 s of the victim's speed off first, so it counts others):",
        first.len()
    );
    println!(
        "  in the area along the shot (-24..96 along, 40 either side): {}",
        share(&|p| (-24.0..=96.0).contains(&p[0]) && p[1].abs() <= 40.0)
    );
    println!(
        "  within 60 units of the feet: {}",
        share(&|p| p[0].hypot(p[1]) <= 60.0)
    );
    println!("the same death twice, how far apart at +1.75 s (head, back):");
    for (job, h, b) in landed.iter().filter(|l| l.0 >= picks.len()) {
        if let Some((_, h0, b0)) = landed.iter().find(|l| l.0 == which[*job]) {
            let d = |a: &[f64; 3], b: &[f64; 3]| {
                (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
            };
            println!("  #{}: {:.0}, {:.0}", which[*job], d(h, h0), d(b, b0));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(tick: i32, kind: usize) -> Pick {
        Pick {
            tick,
            steamid: 1,
            kind,
            weapon: "ak47".into(),
            headshot: false,
            feet: [100.0, 200.0, 30.0],
            dir: [0.0, 1.0],
            range: 500.0,
            velocity: [-50.0, 100.0, 0.0],
            until: tick + 135,
        }
    }

    #[test]
    fn axes_follow_the_shot() {
        // Shot along +Y: left of it is -X.
        let p = pick(0, 0);
        assert_eq!(p.local([90.0, 220.0, 35.0]), [20.0, 10.0, 5.0]);
        assert_eq!(p.local_velocity(), [100.0, 50.0, 0.0]);
    }

    #[test]
    fn a_zeus_kill_is_always_taken_and_repeated() {
        for zeus in [0, 7, 100, 199] {
            let all: Vec<Pick> = (0..200)
                .map(|i| {
                    pick(
                        1000 + i * 150,
                        if i == zeus { ZEUS } else { i as usize % 5 },
                    )
                })
                .collect();
            let got = choose(all, 16);
            assert_eq!(got.len(), 16);
            let at = got.iter().position(|p| p.kind == ZEUS).unwrap();
            let again = repeats(&got);
            assert!(again.contains(&at));
            assert_eq!(again.len(), REPEATS);
        }
    }

    #[test]
    fn picks_every_kind_without_overlap() {
        let all: Vec<Pick> = (0..200)
            .map(|i| pick(1000 + i * 150, if i < 3 { i as usize } else { 4 }))
            .collect();
        let got = choose(all, 16);
        assert_eq!(got.len(), 16);
        assert!(got.iter().any(|p| p.kind < 3));
        for w in got.windows(2) {
            assert!(w[0].until + 64 < w[1].tick - LEAD_TICKS);
        }
    }
}
