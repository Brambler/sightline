//! Dev probe for the highlight finder (research §19.11): the distinct weapon
//! names awpy gives the kills of each demo, with counts, and a few facts the
//! finder's rules rest on: whether non-gun kills (`world`, `planted_c4`,
//! `inferno`, `hegrenade`) name an attacker, where kills fall against the
//! round's `end_tick`, how often the attacker is airborne, how many kills
//! have no team, and how many players are alive per team at each round's
//! live start. No player names, SteamIDs or demo names (demos are numbered in
//! the order given).
//! `cargo run -p sightline-demo --example kill_weapons -- <a.dem> [<b.dem> ...]`
//! Parses into a scratch cache that is removed afterwards.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sightline_core::Tick;
use sightline_demo::cache::load_or_parse;
use sightline_demo::{Team, Timeline};

fn main() {
    let scratch =
        std::env::temp_dir().join(format!("sightline-kill-weapons-{}", std::process::id()));
    let mut total: BTreeMap<String, u32> = BTreeMap::new();
    for (n, demo) in std::env::args().skip(1).map(PathBuf::from).enumerate() {
        let tl = match load_or_parse(&demo, Some(&scratch)) {
            Ok(l) => l.timeline,
            Err(e) => {
                println!("demo {n}: not parsed ({e:#})");
                continue;
            }
        };
        let mut here: BTreeMap<&str, u32> = BTreeMap::new();
        for k in &tl.kills {
            *here.entry(k.weapon.as_str()).or_default() += 1;
            *total.entry(k.weapon.clone()).or_default() += 1;
        }
        println!("demo {n}: {} kills, weapons {here:?}", tl.kills.len());
        facts(n, &tl);
    }
    println!("all demos: {total:?}");
    let _ = std::fs::remove_dir_all(&scratch);
}

fn facts(n: usize, tl: &Timeline) {
    // Do non-gun kills name an attacker?
    let mut with_attacker: BTreeMap<&str, (u32, u32)> = BTreeMap::new();
    for k in &tl.kills {
        if matches!(
            k.weapon.as_str(),
            "world" | "planted_c4" | "inferno" | "hegrenade"
        ) {
            let e = with_attacker.entry(k.weapon.as_str()).or_default();
            e.0 += 1;
            e.1 += u32::from(k.attacker.is_some());
        }
    }
    println!("demo {n}: non-gun kills (total, with attacker) {with_attacker:?}");

    let no_team = tl
        .kills
        .iter()
        .filter(|k| k.attacker_team == Team::None || k.victim_team == Team::None)
        .count();
    let same_team = tl
        .kills
        .iter()
        .filter(|k| {
            k.attacker.is_some()
                && k.attacker_team != Team::None
                && k.attacker_team == k.victim_team
        })
        .count();
    let no_attacker = tl.kills.iter().filter(|k| k.attacker.is_none()).count();
    println!(
        "demo {n}: kills with a missing team {no_team}, team kills {same_team}, no attacker {no_attacker}"
    );

    // Airborne attackers at the kill tick.
    let (mut shots, mut air) = (0u32, 0u32);
    let mut poses = Vec::new();
    for k in &tl.kills {
        let Some(a) = k.attacker else { continue };
        tl.players_at(Tick::from_int(k.tick), &mut poses);
        if let Some(p) = poses.iter().find(|p| p.player == a) {
            shots += 1;
            air += u32::from(p.airborne);
        }
    }
    println!("demo {n}: attacker airborne at the kill: {air} of {shots}");

    // Kills against each round's span.
    let (mut after_end, mut before_live, mut in_round, mut loose) = (0u32, 0u32, 0u32, 0u32);
    let mut last_vs_end: Vec<i32> = Vec::new();
    let mut alive: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    for r in &tl.rounds {
        let live = r.freeze_end_tick.or(r.start_tick);
        let mut last = None;
        for k in &tl.kills {
            let lo = live.unwrap_or(i32::MIN);
            let hi = r.official_end_tick.unwrap_or(i32::MAX);
            if k.tick < lo || k.tick >= hi {
                continue;
            }
            if k.tick > r.end_tick {
                after_end += 1;
            } else {
                in_round += 1;
                last = Some(k.tick);
            }
        }
        if let Some(l) = last {
            last_vs_end.push(r.end_tick - l);
        }
        if let Some(t) = live {
            tl.players_at(Tick::from_int(t), &mut poses);
            let t_alive = poses
                .iter()
                .filter(|p| p.alive && p.team == Team::T)
                .count() as u32;
            let ct_alive = poses
                .iter()
                .filter(|p| p.alive && p.team == Team::Ct)
                .count() as u32;
            *alive.entry((t_alive, ct_alive)).or_default() += 1;
        }
    }
    for k in &tl.kills {
        let in_any = tl.rounds.iter().any(|r| {
            r.freeze_end_tick.or(r.start_tick).unwrap_or(i32::MIN) <= k.tick
                && k.tick < r.official_end_tick.unwrap_or(i32::MAX)
        });
        if !in_any {
            loose += 1;
        }
        if tl.rounds.iter().any(|r| {
            r.start_tick.is_some_and(|s| s <= k.tick)
                && r.freeze_end_tick.is_some_and(|f| k.tick < f)
        }) {
            before_live += 1;
        }
    }
    last_vs_end.sort_unstable();
    println!(
        "demo {n}: {} rounds; kills in rounds {in_round}, after end_tick {after_end}, in freeze time {before_live}, in no round {loose}; round end_tick minus last kill (ticks, sorted) {last_vs_end:?}",
        tl.rounds.len()
    );
    println!("demo {n}: (T alive, CT alive) at live start -> rounds {alive:?}");
}
