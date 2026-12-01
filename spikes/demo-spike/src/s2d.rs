//! source2-demo backend: an `Observer` reads every `CCSPlayerController`
//! and its pawn at the end of each sampled tick.
//!
//! Property names are not documented by the crate for CS2, so each value is
//! looked up from a candidate list; `--dump-fields` prints the real names.

use anyhow::{Context as _, Result, anyhow};
use source2_demo::prelude::*;

use crate::{Opts, Row, Timeline, cell_to_world};

const CONTROLLER_CLASS: &str = "CCSPlayerController";

/// CS2 sends `m_angEyeAngles` with the `qangle_precise` encoder: each present
/// component is `angle + 180` in 20 bits, and an absent one decodes as 0.
/// source2-demo 0.6.0 returns the raw value; pbdems2/awpy subtract 180 from
/// present components only (pbdems2 `field_decoder.rs`, `Decoder::QAnglePrecise`).
/// The raw value doesn't say whether a component was present, so treat exact 0 as absent.
fn recentre(raw: f32) -> f32 {
    if raw == 0.0 { 0.0 } else { raw - 180.0 }
}

/// Candidate (cell, offset) property names for the pawn origin, per axis.
const ORIGIN_CANDIDATES: &[([&str; 3], [&str; 3])] = &[
    (
        [
            "CBodyComponent.m_cellX",
            "CBodyComponent.m_cellY",
            "CBodyComponent.m_cellZ",
        ],
        [
            "CBodyComponent.m_vecX",
            "CBodyComponent.m_vecY",
            "CBodyComponent.m_vecZ",
        ],
    ),
    (
        [
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellX",
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellY",
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_cellZ",
        ],
        [
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecX",
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecY",
            "CBodyComponent.m_skeletonInstance.m_vecOrigin.m_vecZ",
        ],
    ),
];

/// Substrings that make a field interesting for `--dump-fields`.
const DUMP_FILTER: &[&str] = &[
    "cell",
    "m_vec",
    "Ang",
    "Team",
    "life",
    "Health",
    "PlayerPawn",
    "PlayerName",
    "steam",
    "Alive",
];

struct Collector {
    from: i32,
    to: i32,
    every: i32,
    dump: bool,
    dumped: bool,
    origin: Option<usize>,
    last_sample: Option<i32>,
    timeline: Timeline,
    ticks_seen: u64,
    max_tick: i32,
    classes_logged: bool,
}

fn int(e: &Entity, name: &str) -> Option<i64> {
    Some(match e.get_property(name).ok()? {
        FieldValue::Signed8(v) => i64::from(*v),
        FieldValue::Signed16(v) => i64::from(*v),
        FieldValue::Signed32(v) => i64::from(*v),
        FieldValue::Signed64(v) => *v,
        FieldValue::Unsigned8(v) => i64::from(*v),
        FieldValue::Unsigned16(v) => i64::from(*v),
        FieldValue::Unsigned32(v) => i64::from(*v),
        FieldValue::Unsigned64(v) => i64::try_from(*v).ok()?,
        FieldValue::Boolean(v) => i64::from(*v),
        _ => return None,
    })
}

fn float(e: &Entity, name: &str) -> Option<f32> {
    match e.get_property(name).ok()? {
        FieldValue::Float(v) => Some(*v),
        _ => None,
    }
}

fn string(e: &Entity, name: &str) -> Option<String> {
    match e.get_property(name).ok()? {
        FieldValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn vec3(e: &Entity, name: &str) -> Option<[f32; 3]> {
    match e.get_property(name).ok()? {
        FieldValue::Vector3D(v) => Some(*v),
        _ => None,
    }
}

fn dump(label: &str, e: &Entity) {
    eprintln!(
        "--- {label}: class {} index {} ---",
        e.class().name(),
        e.index()
    );
    for f in e.fields() {
        if DUMP_FILTER.iter().any(|s| f.name.contains(s)) {
            eprintln!("  {} : {} = {:?}", f.name, f.field_type, f.value);
        }
    }
}

impl Collector {
    fn origin(&mut self, pawn: &Entity) -> Option<[f32; 3]> {
        let candidates = match self.origin {
            Some(i) => &ORIGIN_CANDIDATES[i..=i],
            None => ORIGIN_CANDIDATES,
        };
        for (offset, (cells, vecs)) in candidates.iter().enumerate() {
            let axis = |i: usize| Some(cell_to_world(int(pawn, cells[i])?, float(pawn, vecs[i])?));
            if let (Some(x), Some(y), Some(z)) = (axis(0), axis(1), axis(2)) {
                if self.origin.is_none() {
                    self.origin = Some(offset);
                    eprintln!("[source2-demo] origin fields: {:?} + {:?}", cells, vecs);
                }
                return Some([x, y, z]);
            }
        }
        None
    }
}

impl Observer for Collector {
    fn interests(&self) -> Interests {
        Interests::TICK_END | Interests::ENTITY_STATE
    }

    fn on_tick_end(&mut self, ctx: &Context) -> ObserverResult {
        let tick = ctx.tick() as i32;
        self.ticks_seen += 1;
        self.max_tick = self.max_tick.max(tick);
        if !self.classes_logged && ctx.entities().iter().count() > 50 {
            self.classes_logged = true;
            let mut names: Vec<&str> = ctx.entities().iter().map(|e| e.class().name()).collect();
            names.sort_unstable();
            names.dedup();
            let players: Vec<&&str> = names.iter().filter(|n| n.contains("Player")).collect();
            eprintln!(
                "[source2-demo] tick {tick}: {} entities, {} classes; player classes: {players:?}",
                ctx.entities().iter().count(),
                names.len()
            );
        }
        if tick < self.from || tick > self.to {
            return Ok(());
        }
        if let Some(last) = self.last_sample
            && tick - last < self.every
        {
            return Ok(());
        }
        let mut sampled = false;
        for ctrl in ctx.entities().iter() {
            if ctrl.class().name() != CONTROLLER_CLASS {
                continue;
            }
            let Some(handle) = int(ctrl, "m_hPlayerPawn") else {
                continue;
            };
            let Ok(pawn) = ctx.entities().get_by_handle(handle as usize) else {
                continue;
            };
            if self.dump && !self.dumped {
                dump("controller", ctrl);
                dump("pawn", pawn);
                self.dumped = true;
            }
            let Some(pos) = self.origin(pawn) else {
                continue;
            };
            let name = string(ctrl, "m_iszPlayerName").unwrap_or_else(|| "?".into());
            let angles = vec3(pawn, "m_angEyeAngles").unwrap_or_default();
            let team = int(pawn, "m_iTeamNum").unwrap_or(0);
            let life_state = int(pawn, "m_lifeState").unwrap_or(0);
            let health = int(pawn, "m_iHealth").unwrap_or(0);
            let player = self.timeline.intern(&name);
            self.timeline.rows.push(Row {
                tick,
                player,
                team: u8::try_from(team).unwrap_or(0),
                alive: life_state == 0 && health > 0,
                pos,
                pitch: recentre(angles[0]),
                yaw: recentre(angles[1]),
            });
            sampled = true;
        }
        if sampled {
            self.last_sample = Some(tick);
        }
        Ok(())
    }
}

pub fn parse(opts: &Opts) -> Result<Timeline> {
    let bytes =
        std::fs::read(&opts.demo).with_context(|| format!("reading {}", opts.demo.display()))?;
    let mut parser = Parser::new(&bytes).map_err(|e| anyhow!("source2-demo: {e}"))?;
    let collector = parser.add_observer(Collector {
        from: opts.from,
        to: opts.to,
        every: opts.every,
        dump: opts.dump_fields,
        dumped: false,
        origin: None,
        last_sample: None,
        timeline: Timeline::default(),
        ticks_seen: 0,
        max_tick: 0,
        classes_logged: false,
    });
    parser
        .run_to_end()
        .map_err(|e| anyhow!("source2-demo run: {e}"))?;
    drop(parser);
    let collector = std::rc::Rc::try_unwrap(collector)
        .map_err(|_| anyhow!("observer still borrowed"))?
        .into_inner();
    eprintln!(
        "[source2-demo] tick callbacks: {}, max tick {}",
        collector.ticks_seen, collector.max_tick
    );
    if collector.origin.is_none() {
        eprintln!("[source2-demo] no origin candidate matched; run with --dump-fields");
    }
    Ok(collector.timeline)
}

#[cfg(test)]
mod tests {
    use super::recentre;

    #[test]
    fn recentre_removes_qangle_precise_bias() {
        // Raw pitch from a real dump: 187.47998 -> 7.48 degrees (looking slightly down).
        assert!((recentre(187.479_98) - 7.479_98).abs() < 1e-4);
        assert!((recentre(352.124_18) - 172.124_18).abs() < 1e-4);
        // Absent component (decodes as raw 0) stays 0.
        assert_eq!(recentre(0.0), 0.0);
    }
}
