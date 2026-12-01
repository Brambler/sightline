//! Sightline core: time, camera keyframes and paths, HLAE-matching
//! interpolation, and Source <-> renderer coordinates. No rendering
//! dependencies.
//!
//! - [`time`]: ticks are the only time source; the one tick/seconds conversion.
//! - [`quat`]: HLAE's quaternion and Euler code, ported.
//! - [`interp`]: HLAE's linear, cubic, sLinear and sCubic channels, ported.
//! - [`path`]: camera keys and paths evaluated like HLAE's `CamPath` + hook.
//! - [`coords`]: every Source <-> world conversion, with the explanation.

pub mod coords;
pub mod interp;
pub mod path;
pub mod quat;
pub mod time;

pub use path::{CamPose, CameraKey, CameraPath, PathEvaluator};
pub use quat::{QEulerAngles, Quaternion};
pub use time::{Tick, TickRate};
