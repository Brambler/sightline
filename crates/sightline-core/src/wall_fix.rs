//! Fixes for a path that fails the wall check (`wall`). Up to four:
//!
//! - [`FixKind::NudgeOut`]: every key closer to a surface than the near-plane
//!   clearance moves straight away from the nearest one, to the clearance
//!   plus [`MARGIN`].
//! - [`FixKind::Straighten`]: position goes linear. A cubic spline overshoots
//!   at corners and cuts into the walls beside them; straight segments don't.
//! - [`FixKind::LiftOver`]: one new key where the path is worst, raised in
//!   steps of [`LIFTS`] until the path clears (low walls, windows, cars).
//! - [`FixKind::GoAround`]: the same key moved sideways, both ways, in steps
//!   of [`SIDES`] (at most 10 candidates).
//!
//! **Every original key keeps its tick.** Lift over and Go around add one key
//! (rotation and FOV from the path at that tick). Each candidate is re-checked
//! over the whole interpolated path with the same evaluator the preview uses
//! and is offered only if [`clears`] holds: no wall or glass crossing, no
//! more close-pass ticks than before (fewer, if the original had no
//! crossing), and a closest approach to any wall no closer than the
//! original's (the camera's sphere is also tested between ticks). So a fix is
//! not always "clear": it may leave a close pass, which the button's tooltip
//! names. A candidate whose check is inconclusive (a step needed more
//! samples than the budget, `Report::inconclusive`) is never accepted. A path
//! too long to check gets no fixes. Applying one is the caller's one undo
//! step.

use std::sync::atomic::AtomicBool;

use crate::bvh::{Budget, Bvh};
use crate::interp::DoubleInterp;
use crate::path::{CameraKey, CameraPath};
use crate::time::{Tick, TickRate};
use crate::wall::{self, MAX_CHECK_WORK, Report, SOLID};

/// Extra room past the clearance, Source units.
pub const MARGIN: f32 = 2.0;
/// Heights Lift over tries, Source units.
pub const LIFTS: [f64; 6] = [64.0, 128.0, 192.0, 256.0, 384.0, 512.0];
/// Sideways distances Go around tries, each way.
pub const SIDES: [f64; 5] = [64.0, 128.0, 256.0, 384.0, 512.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixKind {
    NudgeOut,
    Straighten,
    LiftOver,
    GoAround,
}

impl FixKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::NudgeOut => "Nudge out",
            Self::Straighten => "Straighten",
            Self::LiftOver => "Lift over",
            Self::GoAround => "Go around",
        }
    }

    /// One line for the button's tooltip.
    pub fn about(self) -> &'static str {
        match self {
            Self::NudgeOut => "Move the keys that sit too close to a wall away from it.",
            Self::Straighten => "Use straight lines between keys instead of a curve.",
            Self::LiftOver => "Add a key that lifts the camera over the obstacle.",
            Self::GoAround => "Add a key that steers the camera around the obstacle.",
        }
    }
}

/// A path that passes the wall check, and what it checks to.
#[derive(Clone, Debug)]
pub struct Fix {
    pub kind: FixKind,
    pub path: CameraPath,
    pub report: Report,
}

/// Does `after` fix `before`? Both were checked (not too long). No crossing
/// left; no more close-pass ticks than before (fewer if there was no crossing
/// to fix); and the closest approach to any wall, between ticks too, is not
/// closer than the original's. A fix can still leave a close pass: the button
/// says so ([`Report::nearest`]).
pub fn clears(before: &Report, after: &Report) -> bool {
    !before.too_long
        && !after.too_long
        && !after.inconclusive
        && !after.crosses()
        && after.near_ticks() <= before.near_ticks()
        && (before.crosses() || after.near_ticks() < before.near_ticks())
        && after.closest_approach() >= before.closest_approach()
}

/// Check a whole path; `None` when HLAE couldn't evaluate it or it has no
/// keys.
pub fn check_path(bvh: &Bvh, path: &CameraPath, rate: TickRate, aspect: f64) -> Option<Report> {
    check_path_cancellable(bvh, path, rate, aspect, &AtomicBool::new(false))
}

/// [`check_path`], stopped by `cancel`: `None` then too (the caller tells the
/// two apart by the flag).
pub fn check_path_cancellable(
    bvh: &Bvh,
    path: &CameraPath,
    rate: TickRate,
    aspect: f64,
    cancel: &AtomicBool,
) -> Option<Report> {
    let ev = path.evaluator(rate)?;
    let (a, b) = path.tick_range()?;
    wall::check_cancellable(bvh, &ev, a, b, aspect, cancel)
}

/// The fixes for `path`, whose check gave `before`. Empty when it was clear
/// or can't be evaluated.
pub fn candidates(
    bvh: &Bvh,
    path: &CameraPath,
    rate: TickRate,
    aspect: f64,
    before: &Report,
) -> Vec<Fix> {
    candidates_cancellable(bvh, path, rate, aspect, before, &AtomicBool::new(false))
}

/// [`candidates`], stopped early by `cancel` (what it found so far is
/// returned; the caller drops it when the flag is set).
pub fn candidates_cancellable(
    bvh: &Bvh,
    path: &CameraPath,
    rate: TickRate,
    aspect: f64,
    before: &Report,
    cancel: &AtomicBool,
) -> Vec<Fix> {
    candidates_capped(bvh, path, rate, aspect, before, cancel, MAX_CHECK_WORK)
}

/// [`candidates_cancellable`] with Nudge out's search held to `nudge_cap`
/// units of BVH work ([`MAX_CHECK_WORK`], smaller in tests).
fn candidates_capped(
    bvh: &Bvh,
    path: &CameraPath,
    rate: TickRate,
    aspect: f64,
    before: &Report,
    cancel: &AtomicBool,
    nudge_cap: u64,
) -> Vec<Fix> {
    let mut out = Vec::new();
    if before.is_clear() || before.too_long || path.keys().is_empty() {
        return out;
    }
    // Re-check a candidate over the whole path; keep it only if it clears.
    let offer = |out: &mut Vec<Fix>, kind: FixKind, path: CameraPath| {
        if let Some(report) = check_path_cancellable(bvh, &path, rate, aspect, cancel)
            && clears(before, &report)
        {
            out.push(Fix { kind, path, report });
            return true;
        }
        false
    };

    if let Some(p) = nudge_out(bvh, path, aspect, &mut Budget::new(nudge_cap, Some(cancel))) {
        offer(&mut out, FixKind::NudgeOut, p);
    }
    if path.keys().len() >= 2 && path.position_interp != DoubleInterp::Linear {
        let mut p = path.clone();
        p.position_interp = DoubleInterp::Linear;
        offer(&mut out, FixKind::Straighten, p);
    }
    let Some(ev) = path.evaluator(rate) else {
        return out;
    };
    let Some(f) = before.worst() else {
        return out;
    };
    let mid = ((f.start.0 + f.end.0) / 2.0).round() as i32;
    let at = |t: i32| ev.eval_tick(Tick::from_int(t));
    let Some(base) = at(mid) else {
        return out;
    };
    let with_key = |pos: [f64; 3]| {
        let mut p = path.clone();
        p.insert(CameraKey {
            tick: Tick::from_int(mid),
            pos,
            rot: base.rot,
            fov: base.fov,
        });
        p
    };
    for dz in LIFTS {
        if offer(
            &mut out,
            FixKind::LiftOver,
            with_key([base.pos[0], base.pos[1], base.pos[2] + dz]),
        ) {
            break;
        }
    }
    // Sideways, across the direction of travel in the ground plane.
    let (a, b) = (
        at(mid.saturating_sub(1)).unwrap_or(base),
        at(mid.saturating_add(1)).unwrap_or(base),
    );
    let (dx, dy) = (b.pos[0] - a.pos[0], b.pos[1] - a.pos[1]);
    let len = dx.hypot(dy);
    if len > 1e-6 {
        let side = [-dy / len, dx / len];
        'sides: for d in SIDES {
            for sign in [1.0, -1.0] {
                let pos = [
                    base.pos[0] + side[0] * d * sign,
                    base.pos[1] + side[1] * d * sign,
                    base.pos[2],
                ];
                if offer(&mut out, FixKind::GoAround, with_key(pos)) {
                    break 'sides;
                }
            }
        }
    }
    out
}

/// The path with every key that is too close to a surface pushed away, or
/// `None` if no key was. Every nearest-surface search spends `budget` (one
/// for the whole path); `None` too if it runs out or is cancelled.
fn nudge_out(bvh: &Bvh, path: &CameraPath, aspect: f64, budget: &mut Budget) -> Option<CameraPath> {
    let mut out = path.clone();
    let mut moved = false;
    for (i, key) in path.keys().iter().enumerate() {
        let want = wall::clearance(key.fov, aspect) as f32 + MARGIN;
        let mut pos = [key.pos[0] as f32, key.pos[1] as f32, key.pos[2] as f32];
        let mut changed = false;
        for _ in 0..4 {
            let near = bvh.nearest_within(pos, want - MARGIN * 0.5, SOLID, budget);
            // A search that ran out (or was cancelled) has only a partial
            // answer: no nudge is offered at all.
            if budget.stopped().is_some() {
                return None;
            }
            let Some(n) = near else {
                break;
            };
            let mut dir = [
                pos[0] - n.point[0],
                pos[1] - n.point[1],
                pos[2] - n.point[2],
            ];
            let l = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            if l > 1e-3 {
                dir = [dir[0] / l, dir[1] / l, dir[2] / l];
            } else {
                // On the surface: out along its normal.
                dir = n.normal;
                if dir == [0.0; 3] {
                    break;
                }
            }
            pos = [
                n.point[0] + dir[0] * want,
                n.point[1] + dir[1] * want,
                n.point[2] + dir[2] * want,
            ];
            changed = true;
        }
        if changed {
            let mut k = *key;
            k.pos = [f64::from(pos[0]), f64::from(pos[1]), f64::from(pos[2])];
            out.replace(i, k)?;
            moved = true;
        }
    }
    moved.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::Tri;
    use crate::interp::QuatInterp;
    use crate::wall::tests::{path, wall_at};
    use crate::wall::{GLASS, WALL};

    const RATE: TickRate = TickRate::CS2_DEMO;
    const ASPECT: f64 = 16.0 / 9.0;

    fn ticks(p: &CameraPath) -> Vec<f64> {
        p.keys().iter().map(|k| k.tick.0).collect()
    }

    fn kinds(fixes: &[Fix]) -> Vec<FixKind> {
        fixes.iter().map(|f| f.kind).collect()
    }

    /// Every offered fix keeps the original keys' ticks and is clear.
    fn assert_sound(bvh: &Bvh, original: &CameraPath, before: &Report, fixes: &[Fix]) {
        for f in fixes {
            for t in ticks(original) {
                assert!(ticks(&f.path).contains(&t), "{:?} lost tick {t}", f.kind);
            }
            let again = check_path(bvh, &f.path, RATE, ASPECT).unwrap();
            assert_eq!(again, f.report);
            assert!(clears(before, &again), "{:?}: {again:?}", f.kind);
            assert!(!again.crosses());
        }
    }

    /// A wall in x = 500 spanning y in ±`half_y`, z in ±`half_z`.
    fn slab(half_y: f32, half_z: f32) -> Vec<Tri> {
        let a = [500.0, -half_y, -half_z];
        let b = [500.0, half_y, -half_z];
        let c = [500.0, half_y, half_z];
        let d = [500.0, -half_y, half_z];
        vec![[a, b, c], [a, c, d]]
    }

    #[test]
    fn nudge_out_moves_a_key_off_the_wall() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [495.0, -200.0, 0.0]), (64, [495.0, 200.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(!before.is_clear());
        let fixes = candidates(&bvh, &p, RATE, ASPECT, &before);
        // Nudge out comes first; the extra-key fixes may follow because they
        // also cut the close-pass ticks.
        assert_eq!(fixes[0].kind, FixKind::NudgeOut);
        assert!(!kinds(&fixes).contains(&FixKind::Straighten));
        assert_sound(&bvh, &p, &before, &fixes);
        // 500 - clearance - margin, on the side it came from.
        let x = fixes[0].path.keys()[0].pos[0];
        assert!(x < 486.5 && x > 484.0, "{x}");
        assert!(fixes[0].report.is_clear());
    }

    /// Nudge out's nearest-surface search is budgeted like the check: a pile
    /// of coincident triangles beside a key that costs more than the budget
    /// gets no nudge offer (the other fixes are unchanged), and fix
    /// generation still returns.
    #[test]
    fn nudge_out_gives_up_when_its_search_runs_out_of_budget() {
        let copies = 1000;
        let tris: Vec<Tri> = (0..copies).flat_map(|_| wall_at(500.0, 2000.0)).collect();
        let bvh = Bvh::build(tris, vec![WALL; 2 * copies]);
        let p = path(&[(0, [495.0, -200.0, 0.0]), (64, [495.0, 200.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(!before.is_clear());
        let go = AtomicBool::new(false);
        // With room to search, the nudge is offered.
        let full = candidates_capped(&bvh, &p, RATE, ASPECT, &before, &go, MAX_CHECK_WORK);
        assert_eq!(kinds(&full).first(), Some(&FixKind::NudgeOut));
        // Out of budget: no nudge, everything else as before.
        let capped = candidates_capped(&bvh, &p, RATE, ASPECT, &before, &go, 100);
        assert!(
            !kinds(&capped).contains(&FixKind::NudgeOut),
            "{:?}",
            kinds(&capped)
        );
        assert_eq!(kinds(&capped), kinds(&full)[1..].to_vec());
        assert_sound(&bvh, &p, &before, &capped);
    }

    #[test]
    fn lift_over_a_low_wall() {
        let bvh = Bvh::build(slab(2000.0, 50.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(before.crosses());
        let fixes = candidates(&bvh, &p, RATE, ASPECT, &before);
        assert_eq!(kinds(&fixes), vec![FixKind::LiftOver], "{fixes:?}");
        assert_sound(&bvh, &p, &before, &fixes);
        assert_eq!(fixes[0].path.keys().len(), 3);
    }

    #[test]
    fn go_around_a_narrow_wall() {
        let bvh = Bvh::build(slab(100.0, 2000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        let fixes = candidates(&bvh, &p, RATE, ASPECT, &before);
        assert_eq!(kinds(&fixes), vec![FixKind::GoAround], "{fixes:?}");
        assert_sound(&bvh, &p, &before, &fixes);
        // The new key sits well off the wall's end, the smallest step that clears.
        let k = fixes[0].path.keys()[1];
        assert!(k.pos[1].abs() >= 128.0 && k.pos[1].abs() <= 384.0, "{k:?}");
    }

    #[test]
    fn nothing_is_offered_when_nothing_clears() {
        // A wall that is tall and wide: no fix gets round it.
        let bvh = Bvh::build(wall_at(500.0, 5000.0), vec![WALL; 2]);
        let p = path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(before.crosses());
        assert!(candidates(&bvh, &p, RATE, ASPECT, &before).is_empty());
        // And a clear path needs none.
        let q = path(&[(0, [0.0, 0.0, 0.0]), (100, [300.0, 0.0, 0.0])]);
        let clear = check_path(&bvh, &q, RATE, ASPECT).unwrap();
        assert!(candidates(&bvh, &q, RATE, ASPECT, &clear).is_empty());
    }

    #[test]
    fn glass_can_be_gone_round_too() {
        let bvh = Bvh::build(slab(100.0, 2000.0), vec![GLASS; 2]);
        let p = path(&[(0, [0.0, 0.0, 0.0]), (100, [1000.0, 0.0, 0.0])]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        let fixes = candidates(&bvh, &p, RATE, ASPECT, &before);
        assert_sound(&bvh, &p, &before, &fixes);
        assert!(!fixes.is_empty());
    }

    #[test]
    fn straighten_removes_a_cubic_overshoot() {
        let mut p = path(&[
            (0, [0.0, 0.0, 0.0]),
            (64, [5000.0, 0.0, 0.0]),
            (128, [5000.0, 5000.0, 0.0]),
            (192, [0.0, 5000.0, 0.0]),
        ]);
        p.position_interp = DoubleInterp::Cubic;
        p.rotation_interp = QuatInterp::SLinear;
        // How far past x = 5000 the spline swings.
        let ev = p.evaluator(RATE).unwrap();
        let top = (0..=192)
            .filter_map(|t| ev.eval_tick(Tick::from_int(t)))
            .map(|q| q.pos[0])
            .fold(f64::MIN, f64::max);
        assert!(top > 5040.0, "no overshoot to test with: {top}");
        let wall_x = (5000.0 + (top - 5000.0) / 2.0) as f32;
        let a = [wall_x, -1000.0, -1000.0];
        let b = [wall_x, 6000.0, -1000.0];
        let c = [wall_x, 6000.0, 1000.0];
        let d = [wall_x, -1000.0, 1000.0];
        let bvh = Bvh::build(vec![[a, b, c], [a, c, d]], vec![WALL; 2]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(before.crosses(), "{before:?}");
        let fixes = candidates(&bvh, &p, RATE, ASPECT, &before);
        assert!(kinds(&fixes).contains(&FixKind::Straighten), "{fixes:?}");
        assert_sound(&bvh, &p, &before, &fixes);
        let s = fixes
            .iter()
            .find(|f| f.kind == FixKind::Straighten)
            .unwrap();
        assert_eq!(s.path.position_interp, DoubleInterp::Linear);
        assert_eq!(s.path.keys(), p.keys());
    }

    #[test]
    fn clears_needs_no_crossing_and_no_more_near() {
        let near = |n: u32| Report {
            findings: vec![wall::Finding {
                hit: wall::Hit::Near,
                start: Tick::from_int(0),
                end: Tick::from_int(n as i32 - 1),
                closest: 1.0,
            }],
            checked: 100,
            nearest: Some(1.0),
            ..Report::default()
        };
        let cross = Report {
            findings: vec![wall::Finding {
                hit: wall::Hit::Wall,
                start: Tick::from_int(5),
                end: Tick::from_int(6),
                closest: 0.0,
            }],
            checked: 100,
            ..Report::default()
        };
        assert!(clears(&cross, &Report::default()));
        assert!(!clears(&cross, &cross));
        assert!(clears(&near(10), &Report::default()));
        assert!(clears(&near(10), &near(4)));
        assert!(!clears(&near(10), &near(10)));
        assert!(!clears(&near(10), &near(11)));
        assert!(!clears(&near(3), &cross));
    }

    #[test]
    fn a_fix_that_passes_closer_is_refused_even_with_fewer_near_ticks() {
        let at = |n: u32, d: f32| Report {
            findings: vec![wall::Finding {
                hit: wall::Hit::Near,
                start: Tick::from_int(0),
                end: Tick::from_int(n as i32 - 1),
                closest: d,
            }],
            checked: 100,
            nearest: Some(d),
            ..Report::default()
        };
        // Fewer close ticks, but the closest approach is 2 u, not 6 u.
        assert!(!clears(&at(10, 6.0), &at(4, 2.0)));
        // Fewer close ticks and no closer: offered.
        assert!(clears(&at(10, 6.0), &at(4, 6.0)));
        assert!(clears(&at(10, 6.0), &at(4, 9.0)));
        // A crossing path's fix is judged on crossing and the count only.
        let cross = Report {
            findings: vec![wall::Finding {
                hit: wall::Hit::Wall,
                start: Tick::from_int(5),
                end: Tick::from_int(6),
                closest: 0.0,
            }],
            checked: 100,
            ..Report::default()
        };
        assert!(clears(&cross, &Report::default()));
        // Too long: never.
        let long = Report {
            too_long: true,
            ..Report::default()
        };
        assert!(!clears(&cross, &long));
        assert!(!clears(&long, &Report::default()));
        // Inconclusive after: never accepted.
        let unsure = Report {
            inconclusive: true,
            ..Report::default()
        };
        assert!(!unsure.is_clear());
        assert!(!clears(&cross, &unsure));
    }

    #[test]
    fn a_path_too_long_to_check_gets_no_fixes() {
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        let p = path(&[
            (0, [0.0, 0.0, 0.0]),
            (wall::MAX_CHECK_TICKS as i32 + 10, [1000.0, 0.0, 0.0]),
        ]);
        let before = check_path(&bvh, &p, RATE, ASPECT).unwrap();
        assert!(before.too_long && !before.is_clear());
        assert!(candidates(&bvh, &p, RATE, ASPECT, &before).is_empty());
    }

    #[test]
    fn a_finding_at_the_edge_of_the_tick_range_offers_fixes_without_overflow() {
        // The fixes look one tick either side of the worst finding's middle;
        // at i32::MAX or i32::MIN that must saturate, not overflow.
        let bvh = Bvh::build(wall_at(500.0, 2000.0), vec![WALL; 2]);
        for edge in [i32::MAX, i32::MAX - 1, i32::MIN, i32::MIN + 1] {
            let (a, b) = if edge > 0 {
                (edge - 100, edge)
            } else {
                (edge, edge + 100)
            };
            let p = path(&[(a, [0.0, 0.0, 0.0]), (b, [1000.0, 0.0, 0.0])]);
            let report = Report {
                findings: vec![wall::Finding {
                    hit: wall::Hit::Wall,
                    start: Tick::from_int(edge),
                    end: Tick::from_int(edge),
                    closest: 0.0,
                }],
                checked: 100,
                ..Report::default()
            };
            // Only that nothing panics; whether a fix is offered is not the point.
            let _ = candidates(&bvh, &p, RATE, ASPECT, &report);
        }
    }
}
