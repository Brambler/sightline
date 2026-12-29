//! Victim impact shots: a low, close camera beside the shot line that holds
//! on the player as they are hit and fall.
//!
//! Demos hold no ragdolls; CS2 makes the fall up at playback
//! (docs/research.md §30). **Nothing here says where a body lands**: two
//! surveys of real falls (§40) found no rule good enough for that. The camera
//! needs somewhere to look after the kill all the same, and turns to the
//! floor just behind the victim ([`assumed`]).
//!
//! - [`Scene`]: what is known about one kill, without a timeline.
//! - [`find`] picks a camera, [`place`] uses exactly the numbers given.
//! - [`measure`]: what a pose shows of a captured body.
//!
//! Source units and Source axes throughout. Same input, same result: a
//! draft and the edit after it get the same camera.

use serde::{Deserialize, Serialize};

use crate::bvh::{Budget, Bvh, V3};
use crate::path::{CamPose, CameraKey, CameraPath};
use crate::quat::QEulerAngles;
use crate::time::{Tick, TickRate};
use crate::wall::{self, SOLID, WALL};
use crate::wall_fix::MARGIN;

type P = [f64; 3];

/// **Assumed numbers.** The camera is aimed and placed with these. They are
/// no forecast: only 12 of 31 surveyed falls ended inside this stretch of
/// floor, too few to show or tell anyone where a body lands. Aimed at its
/// middle, the usual camera still had head and back in the picture for about
/// 27 of the 31, against about 21 when aimed at where the victim stood
/// (docs/research.md §40).
pub mod assumed {
    /// The floor the camera turns to: from this far before the feet...
    pub const BACK: f64 = 24.0;
    /// ...to this far along the shot,
    pub const AHEAD: f64 = 96.0;
    /// and this far to each side.
    pub const HALF_WIDTH: f64 = 40.0;
    /// Without a shot line it is a circle around the feet of this radius.
    pub const CIRCLE: f64 = 60.0;
    /// A moving victim slides on for about this long at their last speed,
    /// seconds.
    pub const CARRY_SECONDS: f64 = 0.15;
    /// How far below the victim's feet a body may drop (a ledge).
    pub const DROP: f64 = 128.0;
    /// Height of a lying body's middle above the floor.
    pub const LYING: f64 = 8.0;
    /// When the camera has turned to that floor, seconds after the kill.
    pub const SETTLE_SECONDS: f64 = 0.6;
    /// A body is large enough when it takes this share of the picture's
    /// width ([`super::Measured::width`]).
    pub const LARGE_ENOUGH: f64 = 0.15;
}

/// Length of the body [`Measured::width`] stands for: eye height.
const BODY_LENGTH: f64 = 64.0;
/// Half the width of a player's collision box.
const HALF_PLAYER: f64 = 16.0;
/// At least this share of the floor the camera turns to must be in frame,
const IN_FRAME: f64 = 0.8;
/// and at most this share of it behind walls.
const BLOCKED: f64 = 0.3;
/// The floor is looked for from this far above the victim's feet...
const FLOOR_UP: f64 = 40.0;
/// ...to this far below them.
const FLOOR_DOWN: f64 = 64.0;
/// Free space beyond this counts the same in the ranking.
const FREE: f32 = 96.0;
/// Work allowed for one request, however many shots it holds (visits of the
/// map's tree, [`Budget`]). One search takes under a million and up to about
/// 20 ms on a map of ten million triangles; all of it takes about 0.6 s
/// (example `impact_timing`, made-up maps).
pub const REQUEST_WORK: u64 = 32_000_000;

/// Which side of the shot line the camera stands on, seen from the killer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn other(self) -> Self {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }
}

/// The numbers of an impact shot, as edited.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Framing {
    pub side: Side,
    /// Degrees between the shot's direction and the camera, seen from the
    /// victim: 90 is side on, below 90 is further along the shot, above 90
    /// nearer the killer.
    pub angle: f64,
    /// Horizontal, from the victim's feet, Source units.
    pub distance: f64,
    /// Above the floor under the camera, Source units.
    pub height: f64,
    /// Degrees, like [`CameraKey::fov`].
    pub fov: f64,
    /// Seconds before the kill.
    pub before: f64,
    /// Seconds after the kill.
    pub after: f64,
}

pub const BEFORE_SECONDS: f64 = 0.5;
pub const AFTER_SECONDS: f64 = 1.75;

impl Framing {
    /// A view along the shot rather than across it.
    pub fn is_along(&self) -> bool {
        self.angle <= 30.0 || self.angle >= 150.0
    }
}

/// What a [`CameraPath`] placed by this module remembers.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Impact {
    /// The kill's tick.
    pub kill: i32,
    /// The victim's index in the demo's player list. Two players can die on
    /// one tick.
    pub victim: u16,
    pub camera: Framing,
}

impl Impact {
    /// Whether every number is one. A project file can hold NaN, and undo
    /// compares with `==`.
    pub fn is_finite(&self) -> bool {
        let c = &self.camera;
        [c.angle, c.distance, c.height, c.fov, c.before, c.after]
            .iter()
            .all(|v| v.is_finite())
    }
}

/// Numbers asked for. What is `None` is chosen by [`find`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wish {
    pub side: Option<Side>,
    pub angle: Option<f64>,
    pub distance: Option<f64>,
    pub height: Option<f64>,
    pub fov: Option<f64>,
    pub before: Option<f64>,
    pub after: Option<f64>,
}

/// A number outside what an impact shot takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OutOfRange {
    pub field: &'static str,
    pub min: f64,
    pub max: f64,
}

impl std::fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} must be {} to {}", self.field, self.min, self.max)
    }
}

pub const ANGLES: (f64, f64) = (0.0, 180.0);
pub const DISTANCES: (f64, f64) = (40.0, 400.0);
pub const HEIGHTS: (f64, f64) = (8.0, 200.0);
pub const FOVS: (f64, f64) = (20.0, 120.0);
pub const BEFORES: (f64, f64) = (0.1, 5.0);
pub const AFTERS: (f64, f64) = (0.25, 8.0);

impl Wish {
    /// Refuses the first number out of range (or not a number).
    pub fn check(&self) -> Result<(), OutOfRange> {
        for (field, v, (min, max)) in [
            ("angle", self.angle, ANGLES),
            ("distance", self.distance, DISTANCES),
            ("height", self.height, HEIGHTS),
            ("fov", self.fov, FOVS),
            ("before", self.before, BEFORES),
            ("after", self.after, AFTERS),
        ] {
            if v.is_some_and(|v| !(min..=max).contains(&v)) {
                return Err(OutOfRange { field, min, max });
            }
        }
        Ok(())
    }

    /// `f` with the numbers asked for put in.
    pub fn over(&self, f: Framing) -> Framing {
        Framing {
            side: self.side.unwrap_or(f.side),
            angle: self.angle.unwrap_or(f.angle),
            distance: self.distance.unwrap_or(f.distance),
            height: self.height.unwrap_or(f.height),
            fov: self.fov.unwrap_or(f.fov),
            before: self.before.unwrap_or(f.before),
            after: self.after.unwrap_or(f.after),
        }
    }
}

/// A living player at one tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stand {
    pub tick: f64,
    pub feet: P,
    /// Eye height above the feet.
    pub eye: f64,
}

impl Stand {
    fn up(&self, share: f64) -> P {
        [self.feet[0], self.feet[1], self.feet[2] + self.eye * share]
    }
}

/// What is known about one kill.
#[derive(Clone)]
pub struct Scene<'a> {
    pub kill: i32,
    pub rate: TickRate,
    /// First and last tick the shot may use. The last is where the body is
    /// gone or the round over.
    pub first: i32,
    pub last: i32,
    /// The victim at their last living tick.
    pub victim: Stand,
    /// The victim before that, over the time the shot shows, oldest first.
    pub lead_up: Vec<Stand>,
    /// The victim's last speed, units/s.
    pub velocity: P,
    pub airborne: bool,
    /// Where the victim faced, degrees. Stands in for the shot line when
    /// there is none.
    pub facing: f64,
    /// Where the shot came from. `None` for the world, the bomb, a grenade,
    /// fire or a suicide.
    pub killer: Option<P>,
    /// Feet of the other living players at the kill.
    pub others: Vec<P>,
    /// Centre and radius of the smokes at the kill.
    pub smokes: Vec<(P, f64)>,
    /// The map's walls; `None` when there is no geometry for it.
    pub walls: Option<&'a Bvh>,
    /// Width by height of the picture.
    pub aspect: f64,
}

impl Scene<'_> {
    /// Horizontal direction of the shot, if there was one.
    pub fn shot_line(&self) -> Option<P> {
        let k = self.killer?;
        let v = self.victim.feet;
        unit([v[0] - k[0], v[1] - k[1], 0.0])
    }

    /// What `angle` 0 means: the shot line, else where the victim faced.
    fn axis(&self) -> P {
        self.shot_line().unwrap_or_else(|| {
            let (s, c) = self.facing.to_radians().sin_cos();
            [c, s, 0.0]
        })
    }

    /// The feet carried on with the victim's speed, for the aim.
    fn slid(&self) -> P {
        let f = self.victim.feet;
        let s = assumed::CARRY_SECONDS;
        [
            f[0] + self.velocity[0] * s,
            f[1] + self.velocity[1] * s,
            f[2],
        ]
    }

    /// Height of the floor at `p`'s column near the height `z`, looking
    /// `down` below it. `None` without a floor there.
    fn floor(&self, p: P, z: f64, down: f64, budget: &mut Budget) -> Option<f64> {
        let (a, b) = (z + FLOOR_UP, z - down);
        let (t, _) = self.walls?.first_hit_within(
            f32s([p[0], p[1], a]),
            f32s([p[0], p[1], b]),
            SOLID,
            budget,
        )?;
        Some(a + (b - a) * f64::from(t))
    }

    /// How far below the victim's feet the floor is looked for: someone
    /// killed in the air has further to fall.
    fn depth(&self) -> f64 {
        assumed::DROP * if self.airborne { 2.0 } else { 1.0 }
    }

    /// Height the camera aims at in `p`'s column: the floor there. Over a
    /// ledge deeper than one can look, as far down as one looks; where there
    /// is no floor under the victim either (a gap in the geometry), level
    /// with the feet.
    fn floor_or_level(&self, p: P, budget: &mut Budget) -> f64 {
        let down = self.depth();
        let feet = self.victim.feet;
        match self.floor(p, feet[2], down, budget) {
            Some(z) => z,
            None if self.floor(feet, feet[2], down, budget).is_some() => feet[2] - down,
            None => feet[2],
        }
    }

    fn ticks(&self, f: &Framing) -> Option<(i32, i32)> {
        let t = |s: f64| self.rate.ticks_in(s).round() as i32;
        let start = (self.kill - t(f.before).max(1)).max(self.first);
        let end = (self.kill + t(f.after).max(1)).min(self.last);
        (start < self.kill && end > self.kill).then_some((start, end))
    }
}

/// The floor the camera turns to after the kill and keeps out of: sample
/// points a little above it, without the ones behind a wall. For the camera
/// only; it says nothing about where the body lands.
#[derive(Clone, Debug, PartialEq)]
struct Area {
    points: Vec<P>,
    shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    feet: P,
    /// The shot's direction; `None` is the circle.
    line: Option<P>,
}

impl Shape {
    /// Horizontal distance from `p` to the shape, 0 inside.
    fn distance(&self, p: P) -> f64 {
        let r = [p[0] - self.feet[0], p[1] - self.feet[1], 0.0];
        match self.line {
            None => (len(r) - assumed::CIRCLE).max(0.0),
            Some(d) => {
                let along = dot(r, d);
                let across = dot(r, left_of(d)).abs();
                let a = (along - assumed::AHEAD)
                    .max(-assumed::BACK - along)
                    .max(0.0);
                let b = (across - assumed::HALF_WIDTH).max(0.0);
                a.hypot(b)
            }
        }
    }

    fn at(&self, along: f64, across: f64) -> P {
        let d = self.line.unwrap_or([1.0, 0.0, 0.0]);
        let l = left_of(d);
        [
            self.feet[0] + d[0] * along + l[0] * across,
            self.feet[1] + d[1] * along + l[1] * across,
            self.feet[2],
        ]
    }
}

impl Area {
    fn of(s: &Scene, budget: &mut Budget) -> Area {
        let line = s.shot_line();
        let shape = Shape {
            feet: s.slid(),
            line,
        };
        let mut flat = vec![s.victim.feet];
        if line.is_some() {
            let (b, a, w) = (assumed::BACK, assumed::AHEAD, assumed::HALF_WIDTH);
            for i in 0..7 {
                for j in 0..5 {
                    flat.push(shape.at(
                        -b + (a + b) * f64::from(i) / 6.0,
                        -w + 2.0 * w * f64::from(j) / 4.0,
                    ));
                }
            }
        } else {
            for (ring, n) in [(0.0, 1), (1.0 / 3.0, 6), (2.0 / 3.0, 12), (1.0, 18)] {
                for i in 0..n {
                    let (sin, cos) = turn(i, n);
                    let r = assumed::CIRCLE * ring;
                    flat.push(shape.at(r * cos, r * sin));
                }
            }
        }
        let mut points: Vec<P> = flat
            .iter()
            .map(|p| [p[0], p[1], s.floor_or_level(*p, budget) + assumed::LYING])
            .collect();
        if let Some(w) = s.walls {
            // No aiming at floor behind a wall. Tested at chest height, so a
            // kerb or a crate's edge doesn't count as one.
            let chest = s.victim.up(0.7);
            let mut i = 0;
            points.retain(|_| {
                let p = flat[i];
                i += 1;
                // The first is the victim's own place.
                i == 1 || !hits(w, chest, [p[0], p[1], chest[2]], budget)
            });
        }
        Area { points, shape }
    }

    /// There is always a point: the victim's own place.
    fn centre(&self) -> P {
        let n = self.points.len() as f64;
        std::array::from_fn(|k| self.points.iter().map(|p| p[k]).sum::<f64>() / n)
    }
}

/// What is wrong with a camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Problem {
    /// In or right beside a wall.
    Wall,
    /// Where the victim stands or walks, or on the floor it turns to.
    InTheWay,
    /// A wall hides the victim before the kill.
    Blocked,
    /// The victim's head is out of the picture before the kill.
    OutOfFrame,
    /// Too little of the floor it turns to is in the picture or in sight.
    Floor,
}

impl Problem {
    /// Plain words, for the app and the MCP.
    pub fn text(self) -> &'static str {
        match self {
            Problem::Wall => "the camera is in or too close to a wall",
            Problem::InTheWay => {
                "the camera is too close to the victim, or on the floor it turns to after the kill"
            }
            Problem::Blocked => "a wall hides the victim before the kill",
            Problem::OutOfFrame => "the victim's head is out of the picture before the kill",
            Problem::Floor => {
                "the floor it turns to after the kill is mostly hidden or out of the picture"
            }
        }
    }
}

/// Why there is no shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoShot {
    /// Every camera had something wrong; this was the commonest.
    NoPlace(Problem),
    /// The demo has no time before or after the kill.
    NoTime,
    /// The work allowed ran out ([`REQUEST_WORK`]).
    TooMuch,
}

/// A placed camera.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub camera: Framing,
    pub keys: Vec<CameraKey>,
    /// Empty from [`find`].
    pub problems: Vec<Problem>,
    /// Another player or a smoke may be in the way.
    pub obstructed: bool,
    /// `false` without the map's geometry.
    pub walls_checked: bool,
    /// The hold is shorter than asked: the body is gone or the round over.
    pub cut_short: bool,
    /// There was a shot line, and the camera looks along it rather than
    /// across.
    pub along: bool,
    /// The camera hangs over a drop: no floor was found close under it, so
    /// its height counts from the floor under the victim.
    pub off_floor: bool,
}

impl Shot {
    /// Turn `path` into this shot.
    pub fn put_into(&self, path: &mut CameraPath, kill: i32, victim: u16) {
        path.set_impact(
            Impact {
                kill,
                victim,
                camera: self.camera,
            },
            &self.keys,
        );
    }
}

/// The best camera for `wish`: numbers given are kept, the others are
/// searched. A view across the shot first, along it only when none of those
/// works.
pub fn find(s: &Scene, wish: &Wish, budget: &mut Budget) -> Result<Shot, NoShot> {
    let area = Area::of(s, budget);
    let mut counts: Vec<(Problem, usize)> = Vec::new();
    let across: &[f64] = if s.shot_line().is_some() {
        &[90.0, 65.0, 115.0, 45.0, 135.0]
    } else {
        // No shot to stand beside: all the way round.
        &[0.0, 30.0, 60.0, 90.0, 120.0, 150.0, 180.0]
    };
    // Along the shot, from the killer's side first.
    let stages: [(&[f64], &[f64]); 3] = [
        (across, &[120.0, 96.0, 72.0, 56.0]),
        (&[160.0], &[120.0, 96.0, 72.0]),
        (&[20.0], &[120.0, 96.0, 72.0]),
    ];
    let given = wish.angle.map(|a| [a]);
    let stages = match &given {
        Some(a) => vec![(a.as_slice(), stages[0].1)],
        None => stages.to_vec(),
    };
    for (angles, distances) in stages {
        let mut best: Option<(Rank, Shot)> = None;
        for camera in candidates(wish, angles, distances) {
            let (shot, rank) = judge(s, &area, camera, true, budget)?;
            if budget.stopped().is_some() {
                return Err(NoShot::TooMuch);
            }
            if let Some(p) = shot.problems.first() {
                match counts.iter_mut().find(|c| c.0 == *p) {
                    Some(c) => c.1 += 1,
                    None => counts.push((*p, 1)),
                }
            } else if best.as_ref().is_none_or(|(b, _)| rank.beats(b)) {
                best = Some((rank, shot));
            }
        }
        if let Some((_, shot)) = best {
            return Ok(shot);
        }
    }
    // The first of equals, so the reason is always the same one.
    let mut most = (Problem::Wall, 0);
    for c in counts {
        if c.1 > most.1 {
            most = c;
        }
    }
    Err(NoShot::NoPlace(most.0))
}

/// The camera at exactly `camera`, with everything wrong with it in
/// [`Shot::problems`]. For changing a shot that exists.
pub fn place(s: &Scene, camera: Framing, budget: &mut Budget) -> Result<Shot, NoShot> {
    let area = Area::of(s, budget);
    let (shot, _) = judge(s, &area, camera, false, budget)?;
    if budget.stopped().is_some() {
        return Err(NoShot::TooMuch);
    }
    Ok(shot)
}

fn candidates(wish: &Wish, angles: &[f64], distances: &[f64]) -> Vec<Framing> {
    let or = |given: Option<f64>, list: &[f64]| given.map_or_else(|| list.to_vec(), |v| vec![v]);
    let sides = wish.side.map_or(vec![Side::Left, Side::Right], |s| vec![s]);
    let mut out = Vec::new();
    for &distance in &or(wish.distance, distances) {
        for &angle in angles {
            for &height in &or(wish.height, &[24.0, 40.0]) {
                for &side in &sides {
                    out.push(Framing {
                        side,
                        angle,
                        distance,
                        height,
                        fov: wish
                            .fov
                            .unwrap_or(if distance > 84.0 { 75.0 } else { 90.0 }),
                        before: wish.before.unwrap_or(BEFORE_SECONDS),
                        after: wish.after.unwrap_or(AFTER_SECONDS),
                    });
                }
            }
        }
    }
    out
}

/// How good a camera without problems is.
#[derive(Clone, Copy, Debug)]
struct Rank {
    obstructed: bool,
    distance: f64,
    off_side: f64,
    height: f64,
    free: f32,
}

impl Rank {
    fn beats(&self, o: &Rank) -> bool {
        self.obstructed
            .cmp(&o.obstructed)
            .then(o.distance.total_cmp(&self.distance))
            .then(self.off_side.total_cmp(&o.off_side))
            .then(self.height.total_cmp(&o.height))
            .then(o.free.total_cmp(&self.free))
            .is_lt()
    }
}

/// Build the camera and look for problems; `first_only` stops at the first.
fn judge(
    s: &Scene,
    area: &Area,
    camera: Framing,
    first_only: bool,
    budget: &mut Budget,
) -> Result<(Shot, Rank), NoShot> {
    let (start, end) = s.ticks(&camera).ok_or(NoShot::NoTime)?;
    let d = s.axis();
    let l = left_of(d);
    let side = match camera.side {
        Side::Left => 1.0,
        Side::Right => -1.0,
    };
    let (sin, cos) = camera.angle.to_radians().sin_cos();
    let feet = s.victim.feet;
    let mut pos = [
        feet[0] + camera.distance * (cos * d[0] + side * sin * l[0]),
        feet[1] + camera.distance * (cos * d[1] + side * sin * l[1]),
        feet[2],
    ];
    // The victim may be in the air or stand on someone, so the camera's
    // floor is looked for around the floor under them. Without one there (a
    // ledge, or no geometry) the camera is level with theirs.
    let under = s.floor(feet, feet[2], s.depth(), budget).unwrap_or(feet[2]);
    let floor = s.floor(pos, under, FLOOR_DOWN, budget);
    pos[2] = floor.unwrap_or(under) + camera.height;

    let keys = keys(s, area, &camera, pos, start, end);
    let mut shot = Shot {
        camera,
        keys,
        problems: Vec::new(),
        obstructed: false,
        walls_checked: s.walls.is_some(),
        cut_short: f64::from(end - s.kill) + 0.5 < s.rate.ticks_in(camera.after),
        along: s.shot_line().is_some() && camera.is_along(),
        off_floor: s.walls.is_some() && floor.is_none(),
    };
    let clear = wall::clearance(camera.fov, s.aspect);
    let mut rank = Rank {
        obstructed: false,
        distance: camera.distance,
        off_side: (camera.angle - 90.0).abs(),
        height: camera.height,
        free: FREE,
    };
    let mut path = CameraPath::new("");
    shot.put_into(&mut path, s.kill, 0);
    // The poses the path really has, not the ones the keys were meant to
    // give.
    let ev = path.evaluator(s.rate).ok_or(NoShot::NoTime)?;
    let shown: Vec<(Stand, CamPose)> = s
        .lead_up
        .iter()
        .chain([&s.victim])
        .filter(|b| b.tick >= f64::from(start))
        .filter_map(|b| Some((*b, ev.eval_tick(Tick::new(b.tick))?)))
        .collect();

    // Cheap tests first.
    let mut problems = Vec::new();
    let in_the_way = area.shape.distance(pos) < clear
        || shown.iter().any(|(b, _)| {
            let level = pos[2] > b.feet[2] - clear && pos[2] < b.feet[2] + b.eye + 8.0 + clear;
            level && flat(b.feet, pos) < HALF_PLAYER + clear
        });
    type Test<'a> = (Problem, &'a mut dyn FnMut(&mut Budget) -> bool);
    let tests: [Test; 5] = [
        (Problem::InTheWay, &mut |_| in_the_way),
        (Problem::OutOfFrame, &mut |_| {
            shown
                .iter()
                .any(|(b, c)| !inside(c.project(b.up(1.0), s.aspect)))
        }),
        (Problem::Wall, &mut |budget| {
            let Some(w) = s.walls else { return false };
            let near = w.nearest_within(f32s(pos), FREE, SOLID, budget);
            rank.free = near.map_or(FREE, |n| n.dist);
            rank.free < clear as f32 + MARGIN || wall::inside_solid_within(w, f32s(pos), budget)
        }),
        (Problem::Blocked, &mut |budget| {
            let Some(w) = s.walls else { return false };
            shown.iter().any(|(b, c)| {
                [1.0, 0.7, 0.3]
                    .iter()
                    .any(|h| hits(w, c.pos, b.up(*h), budget))
            })
        }),
        (Problem::Floor, &mut |budget| {
            let Some(c) = ev.eval_tick(Tick::from_int(end)) else {
                return true;
            };
            measure(&c, &area.points, s.walls, s.aspect, budget)
                .is_some_and(|m| m.in_frame < IN_FRAME || m.blocked.is_some_and(|b| b > BLOCKED))
        }),
    ];
    for (problem, test) in tests {
        if test(budget) {
            problems.push(problem);
            if first_only {
                break;
            }
        }
    }
    shot.problems = problems;
    let chest = s.victim.up(0.7);
    shot.obstructed = s
        .others
        .iter()
        .any(|o| passes(pos, chest, [o[0], o[1], o[2] + 40.0], 32.0))
        || s.smokes.iter().any(|(c, r)| passes(pos, chest, *c, *r));
    rank.obstructed = shot.obstructed;
    Ok((shot, rank))
}

/// The aim follows the victim to the kill and then turns to the floor just
/// behind them ([`Area`]).
fn keys(s: &Scene, area: &Area, f: &Framing, pos: P, start: i32, end: i32) -> Vec<CameraKey> {
    let settle = s.kill + s.rate.ticks_in(assumed::SETTLE_SECONDS).round() as i32;
    let from = s
        .lead_up
        .iter()
        .find(|b| b.tick >= f64::from(start))
        .unwrap_or(&s.victim);
    let body = |b: &Stand| b.up(0.6);
    let c = area.centre();
    // A little above a lying body.
    let after = [c[0], c[1], c[2] + 8.0];
    let mut keys = vec![(start, body(from)), (s.kill, body(&s.victim))];
    if settle < end {
        keys.push((settle, after));
    }
    keys.push((end, after));
    keys.into_iter()
        .map(|(tick, at)| CameraKey::from_euler(Tick::from_int(tick), pos, look(pos, at), f.fov))
        .collect()
}

/// What a pose shows of some points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measured {
    /// Share of the points in the picture, 0 to 1.
    pub in_frame: f64,
    /// How much of the picture's width a body lying across it would take at
    /// the points' distance. 0 when all of them are behind the camera.
    pub width: f64,
    /// Share of the points behind a wall, 0 to 1. `None` without the map's
    /// geometry.
    pub blocked: Option<f64>,
}

impl Measured {
    pub fn is_large_enough(&self) -> bool {
        self.width >= assumed::LARGE_ENOUGH
    }
}

/// What `c` shows of `points`, such as a captured body's. `None` without
/// points.
pub fn measure(
    c: &CamPose,
    points: &[P],
    walls: Option<&Bvh>,
    aspect: f64,
    budget: &mut Budget,
) -> Option<Measured> {
    if points.is_empty() {
        return None;
    }
    let n = points.len() as f64;
    let seen = points
        .iter()
        .filter(|p| inside(c.project(**p, aspect)))
        .count();
    let ahead: Vec<f64> = points
        .iter()
        .map(|p| c.local(*p)[0])
        .filter(|d| *d >= 1.0)
        .collect();
    let th = (crate::coords::source_fov_to_vertical(c.fov) / 2.0).tan() * aspect;
    let width = if ahead.is_empty() {
        0.0
    } else {
        let depth = ahead.iter().sum::<f64>() / ahead.len() as f64;
        BODY_LENGTH / (2.0 * depth * th)
    };
    Some(Measured {
        in_frame: seen as f64 / n,
        width,
        blocked: walls.map(|w| {
            points
                .iter()
                .filter(|p| hits(w, c.pos, **p, budget))
                .count() as f64
                / n
        }),
    })
}

fn turn(i: u32, n: u32) -> (f64, f64) {
    (std::f64::consts::TAU * f64::from(i) / f64::from(n)).sin_cos()
}

fn inside(p: Option<[f64; 2]>) -> bool {
    p.is_some_and(|[x, y]| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))
}

/// Whether a wall (not glass) is between `a` and `b`.
fn hits(w: &Bvh, a: P, b: P, budget: &mut Budget) -> bool {
    w.first_hit_within(f32s(a), f32s(b), WALL, budget).is_some()
}

/// Whether the line `a`..`b` comes within `r` of `c`.
pub fn passes(a: P, b: P, c: P, r: f64) -> bool {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let e = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let t = (dot(e, d) / dot(d, d).max(1e-9)).clamp(0.0, 1.0);
    len(std::array::from_fn(|k| e[k] - d[k] * t)) < r
}

fn look(from: P, at: P) -> QEulerAngles {
    let d = [at[0] - from[0], at[1] - from[1], at[2] - from[2]];
    QEulerAngles {
        pitch: (-d[2]).atan2(d[0].hypot(d[1])).to_degrees(),
        yaw: d[1].atan2(d[0]).to_degrees(),
        roll: 0.0,
    }
}

fn f32s(p: P) -> V3 {
    p.map(|v| v as f32)
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn len(a: P) -> f64 {
    dot(a, a).sqrt()
}

fn flat(a: P, b: P) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// `a` made one long; `None` when it has no direction to speak of.
fn unit(a: P) -> Option<P> {
    let n = len(a);
    (n.is_finite() && n > 1.0).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

/// Horizontal left of a horizontal direction.
fn left_of(d: P) -> P {
    [-d[1], d[0], 0.0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::Tri;
    use crate::interp::QuatInterp;

    const ASPECT: f64 = 16.0 / 9.0;

    /// A closed box as triangles.
    fn boxy(lo: [f32; 3], hi: [f32; 3]) -> Vec<Tri> {
        let c = |i: usize| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        };
        [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ]
        .iter()
        .flat_map(|q| [[c(q[0]), c(q[1]), c(q[2])], [c(q[0]), c(q[2]), c(q[3])]])
        .collect()
    }

    fn world(boxes: &[([f32; 3], [f32; 3])]) -> Bvh {
        let tris: Vec<Tri> = boxes.iter().flat_map(|(a, b)| boxy(*a, *b)).collect();
        let kinds = vec![WALL; tris.len()];
        Bvh::build(tris, kinds)
    }

    const FLOOR: ([f32; 3], [f32; 3]) = ([-2000.0, -2000.0, -32.0], [2000.0, 2000.0, 0.0]);

    /// Someone standing still at the origin, shot along +x from 500 away.
    fn scene(walls: Option<&Bvh>) -> Scene<'_> {
        let stand = |tick| Stand {
            tick,
            feet: [0.0; 3],
            eye: 64.0,
        };
        Scene {
            kill: 1000,
            rate: TickRate::CS2_DEMO,
            first: 0,
            last: 10_000,
            victim: stand(999.0),
            lead_up: (0..8).map(|i| stand(968.0 + f64::from(i) * 4.0)).collect(),
            velocity: [0.0; 3],
            airborne: false,
            facing: 180.0,
            killer: Some([-500.0, 0.0, 64.0]),
            others: vec![],
            smokes: vec![],
            walls,
            aspect: ASPECT,
        }
    }

    fn best(s: &Scene) -> Result<Shot, NoShot> {
        find(s, &Wish::default(), &mut Budget::new(REQUEST_WORK, None))
    }

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 0.01, "{a} is not {b}");
    }

    #[test]
    fn open_ground_gets_a_low_camera_side_on() {
        let w = world(&[FLOOR]);
        for walls in [None, Some(&w)] {
            let shot = best(&scene(walls)).unwrap();
            assert_eq!(shot.camera.angle, 90.0);
            assert_eq!(shot.camera.distance, 120.0);
            assert_eq!(shot.camera.height, 24.0);
            assert_eq!(shot.camera.fov, 75.0);
            assert_eq!(shot.walls_checked, walls.is_some());
            assert!(!shot.camera.is_along() && !shot.cut_short && !shot.obstructed);
            let ticks: Vec<i32> = shot.keys.iter().map(|k| k.tick.round()).collect();
            assert_eq!(ticks, [968, 1000, 1038, 1112]);
            for k in &shot.keys {
                near(k.pos[0], 0.0);
                near(k.pos[1].abs(), 120.0);
                near(k.pos[2], 24.0);
            }
        }
    }

    #[test]
    fn left_and_right_and_the_angle_are_seen_from_the_killer() {
        let s = scene(None);
        let at = |side, angle| {
            let wish = Wish {
                side: Some(side),
                angle: Some(angle),
                ..Wish::default()
            };
            find(&s, &wish, &mut Budget::unlimited()).unwrap().keys[0].pos
        };
        // The killer looks along +x, so +y is on their left.
        assert!(at(Side::Left, 90.0)[1] > 100.0);
        assert!(at(Side::Right, 90.0)[1] < -100.0);
        // Below 90 further along the shot, above it nearer the killer.
        assert!(at(Side::Left, 45.0)[0] > 50.0);
        assert!(at(Side::Left, 135.0)[0] < -50.0);
    }

    #[test]
    fn a_wall_on_one_side_sends_the_camera_to_the_other() {
        // The wall is on the left (+y), 50 away.
        let w = world(&[FLOOR, ([-500.0, 50.0, 0.0], [500.0, 60.0, 200.0])]);
        let shot = best(&scene(Some(&w))).unwrap();
        assert_eq!(shot.camera.side, Side::Right);
        assert_eq!(shot.camera.distance, 120.0);
        let w = world(&[FLOOR, ([-500.0, -60.0, 0.0], [500.0, -50.0, 200.0])]);
        assert_eq!(best(&scene(Some(&w))).unwrap().camera.side, Side::Left);
    }

    #[test]
    fn less_room_brings_the_camera_closer_with_a_wider_view() {
        let w = world(&[
            FLOOR,
            ([-500.0, 95.0, 0.0], [500.0, 105.0, 200.0]),
            ([-500.0, -105.0, 0.0], [500.0, -95.0, 200.0]),
        ]);
        let shot = best(&scene(Some(&w))).unwrap();
        assert!(!shot.camera.is_along());
        let y = shot.keys[0].pos[1].abs();
        assert!(y < 95.0 - 10.0, "{y}");
    }

    #[test]
    fn a_corridor_gets_a_view_along_it() {
        let w = world(&[
            FLOOR,
            ([-900.0, 50.0, 0.0], [900.0, 60.0, 200.0]),
            ([-900.0, -60.0, 0.0], [900.0, -50.0, 200.0]),
        ]);
        let shot = best(&scene(Some(&w))).unwrap();
        assert!(shot.camera.is_along(), "{:?}", shot.camera);
        // From the killer's side.
        assert!(shot.keys[0].pos[0] < 0.0);
    }

    #[test]
    fn a_closet_has_no_good_place() {
        let w = world(&[
            FLOOR,
            ([-300.0, 40.0, 0.0], [300.0, 50.0, 200.0]),
            ([-300.0, -50.0, 0.0], [300.0, -40.0, 200.0]),
            ([40.0, -40.0, 0.0], [50.0, 40.0, 200.0]),
            ([-50.0, -40.0, 0.0], [-40.0, 40.0, 200.0]),
        ]);
        let Err(NoShot::NoPlace(_)) = best(&scene(Some(&w))) else {
            panic!("found a place in a closet");
        };
    }

    #[test]
    fn the_height_counts_from_the_floor_under_the_camera() {
        // Left and right of the victim the floor is 30 lower.
        let w = world(&[
            ([-2000.0, -60.0, -32.0], [2000.0, 60.0, 0.0]),
            ([-2000.0, -2000.0, -90.0], [2000.0, 2000.0, -30.0]),
        ]);
        let wish = Wish {
            angle: Some(90.0),
            height: Some(40.0),
            ..Wish::default()
        };
        let shot = find(&scene(Some(&w)), &wish, &mut Budget::unlimited()).unwrap();
        near(shot.keys[0].pos[2], 10.0);
    }

    #[test]
    fn the_camera_stays_low_under_someone_off_the_floor() {
        let w = world(&[FLOOR]);
        // On a teammate's head, and in a jump off something high.
        for (up, airborne) in [(72.0, false), (150.0, true)] {
            let mut s = scene(Some(&w));
            s.airborne = airborne;
            s.victim.feet[2] = up;
            for b in &mut s.lead_up {
                b.feet[2] = up;
            }
            let wish = Wish {
                angle: Some(90.0),
                height: Some(40.0),
                ..Wish::default()
            };
            let camera = find(&s, &wish, &mut Budget::unlimited()).map(|f| f.keys[0].pos[2]);
            near(camera.unwrap(), 40.0);
        }
    }

    #[test]
    fn a_camera_over_a_drop_says_so() {
        // The victim stands on a box 100 high.
        let w = world(&[FLOOR, ([-30.0, -30.0, 0.0], [30.0, 30.0, 100.0])]);
        let flat = world(&[FLOOR]);
        let wish = Wish {
            angle: Some(90.0),
            height: Some(24.0),
            ..Wish::default()
        };
        let shot = find(&scene(Some(&flat)), &wish, &mut Budget::unlimited()).unwrap();
        assert!(!shot.off_floor);
        let mut s = scene(Some(&w));
        s.victim.feet[2] = 100.0;
        for b in &mut s.lead_up {
            b.feet[2] = 100.0;
        }
        let shot = find(&s, &wish, &mut Budget::unlimited()).unwrap();
        near(shot.keys[0].pos[2], 124.0);
        assert!(shot.off_floor);
    }

    #[test]
    fn only_a_shot_line_can_be_looked_along() {
        let mut s = scene(None);
        let look = |s: &Scene, angle| {
            let wish = Wish {
                angle: Some(angle),
                ..Wish::default()
            };
            find(s, &wish, &mut Budget::unlimited()).unwrap().along
        };
        assert!(look(&s, 160.0) && !look(&s, 90.0));
        s.killer = None;
        assert!(!look(&s, 160.0));
    }

    #[test]
    fn a_kill_without_a_shot_line_still_gets_a_camera() {
        let w = world(&[FLOOR]);
        let mut s = scene(Some(&w));
        s.killer = None;
        assert!(best(&s).is_ok());
        // The killer straight above gives no direction either.
        s.killer = Some([0.0, 0.0, 300.0]);
        assert!(s.shot_line().is_none());
        assert!(best(&s).is_ok());
    }

    #[test]
    fn someone_in_the_way_moves_the_camera() {
        let mut s = scene(None);
        s.others = vec![[0.0, 60.0, 0.0]];
        let shot = best(&s).unwrap();
        assert_eq!((shot.camera.side, shot.obstructed), (Side::Right, false));
        // In the way everywhere: still a shot, and it says so.
        s.others.clear();
        s.smokes = vec![([0.0; 3], 140.0)];
        assert!(best(&s).unwrap().obstructed);
    }

    #[test]
    fn given_numbers_are_kept_and_the_rest_is_searched() {
        let w = world(&[FLOOR, ([-500.0, 50.0, 0.0], [500.0, 60.0, 200.0])]);
        let s = scene(Some(&w));
        let wish = Wish {
            distance: Some(100.0),
            fov: Some(80.0),
            after: Some(1.0),
            ..Wish::default()
        };
        let c = find(&s, &wish, &mut Budget::unlimited()).unwrap().camera;
        assert_eq!((c.distance, c.fov, c.after), (100.0, 80.0, 1.0));
        assert_eq!(c.side, Side::Right);
        // On the wall's side there is none.
        let wish = Wish {
            side: Some(Side::Left),
            angle: Some(90.0),
            ..wish
        };
        assert!(find(&s, &wish, &mut Budget::unlimited()).is_err());
    }

    #[test]
    fn changing_a_shot_uses_the_numbers_and_says_what_is_wrong() {
        let w = world(&[FLOOR, ([-500.0, 50.0, 0.0], [500.0, 60.0, 200.0])]);
        let s = scene(Some(&w));
        let good = best(&s).unwrap();
        let again = place(&s, good.camera, &mut Budget::unlimited()).unwrap();
        assert_eq!(again, good);
        let flipped = Framing {
            side: good.camera.side.other(),
            ..good.camera
        };
        let shot = place(&s, flipped, &mut Budget::unlimited()).unwrap();
        assert_eq!(shot.camera, flipped);
        assert!(shot.problems.contains(&Problem::Blocked), "{shot:?}");
        // Right on the victim.
        let close = Framing {
            distance: 40.0,
            angle: 0.0,
            ..good.camera
        };
        let shot = place(&s, close, &mut Budget::unlimited()).unwrap();
        assert!(shot.problems.contains(&Problem::InTheWay));
    }

    #[test]
    fn the_hold_ends_with_the_round() {
        let mut s = scene(None);
        s.last = 1020;
        let shot = best(&s).unwrap();
        assert!(shot.cut_short);
        assert_eq!(shot.keys.last().unwrap().tick.round(), 1020);
        assert_eq!(shot.keys.len(), 3);
        let mut p = CameraPath::new("a");
        shot.put_into(&mut p, 1000, 3);
        assert_eq!(p.rotation_interp, QuatInterp::SLinear);
        assert!(p.can_eval());
        // Nothing after the kill, or nothing before it.
        s.last = 1000;
        assert_eq!(best(&s), Err(NoShot::NoTime));
        (s.first, s.last) = (1000, 2000);
        assert_eq!(best(&s), Err(NoShot::NoTime));
    }

    #[test]
    fn the_work_is_bounded_and_the_result_repeats() {
        let w = world(&[FLOOR, ([-500.0, 50.0, 0.0], [500.0, 60.0, 200.0])]);
        let s = scene(Some(&w));
        assert_eq!(best(&s), best(&s));
        for limit in [0, 1, 50, 500] {
            let mut b = Budget::new(limit, None);
            assert_eq!(find(&s, &Wish::default(), &mut b), Err(NoShot::TooMuch));
            // A spent budget stays spent for the next shot of a request.
            assert_eq!(
                place(&s, best(&s).unwrap().camera, &mut b),
                Err(NoShot::TooMuch)
            );
        }
    }

    #[test]
    fn the_wall_check_calls_the_fixed_camera_clear() {
        let w = world(&[FLOOR, ([-500.0, 50.0, 0.0], [500.0, 60.0, 200.0])]);
        let mut s = scene(Some(&w));
        for last in [10_000, 1020] {
            s.last = last;
            let mut p = CameraPath::new("a");
            best(&s).unwrap().put_into(&mut p, 1000, 3);
            let (a, b) = p.tick_range().unwrap();
            let r = wall::check(&w, &p.evaluator(s.rate).unwrap(), a, b, ASPECT);
            assert!(r.is_clear(), "{r:?}");
        }
    }

    #[test]
    fn numbers_out_of_range_are_named() {
        assert_eq!(Wish::default().check(), Ok(()));
        let bad = |w: Wish| w.check().unwrap_err().field;
        let w = Wish::default();
        assert_eq!(
            bad(Wish {
                angle: Some(181.0),
                ..w
            }),
            "angle"
        );
        assert_eq!(
            bad(Wish {
                distance: Some(5.0),
                ..w
            }),
            "distance"
        );
        assert_eq!(
            bad(Wish {
                height: Some(-1.0),
                ..w
            }),
            "height"
        );
        assert_eq!(
            bad(Wish {
                fov: Some(f64::NAN),
                ..w
            }),
            "fov"
        );
        assert_eq!(
            bad(Wish {
                before: Some(0.0),
                ..w
            }),
            "before"
        );
        assert_eq!(
            bad(Wish {
                after: Some(f64::INFINITY),
                ..w
            }),
            "after"
        );
    }

    #[test]
    fn every_searched_camera_is_within_the_ranges() {
        for c in candidates(&Wish::default(), &[90.0, 20.0, 160.0], &[120.0, 56.0]) {
            let w = Wish {
                side: Some(c.side),
                angle: Some(c.angle),
                distance: Some(c.distance),
                height: Some(c.height),
                fov: Some(c.fov),
                before: Some(c.before),
                after: Some(c.after),
            };
            assert_eq!(w.check(), Ok(()));
            assert_eq!(w.over(c), c);
        }
    }

    #[test]
    fn the_camera_looks_down_a_ledge_but_not_into_a_gap() {
        let far = world(&[([9000.0, 0.0, 0.0], [9010.0, 10.0, 10.0])]);
        // Floor under the victim only, then nothing within reach.
        let edge = world(&[([-20.0, -20.0, -10.0], [20.0, 20.0, 0.0])]);
        for (w, speed, z) in [(&far, 0.0, 0.0), (&edge, 0.0, 0.0), (&edge, 250.0, -128.0)] {
            let mut s = scene(Some(w));
            s.velocity = [0.0, speed, 0.0];
            let area = Area::of(&s, &mut Budget::unlimited());
            // Rays are f32, so a height is only as good as that.
            let level = |a: f64, b: f64| (a - b).abs() < 1e-3;
            let slid = speed * assumed::CARRY_SECONDS;
            let near = |p: &&P| (p[1] - slid).abs() < 1.0 && p[0].abs() < 24.5;
            let under: Vec<_> = area.points.iter().filter(near).collect();
            assert!(!under.is_empty());
            assert!(
                under.iter().any(|p| level(p[2], z + assumed::LYING)),
                "{under:?}"
            );
        }
    }

    #[test]
    fn the_floor_it_turns_to_stops_at_walls_and_drops_over_ledges() {
        let open = Area::of(&scene(None), &mut Budget::unlimited());
        assert_eq!(open.points.len(), 36);
        // A wall 60 along the shot, and a 50 deep step on the right.
        let w = world(&[
            ([-2000.0, -30.0, -32.0], [2000.0, 2000.0, 0.0]),
            ([-2000.0, -2000.0, -90.0], [2000.0, 2000.0, -50.0]),
            ([60.0, -500.0, -50.0], [70.0, 500.0, 200.0]),
        ]);
        let a = Area::of(&scene(Some(&w)), &mut Budget::unlimited());
        assert!(a.points.len() < open.points.len());
        assert!(a.points.iter().all(|p| p[0] < 60.0));
        for p in &a.points {
            let floor = if p[1] < -30.0 { -50.0 } else { 0.0 };
            near(p[2], floor + assumed::LYING);
        }
        let mut s = scene(None);
        s.killer = None;
        let c = Area::of(&s, &mut Budget::unlimited());
        assert_eq!(c.points.len(), 38);
        assert!(
            c.points
                .iter()
                .all(|p| flat(*p, [0.0; 3]) < assumed::CIRCLE + 0.01)
        );
    }

    #[test]
    fn the_camera_turns_to_the_floor_behind_a_running_victim() {
        let mut s = scene(None);
        s.velocity = [0.0, 200.0, 0.0];
        let c = Area::of(&s, &mut Budget::unlimited()).centre();
        // The victim's own place is one of the 36 points.
        near(c[0], 36.0 * 35.0 / 36.0);
        near(c[1], 30.0 * 35.0 / 36.0);
        let shot = best(&s).unwrap();
        let end = shot.keys.last().unwrap();
        let yaw = (c[1] - end.pos[1]).atan2(c[0] - end.pos[0]).to_degrees();
        near(end.rot.to_euler().yaw, yaw);
    }

    #[test]
    fn what_a_pose_shows_is_measured() {
        let cam = |x: f64| CamPose {
            pos: [x, 0.0, 20.0],
            rot: crate::Quaternion::from_euler(QEulerAngles::new(0.0, 0.0, 0.0)),
            fov: 90.0,
        };
        let pts = [[0.0, 0.0, 8.0], [0.0, 30.0, 8.0]];
        let mut b = Budget::unlimited();
        let m = measure(&cam(-100.0), &pts, None, ASPECT, &mut b).unwrap();
        assert_eq!((m.in_frame, m.blocked), (1.0, None));
        // 4:3 90 degrees is 200 wide at 100 away, 16:9 a third more.
        near(m.width, 64.0 / (200.0 * 4.0 / 3.0));
        assert!(m.is_large_enough());
        assert!(
            !measure(&cam(-300.0), &pts, None, ASPECT, &mut b)
                .unwrap()
                .is_large_enough()
        );
        // Behind the camera.
        let m = measure(&cam(100.0), &pts, None, ASPECT, &mut b).unwrap();
        assert_eq!((m.in_frame, m.width), (0.0, 0.0));
        // A wall in front of one of the two.
        let w = world(&[([-60.0, 5.0, 0.0], [-50.0, 100.0, 100.0])]);
        let m = measure(&cam(-100.0), &pts, Some(&w), ASPECT, &mut b).unwrap();
        assert_eq!(m.blocked, Some(0.5));
        assert!(measure(&cam(0.0), &[], None, ASPECT, &mut b).is_none());
    }

    #[test]
    fn a_path_keeps_its_impact_until_a_key_changes() {
        let shot = best(&scene(None)).unwrap();
        let mut p = CameraPath::new("a");
        p.id = 7;
        p.left_out = true;
        shot.put_into(&mut p, 1000, 3);
        assert_eq!((p.id, p.left_out, p.roam), (7, true, true));
        let i = *p.impact().unwrap();
        assert_eq!((i.kill, i.victim, i.camera), (1000, 3, shot.camera));
        p.normalize();
        assert!(p.impact().is_some());
        let text = serde_json::to_string(&p).unwrap();
        // JSON rounds a number's last digit, so the keys are compared by tick.
        let back: CameraPath = serde_json::from_str(&text).unwrap();
        assert_eq!((back.id, back.left_out, back.roam), (7, true, true));
        assert_eq!(
            (back.impact().unwrap().kill, back.keys().len()),
            (1000, p.keys().len())
        );
        for (a, b) in back.keys().iter().zip(p.keys()) {
            assert_eq!(a.tick, b.tick);
        }

        let key = p.keys()[1];
        let changes: [fn(&mut CameraPath, CameraKey); 3] = [
            |p, k| {
                p.insert(k);
            },
            |p, k| {
                p.replace(1, k);
            },
            |p, _| {
                p.remove(1);
            },
        ];
        for change in changes {
            let mut q = p.clone();
            change(&mut q, key);
            assert!(q.impact().is_none() && q.roam);
        }
        // A replace that is refused changes nothing.
        let mut q = p.clone();
        assert_eq!(q.replace(0, key), None);
        assert_eq!(q, p);
    }

    #[test]
    fn an_ordinary_path_is_saved_as_before() {
        let mut p = CameraPath::new("a");
        p.insert(CameraKey::from_euler(
            Tick::from_int(1),
            [0.0; 3],
            QEulerAngles::default(),
            90.0,
        ));
        let text = serde_json::to_string(&p).unwrap();
        assert!(!text.contains("impact") && !text.contains("roam"), "{text}");
        assert_eq!(serde_json::from_str::<CameraPath>(&text).unwrap(), p);
    }
}
