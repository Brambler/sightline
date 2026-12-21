//! Captured ragdolls (research §30).
//!
//! A CS2 demo holds no ragdoll: the body is simulated by each client from a
//! force the server sends once (§30.1). What CS2 simulated can be read only
//! in the game, from the dead pawn's attachments (§30.2). A capture run
//! plays a death in CS2 and logs those attachments every tick; this module
//! keeps the result per demo, beside the timeline cache, as
//! `<cache_dir>/<hash of path>.slbodies`, and looks a body's points up by
//! tick.
//!
//! A track is keyed by the timeline's player index and the death's tick:
//! no names or SteamIDs. It is dropped with the rest of the file when the
//! demo's size or modification time, the timeline format or the parser id
//! changes, since player indices come from the timeline.
//!
//! CS2's ragdoll is close to, but not exactly, the same in every run
//! (§30.3), so a track previews the body; the render script follows the
//! real body in the game.
//!
//! Layout (little-endian):
//!
//! ```text
//! [u8; 4]  "SLRD"
//! u32      format version (FORMAT_VERSION)
//! u32      timeline format version, str parser id
//! u64      demo size, u64 demo mtime (ns since the epoch)
//! u32      tracks; each:
//!   u16 player, i32 death tick
//!   vec3 eye at the last alive frame; 8 × opt vec3 attachments then
//!   u32 frames; each: f64 tick, 8 × opt vec3 attachments
//! ```
//!
//! An `opt vec3` is a `u8` (0 or 1) and, when 1, three `f32`s.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::cache::{FORMAT_VERSION as TIMELINE_VERSION, Reader, Stamp, Writer, fnv1a64, stamp};
use crate::parse::PARSER_ID;

const MAGIC: &[u8; 4] = b"SLRD";
const FORMAT_VERSION: u32 = 1;
const EXTENSION: &str = "slbodies";

/// The agents' attachments a capture logs, in this order (research §24,
/// §30.2). There is no pelvis attachment; `c4` sits on the upper back.
pub const ATTACHMENTS: [&str; 8] = [
    "clip_limit",
    "c4",
    "weapon_hand_r",
    "primary",
    "pistol",
    "knife",
    "grenade0",
    "eholster",
];
/// The head, [`ATTACHMENTS`]' `clip_limit`.
pub const HEAD: usize = 0;
/// The upper back, [`ATTACHMENTS`]' `c4`.
pub const BACK: usize = 1;
/// The right hand, [`ATTACHMENTS`]' `weapon_hand_r`.
pub const HAND: usize = 2;
/// The pistol holster on the thigh, [`ATTACHMENTS`]' `pistol`.
pub const HIP: usize = 4;

/// How long after a death a capture runs and a shot may stay on the body,
/// seconds. Every probe pass still had the body 10 s after the death; when
/// it goes was not measured (§30.2).
pub const BODY_SECONDS: f64 = 10.0;

/// One frame of a body: each attachment's position, Source units.
pub type Points = [Option<[f32; 3]>; 8];

/// One logged frame of a body.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyFrame {
    /// The demo tick CS2 reported for the frame, fractional when CS2 drew
    /// between ticks.
    pub tick: f64,
    pub points: Points,
}

/// A body captured after one death.
#[derive(Clone, Debug, PartialEq)]
pub struct BodyTrack {
    /// Index into the timeline's players.
    pub player: u16,
    /// The kill's tick.
    pub death_tick: i32,
    /// The eye at the capture's last alive frame.
    pub eye: [f32; 3],
    /// Each attachment at that same frame. A camera mounted on the body
    /// keeps the eye's offset from its mount point, so it doesn't jump at
    /// the death ([`BodyTrack::mount`]).
    pub alive: Points,
    /// Frames from the death on, by tick.
    pub frames: Vec<BodyFrame>,
}

impl BodyTrack {
    /// The last tick the body was logged.
    pub fn end_tick(&self) -> Option<f64> {
        self.frames.last().map(|f| f.tick)
    }

    /// The first tick the body was logged.
    pub fn start_tick(&self) -> Option<f64> {
        self.frames.first().map(|f| f.tick)
    }

    /// Attachment `i` at `tick`, linear between the frames either side.
    /// `None` outside the logged frames or where either frame lacks it.
    pub fn point(&self, i: usize, tick: f64) -> Option<[f64; 3]> {
        if !tick.is_finite() {
            return None;
        }
        let k = self.frames.partition_point(|f| f.tick <= tick);
        if k == 0 {
            return None;
        }
        let a = &self.frames[k - 1];
        let pa = a.points.get(i).copied().flatten()?.map(f64::from);
        if a.tick == tick {
            return Some(pa);
        }
        let b = self.frames.get(k)?;
        let pb = b.points.get(i).copied().flatten()?.map(f64::from);
        let f = (tick - a.tick) / (b.tick - a.tick);
        Some(std::array::from_fn(|j| pa[j] + (pb[j] - pa[j]) * f))
    }

    /// Every attachment at `tick` ([`BodyTrack::point`]).
    pub fn points(&self, tick: f64) -> [Option<[f64; 3]>; 8] {
        std::array::from_fn(|i| self.point(i, tick))
    }

    /// Where a camera mounted on attachment `i` puts the eye at `tick`: the
    /// attachment plus the eye's offset from it at the last alive frame.
    /// So the mount starts at the eye and then rides the body.
    pub fn mount(&self, i: usize, tick: f64) -> Option<[f64; 3]> {
        let p = self.point(i, tick)?;
        let at = self.alive.get(i).copied().flatten()?;
        Some(std::array::from_fn(|j| {
            p[j] + f64::from(self.eye[j]) - f64::from(at[j])
        }))
    }
}

/// The captured bodies of one demo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bodies {
    pub tracks: Vec<BodyTrack>,
}

impl Bodies {
    /// The body of `player` after the death at `death_tick`.
    pub fn find(&self, player: u16, death_tick: i32) -> Option<&BodyTrack> {
        self.tracks
            .iter()
            .find(|t| t.player == player && t.death_tick == death_tick)
    }

    /// Add `track`, replacing an older capture of the same death.
    pub fn insert(&mut self, track: BodyTrack) {
        self.tracks
            .retain(|t| (t.player, t.death_tick) != (track.player, track.death_tick));
        self.tracks.push(track);
        self.tracks.sort_by_key(|t| (t.death_tick, t.player));
    }
}

/// The bodies file for `demo` under `cache_dir`, named like its timeline
/// cache.
pub fn bodies_path(cache_dir: &Path, demo: &Path) -> PathBuf {
    let abs = fs::canonicalize(demo).unwrap_or_else(|_| demo.to_path_buf());
    let key = fnv1a64(abs.to_string_lossy().as_bytes());
    cache_dir.join(format!("{key:016x}.{EXTENSION}"))
}

/// The bodies captured for `demo`: empty when there is no file or it was
/// made for another version of the demo, the timeline or this format.
pub fn load(cache_dir: &Path, demo: &Path) -> Result<Bodies> {
    let path = bodies_path(cache_dir, demo);
    if !path.exists() {
        return Ok(Bodies::default());
    }
    Ok(read(&path, stamp(demo)?)?.unwrap_or_default())
}

/// Write `bodies` for `demo` (through a temporary file and a rename).
pub fn save(cache_dir: &Path, demo: &Path, bodies: &Bodies) -> Result<()> {
    write(&bodies_path(cache_dir, demo), stamp(demo)?, bodies)
}

fn read(path: &Path, want: Stamp) -> Result<Option<Bodies>> {
    let bytes = fs::read(path)?;
    decode(&bytes, want)
}

fn decode(bytes: &[u8], want: Stamp) -> Result<Option<Bodies>> {
    let mut r = Reader { b: bytes };
    if r.take(4)? != MAGIC {
        bail!("not a Sightline bodies file");
    }
    if r.u32()? != FORMAT_VERSION || r.u32()? != TIMELINE_VERSION || r.str()? != PARSER_ID {
        return Ok(None);
    }
    let got = Stamp {
        size: r.u64()?,
        mtime_ns: r.u64()?,
    };
    if got != want {
        return Ok(None);
    }
    let n = r.u32()? as usize;
    let mut tracks = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        let player = r.u16()?;
        let death_tick = r.i32()?;
        let eye = r.vec3()?;
        let alive = points(&mut r)?;
        let m = r.u32()? as usize;
        // Each frame is at least 16 bytes; refuse a count the file can't hold.
        if m > r.b.len() / 16 {
            bail!("frame count {m} past the end of the file");
        }
        let mut frames = Vec::with_capacity(m);
        for _ in 0..m {
            let tick = r.f64()?;
            frames.push(BodyFrame {
                tick,
                points: points(&mut r)?,
            });
        }
        if frames
            .windows(2)
            .any(|w| w[1].tick.partial_cmp(&w[0].tick) != Some(std::cmp::Ordering::Greater))
        {
            bail!("frames out of order");
        }
        tracks.push(BodyTrack {
            player,
            death_tick,
            eye,
            alive,
            frames,
        });
    }
    if !r.b.is_empty() {
        bail!("{} trailing bytes", r.b.len());
    }
    Ok(Some(Bodies { tracks }))
}

fn points(r: &mut Reader<'_>) -> Result<Points> {
    let mut out: Points = [None; 8];
    for p in &mut out {
        *p = match r.u8()? {
            0 => None,
            1 => Some(r.vec3()?),
            b => bail!("bad point flag {b}"),
        };
    }
    Ok(out)
}

fn encode(st: Stamp, bodies: &Bodies) -> Vec<u8> {
    let mut w = Writer::default();
    w.0.extend_from_slice(MAGIC);
    w.u32(FORMAT_VERSION);
    w.u32(TIMELINE_VERSION);
    w.str(PARSER_ID);
    w.u64(st.size);
    w.u64(st.mtime_ns);
    w.u32(bodies.tracks.len() as u32);
    let put = |w: &mut Writer, ps: &Points| {
        for p in ps {
            w.u8(u8::from(p.is_some()));
            if let Some(v) = p {
                w.vec3(*v);
            }
        }
    };
    for t in &bodies.tracks {
        w.u16(t.player);
        w.i32(t.death_tick);
        w.vec3(t.eye);
        put(&mut w, &t.alive);
        w.u32(t.frames.len() as u32);
        for f in &t.frames {
            w.f64(f.tick);
            put(&mut w, &f.points);
        }
    }
    w.0
}

fn write(path: &Path, st: Stamp, bodies: &Bodies) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, encode(st, bodies))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: Stamp = Stamp {
        size: 10,
        mtime_ns: 20,
    };

    fn frame(tick: f64, head: Option<[f32; 3]>) -> BodyFrame {
        let mut points: Points = [Some([1.0, 2.0, 3.0]); 8];
        points[HEAD] = head;
        BodyFrame { tick, points }
    }

    fn track() -> BodyTrack {
        let mut alive: Points = [Some([0.0, 0.0, 50.0]); 8];
        alive[HEAD] = Some([0.0, 0.0, 60.0]);
        BodyTrack {
            player: 3,
            death_tick: 100,
            eye: [0.0, 0.0, 64.0],
            alive,
            frames: vec![
                frame(100.0, Some([0.0, 0.0, 60.0])),
                frame(101.0, Some([10.0, 0.0, 40.0])),
                frame(102.0, None),
                frame(103.0, Some([20.0, 0.0, 10.0])),
            ],
        }
    }

    #[test]
    fn round_trip() {
        let mut b = Bodies::default();
        b.insert(track());
        let bytes = encode(ST, &b);
        assert_eq!(decode(&bytes, ST).unwrap(), Some(b));
    }

    #[test]
    fn another_demo_or_version_reads_as_nothing() {
        let mut b = Bodies::default();
        b.insert(track());
        let bytes = encode(ST, &b);
        let other = Stamp {
            size: 10,
            mtime_ns: 21,
        };
        assert_eq!(decode(&bytes, other).unwrap(), None);
        let mut newer = bytes.clone();
        newer[4] = 99;
        assert_eq!(decode(&newer, ST).unwrap(), None);
    }

    #[test]
    fn damaged_files_are_errors() {
        let mut b = Bodies::default();
        b.insert(track());
        let bytes = encode(ST, &b);
        assert!(decode(&bytes[..bytes.len() - 2], ST).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(decode(&extra, ST).is_err());
        assert!(decode(b"NOPE", ST).is_err());
        // A frame count larger than the file is refused before allocating.
        let mut huge = Bodies::default();
        let mut t = track();
        t.frames.clear();
        huge.insert(t);
        let mut bytes = encode(ST, &huge);
        let n = bytes.len();
        bytes[n - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&bytes, ST).is_err());
    }

    #[test]
    fn frames_out_of_order_are_refused() {
        let mut t = track();
        t.frames.swap(0, 1);
        let b = Bodies { tracks: vec![t] };
        assert!(decode(&encode(ST, &b), ST).is_err());
    }

    #[test]
    fn points_interpolate_between_frames() {
        let t = track();
        assert_eq!(t.point(HEAD, 100.0), Some([0.0, 0.0, 60.0]));
        assert_eq!(t.point(HEAD, 100.5), Some([5.0, 0.0, 50.0]));
        assert_eq!(t.point(HEAD, 101.0), Some([10.0, 0.0, 40.0]));
        // A frame without the point breaks the run either side of it.
        assert_eq!(t.point(HEAD, 101.5), None);
        assert_eq!(t.point(HEAD, 102.5), None);
        assert_eq!(t.point(HEAD, 103.0), Some([20.0, 0.0, 10.0]));
        // Outside the logged frames.
        assert_eq!(t.point(HEAD, 99.9), None);
        assert_eq!(t.point(HEAD, 103.1), None);
        assert_eq!(t.point(HEAD, f64::NAN), None);
        assert_eq!(t.point(99, 100.0), None);
        assert_eq!(t.start_tick(), Some(100.0));
        assert_eq!(t.end_tick(), Some(103.0));
    }

    #[test]
    fn the_mount_starts_at_the_eye_and_rides_the_body() {
        let t = track();
        // At the death the head is where it was alive, so the mount is the eye.
        assert_eq!(t.mount(HEAD, 100.0), Some([0.0, 0.0, 64.0]));
        // Then it moves with the head, keeping the 4 u offset.
        assert_eq!(t.mount(HEAD, 101.0), Some([10.0, 0.0, 44.0]));
        assert_eq!(t.mount(BACK, 101.0), Some([1.0, 2.0, 17.0]));
    }

    #[test]
    fn insert_replaces_the_same_death_and_finds_by_player_and_tick() {
        let mut b = Bodies::default();
        b.insert(track());
        let mut again = track();
        again.eye = [1.0, 1.0, 1.0];
        b.insert(again.clone());
        let mut other = track();
        other.death_tick = 50;
        b.insert(other);
        assert_eq!(b.tracks.len(), 2);
        assert_eq!(b.tracks[0].death_tick, 50);
        assert_eq!(b.find(3, 100), Some(&again));
        assert_eq!(b.find(4, 100), None);
    }

    #[test]
    fn save_and_load_beside_the_timeline_cache() {
        let dir =
            std::env::temp_dir().join(format!("sightline-test-bodies-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let demo = dir.join("x.dem");
        fs::write(&demo, b"demo").unwrap();
        assert_eq!(load(&dir, &demo).unwrap(), Bodies::default());
        let mut b = Bodies::default();
        b.insert(track());
        save(&dir, &demo, &b).unwrap();
        assert!(
            bodies_path(&dir, &demo)
                .to_string_lossy()
                .ends_with(".slbodies")
        );
        assert_eq!(load(&dir, &demo).unwrap(), b);
        // A changed demo drops the bodies.
        fs::write(&demo, b"demo, longer").unwrap();
        assert_eq!(load(&dir, &demo).unwrap(), Bodies::default());
        fs::remove_dir_all(dir).unwrap();
    }
}
