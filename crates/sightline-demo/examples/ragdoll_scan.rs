//! Dev probe (research §30): is a ragdoll in a CS2 demo at all?
//! `cargo run -p sightline-demo --example ragdoll_scan -- <demo.dem> [deaths]`
//!
//! Prints the networked classes and serializer fields whose names mention a
//! ragdoll or bones. With `deaths` it then plays the demo and, for the first
//! few pawns whose health reaches 0, prints the pawn's ragdoll fields and
//! fields every few ticks from just before the death to about 6 s after, and
//! counts the ragdoll entities (`CRagdollProp*`) ever created. Players are
//! shown by entity index only: no names, SteamIDs or file names.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use awpy::{FieldValue, Parser, Serializer};

/// Name fragments that mark a ragdoll or bone field (lowercase).
const WORDS: &[&str] = &["ragdoll", "ragpos", "ragangles", "bone"];
/// Deaths traced.
const DEATHS: usize = 4;
/// Ticks traced after each death, and the step between printed rows.
const AFTER: u32 = 400;
const STEP: u32 = 8;

fn hit(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    WORDS.iter().any(|w| n.contains(w))
}

/// Fields of a serializer (and nested ones, a few levels down) that match.
fn walk(s: &Serializer, prefix: &str, depth: usize, out: &mut Vec<String>) {
    for f in &s.fields {
        let name = format!("{prefix}{}", f.var_name);
        if hit(&f.var_name) && !f.var_name.contains("RootBoneOffset") {
            out.push(format!("{name}: {}", f.var_type));
        }
        if depth < 3
            && let Some(child) = &f.field_serializer
        {
            walk(child, &format!("{name}."), depth + 1, out);
        }
    }
}

/// The pawn fields traced, by name.
const PAWN_FIELDS: &[&str] = &[
    "m_iHealth",
    "m_lifeState",
    "m_bClientSideRagdoll",
    "m_bRagdollEnabled",
    "m_bRagdollClientSide",
    "m_nForceBone",
    "m_nRagdollDamageBone",
    "m_vRagdollDamageForce",
    "m_bRagdollDamageHeadshot",
    "m_vRagdollServerOrigin",
];

fn show(v: Option<&FieldValue>) -> String {
    match v {
        None => "-".into(),
        Some(FieldValue::Vector3(a)) => format!("({:.1},{:.1},{:.1})", a[0], a[1], a[2]),
        Some(FieldValue::F32(x)) => format!("{x:.2}"),
        Some(FieldValue::String(_)) => "<str>".into(),
        Some(v) => format!("{v:?}"),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let demo = PathBuf::from(args.next().expect("demo path"));
    let deaths = args.next().as_deref() == Some("deaths");
    let parser = Parser::from_file(&demo).expect("open");

    let classes = parser.parse_class_info().expect("class info");
    println!("classes: {}", classes.len());
    for c in classes.classes() {
        if hit(&c.network_name) || c.network_name.contains("Physics") {
            println!("  class {}", c.network_name);
        }
    }
    let sers = parser.parse_send_tables().expect("send tables");
    for name in ["CCSPlayerPawn", "CRagdollProp", "CRagdollPropAttached"] {
        if let Some(s) = sers.get(name) {
            let mut out = Vec::new();
            walk(s, "", 0, &mut out);
            println!("serializer {name}:");
            for f in out {
                println!("    {f}");
            }
        }
    }
    if !deaths {
        return;
    }

    let pawn = sers.get("CCSPlayerPawn").expect("pawn serializer").clone();
    let key = |n: &str| pawn.resolve_field_key(n);
    let keys: Vec<(&str, Option<u64>)> = PAWN_FIELDS.iter().map(|n| (*n, key(n))).collect();
    for (n, k) in &keys {
        if k.is_none() {
            println!("unresolved pawn field {n}");
        }
    }
    let health = key("m_iHealth");
    let rag = sers.get("CRagdollProp").cloned();
    let rag_pos = rag.as_ref().and_then(|s| s.resolve_field_key("m_ragPos"));

    let mut filter: HashSet<&str> = HashSet::new();
    filter.insert("CCSPlayerPawn");
    filter.insert("CRagdollProp");
    filter.insert("CRagdollPropAttached");
    filter.insert("CRagdollManager");
    let mut alive: BTreeMap<i32, bool> = BTreeMap::new();
    // Traced deaths: pawn index -> death tick.
    let mut traced: Vec<(i32, u32)> = Vec::new();
    let mut rag_ids: BTreeMap<String, HashSet<(i32, u32)>> = BTreeMap::new();
    let mut rag_pos_seen = 0usize;
    let mut ticks = 0usize;
    parser
        .run_to_end_filtered(&filter, |ctx| {
            ticks += 1;
            let tick = ctx.tick() as u32;
            for (_, e) in ctx.entities().iter() {
                let class = &*e.class_name;
                if class != "CCSPlayerPawn" {
                    rag_ids
                        .entry(class.to_string())
                        .or_default()
                        .insert((e.index, e.serial));
                    if rag_pos.and_then(|k| e.fields.get(&k)).is_some() {
                        rag_pos_seen += 1;
                    }
                    continue;
                }
                let hp = e.get_i64(health);
                let was = alive.insert(e.index, hp > 0).unwrap_or(false);
                if was && hp <= 0 && traced.len() < DEATHS && tick > 2000 {
                    traced.push((e.index, tick));
                    println!("death {}: pawn {} at tick {tick}", traced.len(), e.index);
                }
                for (n, &(idx, at)) in traced.iter().enumerate() {
                    if idx != e.index || tick + 8 < at || tick > at + AFTER {
                        continue;
                    }
                    let rel = tick as i64 - i64::from(at);
                    if rel % i64::from(STEP) != 0 && !(-2..=4).contains(&rel) {
                        continue;
                    }
                    let mut row = format!("  d{} t{rel:+} active={}", n + 1, e.active);
                    for (name, k) in &keys {
                        row.push_str(&format!(
                            " {}={}",
                            &name[2..],
                            show(k.and_then(|k| e.fields.get(&k)))
                        ));
                    }
                    println!("{row}");
                }
            }
        })
        .expect("play");
    println!("ticks: {ticks}");
    for (class, ids) in &rag_ids {
        println!("entity class {class}: {} distinct entities", ids.len());
    }
    println!("entity-ticks with m_ragPos: {rag_pos_seen}");
}
