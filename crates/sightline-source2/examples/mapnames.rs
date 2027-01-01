//! Dev probe: resolves every mesh of a map glb (from a `name<TAB>primitives`
//! list) to its materials and prints coverage.
//!
//! `cargo run --release -p sightline-source2 --example mapnames -- <names.txt> <map.vpk> <pak01_dir.vpk>`

use std::collections::BTreeMap;
use std::path::Path;

use sightline_source2::mesh_names::{Library, Miss, Resolved, Resolver, split_fragment};
use sightline_source2::texture::Texture;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list = std::fs::read_to_string(&args[0]).expect("names");
    let paks: Vec<&Path> = args[1..].iter().map(Path::new).collect();
    let t = std::time::Instant::now();
    let lib = Library::open(&paks).expect("open");
    println!("index {:.1}s", t.elapsed().as_secs_f32());
    let mut r = Resolver::new(&lib);
    let (mut ok, mut amb, mut prims_ok, mut prims_all) = (0, 0, 0usize, 0usize);
    let mut misses: BTreeMap<String, (usize, String)> = BTreeMap::new();
    // Ambiguous aggregates: stem → (fragment ids, candidate count).
    let mut agg: BTreeMap<String, (Vec<u32>, usize)> = BTreeMap::new();
    let mut materials = std::collections::BTreeSet::new();
    let lines: Vec<(&str, usize)> = list
        .lines()
        .filter_map(|l| {
            let (n, p) = l.split_once('\t')?;
            Some((n, p.trim().parse().ok()?))
        })
        .collect();
    for (name, prims) in &lines {
        prims_all += prims;
        match r.resolve(name, *prims) {
            Resolved::Draws(m) => {
                ok += 1;
                prims_ok += prims;
                materials.extend(m.into_iter().map(|c| c.material));
            }
            Resolved::Ambiguous(c) => {
                amb += 1;
                if let Some((stem, id)) = split_fragment(name) {
                    let e = agg.entry(stem.to_string()).or_default();
                    e.0.push(id);
                    e.1 = c.len();
                }
            }
            Resolved::Unresolved(m) => {
                let key = match &m {
                    Miss::Count { .. } => "count".to_string(),
                    other => format!("{other:?}").chars().take(40).collect(),
                };
                eprintln!("MISS	{name}	{prims}	{m:?}");
                let e = misses.entry(key).or_insert((0, String::new()));
                e.0 += 1;
                if e.1.is_empty() {
                    e.1 = format!("{name} {m:?}");
                }
            }
        }
    }
    println!(
        "{} meshes: {ok} resolved, {amb} ambiguous fragments, {} unresolved; primitives {prims_ok}/{prims_all}; {} materials; {:.1}s",
        lines.len(),
        lines.len() - ok - amb,
        materials.len(),
        t.elapsed().as_secs_f32()
    );
    for (k, (n, ex)) in &misses {
        println!("  miss {k}: {n} (e.g. {ex})");
    }
    println!("ambiguous aggregates: {}", agg.len());
    for (stem, (ids, c)) in agg.iter().take(15) {
        let max = ids.iter().max().copied().unwrap_or(0);
        println!(
            "  {stem}: {} fragments (max id {max}), {c} materials",
            ids.len()
        );
    }
    texture_stats(&lib, &mut r, &materials);
    println!("read errors: {}", r.errors.len());
    for (p, e) in r.errors.iter().take(5) {
        println!("  {p}: {e}");
    }
}

/// Formats, mip compression and bytes at the 1024 px cap of every resolved
/// material's colour texture (`g_tColor`).
fn texture_stats(lib: &Library, r: &mut Resolver, materials: &std::collections::BTreeSet<String>) {
    let mut paths = std::collections::BTreeSet::new();
    let mut no_color = 0;
    let mut shaders: BTreeMap<String, usize> = BTreeMap::new();
    for m in materials {
        match r.material(m).and_then(|m| m.color_texture()) {
            Some(t) => {
                paths.insert(t.to_string());
            }
            None => {
                no_color += 1;
                if let Some(mat) = r.material(m) {
                    let ps: Vec<&str> = mat.textures.iter().map(|(n, _)| n.as_str()).collect();
                    *shaders
                        .entry(format!("{} [{}]", mat.shader, ps.join(",")))
                        .or_default() += 1;
                }
            }
        }
    }
    for (k, n) in &shaders {
        println!("  no colour: {n} {k}");
    }
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut algos: BTreeMap<String, usize> = BTreeMap::new();
    let mut errors: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let (mut capped, mut full, mut ok) = (0usize, 0usize, 0usize);
    let t = std::time::Instant::now();
    for p in &paths {
        let bytes = match lib.read(p) {
            Ok(Some(b)) => b,
            other => {
                let e = errors
                    .entry(format!("read {:?}", other.err().map(|e| e.to_string())))
                    .or_default();
                e.0 += 1;
                e.1 = p.clone();
                continue;
            }
        };
        let tex = match Texture::parse(&bytes) {
            Ok(t) => t,
            Err(e) => {
                let e2 = errors.entry(e.to_string()).or_default();
                e2.0 += 1;
                e2.1 = p.clone();
                continue;
            }
        };
        let level = tex.level_within(1024);
        let ycocg = sightline_source2::resource::Resource::parse(&bytes)
            .ok()
            .and_then(|r| r.block(b"RED2"))
            .and_then(|b| sightline_source2::kv3::parse(b).ok())
            .map(|v| {
                let deps: Vec<String> = v
                    .items("m_SpecialDependencies")
                    .iter()
                    .filter(|d| {
                        d.get("m_CompilerIdentifier").and_then(|s| s.as_str())
                            == Some("CompileTexture")
                    })
                    .filter_map(|d| {
                        d.get("m_String")
                            .and_then(|s| s.as_str())
                            .map(str::to_string)
                    })
                    .collect();
                for d in &deps {
                    *algos.entry(d.clone()).or_default() += 1;
                }
                (deps.iter().any(|d| d.contains("YCoCg")), !deps.is_empty())
            });
        *kinds
            .entry(format!(
                "fmt {} {:?} flags {:#x} ycocg,compiler {ycocg:?}",
                tex.format, tex.compression, tex.flags
            ))
            .or_default() += 1;
        full += tex.mip_len(0);
        match tex.read_mip(level) {
            Ok(m) => {
                ok += 1;
                capped += m.len();
            }
            Err(e) => {
                let e2 = errors.entry(e.to_string()).or_default();
                e2.0 += 1;
                e2.1 = p.clone();
            }
        }
    }
    println!(
        "colour textures: {} ({no_color} materials without a colour texture); {ok} read in {:.1}s; {:.1} MiB at <=1024 px (mip 0 total {:.1} MiB)",
        paths.len(),
        t.elapsed().as_secs_f32(),
        capped as f64 / 1048576.0,
        full as f64 / 1048576.0
    );
    for (k, n) in &kinds {
        println!("  {k}: {n}");
    }
    for (a, n) in &algos {
        println!("  algo {a}: {n}");
    }
    for (e, (n, ex)) in &errors {
        println!("  error {e}: {n} (e.g. {ex})");
    }
}
