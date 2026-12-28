//! Demos recorded without their event list (research §36).
//!
//! CS2 writes game events as an id and unnamed values. The names are in one
//! message at the start of the demo, `CMsgSource1LegacyGameEventList`. Some
//! servers' demos from 2023 don't have it. The events are still there, but
//! awpy 3.3.1 can only call them `event_53`, and it looks for `player_death`,
//! `smokegrenade_detonate` and so on. So it finds no kills, smokes or fires,
//! and reports no error.
//!
//! [`missing`] works out which events those are, and [`named_parser`] puts
//! their descriptions into a copy of the demo in memory and gives a parser
//! over that copy. The demo file is only ever read.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow};
use awpy::{GameEvent, Parser};

use crate::timeline::Timeline;

/// An event's values in order: name and type (1 string, 2 float, 4 short,
/// 5 byte, 6 bool, 8 pawn handle, 9 player slot).
type Keys = &'static [(&'static str, u64)];

/// `player_death`. The same in every list seen from patch 13961 to 14202,
/// and no other event starts with these types (§36).
const DEATH: Keys = &[
    ("userid", 9),
    ("userid_pawn", 8),
    ("attacker", 9),
    ("attacker_pawn", 8),
    ("assister", 9),
    ("assister_pawn", 8),
    ("assistedflash", 6),
    ("weapon", 1),
    ("weapon_itemid", 1),
    ("weapon_fauxitemid", 1),
    ("weapon_originalowner_xuid", 1),
    ("headshot", 6),
    ("dominated", 4),
    ("revenge", 4),
    ("wipe", 4),
    ("penetrated", 4),
    ("noreplay", 6),
    ("noscope", 6),
    ("thrusmoke", 6),
    ("attackerblind", 6),
    ("distance", 2),
    ("dmg_health", 4),
    ("dmg_armor", 5),
    ("hitgroup", 5),
];
const SMOKE: Keys = &[
    ("userid", 9),
    ("userid_pawn", 8),
    ("entityid", 4),
    ("x", 2),
    ("y", 2),
    ("z", 2),
];
const FIRE: Keys = &[("entityid", 4), ("x", 2), ("y", 2), ("z", 2)];

/// The events awpy takes smokes and fires from. Other events have the same
/// types, so these go by id. Every id is the same in the lists of patches
/// 13961, 13964, 13985 and 13990; they moved around 13992 (§36).
const BY_ID: [(u32, &str, Keys); 4] = [
    (190, "smokegrenade_detonate", SMOKE),
    (191, "smokegrenade_expired", SMOKE),
    (196, "inferno_startburn", FIRE),
    (197, "inferno_expire", FIRE),
];
const BY_ID_LAST_PATCH: i32 = 13990;

pub(crate) struct Descriptor {
    id: u32,
    name: &'static str,
    keys: Keys,
}

impl Descriptor {
    /// Whether `tl` has nothing yet of what this event gives: kills, or a
    /// smoke or fire, which needs its start.
    fn adds_to(&self, tl: &Timeline) -> bool {
        match self.name {
            "player_death" => tl.kills.is_empty(),
            "smokegrenade_detonate" | "inferno_startburn" => tl.effects.is_empty(),
            _ => false,
        }
    }
}

/// `GE_Source1LegacyGameEventList` and `GE_Source1LegacyGameEvent`.
const EVENT_LIST: u32 = 205;
const EVENT: u32 = 207;
/// `DEM_FileHeader`, `DEM_SignonPacket` and the "compressed" flag.
const FILE_HEADER: u64 = 1;
const SIGNON_PACKET: u64 = 8;
const COMPRESSED: u64 = 64;
/// Magic, then the file offsets of the file info and the spawn groups.
const HEADER_SIZE: usize = 16;

/// The events `parser`'s demo has but doesn't name. Empty when it has its
/// event list, and when they can't add anything to `known`, a timeline of it.
/// `patch` is its header's.
///
/// awpy's event scan believes the sizes a demo claims, so a hostile one could
/// ask for gigabytes. Call this only for a demo that has been parsed, now or
/// for its cache: those passes have limits.
pub(crate) fn missing(
    parser: &Parser,
    patch: Option<i32>,
    known: &Timeline,
) -> Result<Vec<Descriptor>> {
    let events = parser
        .events_shared()
        .map_err(|e| anyhow!("awpy events: {e}"))?;
    let mut names = missing_names(&events, patch);
    if !names.iter().any(|d| d.adds_to(known)) {
        names.clear();
    }
    Ok(names)
}

/// A parser over a copy of `demo` in memory that names `events`.
pub(crate) fn named_parser(demo: &Path, events: &[Descriptor]) -> Result<Parser> {
    use std::io::Read as _;
    let context = || format!("reading {}", demo.display());
    let mut file = std::fs::File::open(demo).with_context(context)?;
    // Room for the packet too, so putting it in doesn't copy the demo again.
    let size = usize::try_from(file.metadata().with_context(context)?.len())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size.saturating_add(16 * 1024))?;
    file.read_to_end(&mut bytes).with_context(context)?;
    describe(&mut bytes, events).context("unexpected start of the demo")?;
    Ok(Parser::from_bytes(bytes))
}

/// The events to describe in a demo without an event list. Empty if any event
/// has a name, so the demo has its list. An event is taken only when every
/// one with its id has the right types.
fn missing_names(events: &[GameEvent], patch: Option<i32>) -> Vec<Descriptor> {
    // Each id's types, up to where its events agree.
    let mut types: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
    for e in events.iter().filter(|e| e.msg_type == EVENT) {
        let id = e.name.strip_prefix("event_").and_then(|n| n.parse().ok());
        let Some(id) = id else {
            return Vec::new();
        };
        let these = key_types(&e.payload).unwrap_or_default();
        let all = types.entry(id).or_insert_with(|| these.clone());
        let same = all.iter().zip(&these).take_while(|(a, b)| a == b).count();
        all.truncate(same);
    }
    // Newer patches add values at the end.
    let fits = |id: &u32, keys: Keys| {
        types.get(id).is_some_and(|t| {
            t.len() >= keys.len() && t.iter().zip(keys).all(|(t, (_, want))| t == want)
        })
    };

    let mut out = Vec::new();
    let deaths: Vec<u32> = types.keys().copied().filter(|id| fits(id, DEATH)).collect();
    if let [id] = deaths[..] {
        out.push(Descriptor {
            id,
            name: "player_death",
            keys: DEATH,
        });
    }
    if patch.is_some_and(|p| p <= BY_ID_LAST_PATCH) {
        let known = BY_ID.into_iter().filter(|(id, _, keys)| fits(id, keys));
        out.extend(known.map(|(id, name, keys)| Descriptor { id, name, keys }));
    }
    out
}

/// Put a signon packet holding `events`' descriptions into `demo`, after its
/// file header. `None`, with `demo` unchanged, if it doesn't start like one.
fn describe(demo: &mut Vec<u8>, events: &[Descriptor]) -> Option<()> {
    // The command after the file header: varint command, tick, body size.
    let mut rest = demo.get(HEADER_SIZE..)?;
    let command = varint(&mut rest)?;
    let _tick = varint(&mut rest)?;
    let size = usize::try_from(varint(&mut rest)?).ok()?;
    if command & !COMPRESSED != FILE_HEADER {
        return None;
    }
    let at = demo.len() - rest.get(size..)?.len();

    let mut list = Vec::new();
    for event in events {
        let mut descriptor = Vec::new();
        put_varint_field(&mut descriptor, 1, u64::from(event.id));
        put_bytes_field(&mut descriptor, 2, event.name.as_bytes());
        for &(name, kind) in event.keys {
            let mut key = Vec::new();
            put_varint_field(&mut key, 1, kind);
            put_bytes_field(&mut key, 2, name.as_bytes());
            put_bytes_field(&mut descriptor, 3, &key);
        }
        put_bytes_field(&mut list, 1, &descriptor);
    }

    // CDemoPacket.data (field 3), then the command around it at tick -1.
    let mut body = Vec::new();
    put_bytes_field(&mut body, 3, &packet_message(EVENT_LIST, &list));
    let mut packet = Vec::new();
    put_varint(&mut packet, SIGNON_PACKET);
    put_varint(&mut packet, u64::from(u32::MAX));
    put_varint(&mut packet, body.len() as u64);
    packet.extend_from_slice(&body);

    // Both offsets in the header point past the new packet. 0 is "none".
    let added = u32::try_from(packet.len()).ok()?;
    let mut offsets = [0; 2];
    for (new, at) in offsets.iter_mut().zip([8, 12]) {
        let offset = u32::from_le_bytes(demo[at..at + 4].try_into().ok()?);
        if offset != 0 {
            *new = offset.checked_add(added)?;
        }
    }
    demo[8..12].copy_from_slice(&offsets[0].to_le_bytes());
    demo[12..16].copy_from_slice(&offsets[1].to_le_bytes());
    demo.splice(at..at, packet);
    Some(())
}

/// One message as a demo packet holds it, packed from the low bit up: a
/// 10-bit type (`kind` 16 to 255: low 4 bits, the marker 16, the high 4), a
/// varint size, the bytes.
fn packet_message(kind: u32, message: &[u8]) -> Vec<u8> {
    debug_assert!((16..256).contains(&kind));
    let mut bytes = Vec::new();
    put_varint(&mut bytes, message.len() as u64);
    bytes.extend_from_slice(message);

    let mut held = (kind & 15) | 16 | ((kind >> 4) << 6);
    let mut bits = 10;
    let mut out = Vec::with_capacity(bytes.len() + 2);
    for b in bytes {
        held |= u32::from(b) << bits;
        bits += 8;
        while bits >= 8 {
            out.push((held & 0xff) as u8);
            held >>= 8;
            bits -= 8;
        }
    }
    out.push(held as u8);
    out
}

/// The type of each value in a `CMsgSource1LegacyGameEvent`: field 1 of each
/// field 3. `None` if it isn't valid protobuf.
fn key_types(mut event: &[u8]) -> Option<Vec<u64>> {
    let mut types = Vec::new();
    while !event.is_empty() {
        if let (3, Field::Bytes(mut key)) = next_field(&mut event)? {
            let mut kind = 0;
            while !key.is_empty() {
                if let (1, Field::Varint(v)) = next_field(&mut key)? {
                    kind = v;
                }
            }
            types.push(kind);
        }
    }
    Some(types)
}

enum Field<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

/// Take one protobuf field off the front of `b`: its number and value.
fn next_field<'a>(b: &mut &'a [u8]) -> Option<(u64, Field<'a>)> {
    let tag = varint(b)?;
    let value = match tag & 7 {
        0 => Field::Varint(varint(b)?),
        1 => {
            take(b, 8)?;
            Field::Fixed
        }
        2 => {
            let n = usize::try_from(varint(b)?).ok()?;
            Field::Bytes(take(b, n)?)
        }
        5 => {
            take(b, 4)?;
            Field::Fixed
        }
        _ => return None,
    };
    Some((tag >> 3, value))
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let byte = take(b, 1)?[0];
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_varint_field(out: &mut Vec<u8>, number: u64, v: u64) {
    put_varint(out, number << 3);
    put_varint(out, v);
}

fn put_bytes_field(out: &mut Vec<u8>, number: u64, bytes: &[u8]) {
    put_varint(out, (number << 3) | 2);
    put_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const PATCH: Option<i32> = Some(13969);

    fn with_descriptors(demo: &[u8], events: &[Descriptor]) -> Option<Vec<u8>> {
        let mut out = demo.to_vec();
        let done = describe(&mut out, events);
        assert!(done.is_some() || out == demo, "refused but changed");
        done.map(|()| out)
    }

    /// A demo awpy parses from end to end: patch 13969, no players, no event
    /// list, and `kills` unnamed kills.
    pub(crate) fn parsable_demo(kills: usize) -> Vec<u8> {
        let before = u64::from(u32::MAX);
        let mut out = b"PBDEMS2\0".to_vec();
        out.extend_from_slice(&[0; 8]);
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, b"PBDEMS2");
        put_varint_field(&mut header, 2, 13969);
        out.extend(command(FILE_HEADER, before, &header));
        // Empty DEM_SendTables and DEM_ClassInfo, DEM_SyncTick.
        let mut tables = Vec::new();
        put_bytes_field(&mut tables, 1, &[0]);
        out.extend(command(4, before, &tables));
        out.extend(command(5, before, &[]));
        out.extend(command(3, before, &[]));
        for tick in 0..kills as u64 {
            let mut body = Vec::new();
            put_bytes_field(&mut body, 3, &packet_message(EVENT, &of(53, DEATH)));
            out.extend(command(7, tick + 100, &body));
        }
        out.extend(command(0, 200, &[]));
        out
    }

    /// An event payload with id `id` and a made-up value of each type.
    fn event(id: u64, kinds: impl IntoIterator<Item = u64>) -> Vec<u8> {
        let mut event = Vec::new();
        put_varint_field(&mut event, 2, id);
        for kind in kinds {
            let mut key = Vec::new();
            put_varint_field(&mut key, 1, kind);
            match kind {
                1 => put_bytes_field(&mut key, 2, b"ak47"),
                2 => {
                    put_varint(&mut key, (3 << 3) | 5);
                    key.extend_from_slice(&1.5f32.to_le_bytes());
                }
                4 => put_varint_field(&mut key, 5, 3),
                5 => put_varint_field(&mut key, 6, 1),
                6 => put_varint_field(&mut key, 7, 1),
                _ => put_varint_field(&mut key, 4, 2),
            }
            put_bytes_field(&mut event, 3, &key);
        }
        event
    }

    fn of(id: u64, keys: Keys) -> Vec<u8> {
        event(id, keys.iter().map(|&(_, kind)| kind))
    }

    /// A kill as patch 14012 and later write it, with one more value.
    fn newer_death(id: u64) -> Vec<u8> {
        event(id, DEATH.iter().map(|&(_, kind)| kind).chain([6]))
    }

    fn command(kind: u64, tick: u64, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, kind);
        put_varint(&mut out, tick);
        put_varint(&mut out, body.len() as u64);
        out.extend_from_slice(body);
        out
    }

    /// A demo with a file header and one packet per event from tick 100, no
    /// event list.
    fn demo(events: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"PBDEMS2\0".to_vec();
        out.extend_from_slice(&[0; 8]);
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, b"PBDEMS2");
        out.extend(command(FILE_HEADER, u64::from(u32::MAX), &header));
        for (tick, event) in events.iter().enumerate() {
            let mut body = Vec::new();
            put_bytes_field(&mut body, 3, &packet_message(EVENT, event));
            out.extend(command(7, tick as u64 + 100, &body));
        }
        let info = u32::try_from(out.len()).unwrap();
        out[8..12].copy_from_slice(&info.to_le_bytes());
        out.extend(command(0, 200, &[]));
        out
    }

    fn events(demo: Vec<u8>) -> Vec<GameEvent> {
        Parser::from_bytes(demo).events(None).unwrap()
    }

    fn found(demo: Vec<u8>, patch: Option<i32>) -> Vec<(u32, &'static str)> {
        let names = missing_names(&events(demo), patch);
        names.into_iter().map(|d| (d.id, d.name)).collect()
    }

    #[test]
    fn a_demo_without_its_event_list_gets_its_names_back() {
        let plain = demo(&[
            event(12, [9]),
            of(53, DEATH),
            of(189, SMOKE),
            of(190, SMOKE),
            of(196, FIRE),
            newer_death(53),
            of(191, SMOKE),
            of(197, FIRE),
        ]);
        let before = events(plain.clone());
        let after = events(with_descriptors(&plain, &missing_names(&before, PATCH)).unwrap());
        let names: Vec<_> = after.iter().map(|e| (e.tick, e.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (100, "event_12"),
                (101, "player_death"),
                (102, "event_189"), // A flashbang: Sightline doesn't use it.
                (103, "smokegrenade_detonate"),
                (104, "inferno_startburn"),
                (105, "player_death"),
                (106, "smokegrenade_expired"),
                (107, "inferno_expire"),
            ]
        );
        let value = |event: usize, name: &str| {
            let found = after[event].keys.iter().find(|(k, _)| k == name);
            found.map(|(_, v)| v.as_str())
        };
        for kill in [1, 5] {
            assert_eq!(value(kill, "weapon"), Some("ak47"));
            assert_eq!(value(kill, "headshot"), Some("true"));
            assert_eq!(value(kill, "distance"), Some("1.5"));
            assert_eq!(value(kill, "hitgroup"), Some("1"));
        }
        assert_eq!(value(3, "entityid"), Some("3"));
        // The events themselves don't change.
        assert_eq!(after.len(), before.len());
        assert!(
            after
                .iter()
                .zip(&before)
                .all(|(a, b)| a.payload == b.payload)
        );
    }

    #[test]
    fn the_header_offsets_move_with_the_rest_of_the_file() {
        let plain = demo(&[of(53, DEATH)]);
        let offset =
            |d: &[u8], at: usize| u32::from_le_bytes(d[at..at + 4].try_into().unwrap()) as usize;
        let names = missing_names(&events(plain.clone()), PATCH);
        let fixed = with_descriptors(&plain, &names).unwrap();
        assert_eq!(fixed[offset(&fixed, 8)..], plain[offset(&plain, 8)..]);
        assert_eq!(offset(&fixed, 12), 0, "no offset stays none");
    }

    #[test]
    fn only_clear_events_are_named() {
        assert_eq!(found(demo(&[event(12, [9])]), PATCH), []);
        // Two ids that could be kills, or one id with two shapes.
        assert_eq!(found(demo(&[of(53, DEATH), of(54, DEATH)]), PATCH), []);
        assert_eq!(found(demo(&[of(53, DEATH), event(53, [4])]), PATCH), []);
        // Smoke and fire ids moved in later patches: kills only there.
        let smoke = || demo(&[of(53, DEATH), of(190, SMOKE)]);
        let both = [(53, "player_death"), (190, "smokegrenade_detonate")];
        assert_eq!(found(smoke(), Some(13990)), both);
        assert_eq!(found(smoke(), Some(13992)), both[..1]);
        assert_eq!(found(smoke(), None), both[..1]);
        // The right id with the wrong types.
        assert_eq!(found(demo(&[of(190, FIRE)]), PATCH), []);
        // A demo with a list is left as it is.
        let plain = smoke();
        let names = missing_names(&events(plain.clone()), PATCH);
        let listed = with_descriptors(&plain, &names).unwrap();
        assert_eq!(found(listed, PATCH), []);
    }

    #[test]
    fn a_cache_that_has_what_the_events_give_is_left_alone() {
        use crate::timeline::{AreaEffect, EffectKind, Team};
        let nothing = Timeline::default();
        let mut effects = Timeline::default();
        effects.effects.push(AreaEffect {
            kind: EffectKind::Smoke,
            team: Team::Ct,
            start_tick: 1,
            end_tick: 2,
            pos: [0.0; 3],
        });
        let adds = |demo: Vec<u8>, tl: &Timeline| {
            let names = missing(&Parser::from_bytes(demo), PATCH, tl).unwrap();
            !names.is_empty()
        };
        let smokes = || demo(&[of(190, SMOKE)]);
        let kills = || demo(&[of(53, DEATH), of(190, SMOKE)]);
        // An end alone gives nothing, so it's never worth a parse.
        assert!(!adds(demo(&[of(191, SMOKE), of(197, FIRE)]), &nothing));
        assert!(adds(smokes(), &nothing));
        assert!(!adds(smokes(), &effects), "no kills to find, ever");
        assert!(adds(kills(), &effects));
    }

    #[test]
    fn damaged_bytes_are_refused_not_a_panic() {
        let whole = demo(&[of(53, DEATH)]);
        for n in 0..24 {
            assert!(with_descriptors(&whole[..n], &[]).is_none());
        }
        let event = of(53, DEATH);
        for n in 0..event.len() {
            let _ = key_types(&event[..n]);
        }
    }
}
