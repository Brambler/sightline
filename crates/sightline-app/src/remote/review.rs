//! Measuring a path or a shot for an add-on (research §28): who is in
//! frame, how large, whether a wall or a smoke is in the way, whether the
//! camera goes through the map, and how abruptly it moves. The camera is the
//! one Sightline previews; players are the demo's positions as simple
//! bodies, so the reply says what was measured, what is estimated and what
//! wasn't looked at. Where a body falls is known only once it was captured.
//!
//! It runs inside a frame, so the samples are capped. Path walls come from
//! the wall check (`wall_check`), which proves a path clear or says it
//! couldn't; a follow camera or a draft is only sampled here and never called
//! clear.

use sightline_core::bvh::{Bvh, V3};
use sightline_core::impact::{self, passes};
use sightline_core::wall::{Hit, SOLID, WALL, clearance, inside_solid};
use sightline_core::wall_fix::FixKind;
use sightline_core::{CamPose, PathEvaluator, PovShot, Tick};
use sightline_demo::{EffectKind, KillEvent, PlayerPose, Timeline};
use sightline_remote::{
    AfterKill, BodyView, Coverage, Fall, Issue, IssueKind, Item, KillReview, Refusal,
    RefusalKind as K, Review, Seen, Sight, WallFix, WallState, Walls,
};

use super::dispatch::{
    Ctx, demo_range, evaluator, path_index, player_index, refuse, shot_index, shot_player, spread,
};
use super::draft::Draft;
use super::moments::weapon_out;
use crate::editor;
use crate::wall_check::{self, Status};

/// Most ticks looked at for who is in frame.
const VIEW_SAMPLES: usize = 400;
/// Most ticks looked at for how the camera moves.
const MOVE_SAMPLES: usize = 4096;
/// Most kills measured.
const MAX_KILLS: usize = 24;
/// Most stretches listed.
const MAX_ISSUES: usize = 24;
/// Before a kill, how long its victim should be held, seconds.
const HOLD: f64 = 0.5;
/// Shorter than this, seconds, isn't worth an issue.
const BRIEF: f64 = 0.25;
/// Stretches closer than this, seconds, are one.
const JOIN: f64 = 0.25;
/// A camera turning faster than this, degrees a second, is abrupt.
const FAST_TURN: f64 = 360.0;
/// A change of the camera's velocity greater than this, units a second,
/// within [`KINK`] is abrupt.
const JERK: f64 = 700.0;
/// Seconds.
const KINK: f64 = 1.0 / 16.0;
/// A body shorter than this share of the frame is small.
const SMALL: f64 = 0.08;
/// After a kill, when the body is looked at besides the end, seconds.
const BODY_LOOKS: [f64; 2] = [0.5, 1.0];
/// Most pictures suggested.
const LOOKS: usize = 16;

/// What the item's camera is.
enum Camera<'a> {
    Path(Box<PathEvaluator>, usize),
    Shot(&'a PovShot, u16),
}

impl Camera<'_> {
    fn at(&self, cx: &Ctx, tl: &Timeline, t: f64) -> Option<CamPose> {
        match self {
            Self::Path(e, _) => e.eval_tick(Tick::new(t)),
            Self::Shot(s, p) => cx.shot_pose(tl, s, *p, Tick::new(t)),
        }
    }

    /// The player whose own eyes this is.
    fn eyes(&self) -> Option<u16> {
        match self {
            Self::Shot(s, p) if !s.is_follow() => Some(*p),
            _ => None,
        }
    }
}

pub fn review(
    cx: &mut Ctx,
    item: Item,
    subject: Option<u16>,
    draft: Option<&Draft>,
) -> Result<Review, Refusal> {
    let mut out = measure(cx, item, subject, draft.is_some())?;
    if let Some(d) = draft {
        out.item = d.number(item);
        out.draft = true;
    }
    if out.pending {
        cx.want_geometry = true;
    }
    Ok(out)
}

fn measure(cx: &Ctx, item: Item, subject: Option<u16>, draft: bool) -> Result<Review, Refusal> {
    let tl = cx.demo()?;
    let subject = subject.map(|p| player_index(tl, p)).transpose()?;
    let (camera, a, b, subject) = match item {
        Item::Path(id) => {
            let i = path_index(cx.doc, id)?;
            let path = &cx.doc.paths[i];
            let e = evaluator(path, tl)?;
            let (a, b) = path
                .tick_range()
                .ok_or_else(|| Refusal::coded(K::Refused, "too_few_keys", "The path is empty."))?;
            (Camera::Path(Box::new(e), i), a.0, b.0, subject)
        }
        Item::Shot(id) => {
            let s = &cx.doc.shots[shot_index(cx.doc, id)?];
            let p = shot_player(tl, s)?;
            (Camera::Shot(s, p), s.start.0, s.end.0, subject.or(Some(p)))
        }
    };
    let (lo, hi) = demo_range(tl)?;
    if a < lo || b > hi {
        return refuse(
            K::Refused,
            "outside_demo",
            "It runs past the demo's first or last tick.",
        );
    }
    let rate = tl.tick_rate();
    let bvh = cx.facts.wall.and_then(|w| w.geometry()).map(|g| &g.bvh);
    let coming = cx.facts.wall.is_some_and(|w| w.geometry_coming());
    let look = Look {
        tl,
        bvh,
        aspect: f64::from(cx.doc.render.aspect()),
    };
    let eyes = camera.eyes();
    // Seen from their own eyes, a player isn't in the picture.
    let watched = subject.filter(|p| Some(*p) != eyes);
    let mut issues = Vec::new();

    let ticks = samples(a, b, VIEW_SAMPLES);
    let subject_view = watched.map(|p| {
        let seen: Vec<(f64, Option<Seen>)> = ticks
            .iter()
            .filter_map(|&t| {
                let body = look.body(p, t)?;
                Some((t, camera.at(cx, tl, t).map(|c| look.seen(&c, &body, t))))
            })
            .collect();
        subject_issues(&seen, rate.hz(), &mut issues);
        if seen.is_empty() {
            issues.push(Issue {
                kind: IssueKind::SubjectNotSeen,
                from: a as i64,
                to: b as i64,
                message: "The subject isn't alive anywhere in this stretch.".into(),
            });
        }
        coverage(&seen, bvh.is_some())
    });

    let kills: Vec<&KillEvent> = tl
        .kills
        .iter()
        .filter(|k| (a..=b).contains(&f64::from(k.tick)))
        .filter(|k| subject.is_none_or(|p| k.attacker == Some(p) || k.victim == Some(p)))
        .collect();
    let left_out = kills.len().saturating_sub(MAX_KILLS);
    let kills: Vec<KillReview> = kills
        .into_iter()
        .take(MAX_KILLS)
        .map(|k| {
            let r = kill(cx, &look, &camera, k, a);
            let why = match (r.victim, &r.victim_view) {
                // The subject's own death isn't one of their kills.
                (v, _) if v.is_some() && v == eyes => None,
                (_, None) => None,
                (_, Some(v)) if !v.in_frame => Some("isn't in frame"),
                (_, Some(v)) if v.sight == Sight::Blocked => Some("is behind a wall"),
                (_, Some(v)) if v.sight == Sight::Smoke => Some("is behind a smoke"),
                _ => None,
            };
            if let Some(why) = why {
                issues.push(Issue {
                    kind: IssueKind::KillNotSeen,
                    from: r.tick,
                    to: r.tick,
                    message: format!("The victim of the kill at tick {} {why}.", r.tick),
                });
            }
            r
        })
        .collect();

    let after = after_kill(cx, &look, &camera, a, b, watched, &mut issues);
    let after_cut = matches!(after, After::TooMuch);
    let after_kill = match after {
        After::Seen(a) => Some(a),
        After::Nothing | After::TooMuch => None,
    };

    moves(cx, &look, &camera, a, b, &mut issues);
    let walls = walls(cx, &look, &camera, a, b, draft, &mut issues);
    // A map on its way changes what is in the way of a player too.
    let sight_pending = coming && (watched.is_some() || !kills.is_empty() || after_kill.is_some());
    let pending = walls.state == WallState::Checking || sight_pending;

    issues.sort_by(|x, y| x.kind.cmp(&y.kind).then(x.from.cmp(&y.from)));
    let more = issues.len().saturating_sub(MAX_ISSUES);
    issues.truncate(MAX_ISSUES);
    let mut not_checked = vec![
        "Crouching, leaning and gun positions, other players' bodies in the way, doors and \
         breakable props, fire, dust and lighting."
            .to_string(),
    ];
    if bvh.is_none() {
        not_checked.push(if coming {
            "Walls: the map is still being read.".into()
        } else {
            "Walls between the camera and players: no map geometry is loaded.".into()
        });
    }
    if after_cut {
        not_checked.push("The body after the kill: too much of the map is around it.".into());
    }
    if let Some(k) = after_kill.as_ref().filter(|k| k.fall == Fall::None) {
        let captured = (cx.facts.bodies).is_some_and(|b| b.find(k.victim, k.kill as i32).is_some());
        let human = (tl.players.get(usize::from(k.victim))).is_some_and(|p| p.steamid.is_some());
        not_checked.push(
            if captured {
                "Where the body falls: the capture from CS2 doesn't reach the ticks looked at."
            } else if human {
                "Where the body falls: a demo doesn't hold it, so it isn't known until the user \
                 captures the body in CS2."
            } else {
                "Where the body falls: a demo doesn't hold it, and a bot's can't be captured."
            }
            .into(),
        );
    }
    if left_out > 0 {
        not_checked.push(format!("{left_out} more kills in this stretch."));
    }
    if more > 0 {
        not_checked.push(format!("{more} smaller issues aren't listed."));
    }
    let step = if ticks.len() > 1 {
        ticks[1] - ticks[0]
    } else {
        0.0
    };
    let mut measured = vec![
        format!(
            "Player positions, eye heights and kills from the demo, looked at every {} \
             tick(s), through the camera Sightline previews.",
            step.max(1.0).round()
        ),
        format!(
            "The camera's own motion: an abrupt move turns faster than {FAST_TURN} degrees a \
             second or changes speed by more than {JERK} units a second at once."
        ),
    ];
    let estimated = vec![
        "Bodies are a box around the eye height; \"in sight\" tests three points of it \
         (head, chest, legs) against the map."
            .to_string(),
        "A smoke is a ball where it popped, without its growth, fading or holes.".into(),
    ];
    if after_kill
        .as_ref()
        .is_some_and(|k| k.fall == Fall::Captured)
    {
        measured.push(
            "The body after the kill, as it fell once in CS2: in a recording it can end up \
             elsewhere."
                .into(),
        );
    }
    Ok(Review {
        guard: cx.guard(),
        item: Some(item),
        draft: false,
        start: a as i64,
        end: b as i64,
        seconds: rate.ticks_in(1.0).recip() * (b - a),
        subject,
        subject_view,
        look_at: look_at(a, b, &kills, rate.hz()),
        kills,
        walls,
        issues,
        measured,
        estimated,
        not_checked,
        pending,
        after_kill,
    })
}

/// What [`after_kill`] found.
enum After {
    /// No kill with time after it.
    Nothing,
    TooMuch,
    Seen(AfterKill),
}

/// Whether a captured body stays in the picture after the item's kill: the impact
/// shot's own, else the subject's death, else the last one.
fn after_kill(
    cx: &Ctx,
    look: &Look,
    camera: &Camera,
    a: f64,
    b: f64,
    watched: Option<u16>,
    issues: &mut Vec<Issue>,
) -> After {
    let tl = look.tl;
    let inside = |k: &KillEvent| {
        let t = f64::from(k.tick);
        a <= t && t < b && k.victim.is_some() && k.victim != camera.eyes()
    };
    let own = match camera {
        Camera::Path(_, i) => cx.doc.paths[*i].impact(),
        Camera::Shot(..) => None,
    }
    .and_then(|i| sightline_demo::impact::kill_at(tl, i.kill, i.victim))
    .filter(|&k| inside(&tl.kills[k]));
    let last = |by: &dyn Fn(&KillEvent) -> bool| tl.kills.iter().rposition(|k| inside(k) && by(k));
    // A POV shot's subject is its own player, whose kills these are.
    let subject = watched.or(camera.eyes());
    let k = own
        .or_else(|| last(&|k| watched.is_some() && k.victim == watched))
        .or_else(|| last(&|k| subject.is_none() || k.attacker == subject));
    let Some(k) = k else { return After::Nothing };
    let kill = &tl.kills[k];
    let Some(victim) = kill.victim else {
        return After::Nothing;
    };

    let mut work = cx.work.borrow_mut();
    let hz = tl.tick_rate().hz();
    let died = f64::from(kill.tick);
    let end = b.min(f64::from(editor::body_end(tl, kill.tick))).floor();
    let mut ticks: Vec<f64> = BODY_LOOKS.iter().map(|s| (died + s * hz).round()).collect();
    ticks.push(end);
    ticks.retain(|t| *t > died && *t <= end);
    ticks.dedup();

    let mut at = Vec::new();
    for t in ticks {
        let Some(c) = camera.at(cx, tl, t) else {
            continue;
        };
        let body = (cx.facts.bodies).and_then(|b| crate::impact::body_at(b, kill, t));
        let Some(body) = body else { continue };
        if let Some(m) = impact::measure(&c, &body, look.bvh, look.aspect, &mut work) {
            let smoked = (body.iter().filter(|p| look.smoke_between(c.pos, **p, t))).count();
            at.push((t, m, 2 * smoked > body.len()));
        }
    }
    if work.stopped().is_some() {
        return After::TooMuch;
    }

    // Judged only where the body is what the shot is about.
    let about = own.is_some() || watched == Some(victim);
    if let Some(&(t, m, smoked)) = at.last().filter(|_| about) {
        let why = if m.in_frame < 0.5 {
            Some((IssueKind::SubjectNotSeen, "is mostly out of frame"))
        } else if m.blocked.is_some_and(|b| b > 0.5) {
            Some((IssueKind::SubjectNotSeen, "is mostly behind a wall"))
        } else if smoked {
            Some((IssueKind::SubjectNotSeen, "is mostly behind a smoke"))
        } else if !m.is_large_enough() {
            Some((IssueKind::SubjectSmall, "is small in the frame"))
        } else {
            None
        };
        // A captured body can be gone before the item's end.
        let when = if t < end {
            format!("{:.1} s after the kill", (t - died) / hz)
        } else {
            "at the end".into()
        };
        if let Some((kind, why)) = why {
            issues.push(Issue {
                kind,
                from: i64::from(kill.tick),
                to: end as i64,
                message: format!("The body {why} {when}."),
            });
        }
    }
    After::Seen(AfterKill {
        kill: i64::from(kill.tick),
        victim,
        // Only what was measured counts: a capture with no view isn't one.
        fall: if at.is_empty() {
            Fall::None
        } else {
            Fall::Captured
        },
        at: at
            .into_iter()
            .map(|(t, m, _)| BodyView {
                tick: t as i64,
                in_frame: m.in_frame,
                width: m.width,
                blocked: m.blocked,
            })
            .collect(),
    })
}

/// Whole-ish ticks from `a` to `b`, both included, at most `most`.
fn samples(a: f64, b: f64, most: usize) -> Vec<f64> {
    let step = ((b - a) / (most.max(2) - 1) as f64).ceil().max(1.0);
    let mut out = Vec::new();
    let mut t = a;
    while t < b {
        out.push(t);
        t += step;
    }
    out.push(b);
    out
}

/// A player's body as measured: their feet and how high their eyes are.
#[derive(Clone, Copy)]
struct Standing {
    pos: [f64; 3],
    eye: f64,
}

struct Look<'a> {
    tl: &'a Timeline,
    bvh: Option<&'a Bvh>,
    aspect: f64,
}

fn v3(p: [f64; 3]) -> V3 {
    p.map(|v| v as f32)
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn length(d: [f64; 3]) -> f64 {
    d[0].hypot(d[1]).hypot(d[2])
}

impl Look<'_> {
    fn body(&self, player: u16, t: f64) -> Option<Standing> {
        let mut poses: Vec<PlayerPose> = Vec::new();
        self.tl.players_at(Tick::new(t), &mut poses);
        poses
            .iter()
            .find(|p| p.player == player && p.alive)
            .map(|p| Standing {
                pos: p.pos,
                eye: p.eye_height,
            })
    }

    /// The last body of a player killed at `kill`, at `t` or just before.
    fn body_before(&self, player: u16, t: f64) -> Option<Standing> {
        (0..=8).find_map(|n| self.body(player, t - f64::from(n)))
    }

    /// Where a point is in the frame: 0,0 is the top left, 1,1 the bottom
    /// right. `None` behind the camera. Source space throughout: the camera
    /// looks along its +X, with +Y left and +Z up.
    fn project(&self, c: &CamPose, p: [f64; 3]) -> Option<[f64; 2]> {
        c.project(p, self.aspect)
    }

    fn seen(&self, c: &CamPose, b: &Standing, t: f64) -> Seen {
        let up = |share: f64| [b.pos[0], b.pos[1], b.pos[2] + b.eye * share];
        let (head, chest, legs) = (up(1.0), up(0.7), up(0.3));
        let inside = |p: Option<[f64; 2]>| {
            p.is_some_and(|[x, y]| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y))
        };
        let in_frame = inside(self.project(c, head)) || inside(self.project(c, chest));
        Seen {
            in_frame,
            at: self.project(c, up(0.55)),
            height: self.height(c, b),
            distance: length(sub(head, c.pos)),
            sight: self.sight(c.pos, [head, chest, legs], t),
        }
    }

    /// The height of the body's box in the frame, as a share of the frame's.
    fn height(&self, c: &CamPose, b: &Standing) -> f64 {
        let (mut top, mut bottom) = (f64::INFINITY, f64::NEG_INFINITY);
        for x in [-16.0, 16.0] {
            for y in [-16.0, 16.0] {
                for z in [0.0, b.eye + 8.0] {
                    let p = [b.pos[0] + x, b.pos[1] + y, b.pos[2] + z];
                    if let Some([_, v]) = self.project(c, p) {
                        top = top.min(v);
                        bottom = bottom.max(v);
                    }
                }
            }
        }
        // Only the part inside the frame shows.
        (bottom.min(1.0) - top.max(0.0)).max(0.0)
    }

    fn smoke_between(&self, from: [f64; 3], to: [f64; 3], t: f64) -> bool {
        self.tl.effects_at(Tick::new(t)).any(|e| {
            e.kind == EffectKind::Smoke
                && passes(from, to, e.pos.map(f64::from), crate::scene::SMOKE_RADIUS)
        })
    }

    fn sight(&self, from: [f64; 3], points: [[f64; 3]; 3], t: f64) -> Sight {
        let smoke = self.smoke_between(from, points[0], t);
        let Some(bvh) = self.bvh else {
            return if smoke { Sight::Smoke } else { Sight::Unknown };
        };
        // Glass and fences can be seen through.
        let hidden = points
            .iter()
            .filter(|p| bvh.segment_kinds(v3(from), v3(**p), WALL) & WALL != 0)
            .count();
        match hidden {
            3 => Sight::Blocked,
            _ if smoke => Sight::Smoke,
            0 => Sight::Clear,
            _ => Sight::Partly,
        }
    }
}

fn visible(s: &Seen) -> bool {
    s.in_frame && !matches!(s.sight, Sight::Blocked | Sight::Smoke)
}

fn coverage(seen: &[(f64, Option<Seen>)], map: bool) -> Coverage {
    let n = seen.len().max(1) as f64;
    let framed: Vec<&Seen> = seen
        .iter()
        .filter_map(|(_, s)| s.as_ref())
        .filter(|s| s.in_frame)
        .collect();
    let heights = framed.iter().map(|s| s.height);
    let height = if framed.is_empty() {
        [0.0, 0.0]
    } else {
        [
            heights.clone().fold(f64::INFINITY, f64::min),
            heights.fold(0.0, f64::max),
        ]
    };
    Coverage {
        in_frame: framed.len() as f64 / n,
        in_sight: map.then(|| framed.iter().filter(|s| visible(s)).count() as f64 / n),
        height,
    }
}

/// Runs of ticks that are bad, joined over short gaps; brief ones dropped.
fn stretches(ticks: impl Iterator<Item = (f64, bool)>, hz: f64, least: f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for t in ticks.filter_map(|(t, bad)| bad.then_some(t)) {
        match out.last_mut() {
            Some((_, end)) if t - *end <= JOIN * hz => *end = t,
            _ => out.push((t, t)),
        }
    }
    out.retain(|(a, b)| b - a >= least * hz);
    out
}

fn subject_issues(seen: &[(f64, Option<Seen>)], hz: f64, issues: &mut Vec<Issue>) {
    let mut add = |kind, message: &str, bad: &dyn Fn(&Option<Seen>) -> bool| {
        for (a, b) in stretches(seen.iter().map(|(t, s)| (*t, bad(s))), hz, BRIEF) {
            issues.push(Issue {
                kind,
                from: a as i64,
                to: b as i64,
                message: message.to_string(),
            });
        }
    };
    add(
        IssueKind::SubjectNotSeen,
        "The subject isn't in frame.",
        &|s| s.is_none_or(|s| !s.in_frame),
    );
    add(
        IssueKind::SubjectNotSeen,
        "A wall or a smoke is between the camera and the subject.",
        &|s| s.is_some_and(|s| s.in_frame && !visible(&s)),
    );
    add(
        IssueKind::SubjectSmall,
        "The subject is very small in the frame.",
        &|s| s.is_some_and(|s| s.in_frame && s.height < SMALL),
    );
}

fn kill(cx: &Ctx, look: &Look, camera: &Camera, k: &KillEvent, start: f64) -> KillReview {
    let hz = look.tl.tick_rate().hz();
    // The victim is dead at the kill's own tick.
    let t = (f64::from(k.tick) - 1.0).max(start);
    let view = |who: Option<u16>, t: f64| -> Option<Seen> {
        let who = who.filter(|w| Some(*w) != camera.eyes())?;
        let body = look.body_before(who, t)?;
        Some(look.seen(&camera.at(cx, look.tl, t)?, &body, t))
    };
    let from = (t - HOLD * hz).max(start);
    let held: Vec<bool> = samples(from, t, 16)
        .into_iter()
        .filter_map(|t| view(k.victim, t))
        .map(|s| visible(&s))
        .collect();
    KillReview {
        tick: i64::from(k.tick),
        attacker: k.attacker,
        victim: k.victim,
        weapon: weapon_out(&k.weapon),
        victim_view: view(k.victim, t),
        attacker_view: view(k.attacker, t),
        victim_held: (!held.is_empty())
            .then(|| held.iter().filter(|v| **v).count() as f64 / held.len() as f64),
    }
}

/// Where the camera turns or changes speed too fast to look smooth.
fn moves(cx: &Ctx, look: &Look, camera: &Camera, a: f64, b: f64, issues: &mut Vec<Issue>) {
    // The player's own eyes move as they moved.
    if camera.eyes().is_some() {
        return;
    }
    let rate = look.tl.tick_rate();
    let hz = rate.hz();
    let list: Vec<(f64, CamPose)> = samples(a, b, MOVE_SAMPLES)
        .into_iter()
        .filter_map(|t| Some((t, camera.at(cx, look.tl, t)?)))
        .collect();
    let mut worst = (0.0_f64, 0.0_f64);
    let mut bad = Vec::new();
    let gap = ((KINK * hz) as usize).max(1);
    let velocity = |i: usize| -> Option<[f64; 3]> {
        let ((t0, p), (t1, q)) = (list.get(i)?, list.get(i + 1)?);
        let s = (t1 - t0) / hz;
        Some(sub(q.pos, p.pos).map(|v| v / s))
    };
    for i in 0..list.len().saturating_sub(1) {
        let ((t0, p), (t1, q)) = (&list[i], &list[i + 1]);
        let dot = p.rot.dot(q.rot).abs().min(1.0);
        let turn = 2.0 * dot.acos().to_degrees() * hz / (t1 - t0);
        let jerk = velocity(i)
            .zip(velocity(i + gap))
            .map_or(0.0, |(v, w)| length(sub(w, v)));
        if turn > FAST_TURN || jerk > JERK {
            worst = (worst.0.max(turn), worst.1.max(jerk));
            bad.push((*t0, turn, jerk));
        }
    }
    for (from, to) in stretches(bad.iter().map(|(t, ..)| (*t, true)), hz, 0.0) {
        let within = bad.iter().filter(|(t, ..)| (from..=to).contains(t));
        let (turn, jerk) = within.fold((0.0_f64, 0.0_f64), |m, (_, t, j)| {
            (m.0.max(*t), m.1.max(*j))
        });
        let what = if turn > FAST_TURN {
            format!("The camera turns up to {turn:.0} degrees a second.")
        } else {
            format!("The camera's speed changes by {jerk:.0} units a second at once.")
        };
        let advice = match camera {
            Camera::Shot(..) => " More smoothing calms it.",
            Camera::Path(..) => " Cubic smoothing or keys further apart calm it.",
        };
        issues.push(Issue {
            kind: IssueKind::AbruptMove,
            from: from as i64,
            to: (to + 1.0).min(b) as i64,
            message: what + advice,
        });
    }
}

fn walls(
    cx: &Ctx,
    look: &Look,
    camera: &Camera,
    a: f64,
    b: f64,
    draft: bool,
    issues: &mut Vec<Issue>,
) -> Walls {
    let not = |note: &str| Walls {
        state: WallState::NotChecked,
        note: note.into(),
        fixes: Vec::new(),
    };
    let checking = |note: &str| Walls {
        state: WallState::Checking,
        note: note.into(),
        fixes: Vec::new(),
    };
    let Some(wall) = cx.facts.wall else {
        return not("The wall check isn't running.");
    };
    match camera {
        // The wall check only knows the project's paths.
        Camera::Path(_, i) if !draft => {
            let path = &cx.doc.paths[*i];
            match wall.status(*i, path, look.tl.tick_rate()) {
                Status::Off => not("The wall check isn't running."),
                Status::NoMap { waiting: true } => checking("The map is still loading."),
                Status::NoMap { waiting: false } => {
                    not("No map is loaded, so walls can't be checked.")
                }
                Status::Loading => checking("The map's walls are being read."),
                Status::Checking => checking("The path is being checked."),
                Status::Unusable(_) => not("The map's walls couldn't be read."),
                Status::TooFewKeys => not("The path has too few keys to play."),
                Status::TooLong => not(wall_check::TOO_LONG),
                Status::Inconclusive(p) => {
                    not(&format!("Nothing found, but {}: {}", p.note, p.reason))
                }
                Status::Clear(basis) => Walls {
                    state: WallState::Clear,
                    note: format!("{}.", wall_check::basis_text(basis)),
                    fixes: Vec::new(),
                },
                Status::Found(basis, _, partial) => {
                    let check = wall.fresh(*i, path);
                    for bad in check.iter().flat_map(|c| &c.bad) {
                        let f = &bad.finding;
                        let (kind, message) = match f.hit {
                            Hit::Wall => (
                                IssueKind::ThroughWall,
                                "The camera goes through a wall.".into(),
                            ),
                            Hit::Glass => (
                                IssueKind::ThroughWall,
                                "The camera goes through glass or a fence.".into(),
                            ),
                            Hit::Near => (
                                IssueKind::CloseToWall,
                                format!(
                                    "The camera comes within {:.0} units of a wall and may cut \
                                     into it.",
                                    f.closest
                                ),
                            ),
                        };
                        issues.push(Issue {
                            kind,
                            from: f.start.0 as i64,
                            to: f.end.0 as i64,
                            message,
                        });
                    }
                    let partial =
                        partial.map_or_else(String::new, |p| format!(" {}: {}.", p.note, p.reason));
                    Walls {
                        state: WallState::Problems,
                        note: format!("{}.{partial}", wall_check::basis_text(basis)),
                        fixes: check
                            .iter()
                            .flat_map(|c| &c.offers)
                            .map(|o| match o.fix.kind {
                                FixKind::NudgeOut => WallFix::NudgeOut,
                                FixKind::Straighten => WallFix::Straighten,
                                FixKind::LiftOver => WallFix::LiftOver,
                                FixKind::GoAround => WallFix::GoAround,
                            })
                            .collect(),
                    }
                }
            }
        }
        Camera::Shot(s, _) if !s.is_follow() => {
            not("The camera is the player's own eyes, which don't go through walls.")
        }
        Camera::Shot(..) | Camera::Path(..) => {
            let Some(g) = wall.geometry() else {
                return if wall.geometry_coming() {
                    checking("The map's walls are being read.")
                } else {
                    not("No map geometry is loaded, so walls can't be checked.")
                };
            };
            let found = sampled_walls(cx, look, camera, &g.bvh, a, b);
            let state = if found.is_empty() {
                WallState::NothingFound
            } else {
                WallState::Problems
            };
            issues.extend(found);
            Walls {
                state,
                note: format!(
                    "{}, at sample points only{}.",
                    wall_check::basis_text(g.source),
                    match camera {
                        Camera::Path(..) => "; a path in the project is checked in full",
                        Camera::Shot(..) => "",
                    }
                ),
                fixes: Vec::new(),
            }
        }
    }
}

/// A follow camera's or a draft's walls, sampled: does it cross a surface, sit inside a
/// solid, or come within the near plane's reach of one?
fn sampled_walls(cx: &Ctx, look: &Look, camera: &Camera, bvh: &Bvh, a: f64, b: f64) -> Vec<Issue> {
    let hz = look.tl.tick_rate().hz();
    let list: Vec<(f64, CamPose)> = samples(a, b, VIEW_SAMPLES)
        .into_iter()
        .filter_map(|t| Some((t, camera.at(cx, look.tl, t)?)))
        .collect();
    let through = list.iter().enumerate().map(|(i, (t, c))| {
        let crosses = i > 0 && bvh.segment_kinds(v3(list[i - 1].1.pos), v3(c.pos), SOLID) != 0;
        (*t, crosses || inside_solid(bvh, v3(c.pos)))
    });
    let mut issues: Vec<Issue> = stretches(through, hz, 0.0)
        .into_iter()
        .map(|(from, to)| Issue {
            kind: IssueKind::ThroughWall,
            from: from as i64,
            to: to as i64,
            message: match camera {
                Camera::Shot(..) => {
                    "The camera goes through a wall. A closer or higher framing may avoid it."
                }
                Camera::Path(..) => "The camera goes through a wall.",
            }
            .into(),
        })
        .collect();
    let near = list.iter().map(|(t, c)| {
        let reach = clearance(c.fov, look.aspect) as f32;
        (*t, bvh.nearest(v3(c.pos), reach, SOLID).is_some())
    });
    issues.extend(
        stretches(near, hz, 0.0)
            .into_iter()
            .map(|(from, to)| Issue {
                kind: IssueKind::CloseToWall,
                from: from as i64,
                to: to as i64,
                message: "The camera is so close to a wall that it may cut into it.".into(),
            }),
    );
    issues
}

/// Ticks worth a picture: before, at and after each kill, or spread over the
/// item.
fn look_at(a: f64, b: f64, kills: &[KillReview], hz: f64) -> Vec<f64> {
    if kills.is_empty() {
        return spread(a, b, 6);
    }
    let around: &[f64] = match kills.len() {
        0..=5 => &[-0.5, 0.0, 0.25],
        6..=8 => &[-0.25, 0.0],
        _ => &[0.0],
    };
    let mut out: Vec<f64> = kills
        .iter()
        .flat_map(|k| {
            // The tick before the kill still shows the victim.
            around
                .iter()
                .map(|s| (k.tick as f64 - 1.0 + (s * hz).round()).clamp(a, b))
        })
        .collect();
    out.sort_by(f64::total_cmp);
    out.dedup();
    out.truncate(LOOKS);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use sightline_core::wall::GLASS;
    use sightline_core::{QEulerAngles, Quaternion, coords};

    fn empty() -> Timeline {
        Timeline::new(
            sightline_demo::DemoInfo::default(),
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        )
    }

    fn cam(pos: [f64; 3], pitch: f64, yaw: f64, roll: f64, fov: f64) -> CamPose {
        CamPose {
            pos,
            rot: Quaternion::from_euler(QEulerAngles::new(pitch, yaw, roll)),
            fov,
        }
    }

    /// Where the measuring says a point is, is where the renderer draws it.
    #[test]
    fn a_point_is_measured_where_it_is_drawn() {
        let tl = empty();
        let aspect = 16.0 / 9.0;
        let look = Look {
            tl: &tl,
            bvh: None,
            aspect,
        };
        let c = cam([100.0, -50.0, 80.0], 12.0, 35.0, 8.0, 80.0);
        for p in [
            [400.0, 150.0, 60.0],
            [500.0, 300.0, 200.0],
            [300.0, 20.0, 0.0],
        ] {
            let shown = crate::camera::shown_from_source(c.pos, c.rot, c.fov);
            let [x, y, z] = coords::source_to_world(p).map(|v| v as f32);
            let v = shown.rot.inverse() * (Vec3::new(x, y, z) - shown.pos);
            let t = (shown.fov / 2.0).tan();
            let want = [
                f64::from(0.5 + v.x / -v.z / (t * aspect as f32) / 2.0),
                f64::from(0.5 - v.y / -v.z / t / 2.0),
            ];
            let got = look.project(&c, p).unwrap();
            for (g, w) in got.iter().zip(want) {
                assert!((g - w).abs() < 1e-3, "{got:?} {want:?}");
            }
        }
        assert!(look.project(&c, [0.0, -200.0, 80.0]).is_none(), "behind");
    }

    #[test]
    fn walls_hide_and_glass_doesnt() {
        let tl = empty();
        // Across the line of sight at x = 50, from z 40 up: it hides the
        // head and the chest, not the legs.
        let square = |low: f32| {
            let (a, b) = ([50.0, -99.0, low], [50.0, 99.0, low]);
            let (c, d) = ([50.0, 99.0, 999.0], [50.0, -99.0, 999.0]);
            vec![[a, b, c], [a, c, d]]
        };
        let sight = |low: f32, kind: u8| {
            let bvh = Bvh::build(square(low), vec![kind; 2]);
            let look = Look {
                tl: &tl,
                bvh: Some(&bvh),
                aspect: 1.0,
            };
            let body = Standing {
                pos: [100.0, 0.0, 0.0],
                eye: 64.0,
            };
            look.seen(&cam([0.0, 0.0, 40.0], 0.0, 0.0, 0.0, 90.0), &body, 0.0)
        };
        assert_eq!(sight(-99.0, WALL).sight, Sight::Blocked);
        assert_eq!(sight(35.0, WALL).sight, Sight::Partly);
        assert_eq!(sight(200.0, WALL).sight, Sight::Clear);
        assert_eq!(sight(-99.0, GLASS).sight, Sight::Clear);
        let s = sight(200.0, WALL);
        assert!(s.in_frame && s.height > 0.3 && s.height < 0.6, "{s:?}");
        assert!((s.distance - 100.0).abs() < 5.0, "{s:?}");
    }

    #[test]
    fn stretches_join_over_gaps_and_drop_the_brief() {
        let bad = |ts: &[i32]| {
            let ts = ts.to_vec();
            (0..200).map(move |t| (f64::from(t), ts.contains(&t)))
        };
        let run: Vec<i32> = (10..40).filter(|t| *t != 20).collect();
        assert_eq!(stretches(bad(&run), 64.0, BRIEF), [(10.0, 39.0)]);
        assert!(stretches(bad(&[10, 11]), 64.0, BRIEF).is_empty());
        assert_eq!(stretches(bad(&[10, 100]), 64.0, 0.0).len(), 2);
    }

    #[test]
    fn samples_keep_both_ends_and_the_cap() {
        assert_eq!(samples(1.0, 3.0, 400), [1.0, 2.0, 3.0]);
        let s = samples(100.0, 9100.5, 400);
        assert!(s.len() <= 401 && s[0] == 100.0 && *s.last().unwrap() == 9100.5);
    }

    #[test]
    fn pictures_go_where_the_kills_are() {
        let kill = |tick| KillReview {
            tick,
            attacker: None,
            victim: None,
            weapon: "awp".into(),
            victim_view: None,
            attacker_view: None,
            victim_held: None,
        };
        let ticks = look_at(500.0, 800.0, &[kill(600), kill(800)], 64.0);
        assert_eq!(ticks, [567.0, 599.0, 615.0, 767.0, 799.0, 800.0]);
        assert_eq!(look_at(0.0, 100.0, &[], 64.0).len(), 6);
        let many: Vec<_> = (1..=24).map(|i| kill(i * 100)).collect();
        assert_eq!(look_at(0.0, 3000.0, &many, 64.0).len(), LOOKS);
    }
}
