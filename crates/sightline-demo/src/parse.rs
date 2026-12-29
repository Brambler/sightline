//! Demo file to [`Timeline`] with awpy 3.3.1 (docs/research.md §2).
//!
//! awpy decodes the demo in parallel segments; `snapshots_query_chunks` hands
//! each segment's `PlayerState` rows to a compact collector so the full
//! per-row structs (strings, inventory) never pile up in memory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use anyhow::{Result, anyhow};
use awpy::{Context, FieldValue, Parser, PlayerState, ProjectileSelection};
use sightline_core::TickRate;

use crate::event_names;
use crate::timeline::{
    AreaEffect, DemoInfo, EffectKind, GrenadeKind, GrenadeTrack, KillEvent, NO_AGENT, Player,
    PlayerSample, RoundSpan, Team, Timeline, TrackPoint, eye_height_guess,
};

/// Identifies the parser in the cache header, so a parser upgrade
/// invalidates old caches.
pub const PARSER_ID: &str = "awpy 3.3.1";

/// Who a row belongs to. Bots have no SteamID (or 0), so fall back to name.
#[derive(Clone, PartialEq, Eq, Hash)]
enum PlayerKey {
    Steam(u64),
    Name(String),
}

#[derive(Default)]
struct Players {
    list: Vec<Player>,
    index: HashMap<PlayerKey, u16>,
}

impl Players {
    fn intern(&mut self, steamid: Option<u64>, name: &str) -> u16 {
        let steamid = steamid.filter(|&id| id != 0);
        let key = match steamid {
            Some(id) => PlayerKey::Steam(id),
            None => PlayerKey::Name(name.to_owned()),
        };
        if let Some(&i) = self.index.get(&key) {
            return i;
        }
        let i = u16::try_from(self.list.len()).expect("under 65536 players");
        self.list.push(Player {
            name: name.to_owned(),
            steamid,
            crosshair: None,
        });
        self.index.insert(key, i);
        i
    }

    /// The player already in the table with this SteamID (or, without one,
    /// this name). Never adds a player.
    fn find(&self, steamid: Option<u64>, name: Option<&str>) -> Option<u16> {
        let key = match steamid.filter(|&id| id != 0) {
            Some(id) => PlayerKey::Steam(id),
            None => PlayerKey::Name(name?.to_owned()),
        };
        self.index.get(&key).copied()
    }
}

/// One awpy segment's rows, with a segment-local player table.
#[derive(Default)]
struct Chunk {
    players: Players,
    rows: Vec<(i32, PlayerSample)>,
}

impl Extend<PlayerState> for Chunk {
    fn extend<I: IntoIterator<Item = PlayerState>>(&mut self, iter: I) {
        for s in iter {
            let (Some(x), Some(y), Some(z)) = (s.x, s.y, s.z) else {
                continue;
            };
            // A camera made from such a sample would never equal itself, and
            // the project would no longer open.
            if ![x, y, z, s.pitch, s.yaw].iter().all(|v| v.is_finite()) {
                continue;
            }
            let player = self
                .players
                .intern(s.steamid, s.name.as_deref().unwrap_or("?"));
            self.rows.push((
                s.tick,
                PlayerSample {
                    player,
                    team: Team::from_side(s.side),
                    alive: s.health > 0,
                    pos: [x, y, z],
                    pitch: s.pitch,
                    yaw: s.yaw,
                    // Filled in from the body pass ([`body_chunks`]).
                    body_yaw: s.yaw,
                    agent: NO_AGENT,
                    weapon: crate::weapon::weapon_code(s.active_weapon),
                    crouched: s.is_crouched,
                    airborne: s.is_jumping,
                    // Filled in from the body pass too.
                    eye_height: eye_height_guess(s.is_crouched),
                },
            ));
        }
    }
}

const PAWN_CLASS: &str = "CCSPlayerPawn";
const CONTROLLER_CLASS: &str = "CCSPlayerController";

/// What awpy's `PlayerState` doesn't carry: the body's own yaw, the agent
/// (research §19.5) and the eye height (§22.10).
#[derive(Clone, Copy)]
struct BodyRow {
    tick: i32,
    player: u16,
    body_yaw: Option<f32>,
    agent: u16,
    eye_height: Option<f32>,
}

/// Field keys for [`BodyChunk`], resolved once per segment.
struct BodyKeys {
    steamid: Option<u64>,
    name: Option<u64>,
    pawn: Option<u64>,
    agent: Option<u64>,
    rotation: Option<u64>,
    view_z: Option<u64>,
    crosshair: Option<u64>,
}

impl BodyKeys {
    fn resolve(ctx: &Context) -> Self {
        let sers = ctx.serializers();
        let key = |class: &str, name: &str| sers.get(class).and_then(|s| s.resolve_field_key(name));
        Self {
            steamid: key(CONTROLLER_CLASS, "m_steamID"),
            name: key(CONTROLLER_CLASS, "m_iszPlayerName"),
            pawn: key(CONTROLLER_CLASS, "m_hPlayerPawn"),
            agent: key(CONTROLLER_CLASS, "m_nPawnCharacterDefIndex"),
            rotation: key(
                PAWN_CLASS,
                "CBodyComponent.m_skeletonInstance.m_angRotation",
            ),
            view_z: key(PAWN_CLASS, "m_vecViewOffset.m_vecZ"),
            crosshair: key(CONTROLLER_CLASS, "m_szCrosshairCodes"),
        }
    }
}

/// One segment's [`BodyRow`]s, with a segment-local player table keyed the
/// same way as [`Chunk`]'s (the controller's SteamID, else its name).
#[derive(Default)]
struct BodyChunk {
    players: Players,
    rows: Vec<BodyRow>,
}

impl BodyChunk {
    fn read(&mut self, ctx: &Context, k: &BodyKeys) {
        let entities = ctx.entities();
        for (_, c) in entities.iter() {
            if !c.active || c.class_name.as_ref() != CONTROLLER_CLASS {
                continue;
            }
            let Some(pawn) = c
                .get_handle(k.pawn)
                .and_then(|h| entities.get_by_handle(h))
                .filter(|p| p.class_name.as_ref() == PAWN_CLASS)
            else {
                continue;
            };
            let body_yaw = match pawn.field_value(k.rotation) {
                Some(FieldValue::QAngle(a)) => Some(a[1]),
                _ => None,
            };
            let eye_height = match pawn.field_value(k.view_z) {
                Some(FieldValue::F32(z)) => Some(*z),
                _ => None,
            };
            let agent = c
                .get_u64(k.agent)
                .and_then(|n| u16::try_from(n).ok())
                .filter(|&n| n != u16::MAX)
                .unwrap_or(NO_AGENT);
            let name = c.get_string(k.name);
            let player = self
                .players
                .intern(c.get_u64(k.steamid), name.as_deref().unwrap_or("?"));
            if let Some(code) = c.get_string(k.crosshair).filter(|s| !s.is_empty()) {
                let kept = &mut self.players.list[usize::from(player)].crosshair;
                if kept.as_deref() != Some(code.as_str()) {
                    *kept = Some(code);
                }
            }
            self.rows.push(BodyRow {
                tick: ctx.tick(),
                player,
                body_yaw,
                agent,
                eye_height,
            });
        }
    }
}

/// A second, lighter pass over the demo (pawns and controllers only) for
/// [`BodyRow`]s, split into segments the way awpy splits its own.
fn body_chunks(parser: &Parser) -> Result<Vec<BodyChunk>> {
    let filter: HashSet<&str> = HashSet::from([PAWN_CLASS, CONTROLLER_CLASS]);
    awpy(
        "body pass",
        parser.map_segments(true, |segment| {
            let mut out = BodyChunk::default();
            let mut keys: Option<BodyKeys> = None;
            let on_tick = |ctx: &Context| {
                let keys = keys.get_or_insert_with(|| BodyKeys::resolve(ctx));
                out.read(ctx, keys);
            };
            match segment {
                None => parser.run_to_end_filtered(&filter, on_tick)?,
                Some((start, end_tick)) => {
                    parser.decode_segment(start, end_tick, &filter, on_tick)?
                }
            }
            Ok(out)
        }),
    )
}

/// Copy body yaw, agent and eye height onto the rows with the same tick and player.
/// Rows the body pass didn't see keep the eye yaw and [`NO_AGENT`]. Each
/// player keeps the crosshair code of the last segment that saw one.
fn merge_body(rows: &mut [(i32, PlayerSample)], players: &mut Players, chunks: Vec<BodyChunk>) {
    let mut body: Vec<BodyRow> = Vec::new();
    for chunk in chunks {
        let remap: Vec<Option<u16>> = chunk
            .players
            .list
            .iter()
            .map(|p| players.find(p.steamid, Some(&p.name)))
            .collect();
        for (p, to) in chunk.players.list.iter().zip(&remap) {
            if let (Some(code), Some(to)) = (&p.crosshair, to) {
                players.list[usize::from(*to)].crosshair = Some(code.clone());
            }
        }
        body.extend(chunk.rows.into_iter().filter_map(|mut r| {
            r.player = remap[usize::from(r.player)]?;
            Some(r)
        }));
    }
    body.sort_unstable_by_key(|r| (r.tick, r.player));
    for (tick, s) in rows {
        if let Ok(i) = body.binary_search_by_key(&(*tick, s.player), |r| (r.tick, r.player)) {
            let r = body[i];
            if let Some(y) = r.body_yaw.filter(|y| y.is_finite()) {
                s.body_yaw = y;
            }
            s.agent = r.agent;
            if let Some(z) = r.eye_height.filter(|z| z.is_finite()) {
                s.eye_height = z;
            }
        }
    }
}

fn awpy<T>(what: &str, r: awpy::Result<T>) -> Result<T> {
    r.map_err(|e| anyhow!("awpy {what}: {e}"))
}

/// What the start screen shows for a demo before it is opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoHeader {
    /// Empty if the header has none.
    pub map_name: String,
    pub patch_version: Option<i32>,
}

/// How much of the file [`read_header`] reads. `DEM_FileHeader` is the
/// first command after the 16-byte file header (awpy 3.3.1
/// `Parser::file_header` scans from there), and is a few hundred bytes.
const HEADER_PREFIX: u64 = 256 * 1024;

/// The map and patch of a demo, read from the start of the file only, so a
/// folder of demos can be listed quickly.
pub fn read_header(path: &Path) -> Result<DemoHeader> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(HEADER_PREFIX)
        .read_to_end(&mut bytes)?;
    let parser = Parser::from_bytes(bytes);
    let header = awpy("header", parser.file_header())?;
    Ok(DemoHeader {
        map_name: header.map_name.unwrap_or_default(),
        patch_version: header.patch_version,
    })
}

/// Parse a whole demo. Slow (seconds to tens of seconds); see
/// [`crate::cache::load_or_parse`].
pub fn parse_demo(path: &Path) -> Result<Timeline> {
    let parser = awpy("open", Parser::from_file(path))?;
    let timeline = parse(&parser)?;
    if !timeline.kills.is_empty() {
        return Ok(timeline);
    }
    // If anything about the names fails, even with a panic, the match still
    // opens without kills, and `load_or_parse` tries again the next time.
    let named = catch_unwind(AssertUnwindSafe(|| {
        let patch = timeline.info.patch_version;
        let names = event_names::missing(&parser, patch, &timeline).ok()?;
        drop(parser);
        if names.is_empty() {
            return None;
        }
        parse(&event_names::named_parser(path, &names).ok()?).ok()
    }));
    Ok(named.ok().flatten().unwrap_or(timeline))
}

/// Parse a demo that was recorded without its event list
/// (`crate::event_names`), or `None` for any other demo and when `cached`
/// already has what its events give, which only takes a scan of them.
///
/// The demo is read into memory, not mapped: a network drive that goes away
/// is then an error and not a crash, and `cached` can be used.
pub(crate) fn parse_unnamed(path: &Path, cached: &Timeline) -> Result<Option<Timeline>> {
    let names = {
        let bytes = std::fs::read(path)?;
        event_names::missing(
            &Parser::from_bytes(bytes),
            cached.info.patch_version,
            cached,
        )?
    };
    if names.is_empty() {
        return Ok(None);
    }
    parse(&event_names::named_parser(path, &names)?).map(Some)
}

fn parse(parser: &Parser) -> Result<Timeline> {
    let header = awpy("header", parser.file_header())?;
    let info = DemoInfo {
        map_name: header.map_name.unwrap_or_default(),
        tick_rate: TickRate::new(f64::from(parser.tickrate())).unwrap_or_default(),
        patch_version: header.patch_version,
    };

    let chunks = awpy(
        "player states",
        parser.snapshots_query_chunks::<Chunk>(None, &HashSet::new(), i32::MIN, i32::MAX),
    )?;
    let mut players = Players::default();
    let mut rows = Vec::new();
    for chunk in chunks {
        let remap: Vec<u16> = chunk
            .players
            .list
            .iter()
            .map(|p| players.intern(p.steamid, &p.name))
            .collect();
        rows.extend(chunk.rows.into_iter().map(|(tick, mut s)| {
            s.player = remap[usize::from(s.player)];
            (tick, s)
        }));
    }
    merge_body(&mut rows, &mut players, body_chunks(parser)?);

    let proj = awpy(
        "projectiles",
        parser.projectiles_selected(ProjectileSelection::ALL),
    )?;
    let mut tracks: BTreeMap<(i32, u32, i32), GrenadeTrack> = BTreeMap::new();
    for g in proj.grenades {
        tracks
            .entry((g.entity_id, g.entity_serial, g.start_tick))
            .or_insert_with(|| GrenadeTrack {
                kind: GrenadeKind::from_awpy(&g.grenade_type),
                team: Team::from_side(g.thrower_side.as_deref()),
                start_tick: g.start_tick,
                end_tick: g.end_tick,
                points: Vec::new(),
            })
            .points
            .push(TrackPoint {
                tick: g.tick,
                pos: [g.x, g.y, g.z],
            });
    }
    let mut effects: Vec<AreaEffect> = proj
        .smokes
        .iter()
        .map(|s| AreaEffect {
            kind: EffectKind::Smoke,
            team: Team::from_side(s.thrower_side.as_deref()),
            start_tick: s.start_tick,
            end_tick: s.end_tick,
            pos: [s.x, s.y, s.z],
        })
        .collect();
    effects.extend(proj.fires.iter().map(|f| AreaEffect {
        kind: EffectKind::Fire,
        team: Team::from_side(f.thrower_side.as_deref()),
        start_tick: f.start_tick,
        end_tick: f.end_tick,
        pos: [f.x, f.y, f.z],
    }));

    let rounds = awpy("rounds", parser.rounds())?
        .iter()
        .map(|r| RoundSpan {
            num: r.round_num,
            start_tick: r.start_tick,
            freeze_end_tick: r.freeze_end_tick,
            end_tick: r.end_tick,
            official_end_tick: r.official_end_tick,
            winner: Team::from_num(r.winner),
        })
        .collect();

    let kills = awpy("kills", parser.kills())?
        .into_iter()
        .map(|k| KillEvent {
            tick: k.tick,
            attacker: players.find(k.attacker_steamid, k.attacker_name.as_deref()),
            victim: players.find(k.victim_steamid, k.victim_name.as_deref()),
            attacker_team: Team::from_side(k.attacker_side.as_deref()),
            victim_team: Team::from_side(k.victim_side.as_deref()),
            weapon: k.weapon,
            headshot: k.headshot,
        })
        .collect();

    Ok(Timeline::new(
        info,
        players.list,
        rows,
        tracks.into_values().collect(),
        effects,
        rounds,
    )
    .with_kills(kills))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_that_isnt_a_number_is_left_out() {
        let at = |tick, x, yaw| PlayerState {
            tick,
            steamid: Some(1),
            x: Some(x),
            y: Some(2.0),
            z: Some(3.0),
            yaw,
            ..PlayerState::default()
        };
        let mut c = Chunk::default();
        c.extend([
            at(1, 1.0, 90.0),
            at(2, f32::NAN, 90.0),
            at(3, f32::INFINITY, 90.0),
            at(4, 1.0, f32::NAN),
            at(5, 1.0, 90.0),
        ]);
        let ticks: Vec<_> = c.rows.iter().map(|r| r.0).collect();
        assert_eq!(ticks, [1, 5]);
    }
}
