//! Cubic spline: `spline` and `splint` from HLAE's `shared/AfxMath.cpp`
//! (Numerical Recipes in C, 0-indexed), advancedfx commit
//! `d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe`, MIT licence.
//!
//! HLAE calls `spline(T, X, n, false, 0.0, false, 0.0, X2)`: a **clamped**
//! spline with zero first derivative at both ends, so cubic paths ease in and
//! out at the first and last key.

// Index loops are kept so the port reads line by line against the C source.
#![allow(clippy::needless_range_loop)]

/// Second derivatives for a cubic spline through `(x[i], y[i])`.
///
/// `y1_natural` / `yn_natural` pick a natural end (`y'' = 0`); otherwise the
/// end has first derivative `yp1` / `ypn`. Needs `x` strictly increasing and
/// at least 2 points.
pub fn spline(
    x: &[f64],
    y: &[f64],
    y1_natural: bool,
    yp1: f64,
    yn_natural: bool,
    ypn: f64,
) -> Vec<f64> {
    let n = x.len();
    assert!(n >= 2 && y.len() == n, "spline needs >= 2 matching points");
    let mut y2 = vec![0.0; n];
    let mut u = vec![0.0; n];

    if y1_natural {
        y2[0] = 0.0;
        u[0] = 0.0;
    } else {
        y2[0] = -0.5;
        u[0] = (3.0 / (x[1] - x[0])) * ((y[1] - y[0]) / (x[1] - x[0]) - yp1);
    }

    for i in 1..n - 1 {
        let sig = (x[i] - x[i - 1]) / (x[i + 1] - x[i - 1]);
        let p = sig * y2[i - 1] + 2.0;
        y2[i] = (sig - 1.0) / p;
        u[i] = (y[i + 1] - y[i]) / (x[i + 1] - x[i]) - (y[i] - y[i - 1]) / (x[i] - x[i - 1]);
        u[i] = (6.0 * u[i] / (x[i + 1] - x[i - 1]) - sig * u[i - 1]) / p;
    }

    let (qn, un) = if yn_natural {
        (0.0, 0.0)
    } else {
        (
            0.5,
            (3.0 / (x[n - 1] - x[n - 2])) * (ypn - (y[n - 1] - y[n - 2]) / (x[n - 1] - x[n - 2])),
        )
    };
    y2[n - 1] = (un - qn * u[n - 2]) / (qn * y2[n - 2] + 1.0);

    for k in (0..n - 1).rev() {
        y2[k] = y2[k] * y2[k + 1] + u[k];
    }
    y2
}

/// Bisection used by `splint` and `qspline_interp`: the `klo` with
/// `xa[klo] <= x < xa[klo + 1]`, clamped to the first and last interval.
pub(crate) fn bisect(xa: &[f64], x: f64) -> usize {
    let mut klo = 0;
    let mut khi = xa.len() - 1;
    while khi - klo > 1 {
        let k = (khi + klo) >> 1;
        if xa[k] > x {
            khi = k;
        } else {
            klo = k;
        }
    }
    klo
}

/// Evaluate the spline at `x`. Outside `[xa[0], xa[n-1]]` this extrapolates
/// the end cubic, like HLAE; callers clamp the range first.
pub fn splint(xa: &[f64], ya: &[f64], y2a: &[f64], x: f64) -> f64 {
    let klo = bisect(xa, x);
    let khi = klo + 1;
    let h = xa[khi] - xa[klo];
    let a = (xa[khi] - x) / h;
    let b = (x - xa[klo]) / h;
    a * ya[klo]
        + b * ya[khi]
        + ((a * a * a - a) * y2a[klo] + (b * b * b - b) * y2a[khi]) * (h * h) / 6.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_through_keys_with_zero_end_slope() {
        let x = [0.0, 1.0, 2.5, 4.0];
        let y = [0.0, 256.0, 512.0, 640.0];
        let y2 = spline(&x, &y, false, 0.0, false, 0.0);
        for (&xi, &yi) in x.iter().zip(&y) {
            assert!((splint(&x, &y, &y2, xi) - yi).abs() < 1e-12);
        }
        let d = 1e-6;
        let s0 = (splint(&x, &y, &y2, d) - splint(&x, &y, &y2, 0.0)) / d;
        let s1 = (splint(&x, &y, &y2, 4.0) - splint(&x, &y, &y2, 4.0 - d)) / d;
        assert!(s0.abs() < 1e-3 && s1.abs() < 1e-3, "end slopes {s0} {s1}");
    }

    #[test]
    fn bisect_picks_interval() {
        let x = [0.0, 1.0, 2.0, 3.0];
        assert_eq!(bisect(&x, -1.0), 0);
        assert_eq!(bisect(&x, 0.0), 0);
        assert_eq!(bisect(&x, 1.0), 1);
        assert_eq!(bisect(&x, 2.9), 2);
        assert_eq!(bisect(&x, 3.0), 2);
        assert_eq!(bisect(&x, 9.0), 2);
    }
}
