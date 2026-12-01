//! Compare the Rust port against values produced by HLAE's own AfxMath.cpp
//! (`tools/hlae-golden`, output in `fixtures/hlae/interp_golden.json`).
//!
//! Run with `cargo test -p sightline-core --test hlae_golden -- --nocapture`
//! to see the largest error per quantity.

use serde::Deserialize;
use sightline_core::interp::{DoubleChannel, DoubleInterp, QuatChannel, QuatInterp};
use sightline_core::{CameraKey, CameraPath, QEulerAngles, Quaternion, Tick, TickRate};

#[derive(Deserialize)]
struct Fixture {
    hlae_commit: String,
    cases: Vec<Case>,
    euler_roundtrip: Vec<RoundTrip>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    position_interp: String,
    rotation_interp: String,
    fov_interp: String,
    keyframes: Vec<Key>,
    samples: Vec<Sample>,
}

#[derive(Deserialize)]
struct Key {
    t: f64,
    pos: [f64; 3],
    euler: [f64; 3],
    fov: f64,
    quat: [f64; 4],
}

#[derive(Deserialize)]
struct Sample {
    t: f64,
    pos: [f64; 3],
    quat: [f64; 4],
    euler: [f64; 3],
    fov: f64,
}

#[derive(Deserialize)]
struct RoundTrip {
    euler: [f64; 3],
    quat: [f64; 4],
    back: [f64; 3],
}

fn load() -> Fixture {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/hlae/interp_golden.json"
    );
    let text = std::fs::read_to_string(path).expect("read golden fixture");
    serde_json::from_str(&text).expect("parse golden fixture")
}

fn double_mode(s: &str) -> DoubleInterp {
    match s {
        "linear" => DoubleInterp::Linear,
        "cubic" => DoubleInterp::Cubic,
        other => panic!("unknown double interp {other}"),
    }
}

fn quat_mode(s: &str) -> QuatInterp {
    match s {
        "sLinear" => QuatInterp::SLinear,
        "sCubic" => QuatInterp::SCubic,
        other => panic!("unknown quat interp {other}"),
    }
}

fn q(a: [f64; 4]) -> Quaternion {
    Quaternion::new(a[0], a[1], a[2], a[3])
}

fn euler(a: [f64; 3]) -> QEulerAngles {
    QEulerAngles::new(a[0], a[1], a[2])
}

/// Difference of two angles in degrees, wrapped to [-180, 180].
fn ang_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

#[derive(Default)]
struct MaxErr {
    pos: f64,
    quat: f64,
    euler: f64,
    fov: f64,
}

impl MaxErr {
    fn add(&mut self, pos: [f64; 3], rot: Quaternion, fov: f64, s: &Sample) {
        for (a, b) in pos.iter().zip(s.pos) {
            self.pos = self.pos.max((a - b).abs());
        }
        let want = q(s.quat);
        for (a, b) in [
            (rot.w, want.w),
            (rot.x, want.x),
            (rot.y, want.y),
            (rot.z, want.z),
        ] {
            self.quat = self.quat.max((a - b).abs());
        }
        let e = rot.to_euler();
        for (a, b) in [
            (e.pitch, s.euler[0]),
            (e.yaw, s.euler[1]),
            (e.roll, s.euler[2]),
        ] {
            self.euler = self.euler.max(ang_diff(a, b).abs());
        }
        self.fov = self.fov.max((fov - s.fov).abs());
    }

    fn check(&self, what: &str) {
        println!(
            "{what}: max |err| pos {:.3e}, quat {:.3e}, euler {:.3e} deg, fov {:.3e}",
            self.pos, self.quat, self.euler, self.fov
        );
        assert!(self.pos <= 1e-9, "{what}: position error {}", self.pos);
        assert!(self.quat <= 1e-12, "{what}: quaternion error {}", self.quat);
        assert!(self.euler <= 1e-9, "{what}: euler error {}", self.euler);
        assert!(self.fov <= 1e-9, "{what}: fov error {}", self.fov);
    }
}

#[test]
fn fixture_is_from_pinned_hlae() {
    assert_eq!(
        load().hlae_commit,
        "d732556bb62d8e6b594cec23dcb3f5ebe2f43fbe"
    );
}

#[test]
fn key_quaternions_match_hlae() {
    let f = load();
    let mut max = 0.0f64;
    for c in &f.cases {
        for k in &c.keyframes {
            let got = Quaternion::from_euler(euler(k.euler));
            let want = q(k.quat);
            for (a, b) in [
                (got.w, want.w),
                (got.x, want.x),
                (got.y, want.y),
                (got.z, want.z),
            ] {
                max = max.max((a - b).abs());
            }
        }
    }
    println!("key euler -> quat: max |err| {max:.3e}");
    assert!(max <= 1e-15, "key quaternion error {max}");
}

#[test]
fn euler_round_trips_match_hlae() {
    let f = load();
    let (mut qmax, mut emax) = (0.0f64, 0.0f64);
    for r in &f.euler_roundtrip {
        let got = Quaternion::from_euler(euler(r.euler));
        let want = q(r.quat);
        for (a, b) in [
            (got.w, want.w),
            (got.x, want.x),
            (got.y, want.y),
            (got.z, want.z),
        ] {
            qmax = qmax.max((a - b).abs());
        }
        let back = want.to_euler();
        for (a, b) in [
            (back.pitch, r.back[0]),
            (back.yaw, r.back[1]),
            (back.roll, r.back[2]),
        ] {
            emax = emax.max(ang_diff(a, b).abs());
        }
    }
    println!("euler round trip: max |err| quat {qmax:.3e}, back {emax:.3e} deg");
    assert!(qmax <= 1e-15, "round-trip quaternion error {qmax}");
    assert!(emax <= 1e-9, "round-trip euler error {emax}");
}

/// Channel level: the interpolation classes on their own, seconds as in HLAE.
#[test]
fn channels_match_hlae() {
    let f = load();
    for c in &f.cases {
        let t: Vec<f64> = c.keyframes.iter().map(|k| k.t).collect();
        let pm = double_mode(&c.position_interp);
        let ch = |i: usize| {
            let v = c.keyframes.iter().map(|k| k.pos[i]).collect();
            DoubleChannel::new(pm, t.clone(), v).expect("CanEval")
        };
        let (x, y, z) = (ch(0), ch(1), ch(2));
        let r = QuatChannel::new(
            quat_mode(&c.rotation_interp),
            t.clone(),
            c.keyframes.iter().map(|k| q(k.quat)).collect(),
        )
        .expect("CanEval");
        let fov = DoubleChannel::new(
            double_mode(&c.fov_interp),
            t.clone(),
            c.keyframes.iter().map(|k| k.fov).collect(),
        )
        .expect("CanEval");

        let mut err = MaxErr::default();
        for s in &c.samples {
            err.add(
                [x.eval(s.t), y.eval(s.t), z.eval(s.t)],
                r.eval(s.t),
                fov.eval(s.t),
                s,
            );
        }
        err.check(&format!("channels {}", c.name));
    }
}

/// Path level: keys stored as ticks at 64 Hz, converted through `time`, keys
/// built from Euler angles like HLAE's CamPathValue.
#[test]
fn paths_match_hlae() {
    let f = load();
    let rate = TickRate::CS2_DEMO;
    for c in &f.cases {
        let mut p = CameraPath::new(c.name.clone());
        p.position_interp = double_mode(&c.position_interp);
        p.rotation_interp = quat_mode(&c.rotation_interp);
        p.fov_interp = double_mode(&c.fov_interp);
        for k in &c.keyframes {
            let tick = rate.ticks(k.t);
            assert_eq!(rate.seconds(tick), k.t, "key time must survive ticks");
            p.insert(CameraKey::from_euler(tick, k.pos, euler(k.euler), k.fov));
        }
        let e = p.evaluator(rate).expect("CanEval");
        let mut err = MaxErr::default();
        for s in &c.samples {
            let pose = e.eval_tick(rate.ticks(s.t)).expect("inside key range");
            err.add(pose.pos, pose.rot, pose.fov, s);
        }
        err.check(&format!("path {}", c.name));
        assert!(
            e.eval_tick(Tick::new(rate.ticks(c.keyframes[0].t).0 - 1.0))
                .is_none()
        );
    }
}
