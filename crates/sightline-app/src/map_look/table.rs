//! The small numbers the shader looks up: one texture of half floats with a
//! row per light probe volume, a row per lamp and a grid that says which
//! lamps reach where. So only pixels in a lamp's reach pay for one, however
//! many a map has. Below them the boxes that mirror a cube map, and a grid of
//! their own.

use bevy::asset::RenderAssetUsages;
use bevy::image::Image;
use bevy::math::{UVec4, Vec4};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use sightline_core::quat::{QEulerAngles, Quaternion};
use sightline_source2::environment::{Beam, Lamp, Mirror, ProbeVolume};

/// Texels a row has, and so grid cells.
const WIDTH: usize = 64;
/// Lamps one grid cell can name: 8 to a half float, which is exact.
const MOST: usize = 32;
/// Rows the grid may take; larger cells are used until it fits.
const GRID_ROWS: usize = 1024;
/// A lamp's light grows no more within this distance (units).
const NEAREST: f64 = 8.0;
/// No place on a map is further out than this (units), and half floats hold
/// no larger number. A lamp's box is cut off here, so the grid stays small
/// whatever range the map's file gives.
const FURTHEST: f64 = 65504.0;

/// The lamps of a map as the shader wants them.
#[derive(Default)]
pub struct Lamps {
    /// Each lamp's texels.
    rows: Vec<[[f64; 4]; 8]>,
    /// The box (Source units) each lamp's light stays in.
    reach: Vec<([f64; 3], [f64; 3])>,
    /// Which lamps reach each cell, a bit per lamp.
    masks: Vec<u32>,
    /// The grid's corner and one over its cells' size.
    pub grid: Vec4,
    /// Its cells along x, y and z, and the row the lamps begin at; the grid
    /// begins below them, [`MOST`] rows on.
    pub cells: UVec4,
}

impl Lamps {
    /// `first` is the row the lamps go to. Past [`MOST`] lamps the ones with
    /// the least light are left out, as are those whose numbers make no sense.
    pub fn new(lamps: &[Lamp], first: usize) -> Self {
        let mut lamps: Vec<&Lamp> = lamps.iter().filter(|l| is_sound(l)).collect();
        let light = |l: &Lamp| l.color.iter().sum::<f64>() * l.range;
        lamps.sort_by(|a, b| light(b).total_cmp(&light(a)));
        lamps.truncate(MOST);
        let mut out = Self::default();
        for l in lamps {
            let axes = axes(l.angles);
            out.rows.push(row(l, axes));
            out.reach.push(reach(l, axes));
        }
        let Some(&(mut min, mut max)) = out.reach.first() else {
            return out;
        };
        for (a, b) in &out.reach {
            for i in 0..3 {
                min[i] = min[i].min(a[i]);
                max[i] = max[i].max(b[i]);
            }
        }
        let (side, n) = cells(min, max, 64.0);
        for cell in 0..n.iter().product() {
            let at = [cell % n[0], cell / n[0] % n[1], cell / n[0] / n[1]];
            let from: [f64; 3] = std::array::from_fn(|i| min[i] + at[i] as f64 * side);
            let mut mask = 0;
            for (i, r) in out.reach.iter().enumerate() {
                if meet(*r, (from, from.map(|c| c + side))) {
                    mask |= 1 << i;
                }
            }
            out.masks.push(mask);
        }
        out.grid = Vec4::new(
            min[0] as f32,
            min[1] as f32,
            min[2] as f32,
            (1.0 / side) as f32,
        );
        out.cells = UVec4::new(n[0] as u32, n[1] as u32, n[2] as u32, first as u32);
        out
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Whether a lamp reaches into a box (Source units).
    pub fn reach(&self, min: [f64; 3], max: [f64; 3]) -> bool {
        self.reach.iter().any(|r| meet(*r, (min, max)))
    }
}

/// Boxes one grid cell can name, one to a half float.
const NAMED: usize = 4;
/// Texels a box has, so [`WIDTH`] / this many share a row.
const BOX: usize = 4;

/// The boxes of a map that mirror a cube map each, as the shader wants them.
#[derive(Default)]
pub struct Mirrors {
    rows: Vec<[[f64; 4]; BOX]>,
    /// The boxes in each cell, one up, 0 for none: the first that holds a
    /// place is the one it mirrors.
    named: Vec<[f64; NAMED]>,
    /// The grid's corner and one over its cells' size.
    pub grid: Vec4,
    /// Its cells along x, y and z.
    pub cells: [u32; 3],
}

impl Mirrors {
    /// `boxes` with the one that counts first where they overlap;
    /// `radiance` is `Texture::radiance` of their cube maps.
    pub fn new(boxes: &[Mirror], radiance: &[f32]) -> Self {
        let mut out = Self::default();
        // As many as a half float counts exactly, and far more than maps have.
        let boxes: Vec<&Mirror> = boxes.iter().take(1024).collect();
        let around: Vec<_> = boxes.iter().map(|b| b.around()).collect();
        let Some(&(mut min, mut max)) = around.first() else {
            return out;
        };
        for (a, b) in &around {
            for i in 0..3 {
                min[i] = min[i].min(a[i]).max(-FURTHEST);
                max[i] = max[i].max(b[i]).min(FURTHEST);
            }
        }
        // The shader is told how many cells there are in ten bits each way.
        let longest = (0..3).map(|i| max[i] - min[i]).fold(0.0, f64::max);
        let (side, n) = cells(min, max, (longest / 1000.0).max(96.0));
        for cell in 0..n.iter().product() {
            let at = [cell % n[0], cell / n[0] % n[1], cell / n[0] / n[1]];
            let from: [f64; 3] = std::array::from_fn(|i| min[i] + at[i] as f64 * side);
            let cell = (from, from.map(|c| c + side));
            let mut named = [0.0; NAMED];
            let near = (0..boxes.len()).filter(|i| meet(around[*i], cell));
            let mut slots = named.iter_mut();
            for i in near {
                let (some, all) = boxes[i].holds(cell);
                if some && let Some(slot) = slots.next() {
                    *slot = (i + 1) as f64;
                }
                if all {
                    break;
                }
            }
            out.named.push(named);
        }
        out.rows = boxes.iter().map(|b| mirror(b, radiance)).collect();
        out.grid = Vec4::new(
            min[0] as f32,
            min[1] as f32,
            min[2] as f32,
            (1.0 / side) as f32,
        );
        out.cells = n.map(|n| n as u32);
        out
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Rows its boxes take; the grid begins below them.
    pub fn box_rows(&self) -> usize {
        self.rows.len().div_ceil(WIDTH / BOX)
    }
}

/// How large a grid's cells are and how many it has each way, from `side` up
/// until they fit in [`GRID_ROWS`].
fn cells(min: [f64; 3], max: [f64; 3], mut side: f64) -> (f64, [usize; 3]) {
    loop {
        let n: [usize; 3] =
            std::array::from_fn(|i| ((max[i] - min[i]) / side).ceil().max(1.0) as usize);
        if n.iter().product::<usize>() <= GRID_ROWS * WIDTH {
            return (side, n);
        }
        side *= 1.25;
    }
}

/// A box's texels, read by `mirrored` in the shader: where it stands and its
/// turn, its corners about that place, its cube, and the light in the cube
/// towards a normal, `xyz · normal + w` (`CalculateNormalizationSH` in VRF's
/// `SceneEnvMap.cs`).
fn mirror(b: &Mirror, radiance: &[f32]) -> [[f64; 4]; BOX] {
    let (sin, cos) = b.yaw.to_radians().sin_cos();
    let with = |v: [f64; 3], w: f64| [v[0], v[1], v[2], w];
    let from = b.cube as usize * 27;
    let light = radiance.get(from..from + 27).map_or([0.0; 4], |c| {
        let band = |i: usize| {
            f64::from(c[i]) * 0.2126 + f64::from(c[9 + i]) * 0.7152 + f64::from(c[18 + i]) * 0.0722
        };
        let even = band(0) * 0.282_095;
        if even <= 0.0 {
            return [0.0, 0.0, 0.0, 0.01];
        }
        // Stored y, z, x, the first and last the other way round.
        let l = [-band(3), -band(1), band(2)].map(|v| v * 0.325_735);
        let length = l.iter().map(|v| v * v).sum::<f64>() + even * even;
        let most = (even * 0.99 / length.sqrt()).min(1.0);
        with(
            [l[0] * cos - l[1] * sin, l[0] * sin + l[1] * cos, l[2]].map(|v| v * most),
            even,
        )
    });
    [
        with(b.origin, cos),
        with(b.mins, sin),
        with(b.maxs, f64::from(b.cube)),
        light,
    ]
}

/// Whether a lamp's numbers can be used: real ones, and a range.
fn is_sound(l: &Lamp) -> bool {
    let (min, max) = reach(l, axes(l.angles));
    let texels = row(l, axes(l.angles));
    let mut all = min.iter().chain(&max).chain(texels.iter().flatten());
    l.range > 0.0 && all.all(|v| v.is_finite()) && (0..3).all(|i| min[i] <= max[i])
}

fn meet(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] <= b.1[i] && b.0[i] <= a.1[i])
}

/// A lamp's forward, left and up.
fn axes([pitch, yaw, roll]: [f64; 3]) -> [[f64; 3]; 3] {
    let q = Quaternion::from_euler(QEulerAngles::new(pitch, yaw, roll));
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].map(|v| q.rotate(v))
}

/// The box a lamp's light stays in.
fn reach(l: &Lamp, axes: [[f64; 3]; 3]) -> ([f64; 3], [f64; 3]) {
    let mut corners = Vec::new();
    match l.beam {
        Beam::Barn {
            half,
            spread,
            shear,
            ..
        } => {
            for (along, share) in [(0.0, 0.0), (l.range, 1.0)] {
                let wide = 1.0 + spread * along;
                for (y, z) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                    corners.push([
                        along,
                        shear[0] * share + y * half[0] * wide,
                        shear[1] * share + z * half[1] * wide,
                    ]);
                }
            }
        }
        Beam::Cone { half_length, .. } => {
            let r = l.range + half_length;
            for i in 0..8 {
                corners.push([0, 1, 2].map(|c| if i >> c & 1 == 0 { -r } else { r }));
            }
        }
    }
    let mut out = ([f64::MAX; 3], [f64::MIN; 3]);
    for c in corners {
        for (i, o) in l.origin.iter().enumerate() {
            let p = o + (0..3).map(|a| c[a] * axes[a][i]).sum::<f64>();
            // Not `clamp` alone: a number that isn't one stays one.
            let p = p.clamp(-FURTHEST, FURTHEST);
            out.0[i] = out.0[i].min(p);
            out.1[i] = out.1[i].max(p);
        }
    }
    out
}

/// A lamp's texels, read by `lamp_light` in the shader. The formulas are
/// VRF's (`SceneLight.cs`, `lighting_barn.slang`), written about the lamp
/// itself: `x` along its beam, `y` and `z` across, the beam `1 + spread · x`
/// times as wide as the rectangle it leaves through.
fn row(l: &Lamp, [forward, left, up]: [[f64; 3]; 3]) -> [[f64; 4]; 8] {
    let (coarse, fine) = parts(l.origin);
    let with = |v: [f64; 3], w: f64| [v[0], v[1], v[2], w];
    let channel = l.shadow_channel.map_or(-1.0, f64::from);
    match l.beam {
        Beam::Barn {
            half,
            spread,
            shear,
            skirt_near,
            soft,
            shape,
        } => {
            let slant = shear.map(|s| s / l.range);
            let square = 1.0 + slant[0] * slant[0] + slant[1] * slant[1];
            // The light seems to come from a point behind the rectangle, and
            // is measured 100 units in front of the rectangle.
            let power = (1.0 + 100.0 * spread / square.sqrt()).powi(2);
            // Its depth in the beam, 0 to 1, as a perspective one.
            let depth = |t: f64| t * (1.0 + spread * l.range) / (1.0 + spread * t * l.range);
            let per = |v: f64| if v > 0.0 { 1.0 / v } else { 0.0 };
            let near = if skirt_near > 0.0 {
                per(depth(skirt_near))
            } else {
                0.0
            };
            let far = if l.skirt > 0.0 {
                per(1.0 - depth(1.0 - l.skirt))
            } else {
                0.0
            };
            let round = if shape > 0.0 {
                shape * 0.875 + 0.125
            } else {
                0.0
            };
            [
                with(coarse, 0.0),
                with(fine, channel),
                with(l.color.map(|c| c * power), l.range),
                with(forward, spread),
                with(left, slant[0]),
                with(up, slant[1]),
                [1.0 / half[0], 1.0 / half[1], near, far],
                [1.0 - soft[0], 1.0 - soft[1], round, square],
            ]
        }
        Beam::Cone {
            inner,
            outer,
            half_length,
        } => {
            let cos = |deg: f64| deg.clamp(0.0, 180.0).to_radians().cos();
            // Full light everywhere, or from none at the outer angle to full
            // at the inner one.
            let (bias, scale) = if outer >= 180.0 {
                (1.0, 0.0)
            } else {
                let scale = 1.0 / (cos(inner.min(outer - 0.001)) - cos(outer)).max(1e-4);
                (-cos(outer) * scale, scale)
            };
            let fade = (l.skirt * l.range).max(1e-3);
            let power = (100.0 / NEAREST).powi(2);
            [
                with(coarse, 1.0),
                with(fine, channel),
                with(l.color.map(|c| c * power), l.range),
                with(forward, bias),
                with(left, scale),
                with(up, half_length),
                [l.range / fade, 1.0 / fade, NEAREST * NEAREST, 0.0],
                [0.0; 4],
            ]
        }
    }
}

/// A place in two parts: a half float is exact to a unit or two at a map's
/// far corners.
fn parts(p: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let coarse = p.map(|c| (c / 32.0).round() * 32.0);
    (coarse, std::array::from_fn(|i| p[i] - coarse[i]))
}

/// A volume's texels, read by `probe_light` in the shader.
fn volume(b: &ProbeVolume) -> [[f64; 4]; 5] {
    let (sin, cos) = b.yaw.to_radians().sin_cos();
    let mid: [f64; 3] = std::array::from_fn(|i| (b.mins[i] + b.maxs[i]) / 2.0);
    let (coarse, fine) = parts([
        b.origin[0] + mid[0] * cos - mid[1] * sin,
        b.origin[1] + mid[0] * sin + mid[1] * cos,
        b.origin[2] + mid[2],
    ]);
    let inverse: [f64; 3] = std::array::from_fn(|i| 1.0 / (b.maxs[i] - b.mins[i]));
    [
        (coarse, cos),
        (inverse, sin),
        (b.atlas.map(f64::from), 0.0),
        (b.size.map(f64::from), 0.0),
        (fine, 0.0),
    ]
    .map(|(v, w)| [v[0], v[1], v[2], w])
}

/// The row [`Mirrors`] begin at.
pub fn mirrors_at(boxes: &[ProbeVolume], lamps: &Lamps) -> usize {
    let lamp_rows = MOST + lamps.masks.len().div_ceil(WIDTH);
    boxes.len() + if lamps.is_empty() { 0 } else { lamp_rows }
}

/// Volumes, then [`MOST`] rows of lamps, then their grid, then the boxes with
/// cube maps and theirs.
pub fn image(boxes: &[ProbeVolume], lamps: &Lamps, mirrors: &Mirrors) -> Image {
    let first = boxes.len();
    let mirrors_at = mirrors_at(boxes, lamps);
    let height = mirrors_at + mirrors.box_rows() + mirrors.named.len().div_ceil(WIDTH);
    let mut texels = vec![[0u16; 4]; WIDTH * height];
    let mut put = |row: usize, column: usize, v: [f64; 4]| {
        texels[row * WIDTH + column] = v.map(|c| half(c as f32));
    };
    for (r, b) in boxes.iter().enumerate() {
        for (c, v) in volume(b).into_iter().enumerate() {
            put(r, c, v);
        }
    }
    for (r, l) in lamps.rows.iter().enumerate() {
        for (c, v) in l.iter().enumerate() {
            put(first + r, c, *v);
        }
    }
    for (i, mask) in lamps.masks.iter().enumerate() {
        let bytes = mask.to_le_bytes().map(f64::from);
        put(first + MOST + i / WIDTH, i % WIDTH, bytes);
    }
    for (i, v) in mirrors.rows.iter().flatten().enumerate() {
        put(mirrors_at + i / WIDTH, i % WIDTH, *v);
    }
    let grid_at = mirrors_at + mirrors.box_rows();
    for (i, v) in mirrors.named.iter().enumerate() {
        put(grid_at + i / WIDTH, i % WIDTH, *v);
    }
    let mut out = Image::new_uninit(
        Extent3d {
            width: WIDTH as u32,
            height: height as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    out.data = Some(
        texels
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    );
    out
}

/// `v` as a half float, rounded to the nearest; too small is 0, too large is
/// the largest.
pub(super) fn half(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = (bits >> 16) as u16 & 0x8000;
    let magnitude = v.abs();
    if magnitude < 6.103_515_6e-5 {
        // Subnormal: steps of 2^-24.
        return sign | (magnitude * 16_777_216.0).round() as u16;
    }
    let rounded = (bits & 0x7fff_ffff) + 0x1000;
    let out = (rounded >> 13).saturating_sub((127 - 15) << 10);
    sign | out.min(0x7bff) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats_round_to_the_nearest() {
        for (v, want) in [
            (0.0, 0),
            (1.0, 0x3c00),
            (-2.0, 0xc000),
            (0.5, 0x3800),
            (1.0 / 3.0, 0x3555),
            (4096.0, 0x7000 - 0x400),
            (1.0e9, 0x7bff),
        ] {
            assert_eq!(half(v), want, "{v}");
        }
        assert_eq!(half(1.0 / 16_777_216.0), 1);
    }

    fn barn() -> Lamp {
        Lamp {
            origin: [100.0, 200.0, 300.0],
            // Straight down.
            angles: [90.0, 0.0, 0.0],
            color: [2.0, 1.0, 0.5],
            shadow_channel: Some(2),
            range: 200.0,
            skirt: 0.0,
            beam: Beam::Barn {
                half: [10.0, 20.0],
                spread: 0.01,
                shear: [0.0, 0.0],
                skirt_near: 0.1,
                soft: [0.5, 0.5],
                shape: 0.0,
            },
        }
    }

    #[test]
    fn a_lamps_box_holds_its_beam() {
        let l = barn();
        let (min, max) = reach(&l, axes(l.angles));
        // Three times as wide 200 units on.
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
        assert!(
            near(min[2], 100.0) && near(max[2], 300.0),
            "{min:?} {max:?}"
        );
        assert!(near(max[1] - min[1], 60.0), "{min:?} {max:?}");
        assert!(near(max[0] - min[0], 120.0), "{min:?} {max:?}");
    }

    #[test]
    fn the_grid_names_the_lamps_that_reach_a_cell() {
        let mut other = barn();
        other.origin = [2000.0, 200.0, 300.0];
        let lamps = Lamps::new(&[barn(), other], 7);
        assert_eq!(lamps.cells.w, 7);
        let at = |p: [f32; 3]| {
            let c: [usize; 3] =
                std::array::from_fn(|i| ((p[i] - lamps.grid[i]) * lamps.grid.w) as usize);
            let n = lamps.cells;
            lamps.masks[c[0] + n.x as usize * (c[1] + n.y as usize * c[2])]
        };
        assert_eq!(at([100.0, 200.0, 150.0]), 1);
        assert_eq!(at([2000.0, 200.0, 150.0]), 2);
        assert_eq!(at([1000.0, 200.0, 150.0]), 0);
        assert!(lamps.reach([90.0, 190.0, 0.0], [110.0, 210.0, 120.0]));
        assert!(!lamps.reach([90.0, 190.0, 0.0], [110.0, 210.0, 90.0]));
    }

    #[test]
    fn odd_numbers_in_a_map_make_no_endless_grid() {
        let far = Lamp {
            range: 1e300,
            ..barn()
        };
        let lamps = Lamps::new(&[far, barn()], 0);
        assert_eq!(lamps.rows.len(), 2);
        assert!(lamps.masks.len() <= GRID_ROWS * WIDTH);
        assert!(lamps.reach([90.0, 190.0, 0.0], [110.0, 210.0, 90.0]));
        for (range, x) in [
            (f64::INFINITY, 0.0),
            (f64::NAN, 0.0),
            (0.0, 0.0),
            (-5.0, 0.0),
            (100.0, f64::NAN),
            (100.0, f64::INFINITY),
        ] {
            let mut odd = barn();
            odd.range = range;
            odd.origin[0] = x;
            let lamps = Lamps::new(&[odd], 0);
            assert!(lamps.is_empty(), "{range} {x}");
        }
    }

    #[test]
    fn a_barn_gives_its_brightness_100_units_on() {
        let l = barn();
        let row = row(&l, axes(l.angles));
        // As the shader does it, straight in front of the lamp.
        let wide = 1.0 + 0.01 * 100.0;
        let got = row[2][0] * row[7][3] / (wide * wide);
        assert!((got - 2.0).abs() < 1e-9, "{got}");
    }

    #[test]
    fn a_table_without_lamps_is_only_volumes() {
        let lamps = Lamps::new(&[], 0);
        assert!(lamps.is_empty() && lamps.cells == UVec4::ZERO);
        assert!(!lamps.reach([-1e6; 3], [1e6; 3]));
    }

    fn cube_box(origin: [f64; 3], half: f64, cube: u32) -> Mirror {
        Mirror {
            origin,
            yaw: 0.0,
            mins: [-half; 3],
            maxs: [half; 3],
            cube,
            level: 0,
        }
    }

    #[test]
    fn the_grid_names_boxes_in_the_order_they_count() {
        // A small one within a large one, and one far off.
        let boxes = [
            cube_box([0.0; 3], 100.0, 5),
            cube_box([0.0; 3], 1000.0, 6),
            cube_box([5000.0, 0.0, 0.0], 100.0, 7),
        ];
        let m = Mirrors::new(&boxes, &[]);
        let at = |p: [f32; 3]| {
            let c: [usize; 3] = std::array::from_fn(|i| ((p[i] - m.grid[i]) * m.grid.w) as usize);
            let n = m.cells.map(|n| n as usize);
            assert!((0..3).all(|i| c[i] < n[i]), "{c:?} {n:?}");
            m.named[c[0] + n[0] * (c[1] + n[1] * c[2])]
        };
        // A cell all inside the first needs no other.
        assert_eq!(at([0.0; 3])[..2], [1.0, 0.0]);
        assert_eq!(at([99.0, 0.0, 0.0])[..3], [1.0, 2.0, 0.0]);
        assert_eq!(at([600.0; 3])[..2], [2.0, 0.0]);
        assert_eq!(at([5000.0, 0.0, 0.0])[..2], [3.0, 0.0]);
        assert_eq!(at([3000.0, 0.0, 0.0]), [0.0; NAMED]);
        // The shader reads how many cells there are in ten bits each way.
        let wide = [
            cube_box([0.0; 3], 10.0, 0),
            cube_box([60_000.0, 0.0, 0.0], 10.0, 1),
        ];
        assert!(Mirrors::new(&wide, &[]).cells.iter().all(|n| *n < 1024));
        assert!(Mirrors::new(&[], &[]).is_empty());
    }

    #[test]
    fn a_box_and_the_grid_lie_where_the_shader_looks() {
        let boxes: Vec<_> = (0..20)
            .map(|i| cube_box([f64::from(i) * 300.0, 0.0, 0.0], 100.0, i))
            .collect();
        let mirrors = Mirrors::new(&boxes, &[]);
        let volumes = [ProbeVolume {
            handshake: 0,
            origin: [0.0; 3],
            yaw: 0.0,
            mins: [0.0; 3],
            maxs: [1.0; 3],
            size: [1; 3],
            atlas: [0; 3],
        }];
        let lamps = Lamps::new(&[barn()], 1);
        let row = mirrors_at(&volumes, &lamps);
        let image = image(&volumes, &lamps, &mirrors);
        let data = image.data.unwrap();
        let texel = |column: usize, row: usize| -> [u16; 4] {
            std::array::from_fn(|i| {
                let at = (row * WIDTH + column) * 8 + i * 2;
                u16::from_le_bytes([data[at], data[at + 1]])
            })
        };
        // Box 17 (named 18): the second row of boxes, the second in it.
        assert_eq!(texel(4 + 2, row + 1)[3], half(17.0));
        assert_eq!(texel(4, row + 1)[0], half(17.0 * 300.0));
        let first = row + mirrors.box_rows();
        assert_eq!(texel(0, first)[0], half(mirrors.named[0][0] as f32));
        let last = mirrors.named.len() - 1;
        let got = texel(last % WIDTH, first + last / WIDTH)[0];
        assert_eq!(got, half(mirrors.named[last][0] as f32));
        // Without lamps the boxes come right after the volumes.
        assert_eq!(mirrors_at(&volumes, &Lamps::default()), 1);
    }

    #[test]
    fn a_cubes_even_light_turns_with_its_box() {
        // Grey light, more of it from +X (the last of the first band, stored
        // negative as the game does) or from above.
        let light = |x: f32, up: f32| -> Vec<f32> {
            let one = [1.0, 0.0, up, -x, 0.0, 0.0, 0.0, 0.0, 0.0];
            [one, one, one].concat()
        };
        let mut b = cube_box([0.0; 3], 10.0, 0);
        let row = |b: &Mirror, l: &[f32]| mirror(b, l)[3];
        let near = |a: [f64; 4], b: [f64; 4]| {
            assert!((0..4).all(|i| (a[i] - b[i]).abs() < 1e-3), "{a:?} {b:?}");
        };
        near(row(&b, &light(0.0, 0.5)), [0.0, 0.0, 0.14, 0.282]);
        near(row(&b, &light(0.5, 0.0)), [0.14, 0.0, 0.0, 0.282]);
        b.yaw = 90.0;
        near(row(&b, &light(0.5, 0.0)), [0.0, 0.14, 0.0, 0.282]);
        // Never dark or less towards any normal; no light at all divides by a
        // little.
        let [_, _, z, w] = row(&b, &light(0.0, 9.0));
        assert!(z < w, "{z} {w}");
        assert_eq!(row(&b, &[0.0; 27]), [0.0, 0.0, 0.0, 0.01]);
        // One the texture has no numbers for mirrors nothing.
        b.cube = 1;
        assert_eq!(row(&b, &light(0.0, 0.5)), [0.0; 4]);
    }
}
