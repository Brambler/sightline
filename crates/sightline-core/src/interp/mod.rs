//! Campath channel interpolation, matching HLAE's classes in
//! `shared/AfxMath.h` (advancedfx commit
//! `d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe`, MIT licence):
//!
//! | HLAE class | here | min keys |
//! |---|---|---|
//! | `CLinearDoubleInterpolation` | [`DoubleChannel::Linear`] | 2 |
//! | `CCubicDoubleInterpolation` | [`DoubleChannel::Cubic`] | 4 |
//! | `CSLinearQuaternionInterpolation` | [`QuatChannel::SLinear`] | 2 |
//! | `CSCubicQuaternionInterpolation` | [`QuatChannel::SCubic`] | 4 |
//!
//! HLAE's campath mode `default` means cubic / sCubic.
//!
//! Linear and sLinear hold the end values outside the key range. Cubic and
//! sCubic extrapolate the end segment; HLAE never evaluates there because the
//! hook clamps or skips first (see [`crate::path`]).

pub mod qspline;
pub mod spline;

use serde::{Deserialize, Serialize};

use crate::quat::{AFX_MATH_EPS, Quaternion};
use qspline::QSpline;

/// Interpolation for a scalar channel (X, Y, Z, FOV).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DoubleInterp {
    Linear,
    /// HLAE "cubic", also what "default" picks.
    #[default]
    Cubic,
}

/// Interpolation for the rotation channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum QuatInterp {
    SLinear,
    /// HLAE "sCubic", also what "default" picks.
    #[default]
    SCubic,
}

impl DoubleInterp {
    /// `CanEval()` threshold.
    pub fn min_keys(self) -> usize {
        match self {
            Self::Linear => 2,
            Self::Cubic => 4,
        }
    }
}

impl QuatInterp {
    /// `CanEval()` threshold.
    pub fn min_keys(self) -> usize {
        match self {
            Self::SLinear => 2,
            Self::SCubic => 4,
        }
    }
}

/// `CInterpolationMapView::GetNearestInterval` on sorted, unique `times`
/// (AfxMath.h L290): indices of the interval used for `t`, clamped to the
/// first or last interval. Needs at least 2 times.
pub fn nearest_interval(times: &[f64], t: f64) -> (usize, usize) {
    let n = times.len();
    if n < 2 {
        return (0, 0);
    }
    // std::map::upper_bound: first key > t.
    let upper = times.partition_point(|&k| k <= t);
    if upper == n {
        (n - 2, n - 1)
    } else if upper == 0 {
        (0, 1)
    } else {
        (upper - 1, upper)
    }
}

/// A built scalar channel. Build once per path change, evaluate per frame.
#[derive(Clone, Debug)]
pub enum DoubleChannel {
    Linear {
        t: Vec<f64>,
        v: Vec<f64>,
    },
    Cubic {
        t: Vec<f64>,
        v: Vec<f64>,
        y2: Vec<f64>,
    },
}

impl DoubleChannel {
    /// The key times.
    pub fn times(&self) -> &[f64] {
        match self {
            Self::Linear { t, .. } | Self::Cubic { t, .. } => t,
        }
    }

    /// Every key time, value and second derivative is a finite number.
    pub fn is_finite(&self) -> bool {
        let all = |s: &[f64]| s.iter().all(|x| x.is_finite());
        match self {
            Self::Linear { t, v } => all(t) && all(v),
            Self::Cubic { t, v, y2 } => all(t) && all(v) && all(y2),
        }
    }

    /// `None` when HLAE's `CanEval()` would be false (too few keys).
    /// `t` must be strictly increasing.
    pub fn new(mode: DoubleInterp, t: Vec<f64>, v: Vec<f64>) -> Option<Self> {
        if t.len() < mode.min_keys() || v.len() != t.len() {
            return None;
        }
        Some(match mode {
            DoubleInterp::Linear => Self::Linear { t, v },
            DoubleInterp::Cubic => {
                let y2 = spline::spline(&t, &v, false, 0.0, false, 0.0);
                Self::Cubic { t, v, y2 }
            }
        })
    }

    pub fn eval(&self, x: f64) -> f64 {
        match self {
            Self::Linear { t, v } => {
                let (lo, hi) = nearest_interval(t, x);
                let lower_t = t[lo];
                let lower_v = v[lo];
                if x <= lower_t {
                    return lower_v;
                }
                let upper_t = t[hi];
                let upper_v = v[hi];
                if upper_t <= x {
                    return upper_v;
                }
                let delta_t = upper_t - lower_t;
                (1.0 - (x - lower_t) / delta_t) * lower_v + ((x - lower_t) / delta_t) * upper_v
            }
            Self::Cubic { t, v, y2 } => spline::splint(t, v, y2, x),
        }
    }

    /// An upper bound on `|v''|` (per second²) anywhere in `[a, b]`, for the
    /// wall check's chord bound. A cubic's second derivative is linear
    /// between keys, `y2[i]` at key `i`, and continuous across keys (the
    /// spline is C²), so the largest `|y2|` of the pieces `[a, b]` touches
    /// bounds it; `splint` extends the end pieces outside the keys, and so do
    /// those pieces' `y2`. A linear channel is straight between keys (0) but
    /// kinks at a key strictly inside `(a, b)`: infinite then. Non-finite
    /// values give infinity, never a small bound.
    pub fn curvature_bound(&self, a: f64, b: f64) -> f64 {
        if !(a.is_finite() && b.is_finite()) {
            return f64::INFINITY;
        }
        let (a, b) = (a.min(b), a.max(b));
        match self {
            Self::Linear { t, .. } => {
                if t.iter().any(|&k| a < k && k < b) {
                    f64::INFINITY
                } else {
                    0.0
                }
            }
            Self::Cubic { t, y2, .. } => {
                let lo = spline::bisect(t, a);
                let hi = (spline::bisect(t, b) + 1).min(y2.len() - 1);
                let mut m: f64 = 0.0;
                for v in &y2[lo..=hi] {
                    if !v.is_finite() {
                        return f64::INFINITY;
                    }
                    m = m.max(v.abs());
                }
                m
            }
        }
    }
}

/// A built rotation channel.
#[derive(Clone, Debug)]
pub enum QuatChannel {
    SLinear { t: Vec<f64>, q: Vec<Quaternion> },
    SCubic(QSpline),
}

impl QuatChannel {
    /// `None` when HLAE's `CanEval()` would be false (too few keys).
    /// `t` must be strictly increasing.
    pub fn new(mode: QuatInterp, t: Vec<f64>, q: Vec<Quaternion>) -> Option<Self> {
        if t.len() < mode.min_keys() || q.len() != t.len() {
            return None;
        }
        match mode {
            QuatInterp::SLinear => Some(Self::SLinear { t, q }),
            QuatInterp::SCubic => {
                // CSCubicQuaternionInterpolation::Eval rebuild: flip each key
                // to the same hemisphere as the (already flipped) previous one.
                let mut q_y = Vec::with_capacity(q.len());
                let mut q_last = Quaternion::IDENTITY;
                for (i, &key) in q.iter().enumerate() {
                    let mut k = key;
                    if 0 < i && k.dot(q_last) < 0.0 {
                        k = -1.0 * k;
                    }
                    q_y.push(k.xyzw());
                    q_last = k;
                }
                let wi = [0.0; 3];
                let wf = [0.0; 3];
                QSpline::new(&t, &q_y, 2, AFX_MATH_EPS, wi, wf)
                    .ok()
                    .map(Self::SCubic)
            }
        }
    }

    pub fn eval(&self, x: f64) -> Quaternion {
        match self {
            Self::SLinear { t, q } => {
                let (lo, hi) = nearest_interval(t, x);
                let lower_t = t[lo];
                let lower_v = q[lo];
                if x <= lower_t {
                    return lower_v;
                }
                let upper_t = t[hi];
                let mut upper_v = q[hi];
                if upper_t <= x {
                    return upper_v;
                }
                if upper_v.dot(lower_v) < 0.0 {
                    upper_v = -1.0 * upper_v;
                }
                let delta_t = upper_t - lower_t;
                lower_v.slerp(upper_v, (x - lower_t) / delta_t)
            }
            Self::SCubic(s) => {
                let q = s.eval(x);
                Quaternion::new(q[3], q[0], q[1], q[2])
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_interval_matches_hlae() {
        let t = [0.0, 1.0, 2.0];
        assert_eq!(nearest_interval(&t, -5.0), (0, 1));
        assert_eq!(nearest_interval(&t, 0.0), (0, 1));
        assert_eq!(nearest_interval(&t, 0.5), (0, 1));
        assert_eq!(nearest_interval(&t, 1.0), (1, 2));
        assert_eq!(nearest_interval(&t, 2.0), (1, 2));
        assert_eq!(nearest_interval(&t, 7.0), (1, 2));
    }

    #[test]
    fn linear_holds_ends_and_hits_midpoint() {
        let c = DoubleChannel::new(DoubleInterp::Linear, vec![0.0, 2.0], vec![10.0, 20.0]).unwrap();
        assert_eq!(c.eval(-1.0), 10.0);
        assert_eq!(c.eval(1.0), 15.0);
        assert_eq!(c.eval(3.0), 20.0);
    }

    #[test]
    fn can_eval_thresholds() {
        let t = vec![0.0, 1.0, 2.0];
        let v = vec![0.0; 3];
        assert!(DoubleChannel::new(DoubleInterp::Cubic, t.clone(), v.clone()).is_none());
        assert!(DoubleChannel::new(DoubleInterp::Linear, t.clone(), v).is_some());
        let q = vec![Quaternion::IDENTITY; 3];
        assert!(QuatChannel::new(QuatInterp::SCubic, t.clone(), q.clone()).is_none());
        assert!(QuatChannel::new(QuatInterp::SLinear, t, q).is_some());
    }

    #[test]
    fn slinear_takes_short_way() {
        let a = Quaternion::IDENTITY;
        // Same rotation as identity-ish but in the opposite hemisphere.
        let b = -1.0 * Quaternion::from_euler(crate::quat::QEulerAngles::new(0.0, 10.0, 0.0));
        let c = QuatChannel::new(QuatInterp::SLinear, vec![0.0, 1.0], vec![a, b]).unwrap();
        let mid = c.eval(0.5).to_euler();
        assert!((mid.yaw - 5.0).abs() < 1e-12, "yaw {}", mid.yaw);
    }
}
