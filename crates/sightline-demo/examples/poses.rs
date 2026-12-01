//! Dev probe: prints each player's pose at a tick from the cached timeline
//! (index, team, alive, feet position, body yaw, view angles, crouch, agent,
//! horizontal speed and distance travelled).
//! No names. `cargo run -p sightline-demo --example poses -- <demo.dem> <tick>`

use std::path::PathBuf;

use sightline_demo::cache::{default_cache_dir, load_or_parse};

fn main() {
    let mut args = std::env::args().skip(1);
    let demo = PathBuf::from(args.next().expect("demo path"));
    let tick: f64 = args.next().and_then(|t| t.parse().ok()).unwrap_or(12000.0);
    let loaded = load_or_parse(&demo, default_cache_dir().as_deref()).expect("timeline");
    let mut poses = Vec::new();
    loaded
        .timeline
        .players_at(sightline_core::time::Tick(tick), &mut poses);
    for p in &poses {
        println!(
            "{} {:?} alive={} pos=({:.0},{:.0},{:.0}) body_yaw={:.0} view=({:.0},{:.0}) crouched={} agent={} speed={:.0} rel={:.0} travelled={:.0}",
            p.player,
            p.team,
            p.alive,
            p.pos[0],
            p.pos[1],
            p.pos[2],
            p.body_yaw,
            p.angles.pitch,
            p.angles.yaw,
            p.crouched,
            p.agent,
            p.velocity[0].hypot(p.velocity[1]),
            // Movement direction clockwise from the body's forward, degrees.
            (p.body_yaw - p.velocity[1].atan2(p.velocity[0]).to_degrees()).rem_euclid(360.0),
            p.travelled
        );
    }
}
