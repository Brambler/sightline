//! Draws camera paths in the viewport: the evaluated curve, speed ticks
//! every 1/8 second (wider spacing means a faster camera), and a small
//! camera frustum for every keyframe.
//!
//! The curve is sampled with the same `PathEvaluator` the path camera uses,
//! so what's drawn is what HLAE will play. Geometry is built in Source
//! units and converted only through `scene::world_pos` (which calls
//! `sightline_core::coords`).
//!
//! When a key is added (K, Add key, the timeline's menu) a ring pulses out
//! for [`RING_TIME`] from the middle of its frustum, facing the camera; the
//! timeline pops its diamond at the same moment (`added_key` spots both).
//! A new key is taken from the current view, so the key itself sits in the
//! lens; the frustum's middle is straight ahead, and the ring spreads from
//! the centre of the screen. It shows through the path camera too. Reduce
//! motion turns it off. It is drawing only: nothing here touches playback
//! time.

use bevy::prelude::*;
use sightline_core::coords;
use sightline_core::{CameraKey, CameraPath, Tick, TickRate};

use crate::camera::{PathView, ViewportCamera};
use crate::demo::DemoTimeline;
use crate::editor::{CurveHover, Selection};
use crate::project::Document;
use crate::scene::world_pos;
use crate::theme;

/// How long the ring around a new key takes to spread and fade, seconds.
pub const RING_TIME: f64 = 0.25;
/// The ring's final radius as a share of its distance from the camera, so it
/// is the same size on screen however far away the key is.
pub const RING_SIZE: f32 = 0.035;

/// Speed ticks per second of path time.
pub const MARKS_PER_SECOND: u32 = 8;
/// Most curve samples per path; longer paths are sampled more coarsely.
pub const MAX_SAMPLES: f64 = 20_000.0;
/// Key frustum depth, Source units.
pub const FRUSTUM_DEPTH: f64 = 24.0;
/// Half-length of a speed tick, Source units (doubled on whole seconds).
pub const MARK_SIZE: f64 = 3.0;

/// One speed tick on the curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub pos: [f64; 3],
    /// Unit tangent of the curve here.
    pub dir: [f64; 3],
    /// On a whole second from the path's first key.
    pub second: bool,
}

/// A path ready to draw, in Source units.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Samples {
    /// The evaluated curve, or straight lines between keys when the path
    /// can't be evaluated yet.
    pub line: Vec<[f64; 3]>,
    /// The tick of each point of `line` (the key ticks when not evaluated).
    pub ticks: Vec<f64>,
    pub marks: Vec<Mark>,
    pub evaluated: bool,
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    (l > 1e-9).then(|| scale(a, 1.0 / l))
}

/// Sample a path for drawing.
pub fn sample_path(path: &CameraPath, rate: TickRate) -> Samples {
    let Some(eval) = path.evaluator(rate) else {
        return Samples {
            line: path.keys().iter().map(|k| k.pos).collect(),
            ticks: path.keys().iter().map(|k| k.tick.0).collect(),
            marks: Vec::new(),
            evaluated: false,
        };
    };
    let Some((lo, hi)) = path.tick_range() else {
        return Samples::default();
    };
    let at = |t: f64| {
        eval.eval_tick(Tick::new(t.clamp(lo.0, hi.0)))
            .map(|p| p.pos)
    };
    let span = hi.0 - lo.0;
    let step = (span / MAX_SAMPLES).max(1.0);
    let mut line = Vec::new();
    let mut ticks = Vec::new();
    let mut push = |t: f64| {
        if let Some(p) = at(t) {
            line.push(p);
            ticks.push(t);
        }
    };
    let mut t = lo.0;
    while t < hi.0 {
        push(t);
        t += step;
    }
    push(hi.0);

    let spacing = rate.ticks_in(1.0 / f64::from(MARKS_PER_SECOND));
    let mut marks = Vec::new();
    let mut k: u32 = 0;
    loop {
        let t = lo.0 + f64::from(k) * spacing;
        if t > hi.0 + 1e-9 {
            break;
        }
        if let (Some(pos), Some(a), Some(b)) = (at(t), at(t - 0.5), at(t + 0.5)) {
            let dir = normalize(sub(b, a)).unwrap_or([1.0, 0.0, 0.0]);
            marks.push(Mark {
                pos,
                dir,
                second: k.is_multiple_of(MARKS_PER_SECOND),
            });
        }
        k += 1;
    }
    Samples {
        line,
        ticks,
        marks,
        evaluated: true,
    }
}

/// The closest point of segment `a`-`b` to `p`: its distance, and how far
/// along the segment it is (0 at `a`, 1 at `b`).
pub fn closest_on_segment(p: Vec2, a: Vec2, b: Vec2) -> (f32, f32) {
    let ab = b - a;
    let len2 = ab.length_squared();
    let s = if len2 > 1e-12 {
        ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.distance(a + ab * s), s)
}

/// The point of a drawn curve nearest the cursor, within `radius` pixels:
/// its distance and its tick, interpolated between the two samples either
/// side. `points` are the curve's samples on screen (`None` where a sample
/// is off screen or behind the camera, which breaks the line there) and
/// `ticks` their ticks.
pub fn curve_hit(
    points: &[Option<Vec2>],
    ticks: &[f64],
    cursor: Vec2,
    radius: f32,
) -> Option<(f32, f64)> {
    let mut best: Option<(f32, f64)> = None;
    for (i, pair) in points.windows(2).enumerate() {
        let (Some(a), Some(b)) = (pair[0], pair[1]) else {
            continue;
        };
        let (d, s) = closest_on_segment(cursor, a, b);
        if d <= radius && best.is_none_or(|(bd, _)| d < bd) {
            let (t0, t1) = (ticks[i], ticks[i + 1]);
            best = Some((d, t0 + (t1 - t0) * f64::from(s)));
        }
    }
    best
}

/// The two short lines of a speed tick: one across the curve horizontally,
/// one across it vertically.
pub fn mark_lines(m: &Mark) -> [([f64; 3], [f64; 3]); 2] {
    let size = if m.second { MARK_SIZE * 2.0 } else { MARK_SIZE };
    let side = normalize(cross(m.dir, [0.0, 0.0, 1.0])).unwrap_or([0.0, 1.0, 0.0]);
    let up = normalize(cross(side, m.dir)).unwrap_or([0.0, 0.0, 1.0]);
    let across = |v: [f64; 3]| (add(m.pos, scale(v, size)), sub(m.pos, scale(v, size)));
    [across(side), across(up)]
}

/// Camera frustum for a key, `aspect` (width / height) wide: the eye, then
/// the four far corners (top-left, top-right, bottom-right, bottom-left),
/// then the tip of the "up" marker above the top edge, which shows roll.
/// The aspect is the render's (`PathView::frame_aspect`), so the frustum
/// shows what the shot frames.
pub fn frustum(key: &CameraKey, aspect: f64) -> [[f64; 3]; 6] {
    // Source camera axes: x forward, y left, z up.
    let fwd = key.rot.rotate([1.0, 0.0, 0.0]);
    let left = key.rot.rotate([0.0, 1.0, 0.0]);
    let up = key.rot.rotate([0.0, 0.0, 1.0]);
    let d = FRUSTUM_DEPTH;
    let h = d * (coords::source_fov_to_vertical(key.fov) / 2.0).tan();
    let w = h * aspect;
    let c = add(key.pos, scale(fwd, d));
    let corner = |sx: f64, sy: f64| add(add(c, scale(left, sx * w)), scale(up, sy * h));
    [
        key.pos,
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        add(c, scale(up, h * 1.6)),
    ]
}

/// Gizmo group for camera paths. Drawn over the map (`depth_bias = -1`), so
/// a path behind a roof stays visible, as it does for picking, which works in
/// screen space.
#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct PathGizmos;

pub fn path_gizmo_config() -> GizmoConfig {
    GizmoConfig {
        depth_bias: -1.0,
        render_layers: bevy::camera::visibility::RenderLayers::layer(crate::camera::EDIT_LAYER),
        ..default()
    }
}

/// The one key added between two snapshots of every path's key ticks, as
/// (path index, tick). `None` unless the path count is the same, exactly one
/// path has exactly one more key, and that path's other ticks are unchanged:
/// a move, a delete, an undo of several keys or a new project is not an add.
pub fn added_key(old: &[Vec<f64>], new: &[Vec<f64>]) -> Option<(usize, f64)> {
    if old.len() != new.len() {
        return None;
    }
    let mut found = None;
    for (i, (a, b)) in old.iter().zip(new).enumerate() {
        if a == b {
            continue;
        }
        if found.is_some() || b.len() != a.len() + 1 {
            return None;
        }
        let fresh: Vec<f64> = b.iter().copied().filter(|t| !a.contains(t)).collect();
        if fresh.len() != 1 || !a.iter().all(|t| b.contains(t)) {
            return None;
        }
        found = Some((i, fresh[0]));
    }
    found
}

/// Every path's samples, rebuilt when the paths or the tick rate change.
/// Shared by drawing and by picking the curve (`editor::curve_hover`), so
/// what you click is what's drawn.
#[derive(Resource, Default)]
pub struct PathSamples {
    paths: Vec<CameraPath>,
    rate: Option<TickRate>,
    pub samples: Vec<Samples>,
}

impl PathSamples {
    /// Resample if the paths or the rate changed since the last call.
    pub fn refresh(&mut self, paths: &[CameraPath], rate: TickRate) {
        if self.paths != paths || self.rate != Some(rate) {
            self.samples = paths.iter().map(|p| sample_path(p, rate)).collect();
            self.paths = paths.to_vec();
            self.rate = Some(rate);
        }
    }
}

/// Keep [`PathSamples`] in step with the document. Runs before picking.
pub fn update_samples(
    doc: Res<Document>,
    demo: Option<Res<DemoTimeline>>,
    mut samples: ResMut<PathSamples>,
) {
    let rate = demo.map_or_else(TickRate::default, |d| d.0.tick_rate());
    if samples.paths != doc.paths || samples.rate != Some(rate) {
        samples.refresh(&doc.paths, rate);
    }
}

/// What `draw_paths` remembers between frames: the paths last seen (to spot
/// an added key) and the ring around a just-added key, its position and when
/// it started.
#[derive(Default)]
pub struct RingState {
    paths: Vec<CameraPath>,
    ring: Option<([f64; 3], f64)>,
}

fn key_ticks(paths: &[CameraPath]) -> Vec<Vec<f64>> {
    paths
        .iter()
        .map(|p| p.keys().iter().map(|k| k.tick.0).collect())
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn draw_paths(
    doc: Res<Document>,
    sel: Res<Selection>,
    view: Res<PathView>,
    samples: Res<PathSamples>,
    hover: Res<CurveHover>,
    time: Res<Time<Real>>,
    user: Option<Res<crate::settings::UserSettingsFile>>,
    camera: Query<&GlobalTransform, With<ViewportCamera>>,
    mut state: Local<RingState>,
    mut gizmos: Gizmos<PathGizmos>,
    redraw: Option<bevy::prelude::ResMut<crate::redraw::Redraw>>,
) {
    let now = time.elapsed_secs_f64();
    let aspect = f64::from(view.frame_aspect());
    if state.paths != doc.paths {
        let motion = user.is_none_or(|u| !u.settings.reduce_motion);
        if let Some((pi, tick)) = added_key(&key_ticks(&state.paths), &key_ticks(&doc.paths))
            && motion
        {
            let key = doc.paths[pi].keys().iter().find(|k| k.tick.0 == tick);
            state.ring = key.map(|k| (ring_centre(k, aspect), now));
        }
        state.paths.clone_from(&doc.paths);
    }
    // The ring spreads over the next frames: ask for them.
    if state.ring.is_some()
        && let Some(mut redraw) = redraw
    {
        redraw.keep();
    }
    let cam = camera.single().ok();
    // Looking through the path camera: the gizmos would sit in the lens.
    if view.pose.is_some() {
        draw_ring(&mut state.ring, now, cam, &mut gizmos);
        return;
    }

    let accent = theme::bevy_rgb(theme::ACCENT);
    let start = theme::bevy_rgb(theme::ACCENT_START);
    let dim = theme::bevy_rgb(theme::TEXT).with_alpha(0.35);
    for (pi, (path, s)) in doc.paths.iter().zip(&samples.samples).enumerate() {
        let active = pi == sel.path;
        let color = if active { accent } else { dim };
        let line = if s.evaluated {
            color
        } else {
            color.with_alpha(0.4)
        };
        gizmos.linestrip(s.line.iter().map(|&p| world_pos(p)), line);
        for m in &s.marks {
            for (a, b) in mark_lines(m) {
                gizmos.line(world_pos(a), world_pos(b), color.with_alpha(0.8));
            }
        }
        for (ki, key) in path.keys().iter().enumerate() {
            // The active key is amber, the other selected keys paler.
            let c = if active && sel.key == Some(ki) {
                start
            } else if active && sel.is_selected(ki, key) {
                start.with_alpha(0.6)
            } else {
                color
            };
            draw_frustum(&mut gizmos, key, aspect, c);
        }
    }

    // Ctrl over a curve: the key a click would add, as a dot and a faint
    // frustum.
    if let (Some(h), Some(cam)) = (hover.0, cam) {
        let at = world_pos(h.key.pos);
        let iso = Isometry3d::new(at, cam.rotation());
        let radius = HOVER_DOT * cam.translation().distance(at);
        gizmos.circle(iso, radius, start);
        draw_frustum(&mut gizmos, &h.key, aspect, start.with_alpha(0.5));
    }

    draw_ring(&mut state.ring, now, cam, &mut gizmos);
}

/// The hover dot's radius as a share of its distance from the camera.
pub const HOVER_DOT: f32 = 0.008;

fn draw_frustum(gizmos: &mut Gizmos<PathGizmos>, key: &CameraKey, aspect: f64, c: Color) {
    let [eye, tl, tr, br, bl, tip] = frustum(key, aspect).map(world_pos);
    for corner in [tl, tr, br, bl] {
        gizmos.line(eye, corner, c);
    }
    gizmos.linestrip([tl, tr, br, bl, tl], c);
    gizmos.linestrip([tl, tip, tr], c);
}

/// The frustum's lines as pairs of corner indices into [`frustum`]'s array,
/// as drawn: the four edges from the eye, the far rectangle and the up
/// marker. Picking a frustum tests these.
pub const FRUSTUM_EDGES: [(usize, usize); 10] = [
    (0, 1),
    (0, 2),
    (0, 3),
    (0, 4),
    (1, 2),
    (2, 3),
    (3, 4),
    (4, 1),
    (1, 5),
    (5, 2),
];

/// Where a new key's ring spreads from: the middle of its frustum, straight
/// ahead of the key (Source units).
pub fn ring_centre(key: &CameraKey, aspect: f64) -> [f64; 3] {
    let f = frustum(key, aspect);
    let mid = |i: usize| (f[1][i] + f[3][i]) / 2.0;
    [mid(0), mid(1), mid(2)]
}

/// Draw the new key's ring while it lasts, then forget it.
fn draw_ring(
    ring: &mut Option<([f64; 3], f64)>,
    now: f64,
    cam: Option<&GlobalTransform>,
    gizmos: &mut Gizmos<PathGizmos>,
) {
    let Some((pos, start)) = *ring else {
        return;
    };
    match (crate::camera::progress(now - start, RING_TIME), cam) {
        (Some(t), Some(cam)) => {
            let at = world_pos(pos);
            let grow = egui_ease_out(t);
            let radius = RING_SIZE * cam.translation().distance(at) * grow;
            let iso = Isometry3d::new(at, cam.rotation());
            let accent = theme::bevy_rgb(theme::ACCENT);
            gizmos.circle(iso, radius, accent.with_alpha(1.0 - t));
        }
        _ => *ring = None,
    }
}

/// Cubic ease-out, as egui's, without pulling egui into this module.
fn egui_ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::QEulerAngles;
    use sightline_core::interp::{DoubleInterp, QuatInterp};

    fn key(tick: i32, x: f64) -> CameraKey {
        CameraKey::from_euler(
            Tick::from_int(tick),
            [x, 0.0, 0.0],
            QEulerAngles::default(),
            90.0,
        )
    }

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn added_key_spots_exactly_one_new_key() {
        let old = vec![vec![0.0, 64.0], vec![10.0]];
        assert_eq!(
            added_key(&old, &[vec![0.0, 32.0, 64.0], vec![10.0]]),
            Some((0, 32.0))
        );
        // Moved, deleted, two added, a new path, two paths changed: not adds.
        assert_eq!(added_key(&old, &[vec![0.0, 65.0], vec![10.0]]), None);
        assert_eq!(added_key(&old, &[vec![0.0], vec![10.0]]), None);
        assert_eq!(
            added_key(&old, &[vec![0.0, 1.0, 2.0, 64.0], vec![10.0]]),
            None
        );
        assert_eq!(
            added_key(&old, &[vec![0.0, 64.0], vec![10.0], vec![]]),
            None
        );
        assert_eq!(
            added_key(&old, &[vec![0.0, 1.0, 64.0], vec![10.0, 11.0]]),
            None
        );
        // One added while another moved.
        assert_eq!(added_key(&old, &[vec![1.0, 2.0, 64.0], vec![10.0]]), None);
        assert_eq!(added_key(&old, &old), None);
    }

    #[test]
    fn unevaluable_paths_draw_straight_lines() {
        let mut p = CameraPath::new("a");
        for (t, x) in [(0, 0.0), (64, 10.0)] {
            p.insert(key(t, x));
        }
        let s = sample_path(&p, TickRate::CS2_DEMO);
        assert!(!s.evaluated);
        assert_eq!(s.line, vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]]);
        assert_eq!(s.ticks, vec![0.0, 64.0]);
        assert!(s.marks.is_empty());
    }

    #[test]
    fn marks_every_eighth_second() {
        let mut p = CameraPath::new("a");
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        // 2 s at 64 Hz, moving 128 units along x.
        for (t, x) in [(0, 0.0), (128, 128.0)] {
            p.insert(key(t, x));
        }
        let s = sample_path(&p, TickRate::CS2_DEMO);
        assert!(s.evaluated);
        assert_eq!(s.line.len(), 129);
        assert_eq!(s.ticks.len(), s.line.len());
        assert_eq!((s.ticks[0], s.ticks[64], s.ticks[128]), (0.0, 64.0, 128.0));
        assert_eq!(s.marks.len(), 17);
        assert!(s.marks[0].second && s.marks[8].second && !s.marks[1].second);
        // 8 ticks apart at 1 unit per tick.
        assert!(close(s.marks[1].pos, [8.0, 0.0, 0.0]));
        assert!(close(s.marks[3].dir, [1.0, 0.0, 0.0]));
        let [(a, b), (c, d)] = mark_lines(&s.marks[1]);
        assert!(close(sub(a, b), [0.0, -2.0 * MARK_SIZE, 0.0]));
        assert!(close(sub(c, d), [0.0, 0.0, 2.0 * MARK_SIZE]));
    }

    #[test]
    fn frustum_looks_along_the_key() {
        // Yaw 90: looking along +y (Source), left is -x.
        let k = CameraKey::from_euler(
            Tick::new(0.0),
            [0.0; 3],
            QEulerAngles {
                pitch: 0.0,
                yaw: 90.0,
                roll: 0.0,
            },
            90.0,
        );
        // A 2:1 render: the frustum is twice as wide as it is tall.
        let f = frustum(&k, 2.0);
        let h = FRUSTUM_DEPTH * (coords::source_fov_to_vertical(90.0) / 2.0).tan();
        let w = h * 2.0;
        // Top-left corner: forward, then left (-x), then up.
        assert!(close(f[1], [-w, FRUSTUM_DEPTH, h]));
        assert!(close(f[3], [w, FRUSTUM_DEPTH, -h]));
        assert!(f[5][2] > f[1][2]);
        // The new-key ring spreads from straight ahead of the key.
        assert!(close(ring_centre(&k, 2.0), [0.0, FRUSTUM_DEPTH, 0.0]));
    }

    #[test]
    fn curve_hit_finds_the_nearest_point_and_its_tick() {
        let pts = [
            Some(Vec2::new(0.0, 0.0)),
            Some(Vec2::new(100.0, 0.0)),
            None,
            Some(Vec2::new(300.0, 0.0)),
            Some(Vec2::new(300.0, 100.0)),
        ];
        let ticks = [0.0, 10.0, 20.0, 30.0, 40.0];
        // A quarter of the way along the first segment, 5 px off it.
        let (d, t) = curve_hit(&pts, &ticks, Vec2::new(25.0, 5.0), 10.0).unwrap();
        assert!((d - 5.0).abs() < 1e-5 && (t - 2.5).abs() < 1e-6);
        // Too far.
        assert!(curve_hit(&pts, &ticks, Vec2::new(25.0, 20.0), 10.0).is_none());
        // The gap where a sample is off screen isn't a line.
        assert!(curve_hit(&pts, &ticks, Vec2::new(200.0, 0.0), 10.0).is_none());
        // The nearer of two segments wins.
        let (_, t) = curve_hit(&pts, &ticks, Vec2::new(303.0, 50.0), 10.0).unwrap();
        assert!((t - 35.0).abs() < 1e-6);
        // Past an end it clamps to the end sample.
        let (d, t) = curve_hit(&pts, &ticks, Vec2::new(-4.0, 0.0), 10.0).unwrap();
        assert!((d - 4.0).abs() < 1e-5 && t == 0.0);
    }

    #[test]
    fn frustum_edges_are_the_drawn_lines() {
        // Ten distinct lines between the six points.
        let mut seen = std::collections::HashSet::new();
        for (a, b) in FRUSTUM_EDGES {
            assert!(a < 6 && b < 6 && a != b);
            assert!(seen.insert((a.min(b), a.max(b))));
        }
    }
}
