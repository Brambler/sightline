//! A follow shot's smoothed aim, shared by every view that shows it (the
//! Angles tiles, the key preview and its Pop out, Player view).
//!
//! The aim is the player's view angles through an [`AimSmoother`] stepped
//! once per tick from the shot's start (`from`), on the grid `from + k`,
//! then once more at the tick itself when it isn't on that grid
//! ([`aim_from_scratch`]). The render script also starts smoothing at the
//! shot's start, so this follows it more closely than a fixed warm-up
//! window would. A frame's answer depends only on (player, `from`,
//! smoothing, tick), never on the ticks shown before it.
//!
//! [`FollowAims`] keeps, per (player, `from`, smoothing), the smoother's
//! state at the last grid tick it reached and a checkpoint every
//! [`CHECKPOINT`] grid ticks. Moving forward steps on from where it was;
//! a backward or long jump restarts from the nearest checkpoint at or
//! before the tick. Both run exactly the steps [`aim_from_scratch`] runs,
//! in the same order, so the answers are equal, not just close (tested).
//! All the framings of one shot share a smoothing, so the seven follow
//! tiles share one track.

use bevy::prelude::Resource;
use sightline_core::{AimSmoother, Tick};
use sightline_demo::{PlayerPose, Timeline};

/// Grid ticks between checkpoints.
pub const CHECKPOINT: u64 = 256;
/// Tracks kept (shot, trial and Player view at once, with room to spare).
const TRACKS: usize = 8;

/// The player's raw aim at `t` (pitch, yaw), if they are alive then.
fn raw_aim(tl: &Timeline, player: u16, t: f64, poses: &mut Vec<PlayerPose>) -> Option<(f64, f64)> {
    tl.players_at(Tick::new(t), poses);
    poses
        .iter()
        .find(|p| p.player == player && p.alive)
        .map(|p| (p.angles.pitch, p.angles.yaw))
}

fn step_at(
    smooth: &mut AimSmoother,
    tl: &Timeline,
    player: u16,
    t: f64,
    tau: f64,
    poses: &mut Vec<PlayerPose>,
) {
    if let Some((pitch, yaw)) = raw_aim(tl, player, t, poses) {
        smooth.step(pitch, yaw, 1.0 / tl.tick_rate().hz(), tau);
    }
}

/// The number of whole grid ticks at or before `tick` (`from + k <= tick`),
/// minus one; `None` before `from`.
fn last_grid(from: f64, tick: f64) -> Option<u64> {
    (tick >= from).then(|| (tick - from).floor() as u64)
}

/// The smoothed aim at `tick`, stepping from `from` every tick: the
/// reference [`FollowAims::aim`] matches. Before `from`, the raw aim. The
/// last step is at `tick` itself, so `None` unless the player is alive then.
#[cfg(test)]
pub fn aim_from_scratch(
    tl: &Timeline,
    player: u16,
    from: Tick,
    tau: f64,
    tick: Tick,
) -> Option<(f64, f64)> {
    let mut poses = Vec::new();
    let mut smooth = AimSmoother::default();
    if let Some(last) = last_grid(from.0, tick.0) {
        for k in 0..=last {
            step_at(&mut smooth, tl, player, from.0 + k as f64, tau, &mut poses);
        }
    }
    finish(smooth, tl, player, from.0, tau, tick.0, &mut poses)
}

/// From the state after the last grid step, the aim at `tick`: one more step
/// unless `tick` is on the grid. `None` unless alive at `tick`.
fn finish(
    mut smooth: AimSmoother,
    tl: &Timeline,
    player: u16,
    from: f64,
    tau: f64,
    tick: f64,
    poses: &mut Vec<PlayerPose>,
) -> Option<(f64, f64)> {
    let on_grid = last_grid(from, tick).is_some_and(|k| from + k as f64 == tick);
    let (pitch, yaw) = raw_aim(tl, player, tick, poses)?;
    // On the grid, the step at `tick` already ran.
    if !on_grid {
        smooth.step(pitch, yaw, 1.0 / tl.tick_rate().hz(), tau);
    }
    smooth.aim()
}

/// One (player, start, smoothing)'s smoother through the grid.
#[derive(Clone, Debug)]
struct Track {
    timeline: usize,
    player: u16,
    from: u64,
    tau: u64,
    /// The state after grid tick `k` (`k + 1` steps), the furthest reached
    /// by the last query.
    at: Option<(u64, AimSmoother)>,
    /// `checkpoints[i]`: the state after grid tick `i * CHECKPOINT`.
    checkpoints: Vec<AimSmoother>,
    used: u64,
}

impl Track {
    fn state(&mut self, tl: &Timeline, k: u64, poses: &mut Vec<PlayerPose>) -> AimSmoother {
        let from = f64::from_bits(self.from);
        let tau = f64::from_bits(self.tau);
        // The latest known state at or before `k`.
        let cursor = self.at.filter(|(at, _)| *at <= k);
        let saved = (!self.checkpoints.is_empty()).then(|| {
            let i = ((k / CHECKPOINT) as usize).min(self.checkpoints.len() - 1);
            (i as u64 * CHECKPOINT, self.checkpoints[i])
        });
        let start = match (cursor, saved) {
            (Some(c), Some(s)) => Some(if c.0 >= s.0 { c } else { s }),
            (c, s) => c.or(s),
        };
        let (mut next, mut smooth) = match start {
            Some((at, s)) => (at + 1, s),
            None => (0, AimSmoother::default()),
        };
        while next <= k {
            step_at(&mut smooth, tl, self.player, from + next as f64, tau, poses);
            if next.is_multiple_of(CHECKPOINT)
                && (next / CHECKPOINT) as usize == self.checkpoints.len()
            {
                self.checkpoints.push(smooth);
            }
            next += 1;
        }
        self.at = Some((k, smooth));
        smooth
    }
}

/// Follow shots' smoothed aims, kept across frames (see the module notes).
#[derive(Resource, Default, Debug)]
pub struct FollowAims {
    tracks: Vec<Track>,
    clock: u64,
}

impl FollowAims {
    /// Forget every track (a new demo loaded).
    pub fn clear(&mut self) {
        self.tracks.clear();
    }

    /// The smoothed aim of `player` at `tick` for a shot starting at `from`
    /// with smoothing `tau`: exactly [`aim_from_scratch`]'s answer.
    pub fn aim(
        &mut self,
        tl: &Timeline,
        player: u16,
        from: Tick,
        tau: f64,
        tick: Tick,
    ) -> Option<(f64, f64)> {
        let mut poses = Vec::new();
        let Some(k) = last_grid(from.0, tick.0) else {
            return finish(
                AimSmoother::default(),
                tl,
                player,
                from.0,
                tau,
                tick.0,
                &mut poses,
            );
        };
        let timeline = std::ptr::from_ref(tl) as usize;
        let key = (timeline, player, from.0.to_bits(), tau.to_bits());
        self.clock += 1;
        let i = match self
            .tracks
            .iter()
            .position(|t| (t.timeline, t.player, t.from, t.tau) == key)
        {
            Some(i) => i,
            None => {
                if self.tracks.len() >= TRACKS
                    && let Some(old) = (0..self.tracks.len()).min_by_key(|&i| self.tracks[i].used)
                {
                    self.tracks.swap_remove(old);
                }
                self.tracks.push(Track {
                    timeline,
                    player,
                    from: key.2,
                    tau: key.3,
                    at: None,
                    checkpoints: Vec::new(),
                    used: 0,
                });
                self.tracks.len() - 1
            }
        };
        let track = &mut self.tracks[i];
        track.used = self.clock;
        let smooth = track.state(tl, k, &mut poses);
        finish(smooth, tl, player, from.0, tau, tick.0, &mut poses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_demo::{DemoInfo, Player, PlayerSample, Team};

    fn timeline(ticks: i32) -> Timeline {
        let players = vec![Player {
            name: "a".into(),
            steamid: Some(1),
            crosshair: None,
        }];
        // Turning all the time, dead for a while in the middle.
        let rows = (0..=ticks)
            .map(|t| {
                let s = PlayerSample {
                    player: 0,
                    team: Team::T,
                    alive: !(300..340).contains(&t),
                    pos: [0.0; 3],
                    pitch: (f64::from(t) * 0.37).sin() as f32 * 30.0,
                    yaw: (f64::from(t) * 2.9).rem_euclid(360.0) as f32 - 180.0,
                    body_yaw: 0.0,
                    agent: sightline_demo::NO_AGENT,
                    weapon: sightline_demo::weapon::NO_WEAPON,
                    crouched: false,
                    airborne: false,
                    eye_height: sightline_demo::STANDING_EYE,
                };
                (t, s)
            })
            .collect();
        Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![])
    }

    #[test]
    fn cached_aim_equals_the_from_scratch_aim_whatever_the_order() {
        let tl = timeline(1200);
        let from = Tick::new(20.0);
        let tau = 0.25;
        let mut aims = FollowAims::default();
        // Forward a tick at a time, fractional ticks, a long jump forward,
        // backward jumps across checkpoints, and before the start.
        let ticks = [
            21.0, 22.0, 22.5, 23.25, 24.0, 100.0, 299.0, 300.0, 341.0, 700.3, 1100.0, 1100.5,
            1101.0, 260.0, 600.0, 599.0, 20.0, 5.0, 19.9, 1150.0, 30.0, 31.0, 32.0,
        ];
        for t in ticks {
            let tick = Tick::new(t);
            let a = aims.aim(&tl, 0, from, tau, tick);
            let b = aim_from_scratch(&tl, 0, from, tau, tick);
            assert_eq!(a, b, "tick {t}");
            let alive = !(300.0..340.0).contains(&t.floor());
            assert_eq!(a.is_some(), alive, "tick {t}");
        }
        // One track for one shot, with its checkpoints.
        assert_eq!(aims.tracks.len(), 1);
        assert!(aims.tracks[0].checkpoints.len() >= 4);
        // A different smoothing is its own track and its own answer.
        let other = aims.aim(&tl, 0, from, 0.5, Tick::new(600.0));
        assert_eq!(other, aim_from_scratch(&tl, 0, from, 0.5, Tick::new(600.0)));
        assert_ne!(other, aims.aim(&tl, 0, from, tau, Tick::new(600.0)));
        assert_eq!(aims.tracks.len(), 2);
    }

    #[test]
    fn before_the_start_the_aim_is_raw() {
        let tl = timeline(100);
        let mut poses = Vec::new();
        let raw = raw_aim(&tl, 0, 10.0, &mut poses).unwrap();
        let got = FollowAims::default()
            .aim(&tl, 0, Tick::new(50.0), 1.0, Tick::new(10.0))
            .unwrap();
        assert_eq!(got.0, raw.0);
        assert_eq!(got.1, sightline_core::pov::wrap_deg(raw.1));
    }
}
