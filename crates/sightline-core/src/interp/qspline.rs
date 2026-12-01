//! Quaternion spline ("sCubic"), ported line by line from HLAE.
//!
//! The algorithm is James McEnnan's qspline (2003), released to the public
//! domain (CC0), as included in HLAE's `shared/AfxMath.cpp` at advancedfx
//! commit `d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe` (MIT licence).
//!
//! It fits a spline through unit quaternions with continuous angular velocity
//! and acceleration, solving for the angular velocity at each interior key
//! with a few Gauss-Seidel passes (HLAE uses `maxit = 2`, `tol = 1e-6`) and
//! zero angular velocity at both ends. Between keys, `slew3` integrates a
//! cubic rotation vector from the left key.
//!
//! Only the quaternion output of `slew3` is ported: HLAE's
//! `CSCubicQuaternionInterpolation::Eval` discards the angular velocity and
//! acceleration it also returns, and they do not feed back into `q`.

// Index loops are kept so the port reads line by line against the C source.
#![allow(clippy::needless_range_loop)]

use super::spline::bisect;
use crate::quat::{AFX_MATH_EPS, crossp, dot3, getang, unvec};

/// Precomputed qspline for keys at strictly increasing times `x`.
#[derive(Clone, Debug)]
pub struct QSpline {
    x: Vec<f64>,
    /// Keys as `[x, y, z, w]`, already flipped to the short way round.
    y: Vec<[f64; 4]>,
    h: Vec<f64>,
    dtheta: Vec<f64>,
    e: Vec<[f64; 3]>,
    w: Vec<[f64; 3]>,
}

/// Errors from [`QSpline::new`] (HLAE's `qspline_init` would report these).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QSplineError {
    TooFewKeys,
    TimesNotIncreasing,
}

impl QSpline {
    /// `qspline_init(n, maxit, tol, wi, wf, x, y, h, dtheta, e, w)`.
    pub fn new(
        x: &[f64],
        y: &[[f64; 4]],
        maxit: u32,
        tol: f64,
        wi: [f64; 3],
        wf: [f64; 3],
    ) -> Result<Self, QSplineError> {
        let n = x.len();
        if n < 4 || y.len() != n {
            return Err(QSplineError::TooFewKeys);
        }
        let mut h = vec![0.0; n - 1];
        for i in 0..n - 1 {
            h[i] = x[i + 1] - x[i];
            if h[i] <= 0.0 {
                return Err(QSplineError::TimesNotIncreasing);
            }
        }
        let mut e = vec![[0.0; 3]; n - 1];
        let mut dtheta = vec![0.0; n - 1];
        for i in 0..n - 1 {
            dtheta[i] = getang(&y[i], &y[i + 1], &mut e[i]);
        }
        let mut w = vec![[0.0; 3]; n];
        rates(maxit, tol, &wi, &wf, &h, &dtheta, &e, &mut w);
        Ok(Self {
            x: x.to_vec(),
            y: y.to_vec(),
            h,
            dtheta,
            e,
            w,
        })
    }

    /// `qspline_interp(n, xi, ...)`: quaternion `[x, y, z, w]` at time `xi`.
    pub fn eval(&self, xi: f64) -> [f64; 4] {
        let klo = bisect(&self.x, xi);
        let s = Slew3::init(
            self.h[klo],
            self.dtheta[klo],
            &self.e[klo],
            &self.w[klo],
            &self.w[klo + 1],
        );
        s.q(xi - self.x[klo], self.h[klo], &self.y[klo])
    }
}

/// `rates`: angular velocities at the interior keys.
#[allow(clippy::too_many_arguments)]
fn rates(
    maxit: u32,
    tol: f64,
    wi: &[f64; 3],
    wf: &[f64; 3],
    h: &[f64],
    dtheta: &[f64],
    e: &[[f64; 3]],
    w: &mut [[f64; 3]],
) {
    let n = w.len();
    let mut a = vec![0.0; n - 1];
    let mut b = vec![0.0; n - 1];
    let mut c = vec![0.0; n - 1];
    let mut wprev = vec![[0.0; 3]; n];

    let mut iter = 0;
    loop {
        wprev[1..n - 1].copy_from_slice(&w[1..n - 1]);

        // Set up the tridiagonal matrix; w holds the right-hand side.
        for i in 1..n - 1 {
            a[i] = 2.0 / h[i - 1];
            b[i] = 4.0 / h[i - 1] + 4.0 / h[i];
            c[i] = 2.0 / h[i];

            let temp1 = rf(&e[i - 1], dtheta[i - 1], &wprev[i]);
            for j in 0..3 {
                w[i][j] = 6.0
                    * (dtheta[i - 1] * e[i - 1][j] / (h[i - 1] * h[i - 1])
                        + dtheta[i] * e[i][j] / (h[i] * h[i]))
                    - temp1[j];
            }
        }

        // Boundary conditions.
        let temp1 = bd(&e[0], dtheta[0], 1, wi);
        let temp2 = bd(&e[n - 2], dtheta[n - 2], 0, wf);
        for j in 0..3 {
            w[1][j] -= a[1] * temp1[j];
            w[n - 2][j] -= c[n - 2] * temp2[j];
        }

        // Forward elimination.
        for i in 1..n - 2 {
            b[i + 1] -= c[i] * a[i + 1] / b[i];
            let temp1 = bd(&e[i], dtheta[i], 1, &w[i]);
            for j in 0..3 {
                w[i + 1][j] -= temp1[j] * a[i + 1] / b[i];
            }
        }

        // Back substitution.
        for j in 0..3 {
            w[n - 2][j] /= b[n - 2];
        }
        for i in (1..n - 2).rev() {
            let temp1 = bd(&e[i], dtheta[i], 0, &w[i + 1]);
            for j in 0..3 {
                w[i][j] = (w[i][j] - c[i] * temp1[j]) / b[i];
            }
        }

        let mut dw = 0.0;
        for i in 1..n - 1 {
            for j in 0..3 {
                dw += (w[i][j] - wprev[i][j]) * (w[i][j] - wprev[i][j]);
            }
        }
        let dw = f64::sqrt(dw);

        // C: `do { ... } while(iter++ < maxit && dw > tol);`
        let more = iter < maxit;
        iter += 1;
        if !(more && dw > tol) {
            break;
        }
    }

    w[0] = *wi;
    w[n - 1] = *wf;
}

/// `bd`: boundary/transfer term for the rotation-vector derivative.
fn bd(e: &[f64; 3], dtheta: f64, flag: i32, xin: &[f64; 3]) -> [f64; 3] {
    if dtheta > AFX_MATH_EPS {
        let ca = dtheta.cos();
        let sa = dtheta.sin();
        let (b1, b2) = if flag == 0 {
            (0.5 * dtheta * sa / (1.0 - ca), 0.5 * dtheta)
        } else {
            (sa / dtheta, (ca - 1.0) / dtheta)
        };
        let b0 = dot3(xin, e);
        let temp2 = crossp(e, xin);
        let temp1 = crossp(&temp2, e);
        [
            b0 * e[0] + b1 * temp1[0] + b2 * temp2[0],
            b0 * e[1] + b1 * temp1[1] + b2 * temp2[1],
            b0 * e[2] + b1 * temp1[2] + b2 * temp2[2],
        ]
    } else {
        *xin
    }
}

/// `rf`: nonlinear right-hand-side term.
fn rf(e: &[f64; 3], dtheta: f64, win: &[f64; 3]) -> [f64; 3] {
    if dtheta > AFX_MATH_EPS {
        let ca = dtheta.cos();
        let sa = dtheta.sin();
        let temp2 = crossp(e, win);
        let temp1 = crossp(&temp2, e);
        let dot = dot3(win, e);
        let mag = dot3(win, win);
        let c1 = 1.0 - ca;
        let r0 = 0.5 * (mag - dot * dot) * (dtheta - sa) / c1;
        let r1 = dot * (dtheta * sa - 2.0 * c1) / (dtheta * c1);
        [
            r0 * e[0] + r1 * temp1[0],
            r0 * e[1] + r1 * temp1[1],
            r0 * e[2] + r1 * temp1[2],
        ]
    } else {
        [0.0; 3]
    }
}

/// The polynomial coefficients `slew3_init` keeps in static storage in C.
/// Only `a` (the rotation vector) is needed for `q`.
struct Slew3 {
    a: [[f64; 3]; 3],
}

impl Slew3 {
    /// `slew3_init(dt, dtheta, e, wi, ai, wf, af)`; `ai`/`af` are unused in C.
    fn init(dt: f64, dtheta: f64, e: &[f64; 3], wi: &[f64; 3], wf: &[f64; 3]) -> Self {
        let mut a = [[0.0; 3]; 3];
        if dt <= 0.0 {
            return Self { a };
        }
        let sa = dtheta.sin();
        let ca = dtheta.cos();
        let bvec = if dtheta > AFX_MATH_EPS {
            let c1 = 0.5 * sa * dtheta / (1.0 - ca);
            let c2 = 0.5 * dtheta;
            let b0 = dot3(e, wf);
            let bvec2 = crossp(e, wf);
            let bvec1 = crossp(&bvec2, e);
            [
                b0 * e[0] + c1 * bvec1[0] + c2 * bvec2[0],
                b0 * e[1] + c1 * bvec1[1] + c2 * bvec2[1],
                b0 * e[2] + c1 * bvec1[2] + c2 * bvec2[2],
            ]
        } else {
            *wf
        };
        for i in 0..3 {
            // b[0] = wi, b[2] = bvec in C.
            a[2][i] = e[i] * dtheta;
            a[0][i] = wi[i] * dt;
            a[1][i] = bvec[i] * dt - 3.0 * a[2][i];
        }
        Self { a }
    }

    /// The quaternion part of `slew3(t, dt, qi, q, omega, alpha, jerk)`.
    fn q(&self, t: f64, dt: f64, qi: &[f64; 4]) -> [f64; 4] {
        if dt <= 0.0 {
            // C returns without writing q; HLAE never reaches this (h > 0).
            return *qi;
        }
        let a = &self.a;
        let x = t / dt;
        let x1_0 = x - 1.0;
        let x1_1 = x1_0 * x1_0;
        let mut th0 = [0.0; 3];
        for i in 0..3 {
            th0[i] = ((x * a[2][i] + x1_0 * a[1][i]) * x + x1_1 * a[0][i]) * x;
        }
        let mut u = [0.0; 3];
        let ang = unvec(&th0, &mut u);
        let ca = (0.5 * ang).cos();
        let sa = (0.5 * ang).sin();
        [
            ca * qi[0] + sa * (u[2] * qi[1] - u[1] * qi[2] + u[0] * qi[3]),
            ca * qi[1] + sa * (-u[2] * qi[0] + u[0] * qi[2] + u[1] * qi[3]),
            ca * qi[2] + sa * (u[1] * qi[0] - u[0] * qi[1] + u[2] * qi[3]),
            ca * qi[3] + sa * (-u[0] * qi[0] - u[1] * qi[1] - u[2] * qi[2]),
        ]
    }
}
