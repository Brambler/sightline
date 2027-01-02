//! The seekable demo timeline: player states per recorded tick, grenade
//! trajectories, smoke and fire areas, and round spans. All times are demo
//! ticks; positions are Source units (inches) and angles Source degrees.
//!
//! Demos do not record every tick for every entity, so the timeline keeps the
//! recorded ticks it saw ("frames") and interpolates between neighbours when
//! asked for a fractional or missing tick.

use sightline_core::{QEulerAngles, Tick, TickRate};

/// `m_iTeamNum`: 2 = terrorist, 3 = counter-terrorist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Team {
    #[default]
    None,
    T,
    Ct,
}

impl Team {
    /// awpy side names (`"terrorist"`, `"counter-terrorist"`).
    pub fn from_side(side: Option<&str>) -> Self {
        match side {
            Some("terrorist") => Team::T,
            Some("counter-terrorist") => Team::Ct,
            _ => Team::None,
        }
    }

    pub fn from_num(n: i32) -> Self {
        match n {
            2 => Team::T,
            3 => Team::Ct,
            _ => Team::None,
        }
    }

    pub fn num(self) -> u8 {
        match self {
            Team::None => 0,
            Team::T => 2,
            Team::Ct => 3,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DemoInfo {
    /// From the demo file header, e.g. `de_mirage`.
    pub map_name: String,
    pub tick_rate: TickRate,
    /// `patch_version` from the demo file header, e.g. 14201 for the game
    /// patch `1.42.0.1` (docs/research.md §13). `None` if the header had none.
    pub patch_version: Option<i32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Player {
    pub name: String,
    pub steamid: Option<u64>,
    /// The player's crosshair share code (`CS…`) as the controller last
    /// networked it (`m_szCrosshairCodes`, research §23.8), if any.
    pub crosshair: Option<String>,
}

/// One player at one recorded tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerSample {
    /// Index into [`Timeline::players`].
    pub player: u16,
    pub team: Team,
    pub alive: bool,
    /// Feet position, Source units.
    pub pos: [f32; 3],
    /// Eye angles, Source degrees (positive pitch looks down).
    pub pitch: f32,
    pub yaw: f32,
    /// Which way the body faces, Source degrees: the pawn's own yaw, which
    /// lags the eyes (research §19.5). The eye yaw when the demo lacks it.
    pub body_yaw: f32,
    /// The agent's item number (`m_nPawnCharacterDefIndex`, research
    /// §19.5), or [`NO_AGENT`].
    pub agent: u16,
    /// The weapon in hand ([`crate::weapon::weapon_code`]), or
    /// [`crate::weapon::NO_WEAPON`].
    pub weapon: u8,
    /// Fully crouched (`m_bDucked`).
    pub crouched: bool,
    /// Off the ground (`FL_ONGROUND` clear): jumping or falling.
    pub airborne: bool,
    /// Eyes above the feet, Source units: the pawn's
    /// `m_vecViewOffset.m_vecZ` (research §22.10). About 64 standing and 46
    /// crouched, in between while crouching; [`eye_height_guess`] when the
    /// demo lacks it.
    pub eye_height: f32,
}

/// Standing and crouched eye heights the demo's `m_vecViewOffset.m_vecZ`
/// settles at (research §22.10).
pub const STANDING_EYE: f32 = 64.0;
pub const CROUCHED_EYE: f32 = 46.0;

/// Eye height for a sample the demo gave no view offset for.
pub fn eye_height_guess(crouched: bool) -> f32 {
    if crouched { CROUCHED_EYE } else { STANDING_EYE }
}

/// [`PlayerSample::agent`] when the demo doesn't say. CS2 itself uses 65535
/// for a controller without an agent.
pub const NO_AGENT: u16 = 0;

/// A player at an arbitrary (possibly fractional) tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPose {
    pub player: u16,
    pub team: Team,
    pub alive: bool,
    pub pos: [f64; 3],
    /// Eye angles.
    pub angles: QEulerAngles,
    /// Body yaw, Source degrees.
    pub body_yaw: f64,
    pub agent: u16,
    /// The weapon in hand ([`PlayerSample::weapon`]).
    pub weapon: u8,
    pub crouched: bool,
    pub airborne: bool,
    /// Horizontal distance walked since the player last spawned, teleported
    /// or changed alive state, Source units. Drives the walk cycle.
    pub travelled: f64,
    /// Horizontal velocity, Source units per second (X, Y), averaged over
    /// [`VELOCITY_WINDOW`] ticks either side.
    pub velocity: [f64; 2],
    /// Eyes above the feet, Source units ([`PlayerSample::eye_height`]).
    pub eye_height: f64,
}

impl PlayerPose {
    /// Where the player's eyes are, Source units: the feet raised by
    /// [`Self::eye_height`].
    pub fn eye(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1], self.pos[2] + self.eye_height]
    }
}

/// Ticks either side of the playhead that [`PlayerPose::velocity`] averages
/// over. A single tick is too noisy to choose a walk or run clip from.
pub const VELOCITY_WINDOW: i32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GrenadeKind {
    Smoke,
    He,
    Flash,
    Molotov,
    Decoy,
    Other,
}

impl GrenadeKind {
    /// awpy grenade type names (`weapons.rs` `GRENADE_PROJECTILES`).
    pub fn from_awpy(s: &str) -> Self {
        match s {
            "smoke" => GrenadeKind::Smoke,
            "he" => GrenadeKind::He,
            "flashbang" => GrenadeKind::Flash,
            "molotov" => GrenadeKind::Molotov,
            "decoy" => GrenadeKind::Decoy,
            _ => GrenadeKind::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackPoint {
    pub tick: i32,
    pub pos: [f32; 3],
}

/// One observed grenade flight. awpy emits a point at the first observation
/// and at every position change; between points the grenade moved, after the
/// last one it sat still until `end_tick`.
#[derive(Clone, Debug, PartialEq)]
pub struct GrenadeTrack {
    pub kind: GrenadeKind,
    pub team: Team,
    pub start_tick: i32,
    pub end_tick: i32,
    /// Sorted by tick.
    pub points: Vec<TrackPoint>,
}

impl GrenadeTrack {
    /// Position at `tick`, `None` outside `[start_tick, end_tick]`.
    pub fn pos_at(&self, tick: Tick) -> Option<[f64; 3]> {
        let t = tick.0;
        if t < f64::from(self.start_tick) || t > f64::from(self.end_tick) {
            return None;
        }
        let i = self.points.partition_point(|p| f64::from(p.tick) <= t);
        match (
            i.checked_sub(1).map(|j| &self.points[j]),
            self.points.get(i),
        ) {
            (Some(a), Some(b)) => {
                let f = (t - f64::from(a.tick)) / f64::from(b.tick - a.tick);
                Some(lerp3(a.pos, b.pos, f))
            }
            (Some(a), None) => Some(widen(a.pos)),
            (None, Some(b)) => Some(widen(b.pos)),
            (None, None) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectKind {
    Smoke,
    Fire,
}

/// A deployed smoke cloud or a burning fire, active over `[start_tick, end_tick]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AreaEffect {
    pub kind: EffectKind,
    pub team: Team,
    pub start_tick: i32,
    pub end_tick: i32,
    pub pos: [f32; 3],
}

impl AreaEffect {
    pub fn active_at(&self, tick: Tick) -> bool {
        f64::from(self.start_tick) <= tick.0 && tick.0 <= f64::from(self.end_tick)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundSpan {
    pub num: i32,
    /// Freeze time began. `None` if the demo starts mid-round.
    pub start_tick: Option<i32>,
    pub freeze_end_tick: Option<i32>,
    /// Winner decided.
    pub end_tick: i32,
    /// Next round's freeze time began. `None` for the last round.
    pub official_end_tick: Option<i32>,
    pub winner: Team,
}

/// One kill-feed entry.
#[derive(Clone, Debug, PartialEq)]
pub struct KillEvent {
    pub tick: i32,
    /// Index into [`Timeline::players`]. `None` for world damage, the bomb
    /// or a player the demo couldn't name.
    pub attacker: Option<u16>,
    pub victim: Option<u16>,
    pub attacker_team: Team,
    pub victim_team: Team,
    /// awpy's weapon name, e.g. `ak47`.
    pub weapon: String,
    pub headshot: bool,
}

/// Recorded tick plus the index of its first sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) tick: i32,
    pub(crate) start: u32,
}

/// Players further apart than this between two recorded ticks teleported
/// (respawn, round reset); snap instead of sliding across the map.
const TELEPORT_UNITS: f32 = 256.0;

/// One life of a player ([`Timeline::life_at`]), in demo ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    /// First recorded tick they are alive.
    pub start: i32,
    /// Last tick a POV of them can show: the tick before their death, or
    /// the last recorded tick they are alive when the demo has no kill for
    /// it (round end, disconnect, end of the recording).
    pub end: i32,
    /// The tick of the kill that ends this life.
    pub death: Option<i32>,
    /// Their team at `tick` (the shot bar's colour).
    pub team: Team,
}

/// Where a player died: the kill's tick and their last recorded pose
/// before it, for the viewport's dead-player markers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Death {
    /// The kill's tick.
    pub tick: i32,
    /// Feet position, Source units.
    pub pos: [f64; 3],
    pub team: Team,
    /// Which way the body faced, Source degrees.
    pub body_yaw: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timeline {
    pub info: DemoInfo,
    pub players: Vec<Player>,
    /// Sorted by tick, unique.
    pub(crate) frames: Vec<Frame>,
    /// Grouped by frame, each group sorted by player.
    pub(crate) samples: Vec<PlayerSample>,
    /// Per sample: [`PlayerPose::travelled`] at that sample. Derived from
    /// `samples` ([`Timeline::measured`]), never cached.
    pub(crate) travelled: Vec<f32>,
    /// Sorted by start tick.
    pub grenades: Vec<GrenadeTrack>,
    /// Sorted by start tick.
    pub effects: Vec<AreaEffect>,
    pub rounds: Vec<RoundSpan>,
    /// Sorted by tick.
    pub kills: Vec<KillEvent>,
}

impl Timeline {
    /// Build from unordered `(tick, sample)` rows. A repeated `(tick, player)`
    /// keeps the last row.
    pub fn new(
        info: DemoInfo,
        players: Vec<Player>,
        mut rows: Vec<(i32, PlayerSample)>,
        mut grenades: Vec<GrenadeTrack>,
        mut effects: Vec<AreaEffect>,
        rounds: Vec<RoundSpan>,
    ) -> Self {
        rows.sort_by_key(|(tick, s)| (*tick, s.player));
        let mut frames: Vec<Frame> = Vec::new();
        let mut samples: Vec<PlayerSample> = Vec::with_capacity(rows.len());
        for (tick, s) in rows {
            if frames.last().is_none_or(|f| f.tick != tick) {
                let start = u32::try_from(samples.len()).expect("under 4G samples");
                frames.push(Frame { tick, start });
            } else if samples.last().is_some_and(|p| p.player == s.player) {
                samples.pop();
            }
            samples.push(s);
        }
        for g in &mut grenades {
            g.points.sort_by_key(|p| p.tick);
        }
        grenades.sort_by_key(|g| g.start_tick);
        effects.sort_by_key(|e| e.start_tick);
        Self {
            info,
            players,
            frames,
            samples,
            travelled: Vec::new(),
            grenades,
            effects,
            rounds,
            kills: Vec::new(),
        }
        .measured()
    }

    /// Fill [`Timeline::travelled`]: each player's horizontal distance summed
    /// sample to sample, back to zero when they teleport (further than
    /// [`TELEPORT_UNITS`]) or die or respawn.
    pub(crate) fn measured(mut self) -> Self {
        let mut last: Vec<Option<(usize, bool)>> = vec![None; self.players.len()];
        let mut travelled = Vec::with_capacity(self.samples.len());
        for (i, s) in self.samples.iter().enumerate() {
            let slot = usize::from(s.player);
            if slot >= last.len() {
                last.resize(slot + 1, None);
            }
            let d = match last[slot] {
                Some((j, alive)) if alive == s.alive => {
                    let p = self.samples[j].pos;
                    let d = (s.pos[0] - p[0]).hypot(s.pos[1] - p[1]);
                    (dist(p, s.pos) <= TELEPORT_UNITS).then(|| travelled[j] + d)
                }
                _ => None,
            };
            travelled.push(d.unwrap_or(0.0));
            last[slot] = Some((i, s.alive));
        }
        self.travelled = travelled;
        self
    }

    /// Set the kill feed. Kills naming a player index that doesn't exist
    /// lose that player.
    pub fn with_kills(mut self, mut kills: Vec<KillEvent>) -> Self {
        let n = self.players.len();
        for k in &mut kills {
            k.attacker = k.attacker.filter(|&i| usize::from(i) < n);
            k.victim = k.victim.filter(|&i| usize::from(i) < n);
        }
        kills.sort_by_key(|k| k.tick);
        self.kills = kills;
        self
    }

    pub fn tick_rate(&self) -> TickRate {
        self.info.tick_rate
    }

    /// First and last recorded tick. `None` for a timeline with no players.
    pub fn tick_range(&self) -> Option<(Tick, Tick)> {
        Some((
            Tick::from_int(self.frames.first()?.tick),
            Tick::from_int(self.frames.last()?.tick),
        ))
    }

    /// The smallest match that [`Self::is_wingman`], for tests.
    #[doc(hidden)]
    pub fn two_against_two() -> Self {
        let sample = |player: u16| PlayerSample {
            player,
            team: if player < 2 { Team::T } else { Team::Ct },
            alive: true,
            pos: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: NO_AGENT,
            weapon: crate::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: STANDING_EYE,
        };
        let player = |i| Player {
            name: format!("Player {i}"),
            steamid: None,
            crosshair: None,
        };
        let round = RoundSpan {
            num: 1,
            start_tick: None,
            freeze_end_tick: Some(1),
            end_tick: 2,
            official_end_tick: None,
            winner: Team::T,
        };
        Self::new(
            DemoInfo::default(),
            (0..4).map(player).collect(),
            (0..4).map(|p| (1, sample(p))).collect(),
            vec![],
            vec![],
            vec![round],
        )
    }

    /// Whether the match is two against two, as Wingman is: no side ever
    /// starts a round with more. The demo's header doesn't name the mode.
    pub fn is_wingman(&self) -> bool {
        let mut poses = Vec::new();
        let mut most = 0;
        for r in &self.rounds {
            let live = r.freeze_end_tick.or(r.start_tick).unwrap_or(r.end_tick);
            self.players_at(Tick::from_int(live), &mut poses);
            for team in [Team::T, Team::Ct] {
                let n = poses.iter().filter(|p| p.alive && p.team == team).count();
                most = most.max(n);
            }
        }
        (1..=2).contains(&most)
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Every agent item number worn in the demo, sorted. [`NO_AGENT`] is
    /// left out.
    pub fn agents(&self) -> std::collections::BTreeSet<u16> {
        self.samples
            .iter()
            .map(|s| s.agent)
            .filter(|&a| a != NO_AGENT)
            .collect()
    }

    /// Every weapon number held in the demo, sorted
    /// ([`crate::weapon`]). [`crate::weapon::NO_WEAPON`] is left out.
    pub fn weapons(&self) -> std::collections::BTreeSet<u8> {
        self.samples
            .iter()
            .map(|s| s.weapon)
            .filter(|&w| w != crate::weapon::NO_WEAPON)
            .collect()
    }

    fn frame_samples(&self, i: usize) -> &[PlayerSample] {
        let start = self.frames[i].start as usize;
        let end = self
            .frames
            .get(i + 1)
            .map_or(self.samples.len(), |f| f.start as usize);
        &self.samples[start..end]
    }

    /// Every player's pose at `tick`, clamped to the recorded range, written
    /// into `out` (cleared first). Positions and angles are interpolated
    /// linearly between the recorded ticks either side; yaw takes the short
    /// way round. A player who teleports or changes alive state between them
    /// snaps to the nearer tick, as does one present on only one side.
    pub fn players_at(&self, tick: Tick, out: &mut Vec<PlayerPose>) {
        out.clear();
        let Some((lo, hi)) = self.tick_range() else {
            return;
        };
        let t = tick.clamp(lo, hi).0;
        let i = self.frames.partition_point(|f| f64::from(f.tick) <= t) - 1;
        let a = self.frame_samples(i);
        let a0 = self.frames[i].start as usize;
        let ta = f64::from(self.frames[i].tick);
        if t == ta || i + 1 == self.frames.len() {
            out.extend(a.iter().enumerate().map(|(k, s)| {
                let tr = self.travelled[a0 + k];
                self.moving(pose(s, s, 0.0), tr, tr, 0.0, t)
            }));
            return;
        }
        let b = self.frame_samples(i + 1);
        let b0 = self.frames[i + 1].start as usize;
        let tb = f64::from(self.frames[i + 1].tick);
        let f = (t - ta) / (tb - ta);
        let nearer_b = f >= 0.5;

        let (mut ia, mut ib) = (0, 0);
        while ia < a.len() || ib < b.len() {
            match (a.get(ia), b.get(ib)) {
                (Some(sa), Some(sb)) if sa.player == sb.player => {
                    let snap = sa.alive != sb.alive || dist(sa.pos, sb.pos) > TELEPORT_UNITS;
                    let (ra, rb) = (self.travelled[a0 + ia], self.travelled[b0 + ib]);
                    out.push(match (snap, nearer_b) {
                        (false, _) => self.moving(pose(sa, sb, f), ra, rb, f, t),
                        (true, false) => self.moving(pose(sa, sa, 0.0), ra, ra, 0.0, t),
                        (true, true) => self.moving(pose(sb, sb, 0.0), rb, rb, 0.0, t),
                    });
                    ia += 1;
                    ib += 1;
                }
                (Some(sa), sb) if sb.is_none_or(|sb| sa.player < sb.player) => {
                    if !nearer_b {
                        let ra = self.travelled[a0 + ia];
                        out.push(self.moving(pose(sa, sa, 0.0), ra, ra, 0.0, t));
                    }
                    ia += 1;
                }
                (_, Some(sb)) => {
                    if nearer_b {
                        let rb = self.travelled[b0 + ib];
                        out.push(self.moving(pose(sb, sb, 0.0), rb, rb, 0.0, t));
                    }
                    ib += 1;
                }
                (_, None) => unreachable!("loop condition"),
            }
        }
    }

    /// Where `player` aims at `tick` (pitch, yaw), if they are alive then:
    /// [`Self::players_at`]'s answer without working out everybody else's
    /// pose, for a follow camera, which asks at every tick of its shot.
    pub fn aim_at(&self, player: u16, tick: Tick) -> Option<(f64, f64)> {
        let (lo, hi) = self.tick_range()?;
        let t = tick.clamp(lo, hi).0;
        let i = self.frames.partition_point(|f| f64::from(f.tick) <= t) - 1;
        let find = |i: usize| {
            let s = self.frame_samples(i);
            let k = s.binary_search_by_key(&player, |s| s.player).ok()?;
            Some(&s[k])
        };
        let ta = f64::from(self.frames[i].tick);
        let p = if t == ta || i + 1 == self.frames.len() {
            let a = find(i)?;
            pose(a, a, 0.0)
        } else {
            let f = (t - ta) / (f64::from(self.frames[i + 1].tick) - ta);
            match (find(i), find(i + 1), f >= 0.5) {
                (Some(a), Some(b), _)
                    if a.alive == b.alive && dist(a.pos, b.pos) <= TELEPORT_UNITS =>
                {
                    pose(a, b, f)
                }
                (Some(a), _, false) => pose(a, a, 0.0),
                (_, Some(b), true) => pose(b, b, 0.0),
                _ => return None,
            }
        };
        p.alive.then_some((p.angles.pitch, p.angles.yaw))
    }

    /// The life of `player` that `tick` falls in, or `None` when they are
    /// dead, absent or unrecorded at `tick` (the frame at or before it).
    /// Walks the recorded frames either side, so it costs one binary search
    /// per frame of that life.
    pub fn life_at(&self, player: u16, tick: Tick) -> Option<Life> {
        let sample = |i: usize| {
            let s = self.frame_samples(i);
            s.binary_search_by_key(&player, |s| s.player)
                .ok()
                .map(|k| &s[k])
        };
        let alive = |i: usize| sample(i).is_some_and(|s| s.alive);
        let i = self
            .frames
            .partition_point(|f| f64::from(f.tick) <= tick.0)
            .checked_sub(1)?;
        let team = sample(i).filter(|s| s.alive)?.team;
        let mut first = i;
        while first > 0 && alive(first - 1) {
            first -= 1;
        }
        let mut last = i;
        while last + 1 < self.frames.len() && alive(last + 1) {
            last += 1;
        }
        let start = self.frames[first].tick;
        let last_alive = self.frames[last].tick;
        // The kill that ends this life: the first one of `player` after the
        // life starts and no later than the first frame they're dead in.
        let dead_by = self.frames.get(last + 1).map_or(i32::MAX, |f| f.tick);
        let from = self.kills.partition_point(|k| k.tick <= start);
        let death = self.kills[from..]
            .iter()
            .take_while(|k| k.tick <= dead_by)
            .find(|k| k.victim == Some(player))
            .map(|k| k.tick);
        Some(Life {
            start,
            end: death.map_or(last_alive, |d| (d - 1).max(start)),
            death,
            team,
        })
    }

    /// The latest death of `player` from tick `since` up to `tick`: the
    /// last kill of them in that span, placed at their last alive sample
    /// before the kill. `None` without such a kill, or when the demo has no
    /// alive sample of them before it. The caller checks that they are
    /// still dead at `tick`; `since` (the round's start) keeps a marker
    /// from outliving its round.
    pub fn death_of(&self, player: u16, since: i32, tick: Tick) -> Option<Death> {
        let upto = self.kills.partition_point(|k| f64::from(k.tick) <= tick.0);
        let kill = self.kills[..upto]
            .iter()
            .rev()
            .take_while(|k| k.tick >= since)
            .find(|k| k.victim == Some(player))?;
        let (_, i) = self.sample_near(player, f64::from(kill.tick) - 1.0)?;
        let s = &self.samples[i];
        s.alive.then(|| Death {
            tick: kill.tick,
            pos: s.pos.map(f64::from),
            team: s.team,
            body_yaw: f64::from(s.body_yaw),
        })
    }

    /// Fill in a pose's [`PlayerPose::travelled`] (interpolated between the
    /// samples either side) and [`PlayerPose::velocity`].
    fn moving(&self, mut p: PlayerPose, ra: f32, rb: f32, f: f64, t: f64) -> PlayerPose {
        let (ra, rb) = (f64::from(ra), f64::from(rb));
        p.travelled = ra + (rb - ra) * f;
        p.velocity = self.velocity(p.player, t);
        p
    }

    /// The recorded sample of `player` at the last frame at or before `t`
    /// (or the first frame), with its index into `samples`.
    fn sample_near(&self, player: u16, t: f64) -> Option<(f64, usize)> {
        let i = self
            .frames
            .partition_point(|f| f64::from(f.tick) <= t)
            .saturating_sub(1);
        let start = self.frames.get(i)?.start as usize;
        let k = self
            .frame_samples(i)
            .binary_search_by_key(&player, |s| s.player)
            .ok()?;
        Some((f64::from(self.frames[i].tick), start + k))
    }

    /// Horizontal velocity of `player` around `t`: displacement between the
    /// samples [`VELOCITY_WINDOW`] ticks either side, per second. Zero when
    /// the player teleported, died or respawned in between, or is missing.
    fn velocity(&self, player: u16, t: f64) -> [f64; 2] {
        let w = f64::from(VELOCITY_WINDOW);
        let (Some((t0, i0)), Some((t1, i1))) = (
            self.sample_near(player, t - w),
            self.sample_near(player, t + w),
        ) else {
            return [0.0; 2];
        };
        let (a, b) = (&self.samples[i0], &self.samples[i1]);
        // `travelled` only goes back down at a teleport, death or respawn.
        if t1 <= t0
            || self.travelled[i1] < self.travelled[i0]
            || a.alive != b.alive
            || dist(a.pos, b.pos) > TELEPORT_UNITS
        {
            return [0.0; 2];
        }
        let per_s = self.info.tick_rate.hz() / (t1 - t0);
        [
            f64::from(b.pos[0] - a.pos[0]) * per_s,
            f64::from(b.pos[1] - a.pos[1]) * per_s,
        ]
    }

    /// Grenades in flight (or resting before they pop) at `tick`.
    pub fn grenades_at(&self, tick: Tick) -> impl Iterator<Item = (&GrenadeTrack, [f64; 3])> {
        let end = self
            .grenades
            .partition_point(|g| f64::from(g.start_tick) <= tick.0);
        self.grenades[..end]
            .iter()
            .filter_map(move |g| Some((g, g.pos_at(tick)?)))
    }

    /// Smokes and fires active at `tick`.
    pub fn effects_at(&self, tick: Tick) -> impl Iterator<Item = &AreaEffect> {
        let end = self
            .effects
            .partition_point(|e| f64::from(e.start_tick) <= tick.0);
        self.effects[..end]
            .iter()
            .filter(move |e| e.active_at(tick))
    }
}

fn widen(p: [f32; 3]) -> [f64; 3] {
    p.map(f64::from)
}

fn lerp3(a: [f32; 3], b: [f32; 3], f: f64) -> [f64; 3] {
    std::array::from_fn(|i| {
        let (a, b) = (f64::from(a[i]), f64::from(b[i]));
        a + (b - a) * f
    })
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d: [f32; 3] = std::array::from_fn(|i| a[i] - b[i]);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Shortest signed angle from `a` to `b` in degrees, in (-180, 180].
fn angle_delta(a: f64, b: f64) -> f64 {
    let d = (b - a).rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

fn pose(a: &PlayerSample, b: &PlayerSample, f: f64) -> PlayerPose {
    let (pa, ya) = (f64::from(a.pitch), f64::from(a.yaw));
    let (pb, yb) = (f64::from(b.pitch), f64::from(b.yaw));
    let (ba, bb) = (f64::from(a.body_yaw), f64::from(b.body_yaw));
    // Discrete state comes from the nearer sample.
    let near = if f < 0.5 { a } else { b };
    PlayerPose {
        player: a.player,
        team: near.team,
        alive: a.alive,
        pos: lerp3(a.pos, b.pos, f),
        angles: QEulerAngles::new(pa + (pb - pa) * f, ya + angle_delta(ya, yb) * f, 0.0),
        body_yaw: ba + angle_delta(ba, bb) * f,
        agent: near.agent,
        weapon: near.weapon,
        crouched: near.crouched,
        airborne: near.airborne,
        eye_height: f64::from(a.eye_height) + f64::from(b.eye_height - a.eye_height) * f,
        travelled: 0.0,
        velocity: [0.0; 2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(player: u16, x: f32, yaw: f32, alive: bool) -> PlayerSample {
        PlayerSample {
            player,
            team: Team::T,
            alive,
            pos: [x, 0.0, 0.0],
            pitch: 0.0,
            yaw,
            body_yaw: yaw,
            agent: NO_AGENT,
            weapon: crate::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: STANDING_EYE,
        }
    }

    fn players(n: usize) -> Vec<Player> {
        (0..n)
            .map(|i| Player {
                name: format!("p{i}"),
                steamid: None,
                crosshair: None,
            })
            .collect()
    }

    fn timeline(rows: Vec<(i32, PlayerSample)>) -> Timeline {
        Timeline::new(
            DemoInfo::default(),
            players(3),
            rows,
            vec![],
            vec![],
            vec![],
        )
    }

    #[test]
    fn two_against_two_is_wingman() {
        let of = |each: u16| {
            let mut rows = Vec::new();
            for tick in [0, 100, 200] {
                for p in 0..each * 2 {
                    let mut row = s(p, 0.0, 0.0, tick < 200 || p == 0);
                    row.team = if p < each { Team::T } else { Team::Ct };
                    rows.push((tick, row));
                }
            }
            // The first round's start isn't in the demo, and few are alive.
            let round = |live, end| RoundSpan {
                num: 1,
                start_tick: None,
                freeze_end_tick: live,
                end_tick: end,
                official_end_tick: None,
                winner: Team::T,
            };
            let rounds = vec![round(None, 200), round(Some(100), 200)];
            let names = players(usize::from(each) * 2);
            Timeline::new(DemoInfo::default(), names, rows, vec![], vec![], rounds)
        };
        assert!(of(1).is_wingman() && of(2).is_wingman());
        assert!(!of(3).is_wingman() && !of(5).is_wingman());
        assert!(!timeline(vec![]).is_wingman(), "nothing known");
        assert!(Timeline::two_against_two().is_wingman());
    }

    fn at(tl: &Timeline, t: f64) -> Vec<PlayerPose> {
        let mut out = Vec::new();
        tl.players_at(Tick::new(t), &mut out);
        out
    }

    /// [`Timeline::aim_at`] is [`Timeline::players_at`]'s own answer: between
    /// samples, across 180 degrees, a death, a respawn, a teleport, a frame a
    /// player is missing from, and outside the demo.
    #[test]
    fn one_players_aim_is_the_same_as_among_everybodys() {
        let mut rows = Vec::new();
        for k in 0..40_i32 {
            let x = if k < 20 { k as f32 } else { 5000.0 };
            let yaw = (170.0 + 7.0 * k as f32 + 180.0).rem_euclid(360.0) - 180.0;
            let mut a = s(0, x, yaw, !(8..12).contains(&k));
            a.pitch = k as f32 * 0.7;
            rows.push((10 + k * 4, a));
            rows.push((10 + k * 4, s(1, 0.0, -yaw, true)));
            if k % 5 != 0 {
                rows.push((10 + k * 4, s(2, 1.0, yaw / 2.0, true)));
            }
        }
        let tl = timeline(rows);
        for n in 0..800 {
            let t = f64::from(n) * 0.25;
            for player in 0..4 {
                let all = at(&tl, t);
                let want = (all.iter())
                    .find(|p| p.player == player && p.alive)
                    .map(|p| (p.angles.pitch, p.angles.yaw));
                assert_eq!(tl.aim_at(player, Tick::new(t)), want, "{player} at {t}");
            }
        }
        assert_eq!(timeline(vec![]).aim_at(0, Tick::new(1.0)), None);
    }

    #[test]
    fn frames_sorted_and_deduplicated() {
        let tl = timeline(vec![
            (20, s(1, 5.0, 0.0, true)),
            (10, s(0, 1.0, 0.0, true)),
            (10, s(0, 2.0, 0.0, true)),
            (20, s(0, 3.0, 0.0, true)),
        ]);
        assert_eq!(tl.frame_count(), 2);
        assert_eq!(tl.sample_count(), 3);
        assert_eq!(at(&tl, 10.0)[0].pos[0], 2.0);
        assert_eq!(tl.tick_range(), Some((Tick::new(10.0), Tick::new(20.0))));
    }

    #[test]
    fn interpolates_between_recorded_ticks() {
        let tl = timeline(vec![
            (0, s(0, 0.0, 0.0, true)),
            (4, s(0, 100.0, 40.0, true)),
        ]);
        let p = at(&tl, 1.0);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].pos[0], 25.0);
        assert_eq!(p[0].angles.yaw, 10.0);
    }

    #[test]
    fn body_yaw_and_state_follow_their_own_samples() {
        let mut a = s(0, 0.0, 0.0, true);
        a.body_yaw = 170.0;
        a.agent = 5036;
        let mut b = s(0, 10.0, 0.0, true);
        b.body_yaw = -170.0;
        b.agent = 5037;
        b.crouched = true;
        b.airborne = true;
        let tl = timeline(vec![(0, a), (4, b)]);
        // Body yaw is separate from eye yaw and crosses ±180 the short way.
        let p = at(&tl, 1.0)[0];
        assert_eq!(p.angles.yaw, 0.0);
        assert_eq!(p.body_yaw, 175.0);
        assert_eq!((p.agent, p.crouched, p.airborne), (5036, false, false));
        // Discrete state comes from the nearer sample.
        let p = at(&tl, 3.0)[0];
        assert_eq!(p.body_yaw, 185.0);
        assert_eq!((p.agent, p.crouched, p.airborne), (5037, true, true));
    }

    #[test]
    fn agents_lists_each_worn_agent_once() {
        let mut a = s(0, 0.0, 0.0, true);
        a.agent = 5037;
        let mut b = s(1, 0.0, 0.0, true);
        b.agent = 5036;
        let c = s(2, 0.0, 0.0, true); // no agent
        let mut d = s(0, 1.0, 0.0, true);
        d.agent = 5037;
        let tl = timeline(vec![(0, a), (0, b), (0, c), (4, d)]);
        assert_eq!(tl.agents().into_iter().collect::<Vec<_>>(), [5036, 5037]);
    }

    #[test]
    fn yaw_takes_the_short_way() {
        let tl = timeline(vec![
            (0, s(0, 0.0, 170.0, true)),
            (2, s(0, 0.0, -170.0, true)),
        ]);
        assert_eq!(at(&tl, 1.0)[0].angles.yaw, 180.0);
    }

    #[test]
    fn clamps_outside_recorded_range() {
        let tl = timeline(vec![(10, s(0, 1.0, 0.0, true)), (20, s(0, 2.0, 0.0, true))]);
        assert_eq!(at(&tl, -5.0)[0].pos[0], 1.0);
        assert_eq!(at(&tl, 99.0)[0].pos[0], 2.0);
    }

    #[test]
    fn teleport_and_death_snap() {
        let tl = timeline(vec![
            (0, s(0, 0.0, 0.0, true)),
            (0, s(1, 0.0, 0.0, true)),
            (2, s(0, 5000.0, 0.0, true)),
            (2, s(1, 10.0, 0.0, false)),
        ]);
        let early = at(&tl, 0.5);
        assert_eq!(early[0].pos[0], 0.0);
        assert!(early[1].alive);
        let late = at(&tl, 1.5);
        assert_eq!(late[0].pos[0], 5000.0);
        assert!(!late[1].alive);
    }

    #[test]
    fn one_sided_players_appear_at_the_nearer_tick() {
        let tl = timeline(vec![
            (0, s(0, 0.0, 0.0, true)),
            (0, s(2, 0.0, 0.0, true)),
            (2, s(1, 0.0, 0.0, true)),
            (2, s(2, 2.0, 0.0, true)),
        ]);
        let ids = |v: Vec<PlayerPose>| v.iter().map(|p| p.player).collect::<Vec<_>>();
        assert_eq!(ids(at(&tl, 0.5)), vec![0, 2]);
        assert_eq!(ids(at(&tl, 1.5)), vec![1, 2]);
    }

    #[test]
    fn grenade_moves_then_rests() {
        let g = GrenadeTrack {
            kind: GrenadeKind::He,
            team: Team::Ct,
            start_tick: 0,
            end_tick: 100,
            points: vec![
                TrackPoint {
                    tick: 0,
                    pos: [0.0, 0.0, 0.0],
                },
                TrackPoint {
                    tick: 10,
                    pos: [10.0, 0.0, 0.0],
                },
            ],
        };
        assert_eq!(g.pos_at(Tick::new(5.0)), Some([5.0, 0.0, 0.0]));
        assert_eq!(g.pos_at(Tick::new(50.0)), Some([10.0, 0.0, 0.0]));
        assert_eq!(g.pos_at(Tick::new(101.0)), None);
        assert_eq!(g.pos_at(Tick::new(-1.0)), None);
    }

    #[test]
    fn effects_by_window() {
        let e = |start, end| AreaEffect {
            kind: EffectKind::Smoke,
            team: Team::T,
            start_tick: start,
            end_tick: end,
            pos: [0.0; 3],
        };
        let tl = Timeline::new(
            DemoInfo::default(),
            vec![],
            vec![],
            vec![],
            vec![e(50, 60), e(0, 10)],
            vec![],
        );
        assert_eq!(tl.effects_at(Tick::new(5.0)).count(), 1);
        assert_eq!(tl.effects_at(Tick::new(20.0)).count(), 0);
        assert_eq!(
            tl.effects_at(Tick::new(55.0)).next().unwrap().start_tick,
            50
        );
    }

    #[test]
    fn travelled_sums_horizontal_steps_and_resets() {
        let mut rows = Vec::new();
        for t in 0..10 {
            let mut p = s(0, t as f32 * 3.0, 0.0, true);
            p.pos[1] = t as f32 * 4.0; // 5 units a tick
            p.pos[2] = t as f32 * 100.0; // height doesn't count
            rows.push((t, p));
        }
        // Teleport, then walk on; then die.
        rows.push((10, s(0, 5000.0, 0.0, true)));
        rows.push((11, s(0, 5002.0, 0.0, true)));
        rows.push((12, s(0, 5004.0, 0.0, false)));
        let tl = timeline(rows);
        let tr = |t: f64| at(&tl, t)[0].travelled;
        assert!((tr(0.0) - 0.0).abs() < 1e-9);
        assert!((tr(9.0) - 45.0).abs() < 1e-4);
        assert!((tr(4.5) - 22.5).abs() < 1e-4, "interpolated");
        assert!((tr(10.0) - 0.0).abs() < 1e-9, "teleport resets");
        assert!((tr(11.0) - 2.0).abs() < 1e-4);
        assert!((tr(12.0) - 0.0).abs() < 1e-9, "death resets");
    }

    #[test]
    fn velocity_averages_over_the_window() {
        let rows = (0..40)
            .map(|t| {
                let mut p = s(0, t as f32 * 2.0, 0.0, true);
                p.pos[1] = -(t as f32);
                (t, p)
            })
            .collect();
        let tl = timeline(rows);
        let hz = TickRate::default().hz();
        let v = at(&tl, 20.0)[0].velocity;
        assert!((v[0] - 2.0 * hz).abs() < 1e-6, "{v:?}");
        assert!((v[1] + hz).abs() < 1e-6, "{v:?}");
        // At the ends the window is clamped to the recorded range.
        let v = at(&tl, 0.0)[0].velocity;
        assert!((v[0] - 2.0 * hz).abs() < 1e-6, "{v:?}");
    }

    #[test]
    fn velocity_is_zero_across_a_teleport_or_standing_still() {
        let mut rows: Vec<_> = (0..10).map(|t| (t, s(0, 0.0, 0.0, true))).collect();
        rows.extend((10..20).map(|t| (t, s(0, 4000.0, 0.0, true))));
        let tl = timeline(rows);
        assert_eq!(at(&tl, 3.0)[0].velocity, [0.0; 2]);
        assert_eq!(at(&tl, 10.0)[0].velocity, [0.0; 2]);
    }

    fn kill(tick: i32, victim: u16) -> KillEvent {
        KillEvent {
            tick,
            attacker: Some(0),
            victim: Some(victim),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: false,
        }
    }

    #[test]
    fn life_spans_alive_frames_and_ends_before_the_kill() {
        // Player 1: alive 10..=40, killed at 42 (dead from frame 50), alive
        // again 60..=70 with no kill (round ended). Player 0 always alive.
        let mut rows = Vec::new();
        for t in (10..=70).step_by(10) {
            rows.push((t, s(0, 0.0, 0.0, true)));
            rows.push((t, s(1, 0.0, 0.0, t != 50)));
        }
        let tl = timeline(rows).with_kills(vec![kill(42, 1), kill(65, 0)]);
        let life = tl.life_at(1, Tick::new(25.0)).unwrap();
        assert_eq!(
            life,
            Life {
                start: 10,
                end: 41,
                death: Some(42),
                team: Team::T,
            }
        );
        assert_eq!(tl.life_at(1, Tick::new(55.0)), None, "dead");
        assert_eq!(tl.life_at(1, Tick::new(5.0)), None, "before the demo");
        let later = tl.life_at(1, Tick::new(60.0)).unwrap();
        assert_eq!((later.start, later.end, later.death), (60, 70, None));
        // Another player's kill doesn't end this life; a kill inside the
        // recorded life does, even with alive samples after it.
        let p0 = tl.life_at(0, Tick::new(10.0)).unwrap();
        assert_eq!((p0.start, p0.end, p0.death), (10, 64, Some(65)));
        assert_eq!(tl.life_at(9, Tick::new(10.0)), None, "unknown player");
    }

    #[test]
    fn death_is_the_last_alive_sample_before_the_kill() {
        // Player 1 walks along x, is killed at 42 (dead from frame 50),
        // alive again from 60.
        let mut rows = Vec::new();
        for t in (10..=70).step_by(10) {
            rows.push((t, s(0, 0.0, 0.0, true)));
            rows.push((t, s(1, t as f32, 90.0, t != 50)));
        }
        let tl = timeline(rows).with_kills(vec![kill(42, 1), kill(65, 0)]);
        let d = tl.death_of(1, 0, Tick::new(55.0)).unwrap();
        assert_eq!(d.tick, 42);
        assert_eq!(d.pos, [40.0, 0.0, 0.0], "the frame before the kill");
        assert_eq!((d.team, d.body_yaw), (Team::T, 90.0));
        assert_eq!(tl.death_of(1, 0, Tick::new(41.0)), None, "not yet");
        assert_eq!(tl.death_of(1, 45, Tick::new(55.0)), None, "before since");
        assert_eq!(tl.death_of(2, 0, Tick::new(70.0)), None, "never killed");
        let d0 = tl.death_of(0, 0, Tick::new(70.0)).unwrap();
        assert_eq!((d0.tick, d0.pos[0]), (65, 0.0));
    }
}
