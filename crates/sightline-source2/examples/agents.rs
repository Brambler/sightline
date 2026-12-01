//! Dev probe: reads `scripts/items/items_game.txt` from CS2's
//! `pak01_dir.vpk`, counts the agents and looks up the given item numbers,
//! checking each model is in the VPK.
//!
//! `cargo run --release -p sightline-source2 --example agents -- <pak01_dir.vpk> 5036,5037`

use std::path::PathBuf;
use std::time::Instant;

use sightline_source2::items::{Agents, Side};
use sightline_source2::vpk::Vpk;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().expect("VPK path"));
    let wanted: Vec<u16> = args
        .next()
        .unwrap_or_default()
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect();
    let vpk = Vpk::open(&path).expect("open VPK");
    let start = Instant::now();
    let bytes = vpk
        .read("scripts/items/items_game.txt")
        .expect("read")
        .expect("items_game.txt in the VPK");
    let text = String::from_utf8(bytes).expect("UTF-8");
    let agents = Agents::from_items_game(&text).expect("parse");
    println!(
        "{} bytes, {} agents, {:.0} ms",
        text.len(),
        agents.by_index.len(),
        start.elapsed().as_secs_f64() * 1000.0
    );
    let missing = agents
        .by_index
        .values()
        .filter(|a| !vpk.contains(&a.compiled_model()))
        .count();
    println!("models missing from the VPK: {missing}");
    for side in [Side::Terrorist, Side::CounterTerrorist] {
        let a = agents.default_for(side).expect("default agent");
        println!("default {side:?}: {} {} {}", a.index, a.name, a.model);
    }
    for i in wanted {
        match agents.get(i) {
            Some(a) => println!(
                "{i}: {} {} {:?} in vpk: {}",
                a.name,
                a.model,
                a.side,
                vpk.contains(&a.compiled_model())
            ),
            None => println!("{i}: not an agent"),
        }
    }
}
