//! Sightline's own bounding-volume hierarchy over triangles, for the wall
//! check (research §26). No dependencies, f32 throughout, Source units (the
//! caller decides the space; nothing here converts coordinates).
//!
//! Built once by median split on the longest centroid axis (leaves of at most
//! [`LEAF`] triangles), queried by:
//! - [`Bvh::segment_kinds`]: which kinds of triangle a segment crosses;
//! - [`Bvh::nearest`]: the closest triangle within a radius (a sphere test);
//! - [`Bvh::ray_crossings`]: how often a ray crosses triangles (parity).
//!
//! Every triangle carries a `kind` bit (see `wall::WALL`, `wall::GLASS`) so a
//! query can say what it touched. Tests check each query against brute force.
//!
//! The wall check's queries run under a [`Budget`]: one unit per node popped
//! and per triangle slot looked at, with a cancel flag read every
//! [`CANCEL_POLL`] units, so a query over many overlapping triangles is
//! bounded and can be stopped part way.

use std::sync::atomic::{AtomicBool, Ordering};

pub type V3 = [f32; 3];
/// Three corners.
pub type Tri = [V3; 3];

/// Triangles a leaf may hold.
const LEAF: usize = 4;

/// How many work units pass between two reads of a [`Budget`]'s cancel flag.
pub const CANCEL_POLL: u64 = 4096;

/// Why a budgeted query stopped before it finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The budget's units ran out.
    Spent,
    /// The cancel flag was set.
    Cancelled,
}

/// The work a query may spend: one unit per BVH node popped and per triangle
/// slot looked at. A query that runs out (or sees the cancel flag, read every
/// [`CANCEL_POLL`] units) returns what it found so far and the budget says
/// why ([`Budget::stopped`]); its answer is then partial.
#[derive(Debug)]
pub struct Budget<'a> {
    spent: u64,
    limit: u64,
    cancel: Option<&'a AtomicBool>,
    stopped: Option<Stop>,
}

impl<'a> Budget<'a> {
    pub fn new(limit: u64, cancel: Option<&'a AtomicBool>) -> Self {
        Self {
            spent: 0,
            limit,
            cancel,
            stopped: None,
        }
    }

    /// No limit and no cancel flag: the query always finishes.
    pub fn unlimited() -> Self {
        Self::new(u64::MAX, None)
    }

    pub fn spent(&self) -> u64 {
        self.spent
    }

    pub fn stopped(&self) -> Option<Stop> {
        self.stopped
    }

    /// Spend one unit; `false` once the budget is spent or cancelled.
    fn charge(&mut self) -> bool {
        if self.stopped.is_some() {
            return false;
        }
        if self.spent >= self.limit {
            self.stopped = Some(Stop::Spent);
            return false;
        }
        self.spent += 1;
        if self.spent.is_multiple_of(CANCEL_POLL)
            && self.cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        {
            self.stopped = Some(Stop::Cancelled);
            return false;
        }
        true
    }
}

#[derive(Clone, Copy, Debug)]
struct Node {
    min: V3,
    max: V3,
    /// Inner: index of the left child (the right is `left + 1`). Leaf: first
    /// triangle slot.
    a: u32,
    /// 0 for an inner node, else the number of triangles.
    count: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Bvh {
    nodes: Vec<Node>,
    tris: Vec<Tri>,
    kinds: Vec<u8>,
}

/// The closest triangle to a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Near {
    pub dist: f32,
    pub point: V3,
    pub kind: u8,
    /// The triangle's unit normal (from its winding; may be zero for a
    /// degenerate triangle).
    pub normal: V3,
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The unit normal of a triangle (zero if degenerate).
pub fn normal(t: &Tri) -> V3 {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let l = dot(n, n).sqrt();
    if l > 1e-12 { mul(n, 1.0 / l) } else { [0.0; 3] }
}

/// Where the segment `a..b` meets the triangle, as a fraction of the
/// segment (Möller–Trumbore, both faces, edges inclusive).
pub fn segment_tri(a: V3, b: V3, t: &Tri) -> Option<f32> {
    let d = sub(b, a);
    let e1 = sub(t[1], t[0]);
    let e2 = sub(t[2], t[0]);
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = sub(a, t[0]);
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let f = dot(e2, q) * inv;
    (0.0..=1.0).contains(&f).then_some(f)
}

/// The closest point of a triangle to `p` (Ericson, *Real-Time Collision
/// Detection* 5.1.5).
pub fn closest_on_tri(p: V3, t: &Tri) -> V3 {
    let [a, b, c] = *t;
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return add(a, mul(ab, d1 / (d1 - d3)));
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return add(a, mul(ac, d2 / (d2 - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, mul(sub(c, b), w));
    }
    let denom = 1.0 / (va + vb + vc);
    add(add(a, mul(ab, vb * denom)), mul(ac, vc * denom))
}

fn tri_bounds(t: &Tri) -> (V3, V3) {
    let mut lo = t[0];
    let mut hi = t[0];
    for v in &t[1..] {
        for k in 0..3 {
            lo[k] = lo[k].min(v[k]);
            hi[k] = hi[k].max(v[k]);
        }
    }
    (lo, hi)
}

fn centroid(t: &Tri) -> V3 {
    [
        (t[0][0] + t[1][0] + t[2][0]) / 3.0,
        (t[0][1] + t[1][1] + t[2][1]) / 3.0,
        (t[0][2] + t[1][2] + t[2][2]) / 3.0,
    ]
}

/// Slab test: the segment `a + (b-a)·t`, `t` in `0..=1`, against a box.
fn segment_box(a: V3, d: V3, inv: V3, lo: V3, hi: V3) -> bool {
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    for k in 0..3 {
        if d[k].abs() < 1e-12 {
            // Parallel to this slab: inside it or never.
            if a[k] < lo[k] || a[k] > hi[k] {
                return false;
            }
            continue;
        }
        let x = (lo[k] - a[k]) * inv[k];
        let y = (hi[k] - a[k]) * inv[k];
        let (near, far) = if x < y { (x, y) } else { (y, x) };
        t0 = t0.max(near);
        t1 = t1.min(far);
        if t0 > t1 {
            return false;
        }
    }
    true
}

fn box_dist2(p: V3, lo: V3, hi: V3) -> f32 {
    let mut d = 0.0;
    for k in 0..3 {
        let v = (lo[k] - p[k]).max(0.0).max(p[k] - hi[k]);
        d += v * v;
    }
    d
}

/// The most memory [`Bvh::build_cancellable`] holds at once over `n`
/// triangles, in bytes, worked out from the real element sizes: the
/// `(Tri, u8)` work items, the node vector (reserved for `n`, see the build),
/// and the finished `tris` and `kinds` while the work items are still alive.
/// (The inputs it consumed are gone by then, and were smaller: 37 + 40 bytes
/// a triangle.) Saturates, so a huge `n` is a huge number, never a wrap.
pub fn build_peak_bytes(n: usize) -> u64 {
    let per_triangle = std::mem::size_of::<(Tri, u8)>()
        + std::mem::size_of::<Node>()
        + std::mem::size_of::<Tri>()
        + std::mem::size_of::<u8>();
    (n as u64).saturating_mul(per_triangle as u64)
}

impl Bvh {
    /// Build over `tris`, `kinds[i]` being triangle `i`'s kind bits. Panics
    /// if the lengths differ. Triangles with a non-finite corner are dropped.
    pub fn build(tris: Vec<Tri>, kinds: Vec<u8>) -> Self {
        Self::build_cancellable(tris, kinds, &AtomicBool::new(false))
            .expect("a flag nobody sets is never set")
    }

    /// [`Bvh::build`], giving up with `None` as soon as `cancel` is set
    /// (checked at every split), so a superseded load stops holding memory.
    pub fn build_cancellable(tris: Vec<Tri>, kinds: Vec<u8>, cancel: &AtomicBool) -> Option<Self> {
        assert_eq!(tris.len(), kinds.len(), "one kind per triangle");
        let mut items: Vec<(Tri, u8)> = tris
            .into_iter()
            .zip(kinds)
            .filter(|(t, _)| t.iter().all(|v| v.iter().all(|x| x.is_finite())))
            .collect();
        // Every split halves a run, so a leaf holds at least two triangles
        // (a run of one is the only exception): at most `n` nodes. Reserved
        // whole, so the vector never doubles (and copies) while it grows.
        let mut bvh = Self {
            nodes: Vec::with_capacity(items.len()),
            tris: Vec::new(),
            kinds: Vec::new(),
        };
        if items.is_empty() {
            return Some(bvh);
        }
        let n = items.len();
        bvh.nodes.push(Node {
            min: [0.0; 3],
            max: [0.0; 3],
            a: 0,
            count: 0,
        });
        if !bvh.split(0, &mut items, 0, n, cancel) {
            return None;
        }
        bvh.tris = items.iter().map(|i| i.0).collect();
        bvh.kinds = items.iter().map(|i| i.1).collect();
        bvh.nodes.shrink_to_fit();
        Some(bvh)
    }

    /// False when `cancel` was set.
    fn split(
        &mut self,
        node: usize,
        items: &mut [(Tri, u8)],
        lo: usize,
        hi: usize,
        cancel: &AtomicBool,
    ) -> bool {
        if cancel.load(Ordering::Relaxed) {
            return false;
        }
        let (mut bmin, mut bmax) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        let (mut cmin, mut cmax) = (bmin, bmax);
        for (t, _) in &items[lo..hi] {
            let (a, b) = tri_bounds(t);
            let c = centroid(t);
            for k in 0..3 {
                bmin[k] = bmin[k].min(a[k]);
                bmax[k] = bmax[k].max(b[k]);
                cmin[k] = cmin[k].min(c[k]);
                cmax[k] = cmax[k].max(c[k]);
            }
        }
        self.nodes[node].min = bmin;
        self.nodes[node].max = bmax;
        let count = hi - lo;
        if count <= LEAF {
            self.nodes[node].a = lo as u32;
            self.nodes[node].count = count as u32;
            return true;
        }
        let axis = (0..3)
            .max_by(|&i, &j| (cmax[i] - cmin[i]).total_cmp(&(cmax[j] - cmin[j])))
            .unwrap_or(0);
        let mid = lo + count / 2;
        items[lo..hi].select_nth_unstable_by(count / 2, |x, y| {
            centroid(&x.0)[axis].total_cmp(&centroid(&y.0)[axis])
        });
        let left = self.nodes.len();
        let blank = Node {
            min: [0.0; 3],
            max: [0.0; 3],
            a: 0,
            count: 0,
        };
        self.nodes.push(blank);
        self.nodes.push(blank);
        self.nodes[node].a = left as u32;
        self.split(left, items, lo, mid, cancel) && self.split(left + 1, items, mid, hi, cancel)
    }

    pub fn len(&self) -> usize {
        self.tris.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// The largest absolute coordinate of any triangle corner (0 when
    /// empty). Rounding errors of a query scale with it.
    pub fn extent(&self) -> f64 {
        self.nodes.first().map_or(0.0, |n| {
            n.min
                .iter()
                .chain(&n.max)
                .map(|c| f64::from(c.abs()))
                .fold(0.0, f64::max)
        })
    }

    /// Call `f` with every triangle whose kind shares a bit with `mask` and
    /// whose bounding box meets the box `lo..=hi`, compared in f64 so no
    /// rounding can drop one. `f` returns `false` to stop early. Returns how
    /// many triangles were visited.
    pub fn tris_in_box(
        &self,
        lo: [f64; 3],
        hi: [f64; 3],
        mask: u8,
        f: impl FnMut(&Tri, u8) -> bool,
    ) -> usize {
        self.tris_in_box_within(lo, hi, mask, &mut Budget::unlimited(), f)
    }

    /// [`Bvh::tris_in_box`] under `budget`.
    pub fn tris_in_box_within(
        &self,
        lo: [f64; 3],
        hi: [f64; 3],
        mask: u8,
        budget: &mut Budget,
        mut f: impl FnMut(&Tri, u8) -> bool,
    ) -> usize {
        let meets = |min: V3, max: V3| {
            (0..3).all(|k| f64::from(min[k]) <= hi[k] && f64::from(max[k]) >= lo[k])
        };
        let mut seen = 0;
        if self.nodes.is_empty() {
            return 0;
        }
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            if !budget.charge() {
                return seen;
            }
            let n = &self.nodes[i];
            if !meets(n.min, n.max) {
                continue;
            }
            if n.count == 0 {
                stack.push(n.a as usize);
                stack.push(n.a as usize + 1);
                continue;
            }
            for s in n.a as usize..(n.a + n.count) as usize {
                if !budget.charge() {
                    return seen;
                }
                if self.kinds[s] & mask == 0 {
                    continue;
                }
                let (tmin, tmax) = tri_bounds(&self.tris[s]);
                if !meets(tmin, tmax) {
                    continue;
                }
                seen += 1;
                if !f(&self.tris[s], self.kinds[s]) {
                    return seen;
                }
            }
        }
        seen
    }

    /// The union of the kind bits of every triangle the segment `a..b`
    /// crosses; 0 when it crosses none. Stops early once `want` is covered.
    pub fn segment_kinds(&self, a: V3, b: V3, want: u8) -> u8 {
        let mut found = 0u8;
        if self.nodes.is_empty() {
            return 0;
        }
        let d = sub(b, a);
        let inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i];
            if !segment_box(a, d, inv, n.min, n.max) {
                continue;
            }
            if n.count == 0 {
                stack.push(n.a as usize);
                stack.push(n.a as usize + 1);
            } else {
                for s in n.a as usize..(n.a + n.count) as usize {
                    if found & self.kinds[s] != self.kinds[s]
                        && segment_tri(a, b, &self.tris[s]).is_some()
                    {
                        found |= self.kinds[s];
                        if found & want == want {
                            return found;
                        }
                    }
                }
            }
        }
        found
    }

    /// The first triangle the segment `a`..`b` meets whose kind shares a bit
    /// with `mask`: the fraction of the way from `a` (0..=1) and its kind.
    /// `None` when nothing is in the way, or when `budget` stopped the walk
    /// (the caller reads [`Budget::stopped`]; a stopped walk proves nothing).
    pub fn first_hit_within(
        &self,
        a: V3,
        b: V3,
        mask: u8,
        budget: &mut Budget,
    ) -> Option<(f32, u8)> {
        if self.nodes.is_empty() {
            return None;
        }
        let d = sub(b, a);
        // The box test covers the part of the segment up to the nearest hit.
        let mut reach = d;
        let mut inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut best: Option<(f32, u8)> = None;
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            if !budget.charge() {
                return None;
            }
            let n = &self.nodes[i];
            if !segment_box(a, reach, inv, n.min, n.max) {
                continue;
            }
            if n.count == 0 {
                stack.push(n.a as usize);
                stack.push(n.a as usize + 1);
                continue;
            }
            for s in n.a as usize..(n.a + n.count) as usize {
                if !budget.charge() {
                    return None;
                }
                if self.kinds[s] & mask != 0
                    && let Some(f) = segment_tri(a, b, &self.tris[s])
                    && best.is_none_or(|(t, _)| f < t)
                {
                    best = Some((f, self.kinds[s]));
                    // A little past the hit, so rounding never hides a
                    // triangle at the same place.
                    reach = mul(d, (f + 1e-4).min(1.0));
                    inv = [1.0 / reach[0], 1.0 / reach[1], 1.0 / reach[2]];
                }
            }
        }
        best
    }

    /// The closest triangle to `p` whose kind shares a bit with `mask`, if
    /// within `radius`.
    pub fn nearest(&self, p: V3, radius: f32, mask: u8) -> Option<Near> {
        self.nearest_within(p, radius, mask, &mut Budget::unlimited())
    }

    /// [`Bvh::nearest`] under `budget` (stopped: the nearest found so far).
    pub fn nearest_within(
        &self,
        p: V3,
        radius: f32,
        mask: u8,
        budget: &mut Budget,
    ) -> Option<Near> {
        if self.nodes.is_empty() {
            return None;
        }
        let mut best = radius * radius;
        let mut out: Option<(usize, V3)> = None;
        let mut stack = vec![0usize];
        'walk: while let Some(i) = stack.pop() {
            if !budget.charge() {
                break;
            }
            let n = &self.nodes[i];
            if box_dist2(p, n.min, n.max) > best {
                continue;
            }
            if n.count == 0 {
                // The nearer child last, so it pops first.
                let (l, r) = (n.a as usize, n.a as usize + 1);
                let dl = box_dist2(p, self.nodes[l].min, self.nodes[l].max);
                let dr = box_dist2(p, self.nodes[r].min, self.nodes[r].max);
                if dl < dr {
                    stack.push(r);
                    stack.push(l);
                } else {
                    stack.push(l);
                    stack.push(r);
                }
            } else {
                for s in n.a as usize..(n.a + n.count) as usize {
                    if !budget.charge() {
                        break 'walk;
                    }
                    if self.kinds[s] & mask == 0 {
                        continue;
                    }
                    let c = closest_on_tri(p, &self.tris[s]);
                    let v = sub(c, p);
                    let d2 = dot(v, v);
                    if d2 <= best {
                        best = d2;
                        out = Some((s, c));
                    }
                }
            }
        }
        out.map(|(s, point)| Near {
            dist: best.sqrt(),
            point,
            kind: self.kinds[s],
            normal: normal(&self.tris[s]),
        })
    }

    /// How many distinct surfaces the ray `o + d·t`, `0 < t <= max_t`,
    /// crosses (kinds in `mask`). Hits closer together than `merge` along
    /// the ray count once, so a ray through the seam of two triangles isn't
    /// counted twice.
    pub fn ray_crossings(&self, o: V3, d: V3, max_t: f32, mask: u8, merge: f32) -> usize {
        self.ray_crossings_within(o, d, max_t, mask, merge, &mut Budget::unlimited())
    }

    /// [`Bvh::ray_crossings`] under `budget` (stopped: the crossings found
    /// so far).
    pub fn ray_crossings_within(
        &self,
        o: V3,
        d: V3,
        max_t: f32,
        mask: u8,
        merge: f32,
        budget: &mut Budget,
    ) -> usize {
        if self.nodes.is_empty() {
            return 0;
        }
        let b = add(o, mul(d, max_t));
        let dir = sub(b, o);
        let inv = [1.0 / dir[0], 1.0 / dir[1], 1.0 / dir[2]];
        let len = dot(dir, dir).sqrt();
        let mut ts: Vec<f32> = Vec::new();
        let mut stack = vec![0usize];
        'walk: while let Some(i) = stack.pop() {
            if !budget.charge() {
                break;
            }
            let n = &self.nodes[i];
            if !segment_box(o, dir, inv, n.min, n.max) {
                continue;
            }
            if n.count == 0 {
                stack.push(n.a as usize);
                stack.push(n.a as usize + 1);
            } else {
                for s in n.a as usize..(n.a + n.count) as usize {
                    if !budget.charge() {
                        break 'walk;
                    }
                    if self.kinds[s] & mask != 0
                        && let Some(f) = segment_tri(o, b, &self.tris[s])
                        && f > 0.0
                    {
                        ts.push(f * len);
                    }
                }
            }
        }
        ts.sort_by(f32::total_cmp);
        let mut n = 0;
        let mut last = f32::NEG_INFINITY;
        for t in ts {
            if t - last > merge {
                n += 1;
            }
            last = t;
        }
        n
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small deterministic generator, so the tests need no dependency.
    pub struct Rng(pub u64);
    impl Rng {
        pub fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }
        pub fn v(&mut self, scale: f32) -> V3 {
            [
                (self.next() - 0.5) * scale,
                (self.next() - 0.5) * scale,
                (self.next() - 0.5) * scale,
            ]
        }
    }

    fn soup(n: usize, seed: u64) -> (Vec<Tri>, Vec<u8>) {
        let mut r = Rng(seed);
        let mut tris = Vec::new();
        let mut kinds = Vec::new();
        for i in 0..n {
            let c = r.v(1000.0);
            let t = [add(c, r.v(60.0)), add(c, r.v(60.0)), add(c, r.v(60.0))];
            tris.push(t);
            kinds.push(if i % 5 == 0 { 2 } else { 1 });
        }
        (tris, kinds)
    }

    #[test]
    fn segments_match_brute_force() {
        let (tris, kinds) = soup(3000, 7);
        let bvh = Bvh::build(tris.clone(), kinds.clone());
        assert_eq!(bvh.len(), 3000);
        let mut r = Rng(99);
        for _ in 0..600 {
            let a = r.v(1200.0);
            let b = add(a, r.v(400.0));
            let mut want = 0u8;
            for (t, k) in tris.iter().zip(&kinds) {
                if segment_tri(a, b, t).is_some() {
                    want |= *k;
                }
            }
            assert_eq!(bvh.segment_kinds(a, b, 3), want, "{a:?} {b:?}");
        }
    }

    #[test]
    fn first_hits_match_brute_force() {
        let (tris, kinds) = soup(3000, 11);
        let bvh = Bvh::build(tris.clone(), kinds.clone());
        let mut r = Rng(5);
        let mut hits = 0;
        for i in 0..400 {
            let a = r.v(1200.0);
            // Every fourth one straight down, like the floor search.
            let b = if i % 4 == 0 {
                add(a, [0.0, 0.0, -600.0])
            } else {
                r.v(1200.0)
            };
            for mask in [1u8, 2, 3] {
                let want = tris
                    .iter()
                    .zip(&kinds)
                    .filter(|(_, k)| **k & mask != 0)
                    .filter_map(|(t, _)| segment_tri(a, b, t))
                    .min_by(f32::total_cmp);
                let got = bvh.first_hit_within(a, b, mask, &mut Budget::unlimited());
                assert_eq!(got.map(|g| g.0), want);
                if let Some((_, k)) = got {
                    assert!(k & mask != 0);
                    hits += 1;
                }
            }
        }
        assert!(hits > 100, "{hits}");
        let mut b = Budget::new(3, None);
        bvh.first_hit_within([0.0; 3], [900.0; 3], 3, &mut b);
        assert!(b.stopped().is_some());
    }

    #[test]
    fn axis_aligned_segments_are_handled() {
        // A zero component makes the slab test divide by zero.
        let floor: Tri = [[-10.0, -10.0, 0.0], [10.0, -10.0, 0.0], [0.0, 10.0, 0.0]];
        let bvh = Bvh::build(vec![floor], vec![1]);
        assert_eq!(bvh.segment_kinds([0.0, 0.0, 5.0], [0.0, 0.0, -5.0], 1), 1);
        assert_eq!(bvh.segment_kinds([0.0, 0.0, 5.0], [0.0, 0.0, 1.0], 1), 0);
        // Parallel to the floor and above it, and below it.
        assert_eq!(bvh.segment_kinds([-5.0, 0.0, 1.0], [5.0, 0.0, 1.0], 1), 0);
        assert_eq!(bvh.segment_kinds([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1), 0);
    }

    #[test]
    fn nearest_matches_brute_force() {
        let (tris, kinds) = soup(3000, 11);
        let bvh = Bvh::build(tris.clone(), kinds.clone());
        let mut r = Rng(5);
        for i in 0..400 {
            let p = r.v(1200.0);
            let radius = 20.0 + (i % 7) as f32 * 30.0;
            let mask = if i % 3 == 0 { 2 } else { 3 };
            let mut want: Option<f32> = None;
            for (t, k) in tris.iter().zip(&kinds) {
                if k & mask == 0 {
                    continue;
                }
                let c = closest_on_tri(p, t);
                let d = dot(sub(c, p), sub(c, p)).sqrt();
                if d <= radius && want.is_none_or(|w| d < w) {
                    want = Some(d);
                }
            }
            let got = bvh.nearest(p, radius, mask).map(|n| n.dist);
            match (got, want) {
                (None, None) => {}
                (Some(g), Some(w)) => assert!((g - w).abs() < 1e-3, "{g} vs {w}"),
                other => panic!("{other:?} at {p:?}"),
            }
        }
    }

    #[test]
    fn boxes_match_brute_force() {
        let (tris, kinds) = soup(400, 11);
        let bvh = Bvh::build(tris.clone(), kinds.clone());
        let mut rng = Rng(5);
        for _ in 0..200 {
            let c = rng.v(1000.0);
            let h = rng.next().abs() * 200.0;
            let lo = c.map(|x| f64::from(x) - f64::from(h));
            let hi = c.map(|x| f64::from(x) + f64::from(h));
            let mut got = Vec::new();
            bvh.tris_in_box(lo, hi, 1u8, |t, _| {
                got.push(*t);
                true
            });
            let want: Vec<Tri> = tris
                .iter()
                .zip(&kinds)
                .filter(|(t, k)| {
                    let (a, b) = tri_bounds(t);
                    **k & 1 != 0
                        && (0..3).all(|i| f64::from(a[i]) <= hi[i] && f64::from(b[i]) >= lo[i])
                })
                .map(|(t, _)| *t)
                .collect();
            assert_eq!(got.len(), want.len());
            assert!(want.iter().all(|w| got.contains(w)));
        }
        assert!(bvh.extent() > 0.0 && bvh.extent() < 2000.0);
        assert_eq!(Bvh::default().extent(), 0.0);
    }

    #[test]
    fn closest_point_regions() {
        let t: Tri = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]];
        let c = closest_on_tri([2.0, 2.0, 5.0], &t);
        assert!((c[0] - 2.0).abs() < 1e-5 && (c[1] - 2.0).abs() < 1e-5 && c[2] == 0.0);
        assert_eq!(closest_on_tri([-3.0, -3.0, 1.0], &t), [0.0, 0.0, 0.0]);
        assert_eq!(closest_on_tri([20.0, -1.0, 0.0], &t), [10.0, 0.0, 0.0]);
        let e = closest_on_tri([8.0, 8.0, 0.0], &t);
        assert!((e[0] - 5.0).abs() < 1e-4 && (e[1] - 5.0).abs() < 1e-4);
    }

    /// A closed box of 12 triangles.
    pub fn cube(c: V3, h: f32, kind: u8) -> (Vec<Tri>, Vec<u8>) {
        let p = |x: f32, y: f32, z: f32| [c[0] + x * h, c[1] + y * h, c[2] + z * h];
        let q = |a: V3, b: V3, c2: V3, d: V3| vec![[a, b, c2], [a, c2, d]];
        let mut t = Vec::new();
        t.extend(q(
            p(-1., -1., -1.),
            p(1., -1., -1.),
            p(1., 1., -1.),
            p(-1., 1., -1.),
        ));
        t.extend(q(
            p(-1., -1., 1.),
            p(1., -1., 1.),
            p(1., 1., 1.),
            p(-1., 1., 1.),
        ));
        t.extend(q(
            p(-1., -1., -1.),
            p(1., -1., -1.),
            p(1., -1., 1.),
            p(-1., -1., 1.),
        ));
        t.extend(q(
            p(-1., 1., -1.),
            p(1., 1., -1.),
            p(1., 1., 1.),
            p(-1., 1., 1.),
        ));
        t.extend(q(
            p(-1., -1., -1.),
            p(-1., 1., -1.),
            p(-1., 1., 1.),
            p(-1., -1., 1.),
        ));
        t.extend(q(
            p(1., -1., -1.),
            p(1., 1., -1.),
            p(1., 1., 1.),
            p(1., -1., 1.),
        ));
        let k = vec![kind; t.len()];
        (t, k)
    }

    #[test]
    fn ray_parity_through_a_closed_box() {
        let (t, k) = cube([0.0; 3], 50.0, 1);
        let bvh = Bvh::build(t, k);
        // From inside: one wall crossing in each direction.
        for d in [[1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0]] {
            assert_eq!(bvh.ray_crossings([5.0, 3.0, 1.0], d, 1000.0, 1, 0.01), 1);
        }
        // From outside, through both walls; a ray along a face diagonal (the
        // seam of two triangles) still counts each wall once.
        assert_eq!(
            bvh.ray_crossings([-200.0, 0.0, 0.0], [1.0, 0.0, 0.0], 1000.0, 1, 0.01),
            2
        );
        assert_eq!(
            bvh.ray_crossings([-200.0, -50.0, 0.0], [1.0, 0.0, 0.0], 1000.0, 1, 0.01),
            2
        );
    }

    #[test]
    fn empty_and_degenerate_inputs() {
        let bvh = Bvh::build(Vec::new(), Vec::new());
        assert!(bvh.is_empty());
        assert_eq!(bvh.segment_kinds([0.0; 3], [1.0; 3], 1), 0);
        assert!(bvh.nearest([0.0; 3], 10.0, 1).is_none());
        let nan: Tri = [[f32::NAN; 3]; 3];
        let flat: Tri = [[0.0; 3]; 3];
        let bvh = Bvh::build(vec![nan, flat], vec![1, 1]);
        assert_eq!(bvh.len(), 1);
        assert_eq!(bvh.segment_kinds([-1.0; 3], [1.0; 3], 1), 0);
    }

    #[test]
    fn the_node_vector_never_needs_more_than_n_and_the_peak_is_modelled() {
        // The node vector is reserved for n: no build may need more.
        for n in [1usize, 2, 3, 4, 5, 6, 7, 9, 64, 1000] {
            let (tris, kinds) = soup(n, 3 + n as u64);
            let bvh = Bvh::build(tris, kinds);
            assert!(bvh.nodes.len() <= n.max(1), "n = {n}: {}", bvh.nodes.len());
        }
        // Every triangle the same: the median split still halves the run.
        let same: Tri = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        let bvh = Bvh::build(vec![same; 500], vec![1; 500]);
        assert!(bvh.nodes.len() <= 500);
        // 40 (work item) + 32 (node) + 36 + 1 (the finished lists) a triangle.
        assert_eq!(build_peak_bytes(1000), 109_000);
        assert_eq!(build_peak_bytes(0), 0);
        assert_eq!(build_peak_bytes(usize::MAX), u64::MAX);
    }

    /// A budgeted query spends one unit per node and triangle slot, stops
    /// when the units run out or within one poll of the cancel flag, and
    /// with room to spare answers as the plain query does.
    #[test]
    fn budgeted_queries_stop_on_their_limit_and_on_cancel() {
        let (tris, kinds) = soup(20_000, 11);
        let bvh = Bvh::build(tris, kinds);
        let p = [500.0, 500.0, 500.0];
        let mut room = Budget::new(u64::MAX, None);
        assert_eq!(
            bvh.nearest_within(p, 400.0, 3, &mut room),
            bvh.nearest(p, 400.0, 3)
        );
        assert!(room.spent() > 0 && room.stopped().is_none());
        let mut small = Budget::new(10, None);
        let _ = bvh.nearest_within(p, 400.0, 3, &mut small);
        assert_eq!((small.spent(), small.stopped()), (10, Some(Stop::Spent)));
        let lo = [0.0; 3];
        let hi = [1000.0; 3];
        let mut small = Budget::new(10, None);
        assert!(bvh.tris_in_box_within(lo, hi, 3, &mut small, |_, _| true) <= 10);
        assert_eq!(small.stopped(), Some(Stop::Spent));
        let go = AtomicBool::new(true);
        let mut cancelled = Budget::new(u64::MAX, Some(&go));
        let _ = bvh.tris_in_box_within(lo, hi, 3, &mut cancelled, |_, _| true);
        assert_eq!(cancelled.stopped(), Some(Stop::Cancelled));
        assert_eq!(cancelled.spent(), CANCEL_POLL);
        let mut cancelled = Budget::new(u64::MAX, Some(&go));
        let _ = bvh.ray_crossings_within(p, [1.0, 0.0, 0.0], 1e6, 3, 0.01, &mut cancelled);
        assert!(cancelled.spent() <= CANCEL_POLL);
    }
}
