//! The aiming gizmo on the selected keyframe, Blender style: three arrows
//! move the key along Source's world axes, three rings turn it.
//!
//! - Arrows: X red, Y green, Z blue (Source axes: +x forward, +y left,
//!   +z up). Dragging one moves the key along that axis only.
//! - Rings: yaw (blue) turns about world up; pitch (green) about the key's
//!   own left axis; roll (red) about its own forward axis. Hold Ctrl to snap
//!   the turn to 5°.
//!
//! The gizmo is drawn and picked in world space and screen space; positions
//! and turn axes go back to Source only through `sightline_core::coords`.
//! With several keys selected, the arrows move every selected key by the
//! same Source-space step (the rings turn only the active key). A drag is
//! one undo step (`editor::settle_history`). While the gizmo holds
//! the mouse, `editor::pick_and_drag` leaves it alone.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::input::EguiWantsInput;
use sightline_core::{CameraKey, Quaternion, coords};

use crate::camera::{FlyCam, PathView, ViewportCamera, ViewportRect};
use crate::editor::{Press, Selection, key_tick, move_keys_by, ray_plane};
use crate::project::Document;
use crate::scene::world_pos;

/// Gizmo group for the key gizmo: drawn over everything.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct KeyGizmos;

pub fn key_gizmo_config() -> GizmoConfig {
    let mut c = GizmoConfig {
        depth_bias: -1.0,
        render_layers: bevy::camera::visibility::RenderLayers::layer(crate::camera::EDIT_LAYER),
        ..default()
    };
    c.line.width = 3.0;
    c
}

/// Gizmo size as a share of its distance from the camera, so it keeps the
/// same size on screen.
const SIZE: f32 = 0.12;
/// Arrows reach this many ring radii out from the key.
const ARROW: f32 = 1.6;
/// Pixels within which a handle is picked.
const HANDLE_RADIUS: f32 = 8.0;
/// Segments per ring.
const RING_SEGMENTS: usize = 64;
/// Ctrl snaps turns to this many degrees.
const SNAP_DEG: f64 = 5.0;
/// Below this |ray · axis| a ring is edge-on and a turn is not measured.
const EDGE_ON: f32 = 0.05;

/// A part of the gizmo. Index 0, 1, 2 is red, green, blue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Handle {
    /// Move along Source X, Y or Z.
    Move(usize),
    /// Turn: 0 roll (own forward), 1 pitch (own left), 2 yaw (world up).
    Turn(usize),
}

#[derive(Clone, Copy, Debug)]
struct Grab {
    handle: Handle,
    path: usize,
    key: usize,
    /// The key as it was when the drag began.
    start: CameraKey,
    centre: Vec3,
    /// World-space axis of the handle, fixed for the drag.
    axis: Vec3,
    /// Move: the axis parameter under the mouse at the start.
    /// Turn: the start vector from the centre in the ring's plane.
    from: Vec3,
}

/// Which handles the gizmo shows (the viewport toolbar's Move / Turn /
/// Both).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GizmoMode {
    Move,
    Turn,
    #[default]
    Both,
}

impl GizmoMode {
    /// The handle is shown and can be picked in this mode.
    pub fn shows(self, h: Handle) -> bool {
        matches!(
            (self, h),
            (Self::Both, _) | (Self::Move, Handle::Move(_)) | (Self::Turn, Handle::Turn(_))
        )
    }
}

#[derive(Resource, Default)]
pub struct KeyGizmo {
    pub mode: GizmoMode,
    grab: Option<Grab>,
    /// The press `grab` began with.
    press: Option<Press>,
    hover: Option<Handle>,
    /// With several keys selected, an arrow drag moves them all: the other
    /// selected keys' ticks and Source positions when the drag began.
    group: Vec<(i64, [f64; 3])>,
}

impl KeyGizmo {
    /// The gizmo holds the mouse (a drag began on a handle).
    pub fn grabbing(&self) -> bool {
        self.grab.is_some()
    }
}

fn vec3(v: [f64; 3]) -> Vec3 {
    Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32)
}

fn dvec(v: Vec3) -> [f64; 3] {
    [f64::from(v.x), f64::from(v.y), f64::from(v.z)]
}

/// World-space axis of a handle for a key turned by `rot` (Source).
fn handle_axis(handle: Handle, rot: Quaternion) -> Vec3 {
    let src = match handle {
        Handle::Move(0) => [1.0, 0.0, 0.0],
        Handle::Move(1) => [0.0, 1.0, 0.0],
        Handle::Move(_) => [0.0, 0.0, 1.0],
        Handle::Turn(0) => rot.rotate([1.0, 0.0, 0.0]),
        Handle::Turn(1) => rot.rotate([0.0, 1.0, 0.0]),
        Handle::Turn(_) => [0.0, 0.0, 1.0],
    };
    vec3(coords::source_dir_to_world(src)).normalize_or_zero()
}

const HANDLES: [Handle; 6] = [
    Handle::Move(0),
    Handle::Move(1),
    Handle::Move(2),
    Handle::Turn(0),
    Handle::Turn(1),
    Handle::Turn(2),
];

fn colour(handle: Handle, hot: bool) -> Color {
    if hot {
        return Color::srgb(1.0, 0.85, 0.2);
    }
    let i = match handle {
        Handle::Move(i) | Handle::Turn(i) => i,
    };
    match i {
        0 => Color::srgb(0.93, 0.27, 0.32),
        1 => Color::srgb(0.45, 0.82, 0.25),
        _ => Color::srgb(0.25, 0.55, 1.0),
    }
}

/// Points of a ring of radius `r` about `axis` through `c`, closed.
fn ring(c: Vec3, axis: Vec3, r: f32) -> Vec<Vec3> {
    let u = axis.any_orthonormal_vector();
    let v = axis.cross(u);
    (0..=RING_SEGMENTS)
        .map(|i| {
            let a = i as f32 / RING_SEGMENTS as f32 * std::f32::consts::TAU;
            c + (u * a.cos() + v * a.sin()) * r
        })
        .collect()
}

/// The arrow of a move handle: from just outside the key to its tip.
fn arrow(c: Vec3, axis: Vec3, r: f32) -> (Vec3, Vec3) {
    (c + axis * r * 0.2, c + axis * r * ARROW)
}

fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 {
        ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    p.distance(a + ab * t)
}

/// Screen distance from `p` to a world polyline; segments with a point
/// behind the camera are skipped.
fn dist_to_polyline(
    camera: &Camera,
    gt: &GlobalTransform,
    p: Vec2,
    points: &[Vec3],
) -> Option<f32> {
    let screen: Vec<Option<Vec2>> = points
        .iter()
        .map(|w| camera.world_to_viewport(gt, *w).ok())
        .collect();
    screen
        .windows(2)
        .filter_map(|s| Some(dist_to_segment(p, s[0]?, s[1]?)))
        .min_by(f32::total_cmp)
}

/// Parameter `t` of the point on the line `c + t·axis` closest to the ray.
/// `None` when the ray runs along the line.
pub fn closest_on_axis(c: Vec3, axis: Vec3, origin: Vec3, dir: Vec3) -> Option<f32> {
    let b = axis.dot(dir);
    let denom = 1.0 - b * b;
    if denom < 1e-4 {
        return None;
    }
    let w = c - origin;
    let d = axis.dot(w);
    let e = dir.dot(w);
    Some((b * e - d) / denom)
}

/// Signed angle (radians) that turns `from` onto `to` about `axis`,
/// right-handed.
pub fn signed_angle(axis: Vec3, from: Vec3, to: Vec3) -> f32 {
    axis.dot(from.cross(to)).atan2(from.dot(to))
}

/// A unit quaternion turning `angle` radians about the unit `axis`.
pub fn axis_angle(axis: [f64; 3], angle: f64) -> Quaternion {
    let (s, c) = (angle / 2.0).sin_cos();
    Quaternion::new(c, axis[0] * s, axis[1] * s, axis[2] * s)
}

/// `rot` turned by `angle` radians about the world-space `axis`. The
/// Source ↔ world map is a rotation, so the angle carries over unchanged.
pub fn turn(rot: Quaternion, axis: Vec3, angle: f64) -> Quaternion {
    let a = coords::world_dir_to_source(dvec(axis));
    let q = axis_angle(a, angle) * rot;
    (1.0 / q.norm()) * q
}

/// Handle input, then draw the gizmo on the selected key.
#[allow(clippy::too_many_arguments)]
pub fn key_gizmo(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    egui: Res<EguiWantsInput>,
    rect: Res<ViewportRect>,
    view: Res<PathView>,
    window: Single<&Window, With<PrimaryWindow>>,
    camera: Single<(&Camera, &GlobalTransform, &FlyCam), With<ViewportCamera>>,
    sel: Res<Selection>,
    mut doc: ResMut<Document>,
    mut state: ResMut<KeyGizmo>,
    mut gizmos: Gizmos<KeyGizmos>,
) {
    let (camera, gt, fly) = *camera;
    let cursor = window.cursor_position();
    if !buttons.pressed(MouseButton::Left) {
        state.grab = None;
    }

    // Dragging a handle.
    if let Some(g) = state.grab {
        let still_there = doc
            .paths
            .get(g.path)
            .and_then(|p| p.keys().get(g.key))
            .copied();
        let (Some(key), Some(c)) = (still_there, cursor) else {
            if still_there.is_none() {
                state.grab = None;
            }
            return;
        };
        let Ok(ray) = camera.viewport_to_world(gt, c) else {
            return;
        };
        let new = match g.handle {
            Handle::Move(_) => {
                let Some(t) = closest_on_axis(g.centre, g.axis, ray.origin, *ray.direction) else {
                    return;
                };
                let w = g.centre + g.axis * (t - g.from.x);
                CameraKey {
                    pos: coords::world_to_source(dvec(w)),
                    ..key
                }
            }
            Handle::Turn(_) => {
                if ray.direction.dot(g.axis).abs() < EDGE_ON {
                    return;
                }
                let Some(hit) = ray_plane(ray.origin, *ray.direction, g.centre, g.axis) else {
                    return;
                };
                let mut angle = f64::from(signed_angle(g.axis, g.from, hit - g.centre));
                if keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
                    let snap = SNAP_DEG.to_radians();
                    angle = (angle / snap).round() * snap;
                }
                // No turn is the rotation itself, not one a rounding off.
                let rot = if angle == 0.0 {
                    g.start.rot
                } else {
                    turn(g.start.rot, g.axis, angle)
                };
                CameraKey { rot, ..key }
            }
        };
        let KeyGizmo { press, group, .. } = &mut *state;
        if new != key
            && let Some(press) = press
        {
            press.drag(c, fly, &mut doc.paths[g.path], |path| {
                path.replace(g.key, new);
                if matches!(g.handle, Handle::Move(_)) {
                    // The same Source-space step for every other selected key.
                    let step = [
                        new.pos[0] - g.start.pos[0],
                        new.pos[1] - g.start.pos[1],
                        new.pos[2] - g.start.pos[2],
                    ];
                    move_keys_by(path, group, step);
                }
            });
        }
        let shown = doc.paths[g.path].keys()[g.key];
        draw(&mut gizmos, gt, &shown, Some(g.handle), state.mode);
        return;
    }

    if view.pose.is_some() {
        state.hover = None;
        return;
    }
    let Some(ki) = sel.key else {
        state.hover = None;
        return;
    };
    let Some(key) = doc
        .paths
        .get(sel.path)
        .and_then(|p| p.keys().get(ki))
        .copied()
    else {
        state.hover = None;
        return;
    };

    // Hover: the nearest handle under the mouse.
    let free = cursor.filter(|c| {
        rect.contains(*c)
            && !egui.is_pointer_over_area()
            && !egui.is_using_pointer()
            && !egui.is_popup_open()
    });
    let centre = world_pos(key.pos);
    let r = radius(gt, centre);
    state.hover = free.and_then(|c| {
        HANDLES
            .iter()
            .filter(|&&h| state.mode.shows(h))
            .filter_map(|&h| {
                let axis = handle_axis(h, key.rot);
                let d = match h {
                    Handle::Move(_) => {
                        let (a, b) = arrow(centre, axis, r);
                        dist_to_polyline(camera, gt, c, &[a, b])?
                    }
                    Handle::Turn(_) => dist_to_polyline(camera, gt, c, &ring(centre, axis, r))?,
                };
                (d <= HANDLE_RADIUS).then_some((d, h))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, h)| h)
    });

    // Press on a handle: start a drag.
    if let (Some(handle), Some(c), true) =
        (state.hover, cursor, buttons.just_pressed(MouseButton::Left))
        && let Ok(ray) = camera.viewport_to_world(gt, c)
    {
        let axis = handle_axis(handle, key.rot);
        let from = match handle {
            Handle::Move(_) => {
                closest_on_axis(centre, axis, ray.origin, *ray.direction).map(|t| Vec3::X * t)
            }
            Handle::Turn(_) => (ray.direction.dot(axis).abs() >= EDGE_ON)
                .then(|| ray_plane(ray.origin, *ray.direction, centre, axis))
                .flatten()
                .map(|hit| hit - centre)
                .filter(|v| v.length_squared() > 0.0),
        };
        if let Some(from) = from {
            state.group.clear();
            if matches!(handle, Handle::Move(_))
                && let Some(path) = doc.paths.get(sel.path)
            {
                let own = key_tick(&key);
                state.group = path
                    .keys()
                    .iter()
                    .enumerate()
                    .filter(|(i, k)| *i != ki && sel.is_selected(*i, k))
                    .map(|(_, k)| (key_tick(k), k.pos))
                    .filter(|(t, _)| *t != own)
                    .collect();
            }
            state.press = doc.paths.get(sel.path).map(|p| Press::new(c, fly, p));
            state.grab = Some(Grab {
                handle,
                path: sel.path,
                key: ki,
                start: key,
                centre,
                axis,
                from,
            });
        }
    }

    let mode = state.mode;
    draw(&mut gizmos, gt, &key, state.hover, mode);
}

fn radius(gt: &GlobalTransform, centre: Vec3) -> f32 {
    (gt.translation().distance(centre) * SIZE).max(0.01)
}

fn draw(
    gizmos: &mut Gizmos<KeyGizmos>,
    gt: &GlobalTransform,
    key: &CameraKey,
    hot: Option<Handle>,
    mode: GizmoMode,
) {
    let centre = world_pos(key.pos);
    let r = radius(gt, centre);
    for h in HANDLES.into_iter().filter(|&h| mode.shows(h)) {
        let axis = handle_axis(h, key.rot);
        let col = colour(h, hot == Some(h));
        match h {
            Handle::Move(_) => {
                let (a, b) = arrow(centre, axis, r);
                gizmos.arrow(a, b, col).with_tip_length(r * 0.3);
            }
            Handle::Turn(_) => gizmos.linestrip(ring(centre, axis, r), col),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::QEulerAngles;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    fn angles(pitch: f64, yaw: f64, roll: f64) -> QEulerAngles {
        QEulerAngles { pitch, yaw, roll }
    }

    #[test]
    fn gizmo_modes_filter_handles() {
        let shown = |m: GizmoMode| HANDLES.iter().filter(|&&h| m.shows(h)).count();
        assert_eq!(shown(GizmoMode::Both), 6);
        assert_eq!(shown(GizmoMode::Move), 3);
        assert_eq!(shown(GizmoMode::Turn), 3);
        assert!(GizmoMode::Move.shows(Handle::Move(2)));
        assert!(!GizmoMode::Move.shows(Handle::Turn(0)));
        assert!(!GizmoMode::Turn.shows(Handle::Move(0)));
    }

    #[test]
    fn signed_angle_is_right_handed() {
        let a = signed_angle(Vec3::Y, Vec3::Z, Vec3::X);
        assert!((a - std::f32::consts::FRAC_PI_2).abs() < 1e-5);
        let a = signed_angle(Vec3::Y, Vec3::X, Vec3::Z);
        assert!((a + std::f32::consts::FRAC_PI_2).abs() < 1e-5);
    }

    #[test]
    fn closest_point_on_an_axis() {
        // Axis along world X through the origin; a ray straight down at x = 3.
        let t = closest_on_axis(Vec3::ZERO, Vec3::X, Vec3::new(3.0, 5.0, 0.0), -Vec3::Y);
        assert!((t.unwrap() - 3.0).abs() < 1e-5);
        // A ray along the axis has no single closest point.
        assert!(closest_on_axis(Vec3::ZERO, Vec3::X, Vec3::new(0.0, 1.0, 0.0), Vec3::X).is_none());
    }

    #[test]
    fn yaw_ring_turns_yaw_only() {
        let rot = Quaternion::from_euler(angles(10.0, 30.0, 0.0));
        let up = handle_axis(Handle::Turn(2), rot);
        let e = turn(rot, up, 20f64.to_radians()).to_euler();
        assert!((e.yaw - 50.0).abs() < 1e-6, "{e:?}");
        assert!((e.pitch - 10.0).abs() < 1e-6, "{e:?}");
        assert!(e.roll.abs() < 1e-6, "{e:?}");
    }

    #[test]
    fn pitch_ring_turns_about_the_keys_own_left_axis() {
        let rot = Quaternion::from_euler(angles(0.0, 90.0, 0.0));
        let left = handle_axis(Handle::Turn(1), rot);
        // Facing +y (yaw 90), the key's left is -x.
        assert!(close(
            coords::world_dir_to_source(dvec(left)),
            [-1.0, 0.0, 0.0]
        ));
        let e = turn(rot, left, 15f64.to_radians()).to_euler();
        // Right-handed about left tips the nose down: Source pitch + is down.
        assert!((e.pitch - 15.0).abs() < 1e-6, "{e:?}");
        assert!((e.yaw - 90.0).abs() < 1e-6, "{e:?}");
        assert!(e.roll.abs() < 1e-6, "{e:?}");
    }

    #[test]
    fn roll_ring_keeps_the_view_direction() {
        let rot = Quaternion::from_euler(angles(-20.0, 45.0, 0.0));
        let fwd = handle_axis(Handle::Turn(0), rot);
        let turned = turn(rot, fwd, 30f64.to_radians());
        assert!(close(
            turned.rotate([1.0, 0.0, 0.0]),
            coords::source_forward(angles(-20.0, 45.0, 0.0))
        ));
        assert!((turned.to_euler().roll.abs() - 30.0).abs() < 1e-6);
        assert!((turned.norm() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn move_arrows_follow_source_axes() {
        for (i, src) in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
            .into_iter()
            .enumerate()
        {
            let a = handle_axis(Handle::Move(i), Quaternion::IDENTITY);
            assert!(close(coords::world_dir_to_source(dvec(a)), src));
        }
    }
}
