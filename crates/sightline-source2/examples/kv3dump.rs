//! Dev probe: prints the KV3 tree of one compiled file inside a VPK, every
//! KV3 block, with long arrays and blobs shortened.
//!
//! `cargo run --release -p sightline-source2 --example kv3dump -- <file.vpk> <path in vpk> [max depth]`
//!
//! Arrays show their first four items unless `KV3_ALL` is set.

use std::path::PathBuf;

use sightline_source2::kv3::{self, Value};
use sightline_source2::resource::Resource;
use sightline_source2::vpk::Vpk;

fn show(v: &Value, name: &str, depth: usize, max: usize) {
    let pad = "  ".repeat(depth);
    match v {
        Value::Object(m) => {
            println!("{pad}{name} {{{}}}", m.len());
            if depth < max {
                for (k, v) in m {
                    show(v, k, depth + 1, max);
                }
            }
        }
        Value::Array(a) => {
            println!("{pad}{name} [{}]", a.len());
            if depth < max {
                let n = if std::env::var_os("KV3_ALL").is_some() {
                    a.len()
                } else {
                    4
                };
                for (i, v) in a.iter().take(n).enumerate() {
                    show(v, &format!("[{i}]"), depth + 1, max);
                }
            }
        }
        Value::Blob(b) => println!("{pad}{name} blob {} bytes", b.len()),
        Value::String(s) => println!("{pad}{name} = {s:?}"),
        other => println!("{pad}{name} = {other:?}"),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let vpk = Vpk::open(&PathBuf::from(args.next().expect("VPK path"))).expect("open VPK");
    let name = args.next().expect("path in VPK");
    let max: usize = args.next().map(|s| s.parse().unwrap()).unwrap_or(6);
    let data = vpk.read(&name).expect("read").expect("not in VPK");
    let res = Resource::parse(&data).expect("resource");
    for (i, b) in res.blocks.iter().enumerate() {
        let kind = String::from_utf8_lossy(&b.kind);
        let bytes = res.block_at(i).unwrap_or(&[]);
        println!("== block {i} {kind} {} bytes", bytes.len());
        if kv3::is_kv3(bytes) {
            match kv3::parse(bytes) {
                Ok(v) => show(&v, "root", 0, max),
                Err(e) => println!("  kv3 error: {e}"),
            }
        }
    }
}
