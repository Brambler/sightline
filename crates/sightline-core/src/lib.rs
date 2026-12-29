//! Sightline core: time, camera keyframes and paths, HLAE-matching
//! interpolation, and Source <-> renderer coordinates. No rendering
//! dependencies.
//!
//! - [`time`]: ticks are the only time source; the one tick/seconds conversion.
//! - [`quat`]: HLAE's quaternion and Euler code, ported.
//! - [`interp`]: HLAE's linear, cubic, sLinear and sCubic channels, ported.
//! - [`path`]: camera keys and paths evaluated like HLAE's `CamPath` + hook.
//! - [`pov`]: POV shots (a player's eyes between two ticks).
//! - [`impact`]: victim impact shots: where the camera goes and what
//!   the picture shows of a captured body.
//! - [`crosshair`]: CS2 crosshair share codes and the crosshair Sightline draws.
//! - [`grade`]: the colour grade FFmpeg puts on a take after recording.
//! - [`visuals`]: what a render shows besides the scene (HUD, kill feed, ...).
//! - [`coords`]: every Source <-> world conversion, with the explanation.
//! - [`bvh`], [`wall`], [`wall_fix`]: the wall check and its fixes (research §26).

pub mod bvh;
pub mod coords;
pub mod crosshair;
pub mod grade;
pub mod impact;
pub mod interp;
pub mod names;
pub mod path;
pub mod pov;
pub mod preset_link;
pub mod quat;
pub mod time;
pub mod visuals;
pub mod wall;
pub mod wall_fix;

pub use crosshair::Crosshair;
pub use grade::ColourGrade;
pub use path::{CamPose, CameraKey, CameraPath, PathEvaluator};
pub use pov::{AimSmoother, BodyMount, FollowCamera, FollowLook, FollowView, PovShot};
pub use quat::{QEulerAngles, Quaternion};
pub use time::{Tick, TickRate};
pub use visuals::{CrosshairChoice, VisualPreset, VisualSettings, Visuals};

/// For `skip_serializing_if` on `bool` fields that default to false.
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

pub(crate) fn is_zero(n: &u32) -> bool {
    *n == 0
}
