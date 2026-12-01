//! Every conversion between Source space and the renderer's world space.
//! No other module converts coordinates.
//!
//! # Source space (CS2 demos, HLAE campaths)
//!
//! Right-handed, Z up, units are inches ("Hammer units"): **+x forward,
//! +y left, +z up**. Angles are degrees `(pitch, yaw, roll)`:
//! positive pitch looks **down**, positive yaw turns **left** (from +x towards
//! +y), and the rotation is `yaw(z) * pitch(y) * roll(x)`
//! ([`crate::quat::Quaternion::from_euler`], HLAE's `FromQREulerAngles`).
//! A camera with angles `(0, 0, 0)` looks along +x with +z up.
//!
//! # World space (the renderer)
//!
//! World space is **whatever the map glTF uses**, so map geometry loads with
//! no extra transform. Maps come from Source2Viewer (ValveResourceFormat),
//! whose glTF exporter bakes this into every vertex
//! (`ValveResourceFormat/IO/Gltf/GltfModelExporter.Conversion.cs`, VRF 21.2,
//! commit `b995fe6e71df4738b40a9b4e908f98195601400e`):
//!
//! ```text
//! SourceToGltfScale    = 0.0254                         // inches -> metres
//! SourceToGltfRotation = Quaternion(-0.5, -0.5, -0.5, 0.5)   // (x, y, z, w)
//! TransformSourceToGltf = Scale(0.0254) * Rotation
//! ```
//!
//! That rotation is a cyclic axis permutation, so for positions:
//!
//! ```text
//! world = (source.y, source.z, source.x) * 0.0254
//! ```
//!
//! glTF is right-handed and Y up, and so is Bevy; Bevy's glTF loader applies
//! no conversion by default (`GltfConvertCoordinates` is off in bevy_gltf
//! 0.20), so Bevy world space is glTF space: metres, **+X = Source left,
//! +Y = up, +Z = Source forward**. A cyclic permutation keeps handedness, so
//! nothing is mirrored.
//!
//! # Rotations
//!
//! A Source-space rotation `q = (w, x, y, z)` becomes `(w, y, z, x)` in world
//! space (same permutation applied to the vector part).
//!
//! Cameras need one more step. A Source camera looks along its local +x with
//! local +z up. A Bevy camera looks along its local **-Z** with +Y up. Maps
//! send Source local +x to world +Z, so the world camera rotation is the
//! permuted rotation followed by a half turn about local Y:
//!
//! ```text
//! camera_world = permute(q) * Quat(w: 0, x: 0, y: 1, z: 0)
//! ```
//!
//! Check: yaw 0 looks along world +Z, yaw 90 along world +X (Source +y is
//! left, mapped to world +X), pitch +30 looks down (world -Y component).
//! The tests below pin all three.
//!
//! Directions (view arrows, velocities) use the permutation without the scale.

use crate::quat::{QEulerAngles, Quaternion};

/// Source units (inches) to world units (metres). VRF `SourceToGltfScale`.
pub const SOURCE_TO_WORLD_SCALE: f64 = 0.0254;

/// Source position (inches) to world position (metres).
pub fn source_to_world(p: [f64; 3]) -> [f64; 3] {
    let s = SOURCE_TO_WORLD_SCALE;
    [p[1] * s, p[2] * s, p[0] * s]
}

/// World position (metres) to Source position (inches).
pub fn world_to_source(p: [f64; 3]) -> [f64; 3] {
    let s = SOURCE_TO_WORLD_SCALE;
    [p[2] / s, p[0] / s, p[1] / s]
}

/// Source direction to world direction (no scale).
pub fn source_dir_to_world(d: [f64; 3]) -> [f64; 3] {
    [d[1], d[2], d[0]]
}

/// World direction to Source direction (no scale).
pub fn world_dir_to_source(d: [f64; 3]) -> [f64; 3] {
    [d[2], d[0], d[1]]
}

/// Source-space rotation expressed in world axes (for objects, not cameras).
pub fn source_rot_to_world(q: Quaternion) -> Quaternion {
    Quaternion::new(q.w, q.y, q.z, q.x)
}

/// Inverse of [`source_rot_to_world`].
pub fn world_rot_to_source(q: Quaternion) -> Quaternion {
    Quaternion::new(q.w, q.z, q.x, q.y)
}

/// Half turn about Y: maps a Bevy camera's -Z view axis onto +Z.
const HALF_TURN_Y: Quaternion = Quaternion::new(0.0, 0.0, 1.0, 0.0);

/// Source camera rotation to a Bevy camera rotation in world space.
pub fn source_camera_to_world(q: Quaternion) -> Quaternion {
    source_rot_to_world(q) * HALF_TURN_Y
}

/// Bevy camera rotation in world space to a Source camera rotation.
pub fn world_camera_to_source(q: Quaternion) -> Quaternion {
    // HALF_TURN_Y is its own inverse up to sign; q and -q are the same rotation.
    world_rot_to_source(q * Quaternion::new(0.0, 0.0, -1.0, 0.0))
}

/// Source view angles to a Bevy camera rotation in world space.
pub fn source_angles_to_world_camera(a: QEulerAngles) -> Quaternion {
    source_camera_to_world(Quaternion::from_euler(a))
}

/// Forward vector in Source space for view angles (degrees). Same as
/// rotating +x by the angles; roll does not change it.
pub fn source_forward(a: QEulerAngles) -> [f64; 3] {
    let (sp, cp) = a.pitch.to_radians().sin_cos();
    let (sy, cy) = a.yaw.to_radians().sin_cos();
    [cp * cy, cp * sy, -sp]
}

/// A length in Source units (inches) to world units (metres): mesh sizes,
/// radii.
pub fn source_len_to_world(len: f64) -> f64 {
    len * SOURCE_TO_WORLD_SCALE
}

/// Source FOV (degrees) to the renderer's vertical FOV (radians).
///
/// **Provisional.** Source FOV is taken as horizontal on a 4:3 screen and
/// widened for wider screens ("Hor+"), the assumption HLAE's own
/// `ScaleFovInverse` makes (docs/research.md §9.3). Not yet checked against
/// a CS2 recording; Phase 3 verifies it.
pub fn source_fov_to_vertical(fov_deg: f64) -> f64 {
    2.0 * ((fov_deg.to_radians() / 2.0).tan() * 3.0 / 4.0).atan()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
    }

    /// A Bevy camera looks along its local -Z.
    fn bevy_camera_forward(q: Quaternion) -> [f64; 3] {
        q.rotate([0.0, 0.0, -1.0])
    }

    fn bevy_camera_up(q: Quaternion) -> [f64; 3] {
        q.rotate([0.0, 1.0, 0.0])
    }

    #[test]
    fn positions_permute_and_scale() {
        let w = source_to_world([100.0, 200.0, 300.0]);
        assert!(close(w, [5.08, 7.62, 2.54], 1e-12));
        assert!(close(world_to_source(w), [100.0, 200.0, 300.0], 1e-9));
    }

    #[test]
    fn vrf_rotation_is_this_permutation() {
        // Rotate Source axes by VRF's SourceToGltfRotation (-0.5,-0.5,-0.5,0.5)
        // in (x, y, z, w) order and compare with the permutation.
        // System.Numerics' CreateFromQuaternion builds a row-vector matrix, so
        // `v * M` is the ordinary rotation of v by the quaternion.
        let vrf = Quaternion::new(0.5, -0.5, -0.5, -0.5);
        for v in [
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [3.0, -2.0, 7.0],
        ] {
            assert!(close(vrf.rotate(v), source_dir_to_world(v), 1e-15), "{v:?}");
        }
    }

    #[test]
    fn camera_yaw_zero_looks_down_world_z() {
        let q = source_angles_to_world_camera(QEulerAngles::new(0.0, 0.0, 0.0));
        assert!(close(bevy_camera_forward(q), [0.0, 0.0, 1.0], 1e-15));
        assert!(close(bevy_camera_up(q), [0.0, 1.0, 0.0], 1e-15));
    }

    #[test]
    fn camera_yaw_90_looks_down_world_x() {
        let q = source_angles_to_world_camera(QEulerAngles::new(0.0, 90.0, 0.0));
        assert!(close(bevy_camera_forward(q), [1.0, 0.0, 0.0], 1e-15));
    }

    #[test]
    fn camera_positive_pitch_looks_down() {
        let q = source_angles_to_world_camera(QEulerAngles::new(30.0, 0.0, 0.0));
        let c = 30f64.to_radians().cos();
        assert!(close(bevy_camera_forward(q), [0.0, -0.5, c], 1e-15));
    }

    #[test]
    fn camera_matches_source_forward_for_any_angles() {
        for a in [
            QEulerAngles::new(12.0, -135.0, 0.0),
            QEulerAngles::new(-60.0, 33.0, 20.0),
            QEulerAngles::new(85.0, 179.0, -10.0),
        ] {
            let q = source_angles_to_world_camera(a);
            let want = source_dir_to_world(source_forward(a));
            assert!(close(bevy_camera_forward(q), want, 1e-14), "{a:?}");
        }
    }

    #[test]
    fn camera_round_trip() {
        let src = Quaternion::from_euler(QEulerAngles::new(-20.0, 70.0, 5.0));
        let back = world_camera_to_source(source_camera_to_world(src));
        assert!((back.dot(src).abs() - 1.0).abs() < 1e-15);
    }

    #[test]
    fn fov_90_on_4_3_is_about_73_7_vertical() {
        // tan(v/2) = tan(45°) * 3/4 = 0.75.
        let v = source_fov_to_vertical(90.0);
        assert!((v - 2.0 * 0.75f64.atan()).abs() < 1e-15);
        assert!((v.to_degrees() - 73.739_795_291_688).abs() < 1e-9);
        assert!(source_fov_to_vertical(60.0) < v);
    }
}
