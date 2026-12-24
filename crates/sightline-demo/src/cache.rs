//! On-disk timeline cache, so a demo is parsed once.
//!
//! One file per demo, `<cache_dir>/<fnv1a64(path)>.sltimeline`, little-endian:
//!
//! ```text
//! magic "SLTL", u32 format version
//! str parser id            (PARSER_ID; a parser upgrade invalidates)
//! u64 demo size, u64 demo mtime (ns since the Unix epoch)
//! payload: info (map, tick rate, patch), players, frames, samples, grenades,
//!          effects, rounds, kills
//! ```
//!
//! `str` is a u32 byte length plus UTF-8; lists are a u32 count plus items.
//! A cache whose header does not match the demo on disk is ignored and
//! rewritten. Cache files are local-only (`.gitignore`: `*.sltimeline`).
//!
//! When the demo itself is missing or doesn't parse (a moved, deleted or
//! damaged `.dem`), a cache of the current format and parser is used anyway,
//! whatever demo size and time it was made for: [`LoadSource::Salvaged`].
//! The match can then still be edited; CS2 needs the real demo to record.
//! A salvaged load never writes the cache, so the only copy of the match
//! isn't replaced. A valid demo whose stamp differs is parsed again, as
//! before.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context as _, Result, bail};
use sightline_core::TickRate;

use crate::parse::{PARSER_ID, parse_demo};
use crate::timeline::{
    AreaEffect, DemoInfo, EffectKind, Frame, GrenadeKind, GrenadeTrack, KillEvent, Player,
    PlayerSample, RoundSpan, Team, Timeline, TrackPoint,
};

const MAGIC: &[u8; 4] = b"SLTL";
/// 2: the demo's patch version and the kill feed (Phase 4).
/// 3: body yaw, agent, crouched and airborne per sample (Phase 8).
/// 4: eye height per sample (POV preview, research §22.10).
/// 6: the weapon in hand per sample (player models, research §19.10).
pub(crate) const FORMAT_VERSION: u32 = 6;
const EXTENSION: &str = "sltimeline";

/// `%LOCALAPPDATA%\Sightline\cache` on Windows, `$XDG_CACHE_HOME/sightline`
/// or `~/.cache/sightline` elsewhere.
pub fn default_cache_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("LOCALAPPDATA") {
        return Some(PathBuf::from(d).join("Sightline").join("cache"));
    }
    if let Some(d) = std::env::var_os("XDG_CACHE_HOME") {
        return Some(PathBuf::from(d).join("sightline"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache").join("sightline"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadSource {
    Cache,
    Parsed,
    /// The demo file is missing or doesn't parse; the timeline is the cache
    /// Sightline kept of it. Editing works; CS2 can't play the demo.
    Salvaged,
}

pub struct Loaded {
    pub timeline: Timeline,
    pub source: LoadSource,
    /// The cache could not be read or written; the timeline is still good.
    pub warning: Option<String>,
}

/// Identity of the demo file the cache must match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) size: u64,
    pub(crate) mtime_ns: u64,
}

pub(crate) fn stamp(demo: &Path) -> Result<Stamp> {
    let meta = fs::metadata(demo).with_context(|| format!("reading {}", demo.display()))?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    Ok(Stamp {
        size: meta.len(),
        mtime_ns,
    })
}

/// FNV-1a 64, stable across Rust versions (unlike `DefaultHasher`).
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Cache file for `demo` under `cache_dir`.
pub fn cache_path(cache_dir: &Path, demo: &Path) -> PathBuf {
    let abs = fs::canonicalize(demo).unwrap_or_else(|_| demo.to_path_buf());
    let key = fnv1a64(abs.to_string_lossy().as_bytes());
    cache_dir.join(format!("{key:016x}.{EXTENSION}"))
}

/// Load the demo's timeline from the cache if it is current, else parse the
/// demo and write the cache. `cache_dir: None` always parses.
pub fn load_or_parse(demo: &Path, cache_dir: Option<&Path>) -> Result<Loaded> {
    let st = match stamp(demo) {
        Ok(st) => st,
        Err(e) => return salvage(demo, cache_dir, e),
    };
    let mut warning = None;
    if let Some(dir) = cache_dir {
        let path = cache_path(dir, demo);
        if path.exists() {
            match read_cache(&path, st) {
                Ok(Some(timeline)) => {
                    return Ok(Loaded {
                        timeline,
                        source: LoadSource::Cache,
                        warning: None,
                    });
                }
                Ok(None) => {}
                Err(e) => warning = Some(format!("ignoring cache {}: {e:#}", path.display())),
            }
        }
    }
    let timeline = match parse_demo(demo) {
        Ok(tl) => tl,
        Err(e) => return salvage(demo, cache_dir, e),
    };
    if let Some(dir) = cache_dir
        && let Err(e) = write_cache(&cache_path(dir, demo), st, &timeline)
    {
        warning = Some(format!("could not write cache: {e:#}"));
    }
    Ok(Loaded {
        timeline,
        source: LoadSource::Parsed,
        warning,
    })
}

/// The demo can't be read (`err`): use its cache if there is one of this
/// format and parser, whatever demo stamp it was made for. Never writes.
fn salvage(demo: &Path, cache_dir: Option<&Path>, err: anyhow::Error) -> Result<Loaded> {
    let Some(dir) = cache_dir else {
        return Err(err);
    };
    for path in salvage_candidates(dir, demo) {
        if let Ok(Some(timeline)) = read_cache_for(&path, None) {
            return Ok(Loaded {
                timeline,
                source: LoadSource::Salvaged,
                warning: Some(format!(
                    "The demo file can't be read ({err:#}). Sightline opened its saved copy of \
                     the match, so you can edit; recording in CS2 needs the demo itself."
                )),
            });
        }
    }
    Err(err)
}

/// Where a demo's cache may be. `cache_path` keys on the canonical path,
/// which on Windows is `\\?\C:\…`. A demo that no longer exists can't be
/// canonicalised, so its nearest folder that does is, with the rest of the
/// path added (short names, junctions, mapped drives and letter case in the
/// folder then resolve as they did for the file). The verbatim form of the
/// path as written is tried last, for when no folder is left.
fn salvage_candidates(dir: &Path, demo: &Path) -> Vec<PathBuf> {
    let mut out = vec![cache_path(dir, demo)];
    if let Ok(abs) = std::path::absolute(demo) {
        let text = abs.to_string_lossy();
        let resolved = abs.ancestors().skip(1).find_map(|folder| {
            let real = fs::canonicalize(folder).ok()?;
            Some(real.join(abs.strip_prefix(folder).ok()?))
        });
        let keys = resolved
            .map(|p| p.to_string_lossy().into_owned())
            .into_iter()
            .chain([text.to_string(), format!(r"\\?\{text}")]);
        for key in keys {
            let p = dir.join(format!("{:016x}.{EXTENSION}", fnv1a64(key.as_bytes())));
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// `Ok(None)` when the file is a valid cache for another version of the demo
/// or of the format.
fn read_cache(path: &Path, want: Stamp) -> Result<Option<Timeline>> {
    read_cache_for(path, Some(want))
}

/// As [`read_cache`]; `want: None` accepts any demo stamp (salvage).
fn read_cache_for(path: &Path, want: Option<Stamp>) -> Result<Option<Timeline>> {
    let bytes = fs::read(path)?;
    let mut r = Reader { b: &bytes };
    if r.take(4)? != MAGIC {
        bail!("not a Sightline timeline cache");
    }
    if r.u32()? != FORMAT_VERSION || r.str()? != PARSER_ID {
        return Ok(None);
    }
    let got = Stamp {
        size: r.u64()?,
        mtime_ns: r.u64()?,
    };
    if want.is_some_and(|w| w != got) {
        return Ok(None);
    }
    let tl = decode(&mut r)?;
    if !r.b.is_empty() {
        bail!("{} trailing bytes", r.b.len());
    }
    Ok(Some(tl))
}

fn write_cache(path: &Path, st: Stamp, tl: &Timeline) -> Result<()> {
    let mut w = Writer::default();
    w.0.extend_from_slice(MAGIC);
    w.u32(FORMAT_VERSION);
    w.str(PARSER_ID);
    w.u64(st.size);
    w.u64(st.mtime_ns);
    encode(&mut w, tl);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    // Write then rename, so a crash never leaves a half-written cache.
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &w.0)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn encode(w: &mut Writer, tl: &Timeline) {
    w.str(&tl.info.map_name);
    w.f64(tl.info.tick_rate.hz());
    w.opt_i32(tl.info.patch_version);
    w.len(tl.players.len());
    for p in &tl.players {
        w.str(&p.name);
        w.opt_u64(p.steamid);
        w.str(p.crosshair.as_deref().unwrap_or(""));
    }
    w.len(tl.frames.len());
    for f in &tl.frames {
        w.i32(f.tick);
        w.u32(f.start);
    }
    w.len(tl.samples.len());
    for s in &tl.samples {
        w.u16(s.player);
        w.u8(s.team.num());
        w.u8(u8::from(s.alive));
        w.vec3(s.pos);
        w.f32(s.pitch);
        w.f32(s.yaw);
        w.f32(s.body_yaw);
        w.u16(s.agent);
        w.u8(s.weapon);
        w.u8(u8::from(s.crouched) | u8::from(s.airborne) << 1);
        w.f32(s.eye_height);
    }
    w.len(tl.grenades.len());
    for g in &tl.grenades {
        w.u8(grenade_code(g.kind));
        w.u8(g.team.num());
        w.i32(g.start_tick);
        w.i32(g.end_tick);
        w.len(g.points.len());
        for p in &g.points {
            w.i32(p.tick);
            w.vec3(p.pos);
        }
    }
    w.len(tl.effects.len());
    for e in &tl.effects {
        w.u8(match e.kind {
            EffectKind::Smoke => 0,
            EffectKind::Fire => 1,
        });
        w.u8(e.team.num());
        w.i32(e.start_tick);
        w.i32(e.end_tick);
        w.vec3(e.pos);
    }
    w.len(tl.rounds.len());
    for r in &tl.rounds {
        w.i32(r.num);
        w.opt_i32(r.start_tick);
        w.opt_i32(r.freeze_end_tick);
        w.i32(r.end_tick);
        w.opt_i32(r.official_end_tick);
        w.u8(r.winner.num());
    }
    w.len(tl.kills.len());
    for k in &tl.kills {
        w.i32(k.tick);
        w.opt_u16(k.attacker);
        w.opt_u16(k.victim);
        w.u8(k.attacker_team.num());
        w.u8(k.victim_team.num());
        w.str(&k.weapon);
        w.u8(u8::from(k.headshot));
    }
}

fn decode(r: &mut Reader) -> Result<Timeline> {
    let info = DemoInfo {
        map_name: r.str()?,
        tick_rate: TickRate::new(r.f64()?).context("bad tick rate")?,
        patch_version: r.opt_i32()?,
    };
    let players = r.list(|r| {
        Ok(Player {
            name: r.str()?,
            steamid: r.opt_u64()?,
            crosshair: Some(r.str()?).filter(|c| !c.is_empty()),
        })
    })?;
    let frames = r.list(|r| {
        Ok(Frame {
            tick: r.i32()?,
            start: r.u32()?,
        })
    })?;
    let samples = r.list(|r| {
        let mut s = PlayerSample {
            player: r.u16()?,
            team: Team::from_num(i32::from(r.u8()?)),
            alive: r.u8()? != 0,
            pos: r.vec3()?,
            pitch: r.f32()?,
            yaw: r.f32()?,
            body_yaw: r.f32()?,
            agent: r.u16()?,
            weapon: r.u8()?,
            crouched: false,
            airborne: false,
            eye_height: 0.0,
        };
        let flags = r.u8()?;
        s.crouched = flags & 1 != 0;
        s.airborne = flags & 2 != 0;
        s.eye_height = r.f32()?;
        Ok(s)
    })?;
    let grenades = r.list(|r| {
        Ok(GrenadeTrack {
            kind: grenade_kind(r.u8()?),
            team: Team::from_num(i32::from(r.u8()?)),
            start_tick: r.i32()?,
            end_tick: r.i32()?,
            points: r.list(|r| {
                Ok(TrackPoint {
                    tick: r.i32()?,
                    pos: r.vec3()?,
                })
            })?,
        })
    })?;
    let effects = r.list(|r| {
        Ok(AreaEffect {
            kind: if r.u8()? == 0 {
                EffectKind::Smoke
            } else {
                EffectKind::Fire
            },
            team: Team::from_num(i32::from(r.u8()?)),
            start_tick: r.i32()?,
            end_tick: r.i32()?,
            pos: r.vec3()?,
        })
    })?;
    let rounds = r.list(|r| {
        Ok(RoundSpan {
            num: r.i32()?,
            start_tick: r.opt_i32()?,
            freeze_end_tick: r.opt_i32()?,
            end_tick: r.i32()?,
            official_end_tick: r.opt_i32()?,
            winner: Team::from_num(i32::from(r.u8()?)),
        })
    })?;
    let kills = r.list(|r| {
        Ok(KillEvent {
            tick: r.i32()?,
            attacker: r.opt_u16()?,
            victim: r.opt_u16()?,
            attacker_team: Team::from_num(i32::from(r.u8()?)),
            victim_team: Team::from_num(i32::from(r.u8()?)),
            weapon: r.str()?,
            headshot: r.u8()? != 0,
        })
    })?;

    // Frames must index into samples in order, or seeking would panic.
    let n = samples.len();
    let ok = frames
        .windows(2)
        .all(|w| w[0].tick < w[1].tick && w[0].start < w[1].start)
        && frames.iter().all(|f| (f.start as usize) < n)
        && samples
            .iter()
            .all(|s| usize::from(s.player) < players.len())
        && kills.iter().all(|k| {
            [k.attacker, k.victim]
                .into_iter()
                .flatten()
                .all(|i| usize::from(i) < players.len())
        });
    if !ok {
        bail!("inconsistent frame table");
    }
    Ok(Timeline {
        info,
        players,
        frames,
        samples,
        travelled: Vec::new(),
        grenades,
        effects,
        rounds,
        kills,
    }
    .measured())
}

fn grenade_code(k: GrenadeKind) -> u8 {
    match k {
        GrenadeKind::Smoke => 0,
        GrenadeKind::He => 1,
        GrenadeKind::Flash => 2,
        GrenadeKind::Molotov => 3,
        GrenadeKind::Decoy => 4,
        GrenadeKind::Other => 255,
    }
}

fn grenade_kind(c: u8) -> GrenadeKind {
    match c {
        0 => GrenadeKind::Smoke,
        1 => GrenadeKind::He,
        2 => GrenadeKind::Flash,
        3 => GrenadeKind::Molotov,
        4 => GrenadeKind::Decoy,
        _ => GrenadeKind::Other,
    }
}

#[derive(Default)]
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
    pub(crate) fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub(crate) fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn f64(&mut self, v: f64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub(crate) fn vec3(&mut self, v: [f32; 3]) {
        v.into_iter().for_each(|c| self.f32(c));
    }
    pub(crate) fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).expect("list under 4G items"));
    }
    pub(crate) fn str(&mut self, s: &str) {
        self.len(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }
    pub(crate) fn opt_u64(&mut self, v: Option<u64>) {
        self.u8(u8::from(v.is_some()));
        self.u64(v.unwrap_or(0));
    }
    pub(crate) fn opt_i32(&mut self, v: Option<i32>) {
        self.u8(u8::from(v.is_some()));
        self.i32(v.unwrap_or(0));
    }
    pub(crate) fn opt_u16(&mut self, v: Option<u16>) {
        self.u8(u8::from(v.is_some()));
        self.u16(v.unwrap_or(0));
    }
}

pub(crate) struct Reader<'a> {
    pub(crate) b: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.b.len() < n {
            bail!("truncated cache");
        }
        let (head, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(head)
    }
    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("take returned N bytes"))
    }
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub(crate) fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    pub(crate) fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }
    pub(crate) fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.array()?))
    }
    pub(crate) fn vec3(&mut self) -> Result<[f32; 3]> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    pub(crate) fn str(&mut self) -> Result<String> {
        let n = self.u32()? as usize;
        Ok(std::str::from_utf8(self.take(n)?)?.to_owned())
    }
    pub(crate) fn opt_u64(&mut self) -> Result<Option<u64>> {
        let some = self.u8()? != 0;
        let v = self.u64()?;
        Ok(some.then_some(v))
    }
    pub(crate) fn opt_i32(&mut self) -> Result<Option<i32>> {
        let some = self.u8()? != 0;
        let v = self.i32()?;
        Ok(some.then_some(v))
    }
    pub(crate) fn opt_u16(&mut self) -> Result<Option<u16>> {
        let some = self.u8()? != 0;
        let v = self.u16()?;
        Ok(some.then_some(v))
    }
    /// A u32 count, then that many items. The count is checked against the
    /// remaining bytes so a corrupt file cannot request a huge allocation.
    pub(crate) fn list<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let n = self.u32()? as usize;
        if n > self.b.len() {
            bail!("truncated cache");
        }
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(item(self)?);
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::Tick;

    fn sample_timeline() -> Timeline {
        let s = |player, x| PlayerSample {
            player,
            team: Team::Ct,
            alive: true,
            pos: [x, 2.0, 3.0],
            pitch: -10.5,
            yaw: 170.25,
            body_yaw: 150.5,
            agent: 5036,
            weapon: 1,
            crouched: true,
            airborne: player == 1,
            eye_height: 50.25,
        };
        Timeline::new(
            DemoInfo {
                map_name: "de_test".into(),
                tick_rate: TickRate::CS2_DEMO,
                patch_version: Some(14201),
            },
            vec![
                Player {
                    name: "a".into(),
                    steamid: Some(7),
                    crosshair: Some(format!("CS{}", "A".repeat(44))),
                },
                Player {
                    name: "bot ü".into(),
                    steamid: None,
                    crosshair: None,
                },
            ],
            vec![(5, s(0, 1.0)), (5, s(1, 2.0)), (9, s(0, 4.0))],
            vec![GrenadeTrack {
                kind: GrenadeKind::Flash,
                team: Team::T,
                start_tick: 5,
                end_tick: 40,
                points: vec![TrackPoint {
                    tick: 5,
                    pos: [1.0, 1.0, 1.0],
                }],
            }],
            vec![AreaEffect {
                kind: EffectKind::Fire,
                team: Team::T,
                start_tick: 6,
                end_tick: 400,
                pos: [0.5; 3],
            }],
            vec![RoundSpan {
                num: 1,
                start_tick: None,
                freeze_end_tick: Some(2),
                end_tick: 9,
                official_end_tick: None,
                winner: Team::Ct,
            }],
        )
        .with_kills(vec![
            KillEvent {
                tick: 7,
                attacker: Some(1),
                victim: Some(0),
                attacker_team: Team::T,
                victim_team: Team::Ct,
                weapon: "ak47".into(),
                headshot: true,
            },
            KillEvent {
                tick: 3,
                attacker: None,
                victim: Some(1),
                attacker_team: Team::None,
                victim_team: Team::T,
                weapon: "world".into(),
                headshot: false,
            },
        ])
    }

    /// `%TEMP%\sightline-test-<name>-<pid>`, removed when the test ends,
    /// passed or failed.
    struct TempDir(PathBuf);

    impl std::ops::Deref for TempDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn temp_dir(name: &str) -> TempDir {
        let d = std::env::temp_dir().join(format!("sightline-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        TempDir(d)
    }

    #[test]
    fn round_trip() {
        let dir = temp_dir("cache-rt");
        let path = dir.join("x.sltimeline");
        let st = Stamp {
            size: 123,
            mtime_ns: 456,
        };
        let tl = sample_timeline();
        write_cache(&path, st, &tl).unwrap();
        let back = read_cache(&path, st).unwrap().unwrap();
        assert_eq!(back, tl);
        let mut out = Vec::new();
        back.players_at(Tick::new(7.0), &mut out);
        assert_eq!(out[0].pos[0], 2.5);
        fs::remove_dir_all(&*dir).unwrap();
    }

    #[test]
    fn stale_cache_is_ignored() {
        let dir = temp_dir("cache-stale");
        let path = dir.join("x.sltimeline");
        let st = Stamp {
            size: 1,
            mtime_ns: 2,
        };
        write_cache(&path, st, &sample_timeline()).unwrap();
        let other = Stamp {
            size: 1,
            mtime_ns: 3,
        };
        assert!(read_cache(&path, other).unwrap().is_none());
        fs::remove_dir_all(&*dir).unwrap();
    }

    #[test]
    fn truncated_cache_is_an_error() {
        let dir = temp_dir("cache-trunc");
        let path = dir.join("x.sltimeline");
        let st = Stamp {
            size: 1,
            mtime_ns: 2,
        };
        write_cache(&path, st, &sample_timeline()).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 3]).unwrap();
        assert!(read_cache(&path, st).is_err());
        fs::remove_dir_all(&*dir).unwrap();
    }

    /// A demo file in `dir` with a cache made for it (stamp of the real
    /// file), as a successful load leaves them.
    fn demo_with_cache(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let demo = dir.join("match.dem");
        fs::write(&demo, b"PBDEMS2\0 not really a demo").unwrap();
        let caches = dir.join("cache");
        fs::create_dir_all(&caches).unwrap();
        let cache = cache_path(&caches, &demo);
        write_cache(&cache, stamp(&demo).unwrap(), &sample_timeline()).unwrap();
        (demo, caches, cache)
    }

    #[test]
    fn a_damaged_demo_opens_from_its_cache_without_touching_it() {
        let dir = temp_dir("cache-damaged");
        let (demo, caches, cache) = demo_with_cache(&dir);
        let before = fs::read(&cache).unwrap();
        // What happened to a real demo: a path written over it.
        fs::write(&demo, br"C:\Users\someone\scratch\demo-path.txt").unwrap();
        let loaded = load_or_parse(&demo, Some(&caches)).unwrap();
        assert_eq!(loaded.source, LoadSource::Salvaged);
        assert_eq!(loaded.timeline, sample_timeline());
        assert!(loaded.warning.unwrap().contains("saved copy"));
        assert_eq!(
            fs::read(&cache).unwrap(),
            before,
            "the cache is never rewritten"
        );
        fs::remove_dir_all(&*dir).unwrap();
    }

    #[test]
    fn a_missing_demo_opens_from_its_cache() {
        let dir = temp_dir("cache-missing");
        let (demo, caches, _) = demo_with_cache(&dir);
        fs::remove_file(&demo).unwrap();
        let loaded = load_or_parse(&demo, Some(&caches)).unwrap();
        assert_eq!(loaded.source, LoadSource::Salvaged);
        assert_eq!(loaded.timeline, sample_timeline());
        fs::remove_dir_all(&*dir).unwrap();
    }

    /// The folder is written in other letter case than on disk, which only
    /// resolving it puts right (as it does a short name like `RUNNER~1`).
    #[cfg(windows)]
    #[test]
    fn a_missing_demo_is_found_however_its_folder_is_written() {
        let dir = temp_dir("cache-missing-folder");
        let (demo, caches, _) = demo_with_cache(&dir);
        fs::remove_file(&demo).unwrap();
        let folder = PathBuf::from(dir.to_string_lossy().to_uppercase());
        assert_ne!(folder, dir.to_path_buf());
        let loaded = load_or_parse(&folder.join("match.dem"), Some(&caches)).unwrap();
        assert_eq!(loaded.source, LoadSource::Salvaged);
        fs::remove_dir_all(&*dir).unwrap();
    }
    #[test]
    fn a_damaged_demo_without_a_usable_cache_still_fails() {
        let dir = temp_dir("cache-none");
        let (demo, caches, cache) = demo_with_cache(&dir);
        fs::write(&demo, b"garbage").unwrap();
        // No cache dir: the parse error, as before.
        assert!(load_or_parse(&demo, None).is_err());
        // A cache of another format can't be read: the parse error.
        let mut bytes = fs::read(&cache).unwrap();
        bytes[4..8].copy_from_slice(&(FORMAT_VERSION - 1).to_le_bytes());
        fs::write(&cache, &bytes).unwrap();
        assert!(load_or_parse(&demo, Some(&caches)).is_err());
        // No cache at all.
        fs::remove_file(&cache).unwrap();
        assert!(load_or_parse(&demo, Some(&caches)).is_err());
        fs::remove_dir_all(&*dir).unwrap();
    }

    #[test]
    fn fnv_is_stable() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
