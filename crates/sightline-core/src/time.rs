//! Demo time.
//!
//! **Demo ticks are the single source of truth for time.** Timeline, keyframes
//! and export all store [`Tick`]s. This module is the only place that turns a
//! tick into seconds or seconds into ticks; nothing else divides by a tick rate.
//!
//! Campath time: Sightline exports campath key times as demo seconds,
//! `t = tick / tick_rate` ([`TickRate::seconds`]). At render time the HLAE
//! campath offset is set so the game's `curTime - offset` equals demo time
//! (docs/research.md §5).

use serde::{Deserialize, Serialize};

/// A point on the demo timeline in ticks. Fractional values lie between
/// ticks (the playhead during playback, interpolated player states).
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tick(pub f64);

impl Tick {
    pub const fn new(t: f64) -> Self {
        Self(t)
    }

    pub fn from_int(t: i32) -> Self {
        Self(f64::from(t))
    }

    /// Nearest whole tick.
    pub fn round(self) -> i32 {
        self.0.round() as i32
    }

    pub fn clamp(self, lo: Tick, hi: Tick) -> Tick {
        Tick(self.0.clamp(lo.0, hi.0))
    }
}

impl std::ops::Add<f64> for Tick {
    type Output = Tick;
    /// Offset by a number of ticks.
    fn add(self, ticks: f64) -> Tick {
        Tick(self.0 + ticks)
    }
}

impl std::ops::Sub<f64> for Tick {
    type Output = Tick;
    fn sub(self, ticks: f64) -> Tick {
        Tick(self.0 - ticks)
    }
}

/// Ticks per second.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TickRate(f64);

impl Default for TickRate {
    fn default() -> Self {
        Self::CS2_DEMO
    }
}

impl TickRate {
    /// CS2 demos record at 64 ticks per second. Prefer the rate the demo
    /// reports when the parser exposes one.
    pub const CS2_DEMO: Self = Self(64.0);

    /// `None` unless `hz` is finite and positive.
    pub fn new(hz: f64) -> Option<Self> {
        (hz.is_finite() && hz > 0.0).then_some(Self(hz))
    }

    pub fn hz(self) -> f64 {
        self.0
    }

    /// Ticks to seconds of demo time. Also the campath time base.
    pub fn seconds(self, tick: Tick) -> f64 {
        tick.0 / self.0
    }

    /// Seconds of demo time to ticks.
    pub fn ticks(self, seconds: f64) -> Tick {
        Tick(seconds * self.0)
    }

    /// A duration in seconds as a tick count (playback, "jump 1 s").
    pub fn ticks_in(self, seconds: f64) -> f64 {
        seconds * self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_exact_for_whole_ticks_at_64() {
        let r = TickRate::CS2_DEMO;
        for t in [0, 1, 63, 64, 12_345, 131_045] {
            let tick = Tick::from_int(t);
            assert_eq!(r.ticks(r.seconds(tick)), tick);
        }
        assert_eq!(r.seconds(Tick::from_int(96)), 1.5);
        assert_eq!(r.ticks_in(1.0), 64.0);
    }

    #[test]
    fn rejects_bad_rates() {
        assert!(TickRate::new(0.0).is_none());
        assert!(TickRate::new(-64.0).is_none());
        assert!(TickRate::new(f64::NAN).is_none());
        assert_eq!(TickRate::new(128.0).unwrap().hz(), 128.0);
    }
}
