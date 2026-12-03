//! POV shots: one player's first-person view between two ticks, recorded
//! in CS2 by spectating that player in-eye (research §22.1).
//!
//! A shot names its player by SteamID64, because that is what CS2's
//! `spec_lock_to_accountid` locks to (as the account id, SteamID64 minus
//! [`STEAMID64_BASE`]). Bots have no SteamID, so they can't be a POV shot.
//! A project holding shots holds SteamIDs: it stays on the user's machine
//! like the demo it points at.
//!
//! The optional fields fall back to the project's render settings when the
//! shot renders (Phase C); `None` means "the project's".

use serde::{Deserialize, Serialize};

use crate::time::Tick;
use crate::visuals::Visuals;

/// SteamID64 of account id 0 (individual, public universe): account id =
/// SteamID64 - this (research §22.1, Valve's SteamID page).
pub const STEAMID64_BASE: u64 = 76_561_197_960_265_728;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PovShot {
    pub name: String,
    /// SteamID64 of the player whose eyes the shot looks through.
    pub player: u64,
    /// First recorded tick (whole ticks).
    pub start: Tick,
    /// Last recorded tick, after `start`.
    pub end: Tick,
    /// Frames per second; `None` = the project's.
    #[serde(default)]
    pub fps: Option<f64>,
    /// Field of view in degrees; `None` = the player's own.
    #[serde(default)]
    pub fov: Option<f64>,
    /// Record the game's sound; `None` = the default for POV shots (on).
    #[serde(default)]
    pub audio: Option<bool>,
    /// What the render shows; `None` = the project's render settings.
    #[serde(default)]
    pub visuals: Option<Visuals>,
    /// Unticked in the Render queue (left out of "Render queued"). Older
    /// files have no field: everything is queued.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub left_out: bool,
}

/// The shortest shot: one tick to the next.
pub const MIN_TICKS: f64 = 1.0;

impl PovShot {
    pub fn new(name: impl Into<String>, player: u64, start: Tick, end: Tick) -> Self {
        let mut shot = Self {
            name: name.into(),
            player,
            start,
            end,
            fps: None,
            fov: None,
            audio: None,
            visuals: None,
            left_out: false,
        };
        shot.normalize();
        shot
    }

    /// Whole ticks, `start < end` (a hand-edited file may say otherwise).
    pub fn normalize(&mut self) {
        let (a, b) = (self.start.0.round(), self.end.0.round());
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        self.start = Tick::new(a);
        self.end = Tick::new(b.max(a + MIN_TICKS));
    }

    /// CS2's account id for the player (`spec_lock_to_accountid`), if the
    /// SteamID64 is an individual account's.
    pub fn account_id(&self) -> Option<u32> {
        self.player
            .checked_sub(STEAMID64_BASE)
            .and_then(|id| u32::try_from(id).ok())
    }

    pub fn ticks(&self) -> f64 {
        self.end.0 - self.start.0
    }

    /// Whether the shot records audio (on unless turned off).
    pub fn audio(&self) -> bool {
        self.audio.unwrap_or(true)
    }

    /// Keep the shot inside `[lo, hi]` (whole ticks), keeping its length
    /// where it fits: it moves first, then shortens. False when the range
    /// holds less than [`MIN_TICKS`], leaving the shot as it was.
    pub fn fit(&mut self, lo: Tick, hi: Tick) -> bool {
        let (lo, hi) = (lo.0.ceil(), hi.0.floor());
        if hi - lo < MIN_TICKS {
            return false;
        }
        let len = self.ticks().min(hi - lo);
        let start = self.start.0.clamp(lo, hi - len);
        self.start = Tick::new(start);
        self.end = Tick::new(start + len);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(a: f64, b: f64) -> PovShot {
        PovShot::new("POV", STEAMID64_BASE + 22, Tick::new(a), Tick::new(b))
    }

    #[test]
    fn account_id_from_steamid64() {
        // STEAM_0:0:11101 is account id 11101 * 2 + 0 = 22202 ([U:1:22202]).
        let s = PovShot::new("x", 76_561_197_960_287_930, Tick::new(0.0), Tick::new(1.0));
        assert_eq!(s.account_id(), Some(22_202));
        let s = PovShot::new("x", 5, Tick::new(0.0), Tick::new(1.0));
        assert_eq!(s.account_id(), None);
    }

    #[test]
    fn normalize_rounds_and_orders() {
        let s = shot(200.4, 99.6);
        assert_eq!((s.start, s.end), (Tick::new(100.0), Tick::new(200.0)));
        let s = shot(50.0, 50.2);
        assert_eq!((s.start, s.end), (Tick::new(50.0), Tick::new(51.0)));
    }

    #[test]
    fn fit_moves_then_shortens() {
        let mut s = shot(100.0, 200.0);
        // Fits already.
        assert!(s.fit(Tick::new(0.0), Tick::new(1000.0)));
        assert_eq!((s.start.0, s.end.0), (100.0, 200.0));
        // Runs past the end (a death at 181 -> last alive tick 180): moves back.
        assert!(s.fit(Tick::new(0.0), Tick::new(180.0)));
        assert_eq!((s.start.0, s.end.0), (80.0, 180.0));
        // Range shorter than the shot: shortens to the range.
        assert!(s.fit(Tick::new(120.5), Tick::new(150.0)));
        assert_eq!((s.start.0, s.end.0), (121.0, 150.0));
        // No room: unchanged.
        assert!(!s.fit(Tick::new(10.0), Tick::new(10.5)));
        assert_eq!((s.start.0, s.end.0), (121.0, 150.0));
    }

    #[test]
    fn audio_defaults_on() {
        let mut s = shot(0.0, 10.0);
        assert!(s.audio());
        s.audio = Some(false);
        assert!(!s.audio());
    }
}
