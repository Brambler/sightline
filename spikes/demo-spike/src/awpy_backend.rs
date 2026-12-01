//! awpy backend: `Parser::snapshots_query_chunks` decodes the demo once and
//! hands back `PlayerState` rows at the requested ticks.

use std::collections::HashSet;
use std::time::Instant;

use anyhow::{Result, anyhow};
use awpy::{Parser, PlayerState};

use crate::{Opts, Row, TEAM_CT, TEAM_T, Timeline};

/// Compact per-chunk collector, so memory stays at ~28 bytes per player-tick
/// instead of a full `PlayerState` (strings, inventory) per row.
#[derive(Default)]
struct Chunk(Timeline);

impl Extend<PlayerState> for Chunk {
    fn extend<I: IntoIterator<Item = PlayerState>>(&mut self, iter: I) {
        for s in iter {
            let (Some(x), Some(y), Some(z)) = (s.x, s.y, s.z) else {
                continue;
            };
            let player = self.0.intern(s.name.as_deref().unwrap_or("?"));
            let team = match s.side {
                Some("terrorist") => TEAM_T,
                Some("counter-terrorist") => TEAM_CT,
                _ => 0,
            };
            self.0.rows.push(Row {
                tick: s.tick,
                player,
                team,
                alive: s.health > 0,
                pos: [x, y, z],
                pitch: s.pitch,
                yaw: s.yaw,
            });
        }
    }
}

fn open(opts: &Opts) -> Result<Parser> {
    Parser::from_file(&opts.demo).map_err(|e| anyhow!("awpy: {e}"))
}

pub fn parse(opts: &Opts) -> Result<Timeline> {
    let parser = open(opts)?;
    if let Ok(header) = parser.file_header() {
        eprintln!(
            "[awpy 3.3.1] header: map {:?}, server {:?}, demo version {:?}, patch {:?}",
            header.map_name.unwrap_or_default(),
            header.server_name.unwrap_or_default(),
            header.demo_version_name.unwrap_or_default(),
            header.patch_version.unwrap_or_default()
        );
    }
    let every = (opts.every > 1).then_some(opts.every);
    let chunks = parser
        .snapshots_query_chunks::<Chunk>(every, &HashSet::new(), opts.from, opts.to)
        .map_err(|e| anyhow!("awpy snapshots: {e}"))?;

    // Merge chunks, re-interning names into one table.
    let mut out = Timeline::default();
    for Chunk(chunk) in chunks {
        let remap: Vec<u16> = chunk.names.iter().map(|n| out.intern(n)).collect();
        out.rows.extend(chunk.rows.into_iter().map(|mut r| {
            r.player = remap[usize::from(r.player)];
            r
        }));
    }
    out.rows.sort_by_key(|r| (r.tick, r.player));
    Ok(out)
}

/// Timeline-marker datasets the app needs (rounds, kills, grenades), with timings.
pub fn report_events(opts: &Opts) -> Result<()> {
    let parser = open(opts)?;

    let t = Instant::now();
    let rounds = parser.rounds().map_err(|e| anyhow!("rounds: {e}"))?;
    eprintln!(
        "[awpy] rounds: {} in {:.2}s",
        rounds.len(),
        t.elapsed().as_secs_f64()
    );
    for r in rounds.iter().take(3) {
        eprintln!(
            "    round {}: start {:?} freeze_end {:?} end {:?} winner {:?}",
            r.round_num, r.start_tick, r.freeze_end_tick, r.end_tick, r.winner
        );
    }

    let t = Instant::now();
    let kills = parser.kills().map_err(|e| anyhow!("kills: {e}"))?;
    eprintln!(
        "[awpy] kills: {} in {:.2}s",
        kills.len(),
        t.elapsed().as_secs_f64()
    );
    for k in kills.iter().take(3) {
        eprintln!(
            "    tick {}: {:?} -> {:?}",
            k.tick, k.attacker_name, k.victim_name
        );
    }

    let t = Instant::now();
    let grenades = parser.grenades().map_err(|e| anyhow!("grenades: {e}"))?;
    let mut ids: Vec<_> = grenades.iter().map(|g| g.entity_id).collect();
    ids.sort_unstable();
    ids.dedup();
    eprintln!(
        "[awpy] grenades: {} trajectory rows, {} distinct entity ids, in {:.2}s",
        grenades.len(),
        ids.len(),
        t.elapsed().as_secs_f64()
    );
    if let Some(g) = grenades.first() {
        eprintln!("    first: {g:?}");
    }
    Ok(())
}
