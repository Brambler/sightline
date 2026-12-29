//! The shot files Sightline hands to a renderer add-on (`docs/addons.md`).
//! Three plain files in the render's `shot` folder:
//!
//! - `shot.json` ([`ShotDoc`]): what the shot is. Map, ticks, frame rate,
//!   size, who is in it, kills, smokes, fires and doors by frame. Short
//!   enough to read.
//! - `camera.csv`: one row per frame, evaluated here with the same code the
//!   preview uses, so HLAE's interpolation is never written a second time.
//! - `players.json` ([`PlayersDoc`]): per player and frame, where they
//!   stand, look, which movement clip plays and where in it, and what they
//!   hold. Also decided here, by the code that moves the app's own models.
//!
//! Everything is in **Source units and Source angles**: this module converts
//! no coordinates, the add-on does. Frames count from 1. Frame `f` is demo
//! tick `start + (f - 1) * tick_rate / fps`, fractional.
//!
//! The files are kept with the render and may be handed to an assistant, so
//! they hold **no player names, SteamIDs or paths**: players are "Player 1",
//! "Player 2". Only the shot's own name is what the player typed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use sightline_core::{CamPose, Tick};
use sightline_demo::doors::Door;
use sightline_demo::timeline::{EffectKind, GrenadeKind};
use sightline_demo::weapon::{hold, weapon_name};
use sightline_demo::{PlayerPose, Team, Timeline};

use crate::locomotion::{self, Clip, Motion};

/// `shot.json`'s `format`.
pub const FORMAT: &str = "sightline-shot";
/// The hand-off version this build writes. The add-on refuses one it
/// doesn't know.
pub const VERSION: u32 = 1;
/// Longest shot handed over, in frames (ten minutes at 60 fps).
pub const MAX_FRAMES: usize = 36_000;

/// What to write.
pub struct ShotInput<'a> {
    pub name: &'a str,
    pub kind: Kind,
    pub start: Tick,
    pub end: Tick,
    pub fps: u32,
    pub size: (u32, u32),
    pub tl: &'a Timeline,
    /// The model file for a player's agent and team, relative to the models
    /// folder.
    pub agent_model: &'a dyn Fn(u16, Team) -> Option<String>,
    /// The same for a held weapon.
    pub weapon_model: &'a dyn Fn(u8, Team) -> Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A camera path.
    Path,
    /// A camera hung off a player.
    Follow,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ShotDoc {
    pub format: &'static str,
    pub version: u32,
    pub made_by: String,
    pub name: String,
    pub kind: Kind,
    pub map: String,
    /// `demo`: players move by Sightline's estimate from the demo.
    pub animation: &'static str,
    pub time: Time,
    pub size: [u32; 2],
    pub units: &'static str,
    pub players: Vec<PlayerInfo>,
    pub kills: Vec<Kill>,
    pub effects: Vec<Effect>,
    pub grenades: Vec<Grenade>,
    /// Left out when nobody knows: without the demo itself, or before it was
    /// read for them ([`ShotDoc::add_doors`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doors: Option<Vec<DoorTrack>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DoorTrack {
    /// Where it is hinged.
    pub at: [f64; 3],
    /// Frame and yaw, not wrapped: a straight line from one to the next, and
    /// after the last it stays.
    pub yaw: Vec<(usize, f64)>,
    /// The first and last frame of each time it isn't there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<[usize; 2]>,
}

/// The most a shot holds, as agreed with those who read it. With more the
/// field is left out, never cut.
const MAX_DOORS: usize = 64;
const MAX_TURNS: usize = 2000;
const MAX_GONE: usize = 100;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Time {
    pub tick_rate: f64,
    pub start_tick: f64,
    pub end_tick: f64,
    pub fps: u32,
    pub frames: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PlayerInfo {
    /// Their number in every file of this shot, from 1.
    pub id: usize,
    pub label: String,
    pub team: &'static str,
    /// First and last frame they are alive.
    pub alive: [usize; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Kill {
    pub frame: usize,
    pub tick: i32,
    pub attacker: Option<usize>,
    pub victim: Option<usize>,
    pub weapon: String,
    pub headshot: bool,
    /// Where the victim stood (feet).
    pub at: Option<[f64; 3]>,
    /// Where the attacker stood (feet).
    pub from: Option<[f64; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Effect {
    pub kind: &'static str,
    /// May start before frame 1 or end after the last.
    pub frames: [i64; 2],
    pub at: [f64; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Grenade {
    pub kind: &'static str,
    /// The frame of the first entry in `path`; one entry per frame.
    pub first_frame: usize,
    pub path: Vec<[f64; 3]>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PlayersDoc {
    pub format: &'static str,
    pub version: u32,
    pub frames: usize,
    pub about: &'static str,
    /// Clip names; a player's `clip` indexes this.
    pub clips: Vec<String>,
    /// Held weapons; a player's `weapon` indexes this, -1 for none.
    pub weapons: Vec<Weapon>,
    pub players: Vec<PlayerTrack>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Weapon {
    pub name: String,
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct PlayerTrack {
    pub id: usize,
    pub team: &'static str,
    pub model: Option<String>,
    pub alive: Vec<u8>,
    pub pos: Vec<[f64; 3]>,
    pub body_yaw: Vec<f64>,
    /// Eye angles: pitch (positive looks down), yaw.
    pub look: Vec<[f64; 2]>,
    pub clip: Vec<usize>,
    /// Seconds into the clip before wrapping: take it modulo the clip's
    /// length.
    pub clip_seconds: Vec<f64>,
    pub weapon: Vec<i32>,
    pub crouched: Vec<u8>,
    pub airborne: Vec<u8>,
}

const PLAYERS_ABOUT: &str = "One entry per frame in every list. Positions are feet, Source units. \
     Movement is Sightline's estimate from the demo: the nearest walk, run, crouch or idle clip.";

impl Time {
    /// The demo tick of a frame, from 1.
    fn tick_of(&self, frame: usize) -> f64 {
        let t = self.start_tick + (frame - 1) as f64 * self.tick_rate / f64::from(self.fps);
        t.min(self.end_tick)
    }
}

impl ShotDoc {
    /// The demo's doors, as they are in this shot.
    pub fn add_doors(&mut self, doors: &[Door]) {
        let tracks: Vec<_> = doors.iter().filter_map(|d| track(d, &self.time)).collect();
        let fits = tracks.len() <= MAX_DOORS
            && tracks
                .iter()
                .all(|t| t.yaw.len() <= MAX_TURNS && t.gone.len() <= MAX_GONE);
        self.doors = fits.then_some(tracks);
    }
}

/// `None` for a door that is never there in the shot.
fn track(door: &Door, time: &Time) -> Option<DoorTrack> {
    let seen: Vec<_> = (1..=time.frames)
        .map(|f| door.yaw_at(time.tick_of(f)))
        .collect();
    // While it isn't there it keeps its last yaw, and before that the first
    // one it will have.
    let mut yaw = seen.iter().flatten().next().copied()?;
    let mut yaws = Vec::with_capacity(seen.len());
    let mut gone: Vec<[usize; 2]> = Vec::new();
    for (i, s) in seen.iter().enumerate() {
        match (s, gone.last_mut()) {
            (Some(y), _) => yaw = *y,
            (None, Some(g)) if g[1] == i => g[1] = i + 1,
            (None, _) => gone.push([i + 1, i + 1]),
        }
        yaws.push(yaw);
    }
    Some(DoorTrack {
        at: wide(door.at),
        yaw: corners(&yaws),
        gone,
    })
}

/// The frames, from 1, that straight lines have to go through to stay within
/// a hundredth of a degree of every value.
fn corners(values: &[f64]) -> Vec<(usize, f64)> {
    const OFF: f64 = 0.01;
    let mut from = 0;
    let mut out = vec![(1, round_to(values[0], 3))];
    // The slopes that every value since `from` allows.
    let (mut low, mut high) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 1..values.len() {
        let slope = (values[i] - values[from]) / (i - from) as f64;
        if slope < low || slope > high {
            from = i - 1;
            out.push((i, round_to(values[from], 3)));
            (low, high) = (f64::NEG_INFINITY, f64::INFINITY);
        }
        let (rise, run) = (values[i] - values[from], (i - from) as f64);
        low = low.max((rise - OFF) / run);
        high = high.min((rise + OFF) / run);
    }
    // After the last one it stays.
    if let Some(&last) = values.last()
        && values[from..]
            .iter()
            .any(|v| (v - values[from]).abs() > OFF)
    {
        out.push((values.len(), round_to(last, 3)));
    }
    out
}

/// The finished files, ready to write.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotFiles {
    pub shot: ShotDoc,
    pub camera_csv: String,
    pub players: PlayersDoc,
}

fn side(team: Team) -> &'static str {
    match team {
        Team::T => "T",
        Team::Ct => "CT",
        Team::None => "none",
    }
}

fn grenade_name(kind: GrenadeKind) -> &'static str {
    match kind {
        GrenadeKind::Smoke => "smoke",
        GrenadeKind::He => "he",
        GrenadeKind::Flash => "flashbang",
        GrenadeKind::Molotov => "molotov",
        GrenadeKind::Decoy => "decoy",
        GrenadeKind::Other => "other",
    }
}

fn round_to(v: f64, places: i32) -> f64 {
    let k = 10f64.powi(places);
    let r = (v * k).round() / k;
    // No "-0" in the files.
    if r == 0.0 { 0.0 } else { r }
}

fn round3(p: [f64; 3]) -> [f64; 3] {
    p.map(|v| round_to(v, 3))
}

fn wide(p: [f32; 3]) -> [f64; 3] {
    round3(p.map(f64::from))
}

/// Seconds into the clip, not wrapped (`locomotion::clip_time` wraps by the
/// clip's length, which only the model file knows).
fn clip_seconds(clip: Clip, travelled: f64, seconds: f64) -> f64 {
    let s = match clip.motion {
        Motion::Idle { .. } => seconds * locomotion::idle_rate(clip.hold),
        Motion::Move { gait, .. } => travelled / gait.speed(),
    };
    if s.is_finite() { s } else { 0.0 }
}

/// How many frames cover `start..=end`: the last is at or before `end`.
pub fn frame_count(start: Tick, end: Tick, tick_rate: f64, fps: u32) -> usize {
    let n = (end.0 - start.0) / tick_rate * f64::from(fps);
    if n.is_finite() && n >= 0.0 {
        (n + 1e-6).floor() as usize + 1
    } else {
        0
    }
}

/// Work out the files. `camera` gives the pose at a demo tick.
pub fn make(
    input: &ShotInput<'_>,
    mut camera: impl FnMut(Tick) -> Option<CamPose>,
) -> Result<ShotFiles> {
    let (tl, fps) = (input.tl, input.fps);
    if !(1..=1000).contains(&fps) {
        bail!("the frame rate must be a whole number from 1 to 1000");
    }
    let rate = tl.tick_rate();
    let frames = frame_count(input.start, input.end, rate.hz(), fps);
    if frames < 2 {
        bail!("{} is too short to render", input.name);
    }
    if frames > MAX_FRAMES {
        bail!(
            "{} is {frames} frames; the most is {MAX_FRAMES}",
            input.name
        );
    }
    let time = Time {
        tick_rate: rate.hz(),
        start_tick: input.start.0,
        end_tick: input.end.0,
        fps,
        frames,
    };
    let tick_of = |frame| Tick::new(time.tick_of(frame));
    let frame_of =
        |tick: f64| ((tick - input.start.0) / rate.hz() * f64::from(fps)).round() as i64 + 1;

    let mut csv = String::from("frame,tick,x,y,z,pitch,yaw,roll,fov\n");
    let mut poses: Vec<PlayerPose> = Vec::new();
    let mut clips: Vec<String> = Vec::new();
    let mut weapons: Vec<Weapon> = Vec::new();
    let mut weapon_at: BTreeMap<(u8, bool), usize> = BTreeMap::new();
    // By the timeline's player index: the track being filled and the agent
    // they were first seen wearing.
    let mut tracks: BTreeMap<u16, PlayerTrack> = BTreeMap::new();
    for frame in 1..=frames {
        let tick = tick_of(frame);
        let pose = camera(tick)
            .with_context(|| format!("no camera at frame {frame} (tick {:.2})", tick.0))?;
        let a = pose.game_angles();
        let row = [
            pose.pos[0],
            pose.pos[1],
            pose.pos[2],
            a.pitch,
            a.yaw,
            a.roll,
            pose.fov,
        ];
        if row.iter().any(|v| !v.is_finite()) {
            bail!("the camera isn't a number at frame {frame}");
        }
        csv.push_str(&format!("{frame},{:.6}", tick.0));
        for v in row {
            csv.push_str(&format!(",{:.6}", round_to(v, 6)));
        }
        csv.push('\n');

        tl.players_at(tick, &mut poses);
        for p in poses.iter().filter(|p| p.team != Team::None) {
            let t = tracks.entry(p.player).or_insert_with(|| PlayerTrack {
                team: side(p.team),
                model: (input.agent_model)(p.agent, p.team),
                ..PlayerTrack::default()
            });
            // Someone who appears late stands where they first appear, not
            // alive, until then.
            while t.alive.len() + 1 < frame {
                push(t, p, false, 0, 0.0, -1);
            }
            let clip = Clip {
                hold: hold(p.weapon),
                motion: locomotion::choose(p.velocity, p.body_yaw, p.crouched),
            };
            let name = clip.name();
            let ci = clips.iter().position(|c| *c == name).unwrap_or_else(|| {
                clips.push(name);
                clips.len() - 1
            });
            let wi = match weapon_name(p.weapon) {
                None => -1,
                Some(name) => *weapon_at
                    .entry((p.weapon, p.team == Team::T))
                    .or_insert_with(|| {
                        weapons.push(Weapon {
                            name: name.to_owned(),
                            model: (input.weapon_model)(p.weapon, p.team),
                        });
                        weapons.len() - 1
                    }) as i32,
            };
            let secs = clip_seconds(clip, p.travelled, rate.seconds(tick));
            push(t, p, p.alive, ci, secs, wi);
        }
        // Someone who left keeps their last place, not alive.
        for t in tracks.values_mut().filter(|t| t.alive.len() < frame) {
            hold_last(t);
        }
    }

    tracks.retain(|_, t| t.alive.contains(&1));
    let mut ids: BTreeMap<u16, usize> = BTreeMap::new();
    let mut infos = Vec::new();
    for (i, (player, t)) in tracks.iter_mut().enumerate() {
        t.id = i + 1;
        ids.insert(*player, i + 1);
        let first = t.alive.iter().position(|&a| a == 1).unwrap_or(0) + 1;
        let last = t.alive.iter().rposition(|&a| a == 1).unwrap_or(0) + 1;
        infos.push(PlayerInfo {
            id: i + 1,
            label: format!("Player {}", i + 1),
            team: t.team,
            alive: [first, last],
        });
    }

    let inside = |f: i64| f >= 1 && f <= frames as i64;
    let mut feet = |player: Option<u16>, tick: i32| {
        tl.players_at(Tick::from_int(tick - 1), &mut poses);
        let p = player?;
        poses.iter().find(|x| x.player == p).map(|x| round3(x.pos))
    };
    let kills = tl
        .kills
        .iter()
        .map(|k| (frame_of(f64::from(k.tick)), k))
        .filter(|(f, _)| inside(*f))
        .map(|(f, k)| Kill {
            frame: f as usize,
            tick: k.tick,
            attacker: k.attacker.and_then(|p| ids.get(&p).copied()),
            victim: k.victim.and_then(|p| ids.get(&p).copied()),
            weapon: k.weapon.clone(),
            headshot: k.headshot,
            at: feet(k.victim, k.tick),
            from: feet(k.attacker, k.tick),
        })
        .collect();
    let effects = tl
        .effects
        .iter()
        .map(|e| {
            let f = [
                frame_of(f64::from(e.start_tick)),
                frame_of(f64::from(e.end_tick)),
            ];
            Effect {
                kind: match e.kind {
                    EffectKind::Smoke => "smoke",
                    EffectKind::Fire => "fire",
                },
                frames: f,
                at: wide(e.pos),
            }
        })
        .filter(|e| e.frames[1] >= 1 && e.frames[0] <= frames as i64)
        .collect();
    let grenades = tl
        .grenades
        .iter()
        .filter_map(|g| {
            let mut first = 0;
            let mut path = Vec::new();
            for f in 1..=frames {
                match g.pos_at(tick_of(f)) {
                    Some(p) => {
                        if path.is_empty() {
                            first = f;
                        }
                        path.push(round3(p));
                    }
                    None if !path.is_empty() => break,
                    None => {}
                }
            }
            (!path.is_empty()).then(|| Grenade {
                kind: grenade_name(g.kind),
                first_frame: first,
                path,
            })
        })
        .collect();

    Ok(ShotFiles {
        shot: ShotDoc {
            format: FORMAT,
            version: VERSION,
            made_by: format!("Sightline {}", env!("CARGO_PKG_VERSION")),
            name: input.name.to_owned(),
            kind: input.kind,
            map: tl.info.map_name.clone(),
            animation: "demo",
            time,
            size: [input.size.0, input.size.1],
            units: "Source units (inches), x forward, y left, z up. Angles in degrees: pitch looks \
                    down, yaw turns left. fov is CS2's: across a 4:3 picture.",
            players: infos,
            kills,
            effects,
            grenades,
            doors: None,
        },
        camera_csv: csv,
        players: PlayersDoc {
            format: "sightline-players",
            version: VERSION,
            frames,
            about: PLAYERS_ABOUT,
            clips,
            weapons,
            players: tracks.into_values().collect(),
        },
    })
}

fn push(t: &mut PlayerTrack, p: &PlayerPose, alive: bool, clip: usize, secs: f64, weapon: i32) {
    t.alive.push(u8::from(alive));
    t.pos.push(round3(p.pos));
    t.body_yaw.push(round_to(p.body_yaw, 3));
    t.look
        .push([round_to(p.angles.pitch, 3), round_to(p.angles.yaw, 3)]);
    t.clip.push(clip);
    t.clip_seconds.push(round_to(secs, 5));
    t.weapon.push(weapon);
    t.crouched.push(u8::from(p.crouched));
    t.airborne.push(u8::from(p.airborne));
}

fn hold_last(t: &mut PlayerTrack) {
    fn again<T: Copy>(v: &mut Vec<T>) {
        if let Some(&x) = v.last() {
            v.push(x);
        }
    }
    t.alive.push(0);
    again(&mut t.pos);
    again(&mut t.body_yaw);
    again(&mut t.look);
    again(&mut t.clip);
    again(&mut t.clip_seconds);
    again(&mut t.weapon);
    again(&mut t.crouched);
    again(&mut t.airborne);
}

impl ShotFiles {
    /// Write the three files into `dir`, which must be new.
    pub fn write(&self, dir: &Path) -> Result<()> {
        std::fs::create_dir(dir).with_context(|| format!("creating {}", dir.display()))?;
        let put = |name: &str, text: String| {
            let file = dir.join(name);
            std::fs::write(&file, text).with_context(|| format!("writing {}", file.display()))
        };
        for (name, text) in self.texts()? {
            put(name, text)?;
        }
        Ok(())
    }

    /// The files' names and contents. `shot.json` last: with it the folder
    /// is whole.
    fn texts(&self) -> Result<[(&'static str, String); 3]> {
        Ok([
            ("camera.csv", self.camera_csv.clone()),
            ("players.json", serde_json::to_string(&self.players)?),
            ("shot.json", serde_json::to_string_pretty(&self.shot)?),
        ])
    }

    /// The one of `dirs` with exactly these files in its `shot`, the last by
    /// name.
    pub fn find_in(&self, mut dirs: Vec<PathBuf>) -> Result<Option<PathBuf>> {
        let texts = self.texts()?;
        let holds = |dir: &PathBuf| {
            texts.iter().all(|(name, text)| {
                let file = dir.join("shot").join(name);
                // The length first, so most folders aren't read.
                std::fs::metadata(&file).is_ok_and(|m| m.len() == text.len() as u64)
                    && std::fs::read(&file).is_ok_and(|b| b == text.as_bytes())
            })
        };
        dirs.sort();
        Ok(dirs.into_iter().rev().find(holds))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use sightline_core::quat::{QEulerAngles, Quaternion};
    use sightline_demo::timeline::{AreaEffect, DemoInfo, KillEvent, Player, PlayerSample};

    fn sample(player: u16, x: f32, alive: bool) -> PlayerSample {
        PlayerSample {
            player,
            team: if player == 0 { Team::T } else { Team::Ct },
            alive,
            pos: [x, 10.0 * f32::from(player), 0.0],
            pitch: 5.0,
            yaw: 90.0,
            body_yaw: 0.0,
            eye_height: 64.0,
            agent: 1,
            weapon: sightline_demo::weapon::weapon_code(Some("ak47")),
            crouched: false,
            airborne: false,
        }
    }

    /// Two players for a second; player 0 runs along +X, player 1 dies at
    /// tick 132.
    pub fn timeline() -> Timeline {
        let names = ["Alice Secret", "Bob Secret"];
        let players = names
            .iter()
            .map(|n| Player {
                name: (*n).into(),
                steamid: Some(76_561_197_960_287_930),
                crosshair: None,
            })
            .collect();
        let rows = (100..=164)
            .flat_map(|t| {
                [
                    (t, sample(0, (t - 100) as f32 * 225.0 / 64.0, true)),
                    (t, sample(1, 0.0, t < 132)),
                ]
            })
            .collect();
        let effects = vec![AreaEffect {
            kind: EffectKind::Smoke,
            team: Team::T,
            start_tick: 36,
            end_tick: 116,
            pos: [1.0, 2.0, 3.0],
        }];
        Timeline::new(
            DemoInfo {
                map_name: "de_test".into(),
                ..DemoInfo::default()
            },
            players,
            rows,
            vec![],
            effects,
            vec![],
        )
        .with_kills(vec![KillEvent {
            tick: 132,
            attacker: Some(0),
            victim: Some(1),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: true,
        }])
    }

    pub fn files(fps: u32) -> ShotFiles {
        let tl = timeline();
        let input = ShotInput {
            name: "Test",
            kind: Kind::Path,
            start: Tick::new(100.0),
            end: Tick::new(164.0),
            fps,
            size: (1920, 1080),
            tl: &tl,
            agent_model: &|_, _| Some("agents/a.glb".into()),
            weapon_model: &|_, _| None,
        };
        make(&input, |t| {
            Some(CamPose {
                pos: [t.0, 0.0, 64.0],
                rot: Quaternion::from_euler(QEulerAngles {
                    pitch: 10.0,
                    yaw: 20.0,
                    roll: 0.0,
                }),
                fov: 90.0,
            })
        })
        .unwrap()
    }

    /// Between the entries straight lines, after the last it stays: what an
    /// add-on makes of them.
    fn read_back(yaw: &[(usize, f64)], frame: usize) -> f64 {
        let i = yaw.partition_point(|y| y.0 <= frame);
        let (from, a) = yaw[i - 1];
        match yaw.get(i) {
            Some(&(to, b)) => a + (b - a) * (frame - from) as f64 / (to - from) as f64,
            None => a,
        }
    }

    #[test]
    fn a_door_is_written_as_a_few_turns() {
        use sightline_demo::doors::made_up;
        // Ticks 100 to 164. One swings from tick 120 on, 3.125 degrees a
        // tick, breaks at 150 and is there again, shut, from 158.
        let swings: Vec<_> = (90..=170)
            .filter(|t| !(150..158).contains(t))
            .map(|t| match t {
                158.. => (t, -180.0),
                _ => (t, -180.0 - 3.125 * (t - 120).clamp(0, 16) as f32),
            })
            .collect();
        let still: Vec<_> = (1..=200).map(|t| (t, 45.0)).collect();
        let before: Vec<_> = (1..=80).map(|t| (t, 0.0)).collect();
        let late: Vec<_> = (132..=200).map(|t| (t, 30.0)).collect();
        let doors = [
            made_up([1.0, 2.0, 3.0], 1..=200, &swings),
            made_up([4.0, 5.0, 6.0], 1..=200, &still),
            made_up([7.0, 8.0, 9.0], 1..=200, &before),
            made_up([7.0, 8.0, 10.0], 1..=200, &late),
        ];
        for fps in [24, 60, 64, 300] {
            let mut f = files(fps);
            let written = |f: &ShotFiles| {
                let texts = f.texts().unwrap();
                let (_, text) = texts.iter().find(|t| t.0 == "shot.json").unwrap();
                serde_json::from_str::<serde_json::Value>(text).unwrap()
            };
            assert!(written(&f).get("doors").is_none(), "not known isn't none");
            f.shot.add_doors(&doors);
            let all = f.shot.doors.clone().unwrap();
            assert_eq!(all.len(), 3, "one is never there in the shot");
            let (d, time) = (&all[0], &f.shot.time);
            for frame in 1..=time.frames {
                let is = doors[0].yaw_at(time.tick_of(frame));
                let there = !d.gone.iter().any(|g| (g[0]..=g[1]).contains(&frame));
                assert_eq!(is.is_some(), there, "{fps}, {frame}");
                if let Some(is) = is {
                    let off = (read_back(&d.yaw, frame) - is).abs();
                    assert!(off < 0.02, "{fps}, {frame}: {off}");
                }
            }
            assert!(d.gone.len() == 1 && d.yaw.len() <= 8, "{d:?}");
            assert_eq!(all[1].yaw, [(1, 45.0)]);
            assert!(all[1].gone.is_empty());
            assert_eq!((all[2].yaw[0], all[2].gone[0][0]), ((1, 30.0), 1));
            assert_eq!(all[2].yaw.len(), 1);
            assert_eq!(written(&f)["doors"].as_array().unwrap().len(), 3);
        }
        // None at all is known too.
        let mut f = files(60);
        f.shot.add_doors(&[]);
        assert_eq!(f.shot.doors, Some(vec![]));
        // Too many: left out, not cut.
        let many: Vec<_> = (0..=MAX_DOORS)
            .map(|n| made_up([n as f32, 0.0, 0.0], 1..=200, &still))
            .collect();
        f.shot.add_doors(&many);
        assert_eq!(f.shot.doors, None);
        f.shot.add_doors(&many[1..]);
        assert_eq!(f.shot.doors.unwrap().len(), MAX_DOORS);
    }

    #[test]
    fn frames_cover_the_shot_and_carry_fractional_ticks() {
        let rate = 64.0;
        let count = |a: f64, b: f64, fps| frame_count(Tick::new(a), Tick::new(b), rate, fps);
        assert_eq!(count(100.0, 164.0, 60), 61);
        assert_eq!(count(100.0, 164.0, 64), 65);
        assert_eq!(count(100.0, 100.5, 60), 1);
        assert_eq!(count(100.0, 90.0, 60), 0);
        let f = files(60);
        assert_eq!(f.shot.time.frames, 61);
        let rows: Vec<&str> = f.camera_csv.lines().collect();
        assert_eq!(rows.len(), 62);
        assert_eq!(rows[0], "frame,tick,x,y,z,pitch,yaw,roll,fov");
        // Frame 2 is 64/60 ticks in, not a whole tick.
        assert!(
            rows[2].starts_with("2,101.066667,101.066667,"),
            "{}",
            rows[2]
        );
        assert!(rows[61].starts_with("61,164.000000,"), "{}", rows[61]);
    }

    #[test]
    fn events_are_numbered_by_frame_and_players_from_one() {
        let f = files(60);
        let k = &f.shot.kills[0];
        // 32 ticks is half a second: frame 31.
        assert_eq!((k.frame, k.attacker, k.victim), (31, Some(1), Some(2)));
        assert!(k.headshot && k.at == Some([0.0, 10.0, 0.0]));
        assert_eq!(f.shot.effects[0].frames, [-59, 16]);
        assert_eq!(f.shot.players[0].alive, [1, 61]);
        // Nearest-tick rounding: dead from the frame nearest tick 132.
        assert_eq!(f.shot.players[1].alive, [1, 30]);
    }

    #[test]
    fn tracks_have_every_frame_and_the_apps_clip() {
        let f = files(60);
        for t in &f.players.players {
            for n in [
                t.alive.len(),
                t.pos.len(),
                t.body_yaw.len(),
                t.look.len(),
                t.clip.len(),
                t.clip_seconds.len(),
                t.weapon.len(),
                t.crouched.len(),
                t.airborne.len(),
            ] {
                assert_eq!(n, 61);
            }
        }
        let runner = &f.players.players[0];
        assert_eq!(f.players.clips[runner.clip[30]], "run_n_rifle");
        // At 225 u/s a run clip plays in real time.
        let d = runner.clip_seconds[40] - runner.clip_seconds[10];
        assert!((d - 0.5).abs() < 1e-3, "{d}");
        assert_eq!(f.players.weapons[runner.weapon[0] as usize].name, "ak47");
    }

    #[test]
    fn nothing_personal_is_written() {
        let f = files(60);
        let all = format!(
            "{}{}{}",
            serde_json::to_string(&f.shot).unwrap(),
            serde_json::to_string(&f.players).unwrap(),
            f.camera_csv
        );
        assert!(!all.contains("Secret") && !all.contains("7656119"));
    }

    #[test]
    fn a_camera_with_a_gap_is_refused() {
        let tl = timeline();
        let input = ShotInput {
            name: "Test",
            kind: Kind::Path,
            start: Tick::new(100.0),
            end: Tick::new(164.0),
            fps: 60,
            size: (1920, 1080),
            tl: &tl,
            agent_model: &|_, _| None,
            weapon_model: &|_, _| None,
        };
        assert!(make(&input, |_| None).is_err());
    }
}
