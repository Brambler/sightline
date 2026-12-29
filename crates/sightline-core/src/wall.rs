//! The wall check (research §26): does a camera path go through a wall, glass
//! or so close to one that the near plane cuts the picture?
//!
//! The geometry is Source space, f32, in a [`Bvh`] whose triangles carry
//! [`WALL`] or [`GLASS`]. The app builds it from CS2's `world_physics`
//! collision, or, failing that, the drawn map (`sightline-app::collision`);
//! this module only asks questions of it.
//!
//! # What the check does
//!
//! The path is sampled at its first and last key's exact ticks (keys may sit
//! at fractional ticks) and every whole tick between, with the same
//! [`PathEvaluator`] the preview and the campath export use. Per sample:
//!
//! 1. **Tunnelling.** Does the curve from the previous sample to this one go
//!    through a wall (or glass) triangle? It is *proven* either way, not
//!    sampled: the curve stays within [`PathEvaluator::chord_deviation`]
//!    `dev` of its chord, so it can only meet a triangle's plane where the
//!    chord is within `dev` of it, and only inside the triangle if that part
//!    of the chord is within `dev` of the inside (`touch`). A piece where
//!    neither "clear" nor "crossed" follows is halved, until decided, below
//!    the numbers' resolution, or out of [`MAX_PROOF_SPLITS`] halvings per
//!    step. The proof is in f64 against the f32 triangle corners, with a
//!    rounding slack that scales with the coordinates' size (`err_at`), so a
//!    crossing far from the origin is not lost to f32 rounding and a camera
//!    a hair beside a wall is not pushed through it. A curve's chord
//!    crossing a surface is not taken as the curve crossing it.
//!    The whole check spends at most [`MAX_CHECK_WORK`] units of work.
//!    Anything not decided makes the report `inconclusive` with its
//!    [`Cause`]: never clear, no fix accepted. A non-finite key or a hole in
//!    the curve is [`Cause::Invalid`] before any geometry is looked at.
//! 2. **Clearance.** Is the eye closer to a surface than [`clearance`]? That
//!    is the radius of a sphere that reaches the corners of the near plane:
//!    `NEAR_PLANE * sqrt(1 + tan²(h/2) + tan²(v/2))`, from the key's FOV
//!    and the render aspect (11.9 u at FOV 90 and 16:9). A surface inside it
//!    is cut by the near plane somewhere on screen.
//! 3. **Start inside.** Is the first eye inside a solid ([`inside_solid`])?
//!
//! Crossings within [`MERGE_TICKS`] of each other join into one stretch, so a
//! thick wall (in, a few ticks inside it, out) reads as one hit.
//!
//! # Tags
//!
//! [`classify`] decides from a collision group's name and its `InteractAs`
//! tags (case-insensitive, the export's case differs between nodes):
//! `playerclip`, `npcclip`, `csgo_grenadeclip`, `sky` and `ladder` are not
//! walls; a group of only `blocksound` isn't either; `window` and
//! `passbullets` are glass the camera passes through; the rest (Default and
//! the `solid`/`blocklight`/`blocklos` groups) are walls.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::bvh::{Budget, Bvh, Stop, Tri, V3};
use crate::coords::source_fov_to_vertical;
use crate::path::PathEvaluator;
use crate::time::Tick;

/// Kind bit: a solid wall.
pub const WALL: u8 = 1;
/// Kind bit: glass or a fence (`window`, `passbullets`).
pub const GLASS: u8 = 2;
/// Both.
pub const SOLID: u8 = WALL | GLASS;

/// CS2's `fov_cs_near_z`, measured at 16:9 (research §26.3).
pub const NEAR_PLANE: f64 = 6.5;
/// Crossings this many ticks apart (a thick wall) are one stretch.
pub const MERGE_TICKS: i64 = 32;
/// The longest key span checked: 2 hours at CS2's 128 ticks a second (a demo
/// is rarely over one). Longer is reported as not checked, so the per-tick
/// work and buffers stay bounded whatever a project file says.
pub const MAX_CHECK_TICKS: i64 = 2 * 60 * 60 * 128;
/// The most parts one step between two ticks is cut into (so at most this
/// many minus one extra sphere tests); a step needing more is `inconclusive`.
const MAX_STEP_SAMPLES: usize = 256;
/// The most halvings [`prove`] spends on one step between two ticks before
/// calling it `inconclusive` (a camera skimming a surface closer than the
/// pieces can resolve).
const MAX_PROOF_SPLITS: usize = 1024;
/// The most work units one check spends: one per evaluation, and one per
/// BVH node and triangle slot every query visits ([`Budget`], which also
/// reads the cancel flag while a query runs). Past it the rest of the path is
/// not looked at and the report is inconclusive ([`Cause::Work`]). Measured
/// on a synthetic corridor (70 k to 1.1 M triangles, research §26.7), a tick
/// costs 240 to 670 units; this allows about 1,150 a tick over a two-hour
/// path at 128 ticks a second.
pub const MAX_CHECK_WORK: u64 = 1 << 30;
/// The f64 rounding slack, in epsilons of the largest coordinate in play
/// (`err_at`). The proof's plane and edge distances of points no larger than
/// `m` are each within about 16 epsilons of `m` (a cross product, a
/// difference and a dot product, all of exact f32 corners); this is twice
/// that.
const ERR_ULPS: f64 = 32.0;
/// How far an "inside a solid" ray looks, Source units.
const INSIDE_RAY: f32 = 20_000.0;

/// What a collision group is for the wall check: [`WALL`], [`GLASS`], or
/// `None` for a group that is no wall (clips, sky, ladders, sound blockers).
pub fn classify(group: &str, interact_as: &[&str]) -> Option<u8> {
    let tags: Vec<String> = interact_as.iter().map(|t| t.to_ascii_lowercase()).collect();
    let has = |name: &str| tags.iter().any(|t| t == name) || group.eq_ignore_ascii_case(name);
    if ["playerclip", "npcclip", "csgo_grenadeclip", "sky", "ladder"]
        .iter()
        .any(|t| has(t))
    {
        return None;
    }
    if !tags.is_empty() && tags.iter().all(|t| t == "blocksound") {
        return None;
    }
    if has("window") || has("passbullets") {
        Some(GLASS)
    } else {
        Some(WALL)
    }
}

/// Radius of the sphere around the eye that the near plane's corners lie on,
/// in Source units: `NEAR_PLANE * sqrt(1 + tan²(h/2) + tan²(v/2))`.
pub fn clearance(fov_deg: f64, aspect: f64) -> f64 {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let tv = (source_fov_to_vertical(fov_deg.clamp(1.0, 170.0)) / 2.0).tan();
    let th = tv * aspect;
    NEAR_PLANE * (1.0 + tv * tv + th * th).sqrt()
}

/// How bad a finding is, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hit {
    /// The path crosses (or starts inside) a wall.
    Wall,
    /// The path crosses glass or a fence.
    Glass,
    /// The path comes within [`clearance`] of a surface.
    Near,
}

/// One bad stretch of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Finding {
    pub hit: Hit,
    pub start: Tick,
    pub end: Tick,
    /// The least distance to a surface on a [`Hit::Near`] stretch, Source
    /// units; 0 for crossings.
    pub closest: f32,
}

/// Why a check is inconclusive, least serious first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    /// A step between two samples moved further than [`MAX_STEP_SAMPLES`]
    /// samples cover: its crossings are proven but its close passes only
    /// sampled.
    Jump,
    /// The camera skims a surface closer than the check can tell apart from
    /// touching it.
    Close,
    /// The check reached [`MAX_CHECK_WORK`]; the rest wasn't looked at.
    Work,
    /// A key's position, FOV or time isn't a number, the range is backwards,
    /// or the curve has no pose inside its own keys.
    Invalid,
}

/// The result for one path.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// Ticks looked at.
    pub checked: u32,
    /// The path's key span was longer than [`MAX_CHECK_TICKS`], so nothing was
    /// looked at ("Too long to check"). Never clear.
    pub too_long: bool,
    /// Part of the path couldn't be decided ([`Report::cause`] says why). What
    /// was found is real; "nothing found" is not a clean bill. Never clear,
    /// and a fix is not accepted on it.
    pub inconclusive: bool,
    /// Why it is inconclusive (the most serious reason), when it is.
    pub cause: Option<Cause>,
    /// The least distance from any sampled eye position (the ticks and the
    /// points between them) to a surface, Source units, among those within
    /// the [`clearance`]; `None` when none came that close. Crossings are not
    /// in it (see [`Report::closest_approach`]).
    pub nearest: Option<f32>,
    /// Work the check spent (BVH queries, evaluations and halvings).
    pub work: u64,
}

impl Report {
    /// Checked, and nothing found. A path that was too long to check is not
    /// clear.
    pub fn is_clear(&self) -> bool {
        !self.too_long && !self.inconclusive && self.findings.is_empty()
    }

    /// How close the path gets to a surface: 0 when it crosses one, the
    /// nearest sampled distance otherwise, infinite when it never comes
    /// within the clearance. A fix must not make this smaller.
    pub fn closest_approach(&self) -> f32 {
        if self.crosses() {
            0.0
        } else {
            self.nearest.unwrap_or(f32::INFINITY)
        }
    }

    /// Any wall or glass crossing (not just a close pass).
    pub fn crosses(&self) -> bool {
        self.findings.iter().any(|f| f.hit != Hit::Near)
    }

    /// Ticks inside [`Hit::Near`] stretches.
    pub fn near_ticks(&self) -> i64 {
        self.findings
            .iter()
            .filter(|f| f.hit == Hit::Near)
            .map(|f| (f.end.0 - f.start.0) as i64 + 1)
            .sum()
    }

    /// The first finding in time.
    pub fn first(&self) -> Option<&Finding> {
        self.findings.first()
    }

    /// The most serious finding (wall, then glass, then near; earliest).
    pub fn worst(&self) -> Option<&Finding> {
        self.findings
            .iter()
            .min_by(|a, b| a.hit.cmp(&b.hit).then(a.start.0.total_cmp(&b.start.0)))
    }
}

/// Is `p` inside a solid? Casts a ray along each of ±x, ±y, ±z and says yes
/// only if every one of the six crosses an odd number of surfaces, which a
/// point in open space or in a room (single-sided floors, walls and roof)
/// doesn't do. A solid's own wall can be open or its mesh not closed, so
/// this is a best effort for the path's first eye only.
pub fn inside_solid(bvh: &Bvh, p: V3) -> bool {
    inside_solid_within(bvh, p, &mut Budget::unlimited())
}

/// [`inside_solid`] under `budget`; `false` once it is spent or cancelled
/// (the caller reads [`Budget::stopped`]).
pub(crate) fn inside_solid_within(bvh: &Bvh, p: V3, budget: &mut Budget) -> bool {
    const DIRS: [V3; 6] = [
        [1.0, 0.0, 0.0],
        [-1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, -1.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 0.0, -1.0],
    ];
    DIRS.iter().all(|d| {
        bvh.ray_crossings_within(p, *d, INSIDE_RAY, SOLID, 0.05, budget) % 2 == 1
            && budget.stopped().is_none()
    })
}

fn to_f32(p: [f64; 3]) -> V3 {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

/// A point or vector in f64, where the proof is done.
type P = [f64; 3];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: P, b: P) -> P {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn len(a: P) -> f64 {
    dot(a, a).sqrt()
}

fn scale(a: P, s: f64) -> P {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn lerp(a: P, b: P, u: f64) -> P {
    [
        a[0] + (b[0] - a[0]) * u,
        a[1] + (b[1] - a[1]) * u,
        a[2] + (b[2] - a[2]) * u,
    ]
}

fn max_abs(a: P) -> f64 {
    a.iter().fold(0.0, |m, c| m.max(c.abs()))
}

fn finite(a: P) -> bool {
    a.iter().all(|c| c.is_finite())
}

fn tri64(t: &Tri) -> [P; 3] {
    t.map(|v| v.map(f64::from))
}

/// The rounding slack of a piece whose coordinates (and the map's) are at
/// most `m` in size: [`ERR_ULPS`] f64 epsilons of `m`. Every quantity the
/// proof compares (plane and edge distances of points no larger than `m`,
/// from triangle corners that are exact f32s) is computed to within a few
/// epsilons of `m`, so this is a fixed multiple of the worst case, at any
/// coordinate size (research §26.7).
fn err_at(m: f64) -> f64 {
    ERR_ULPS * f64::EPSILON * m.max(1.0)
}

/// What a piece of curve does to one triangle.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Touch {
    /// Proven never to touch it.
    Clear,
    /// Proven to pass through it (or to start or end on it).
    Crossed,
    /// Neither, at this size of piece.
    Unknown,
}

/// Does the curve from `pa` to `pb`, which stays within `dev` of the straight
/// chord `pa`–`pb` at the same parameter ([`PathEvaluator::chord_deviation`]),
/// touch triangle `t`? Exact up to `err` (rounding, see [`err_at`]).
///
/// Let `s(u)` be the chord's signed distance from the triangle's plane; it is
/// linear in `u`. The curve's own distance differs from it by at most `dev`,
/// so the curve can only meet the plane where `|s(u)| <= dev`: a window
/// `u0..u1` of the chord. Every point where it does is within `dev` of the
/// chord between `L(u0)` and `L(u1)`. Edge distances are linear along the
/// chord, so their ends decide:
///
/// - no window, or both ends outside one edge by more than `dev`: clear;
/// - the curve's ends on opposite sides of the plane (so it does meet it)
///   and both ends inside every edge by at least `dev`: crossed.
///
/// A point on a seam between two triangles is inside both (the `err`
/// tolerance), so a path through a seam is a crossing, not a gap.
fn touch(pa: P, pb: P, dev: f64, t: &[P; 3], err: f64) -> Touch {
    let [v0, v1, v2] = *t;
    let n = cross(sub(v1, v0), sub(v2, v0));
    let nl = len(n);
    if !(nl > 0.0 && nl.is_finite()) {
        // No area: nothing to go through.
        return Touch::Clear;
    }
    let n = scale(n, 1.0 / nl);
    // Inward unit normals of the edges, in the plane.
    let edges = [(v0, v1), (v1, v2), (v2, v0)].map(|(a, b)| {
        let e = sub(b, a);
        (a, scale(cross(n, e), 1.0 / len(e)))
    });
    let margins = |p: P| edges.map(|(a, m)| dot(m, sub(p, a)));
    let sa = dot(n, sub(pa, v0));
    let sb = dot(n, sub(pb, v0));
    // An end on the surface (the camera's eye in it): a contact. Not when
    // both ends are within `err` of the plane: a piece lying along it can't
    // be told from one just off it, so it stays undecided (and ends as
    // `Cause::Close` once it can't be halved).
    let along = sa.abs() <= err && sb.abs() <= err;
    for (s, p) in [(sa, pa), (sb, pb)] {
        if !along && s.abs() <= err && margins(p).iter().all(|&m| m >= -err) {
            return Touch::Crossed;
        }
    }
    let r = dev + err;
    let (u0, u1) = if sb == sa {
        if sa.abs() > r {
            return Touch::Clear;
        }
        (0.0, 1.0)
    } else {
        let at = |s: f64| (s - sa) / (sb - sa);
        let (a, b) = (at(-r), at(r));
        let (lo, hi) = (a.min(b).max(0.0), a.max(b).min(1.0));
        if lo > hi {
            return Touch::Clear;
        }
        (lo, hi)
    };
    let m0 = margins(lerp(pa, pb, u0));
    let m1 = margins(lerp(pa, pb, u1));
    if (0..3).any(|k| m0[k] < -r && m1[k] < -r) {
        return Touch::Clear;
    }
    let sides = (sa < -err && sb > err) || (sa > err && sb < -err);
    if sides && (0..3).all(|k| m0[k].min(m1[k]) >= dev - err) {
        return Touch::Crossed;
    }
    Touch::Unknown
}

/// What [`prove`] found for one piece of curve.
#[derive(Debug, PartialEq)]
enum Proof {
    /// The curve stays off every surface.
    Clear,
    /// The curve passes through this.
    Crossed(Hit),
    /// Neither proven before the budget, the resolution or the curve ran
    /// out.
    Unproven(Cause),
}

/// What the check needs from the world and the path, and the work it spent.
struct Ctx<'a> {
    ev: &'a PathEvaluator,
    bvh: &'a Bvh,
    /// [`Bvh::extent`], for [`err_at`].
    extent: f64,
    aspect: f64,
    work: u64,
    /// [`MAX_CHECK_WORK`] (smaller in tests).
    cap: u64,
    /// Read by every BVH query while it runs.
    cancel: &'a AtomicBool,
    /// Why a query stopped part way: the work ran out or the check was
    /// cancelled. Once set, the check stops.
    stop: Option<Stop>,
}

impl<'a> Ctx<'a> {
    /// A budget for one BVH query: what is left of the cap.
    fn budget(&self) -> Budget<'a> {
        Budget::new(self.cap.saturating_sub(self.work), Some(self.cancel))
    }

    /// Charge a query's nodes and triangles to the work, and keep why it
    /// stopped, if it did.
    fn spend(&mut self, b: &Budget) {
        self.work = self.work.saturating_add(b.spent());
        if self.stop.is_none() {
            self.stop = b.stopped();
        }
    }

    /// The pose at campath time `s` (seconds): position and clearance, or
    /// `None` when there is none or it isn't finite.
    fn eval(&mut self, s: f64) -> Option<(P, f32)> {
        self.work += 1;
        let pose = self.ev.eval_seconds(s)?;
        (finite(pose.pos) && pose.fov.is_finite())
            .then(|| (pose.pos, clearance(pose.fov, self.aspect) as f32))
    }

    /// The least distance from `p` to a surface within `r`.
    fn near(&mut self, p: P, r: f32) -> Option<f32> {
        let mut b = self.budget();
        let d = self
            .bvh
            .nearest_within(to_f32(p), r, SOLID, &mut b)
            .map(|n| n.dist);
        self.spend(&b);
        d
    }

    /// Whether `p` is inside a closed solid ([`inside_solid`]).
    fn inside(&mut self, p: P) -> bool {
        let mut b = self.budget();
        let inside = inside_solid_within(self.bvh, to_f32(p), &mut b);
        self.spend(&b);
        inside
    }
}

/// Prove that the curve between campath times `a.0` and `b.0` (seconds;
/// eyes `a.1`, `b.1`, no key strictly between) touches no surface, or find
/// one it goes through. Each piece's triangles are those whose boxes meet
/// the chord's box widened by the piece's deviation; [`touch`] decides each.
/// A piece with an undecided triangle is halved (a wall's always; glass only
/// until a glass crossing is known), until `budget` halvings are spent, the
/// piece is below the numbers' resolution, or the check's work runs out.
fn prove(cx: &mut Ctx, a: (f64, P), b: (f64, P), budget: &mut usize) -> Proof {
    let mut glass = false;
    let mut stack = vec![(a, b)];
    while let Some(((ta, pa), (tb, pb))) = stack.pop() {
        let dev = cx.ev.chord_deviation_seconds(ta, tb);
        let err = err_at(cx.extent.max(max_abs(pa)).max(max_abs(pb)));
        let reach = dev + err;
        let lo: P = std::array::from_fn(|k| pa[k].min(pb[k]) - reach);
        let hi: P = std::array::from_fn(|k| pa[k].max(pb[k]) + reach);
        let mask = if glass { WALL } else { SOLID };
        let (mut wall_hit, mut wall_open, mut glass_open) = (false, false, false);
        let mut b = cx.budget();
        cx.bvh.tris_in_box_within(lo, hi, mask, &mut b, |t, kind| {
            let is_wall = kind & WALL != 0;
            match touch(pa, pb, dev, &tri64(t), err) {
                Touch::Clear => {}
                Touch::Crossed if is_wall => {
                    wall_hit = true;
                    return false;
                }
                Touch::Crossed => glass = true,
                Touch::Unknown if is_wall => wall_open = true,
                Touch::Unknown => glass_open = true,
            }
            true
        });
        cx.spend(&b);
        if wall_hit {
            return Proof::Crossed(Hit::Wall);
        }
        if b.stopped().is_some() {
            // Not every triangle near this piece was looked at.
            return Proof::Unproven(Cause::Work);
        }
        if !(wall_open || (glass_open && !glass)) {
            continue;
        }
        // Halve, if the numbers can still tell the halves apart.
        let tm = (ta + tb) * 0.5;
        if !(ta < tm && tm < tb) || (len(sub(pb, pa)) <= err && dev <= err) {
            return Proof::Unproven(Cause::Close);
        }
        if *budget == 0 {
            return Proof::Unproven(Cause::Close);
        }
        if cx.work > cx.cap {
            return Proof::Unproven(Cause::Work);
        }
        *budget -= 1;
        let Some((pm, _)) = cx.eval(tm) else {
            return Proof::Unproven(Cause::Invalid);
        };
        stack.push(((ta, pa), (tm, pm)));
        stack.push(((tm, pm), (tb, pb)));
    }
    if glass {
        Proof::Crossed(Hit::Glass)
    } else {
        Proof::Clear
    }
}

/// What one step (the path between two consecutive samples) found.
#[derive(Default)]
struct Step {
    /// A wall or glass crossing along the step's curve.
    crossing: Option<Hit>,
    /// The least distance to a surface, within the clearance, at the points
    /// strictly between the ends.
    near: Option<f32>,
    /// Why part of the step couldn't be looked at fully.
    cause: Option<Cause>,
}

fn worse(c: &mut Option<Cause>, new: Cause) {
    *c = Some(c.map_or(new, |old| old.max(new)));
}

/// The step from campath time `a.0` (eye `a.1`, clearance `a.2`) to `b.0`.
///
/// Crossings: the step is cut at every key strictly inside it (so each
/// piece has a finite [`PathEvaluator::chord_deviation`]) and each piece is
/// [`prove`]n. Close passes: the curve's length is estimated from its
/// quarter points, and it is sampled at `n = ceil(length / (r / 2))` equal
/// parts (at least four; `r` the smallest clearance), each tested for a
/// surface within its clearance. A step needing more than
/// [`MAX_STEP_SAMPLES`] parts is sampled at that many and marked
/// [`Cause::Jump`]: its crossings are still proven, its close passes only
/// sampled.
fn step(cx: &mut Ctx, a: (f64, P, f32), b: (f64, P, f32)) -> Step {
    let mut out = Step::default();
    let (ta, tb) = (a.0, b.0);
    let at = |f: f64| ta + (tb - ta) * f;

    // Crossings.
    let mut ends = vec![(ta, a.1)];
    let keys: Vec<f64> = cx
        .ev
        .key_seconds()
        .iter()
        .copied()
        .filter(|&k| ta < k && k < tb)
        .collect();
    for k in keys {
        match cx.eval(k) {
            Some((p, _)) => ends.push((k, p)),
            None => {
                worse(&mut out.cause, Cause::Invalid);
                return out;
            }
        }
    }
    ends.push((tb, b.1));
    let mut budget = MAX_PROOF_SPLITS;
    let mut glass = false;
    for w in ends.windows(2) {
        match prove(cx, w[0], w[1], &mut budget) {
            Proof::Clear => {}
            Proof::Crossed(Hit::Wall) => {
                out.crossing = Some(Hit::Wall);
                break;
            }
            Proof::Crossed(_) => glass = true,
            Proof::Unproven(c) => worse(&mut out.cause, c),
        }
    }
    if out.crossing.is_none() && glass {
        out.crossing = Some(Hit::Glass);
    }
    if out.crossing.is_some() {
        return out;
    }
    if cx.stop.is_some() {
        return out;
    }

    // Close passes between the two samples.
    let mut poly: Vec<(P, f32)> = vec![(a.1, a.2)];
    let mut r = a.2.min(b.2);
    for k in 1..4 {
        match cx.eval(at(f64::from(k) / 4.0)) {
            Some(s) => {
                r = r.min(s.1);
                poly.push(s);
            }
            None => {
                worse(&mut out.cause, Cause::Invalid);
                return out;
            }
        }
    }
    poly.push((b.1, b.2));
    let length: f64 = poly.windows(2).map(|w| len(sub(w[1].0, w[0].0))).sum();
    let spacing = f64::from(r * 0.5).max(1e-3);
    let wanted = if length.is_finite() {
        (length / spacing).ceil()
    } else {
        f64::INFINITY
    };
    if wanted > MAX_STEP_SAMPLES as f64 {
        worse(&mut out.cause, Cause::Jump);
    }
    let n = (wanted.max(4.0) as usize).min(MAX_STEP_SAMPLES);
    let inner: Vec<(P, f32)> = if n > 4 {
        let mut v = Vec::with_capacity(n - 1);
        for k in 1..n {
            match cx.eval(at(k as f64 / n as f64)) {
                Some(s) => v.push(s),
                None => {
                    worse(&mut out.cause, Cause::Invalid);
                    return out;
                }
            }
        }
        v
    } else {
        poly[1..4].to_vec()
    };
    for (p, r) in inner {
        if let Some(d) = cx.near(p, r) {
            out.near = Some(out.near.map_or(d, |l: f32| l.min(d)));
        }
    }
    out
}

/// Check `ev` from `first` to `last` against `bvh`, for a render of `aspect`
/// (width / height). The samples are `first` and `last` exactly (keys may be
/// at fractional ticks) and every whole tick between. A span of
/// [`MAX_CHECK_TICKS`] or more is not looked at: the report says `too_long`.
pub fn check(bvh: &Bvh, ev: &PathEvaluator, first: Tick, last: Tick, aspect: f64) -> Report {
    check_cancellable(bvh, ev, first, last, aspect, &AtomicBool::new(false))
        .expect("never cancelled")
}

/// The sample ticks of `first..=last`: both ends and the whole ticks
/// strictly between.
fn sample_ticks(first: f64, last: f64) -> impl Iterator<Item = f64> {
    let inner = first.floor() + 1.0;
    let whole = (0u64..)
        .map(move |k| inner + k as f64)
        .take_while(move |&t| t < last)
        .filter(move |&t| t > first);
    std::iter::once(first)
        .chain(whole)
        .chain((last > first).then_some(last))
}

/// [`check`], stopped by `cancel` (polled every sample): `None` then.
pub fn check_cancellable(
    bvh: &Bvh,
    ev: &PathEvaluator,
    first: Tick,
    last: Tick,
    aspect: f64,
    cancel: &AtomicBool,
) -> Option<Report> {
    check_capped(bvh, ev, first, last, aspect, cancel, MAX_CHECK_WORK)
}

fn check_capped(
    bvh: &Bvh,
    ev: &PathEvaluator,
    first: Tick,
    last: Tick,
    aspect: f64,
    cancel: &AtomicBool,
    cap: u64,
) -> Option<Report> {
    // Ticks outside i32 (or not numbers) can't be keys of a real demo.
    let in_range =
        |t: Tick| t.0.is_finite() && t.0 >= f64::from(i32::MIN) && t.0 <= f64::from(i32::MAX);
    let too_long = Report {
        too_long: true,
        ..Report::default()
    };
    if !(in_range(first) && in_range(last)) {
        return Some(too_long);
    }
    let invalid = Report {
        inconclusive: true,
        cause: Some(Cause::Invalid),
        ..Report::default()
    };
    if !ev.is_finite() || last.0 < first.0 {
        return Some(invalid);
    }
    if bvh.is_empty() {
        return Some(Report::default());
    }
    if last.0 - first.0 >= MAX_CHECK_TICKS as f64 {
        return Some(too_long);
    }
    let mut cx = Ctx {
        ev,
        bvh,
        extent: bvh.extent(),
        aspect,
        work: 0,
        cap,
        cancel,
        stop: None,
    };
    // Per sample: its tick, the worst crossing of the step into it, and its
    // distance if near.
    let mut ticks: Vec<f64> = Vec::new();
    let mut cross: Vec<Option<Hit>> = Vec::new();
    let mut near: Vec<Option<f32>> = Vec::new();
    let mut cause: Option<Cause> = None;
    let mut prev: Option<(f64, P, f32)> = None;
    for t in sample_ticks(first.0, last.0) {
        if cancel.load(Ordering::Relaxed) || cx.stop == Some(Stop::Cancelled) {
            return None;
        }
        if cx.work > cx.cap || cx.stop.is_some() {
            worse(&mut cause, Cause::Work);
            break;
        }
        let s = ev.seconds(Tick::new(t));
        ticks.push(t);
        let Some((p, r)) = cx.eval(s) else {
            // Inside the keys there is always a pose; a hole is not clear.
            worse(&mut cause, Cause::Invalid);
            cross.push(None);
            near.push(None);
            prev = None;
            continue;
        };
        let mut c = None;
        let mut d = cx.near(p, r);
        if let Some(q) = prev {
            let st = step(&mut cx, q, (s, p, r));
            c = st.crossing;
            if let Some(why) = st.cause {
                worse(&mut cause, why);
            }
            if let Some(g) = st.near {
                d = Some(d.map_or(g, |d| d.min(g)));
            }
        } else if cx.inside(p) {
            c = Some(Hit::Wall);
        }
        near.push(d);
        cross.push(c);
        prev = Some((s, p, r));
    }
    // A query may have been cancelled, or the work spent, on the last sample.
    if cancel.load(Ordering::Relaxed) || cx.stop == Some(Stop::Cancelled) {
        return None;
    }
    if cx.stop.is_some() {
        worse(&mut cause, Cause::Work);
    }
    let n = cross.len();
    let tick = |i: usize| Tick::new(ticks[i]);
    let mut findings = Vec::new();

    // Crossings: runs of the same kind, joined across gaps of up to
    // MERGE_TICKS. A step into sample i spans samples i-1..=i.
    let mut covered = vec![false; n];
    for kind in [Hit::Wall, Hit::Glass] {
        let mut i = 0;
        while i < n {
            if cross[i] != Some(kind) {
                i += 1;
                continue;
            }
            let start = i.saturating_sub(1);
            let mut end = i;
            let mut j = i + 1;
            while j < n && ticks[j] - ticks[end] <= MERGE_TICKS as f64 {
                if cross[j] == Some(kind) {
                    end = j;
                }
                j += 1;
            }
            for c in covered.iter_mut().take(end + 1).skip(start) {
                *c = true;
            }
            findings.push(Finding {
                hit: kind,
                start: tick(start),
                end: tick(end),
                closest: 0.0,
            });
            i = end + 1;
        }
    }
    // Close passes outside every crossing.
    let mut i = 0;
    while i < n {
        match near[i] {
            Some(d) if !covered[i] => {
                let mut least = d;
                let mut j = i;
                while j + 1 < n && !covered[j + 1] && near[j + 1].is_some() {
                    j += 1;
                    least = least.min(near[j].unwrap_or(least));
                }
                findings.push(Finding {
                    hit: Hit::Near,
                    start: tick(i),
                    end: tick(j),
                    closest: least,
                });
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    findings.sort_by(|a, b| a.start.0.total_cmp(&b.start.0).then(a.hit.cmp(&b.hit)));
    Some(Report {
        findings,
        checked: n as u32,
        too_long: false,
        inconclusive: cause.is_some(),
        cause,
        nearest: near.iter().flatten().copied().reduce(f32::min),
        work: cx.work,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    use crate::interp::{DoubleInterp, QuatInterp};
    use crate::path::{CameraKey, CameraPath};
    use crate::quat::QEulerAngles;
    use crate::time::TickRate;

    /// A wall in the plane x = `x`, `half` wide and tall, as two triangles.
    pub(crate) fn wall_at(x: f32, half: f32) -> Vec<Tri> {
        let a = [x, -half, -half];
        let b = [x, half, -half];
        let c = [x, half, half];
        let d = [x, -half, half];
        vec![[a, b, c], [a, c, d]]
    }

    pub(crate) fn path(points: &[(i32, [f64; 3])]) -> CameraPath {
        let mut p = CameraPath::new("t");
        for (tick, pos) in points {
            p.insert(CameraKey::from_euler(
                Tick::from_int(*tick),
                *pos,
                QEulerAngles::default(),
                90.0,
            ));
        }
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        p
    }

    fn run(bvh: &Bvh, p: &CameraPath) -> Report {
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let (a, b) = p.tick_range().unwrap();
        check(bvh, &ev, a, b, 16.0 / 9.0)
    }

    #[test]
    fn tag_filter() {
        // Counted.
        assert_eq!(classify("Default", &[]), Some(WALL));
        assert_eq!(classify("default", &[]), Some(WALL));
        assert_eq!(classify("ConditionallySolid", &["window"]), Some(GLASS));
        assert_eq!(
            classify("conditionallysolid", &["passbullets", "window"]),
            Some(GLASS)
        );
        assert_eq!(
            classify("ConditionallySolid", &["passbullets"]),
            Some(GLASS)
        );
        assert_eq!(
            classify(
                "ConditionallySolid",
                &["blocklight", "blocklos", "blocksound", "solid"]
            ),
            Some(WALL)
        );
        // Case-insensitive.
        assert_eq!(classify("ConditionallySolid", &["Window"]), Some(GLASS));
        // Not walls.
        assert_eq!(
            classify("ConditionallySolid", &["npcclip", "playerclip"]),
            None
        );
        assert_eq!(classify("conditionallysolid", &["playerclip"]), None);
        assert_eq!(classify("ConditionallySolid", &["csgo_grenadeclip"]), None);
        assert_eq!(classify("conditionallysolid", &["sky"]), None);
        assert_eq!(
            classify("conditionallysolid", &["ladder", "npcclip", "playerclip"]),
            None
        );
        assert_eq!(classify("ConditionallySolid", &["blocksound"]), None);
        // A clip tag beats a glass tag.
        assert_eq!(
            classify("conditionallysolid", &["window", "playerclip"]),
            None
        );
    }

    #[test]
    fn clearance_matches_the_research() {
        let r = clearance(90.0, 16.0 / 9.0);
        assert!((r - 11.88).abs() < 0.05, "{r}");
        let r = clearance(120.0, 16.0 / 9.0);
        assert!((r - 18.4).abs() < 0.1, "{r}");
        // Wider screens reach further.
        assert!(clearance(90.0, 21.0 / 9.0) > clearance(90.0, 16.0 / 9.0));
        // Nonsense aspect: the 16:9 value.
        assert_eq!(clearance(90.0, f64::NAN), clearance(90.0, 16.0 / 9.0));
    }

    #[test]
    fn a_clear_path_is_clear() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (64, [300.0, 0.0, 0.0])]),
        );
        assert!(r.is_clear(), "{r:?}");
        assert_eq!(r.checked, 65);
    }

    #[test]
    fn crossing_a_wall_is_found_with_ticks() {
        let bvh = Bvh::build(wall_at(505.0, 2000.0), vec![WALL; 2]);
        // 10 u per tick: crosses x = 505 between ticks 50 and 51.
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]),
        );
        let f = r.worst().unwrap();
        assert_eq!(f.hit, Hit::Wall);
        assert_eq!((f.start.0, f.end.0), (50.0, 51.0));
        assert!(r.crosses());
    }

    #[test]
    fn a_fast_step_over_a_thin_wall_is_not_missed() {
        // 1000 u per tick: no sample lands within the clearance of the wall.
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (1, [1000.0, 0.0, 0.0])]),
        );
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Wall), "{r:?}");
    }

    #[test]
    fn a_fast_graze_between_samples_is_reported_near() {
        // A small wall 6 u beside the line; one tick spans 1400 u along it, so
        // no sample (the two ends) is anywhere near the wall.
        let bvh = Bvh::build(wall_at(6.0, 2.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, -700.0, 0.0]), (1, [0.0, 700.0, 0.0])]),
        );
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Near), "{r:?}");
        let d = r.closest_approach();
        assert!((d - 6.0).abs() < 3.0 && d >= 6.0 - 1e-3, "{d}");
        // The same line 30 u away is clear.
        let bvh = Bvh::build(wall_at(30.0, 2.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, -700.0, 0.0]), (1, [0.0, 700.0, 0.0])]),
        );
        assert!(r.is_clear(), "{r:?}");
        assert!(r.closest_approach().is_infinite());
    }

    #[test]
    fn a_cubic_that_bows_through_a_wall_between_ticks_is_found() {
        // Positions 120, 20, 20, 120 on consecutive ticks: the cubic dips to
        // about x = -5 between the middle two. No whole tick is within the
        // clearance of the wall at x = 0 (the nearest is 20 u away), and the
        // chord between the middle ticks stays at 20.
        let bvh = Bvh::build(wall_at(0.0, 2000.0), vec![WALL; 2]);
        let mut p = path(&[
            (0, [120.0, 0.0, 0.0]),
            (1, [20.0, 0.0, 0.0]),
            (2, [20.0, 0.0, 0.0]),
            (3, [120.0, 0.0, 0.0]),
        ]);
        p.position_interp = DoubleInterp::Cubic;
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let low = (0..=1000)
            .filter_map(|k| ev.eval_tick(Tick::new(1.0 + f64::from(k) / 1000.0)))
            .map(|pose| pose.pos[0])
            .fold(f64::INFINITY, f64::min);
        assert!(low < -1.0, "the cubic should dip below the wall: {low}");
        let r = run(&bvh, &p);
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Wall), "{r:?}");
        assert!(r.crosses() && !r.is_clear());
        // The same keys, linear: never nearer than 20 u, so clear.
        let mut q = p.clone();
        q.position_interp = DoubleInterp::Linear;
        let r = run(&bvh, &q);
        assert!(r.is_clear(), "{r:?}");
    }

    /// The lowest x of `p` between ticks `a` and `b`, from a dense sampling.
    fn lowest_x(p: &CameraPath, a: f64, b: f64) -> f64 {
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        (0..=20_000)
            .filter_map(|k| ev.eval_tick(Tick::new(a + (b - a) * f64::from(k) / 20_000.0)))
            .map(|pose| pose.pos[0])
            .fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn every_wall_the_bowing_cubic_crosses_is_found_wherever_it_stands() {
        // The round-3 counterexample class: the samples between ticks reach
        // only part of the bow, so a wall just above the bottom of it was
        // read as a close pass. Sweep the wall across the whole bow.
        let mut p = path(&[
            (0, [120.0, 0.0, 0.0]),
            (1, [20.0, 0.0, 0.0]),
            (2, [20.0, 0.0, 0.0]),
            (3, [120.0, 0.0, 0.0]),
        ]);
        p.position_interp = DoubleInterp::Cubic;
        let low = lowest_x(&p, 0.0, 3.0);
        assert!(low < -4.0, "{low}");
        let mut w = 1.0;
        while w > low - 1.0 {
            let bvh = Bvh::build(wall_at(w as f32, 2000.0), vec![WALL; 2]);
            let r = run(&bvh, &p);
            if low < w - 1e-3 {
                assert!(
                    r.crosses() || r.inconclusive,
                    "wall at {w} (curve reaches {low}) read as {r:?}"
                );
            } else if low > w + 1e-3 {
                assert!(!r.crosses(), "wall at {w} is never reached: {r:?}");
            }
            assert!(low > w || !r.is_clear(), "wall at {w}: {r:?}");
            w -= 0.05;
        }
        // The same at the samples' worst spot: just above the bottom.
        let bvh = Bvh::build(wall_at((low + 0.2) as f32, 2000.0), vec![WALL; 2]);
        assert!(run(&bvh, &p).crosses());
    }

    #[test]
    fn a_fast_swinging_cubic_crosses_every_wall_across_its_way() {
        // A fast cubic swinging out in y between whole ticks (hundreds of
        // units per tick): a wall swept across its way is always found.
        let mut p = path(&[
            (0, [0.0, 0.0, 0.0]),
            (1, [400.0, 300.0, 0.0]),
            (2, [800.0, -300.0, 0.0]),
            (3, [1200.0, 0.0, 0.0]),
        ]);
        p.position_interp = DoubleInterp::Cubic;
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        for x in (50..1150).step_by(37) {
            let x = f64::from(x);
            let bvh = Bvh::build(wall_at(x as f32, 2000.0), vec![WALL; 2]);
            let r = run(&bvh, &p);
            // Every plane x = const between the ends is crossed.
            let crossed = (0..=3000)
                .filter_map(|k| ev.eval_tick(Tick::new(f64::from(k) / 1000.0)))
                .any(|pose| pose.pos[0] >= x);
            assert!(crossed);
            assert!(r.crosses() || r.inconclusive, "wall at {x}: {r:?}");
        }
    }

    #[test]
    fn ticks_that_are_not_whole_i32s_are_not_checked_and_never_panic() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0; 3]), (100, [10.0, 0.0, 0.0])]);
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let cases = [
            (Tick::new(0.0), Tick::new(f64::MAX)),
            (Tick::new(f64::MIN), Tick::new(0.0)),
            (Tick::new(f64::MIN), Tick::new(f64::MAX)),
            (Tick::new(0.0), Tick::new(f64::NAN)),
            (Tick::new(f64::NEG_INFINITY), Tick::new(f64::INFINITY)),
            (Tick::new(-9.0e18), Tick::new(9.0e18)),
            (Tick::new(f64::from(i32::MIN) - 1.0), Tick::new(0.0)),
        ];
        for (a, b) in cases {
            let r = check(&bvh, &ev, a, b, 16.0 / 9.0);
            assert!(r.too_long && !r.is_clear(), "{a:?}..{b:?}: {r:?}");
        }
        // i32's own ends are numbers, just far apart.
        let r = check(
            &bvh,
            &ev,
            Tick::from_int(i32::MIN),
            Tick::from_int(i32::MAX),
            16.0 / 9.0,
        );
        assert!(r.too_long && !r.is_clear());
    }

    #[test]
    fn a_step_over_the_sample_budget_is_inconclusive_never_clear() {
        // 100 000 u in one tick: far more than MAX_STEP_SAMPLES parts of
        // half the clearance. The wall is far off the line, so nothing is
        // found, and that must not read as clear.
        let bvh = Bvh::build(wall_at(50_000.0, 10.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 500.0, 0.0]), (1, [100_000.0, 500.0, 0.0])]),
        );
        assert!(r.inconclusive, "{r:?}");
        assert!(r.findings.is_empty());
        assert!(!r.is_clear());
        assert_eq!(r.cause, Some(Cause::Jump));
        // A crossing on such a step is still found (proven, not sampled; the
        // step's close passes are then covered by the crossing).
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (1, [100_000.0, 0.0, 0.0])]),
        );
        assert!(r.crosses() && !r.is_clear());
        // A step inside the budget is not inconclusive.
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (1, [1000.0, 0.0, 0.0])]),
        );
        assert!(!r.inconclusive && r.is_clear(), "{r:?}");
    }

    #[test]
    fn a_cancelled_check_returns_none() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0; 3]), (100, [10.0, 0.0, 0.0])]);
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let (a, b) = p.tick_range().unwrap();
        let stop = AtomicBool::new(true);
        assert!(check_cancellable(&bvh, &ev, a, b, 16.0 / 9.0, &stop).is_none());
        stop.store(false, Ordering::Relaxed);
        assert!(check_cancellable(&bvh, &ev, a, b, 16.0 / 9.0, &stop).is_some());
    }

    #[test]
    fn a_span_over_the_limit_is_not_checked_and_never_clear() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let long = path(&[(0, [0.0; 3]), (MAX_CHECK_TICKS as i32, [10.0, 0.0, 0.0])]);
        let r = run(&bvh, &long);
        assert!(r.too_long);
        assert!(!r.is_clear());
        assert_eq!(r.checked, 0);
        // Just under the limit is checked.
        let ok = path(&[
            (0, [0.0; 3]),
            (MAX_CHECK_TICKS as i32 - 1, [10.0, 0.0, 0.0]),
        ]);
        let r = run(&bvh, &ok);
        assert!(!r.too_long);
        assert!(r.is_clear());
        assert_eq!(r.checked as i64, MAX_CHECK_TICKS);
    }

    #[test]
    fn glass_is_reported_as_glass() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![GLASS; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]),
        );
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Glass));
        // A wall behind the glass makes it a wall.
        let mut tris = wall_at(500.0, 2000.0);
        tris.extend(wall_at(700.0, 2000.0));
        let bvh = Bvh::build(tris, vec![GLASS, GLASS, WALL, WALL]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]),
        );
        assert!(r.findings.iter().any(|f| f.hit == Hit::Wall));
        assert!(r.findings.iter().any(|f| f.hit == Hit::Glass));
    }

    #[test]
    fn a_close_pass_is_near_not_a_crossing() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        // Runs along the wall, 5 u from it (clearance 11.9).
        let r = run(
            &bvh,
            &path(&[(0, [495.0, -200.0, 0.0]), (64, [495.0, 200.0, 0.0])]),
        );
        let f = r.worst().unwrap();
        assert_eq!(f.hit, Hit::Near);
        assert!(!r.crosses());
        assert!((f.closest - 5.0).abs() < 0.01);
        // 20 u away: fine.
        let r = run(
            &bvh,
            &path(&[(0, [480.0, -200.0, 0.0]), (64, [480.0, 200.0, 0.0])]),
        );
        assert!(r.is_clear());
    }

    #[test]
    fn a_thick_wall_is_one_stretch() {
        // Two surfaces 100 u apart, crossed at 10 u per tick: two crossings
        // 10 ticks apart join.
        let mut tris = wall_at(405.0, 2000.0);
        tris.extend(wall_at(505.0, 2000.0));
        let bvh = Bvh::build(tris, vec![WALL; 4]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]),
        );
        let walls: Vec<_> = r.findings.iter().filter(|f| f.hit == Hit::Wall).collect();
        assert_eq!(walls.len(), 1, "{r:?}");
        assert_eq!((walls[0].start.0, walls[0].end.0), (40.0, 51.0));
    }

    #[test]
    fn inside_a_closed_solid_at_the_start() {
        let (t, k) = crate::bvh::tests::cube([0.0; 3], 100.0, WALL);
        let bvh = Bvh::build(t, k);
        assert!(inside_solid(&bvh, [10.0, 20.0, 5.0]));
        assert!(!inside_solid(&bvh, [300.0, 0.0, 0.0]));
        // Starts inside, never crosses a surface: still a wall hit.
        let r = run(&bvh, &path(&[(0, [0.0, 0.0, 0.0]), (64, [30.0, 0.0, 0.0])]));
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Wall), "{r:?}");
        // A single-sided floor (open space) isn't "inside".
        let floor = Bvh::build(wall_at(0.0, 1000.0), vec![WALL; 2]);
        assert!(!inside_solid(&floor, [50.0, 0.0, 0.0]));
    }

    fn key_at(tick: f64, pos: [f64; 3], fov: f64) -> CameraKey {
        CameraKey::from_euler(Tick::new(tick), pos, QEulerAngles::default(), fov)
    }

    fn linear(keys: &[CameraKey]) -> CameraPath {
        let mut p = CameraPath::new("t");
        for k in keys {
            p.insert(*k);
        }
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        p
    }

    #[test]
    fn a_path_is_checked_from_its_exact_first_key_to_its_exact_last() {
        // Keys at 0.25 and 0.4 both round to tick 0; the camera crosses the
        // wall at x = 5 between them.
        let bvh = Bvh::build(wall_at(5.0, 2000.0), vec![WALL; 2]);
        let p = linear(&[
            key_at(0.25, [0.0, 0.0, 0.0], 90.0),
            key_at(0.4, [10.0, 0.0, 0.0], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(r.crosses(), "{r:?}");
        // Whole ticks inside plus the exact ends.
        let p = linear(&[
            key_at(0.5, [-100.0, 300.0, 0.0], 90.0),
            key_at(3.25, [-100.0, 400.0, 0.0], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert_eq!(r.checked, 5, "0.5, 1, 2, 3, 3.25: {r:?}");
        assert!(r.is_clear(), "{r:?}");
    }

    #[test]
    fn rounding_at_large_coordinates_never_reads_a_crossing_as_near() {
        // The reviewer's case: the path crosses the triangle's plane
        // x - z = 131072 inside the triangle, over 0.003 u of travel, where
        // an f32 holds coordinates only to 1/64.
        let tri = [
            [131_072.0, -1.0, 0.0],
            [131_072.0, 1.0, 0.0],
            [131_073.0, 0.0, 1.0],
        ];
        let bvh = Bvh::build(vec![tri], vec![WALL]);
        let p = linear(&[
            key_at(0.0, [131_072.004, 0.0, 0.006], 90.0),
            key_at(1.0, [131_072.007, 0.0, 0.006], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(r.crosses() || r.inconclusive, "{r:?}");
        assert!(!r.is_clear());
    }

    #[test]
    fn a_constant_path_beside_a_wall_never_crosses_it() {
        // x sits exactly between two f32s, so a one-ulp drift of the f64
        // evaluation rounds it to either; the wall is on the upper one.
        let ulp = 2f64.powi(-17); // f32 spacing between 64 and 128
        let x = 100.0 + ulp / 2.0;
        let wall = (100.0 + ulp) as f32;
        let bvh = Bvh::build(wall_at(wall, 2000.0), vec![WALL; 2]);
        for (a, b) in [(-300.0, 300.0), (-0.3, 0.7), (123.4567, -98.7654)] {
            let p = linear(&[
                key_at(0.0, [x, a, 0.0], 90.0),
                key_at(64.0, [x, b, 0.0], 90.0),
            ]);
            let r = run(&bvh, &p);
            assert!(!r.crosses(), "{a}..{b}: {r:?}");
            assert!(!r.is_clear(), "{a}..{b}: {r:?}");
        }
        // The reviewer's drift: x = 100.1 held, the wall at 100.1 as an f32
        // (1.5e-6 u further on), the path moving along it.
        let bvh = Bvh::build(wall_at(100.1f32, 2000.0), vec![WALL; 2]);
        let p = linear(&[
            key_at(0.0, [100.1, -50.0, 3.0], 90.0),
            key_at(640.0, [100.1, 50.0, -3.0], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(!r.crosses() && !r.is_clear() && !r.inconclusive, "{r:?}");
    }

    /// Where the cubic `p` crosses the plane x = `x` between ticks 1 and 2,
    /// found by bisection on the evaluator: its y there.
    fn cubic_y_at_x(p: &CameraPath, x: f64) -> f64 {
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let at = |t: f64| ev.eval_tick(Tick::new(t)).unwrap().pos;
        let (mut lo, mut hi) = (1.0, 2.0);
        for _ in 0..200 {
            let m = (lo + hi) / 2.0;
            if at(m)[0] < x { lo = m } else { hi = m }
        }
        at(lo)[1]
    }

    #[test]
    fn a_chord_hit_is_not_a_curve_hit() {
        let mut p = path(&[
            (0, [0.0, 0.0, 0.0]),
            (1, [1.0, 1.0, 0.0]),
            (2, [2.0, 1.0, 0.0]),
            (3, [3.0, 0.0, 0.0]),
        ]);
        p.position_interp = DoubleInterp::Cubic;
        let x = 1.134375;
        let curve_y = cubic_y_at_x(&p, x);
        assert!((curve_y - 1.10441).abs() < 1e-3, "{curve_y}");
        // A small plate in the plane x = 1.134375 around the chord's point
        // (y = 1.09375), which the curve misses by about 0.0107.
        let plate = |y: f64, h: f64| {
            let (x, y, h) = (x as f32, y as f32, h as f32);
            vec![
                [[x, y - h, -h], [x, y + h, -h], [x, y + h, h]],
                [[x, y - h, -h], [x, y + h, h], [x, y - h, h]],
            ]
        };
        let bvh = Bvh::build(plate(1.09375, 0.005), vec![WALL; 2]);
        let r = run(&bvh, &p);
        assert!(!r.crosses(), "the curve misses the plate: {r:?}");
        assert!(!r.is_clear());
        // The same plate where the curve really goes: found.
        let bvh = Bvh::build(plate(curve_y, 0.005), vec![WALL; 2]);
        let r = run(&bvh, &p);
        assert!(r.crosses() || r.inconclusive, "{r:?}");
        assert!(!r.is_clear());
    }

    #[test]
    fn a_hold_skimming_a_wall_does_bounded_work_and_is_never_clear() {
        // A camera standing still 0.0005 u from a wall, at two magnitudes
        // (the rounding error is under 0.0005 at x = 100, over it at 3000).
        for x in [100.0f32, 3000.0] {
            let bvh = Bvh::build(wall_at(x, 2000.0), vec![WALL; 2]);
            let at = [f64::from(x) - 0.0005, 0.0, 0.0];
            let ticks = 1000;
            let p = linear(&[key_at(0.0, at, 90.0), key_at(f64::from(ticks), at, 90.0)]);
            let r = run(&bvh, &p);
            assert!(!r.is_clear(), "{x}: {r:?}");
            assert!(!r.crosses(), "{x}: {r:?}");
            assert!(r.work <= 20 * ticks as u64, "{x}: work {}", r.work);
        }
        // Two hours of it, the longest span checked: bounded, never clear.
        let bvh = Bvh::build(wall_at(100.0, 2000.0), vec![WALL; 2]);
        let at = [100.0 - 0.0005, 0.0, 0.0];
        let ticks = MAX_CHECK_TICKS - 1;
        let p = linear(&[key_at(0.0, at, 90.0), key_at(ticks as f64, at, 90.0)]);
        let r = run(&bvh, &p);
        assert!(
            !r.is_clear() && !r.crosses() && !r.too_long,
            "{:?}",
            r.cause
        );
        assert!(r.work <= 20 * ticks as u64, "work {}", r.work);
        assert_eq!(r.checked as i64, MAX_CHECK_TICKS);
    }

    #[test]
    fn the_work_cap_stops_a_check_as_inconclusive() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0; 3]), (10_000, [100.0, 0.0, 0.0])]);
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let (a, b) = p.tick_range().unwrap();
        let go = AtomicBool::new(false);
        let r = check_capped(&bvh, &ev, a, b, 16.0 / 9.0, &go, 5_000).unwrap();
        assert_eq!(r.cause, Some(Cause::Work), "{r:?}");
        assert!(r.inconclusive && !r.is_clear());
        assert!(r.checked < 10_001 && r.work <= 5_000 + 64, "{r:?}");
        // The same path under the real cap is clear.
        let r = check(&bvh, &ev, a, b, 16.0 / 9.0);
        assert!(r.is_clear() && r.work <= MAX_CHECK_WORK, "{r:?}");
    }

    /// A piece of path lying along a surface's plane, within the rounding
    /// allowance of it, can't be told from one that touches it: never a
    /// proven crossing, never clear, inconclusive at the resolution limit.
    #[test]
    fn a_path_along_a_surface_within_rounding_is_inconclusive_not_crossed() {
        let unit = vec![[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0f32]]];
        let bvh = Bvh::build(unit, vec![WALL]);
        let p = linear(&[
            key_at(0.0, [0.2, 0.2, 1e-15], 90.0),
            key_at(10.0, [0.4, 0.2, 1e-15], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(!r.crosses(), "{r:?}");
        assert!(!r.is_clear(), "{r:?}");
        assert!(r.inconclusive, "{r:?}");
        assert_eq!(r.cause, Some(Cause::Close), "{r:?}");
    }

    /// A path through a wall whose sample lands exactly on it (the eye in the
    /// wall at tick 50) is still a proven crossing.
    #[test]
    fn a_crossing_whose_sample_lands_on_the_wall_is_still_found() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let r = run(
            &bvh,
            &path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]),
        );
        assert_eq!(r.worst().map(|f| f.hit), Some(Hit::Wall), "{r:?}");
        assert!(r.crosses() && !r.inconclusive, "{r:?}");
    }

    /// Every BVH node and triangle a query visits is charged to the check's
    /// work: many coincident triangles beside a camera that stands still end
    /// the check as inconclusive ([`Cause::Work`]) within the cap.
    #[test]
    fn bvh_visits_are_charged_so_coincident_triangles_end_as_work() {
        let t = [
            [10.0, -50.0, -50.0],
            [10.0, 50.0, -50.0],
            [10.0, 0.0, 50.0f32],
        ];
        let n = 100_000;
        let bvh = Bvh::build(vec![t; n], vec![WALL; n]);
        let p = linear(&[
            key_at(0.0, [5.0, 0.0, 0.0], 90.0),
            key_at(100.0, [5.0, 0.0, 0.0], 90.0),
        ]);
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let (a, b) = p.tick_range().unwrap();
        let go = AtomicBool::new(false);
        let cap = 50_000;
        let r = check_capped(&bvh, &ev, a, b, 16.0 / 9.0, &go, cap).unwrap();
        assert_eq!(r.cause, Some(Cause::Work), "{r:?}");
        assert!(r.inconclusive && !r.is_clear(), "{r:?}");
        assert!(r.work <= cap + 64, "{r:?}");
    }

    #[test]
    fn a_key_at_a_fractional_tick_inside_the_path_is_followed() {
        // A linear path kinks at its middle key (tick 1.5), between two
        // sample ticks; the proof splits there instead of giving up.
        let bvh = Bvh::build(wall_at(50.0, 2000.0), vec![WALL; 2]);
        let p = linear(&[
            key_at(0.0, [0.0, 0.0, 0.0], 90.0),
            key_at(1.5, [100.0, 0.0, 0.0], 90.0),
            key_at(3.0, [0.0, 0.0, 0.0], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(r.crosses() && !r.inconclusive, "{r:?}");
        let p = linear(&[
            key_at(0.0, [0.0, 0.0, 0.0], 90.0),
            key_at(1.5, [30.0, 0.0, 0.0], 90.0),
            key_at(3.0, [0.0, 0.0, 0.0], 90.0),
        ]);
        let r = run(&bvh, &p);
        assert!(r.is_clear(), "{r:?}");
    }

    #[test]
    fn a_backwards_range_is_never_clear() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0; 3]), (10, [5.0, 0.0, 0.0])]);
        let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
        let r = check(&bvh, &ev, Tick::new(8.0), Tick::new(2.0), 16.0 / 9.0);
        assert!(r.inconclusive && !r.is_clear());
        assert_eq!(r.cause, Some(Cause::Invalid));
    }

    #[test]
    fn non_finite_keys_are_never_clear() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let nan = f64::NAN;
        for (pos, fov) in [
            ([nan, 0.0, 0.0], 90.0),
            ([0.0, f64::INFINITY, 0.0], 90.0),
            ([0.0, 0.0, 0.0], nan),
        ] {
            let p = linear(&[key_at(0.0, pos, fov), key_at(10.0, [5.0, 0.0, 0.0], 90.0)]);
            let ev = p.evaluator(TickRate::CS2_DEMO).unwrap();
            // A zero-length check at the bad key, and the whole path.
            for (a, b) in [(0.0, 0.0), (0.0, 10.0)] {
                let r = check(&bvh, &ev, Tick::new(a), Tick::new(b), 16.0 / 9.0);
                assert!(
                    !r.is_clear() && r.inconclusive,
                    "{pos:?} {fov} {a}..{b}: {r:?}"
                );
                assert_eq!(r.cause, Some(Cause::Invalid));
            }
        }
    }

    #[test]
    fn empty_world_and_short_paths() {
        let empty = Bvh::default();
        let r = run(&empty, &path(&[(0, [0.0; 3]), (10, [100.0, 0.0, 0.0])]));
        assert!(r.is_clear());
        assert_eq!(r.checked, 0);
    }
}
