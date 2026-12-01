//! Which movement clip a player model plays, and where in it, from the
//! demo alone (Phase 8). Deterministic: the same tick always gives the same
//! clip and time, so scrubbing and rendering agree.
//!
//! CS2 itself blends these clips in its rifle locomotion graph
//! (`worldmodel_locomotion.vnmgraph+rifle.vnmgraph_c`, research §19.8): a
//! 2D blend over `move_speed_x` (forward) and `move_speed_y` (left) whose
//! samples put each clip at the speed it was authored for — run 225, walk
//! 136, crouch-walk 96 Source units a second, diagonals at the same speed
//! (159, 159 is 225 long). Sightline picks the one nearest clip instead of
//! blending:
//!
//! - **Gait.** Crouched: crouch-walk. Standing: run at or above the speed
//!   halfway between walk and run ([`RUN_FROM`]), else walk. Slower than
//!   [`IDLE_BELOW`]: the idle clip.
//! - **Direction.** The horizontal velocity turned into the body's frame
//!   (body yaw), in eight 45° sectors: `n` forward, `e` right, `s` back,
//!   `w` left, as in the clip names.
//! - **Time.** The clips are in place (no root motion), so the feet are
//!   kept on the ground by playing one cycle per `speed × duration` units
//!   walked: normalised time is `travelled / (speed × duration)` modulo 1,
//!   with `travelled` the distance the timeline measured since the player
//!   spawned or teleported.
//! - **Idle** plays at 0.167 of real time, the idle clip nodes' speed multiplier
//!   in the same graph.
//!
//! Not modelled: blending between clips (so the stride jumps when the clip
//! changes), the graph's sync tracks (feet phase between clips), jumps,
//! turning in place, aiming and the weapon.

/// The direction suffixes, clockwise from forward.
pub const DIRS: [&str; 8] = ["n", "ne", "e", "se", "s", "sw", "w", "nw"];

/// Authored speed of each gait's clips, Source units per second (the stand
/// and crouch 2D blends' sample positions, research §19.8).
pub const RUN_SPEED: f64 = 225.0;
pub const WALK_SPEED: f64 = 136.0;
pub const CROUCH_SPEED: f64 = 96.0;

/// Standing players at or above this speed run; below it they walk.
pub const RUN_FROM: f64 = (WALK_SPEED + RUN_SPEED) / 2.0;

/// Players slower than this stand (units per second). Small, so a slow
/// walk still walks (slowly) rather than gliding in the idle pose.
pub const IDLE_BELOW: f64 = 10.0;

/// The idle clip nodes' `m_flSpeedMultiplier` in the locomotion graph.
pub const IDLE_RATE: f64 = 0.167;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gait {
    Run,
    Walk,
    Crouch,
}

impl Gait {
    pub const ALL: [Gait; 3] = [Gait::Run, Gait::Walk, Gait::Crouch];

    pub fn name(self) -> &'static str {
        match self {
            Gait::Run => "run",
            Gait::Walk => "walk",
            Gait::Crouch => "crouch",
        }
    }

    pub fn speed(self) -> f64 {
        match self {
            Gait::Run => RUN_SPEED,
            Gait::Walk => WALK_SPEED,
            Gait::Crouch => CROUCH_SPEED,
        }
    }
}

/// What a player is doing, as a clip choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Idle {
        crouched: bool,
    },
    /// `dir` indexes [`DIRS`].
    Move {
        gait: Gait,
        dir: usize,
    },
}

impl Motion {
    /// Every motion, in [`Motion::slot`] order.
    pub fn all() -> impl Iterator<Item = Motion> {
        [false, true]
            .into_iter()
            .map(|crouched| Motion::Idle { crouched })
            .chain(
                Gait::ALL
                    .into_iter()
                    .flat_map(|gait| (0..DIRS.len()).map(move |dir| Motion::Move { gait, dir })),
            )
    }

    /// Index into [`Motion::all`].
    pub fn slot(self) -> usize {
        match self {
            Motion::Idle { crouched } => usize::from(crouched),
            Motion::Move { gait, dir } => {
                let g = Gait::ALL.iter().position(|&x| x == gait).unwrap_or(0);
                2 + g * DIRS.len() + dir
            }
        }
    }

    /// The clip's name in CS2 (`animation/anims/world/rifle/_default_rifle/<name>`).
    pub fn clip(self) -> String {
        match self {
            Motion::Idle { crouched: false } => "idle_rifle".into(),
            Motion::Idle { crouched: true } => "idle_crouch_rifle".into(),
            Motion::Move { gait, dir } => format!("{}_{}_rifle", gait.name(), DIRS[dir]),
        }
    }
}

/// Every clip name, comma-separated, for Source2Viewer-CLI's
/// `--gltf_animation_list`.
pub fn clip_list() -> String {
    Motion::all()
        .map(Motion::clip)
        .collect::<Vec<_>>()
        .join(",")
}

/// Pick the clip for a horizontal `velocity` (Source X, Y, units per
/// second) and body yaw (Source degrees).
pub fn choose(velocity: [f64; 2], body_yaw: f64, crouched: bool) -> Motion {
    let speed = velocity[0].hypot(velocity[1]);
    if speed.is_nan() || speed < IDLE_BELOW {
        return Motion::Idle { crouched };
    }
    let (sin, cos) = body_yaw.to_radians().sin_cos();
    // Forward is (cos, sin); left is (-sin, cos) (Source Z up).
    let forward = velocity[0] * cos + velocity[1] * sin;
    let left = -velocity[0] * sin + velocity[1] * cos;
    // Clockwise from forward, so right (negative left) is +90°.
    let angle = (-left).atan2(forward).to_degrees().rem_euclid(360.0);
    let dir = ((angle / 45.0).round() as usize) % DIRS.len();
    let gait = if crouched {
        Gait::Crouch
    } else if speed >= RUN_FROM {
        Gait::Run
    } else {
        Gait::Walk
    };
    Motion::Move { gait, dir }
}

/// Seconds into the clip: for movement, the share of a stride walked
/// (`travelled` in Source units); for idle, `seconds` of demo time at
/// [`IDLE_RATE`]. `duration` is the clip's length in seconds.
pub fn clip_time(motion: Motion, travelled: f64, seconds: f64, duration: f64) -> f64 {
    if duration.is_nan() || duration <= 0.0 {
        return 0.0;
    }
    let phase = match motion {
        Motion::Idle { .. } => seconds * IDLE_RATE / duration,
        Motion::Move { gait, .. } => travelled / (gait.speed() * duration),
    };
    let phase = phase.rem_euclid(1.0);
    if phase.is_finite() {
        phase * duration
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(dir: &str) -> Motion {
        Motion::Move {
            gait: Gait::Walk,
            dir: DIRS.iter().position(|d| *d == dir).unwrap(),
        }
    }

    #[test]
    fn slots_follow_the_list() {
        let all: Vec<Motion> = Motion::all().collect();
        assert_eq!(all.len(), 26);
        for (i, m) in all.iter().enumerate() {
            assert_eq!(m.slot(), i, "{m:?}");
        }
        let list = clip_list();
        assert!(list.starts_with("idle_rifle,idle_crouch_rifle,run_n_rifle,run_ne_rifle,"));
        assert!(list.ends_with(",crouch_w_rifle,crouch_nw_rifle"));
        assert!(list.contains(",walk_se_rifle,"));
    }

    #[test]
    fn direction_is_relative_to_the_body() {
        // Facing +X (yaw 0): +Y is left.
        assert_eq!(choose([100.0, 0.0], 0.0, false), walk("n"));
        assert_eq!(choose([0.0, 100.0], 0.0, false), walk("w"));
        assert_eq!(choose([0.0, -100.0], 0.0, false), walk("e"));
        assert_eq!(choose([-100.0, 0.0], 0.0, false), walk("s"));
        assert_eq!(choose([70.0, -70.0], 0.0, false), walk("ne"));
        assert_eq!(choose([-70.0, 70.0], 0.0, false), walk("sw"));
        // Facing +Y (yaw 90): moving +Y is forward, +X is right.
        assert_eq!(choose([0.0, 100.0], 90.0, false), walk("n"));
        assert_eq!(choose([100.0, 0.0], 90.0, false), walk("e"));
        assert_eq!(choose([-100.0, 0.0], 450.0, false), walk("w"));
        // Sector edges round to the nearer direction.
        let a = 22.0_f64.to_radians();
        assert_eq!(
            choose([100.0 * a.cos(), -100.0 * a.sin()], 0.0, false),
            walk("n")
        );
        let a = 23.0_f64.to_radians();
        assert_eq!(
            choose([100.0 * a.cos(), -100.0 * a.sin()], 0.0, false),
            walk("ne")
        );
        let a = -23.0_f64.to_radians();
        assert_eq!(
            choose([100.0 * a.cos(), -100.0 * a.sin()], 0.0, false),
            walk("nw")
        );
    }

    #[test]
    fn gait_from_speed_and_crouch() {
        let at = |v: f64, crouched| choose([v, 0.0], 0.0, crouched);
        assert_eq!(at(0.0, false), Motion::Idle { crouched: false });
        assert_eq!(at(9.0, true), Motion::Idle { crouched: true });
        assert_eq!(at(f64::NAN, false), Motion::Idle { crouched: false });
        assert_eq!(at(10.0, false), walk("n"));
        assert_eq!(at(180.0, false), walk("n"));
        assert_eq!(
            at(181.0, false),
            Motion::Move {
                gait: Gait::Run,
                dir: 0
            }
        );
        assert_eq!(
            at(250.0, false),
            Motion::Move {
                gait: Gait::Run,
                dir: 0
            }
        );
        assert_eq!(
            at(250.0, true),
            Motion::Move {
                gait: Gait::Crouch,
                dir: 0
            }
        );
        assert_eq!(
            Motion::Move {
                gait: Gait::Crouch,
                dir: 7
            }
            .clip(),
            "crouch_nw_rifle"
        );
    }

    #[test]
    fn stride_follows_distance() {
        let run = Motion::Move {
            gait: Gait::Run,
            dir: 0,
        };
        let d = 0.7333;
        let stride = RUN_SPEED * d;
        assert!((clip_time(run, 0.0, 99.0, d) - 0.0).abs() < 1e-9);
        assert!((clip_time(run, stride / 2.0, 0.0, d) - d / 2.0).abs() < 1e-9);
        assert!((clip_time(run, stride * 3.25, 0.0, d) - d / 4.0).abs() < 1e-9);
        // Idle runs on demo time, slowed.
        let idle = Motion::Idle { crouched: false };
        assert!((clip_time(idle, 500.0, 1.0, 2.0) - IDLE_RATE).abs() < 1e-9);
        assert_eq!(clip_time(idle, 0.0, 1.0, 0.0), 0.0);
        assert_eq!(clip_time(run, f64::INFINITY, 0.0, d), 0.0);
    }
}
