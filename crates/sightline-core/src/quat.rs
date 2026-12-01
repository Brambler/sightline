//! Quaternions and Euler angles, ported line by line from HLAE.
//!
//! Source: `shared/AfxMath.cpp` and `shared/AfxMath.h` in advancedfx at commit
//! `d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe` (HLAE v2.193.2), MIT licence,
//! Copyright (c) advancedfx.org.
//!
//! The arithmetic keeps HLAE's operation order so results match HLAE's own
//! build to the last bit or close to it. `fixtures/hlae/interp_golden.json`
//! (written by `tools/hlae-golden`) checks that.
//!
//! All quaternions here are in **Source space** (x forward, y left, z up).
//! Renderer conversions live in [`crate::coords`], nowhere else.

use std::f64::consts::PI;
use std::ops::{Mul, Neg};

use serde::{Deserialize, Serialize};

/// `AFX_MATH_EPS` in AfxMath.h.
pub const AFX_MATH_EPS: f64 = 1.0e-6;

/// Euler angles in degrees, Source order and signs (HLAE `QEulerAngles`).
///
/// Positive pitch looks down, positive yaw turns left (towards +y),
/// positive roll banks right.
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct QEulerAngles {
    pub pitch: f64,
    pub yaw: f64,
    pub roll: f64,
}

impl QEulerAngles {
    pub const fn new(pitch: f64, yaw: f64, roll: f64) -> Self {
        Self { pitch, yaw, roll }
    }
}

/// Euler angles in radians (HLAE `QREulerAngles`).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct QREulerAngles {
    pub pitch: f64,
    pub yaw: f64,
    pub roll: f64,
}

impl QREulerAngles {
    /// `QREulerAngles::FromQEulerAngles`: degrees to radians as `M_PI * a / 180.0`.
    pub fn from_degrees(a: QEulerAngles) -> Self {
        Self {
            pitch: PI * a.pitch / 180.0,
            yaw: PI * a.yaw / 180.0,
            roll: PI * a.roll / 180.0,
        }
    }

    /// `QREulerAngles::ToQEulerAngles`: radians to degrees as `180.0 * a / M_PI`.
    pub fn to_degrees(self) -> QEulerAngles {
        QEulerAngles {
            pitch: 180.0 * self.pitch / PI,
            yaw: 180.0 * self.yaw / PI,
            roll: 180.0 * self.roll / PI,
        }
    }
}

/// HLAE `Quaternion`: `w + xi + yj + zk`, Hamilton convention.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Quaternion {
    pub w: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Default for Quaternion {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quaternion {
    pub const IDENTITY: Self = Self::new(1.0, 0.0, 0.0, 0.0);

    pub const fn new(w: f64, x: f64, y: f64, z: f64) -> Self {
        Self { w, x, y, z }
    }

    /// `Quaternion::FromQREulerAngles`: `qYawZ * qPitchY * qRollX`.
    pub fn from_radians(a: QREulerAngles) -> Self {
        let q_pitch_y = Self::new((a.pitch / 2.0).cos(), 0.0, (a.pitch / 2.0).sin(), 0.0);
        let q_yaw_z = Self::new((a.yaw / 2.0).cos(), 0.0, 0.0, (a.yaw / 2.0).sin());
        let q_roll_x = Self::new((a.roll / 2.0).cos(), (a.roll / 2.0).sin(), 0.0, 0.0);
        q_yaw_z * q_pitch_y * q_roll_x
    }

    /// Same as HLAE's `CamPathValue(x, y, z, pitch, yaw, roll, fov)` rotation:
    /// `FromQREulerAngles(QREulerAngles::FromQEulerAngles(...))`.
    pub fn from_euler(a: QEulerAngles) -> Self {
        Self::from_radians(QREulerAngles::from_degrees(a))
    }

    /// `Quaternion::ToQREulerAngles`.
    pub fn to_radians(self) -> QREulerAngles {
        let sqw = self.w * self.w;
        let sqx = self.x * self.x;
        let sqy = self.y * self.y;
        let sqz = self.z * self.z;

        let ssq = sqx + sqy + sqz + sqw;
        let invs = if ssq != 0.0 { 1.0 / ssq } else { 0.0 };
        let m00 = (sqx - sqy - sqz + sqw) * invs;
        let m22 = (-sqx - sqy + sqz + sqw) * invs;
        let m10 = 2.0 * (self.x * self.y + self.z * self.w) * invs;
        let m20 = 2.0 * (self.x * self.z - self.y * self.w) * invs;
        let m21 = 2.0 * (self.y * self.z + self.x * self.w) * invs;

        let sin_y_pitch = -m20;
        if sin_y_pitch > 1.0 - AFX_MATH_EPS {
            QREulerAngles {
                pitch: PI / 2.0,
                yaw: 0.0,
                roll: -2.0 * (self.z * invs).atan2(self.w * invs),
            }
        } else if sin_y_pitch < -1.0 + AFX_MATH_EPS {
            QREulerAngles {
                pitch: -PI / 2.0,
                yaw: 0.0,
                roll: 2.0 * (self.z * invs).atan2(self.w * invs),
            }
        } else {
            QREulerAngles {
                pitch: sin_y_pitch.asin(),
                yaw: m10.atan2(m00),
                roll: m21.atan2(m22),
            }
        }
    }

    /// What the CS2 hook hands the game: `R.ToQREulerAngles().ToQEulerAngles()`
    /// (AfxHookSource2/main.cpp L688).
    pub fn to_euler(self) -> QEulerAngles {
        self.to_radians().to_degrees()
    }

    /// HLAE `DotProduct(Quaternion, Quaternion)`.
    pub fn dot(self, o: Self) -> f64 {
        self.w * o.w + self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// `[X, Y, Z, W]`, the layout qspline uses.
    pub(crate) fn xyzw(self) -> [f64; 4] {
        [self.x, self.y, self.z, self.w]
    }

    /// `Quaternion::GetAng`: angle from `self` to `y` and the rotation axis.
    pub fn get_ang(self, y: Self) -> (f64, [f64; 3]) {
        let mut axis = [0.0; 3];
        let ang = getang(&self.xyzw(), &y.xyzw(), &mut axis);
        (ang, axis)
    }

    /// `Quaternion::Slerp`.
    pub fn slerp(self, y: Self, t: f64) -> Self {
        let (dtheta, axis) = self.get_ang(y);
        let h = t * dtheta / 2.0;
        let (s, c) = (h.sin(), h.cos());
        self * Self::new(c, axis[0] * s, axis[1] * s, axis[2] * s)
    }

    /// Rotate a vector: `q * (0, v) * conj(q)` for a unit quaternion.
    /// Not HLAE code; used for directions in tests and the renderer bridge.
    pub fn rotate(self, v: [f64; 3]) -> [f64; 3] {
        let p = Self::new(0.0, v[0], v[1], v[2]);
        let conj = Self::new(self.w, -self.x, -self.y, -self.z);
        let r = self * p * conj;
        [r.x, r.y, r.z]
    }
}

/// HLAE `Quaternion operator *(Quaternion a, Quaternion b)`.
impl Mul for Quaternion {
    type Output = Self;
    fn mul(self, b: Self) -> Self {
        let a = self;
        Self::new(
            a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
            a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
            a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
            a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        )
    }
}

/// HLAE `Quaternion operator *(double a, Quaternion b)`.
impl Mul<Quaternion> for f64 {
    type Output = Quaternion;
    fn mul(self, b: Quaternion) -> Quaternion {
        Quaternion::new(self * b.w, self * b.x, self * b.y, self * b.z)
    }
}

/// HLAE writes `-1.0 * q`; multiplying by -1 is exact, so this is the same.
impl Neg for Quaternion {
    type Output = Self;
    fn neg(self) -> Self {
        -1.0 * self
    }
}

// ---- qspline helpers shared with `interp::qspline` -------------------------
//
// From James McEnnan's qspline (2003, public domain / CC0) as included in
// HLAE's AfxMath.cpp.

pub(crate) fn dot3(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `crossp(b, c, a)`: `a = b x c`.
pub(crate) fn crossp(b: &[f64; 3], c: &[f64; 3]) -> [f64; 3] {
    [
        b[1] * c[2] - b[2] * c[1],
        b[2] * c[0] - b[0] * c[2],
        b[0] * c[1] - b[1] * c[0],
    ]
}

/// `unvec(a, au)`: unit vector of `a` into `au`, returns `|a|`.
pub(crate) fn unvec(a: &[f64; 3], au: &mut [f64; 3]) -> f64 {
    let amag = dot3(a, a).sqrt();
    if amag > 0.0 {
        au[0] = a[0] / amag;
        au[1] = a[1] / amag;
        au[2] = a[2] / amag;
    } else {
        *au = [0.0; 3];
    }
    amag
}

/// `getang(qi, qf, e)`: rotation angle and axis between two `[x, y, z, w]`
/// quaternions.
pub(crate) fn getang(qi: &[f64; 4], qf: &[f64; 4], e: &mut [f64; 3]) -> f64 {
    let temp = [
        qi[3] * qf[0] - qi[0] * qf[3] - qi[1] * qf[2] + qi[2] * qf[1],
        qi[3] * qf[1] - qi[1] * qf[3] - qi[2] * qf[0] + qi[0] * qf[2],
        qi[3] * qf[2] - qi[2] * qf[3] - qi[0] * qf[1] + qi[1] * qf[0],
    ];
    let ca = qi[0] * qf[0] + qi[1] * qf[1] + qi[2] * qf[2] + qi[3] * qf[3];
    let sa = unvec(&temp, e);
    2.0 * sa.atan2(ca)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
    }

    #[test]
    fn yaw_turns_left_and_pitch_looks_down() {
        let fwd = [1.0, 0.0, 0.0];
        let yaw90 = Quaternion::from_euler(QEulerAngles::new(0.0, 90.0, 0.0));
        assert!(close(yaw90.rotate(fwd), [0.0, 1.0, 0.0], 1e-15));
        let pitch30 = Quaternion::from_euler(QEulerAngles::new(30.0, 0.0, 0.0));
        let d = pitch30.rotate(fwd);
        assert!(close(d, [30f64.to_radians().cos(), 0.0, -0.5], 1e-15));
    }

    #[test]
    fn euler_round_trip_away_from_gimbal_lock() {
        for &(p, y, r) in &[
            (10.0, 45.0, 0.0),
            (-15.0, 120.0, 5.0),
            (80.0, -170.0, -30.0),
        ] {
            let back = Quaternion::from_euler(QEulerAngles::new(p, y, r)).to_euler();
            assert!((back.pitch - p).abs() < 1e-12);
            assert!((back.yaw - y).abs() < 1e-12);
            assert!((back.roll - r).abs() < 1e-12);
        }
    }

    #[test]
    fn slerp_endpoints() {
        let a = Quaternion::from_euler(QEulerAngles::new(5.0, 10.0, 0.0));
        let b = Quaternion::from_euler(QEulerAngles::new(-20.0, 100.0, 3.0));
        let s0 = a.slerp(b, 0.0);
        let s1 = a.slerp(b, 1.0);
        assert!((s0.dot(a) - 1.0).abs() < 1e-15);
        assert!((s1.dot(b).abs() - 1.0).abs() < 1e-14);
        assert!((a.slerp(b, 0.37).norm() - 1.0).abs() < 1e-15);
    }
}
