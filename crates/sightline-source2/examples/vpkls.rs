//! Dev probe: lists the files in a VPK whose path contains every given
//! substring, with their sizes.
//!
//! `cargo run --release -p sightline-source2 --example vpkls -- <file.vpk> anims/world/rifle`

use std::path::PathBuf;

use sightline_source2::vpk::Vpk;

fn main() {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().expect("VPK path"));
    let parts: Vec<String> = args.collect();
    let vpk = Vpk::open(&path).expect("open VPK");
    let mut names: Vec<&str> = vpk
        .names()
        .filter(|n| parts.iter().all(|p| n.contains(p.as_str())))
        .collect();
    names.sort_unstable();
    for n in &names {
        println!("{n} {}", vpk.size(n).unwrap_or(0));
    }
    eprintln!("{} of {} files", names.len(), vpk.len());
}
