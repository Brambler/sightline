//! Dev probe: parses every KV3 block of the given extensions in a VPK and
//! reports versions, compression, failures and material texture parameters.
//!
//! `cargo run --release -p sightline-source2 --example probe -- <file.vpk> vmat_c,vmdl_c`

use std::collections::BTreeMap;
use std::path::PathBuf;

use sightline_source2::{kv3, resource::Resource, vpk::Vpk};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().expect("VPK path"));
    let exts: Vec<String> = args
        .next()
        .unwrap_or_else(|| "vmat_c".into())
        .split(',')
        .map(|e| format!(".{e}"))
        .collect();
    let limit: usize = args
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(usize::MAX);
    let vpk = Vpk::open(&path).expect("open VPK");
    println!("{} files", vpk.len());

    let mut names: Vec<&str> = vpk
        .names()
        .filter(|n| exts.iter().any(|e| n.ends_with(e.as_str())))
        .collect();
    names.sort_unstable();
    names.truncate(limit);

    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut failures: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut params: BTreeMap<String, usize> = BTreeMap::new();
    let mut shaders: BTreeMap<String, usize> = BTreeMap::new();
    let mut blocks = 0usize;
    for name in &names {
        let bytes = vpk.read(name).expect("read").expect("listed");
        let res = match Resource::parse(&bytes) {
            Ok(r) => r,
            Err(e) => {
                failures
                    .entry(format!("resource: {e}"))
                    .or_insert((0, name.to_string()))
                    .0 += 1;
                continue;
            }
        };
        for b in &res.blocks {
            let data = &bytes[b.offset..b.offset + b.size];
            if !kv3::is_kv3(data) {
                continue;
            }
            blocks += 1;
            let version = data[0];
            let compression = data.get(20).copied().unwrap_or(0xFF);
            let key = format!(
                "{} {} v{} c{}",
                name.rsplit('.').next().unwrap_or(""),
                String::from_utf8_lossy(&b.kind),
                version,
                compression
            );
            *kinds.entry(key).or_default() += 1;
            match kv3::parse(data) {
                Ok(v) => {
                    if name.ends_with(".vmat_c") && &b.kind == b"DATA" {
                        if let Some(s) = v.get("m_shaderName").and_then(kv3::Value::as_str) {
                            *shaders.entry(s.to_string()).or_default() += 1;
                        }
                        for p in v.items("m_textureParams") {
                            if let Some(n) = p.get("m_name").and_then(kv3::Value::as_str) {
                                *params.entry(n.to_string()).or_default() += 1;
                            }
                        }
                    }
                }
                Err(e) => {
                    failures
                        .entry(e.to_string())
                        .or_insert((0, name.to_string()))
                        .0 += 1;
                }
            }
        }
    }
    println!("{} files matched, {blocks} KV3 blocks", names.len());
    for (k, n) in &kinds {
        println!("  {k}: {n}");
    }
    println!("failures:");
    for (e, (n, first)) in &failures {
        println!("  {n} x {e} (first: {first})");
    }
    if !shaders.is_empty() {
        println!("shaders:");
        for (s, n) in &shaders {
            println!("  {n} {s}");
        }
        println!("texture params:");
        for (p, n) in &params {
            println!("  {n} {p}");
        }
    }
}
