//! Dev probe: prints each player's pose at a tick from the cached timeline
//! (index, team, alive, feet position, body yaw, view angles, crouch, agent,
//! horizontal speed and distance travelled).
//! With `SIGHTLINE_PROBE_CROSSHAIRS` set, each player's crosshair code.
//! No names. `cargo run -p sightline-demo --example poses -- <demo.dem> <tick>`
//! With `SIGHTLINE_PROBE_STEAMID` set, also prints that player's index and
//! crosshair code and kills (tick, weapon, headshot), never the SteamID itself.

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
    if std::env::var_os("SIGHTLINE_PROBE_CROSSHAIRS").is_some() {
        for (i, p) in loaded.timeline.players.iter().enumerate() {
            let read = p
                .crosshair
                .as_deref()
                .map(sightline_core::Crosshair::from_code);
            match read {
                Some(Ok(c)) => println!(
                    "{i} crosshair style={:?} drawable={} thick={} gap={} len={} outline={:?} dot={} t={} color={:?} h={}",
                    c.style(),
                    c.drawable(),
                    c.thickness,
                    c.gap,
                    c.length,
                    c.outline,
                    c.dot,
                    c.t,
                    c.color,
                    c.screen_height
                ),
                Some(Err(e)) => println!("{i} crosshair unreadable: {e}"),
                None => println!("{i} crosshair (none)"),
            }
        }
    }
    // For scripts building a test project: index, SteamID and crosshair code
    // of each player, written to a file (not printed: SteamIDs are personal).
    if let Some(out) = std::env::var_os("SIGHTLINE_PROBE_PLAYERS_TO") {
        let mut text = String::new();
        for (i, p) in loaded.timeline.players.iter().enumerate() {
            // The crosshair as RON, the way a project stores it.
            let ron = p
                .crosshair
                .as_deref()
                .and_then(|c| sightline_core::Crosshair::from_code(c).ok())
                .map(|c| {
                    let rgba = |v: [u8; 4]| format!("({}, {}, {}, {})", v[0], v[1], v[2], v[3]);
                    format!(
                        "(screen_height: {}, style: {}, recoil: {}, dot: {}, t: {}, color: {}, outline_color: {}, thickness: {}, outline: {:?}, gap: {}, length: {}, spread_limit: {}, split: {}, scope_dot: {})",
                        c.screen_height,
                        c.style,
                        c.recoil,
                        c.dot,
                        c.t,
                        rgba(c.color),
                        rgba(c.outline_color),
                        c.thickness,
                        c.outline,
                        c.gap,
                        c.length,
                        c.spread_limit,
                        c.split,
                        c.scope_dot
                    )
                })
                .unwrap_or_else(|| "-".into());
            text.push_str(&format!("{i} {} {ron}\n", p.steamid.unwrap_or(0)));
        }
        std::fs::write(&out, text).expect("write players file");
        println!("players written");
    }
    if let Some(id) = std::env::var("SIGHTLINE_PROBE_STEAMID")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    {
        let tl = &loaded.timeline;
        let Some(index) = tl.players.iter().position(|p| p.steamid == Some(id)) else {
            println!("player not found");
            return;
        };
        println!("player index {index}");
        println!(
            "crosshair {}",
            tl.players[index].crosshair.as_deref().unwrap_or("(none)")
        );
        for k in &tl.kills {
            let by = if k.attacker == Some(index as u16) {
                "kill"
            } else if k.victim == Some(index as u16) {
                "death"
            } else {
                "other"
            };
            println!(
                "{by} tick={} weapon={} headshot={}",
                k.tick, k.weapon, k.headshot
            );
        }
    }
}
