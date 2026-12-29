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
//!
//! **Follow shots** are POV shots with a [`FollowCamera`]: instead of the
//! player's eyes, the camera hangs off them, offset back, right and up in
//! the frame of the (smoothed) aim, and looks where the player aims (or at
//! the player), turned, tilted and rolled as set. CS2 records them by
//! roaming (`spec_mode 4`, so the body is drawn and the
//! first-person weapon isn't) with the render script returning the view
//! each frame (research §24). [`FollowCamera::view`] and [`AimSmoother`]
//! are the maths both the script and the app's preview use.

use serde::{Deserialize, Serialize};

use crate::time::Tick;
use crate::visuals::{TakeKind, Visuals};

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
    /// A follow shot's camera; `None` = the player's eyes (a POV shot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<FollowCamera>,
    /// Unticked in the Render queue (left out of "Render queued"). Older
    /// files have no field: everything is queued.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub left_out: bool,
    /// Sightline's stable id for the project's shot list (project format
    /// 5). 0 means not given one yet; the project gives each shot a unique
    /// id.
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub id: u32,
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
            follow: None,
            left_out: false,
            id: 0,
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
        if let Some(f) = &mut self.follow {
            f.normalize();
        }
    }

    /// A follow shot (the camera hangs off the player) rather than their eyes.
    pub fn is_follow(&self) -> bool {
        self.follow.is_some()
    }

    /// Which of the project's "Show on" kinds this shot is.
    pub fn take_kind(&self) -> TakeKind {
        if self.is_follow() {
            TakeKind::Follow
        } else {
            TakeKind::Pov
        }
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

/// Where a follow shot's camera hangs off the player's eyes and where it
/// points. The offset is in Source units, in the frame of the smoothed
/// aim's yaw (level: the offset doesn't tilt with pitch). The camera looks
/// along the aim, or at the player's eyes ([`FollowLook`]), then turns by
/// `turn`, `tilt` and `roll`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FollowCamera {
    /// Behind the eyes, along the aim's horizontal direction; negative is
    /// in front.
    pub back: f64,
    /// To the right of the aim; negative is left.
    pub right: f64,
    /// Above the eyes; negative is below.
    pub up: f64,
    /// Time constant of the aim smoothing, seconds; 0 is none
    /// ([`AimSmoother`]).
    pub smoothing: f64,
    /// What the camera points at before it turns.
    pub look: FollowLook,
    /// Degrees the camera turns right (negative: left); 180 looks back.
    pub turn: f64,
    /// Degrees the camera tilts down (negative: up).
    pub tilt: f64,
    /// Degrees of roll, as a campath key's roll.
    pub roll: f64,
    /// How much of the aim's pitch the camera takes when it looks along
    /// the aim, 0 to 1: 1 looks up and down with the player, 0 keeps the
    /// camera level.
    pub follow_pitch: f64,
    /// Stay on the body after death (research §30): the camera rides this
    /// point of the ragdoll, keeping the eye's offset from it at the death,
    /// with the aim held. `None` ends the shot at the death. Older files
    /// have no field.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<BodyMount>,
}

/// The point of a dead player's body a follow camera rides (research §30).
/// Each is one of the agents' model attachments, read in CS2 from the dead
/// pawn; there is no pelvis attachment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyMount {
    /// The head (`clip_limit`).
    #[default]
    Head,
    /// The upper back (`c4`, on `spine_3`): steadier than the head.
    Back,
}

impl BodyMount {
    /// Both, in the order the app offers them.
    pub const ALL: [Self; 2] = [Self::Head, Self::Back];

    /// The model attachment it reads.
    pub fn attachment(self) -> &'static str {
        match self {
            Self::Head => "clip_limit",
            Self::Back => "c4",
        }
    }

    /// The name shown in the app.
    pub fn label(self) -> &'static str {
        match self {
            Self::Head => "Head",
            Self::Back => "Back",
        }
    }
}

/// What a follow camera points at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FollowLook {
    /// Along the player's (smoothed) aim.
    #[default]
    Aim,
    /// At the player's eyes, from wherever the camera sits.
    Player,
}

/// The default follow camera: over the right shoulder, as the probe's
/// shoulder view (research §24).
pub const SHOULDER: FollowCamera = FollowCamera {
    back: 45.0,
    right: 22.0,
    up: 4.0,
    smoothing: 0.1,
    look: FollowLook::Aim,
    turn: 0.0,
    tilt: 0.0,
    roll: 0.0,
    follow_pitch: 1.0,
    body: None,
};

/// Named framings offered in the app: (name, what it looks like, camera).
/// Only [`SHOULDER`] has been recorded in CS2 so far; the others use the
/// same sums with other numbers. Picking one keeps the shot's smoothing.
pub const FRAMINGS: [(&str, &str, FollowCamera); 7] = [
    (
        "Over the shoulder",
        "Behind the right shoulder, looking where they aim",
        SHOULDER,
    ),
    (
        "High shoulder",
        "Above the right shoulder and arms, tilted down a little",
        FollowCamera {
            back: 40.0,
            right: 18.0,
            up: 18.0,
            tilt: 6.0,
            ..SHOULDER
        },
    ),
    (
        "On the shoulder",
        "Close in, right on the shoulder",
        FollowCamera {
            back: 12.0,
            right: 14.0,
            up: -2.0,
            ..SHOULDER
        },
    ),
    (
        "Behind the head",
        "Straight behind the head, a little above it",
        FollowCamera {
            back: 30.0,
            right: 0.0,
            up: 6.0,
            ..SHOULDER
        },
    ),
    (
        "Chase",
        "Further back and above, the whole body in view, horizon kept level",
        FollowCamera {
            back: 90.0,
            right: 0.0,
            up: 30.0,
            tilt: 10.0,
            follow_pitch: 0.0,
            ..SHOULDER
        },
    ),
    (
        "In front",
        "In front of the player, looking back at their face",
        FollowCamera {
            back: -40.0,
            right: 0.0,
            up: 0.0,
            look: FollowLook::Player,
            ..SHOULDER
        },
    ),
    (
        "Overhead",
        "High above, looking down on the player",
        FollowCamera {
            back: 0.0,
            right: 0.0,
            up: 250.0,
            look: FollowLook::Player,
            ..SHOULDER
        },
    ),
];

/// The largest offset on each axis, Source units.
pub const MAX_OFFSET: f64 = 500.0;
/// The largest smoothing time constant, seconds.
pub const MAX_SMOOTHING: f64 = 1.0;
/// The camera's pitch stays within this many degrees of straight up or
/// down.
pub const MAX_PITCH: f64 = 89.0;

impl Default for FollowCamera {
    fn default() -> Self {
        SHOULDER
    }
}

/// A follow camera's view for one frame: position and Source angles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FollowView {
    pub pos: [f64; 3],
    pub pitch: f64,
    pub yaw: f64,
    pub roll: f64,
}

impl FollowCamera {
    /// Finite, within [`MAX_OFFSET`] and [`MAX_SMOOTHING`], angles within
    /// ±180 and `follow_pitch` within 0..=1 (a hand-edited file may say
    /// otherwise).
    pub fn normalize(&mut self) {
        let fix = |v: f64, default: f64, lo: f64, hi: f64| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                default
            }
        };
        self.back = fix(self.back, SHOULDER.back, -MAX_OFFSET, MAX_OFFSET);
        self.right = fix(self.right, SHOULDER.right, -MAX_OFFSET, MAX_OFFSET);
        self.up = fix(self.up, SHOULDER.up, -MAX_OFFSET, MAX_OFFSET);
        self.smoothing = fix(self.smoothing, SHOULDER.smoothing, 0.0, MAX_SMOOTHING);
        self.turn = fix(self.turn, 0.0, -180.0, 180.0);
        self.tilt = fix(self.tilt, 0.0, -180.0, 180.0);
        self.roll = fix(self.roll, 0.0, -180.0, 180.0);
        self.follow_pitch = fix(self.follow_pitch, 1.0, 0.0, 1.0);
    }

    /// The camera's position for eyes at `eye` and an aim yaw of `yaw`
    /// (Source degrees): `eye - back * forward + right * right + up * z`,
    /// with forward `(cos yaw, sin yaw, 0)` and right `(sin yaw, -cos yaw,
    /// 0)` (Source's Y is left of X).
    pub fn place(&self, eye: [f64; 3], yaw: f64) -> [f64; 3] {
        let (s, c) = yaw.to_radians().sin_cos();
        [
            eye[0] - c * self.back + s * self.right,
            eye[1] - s * self.back - c * self.right,
            eye[2] + self.up,
        ]
    }

    /// The camera for eyes at `eye` and a (smoothed) aim of `aim` (pitch,
    /// yaw; Source degrees, pitch down positive, yaw towards +Y). Position
    /// from [`place`](Self::place). Angles: [`FollowLook::Aim`] takes the
    /// aim, pitch times `follow_pitch`; [`FollowLook::Player`] points from
    /// the camera at the eyes (yaw `atan2(dy, dx)`, pitch `-atan2(dz,
    /// hypot(dx, dy))`), keeping the aim's yaw within a unit horizontally
    /// and its pitch within a unit in all. Then yaw minus `turn` (Source
    /// yaw turns left), pitch plus `tilt` within ±[`MAX_PITCH`], and
    /// `roll`. The render script does the same sums.
    pub fn view(&self, eye: [f64; 3], aim: (f64, f64)) -> FollowView {
        let pos = self.place(eye, aim.1);
        let (mut pitch, mut yaw) = (aim.0 * self.follow_pitch, aim.1);
        if self.look == FollowLook::Player {
            let d = [eye[0] - pos[0], eye[1] - pos[1], eye[2] - pos[2]];
            let flat = d[0].hypot(d[1]);
            if flat > 1.0 {
                yaw = d[1].atan2(d[0]).to_degrees();
            }
            if flat.hypot(d[2]) > 1.0 {
                pitch = -d[2].atan2(flat).to_degrees();
            } else {
                pitch = aim.0;
            }
        }
        FollowView {
            pos,
            pitch: (pitch + self.tilt).clamp(-MAX_PITCH, MAX_PITCH),
            yaw: wrap_deg(yaw - self.turn),
            roll: self.roll,
        }
    }

    /// This camera with another's framing (position and aim) and its own
    /// smoothing.
    pub fn framed_as(&self, framing: &FollowCamera) -> FollowCamera {
        FollowCamera {
            smoothing: self.smoothing,
            body: self.body,
            ..*framing
        }
    }

    /// Whether this camera has `framing`'s position and aim (smoothing
    /// aside).
    pub fn is_framed_as(&self, framing: &FollowCamera) -> bool {
        self.framed_as(framing) == *self
    }

    /// The name of the [`FRAMINGS`] entry this camera matches, if any.
    pub fn framing(&self) -> Option<&'static str> {
        FRAMINGS
            .iter()
            .find(|(_, _, f)| self.is_framed_as(f))
            .map(|(name, _, _)| *name)
    }

    /// Seconds of aim history that bring an [`AimSmoother`] to within
    /// e^-8 of where it would be with any longer history. (The app's
    /// preview steps from the shot's start instead, `follow_aim`.)
    pub fn warmup(&self) -> f64 {
        8.0 * self.smoothing.clamp(0.0, MAX_SMOOTHING)
    }
}

/// `d` degrees brought into [-180, 180).
pub fn wrap_deg(d: f64) -> f64 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

/// Exponential smoothing of an aim (pitch, yaw in Source degrees): each
/// step moves the smoothed aim `1 - e^(-dt / tau)` of the way to the new
/// one, yaw the short way round. The first step takes the aim as it is.
/// The render script runs the same steps, once per recorded frame
/// (`dt = 1 / fps`); the preview runs them once per tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AimSmoother {
    aim: Option<(f64, f64)>,
}

impl AimSmoother {
    /// The smoothed aim after the last step, `None` before the first.
    pub fn aim(&self) -> Option<(f64, f64)> {
        self.aim
    }

    /// Smooth towards `pitch`/`yaw` over `dt` seconds with time constant
    /// `tau` (0: no smoothing). Returns the smoothed pitch and yaw, yaw in
    /// [-180, 180).
    pub fn step(&mut self, pitch: f64, yaw: f64, dt: f64, tau: f64) -> (f64, f64) {
        let aim = match self.aim {
            None => (pitch, wrap_deg(yaw)),
            Some((p, y)) => {
                let a = if tau > 0.0 {
                    1.0 - (-dt.max(0.0) / tau).exp()
                } else {
                    1.0
                };
                (p + a * (pitch - p), wrap_deg(y + a * wrap_deg(yaw - y)))
            }
        };
        self.aim = Some(aim);
        aim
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

    #[test]
    fn shoulder_offset_matches_the_probe() {
        // follow_probe's shoulder view: eye - fwd*45 + right*22 + z*4.
        let p = SHOULDER.place([100.0, 200.0, 64.0], 0.0);
        assert!((p[0] - 55.0).abs() < 1e-9 && (p[1] - 178.0).abs() < 1e-9);
        assert!((p[2] - 68.0).abs() < 1e-9);
        // Facing +Y (yaw 90), right is +X.
        let p = SHOULDER.place([0.0, 0.0, 0.0], 90.0);
        assert!((p[0] - 22.0).abs() < 1e-9 && (p[1] + 45.0).abs() < 1e-9);
    }

    #[test]
    fn smoother_takes_the_short_way_round() {
        let mut s = AimSmoother::default();
        assert_eq!(s.step(5.0, 170.0, 0.0, 0.1), (5.0, 170.0));
        // -170 is 20 degrees on, not 340 back.
        let (_, y) = s.step(5.0, -170.0, 0.1, 0.1);
        let want = wrap_deg(170.0 + (1.0 - (-1.0f64).exp()) * 20.0);
        assert!((y - want).abs() < 1e-9, "{y} vs {want}");
        assert!(y < -170.0 || y > 170.0);
    }

    #[test]
    fn smoother_settles_and_zero_is_off() {
        let mut s = AimSmoother::default();
        s.step(0.0, 0.0, 0.0, 0.1);
        let mut a = (0.0, 0.0);
        for _ in 0..64 {
            a = s.step(-10.0, 90.0, 1.0 / 64.0, 0.1);
        }
        assert!(
            (a.0 + 10.0).abs() < 1e-3 && (a.1 - 90.0).abs() < 1e-2,
            "{a:?}"
        );
        let mut off = AimSmoother::default();
        off.step(0.0, 0.0, 0.0, 0.0);
        assert_eq!(off.step(3.0, 45.0, 0.01, 0.0), (3.0, 45.0));
    }

    #[test]
    fn follow_normalises_and_round_trips() {
        let mut f = FollowCamera {
            back: f64::NAN,
            right: 9999.0,
            up: -2.0,
            smoothing: -1.0,
            turn: 400.0,
            follow_pitch: f64::INFINITY,
            ..SHOULDER
        };
        f.normalize();
        assert_eq!(
            (f.back, f.right, f.up, f.smoothing),
            (45.0, MAX_OFFSET, -2.0, 0.0)
        );
        assert_eq!((f.turn, f.follow_pitch), (180.0, 1.0));
        let mut shot = shot(1.0, 9.0);
        let json = serde_json::to_string(&shot).unwrap();
        assert!(!json.contains("follow"), "POV shots don't write it: {json}");
        shot.follow = Some(SHOULDER);
        let back: PovShot = serde_json::from_str(&serde_json::to_string(&shot).unwrap()).unwrap();
        assert_eq!(back.follow, Some(SHOULDER));
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_default_view_looks_along_the_aim() {
        let v = SHOULDER.view([100.0, 200.0, 64.0], (12.0, 30.0));
        assert_eq!(v.pos, SHOULDER.place([100.0, 200.0, 64.0], 30.0));
        assert!(close(v.pitch, 12.0) && close(v.yaw, 30.0) && v.roll == 0.0);
    }

    #[test]
    fn turn_tilt_roll_and_level_horizon() {
        let f = FollowCamera {
            turn: 90.0,
            tilt: 10.0,
            roll: -5.0,
            follow_pitch: 0.5,
            ..SHOULDER
        };
        let v = f.view([0.0; 3], (20.0, 0.0));
        // Turning right lowers Source yaw; half the aim's pitch, then tilt.
        assert!(close(v.yaw, -90.0) && close(v.pitch, 20.0) && v.roll == -5.0);
        // Facing back wraps; pitch stays short of straight down.
        let back = FollowCamera {
            turn: 180.0,
            tilt: 80.0,
            ..SHOULDER
        };
        let v = back.view([0.0; 3], (30.0, 170.0));
        assert!(close(v.yaw, -10.0) && close(v.pitch, MAX_PITCH), "{v:?}");
        let level = FollowCamera {
            follow_pitch: 0.0,
            ..SHOULDER
        };
        assert!(close(level.view([0.0; 3], (-40.0, 0.0)).pitch, 0.0));
    }

    #[test]
    fn looking_at_the_player_points_at_the_eyes() {
        // In front (back -40), level with the eyes: looks back along -aim.
        let front = FRAMINGS[5].2;
        let v = front.view([0.0, 0.0, 64.0], (25.0, 0.0));
        assert!(close(v.pos[0], 40.0));
        assert!(close(v.yaw, -180.0) && close(v.pitch, 0.0), "{v:?}");
        // From above and behind, it looks down at them.
        let f = FollowCamera {
            back: 100.0,
            right: 0.0,
            up: 100.0,
            look: FollowLook::Player,
            ..SHOULDER
        };
        let v = f.view([0.0; 3], (0.0, 90.0));
        assert!(close(v.yaw, 90.0) && close(v.pitch, 45.0), "{v:?}");
        // Straight overhead keeps the aim's yaw and looks down.
        let v = FRAMINGS[6].2.view([0.0; 3], (5.0, 45.0));
        assert!(close(v.yaw, 45.0) && close(v.pitch, MAX_PITCH), "{v:?}");
        // On the eyes, it keeps the aim.
        let on = FollowCamera {
            back: 0.0,
            right: 0.0,
            up: 0.0,
            look: FollowLook::Player,
            ..SHOULDER
        };
        let v = on.view([0.0; 3], (7.0, 33.0));
        assert!(close(v.yaw, 33.0) && close(v.pitch, 7.0));
    }

    #[test]
    fn framings_keep_the_smoothing_and_older_files_read() {
        let mine = FollowCamera {
            smoothing: 0.4,
            ..SHOULDER
        };
        let chase = mine.framed_as(&FRAMINGS[4].2);
        assert_eq!(chase.smoothing, 0.4);
        assert!(chase.is_framed_as(&FRAMINGS[4].2) && !chase.is_framed_as(&SHOULDER));
        assert!(mine.is_framed_as(&SHOULDER));
        assert_eq!(chase.framing(), Some("Chase"));
        let custom = FollowCamera { up: 3.0, ..mine };
        assert_eq!(custom.framing(), None);
        for (_, _, f) in FRAMINGS {
            let mut n = f;
            n.normalize();
            assert_eq!(n, f);
        }
        // A camera saved before turn/tilt/roll/look existed.
        let old: FollowCamera =
            serde_json::from_str(r#"{"back":30.0,"right":0.0,"up":6.0,"smoothing":0.2}"#).unwrap();
        assert_eq!(
            old,
            FollowCamera {
                back: 30.0,
                right: 0.0,
                up: 6.0,
                smoothing: 0.2,
                ..SHOULDER
            }
        );
    }
}
