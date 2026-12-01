//! Phase 0 spike: parse a CS2 demo with the two candidate parsers and print
//! per-tick player state (position, eye angles, team, alive).
//!
//! This is throwaway code that exists to answer two questions for
//! `docs/research.md`: which parser should `sightline-demo` use, and what
//! do the two parsers report for the same demo?
//!
//! ```text
//! demo-spike <demo.dem> [--backend s2d|awpy|both] [--player <substr>]
//!            [--from <tick>] [--to <tick>] [--every <ticks>]
//!            [--dump-fields] [--csv] [--events]
//! ```

mod awpy_backend;
mod s2d;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

/// Source 2 networked origin layout: `world = cell * 2^CELL_BITS - WORLD_HALF + offset`.
///
/// Values from `pbdems2::position` (awpy's core), mirrored here so the
/// source2-demo backend computes positions independently of awpy.
const CELL_BITS: u32 = 9;
const WORLD_HALF: f32 = 16384.0;

fn cell_to_world(cell: i64, offset: f32) -> f32 {
    (cell as f32) * ((1u32 << CELL_BITS) as f32) - WORLD_HALF + offset
}

/// `m_iTeamNum` values.
const TEAM_T: u8 = 2;
const TEAM_CT: u8 = 3;

/// One player at one tick. 28 bytes, so a whole demo fits in memory.
#[derive(Clone, Copy, Debug)]
struct Row {
    tick: i32,
    player: u16,
    team: u8,
    alive: bool,
    pos: [f32; 3],
    pitch: f32,
    yaw: f32,
}

/// Rows plus an interned player-name table.
#[derive(Default)]
struct Timeline {
    names: Vec<String>,
    index: HashMap<String, u16>,
    rows: Vec<Row>,
}

impl Timeline {
    fn intern(&mut self, name: &str) -> u16 {
        if let Some(&id) = self.index.get(name) {
            return id;
        }
        let id = u16::try_from(self.names.len()).expect("fewer than 65536 player names");
        self.names.push(name.to_owned());
        self.index.insert(name.to_owned(), id);
        id
    }

    fn name(&self, id: u16) -> &str {
        &self.names[usize::from(id)]
    }

    fn matching_players(&self, filter: Option<&str>) -> Vec<u16> {
        let filter = filter.map(str::to_lowercase);
        (0..self.names.len())
            .filter_map(|i| u16::try_from(i).ok())
            .filter(|&id| match &filter {
                Some(f) => self.name(id).to_lowercase().contains(f.as_str()),
                None => true,
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Backend {
    S2d,
    Awpy,
    Both,
}

#[derive(Debug)]
struct Opts {
    demo: PathBuf,
    backend: Backend,
    player: Option<String>,
    from: i32,
    to: i32,
    every: i32,
    dump_fields: bool,
    csv: bool,
    events: bool,
}

fn parse_args() -> Result<Opts> {
    let mut args = std::env::args().skip(1);
    let mut demo = None;
    let mut opts = Opts {
        demo: PathBuf::new(),
        backend: Backend::Both,
        player: None,
        from: 0,
        to: i32::MAX,
        every: 1,
        dump_fields: false,
        csv: false,
        events: false,
    };
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| args.next().with_context(|| format!("{flag} needs a value"));
        match arg.as_str() {
            "--backend" => {
                opts.backend = match value("--backend")?.as_str() {
                    "s2d" | "source2-demo" => Backend::S2d,
                    "awpy" => Backend::Awpy,
                    "both" => Backend::Both,
                    other => bail!("unknown backend {other:?} (s2d, awpy, both)"),
                }
            }
            "--player" => opts.player = Some(value("--player")?),
            "--from" => opts.from = value("--from")?.parse()?,
            "--to" => opts.to = value("--to")?.parse()?,
            "--every" => opts.every = value("--every")?.parse::<i32>()?.max(1),
            "--dump-fields" => opts.dump_fields = true,
            "--csv" => opts.csv = true,
            "--events" => opts.events = true,
            "-h" | "--help" => {
                eprintln!(
                    "demo-spike <demo.dem> [--backend s2d|awpy|both] [--player <substr>] \
                     [--from <tick>] [--to <tick>] [--every <ticks>] [--dump-fields] [--csv] [--events]"
                );
                std::process::exit(0);
            }
            _ if arg.starts_with("--") => bail!("unknown flag {arg}"),
            _ => demo = Some(PathBuf::from(arg)),
        }
    }
    opts.demo = demo.context("missing demo path")?;
    Ok(opts)
}

fn main() -> Result<()> {
    let opts = parse_args()?;
    let size = std::fs::metadata(&opts.demo)
        .with_context(|| format!("reading {}", opts.demo.display()))?
        .len();
    eprintln!(
        "demo: {} ({:.1} MiB)",
        opts.demo.display(),
        size as f64 / 1048576.0
    );

    let s2d = if opts.backend != Backend::Awpy {
        let start = Instant::now();
        let timeline = s2d::parse(&opts)?;
        report_backend("source2-demo 0.6.0", &timeline, start.elapsed());
        Some(timeline)
    } else {
        None
    };

    let awpy = if opts.backend != Backend::S2d {
        let start = Instant::now();
        let timeline = awpy_backend::parse(&opts)?;
        report_backend("awpy 3.3.1", &timeline, start.elapsed());
        if opts.events {
            awpy_backend::report_events(&opts)?;
        }
        Some(timeline)
    } else {
        None
    };

    if let (Some(a), Some(b)) = (&s2d, &awpy) {
        compare(a, b, opts.player.as_deref());
    }

    let print_csv = opts.csv || opts.backend != Backend::Both;
    if print_csv && let Some(timeline) = awpy.as_ref().or(s2d.as_ref()) {
        print_rows(timeline, opts.player.as_deref())?;
    }
    Ok(())
}

fn report_backend(label: &str, t: &Timeline, elapsed: Duration) {
    let (first, last) = match (t.rows.first(), t.rows.last()) {
        (Some(f), Some(l)) => (f.tick, l.tick),
        _ => (0, 0),
    };
    let mut ticks: Vec<i32> = t.rows.iter().map(|r| r.tick).collect();
    ticks.dedup();
    eprintln!(
        "[{label}] {:.2}s, {} rows, {} sampled ticks ({first}..={last}), {} players: {}",
        elapsed.as_secs_f64(),
        t.rows.len(),
        ticks.len(),
        t.names.len(),
        t.names.join(", ")
    );
}

/// Print one player's rows as CSV (the first player if no filter was given).
fn print_rows(t: &Timeline, filter: Option<&str>) -> Result<()> {
    use std::io::Write as _;
    let players = t.matching_players(filter);
    let Some(&first) = players.first() else {
        bail!(
            "no player matches {filter:?}; players: {}",
            t.names.join(", ")
        );
    };
    if players.len() > 1 {
        eprintln!(
            "{} players match; printing {:?} (use --player to pick)",
            players.len(),
            t.name(first)
        );
    }
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    writeln!(out, "tick,name,team,alive,x,y,z,pitch,yaw")?;
    for r in t.rows.iter().filter(|r| r.player == first) {
        let team = match r.team {
            TEAM_T => "T",
            TEAM_CT => "CT",
            _ => "-",
        };
        writeln!(
            out,
            "{},{},{team},{},{:.3},{:.3},{:.3},{:.3},{:.3}",
            r.tick,
            t.name(r.player),
            u8::from(r.alive),
            r.pos[0],
            r.pos[1],
            r.pos[2],
            r.pitch,
            r.yaw
        )?;
    }
    Ok(())
}

/// Smallest absolute difference between two angles in degrees.
fn angle_diff(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// Join both timelines on (tick + offset, player name) and report how far apart they are.
/// Offsets -2..=2 are tried in case the two parsers label the same state with different ticks.
fn compare(s2d: &Timeline, awpy: &Timeline, filter: Option<&str>) {
    let wanted: Vec<&str> = awpy
        .matching_players(filter)
        .into_iter()
        .map(|id| awpy.name(id))
        .collect();
    let key = |t: &Timeline, r: &Row| (r.tick, t.name(r.player).to_owned());
    let awpy_map: HashMap<(i32, String), &Row> = awpy
        .rows
        .iter()
        .filter(|r| wanted.contains(&awpy.name(r.player)))
        .map(|r| (key(awpy, r), r))
        .collect();

    eprintln!("\ncompare (rows joined on tick + player name):");
    for offset in -2..=2 {
        let mut matched = 0usize;
        let mut pos_max = 0f32;
        let mut pos_sum = 0f64;
        let mut ang_max = 0f32;
        let mut team_diff = 0usize;
        let mut alive_diff = 0usize;
        let mut worst: Option<(f32, Row, Row)> = None;
        let mut worst_ang: Option<(f32, Row, Row)> = None;
        let mut ang_over = 0usize;
        let mut ang_over_zero = 0usize;
        for r in &s2d.rows {
            let k = (r.tick + offset, s2d.name(r.player).to_owned());
            let Some(a) = awpy_map.get(&k) else { continue };
            matched += 1;
            let d = (0..3)
                .map(|i| (r.pos[i] - a.pos[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            pos_sum += f64::from(d);
            if d > pos_max {
                pos_max = d;
                worst = Some((d, *r, **a));
            }
            let ad = angle_diff(r.pitch, a.pitch).max(angle_diff(r.yaw, a.yaw));
            ang_over += usize::from(ad > 0.01);
            ang_over_zero += usize::from(ad > 0.01 && (r.pitch == 0.0 || r.yaw == 0.0));
            if ad > ang_max {
                ang_max = ad;
                worst_ang = Some((ad, *r, **a));
            }
            team_diff += usize::from(r.team != a.team);
            alive_diff += usize::from(r.alive != a.alive);
        }
        let mean = if matched > 0 {
            pos_sum / matched as f64
        } else {
            0.0
        };
        eprintln!(
            "  offset {offset:+}: matched {matched}/{} awpy rows, position mean {mean:.4} max {pos_max:.4} u, \
             angle max {ang_max:.4} deg ({ang_over} rows > 0.01, {ang_over_zero} of them with an exact-0 s2d angle), team mismatches {team_diff}, alive mismatches {alive_diff}",
            awpy_map.len()
        );
        if offset == 0
            && let Some((d, s, a)) = worst
            && d > 0.01
        {
            eprintln!("    worst position: s2d  {s:?}\n                    awpy {a:?}");
        }
        if offset == 0
            && let Some((d, s, a)) = worst_ang
            && d > 0.01
        {
            eprintln!("    worst angle: s2d  {s:?}\n                 awpy {a:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_to_world_matches_pbdems2_layout() {
        // Cell 32 starts at the world origin: 32 * 512 - 16384 = 0.
        assert_eq!(cell_to_world(32, 0.0), 0.0);
        assert_eq!(cell_to_world(32, 256.0), 256.0);
        assert_eq!(cell_to_world(0, 0.0), -16384.0);
        // Values seen in a real demo dump: cellX 36, vecX 174.46094.
        assert!((cell_to_world(36, 174.46094) - 2222.461).abs() < 1e-3);
    }

    #[test]
    fn angle_diff_wraps() {
        assert_eq!(angle_diff(10.0, 350.0), 20.0);
        assert_eq!(angle_diff(-180.0, 180.0), 0.0);
        assert_eq!(angle_diff(0.0, 180.0), 180.0);
    }

    #[test]
    fn timeline_interns_names_once() {
        let mut t = Timeline::default();
        assert_eq!(t.intern("a"), 0);
        assert_eq!(t.intern("b"), 1);
        assert_eq!(t.intern("a"), 0);
        assert_eq!(t.matching_players(Some("B")), vec![1]);
    }
}
