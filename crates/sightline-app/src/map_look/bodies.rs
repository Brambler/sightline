//! The shadows players and what they hold throw on the map (research §41.9).
//!
//! The map's own light is baked, so nothing that moves is in it. No shadow map
//! is drawn: a player is a handful of rounded rods (the game's hitboxes on
//! the model's bones), which are written into one small texture each frame,
//! and the map's shader works out how much of the sun and of the baked light
//! they keep from each pixel. So every view shows the same shadows and pays
//! only for the pixels near a player.

use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::image::Image;
use bevy::math::{IVec2, Vec2, Vec3};
use bevy::prelude::{
    Component, Entity, GlobalTransform, InheritedVisibility, Local, Query, Res, ResMut,
};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use super::SceneLight;
use super::table::half;

/// Texels a row has.
const WIDTH: usize = 64;
/// Cells the ground plan has each way.
const CELLS: usize = 64;
/// A cell's size, metres. The same number as in the shader.
const CELL: f32 = 2.0;
/// Bodies one cell can name.
pub const MOST_BODIES: usize = 32;
/// Rods a body's row holds.
pub const MOST_RODS: usize = (WIDTH - 2) / 2;
const HEIGHT: usize = CELLS + MOST_BODIES;
/// How far from a body its nearness still darkens the baked light, metres.
/// The same number as in the shader.
pub const REACH: f32 = 0.9;

/// A rounded rod: its ends' middles and its radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rod {
    pub ends: [Vec3; 2],
    pub radius: f32,
}

/// What of an entity throws a shadow on the map while it is shown: rods, each
/// in the space of the entity beside it (a bone, or the entity itself).
#[derive(Component, Clone, Debug, Default)]
pub struct Throws(pub Vec<(Entity, Rod)>);

/// The rods that fill in for a thing of any shape, from the corners of its
/// triangles: it is cut across its length into [`SLICES`] parts, and each is a
/// rod along it that covers as much as the part does.
pub fn rods_of(corners: &[Vec3]) -> Vec<Rod> {
    const SLICES: usize = 5;
    let min = corners.iter().copied().fold(Vec3::MAX, Vec3::min);
    let size = corners.iter().copied().fold(Vec3::MIN, Vec3::max) - min;
    if corners.is_empty() || !size.is_finite() || size.max_element() <= 0.0 {
        return Vec::new();
    }
    let long = size.max_position();
    let (up, side) = ((long + 1) % 3, (long + 2) % 3);
    let step = size[long] / SLICES as f32;
    let mut parts = [(Vec3::MAX, Vec3::MIN); SLICES];
    for c in corners {
        let slice = ((c[long] - min[long]) / step) as usize;
        let (low, high) = &mut parts[slice.min(SLICES - 1)];
        (*low, *high) = (low.min(*c), high.max(*c));
    }
    parts
        .into_iter()
        .filter(|(low, high)| low.cmple(*high).all())
        .map(|(low, high)| {
            let size = high - low;
            let radius = (size[up] * size[side]).sqrt() / 2.0;
            // Its round ends stay inside.
            let mid = (low + high) / 2.0;
            let mut half = Vec3::ZERO;
            half[long] = (size[long] / 2.0 - radius).max(0.0);
            Rod {
                ends: [mid - half, mid + half],
                radius,
            }
        })
        .filter(|r| r.radius > 0.0)
        .collect()
}

/// A body's rods and the ball around them, metres in renderer space.
struct Body {
    rods: Vec<Rod>,
    middle: Vec3,
    radius: f32,
}

impl Body {
    fn new(mut rods: Vec<Rod>) -> Option<Self> {
        rods.truncate(MOST_RODS);
        let sound = |r: &Rod| r.ends.iter().all(|e| e.is_finite()) && r.radius.is_finite();
        if rods.is_empty() || !rods.iter().all(sound) {
            return None;
        }
        let ends = || rods.iter().flat_map(|r| r.ends.map(|e| (e, r.radius)));
        let min = ends().fold(Vec3::MAX, |m, (e, r)| m.min(e - r));
        let max = ends().fold(Vec3::MIN, |m, (e, r)| m.max(e + r));
        let middle = (min + max) / 2.0;
        let radius = ends().fold(0.0, |m: f32, (e, r)| m.max(e.distance(middle) + r));
        Some(Self {
            rods,
            middle,
            radius,
        })
    }
}

/// The texture's bytes. First the ground plan, seen along the sun (`across`:
/// two directions square to it), whose cells name the bodies that a sun ray or
/// their nearness can matter to there. It repeats every [`CELLS`] cells, so it
/// has no edges; a body named from far away is only looked at in vain. Then a
/// row per body: where it is, how large, its rods about that place.
fn table(bodies: &[Body], across: [Vec3; 2]) -> Vec<u8> {
    let mut texels = vec![[0u16; 4]; WIDTH * HEIGHT];
    let mut put = |row: usize, column: usize, v: [f32; 4]| {
        texels[row * WIDTH + column] = v.map(half);
    };
    let bodies = &bodies[..bodies.len().min(MOST_BODIES)];
    let seen = |b: &Body| Vec2::from_array(across.map(|a| a.dot(b.middle)));
    let mut plan = vec![0u32; CELLS * WIDTH];
    for (i, b) in bodies.iter().enumerate() {
        let around = Vec2::splat(b.radius + REACH);
        let from = ((seen(b) - around) / CELL).floor().as_ivec2();
        let to = ((seen(b) + around) / CELL).floor().as_ivec2();
        let all = IVec2::splat(CELLS as i32);
        let to = to.min(from.saturating_add(all - 1));
        for y in from.y..=to.y {
            for x in from.x..=to.x {
                let at = IVec2::new(x, y).rem_euclid(all).as_uvec2();
                plan[at.y as usize * WIDTH + at.x as usize] |= 1 << i;
            }
        }
        // In two parts, as a half float is too coarse for a whole one.
        let row = CELLS + i;
        let coarse = b.middle.round();
        put(row, 0, coarse.extend(b.radius).to_array());
        let fine = b.middle - coarse;
        put(row, 1, fine.extend(b.rods.len() as f32).to_array());
        for (n, r) in b.rods.iter().enumerate() {
            let [from, to] = r.ends.map(|e| e - b.middle);
            put(row, 2 + 2 * n, from.extend(r.radius).to_array());
            put(row, 3 + 2 * n, to.extend(0.0).to_array());
        }
    }
    for (i, names) in plan.into_iter().enumerate().filter(|(_, n)| *n != 0) {
        put(i / WIDTH, i % WIDTH, names.to_le_bytes().map(f32::from));
    }
    texels
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

/// The texture, with nobody in it.
pub fn image() -> Image {
    let mut out = Image::new_uninit(
        Extent3d {
            width: WIDTH as u32,
            height: HEIGHT as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    out.data = Some(table(&[], [Vec3::X, Vec3::Z]));
    out
}

/// Writes where everything that throws a shadow is now. The texture stays the
/// same one on the GPU, so no material has to be made again.
pub fn write(
    light: Res<SceneLight>,
    thrown: Query<(Entity, &Throws, &InheritedVisibility)>,
    places: Query<&GlobalTransform>,
    mut images: ResMut<Assets<Image>>,
    mut last: Local<(Option<Handle<Image>>, Vec<u8>)>,
) {
    let Some((texture, across)) = light.bodies() else {
        *last = Default::default();
        return;
    };
    let mut shown: Vec<_> = thrown.iter().filter(|(.., v)| v.get()).collect();
    // The same order every frame, so a still scene is still.
    shown.sort_unstable_by_key(|(e, ..)| *e);
    let bodies: Vec<Body> = shown
        .into_iter()
        .filter_map(|(_, throws, _)| {
            let rod = |(space, rod): &(Entity, Rod)| {
                let at = places.get(*space).ok()?.affine();
                Some(Rod {
                    ends: rod.ends.map(|e| at.transform_point3(e)),
                    radius: rod.radius * at.matrix3.x_axis.length(),
                })
            };
            Body::new(throws.0.iter().filter_map(rod).collect())
        })
        .collect();
    let now = table(&bodies, across);
    if last.0.as_ref() == Some(texture) && last.1 == now {
        return;
    }
    if let Some(mut image) = images.get_mut(texture) {
        image.data = Some(now.clone());
        *last = (Some(texture.clone()), now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::{App, Transform, Update};

    fn rod(a: [f32; 3], b: [f32; 3], radius: f32) -> Rod {
        Rod {
            ends: [Vec3::from_array(a), Vec3::from_array(b)],
            radius,
        }
    }

    /// Texel `column` of `row`, as numbers a half float holds exactly.
    fn texel(bytes: &[u8], column: usize, row: usize) -> [f32; 4] {
        let at = (row * WIDTH + column) * 8;
        std::array::from_fn(|i| {
            let v = u16::from_le_bytes([bytes[at + 2 * i], bytes[at + 2 * i + 1]]);
            if v & 0x7fff == 0 {
                return 0.0;
            }
            f32::from_bits(
                (u32::from(v & 0x8000) << 16) | ((u32::from(v & 0x7fff) + 0x1c000) << 13),
            )
        })
    }

    /// The bodies the ground plan names at `p`, as the shader looks there.
    fn named(bytes: &[u8], across: [Vec3; 2], p: Vec3) -> u32 {
        let at = across.map(|a| ((a.dot(p) / CELL).floor() as i32).rem_euclid(CELLS as i32));
        let names = texel(bytes, at[0] as usize, at[1] as usize);
        u32::from_le_bytes(names.map(|n| n as u8))
    }

    #[test]
    fn the_plan_names_who_can_matter_at_a_place() {
        // The sun straight above, players at the corners of a large map.
        let across = [Vec3::X, Vec3::Z];
        let bodies: Vec<Body> = [[-200.0, 3.0, 90.0], [0.0, 0.0, 0.0], [210.25, -4.0, -80.0]]
            .into_iter()
            .map(|at| {
                let [a, b] = [0.0, 1.5].map(|y| (Vec3::from_array(at) + Vec3::Y * y).to_array());
                Body::new(vec![rod(a, b, 0.25), rod(b, b, 0.5)]).unwrap()
            })
            .collect();
        let bytes = table(&bodies, across);
        assert_eq!(bytes.len(), WIDTH * HEIGHT * 8);
        for (i, b) in bodies.iter().enumerate() {
            // Anywhere a sun ray through it or its nearness reaches.
            let edge = b.radius + REACH - 0.01;
            for (x, z) in [(0.0, 0.0), (edge, 0.0), (0.0, -edge), (-edge, edge)] {
                let p = b.middle + Vec3::new(x, -30.0, z);
                assert_eq!(named(&bytes, across, p) >> i & 1, 1, "{i} at {p}");
            }
            let row = CELLS + i;
            let [a, more] = [0, 1].map(|c| texel(&bytes, c, row));
            let middle = Vec3::from_slice(&a) + Vec3::from_slice(&more);
            assert!(middle.distance(b.middle) < 1e-3 && more[3] == 2.0);
            let from = texel(&bytes, 2, row);
            let foot = Vec3::from_slice(&from) + middle;
            assert!(foot.distance(b.rods[0].ends[0]) < 2e-3 && from[3] == 0.25);
        }
        assert_eq!(named(&bytes, across, Vec3::new(100.0, 0.0, 40.0)), 0);
        // The plan repeats: a body is named again every 128 m, no nearer.
        assert_eq!(named(&bytes, across, Vec3::new(128.0, 0.0, 0.0)), 0b010);
        assert_eq!(named(&bytes, across, Vec3::new(64.0, 0.0, 0.0)), 0);
        // Nobody: nothing to look at.
        assert!(table(&[], across).iter().all(|b| *b == 0));
    }

    #[test]
    fn the_shader_has_the_same_numbers() {
        let shader = include_str!("map_look.wesl");
        for line in [
            format!("const REACH: f32 = {REACH:?};"),
            format!("const CELL: f32 = {CELL:?};"),
            format!("const CELLS: u32 = {CELLS}u;"),
        ] {
            assert!(shader.contains(&line), "{line}");
        }
        // The shader finds a cell by its last bits.
        assert!(CELLS.is_power_of_two());
    }

    /// Worked out before them it slows every pixel down (research §41.10).
    #[test]
    fn the_shader_works_the_suns_part_out_after_the_lamps() {
        let shader = include_str!("map_look.wesl");
        let at = |line: &str| {
            let found: Vec<_> = shader.match_indices(line).map(|(i, _)| i).collect();
            assert_eq!(found.len(), 1, "{line}");
            found[0]
        };
        let sun = at("var sun = saturate(");
        assert!(at("light += lamps_light(") < sun && sun < at("= past_bodies("));
    }

    #[test]
    fn no_more_bodies_and_rods_than_fit() {
        let many = |n| vec![rod([0.0; 3], [1.0; 3], 0.5); n];
        assert_eq!(Body::new(many(99)).unwrap().rods.len(), MOST_RODS);
        let bodies: Vec<Body> = (0..40).filter_map(|_| Body::new(many(1))).collect();
        let bytes = table(&bodies, [Vec3::X, Vec3::Z]);
        assert_eq!(named(&bytes, [Vec3::X, Vec3::Z], Vec3::ZERO), u32::MAX);
        assert!(Body::new(Vec::new()).is_none());
        assert!(Body::new(vec![rod([f32::NAN; 3], [0.0; 3], 1.0)]).is_none());
    }

    #[test]
    fn a_thing_is_filled_with_rods_along_it() {
        // A gun: a thin barrel, and a deep magazine in its middle fifth.
        let mut corners: Vec<Vec3> = (0..=100)
            .flat_map(|i| [0.0, 0.02].map(|y| Vec3::new(i as f32 / 100.0, y, y)))
            .collect();
        corners.push(Vec3::new(0.5, -0.3, 0.0));
        let rods = rods_of(&corners);
        assert_eq!(rods.len(), 5);
        for (i, r) in rods.iter().enumerate() {
            let deep: f32 = if i == 2 { 0.32 } else { 0.02 };
            assert!((r.radius - (deep * 0.02).sqrt() / 2.0).abs() < 1e-5, "{i}");
            // One after the other, none past the gun's ends.
            let [from, to] = r.ends.map(|e| e.x);
            assert!(from - r.radius >= i as f32 * 0.2 - 1e-4);
            assert!(to + r.radius <= (i + 1) as f32 * 0.2 + 1e-4);
        }
        assert!(rods_of(&[]).is_empty());
        assert!(rods_of(&[Vec3::ONE; 5]).is_empty());
    }

    #[test]
    fn who_is_shown_throws_a_shadow_from_where_they_are() {
        let light = SceneLight::for_tests();
        let texture = light.bodies().unwrap().0.clone();
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .insert_resource(light)
            .add_systems(Update, write);
        let mut images = app.world_mut().resource_mut::<Assets<Image>>();
        images.insert(texture.id(), image()).unwrap();
        let bone = |app: &mut App, x: f32| {
            let at = Transform::from_xyz(x, 0.0, 0.0).with_scale(Vec3::splat(2.0));
            app.world_mut().spawn(GlobalTransform::from(at)).id()
        };
        let (hand, gone) = (bone(&mut app, 8.0), bone(&mut app, 0.0));
        app.world_mut().despawn(gone);
        let r = rod([0.0; 3], [0.0, 1.0, 0.0], 0.25);
        let shown = |app: &mut App, on, on_bones: &[Entity]| {
            let throws = Throws(on_bones.iter().map(|b| (*b, r)).collect());
            let seen = if on {
                InheritedVisibility::VISIBLE
            } else {
                InheritedVisibility::HIDDEN
            };
            app.world_mut().spawn((throws, seen));
        };
        shown(&mut app, false, &[hand]);
        // Its other bone went with the model.
        shown(&mut app, true, &[gone, hand]);
        app.update();
        let taken = |app: &mut App| {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            images.get_mut(&texture).unwrap().data.take()
        };
        let bytes = taken(&mut app).unwrap();
        let row = CELLS;
        assert_eq!(texel(&bytes, 1, row)[3], 1.0);
        assert_eq!(texel(&bytes, 0, row + 1), [0.0; 4], "the hidden one");
        // Twice as large, as its bone says.
        assert_eq!(texel(&bytes, 2, row), [0.0, -1.0, 0.0, 0.5]);
        // Nothing moved, nothing is written.
        app.update();
        assert_eq!(taken(&mut app), None);
    }
}
