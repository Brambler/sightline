//! What a renderer can't show of a shot, and when.
//!
//! A demo holds no animation, so an add-on may leave out deaths, shots or
//! jumps (`lacks` in its manifest). [`find`] names those moments, so the
//! panel warns only about a shot that has one. A shot fired is known only
//! from the kill it made: the timeline holds no others.

use sightline_core::Tick;
use sightline_core::bvh::Bvh;
use sightline_core::coords::source_fov_to_vertical;
use sightline_core::path::CamPose;
use sightline_core::quat::Quaternion;
use sightline_core::wall::WALL;
use sightline_demo::{PlayerPose, Team, Timeline};

/// How often jumps are looked for, per second.
const LOOKS: f64 = 8.0;
/// The most looks for one shot; a longer one is looked at less often.
const MAX_LOOKS: f64 = 400.0;
/// A jump rises at least this far over [`JUMP_SECS`], Source units: a step
/// down or a ledge doesn't count. (A CS2 jump peaks at about 54.)
const JUMP_RISE: f64 = 24.0;
const JUMP_SECS: f64 = 0.25;
/// Half a standing player, Source units.
const HALF_BODY: f64 = 36.0;
/// A player smaller than this share of the picture's height isn't noticed.
const MIN_HEIGHT: f64 = 0.05;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Dies,
    Shoots,
    Jumps,
}

impl What {
    /// As in a manifest's `lacks`.
    pub fn word(self) -> &'static str {
        match self {
            What::Dies => "deaths",
            What::Shoots => "shots",
            What::Jumps => "jumps",
        }
    }

    fn one(self) -> &'static str {
        match self {
            What::Dies => "death",
            What::Shoots => "gunshot",
            What::Jumps => "jump",
        }
    }

    /// Several of them, to the player.
    fn many(self) -> &'static str {
        match self {
            // "Shots" are camera shots everywhere else.
            What::Shoots => "gunshots",
            other => other.word(),
        }
    }
}

/// Something a player in view does, seconds into the shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub what: What,
    pub at: f64,
}

/// The first death, shot and jump in view between `start` and `end`, in time
/// order. `walls`, when the map's geometry is loaded, leaves out what happens
/// behind one.
pub fn find(
    tl: &Timeline,
    (start, end): (Tick, Tick),
    aspect: f64,
    walls: Option<&Bvh>,
    mut camera: impl FnMut(Tick) -> Option<CamPose>,
) -> Vec<Moment> {
    let rate = tl.tick_rate();
    let mut out: Vec<Moment> = Vec::new();
    if !(start.0.is_finite() && end.0 > start.0) {
        return out;
    }
    let mut poses: Vec<PlayerPose> = Vec::new();
    let mut seen = |tick: Tick, p: &PlayerPose| {
        camera(tick).is_some_and(|c| in_view(&c, p, aspect) && !hidden(walls, &c, p))
    };
    let seconds = |tick: Tick| rate.seconds(tick - start.0);

    for kill in &tl.kills {
        let tick = Tick::new(f64::from(kill.tick));
        if tick < start || tick > end {
            continue;
        }
        // The victim is already dead on the kill's own tick.
        tl.players_at(Tick::new((tick.0 - 1.0).max(start.0)), &mut poses);
        for (who, what) in [(kill.victim, What::Dies), (kill.attacker, What::Shoots)] {
            let fired = what == What::Dies || is_gun(&kill.weapon);
            if !fired || out.iter().any(|m| m.what == what) {
                continue;
            }
            let there = poses.iter().find(|p| Some(p.player) == who && p.alive);
            if there.is_some_and(|p| seen(tick, p)) {
                out.push(Moment {
                    what,
                    at: seconds(tick),
                });
            }
        }
    }

    let step = (rate.hz() / LOOKS).max((end.0 - start.0) / MAX_LOOKS);
    let mut later: Vec<PlayerPose> = Vec::new();
    let mut tick = start;
    'looks: while tick <= end {
        tl.players_at(tick, &mut poses);
        if poses.iter().any(|p| p.alive && p.airborne) {
            let before = Tick::new(tick.0 - JUMP_SECS * rate.hz());
            tl.players_at(before, &mut later);
            for p in poses.iter().filter(|p| p.alive && p.airborne) {
                let rose = later
                    .iter()
                    .any(|q| q.player == p.player && q.alive && p.pos[2] - q.pos[2] >= JUMP_RISE);
                if p.team != Team::None && rose && seen(tick, p) {
                    out.push(Moment {
                        what: What::Jumps,
                        at: seconds(tick),
                    });
                    break 'looks;
                }
            }
        }
        tick = Tick::new(tick.0 + step);
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// awpy's names for what kills without a shot from a gun.
fn is_gun(weapon: &str) -> bool {
    !(weapon.is_empty()
        || weapon.contains("knife")
        || weapon.contains("bayonet")
        || weapon.contains("grenade")
        || matches!(
            weapon,
            "inferno" | "molotov" | "world" | "planted_c4" | "c4" | "flashbang" | "decoy"
        ))
}

fn middle(p: &PlayerPose) -> [f64; 3] {
    [p.pos[0], p.pos[1], p.pos[2] + HALF_BODY]
}

/// Whether the middle of the player is in the picture and large enough.
fn in_view(c: &CamPose, p: &PlayerPose, aspect: f64) -> bool {
    let m = middle(p);
    let d = [m[0] - c.pos[0], m[1] - c.pos[1], m[2] - c.pos[2]];
    let q = c.rot;
    let back = Quaternion {
        w: q.w,
        x: -q.x,
        y: -q.y,
        z: -q.z,
    };
    // The camera's own frame: X ahead, Y left, Z up.
    let [ahead, left, up] = back.rotate(d);
    let half = (source_fov_to_vertical(c.fov) / 2.0).tan();
    ahead > 1.0
        && up.abs() <= ahead * half
        && left.abs() <= ahead * half * aspect
        && HALF_BODY / (ahead * half) >= MIN_HEIGHT
}

/// A wall stands between the camera and both the player's middle and eyes.
fn hidden(walls: Option<&Bvh>, c: &CamPose, p: &PlayerPose) -> bool {
    let f = |v: [f64; 3]| v.map(|x| x as f32);
    walls.is_some_and(|w| {
        [middle(p), p.eye()]
            .into_iter()
            .all(|to| w.segment_kinds(f(c.pos), f(to), WALL) & WALL != 0)
    })
}

/// Two or more as people say them: "a, b and c".
fn listed(words: &[String], last: &str) -> String {
    match words {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., end] => format!("{} {last} {end}", first.join(", ")),
    }
}

/// The panel's line about what the renderer `label` doesn't show, or none for
/// a shot without such a moment.
pub fn warning(label: &str, moments: &[Moment]) -> Option<String> {
    if moments.is_empty() {
        return None;
    }
    let at: Vec<_> = moments
        .iter()
        .map(|m| format!("a {} at {:.1} s", m.what.one(), m.at))
        .collect();
    let kinds: Vec<_> = moments.iter().map(|m| m.what.many().to_owned()).collect();
    Some(format!(
        "In view: {}. {label} doesn't show {} yet.",
        listed(&at, "and"),
        listed(&kinds, "or")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::bvh::Bvh;
    use sightline_core::quat::QEulerAngles;

    fn look(yaw: f64) -> impl FnMut(Tick) -> Option<CamPose> {
        move |_| {
            Some(CamPose {
                pos: [-300.0, 0.0, 40.0],
                rot: Quaternion::from_euler(QEulerAngles {
                    pitch: 0.0,
                    yaw,
                    roll: 0.0,
                }),
                fov: 90.0,
            })
        }
    }

    const ALL: (Tick, Tick) = (Tick(100.0), Tick(164.0));

    #[test]
    fn a_death_and_the_shot_in_view_are_named() {
        let tl = super::super::shot::tests::timeline();
        let m = find(&tl, ALL, 16.0 / 9.0, None, look(0.0));
        let what: Vec<What> = m.iter().map(|m| m.what).collect();
        assert_eq!(what, [What::Dies, What::Shoots]);
        assert!(m.iter().all(|m| (m.at - 0.5).abs() < 1e-9), "{m:?}");
        assert_eq!(
            warning("Example", &m).unwrap(),
            "In view: a death at 0.5 s and a gunshot at 0.5 s. Example doesn't show deaths or \
             gunshots yet."
        );
    }

    #[test]
    fn nothing_is_said_out_of_view_or_out_of_the_shot() {
        let tl = super::super::shot::tests::timeline();
        assert!(find(&tl, ALL, 16.0 / 9.0, None, look(180.0)).is_empty());
        let early = (Tick(100.0), Tick(120.0));
        assert!(find(&tl, early, 16.0 / 9.0, None, look(0.0)).is_empty());
        assert_eq!(warning("Example", &[]), None);
    }

    #[test]
    fn a_wall_in_between_hides_it() {
        let tl = super::super::shot::tests::timeline();
        let wall = |x: f32| {
            Bvh::build(
                vec![[[x, -9e3, -9e3], [x, 9e3, -9e3], [x, 0.0, 9e3]]],
                vec![WALL],
            )
        };
        let near = wall(-200.0);
        assert!(find(&tl, ALL, 16.0 / 9.0, Some(&near), look(0.0)).is_empty());
        let behind = wall(900.0);
        assert_eq!(
            find(&tl, ALL, 16.0 / 9.0, Some(&behind), look(0.0)).len(),
            2
        );
    }

    #[test]
    fn knives_and_grenades_are_not_shots() {
        for w in ["knife", "hegrenade", "inferno", "planted_c4", ""] {
            assert!(!is_gun(w), "{w}");
        }
        assert!(is_gun("ak47") && is_gun("awp"));
    }
}
