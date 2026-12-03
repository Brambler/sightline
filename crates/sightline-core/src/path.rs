//! Camera paths: keyframes plus per-channel interpolation, evaluated exactly
//! the way HLAE's `CamPath` and the CS2 hook do.
//!
//! - `CamPath::Eval` (shared/CamPath.cpp L382) evaluates X, Y, Z, rotation
//!   and FOV as five independent channels.
//! - `CamPath::CanEval` (L372) needs every channel's `CanEval`: 4+ keys for
//!   cubic/sCubic, 2+ for linear/sLinear.
//! - The hook (AfxHookSource2/main.cpp L676-688) clamps time to the key range
//!   only if `hold` is set, and otherwise leaves the game camera alone outside
//!   it ("no extrapolation").
//!
//! Positions are Source units, rotations Source-space quaternions, FOV in
//! degrees as HLAE stores it. Key times are [`Tick`]s; evaluation converts to
//! campath seconds through [`TickRate::seconds`] so the spline sees the same
//! numbers HLAE does.

use serde::{Deserialize, Serialize};

use crate::interp::{DoubleChannel, DoubleInterp, QuatChannel, QuatInterp};
use crate::quat::{QEulerAngles, Quaternion};
use crate::time::{Tick, TickRate};
use crate::visuals::Visuals;

/// HLAE's default FOV for a key (`CamPathValue` default).
pub const DEFAULT_FOV: f64 = 90.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraKey {
    pub tick: Tick,
    /// Source units.
    pub pos: [f64; 3],
    /// Source space.
    pub rot: Quaternion,
    /// Degrees.
    pub fov: f64,
}

impl CameraKey {
    /// Like HLAE's `CamPathValue(x, y, z, pitch, yaw, roll, fov)`.
    pub fn from_euler(tick: Tick, pos: [f64; 3], angles: QEulerAngles, fov: f64) -> Self {
        Self {
            tick,
            pos,
            rot: Quaternion::from_euler(angles),
            fov,
        }
    }
}

/// One evaluated camera pose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CamPose {
    pub pos: [f64; 3],
    pub rot: Quaternion,
    pub fov: f64,
}

impl CamPose {
    /// The angles the CS2 hook hands the game.
    pub fn game_angles(&self) -> QEulerAngles {
        self.rot.to_euler()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraPath {
    pub name: String,
    /// Sorted by tick, no two keys on the same tick (HLAE keys a `std::map`
    /// by time).
    keys: Vec<CameraKey>,
    pub position_interp: DoubleInterp,
    pub rotation_interp: QuatInterp,
    pub fov_interp: DoubleInterp,
    pub hold: bool,
    /// What the render shows; `None` = the project's render settings.
    #[serde(default)]
    pub visuals: Option<Visuals>,
    /// Unticked in the Render queue (left out of "Render queued"). Older
    /// files have no field: everything is queued.
    #[serde(default, skip_serializing_if = "crate::is_false")]
    pub left_out: bool,
}

impl CameraPath {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            keys: Vec::new(),
            position_interp: DoubleInterp::default(),
            rotation_interp: QuatInterp::default(),
            fov_interp: DoubleInterp::default(),
            hold: false,
            visuals: None,
            left_out: false,
        }
    }

    pub fn keys(&self) -> &[CameraKey] {
        &self.keys
    }

    /// Insert a key, replacing any key on the same tick. Returns its index.
    pub fn insert(&mut self, key: CameraKey) -> usize {
        match self
            .keys
            .binary_search_by(|k| k.tick.0.total_cmp(&key.tick.0))
        {
            Ok(i) => {
                self.keys[i] = key;
                i
            }
            Err(i) => {
                self.keys.insert(i, key);
                i
            }
        }
    }

    pub fn remove(&mut self, index: usize) -> CameraKey {
        self.keys.remove(index)
    }

    /// Replace key `index` with `key`, keeping the keys sorted. Returns the
    /// key's new index, or `None` (changing nothing) when another key
    /// already sits on `key.tick`.
    pub fn replace(&mut self, index: usize, key: CameraKey) -> Option<usize> {
        let taken = self
            .keys
            .iter()
            .enumerate()
            .any(|(i, k)| i != index && k.tick == key.tick);
        if taken || index >= self.keys.len() {
            return None;
        }
        self.keys.remove(index);
        Some(self.insert(key))
    }

    /// Re-establish the key invariants (sorted, unique ticks; last wins).
    /// Call after deserializing.
    pub fn normalize(&mut self) {
        let keys = std::mem::take(&mut self.keys);
        for k in keys {
            self.insert(k);
        }
    }

    pub fn tick_range(&self) -> Option<(Tick, Tick)> {
        Some((self.keys.first()?.tick, self.keys.last()?.tick))
    }

    /// HLAE `CamPath::CanEval`.
    pub fn can_eval(&self) -> bool {
        let n = self.keys.len();
        n >= self.position_interp.min_keys()
            && n >= self.rotation_interp.min_keys()
            && n >= self.fov_interp.min_keys()
    }

    /// Build the channels. `None` when HLAE could not evaluate this path.
    pub fn evaluator(&self, rate: TickRate) -> Option<PathEvaluator> {
        if !self.can_eval() {
            return None;
        }
        let t: Vec<f64> = self.keys.iter().map(|k| rate.seconds(k.tick)).collect();
        let channel = |mode, f: fn(&CameraKey) -> f64| {
            DoubleChannel::new(mode, t.clone(), self.keys.iter().map(f).collect())
        };
        Some(PathEvaluator {
            x: channel(self.position_interp, |k| k.pos[0])?,
            y: channel(self.position_interp, |k| k.pos[1])?,
            z: channel(self.position_interp, |k| k.pos[2])?,
            r: QuatChannel::new(
                self.rotation_interp,
                t.clone(),
                self.keys.iter().map(|k| k.rot).collect(),
            )?,
            fov: channel(self.fov_interp, |k| k.fov)?,
            lower: t[0],
            upper: t[t.len() - 1],
            hold: self.hold,
            rate,
        })
    }
}

/// A camera path ready to evaluate. Rebuild it whenever the path changes.
#[derive(Clone, Debug)]
pub struct PathEvaluator {
    x: DoubleChannel,
    y: DoubleChannel,
    z: DoubleChannel,
    r: QuatChannel,
    fov: DoubleChannel,
    lower: f64,
    upper: f64,
    hold: bool,
    rate: TickRate,
}

impl PathEvaluator {
    /// HLAE `CamPath::Eval` with no range handling.
    pub fn eval_raw(&self, t: f64) -> CamPose {
        CamPose {
            pos: [self.x.eval(t), self.y.eval(t), self.z.eval(t)],
            rot: self.r.eval(t),
            fov: self.fov.eval(t),
        }
    }

    /// What the CS2 hook does at campath time `t` (seconds): clamp if
    /// `hold`, then `None` outside the key range.
    pub fn eval_seconds(&self, t: f64) -> Option<CamPose> {
        let mut t = t;
        if self.hold {
            if t > self.upper {
                t = self.upper;
            } else if t < self.lower {
                t = self.lower;
            }
        }
        (self.lower <= t && t <= self.upper).then(|| self.eval_raw(t))
    }

    /// [`Self::eval_seconds`] at a demo tick.
    pub fn eval_tick(&self, tick: Tick) -> Option<CamPose> {
        self.eval_seconds(self.rate.seconds(tick))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(tick: i32, x: f64) -> CameraKey {
        CameraKey::from_euler(
            Tick::from_int(tick),
            [x, 0.0, 0.0],
            QEulerAngles::default(),
            DEFAULT_FOV,
        )
    }

    #[test]
    fn insert_keeps_order_and_replaces_same_tick() {
        let mut p = CameraPath::new("a");
        p.insert(key(64, 1.0));
        p.insert(key(0, 0.0));
        p.insert(key(64, 2.0));
        assert_eq!(p.keys().len(), 2);
        assert_eq!(p.keys()[1].pos[0], 2.0);
    }

    #[test]
    fn replace_resorts_and_refuses_collisions() {
        let mut p = CameraPath::new("a");
        for i in 0..3 {
            p.insert(key(i * 64, f64::from(i)));
        }
        // Move the first key past the last.
        assert_eq!(p.replace(0, key(200, 9.0)), Some(2));
        assert_eq!(p.keys()[2].pos[0], 9.0);
        assert_eq!(p.keys()[0].tick, Tick::from_int(64));
        // Same tick, new value: fine.
        assert_eq!(p.replace(0, key(64, 5.0)), Some(0));
        // Onto another key's tick: refused, nothing changes.
        let before = p.clone();
        assert_eq!(p.replace(0, key(128, 1.0)), None);
        assert_eq!(p, before);
        assert_eq!(p.replace(7, key(1, 1.0)), None);
    }

    #[test]
    fn cubic_needs_four_keys() {
        let mut p = CameraPath::new("a");
        for i in 0..3 {
            p.insert(key(i * 64, f64::from(i)));
        }
        assert!(p.evaluator(TickRate::CS2_DEMO).is_none());
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        assert!(p.evaluator(TickRate::CS2_DEMO).is_some());
    }

    #[test]
    fn no_extrapolation_unless_hold() {
        let mut p = CameraPath::new("a");
        for i in 0..4 {
            p.insert(key(i * 64, f64::from(i) * 100.0));
        }
        let e = p.evaluator(TickRate::CS2_DEMO).unwrap();
        assert!(e.eval_tick(Tick::from_int(-1)).is_none());
        assert!(e.eval_tick(Tick::from_int(193)).is_none());
        assert_eq!(e.eval_tick(Tick::from_int(64)).unwrap().pos[0], 100.0);

        p.hold = true;
        let e = p.evaluator(TickRate::CS2_DEMO).unwrap();
        assert_eq!(e.eval_tick(Tick::from_int(-50)).unwrap().pos[0], 0.0);
        assert_eq!(e.eval_tick(Tick::from_int(999)).unwrap().pos[0], 300.0);
    }
}
