//! Parse a real demo end to end. Ignored by default because demos are never in
//! the repo; point `SIGHTLINE_TEST_DEMO` at a local `.dem` and run
//! `cargo test -p sightline-demo --release --test real_demo -- --ignored --nocapture`.
//! Prints counts and timings only, never player names.

use std::time::Instant;

use sightline_core::Tick;
use sightline_demo::{LoadSource, NO_AGENT, load_or_parse, read_header};

#[test]
#[ignore = "needs SIGHTLINE_TEST_DEMO"]
fn parse_cache_and_seek_a_real_demo() {
    let demo = std::env::var_os("SIGHTLINE_TEST_DEMO").expect("set SIGHTLINE_TEST_DEMO");
    let demo = std::path::PathBuf::from(demo);
    let cache = std::env::temp_dir().join(format!("sightline-real-demo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);
    let _cleanup = RemoveOnDrop(cache.clone());

    let t = Instant::now();
    let parsed = load_or_parse(&demo, Some(&cache)).unwrap();
    let parse_s = t.elapsed().as_secs_f64();
    assert_eq!(parsed.source, LoadSource::Parsed);
    assert!(parsed.warning.is_none(), "{:?}", parsed.warning);

    let t = Instant::now();
    let cached = load_or_parse(&demo, Some(&cache)).unwrap();
    let cache_s = t.elapsed().as_secs_f64();
    assert_eq!(cached.source, LoadSource::Cache);
    assert_eq!(cached.timeline, parsed.timeline);

    let tl = &cached.timeline;
    let t = Instant::now();
    let header = read_header(&demo).unwrap();
    println!("header read in {:.3} s", t.elapsed().as_secs_f64());
    assert_eq!(header.map_name, tl.info.map_name);
    assert_eq!(header.patch_version, tl.info.patch_version);
    let (lo, hi) = tl.tick_range().expect("player frames");
    let cache_bytes: u64 = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().metadata().unwrap().len())
        .sum();
    println!(
        "map {}, {} Hz, patch {:?}, ticks {}..={}, {} frames, {} samples, {} players, {} rounds, {} grenades, {} smokes/fires, {} kills ({} with both players known)",
        tl.info.map_name,
        tl.tick_rate().hz(),
        tl.info.patch_version,
        lo.0,
        hi.0,
        tl.frame_count(),
        tl.sample_count(),
        tl.players.len(),
        tl.rounds.len(),
        tl.grenades.len(),
        tl.effects.len(),
        tl.kills.len(),
        tl.kills
            .iter()
            .filter(|k| k.attacker.is_some() && k.victim.is_some())
            .count(),
    );
    println!(
        "parse {parse_s:.2}s, cache load {cache_s:.2}s, cache {:.1} MB",
        cache_bytes as f64 / 1e6
    );
    assert!(!tl.info.map_name.is_empty());
    assert!(!tl.rounds.is_empty());
    assert!(tl.info.patch_version.is_some());
    assert!(!tl.kills.is_empty());
    assert!(tl.kills.windows(2).all(|w| w[0].tick <= w[1].tick));
    assert!(tl.kills.iter().all(|k| k.victim.is_some()));

    // Seek every 1/3 tick across the demo; time it.
    let mut out = Vec::new();
    let mut max_players = 0;
    let t = Instant::now();
    let mut n = 0u32;
    let mut tick = lo.0;
    // Phase 8 fields, counted over living players at every seek.
    let (mut poses, mut with_agent, mut crouched, mut airborne, mut body_differs) =
        (0u64, 0, 0, 0, 0);
    let mut agents = std::collections::BTreeSet::new();
    while tick <= hi.0 {
        tl.players_at(Tick::new(tick), &mut out);
        max_players = max_players.max(out.len());
        for p in &out {
            assert!(p.pos.iter().all(|c| c.is_finite()));
            assert!(p.body_yaw.is_finite());
            if !p.alive {
                continue;
            }
            poses += 1;
            if p.agent != NO_AGENT {
                with_agent += 1;
                agents.insert(p.agent);
            }
            crouched += u64::from(p.crouched);
            airborne += u64::from(p.airborne);
            let d = (p.body_yaw - p.angles.yaw).rem_euclid(360.0);
            body_differs += u64::from(d.min(360.0 - d) > 1.0);
        }
        n += 1;
        tick += 1.0 / 3.0;
    }
    println!(
        "{n} seeks in {:.3}s ({:.2} us each), up to {max_players} players at once",
        t.elapsed().as_secs_f64(),
        t.elapsed().as_secs_f64() * 1e6 / f64::from(n)
    );
    let pct = |k: u64| 100.0 * k as f64 / poses as f64;
    println!(
        "living poses {poses}: agent known {:.1}%, crouched {:.1}%, airborne {:.1}%, body yaw differs from eye yaw by over 1 degree {:.1}%; agents {agents:?}",
        pct(with_agent),
        pct(crouched),
        pct(airborne),
        pct(body_differs),
    );
    // The highlight finder (research §19.11): counts by kind, no names.
    let t = Instant::now();
    let moments = sightline_demo::highlights::find(tl);
    let mut by_tag = std::collections::BTreeMap::new();
    for m in &moments {
        for tag in &m.tags {
            *by_tag.entry(tag.label()).or_insert(0u32) += 1;
        }
    }
    println!(
        "{} highlight moments in {:.3}s; by tag {by_tag:?}",
        moments.len(),
        t.elapsed().as_secs_f64()
    );
    assert!(moments.windows(2).all(|w| w[0].score >= w[1].score));
    for m in &moments {
        assert!(!m.kills.is_empty() && !m.tags.is_empty());
        let first = tl.kills[m.first_kill()].tick;
        assert!(m.start <= first && first <= m.end, "moment range");
    }

    assert!(max_players >= 2);
    assert!(
        with_agent * 100 >= poses * 95,
        "agent known for under 95% of poses"
    );
    assert!(body_differs > 0, "body yaw never differs from eye yaw");
    std::fs::remove_dir_all(&cache).unwrap();
}

/// Removes the cache folder when the test ends, passed or failed.
struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
