//! How a map is lit and shown in the game: the sun, light probe volumes,
//! lightmaps, sky, fog, exposure, tone curve and colour lookup table.
//!
//! Read as ValveResourceFormat reads them at
//! [`b995fe6`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e),
//! research §41:
//!
//! - `maps/{map}/world.vwrld` names the lightmaps
//!   (`m_worldLightingInfo.m_lightMaps`) and the entity lumps
//!   (`m_entityLumps`), each a `.vents` whose `m_entityKeyValues[]` hold the
//!   entities' key values and whose `m_childLumps` name more lumps.
//! - `light_environment` is the sun: `angles`, `color` (sRGB 0-255) times
//!   `brightness` and `brightnessscale`, and `bakedshadowindex`, the channel
//!   of the baked shadow textures that holds its shadow.
//! - `env_combined_light_probe_volume` and `env_light_probe_volume`: a box
//!   (`box_mins`, `box_maxs`) at `origin`, `angles`, with
//!   `light_probe_size_x/y/z` probes at `light_probe_atlas_x/y/z` of the
//!   `light_probe_volume_atlas` texture; `handshake` is what world nodes name.
//!   The same box mirrors cube `array_index` of `cubemaptexture`, as
//!   `env_cubemap_box` does without probes; `indoor_outdoor_level` says which
//!   box counts where they overlap.
//! - `env_sky`: the sky's material, tint, brightness and turn;
//!   `env_gradient_fog`: distance and height fog. One that is
//!   `StartDisabled` isn't shown.
//! - `skybox_reference`: the map shown behind this one
//!   (`targetmapname`), a package of its own. Of that map only its `env_sky`
//!   is read, which the game shows instead of this map's own.
//! - `post_processing_volume` with `master`: exposure bounds, and a `.vpost`
//!   with the tone curve and a colour lookup table.

use std::collections::BTreeSet;
use std::path::Path;

use crate::Error;
use crate::kv3::{self, Value};
use crate::mesh_names::Library;
use crate::resource::Resource;
use crate::world::{self, SceneObject, Shade};

/// Everything read; what a map doesn't have is `None` or empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Environment {
    pub lightmaps: Option<Lightmaps>,
    pub sun: Option<Sun>,
    /// Lamps whose direct light isn't in the lightmaps.
    pub lamps: Vec<Lamp>,
    pub probes: Vec<ProbeVolume>,
    /// The volumes' shared irradiance and baked shadow textures.
    pub probe_atlas: Option<String>,
    pub probe_shadows: Option<String>,
    /// The boxes whose surfaces mirror one cube of `cube_maps`, the one that
    /// counts where several overlap first.
    pub mirrors: Vec<Mirror>,
    pub cube_maps: Option<String>,
    pub sky: Option<Sky>,
    /// The map shown behind this one, as the path of its package without
    /// `.vpk` (`maps/prefabs/a/a_skybox`).
    pub sky_map: Option<String>,
    pub fog: Option<GradientFog>,
    pub exposure: Exposure,
    /// The master volume's `.vpost`.
    pub post_processing: Option<String>,
    /// The height of the highest place a player starts a round.
    pub highest_start: Option<f64>,
    /// Models placed by entities (props, doors): their tint, with no volume
    /// named, so the one they stand in lights them.
    pub props: Vec<SceneObject>,
    /// Those of them that aren't there when a match starts. The game keeps
    /// the pieces of every mode in the one map (`StartDisabled`).
    pub off: Vec<OffPiece>,
}

/// A model that is off until the game turns it on.
#[derive(Debug, Clone, PartialEq)]
pub struct OffPiece {
    pub model: String,
    /// Source units.
    pub origin: [f32; 3],
    /// The map's own script turns it on in Wingman (research §41.12).
    pub in_wingman: bool,
}

/// The lightmap textures, by resource path.
#[derive(Debug, Clone, PartialEq)]
pub struct Lightmaps {
    /// Bounced and sky light (linear, HDR), with every static light in it.
    pub irradiance: String,
    /// How much of each baked light is blocked, one light per channel.
    pub shadows: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sun {
    /// Degrees; it shines along this direction.
    pub angles: [f64; 3],
    /// Linear, times its brightness.
    pub color: [f64; 3],
    /// The channel of the baked shadow textures it is in, if any.
    pub shadow_channel: Option<u8>,
    /// How wide it is in the sky, degrees (`angulardiameter`): what makes a
    /// shadow's edge softer the further away what throws it is.
    pub width: f64,
}

/// A lamp the game lights with as it draws (`directlight` 2 or 3); the
/// others are in the lightmaps and probes already.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    pub origin: [f64; 3],
    /// Degrees; it shines along this direction.
    pub angles: [f64; 3],
    /// Linear light 100 units in front of the lamp.
    pub color: [f64; 3],
    /// The channel of the baked shadow textures it is in, if any.
    pub shadow_channel: Option<u8>,
    /// Units it reaches.
    pub range: f64,
    /// The last part of its range, 0 to 1, over which it fades out.
    pub skirt: f64,
    pub beam: Beam,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Beam {
    /// `light_barn`: through a rectangle, spreading and slanted.
    Barn {
        /// Half the rectangle's width and height.
        half: [f64; 2],
        /// How much wider it is one unit on, as a share of the rectangle.
        spread: f64,
        /// How far it has moved sideways and up at the end of its range.
        shear: [f64; 2],
        /// The first part of its range, 0 to 1, over which it fades in.
        skirt_near: f64,
        /// How much of the rectangle its soft edges take, 0 to 1.
        soft: [f64; 2],
        /// 0 for a rectangle, 1 for an ellipse.
        shape: f64,
    },
    /// `light_omni2` and `light_rect`: a cone from a point, or from a line.
    Cone {
        /// Degrees from its middle: full light, and none.
        inner: f64,
        outer: f64,
        /// Half the line's length, along the lamp's left.
        half_length: f64,
    },
}

/// A box of light probes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProbeVolume {
    pub handshake: i64,
    pub origin: [f64; 3],
    /// Degrees; volumes only ever turn about the vertical.
    pub yaw: f64,
    pub mins: [f64; 3],
    pub maxs: [f64; 3],
    /// Probes along each axis.
    pub size: [u32; 3],
    /// The first probe's place in the atlas.
    pub atlas: [u32; 3],
}

/// The box around the corners of `(min, max)` where `to` puts them.
fn bounds(
    (min, max): ([f64; 3], [f64; 3]),
    to: impl Fn([f64; 3]) -> [f64; 3],
) -> ([f64; 3], [f64; 3]) {
    let corners = (0..8).map(|c| to(std::array::from_fn(|i| [min, max][c >> i & 1][i])));
    corners.fold(([f64::MAX; 3], [f64::MIN; 3]), |(a, b), p| {
        (
            std::array::from_fn(|i| a[i].min(p[i])),
            std::array::from_fn(|i| b[i].max(p[i])),
        )
    })
}

/// A box in which surfaces mirror one cube of the map's cube maps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mirror {
    pub origin: [f64; 3],
    /// Degrees about the vertical.
    pub yaw: f64,
    pub mins: [f64; 3],
    pub maxs: [f64; 3],
    /// Its cube in the array.
    pub cube: u32,
    /// `indoor_outdoor_level`: the higher one counts where boxes overlap, and
    /// of two alike the smaller box.
    pub level: i64,
}

impl Mirror {
    fn size(&self) -> f64 {
        (0..3).map(|i| self.maxs[i] - self.mins[i]).product()
    }

    /// The box around it, square to the map.
    pub fn around(&self) -> ([f64; 3], [f64; 3]) {
        let (sin, cos) = self.yaw.to_radians().sin_cos();
        bounds((self.mins, self.maxs), |[x, y, z]| {
            let turned = [x * cos - y * sin, x * sin + y * cos, z];
            std::array::from_fn(|i| turned[i] + self.origin[i])
        })
    }

    /// Whether it may hold a part of the box `(min, max)`, and whether it holds
    /// all of it.
    pub fn holds(&self, b: ([f64; 3], [f64; 3])) -> (bool, bool) {
        let (sin, cos) = self.yaw.to_radians().sin_cos();
        let (min, max) = bounds(b, |p| {
            let [x, y, z]: [f64; 3] = std::array::from_fn(|i| p[i] - self.origin[i]);
            [x * cos + y * sin, y * cos - x * sin, z]
        });
        (
            (0..3).all(|i| min[i] <= self.maxs[i] && max[i] >= self.mins[i]),
            (0..3).all(|i| min[i] >= self.mins[i] && max[i] <= self.maxs[i]),
        )
    }
}

impl ProbeVolume {
    /// `p` (Source units) in the volume: 0 to 1 along each axis inside it.
    pub fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let (sin, cos) = self.yaw.to_radians().sin_cos();
        let d: [f64; 3] = std::array::from_fn(|i| p[i] - self.origin[i]);
        let q = [d[0] * cos + d[1] * sin, d[1] * cos - d[0] * sin, d[2]];
        std::array::from_fn(|i| (q[i] - self.mins[i]) / (self.maxs[i] - self.mins[i]))
    }

    /// How far `p` is outside the box, Source units (0 inside).
    pub fn outside(&self, p: [f64; 3]) -> f64 {
        let l = self.local(p);
        (0..3)
            .map(|i| (l[i] - l[i].clamp(0.0, 1.0)) * (self.maxs[i] - self.mins[i]))
            .map(|d| d * d)
            .sum::<f64>()
            .sqrt()
    }

    /// Units between neighbouring probes, the smaller the finer.
    pub fn spacing(&self) -> f64 {
        (0..3)
            .map(|i| (self.maxs[i] - self.mins[i]) / f64::from(self.size[i]))
            .fold(0.0, f64::max)
    }
}

/// The volume that lights something standing at `p`: the finest that holds
/// it, else the nearest within `reach` units.
pub fn volume_at(volumes: &[ProbeVolume], p: [f64; 3], reach: f64) -> Option<usize> {
    let key = |v: &ProbeVolume| (v.outside(p), v.spacing());
    volumes
        .iter()
        .enumerate()
        .map(|(i, v)| (i, key(v)))
        .filter(|(_, (out, _))| *out <= reach)
        .min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
        .map(|(i, _)| i)
}

/// The volume that lights a piece whose box has these corners and middle
/// (`points`): the finest that holds two thirds of them, else the one that
/// holds most. `None` when none holds any.
pub fn volume_around(volumes: &[ProbeVolume], points: &[[f64; 3]]) -> Option<usize> {
    let held = |v: &ProbeVolume| points.iter().filter(|p| v.outside(**p) == 0.0).count();
    let enough = (points.len() * 2).div_ceil(3);
    volumes
        .iter()
        .enumerate()
        .map(|(i, v)| (i, held(v).min(enough), v.spacing()))
        .filter(|(_, held, _)| *held > 0)
        .min_by(|a, b| b.1.cmp(&a.1).then(a.2.total_cmp(&b.2)))
        .map(|(i, _, _)| i)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sky {
    /// The `sky.vfx` material.
    pub material: String,
    /// Linear, times the entity's brightness.
    pub tint: [f64; 3],
    /// Degrees.
    pub angles: [f64; 3],
}

/// `env_gradient_fog`. Its amount is the distance term times the height term
/// times `opacity`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientFog {
    /// Linear, times its strength.
    pub color: [f64; 3],
    pub opacity: f64,
    pub start: f64,
    pub end: f64,
    pub exponent: f64,
    /// Full at the first height, none at the second; `None` for the same
    /// amount at every height.
    pub heights: Option<[f64; 2]>,
    pub height_exponent: f64,
}

/// The bounds auto exposure works in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exposure {
    pub min: f64,
    pub max: f64,
    /// Stops added after the bounds.
    pub compensation: f64,
}

impl Default for Exposure {
    /// VRF's `ExposureSettings()`.
    fn default() -> Self {
        Self {
            min: 0.25,
            max: 8.0,
            compensation: 0.0,
        }
    }
}

impl Exposure {
    /// The exposure for a scene whose brightness asks for `wanted`, as VRF
    /// bounds it. Maps have ranges the wrong way round (de_nuke's is 1.0 to
    /// 0.85): below the minimum gives the minimum, anything else at most the
    /// maximum.
    pub fn bound(&self, wanted: f64) -> f64 {
        let b = if wanted < self.min {
            self.min
        } else {
            wanted.min(self.max)
        };
        b * self.compensation.exp2()
    }
}

/// A `.vpost`'s tone curve and colour lookup table.
#[derive(Debug, Clone, PartialEq)]
pub struct PostProcessing {
    pub tone: ToneCurve,
    /// Side length and RGBA8 texels of the lookup table, red fastest.
    pub lut: Option<(u32, Vec<u8>)>,
}

/// Source 2's filmic curve ("Uncharted 2" shape), `m_toneMapParams`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneCurve {
    /// Stops.
    pub exposure_bias: f64,
    pub shoulder: f64,
    pub linear_strength: f64,
    pub linear_angle: f64,
    pub toe_strength: f64,
    pub toe_num: f64,
    pub toe_denom: f64,
    /// Linear.
    pub white: f64,
}

impl Default for ToneCurve {
    /// VRF's `TonemapSettings()`.
    fn default() -> Self {
        Self {
            exposure_bias: 0.0,
            shoulder: 0.15,
            linear_strength: 0.5,
            linear_angle: 0.1,
            toe_strength: 0.2,
            toe_num: 0.02,
            toe_denom: 0.3,
            white: 16.0,
        }
    }
}

impl ToneCurve {
    fn raw(&self, x: f64) -> f64 {
        let (a, b, c) = (self.shoulder, self.linear_strength, self.linear_angle);
        let d = self.toe_strength;
        (x * (a * x + c * b) + d * self.toe_num) / (x * (a * x + b) + d * self.toe_denom)
            - self.toe_num / self.toe_denom
    }

    /// Linear scene light to linear display light, 0 to 1.
    pub fn apply(&self, x: f64) -> f64 {
        let x = (x * self.exposure_bias.exp2() * 2.8).clamp(0.0, self.white);
        self.raw(x) / self.at_white()
    }

    /// The curve at the white point, which shows as white.
    pub fn at_white(&self) -> f64 {
        self.raw(self.white)
    }
}

/// An sRGB 0-1 channel to linear light.
pub fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

impl Environment {
    /// Reads map `map`'s. A file that can't be read leaves its part out and
    /// is added to `errors` with the reason.
    pub fn read(
        lib: &Library,
        map: &str,
        errors: &mut Vec<(String, String)>,
    ) -> Result<Self, Error> {
        let mut out = Self::default();
        let path = format!("maps/{map}");
        if let Some(world) = each_entity(lib, &path, errors, |e| out.take(e))? {
            out.lightmaps = lightmaps(&world);
        }
        out.mirrors
            .sort_by(|a, b| b.level.cmp(&a.level).then(a.size().total_cmp(&b.size())));
        Ok(out)
    }

    /// The sky that is on in the map behind this one counts before this map's
    /// own. That map's package is in `game`, CS2's `csgo` folder.
    pub fn read_sky_map(&mut self, game: &Path, errors: &mut Vec<(String, String)>) {
        let Some(map) = self.sky_map.clone() else {
            return;
        };
        let mut behind = Self::default();
        let read = Library::open(&[&game.join(format!("{map}.vpk"))])
            .and_then(|lib| each_entity(&lib, &map, errors, |e| behind.take_sky(e)));
        if let Err(e) = read {
            errors.push((map, e.to_string()));
        }
        self.show_sky_of(behind);
    }

    fn show_sky_of(&mut self, behind: Self) {
        self.sky = behind.sky.or(self.sky.take());
    }

    fn take_sky(&mut self, e: &Entity) {
        if e.text("classname") == Some("env_sky") && self.sky.is_none() && !e.disabled() {
            self.sky = sky(e);
        }
    }

    fn take(&mut self, e: &Entity) {
        if let Some((mirror, cubes)) = mirror(e) {
            self.mirrors.push(mirror);
            self.cube_maps.get_or_insert(cubes);
        }
        match e.text("classname").unwrap_or_default() {
            "light_environment" if self.sun.is_none() => self.sun = sun(e),
            "light_barn" | "light_omni2" | "light_rect" => self.lamps.extend(lamp(e)),
            "env_combined_light_probe_volume" | "env_light_probe_volume" => {
                if let Some(v) = probe_volume(e) {
                    self.probes.push(v);
                    for (to, key) in [
                        (&mut self.probe_atlas, "lightprobetexture"),
                        (&mut self.probe_shadows, "lightprobetexture_dlshd"),
                    ] {
                        if to.is_none() {
                            *to = e.text(key).filter(|t| !t.is_empty()).map(str::to_string);
                        }
                    }
                }
            }
            "env_sky" => self.take_sky(e),
            "skybox_reference" if self.sky_map.is_none() => self.sky_map = map_behind(e),
            "env_gradient_fog" if self.fog.is_none() && !e.disabled() => self.fog = fog(e),
            "post_processing_volume" if e.flag("master") && !e.disabled() => {
                self.exposure = exposure(e);
                self.post_processing = e
                    .text("postprocessing")
                    .filter(|t| !t.is_empty())
                    .map(str::to_string);
            }
            "info_player_terrorist" | "info_player_counterterrorist" => {
                let height = e.vector("origin").map(|o| o[2]).filter(|z| z.is_finite());
                let highest = self.highest_start.into_iter().chain(height);
                self.highest_start = highest.reduce(f64::max);
            }
            _ => {
                let model = e.text("model").unwrap_or_default();
                if let Some(origin) = e.vector("origin").filter(|_| model.ends_with(".vmdl")) {
                    if e.flag("StartDisabled") {
                        // Vertigo's end in `.a` or `.b`, a site each, and
                        // nothing here knows which was played: both stay off.
                        let name = e.text("targetname").unwrap_or_default();
                        let name = name.strip_prefix("[PR#]").unwrap_or(name);
                        self.off.push(OffPiece {
                            model: model.to_string(),
                            origin: origin.map(|v| v as f32),
                            in_wingman: ["props.2v2", "brush.blocker"].contains(&name),
                        });
                    }
                    self.props.push(SceneObject {
                        model: model.to_string(),
                        origin: origin.map(|v| v as f32),
                        shade: Shade {
                            tint: e
                                .vector("rendercolor")
                                .map_or([1.0; 3], |c| c.map(|v| (v / 255.0) as f32)),
                            probe: 0,
                        },
                    });
                }
            }
        }
    }
}

/// Shows `take` every entity of the map at `path` (`maps/{map}`) and gives back
/// its world, `None` without one. A lump that can't be read is left out, with
/// the reason in `errors`.
fn each_entity(
    lib: &Library,
    path: &str,
    errors: &mut Vec<(String, String)>,
    mut take: impl FnMut(&Entity),
) -> Result<Option<Value>, Error> {
    let Some(file) = lib.read(&format!("{path}/world.vwrld"))? else {
        return Ok(None);
    };
    let data = world::data(&file, "world")?;
    let mut todo: Vec<String> = strings(&data, "m_entityLumps");
    let mut seen = BTreeSet::new();
    while let Some(path) = todo.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let lump = match lib.read(&path) {
            Ok(Some(f)) => world::data(&f, "entity lump"),
            Ok(None) => continue,
            Err(e) => Err(e),
        };
        match lump {
            Ok(lump) => {
                todo.extend(strings(&lump, "m_childLumps"));
                entities(&lump).iter().for_each(&mut take);
            }
            Err(e) => errors.push((path, e.to_string())),
        }
    }
    Ok(Some(data))
}

/// The strings (or resource names) in array `key`.
fn strings(v: &Value, key: &str) -> Vec<String> {
    v.items(key)
        .iter()
        .filter_map(|s| s.as_str().map(str::to_string))
        .collect()
}

/// The lightmap textures a world names, when it has the kind Sightline reads
/// (the irradiance lightmaps of lightmap version 8, which every CS2 map has).
fn lightmaps(world: &Value) -> Option<Lightmaps> {
    let info = world.get("m_worldLightingInfo")?;
    if !info.get("m_bHasLightmaps")?.as_bool()? {
        return None;
    }
    let maps = strings(info, "m_lightMaps");
    let named = |name: &str| {
        maps.iter()
            .find(|p| p.rsplit('/').next() == Some(name))
            .cloned()
    };
    Some(Lightmaps {
        irradiance: named("irradiance.vtex")?,
        shadows: named("direct_light_shadows.vtex"),
    })
}

/// One entity's key values. Names are matched without case, as the engine
/// hashes them in lower case.
struct Entity<'a>(Vec<&'a [(String, Value)]>);

/// The entities of a lump.
fn entities(lump: &Value) -> Vec<Entity<'_>> {
    lump.items("m_entityKeyValues")
        .iter()
        .filter_map(|e| {
            let kv = e.get("keyValues3Data")?;
            let part = |k: &str| kv.get(k).and_then(Value::as_object);
            Some(Entity(
                [part("values"), part("attributes")]
                    .into_iter()
                    .flatten()
                    .collect(),
            ))
        })
        .collect()
}

impl Entity<'_> {
    fn get(&self, key: &str) -> Option<&Value> {
        self.0
            .iter()
            .flat_map(|p| p.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }

    /// A number, also one stored as text.
    fn number(&self, key: &str) -> Option<f64> {
        let v = self.get(key)?;
        v.as_f64()
            .or_else(|| v.as_bool().map(|b| f64::from(u8::from(b))))
            .or_else(|| v.as_str()?.trim().parse().ok())
            .filter(|n| n.is_finite())
    }

    fn flag(&self, key: &str) -> bool {
        match self.get(key).and_then(Value::as_str) {
            Some("true") => true,
            _ => self.number(key).is_some_and(|n| n != 0.0),
        }
    }

    /// Off until something in the game turns it on, which nothing here does.
    fn disabled(&self) -> bool {
        self.flag("StartDisabled") || (self.get("enabled").is_some() && !self.flag("enabled"))
    }

    /// Three numbers, as an array or as text.
    fn vector(&self, key: &str) -> Option<[f64; 3]> {
        let v = self.get(key)?;
        let n: Vec<f64> = match v.as_str() {
            Some(s) => s
                .split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect(),
            None => v.as_array()?.iter().filter_map(Value::as_f64).collect(),
        };
        let out = [*n.first()?, *n.get(1)?, *n.get(2)?];
        out.iter().all(|c| c.is_finite()).then_some(out)
    }

    /// An sRGB 0-255 colour as linear light.
    fn color(&self, key: &str) -> Option<[f64; 3]> {
        Some(self.vector(key)?.map(|c| srgb_to_linear(c / 255.0)))
    }
}

fn scaled(c: [f64; 3], by: f64) -> [f64; 3] {
    c.map(|c| c * by)
}

fn sun(e: &Entity) -> Option<Sun> {
    let brightness = e.number("brightness").unwrap_or(1.0);
    let scale = e.number("brightnessscale").unwrap_or(1.0);
    Some(Sun {
        angles: e.vector("angles")?,
        color: scaled(e.color("color")?, brightness * scale),
        shadow_channel: e
            .number("bakedshadowindex")
            .filter(|n| (0.0..4.0).contains(n))
            .map(|n| n as u8),
        width: e.number("angulardiameter").unwrap_or(0.0).clamp(0.0, 90.0),
    })
}

/// A lamp's numbers as VRF's `SceneLight.FromEntityProperties` reads them;
/// `None` for one that is off or baked. Cookies (patterns) are left out.
fn lamp(e: &Entity) -> Option<Lamp> {
    let n = |k: &str, d: f64| e.number(k).unwrap_or(d);
    let stationary = match n("directlight", 2.0) as i64 {
        2 => false,
        3 => true,
        _ => return None,
    };
    if e.disabled() {
        return None;
    }
    let size = e.vector("size_params").unwrap_or_default();
    let pair = |k: &str| -> [f64; 2] {
        let v = e.get(k).and_then(Value::as_array).unwrap_or_default();
        let at = |i: usize| v.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        [at(0), at(1)].map(|c| if c.is_finite() { c } else { 0.0 })
    };
    let beam = match e.text("classname")? {
        "light_barn" => {
            if size[0] <= 0.0 || size[1] <= 0.0 {
                return None;
            }
            Beam::Barn {
                half: [size[0], size[1]],
                spread: size[2].max(0.0),
                shear: pair("shear"),
                skirt_near: n("skirt_near", 0.05).clamp(0.0, 1.0),
                soft: ["soft_x", "soft_y"].map(|k| n(k, 0.25).clamp(0.0, 1.0)),
                shape: n("shape", 0.0).clamp(0.0, 1.0),
            }
        }
        // Lights the half in front of it, from its middle.
        "light_rect" => Beam::Cone {
            inner: 0.0,
            outer: 90.0,
            half_length: 0.0,
        },
        _ => Beam::Cone {
            inner: n("inner_angle", 0.0),
            outer: n("outer_angle", 180.0),
            half_length: match n("shape", 0.0) as i64 {
                1 | 2 => size[1].max(0.0),
                _ => 0.0,
            },
        },
    };
    let power = n("brightness", 0.0).exp2() * n("brightnessscale", 1.0);
    let lamp = Lamp {
        origin: e.vector("origin")?,
        angles: e.vector("angles").unwrap_or_default(),
        color: scaled(e.color("color").unwrap_or([1.0; 3]), power),
        shadow_channel: e
            .number("bakedshadowindex")
            .filter(|i| stationary && (0.0..4.0).contains(i))
            .map(|i| i as u8),
        range: n("range", 512.0),
        skirt: n("skirt", 0.1).clamp(0.0, 1.0),
        beam,
    };
    (lamp.range > 0.0 && power.is_finite() && power > 0.0).then_some(lamp)
}

/// A box with a cube map, and the array it is in: `cubemaptexture`,
/// `array_index` (`SceneLightingVolume.cs` in VRF).
fn mirror(e: &Entity) -> Option<(Mirror, String)> {
    let boxed = ["env_combined_light_probe_volume", "env_cubemap_box"];
    if !boxed.contains(&e.text("classname")?) {
        return None;
    }
    let cubes = e.text("cubemaptexture").filter(|t| !t.is_empty())?;
    let index = e.number("array_index")?;
    let m = Mirror {
        origin: e.vector("origin")?,
        yaw: e.vector("angles").map_or(0.0, |a| a[1]),
        mins: e.vector("box_mins")?,
        maxs: e.vector("box_maxs")?,
        cube: (0.0..=f64::from(u16::MAX))
            .contains(&index)
            .then_some(index as u32)?,
        level: e.number("indoor_outdoor_level").unwrap_or(0.0) as i64,
    };
    let sound = (0..3).all(|i| m.maxs[i] > m.mins[i] && m.origin[i].is_finite());
    sound.then(|| (m, cubes.to_string()))
}

fn probe_volume(e: &Entity) -> Option<ProbeVolume> {
    let three = |keys: [&str; 3]| -> Option<[u32; 3]> {
        let mut out = [0; 3];
        for (o, k) in out.iter_mut().zip(keys) {
            // Texture sizes: small whole numbers.
            *o = e
                .number(k)
                .filter(|n| (0.0..=f64::from(u16::MAX)).contains(n))? as u32;
        }
        Some(out)
    };
    let v = ProbeVolume {
        handshake: e.number("handshake")? as i64,
        origin: e.vector("origin")?,
        yaw: e.vector("angles").map_or(0.0, |a| a[1]),
        mins: e.vector("box_mins")?,
        maxs: e.vector("box_maxs")?,
        size: three([
            "light_probe_size_x",
            "light_probe_size_y",
            "light_probe_size_z",
        ])?,
        atlas: three([
            "light_probe_atlas_x",
            "light_probe_atlas_y",
            "light_probe_atlas_z",
        ])?,
    };
    let boxed = (0..3).all(|i| v.maxs[i] > v.mins[i] && v.size[i] > 0);
    boxed.then_some(v)
}

fn sky(e: &Entity) -> Option<Sky> {
    let brightness = e
        .number("brightnessscale")
        .filter(|b| *b > 0.0)
        .unwrap_or(1.0);
    Some(Sky {
        material: e.text("skyname").filter(|s| !s.is_empty())?.to_string(),
        tint: scaled(e.color("tint_color").unwrap_or([1.0; 3]), brightness),
        angles: e.vector("angles").unwrap_or_default(),
    })
}

/// The map a `skybox_reference` names, `maps/` in front and nothing behind it
/// (`GetSpawnGroupMapName` in VRF's `WorldLoader.cs`). The name becomes a path
/// on this computer, so only plain ones will do.
fn map_behind(e: &Entity) -> Option<String> {
    let name = e.text("targetmapname")?.replace('\\', "/");
    let name = name.strip_suffix(".vmap").unwrap_or(&name);
    let name = name.strip_prefix("maps/").unwrap_or(name);
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    name.split('/')
        .all(|part| !part.is_empty() && part.chars().all(plain))
        .then(|| format!("maps/{name}"))
}

fn fog(e: &Entity) -> Option<GradientFog> {
    let n = |k: &str| e.number(k).unwrap_or(0.0);
    let (start, end) = (n("fogstart"), n("fogend"));
    if end <= start {
        return None;
    }
    let heights = [n("fogstartheight"), n("fogendheight")];
    Some(GradientFog {
        color: scaled(e.color("fogcolor")?, n("fogstrength")),
        opacity: n("fogmaxopacity").clamp(0.0, 1.0),
        start,
        end,
        exponent: n("fogfalloffexponent"),
        heights: (e.flag("heightfog") && heights[0] != heights[1]).then_some(heights),
        height_exponent: n("fogverticalexponent"),
    })
}

fn exposure(e: &Entity) -> Exposure {
    let d = Exposure::default();
    let bound = |linear: &str, log: &str, default: f64| {
        e.number(linear)
            .filter(|v| *v > 0.0)
            .or_else(|| e.number(log).map(f64::exp2))
            .unwrap_or(default)
    };
    Exposure {
        min: bound("minexposure", "minlogexposure", d.min),
        max: bound("maxexposure", "maxlogexposure", d.max),
        compensation: e.number("exposurecompensation").unwrap_or(0.0),
    }
}

impl PostProcessing {
    /// Reads a whole `.vpost_c` file.
    pub fn parse(file: &[u8]) -> Result<Self, Error> {
        let res = Resource::parse(file)?;
        let block = res
            .block(b"DATA")
            .ok_or_else(|| Error::format("post-processing file has no DATA block"))?;
        Ok(Self::from_kv3(&kv3::parse(block)?))
    }

    pub fn from_kv3(data: &Value) -> Self {
        let d = ToneCurve::default();
        let on = data
            .get("m_bHasTonemapParams")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let tone = data.get("m_toneMapParams").filter(|_| on).map_or(d, |t| {
            let n = |k: &str, d: f64| {
                t.get(k)
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite())
                    .unwrap_or(d)
            };
            ToneCurve {
                exposure_bias: n("m_flExposureBias", d.exposure_bias),
                shoulder: n("m_flShoulderStrength", d.shoulder),
                linear_strength: n("m_flLinearStrength", d.linear_strength),
                linear_angle: n("m_flLinearAngle", d.linear_angle),
                toe_strength: n("m_flToeStrength", d.toe_strength),
                toe_num: n("m_flToeNum", d.toe_num),
                toe_denom: n("m_flToeDenom", d.toe_denom),
                // Stored as a power of two.
                white: n("m_flWhitePoint", d.white.log2()).exp2(),
            }
        });
        // The straight line maps use to leave the curve to their table
        // (de_nuke) runs below zero, and its white with it.
        let white = tone.at_white();
        let usable = tone.toe_denom != 0.0 && white.is_finite() && white != 0.0;
        let lut = || {
            let side = data.get("m_nColorCorrectionVolumeDim")?.as_i64()?;
            let side = u32::try_from(side).ok().filter(|s| (2..=64).contains(s))?;
            let bytes = data.get("m_colorCorrectionVolumeData")?.as_bytes()?;
            (bytes.len() == side.pow(3) as usize * 4).then(|| (side, bytes.to_vec()))
        };
        Self {
            tone: if usable { tone } else { d },
            lut: lut(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(pairs: &[(&str, Value)]) -> Vec<(String, Value)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn text(v: &str) -> Value {
        Value::String(v.into())
    }

    #[test]
    fn a_straight_tone_curve_is_read_as_one() {
        // de_nuke's numbers.
        let n = |k: &str, v: f64| (k.to_string(), Value::Float(v));
        let tone = Value::Object(vec![
            n("m_flShoulderStrength", 0.0),
            n("m_flLinearStrength", 0.001),
            n("m_flLinearAngle", 0.001),
            n("m_flToeStrength", 1.0),
            n("m_flToeNum", 1.0),
            n("m_flToeDenom", 1.0),
            n("m_flWhitePoint", 1.5),
        ]);
        let file = Value::Object(vec![("m_toneMapParams".to_string(), tone)]);
        let t = PostProcessing::from_kv3(&file).tone;
        for x in [0.1, 0.5, 0.9] {
            assert!((t.apply(x) / x - 0.99).abs() < 0.005, "{x}: {}", t.apply(x));
        }
        assert!((t.apply(4.0) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn exposure_keeps_a_range_that_is_the_wrong_way_round() {
        let nuke = Exposure {
            min: 1.0,
            max: 0.85,
            compensation: 0.0,
        };
        assert_eq!(nuke.bound(0.5), 1.0);
        assert_eq!(nuke.bound(3.0), 0.85);
        let up = Exposure {
            compensation: 1.0,
            ..Default::default()
        };
        assert_eq!(up.bound(1.0), 2.0);
        assert_eq!(up.bound(100.0), 16.0);
    }

    #[test]
    fn the_tone_curve_runs_from_black_to_white() {
        let t = ToneCurve::default();
        assert!(t.apply(0.0).abs() < 1e-12);
        assert!((t.apply(1000.0) - 1.0).abs() < 1e-12);
        let steps: Vec<f64> = (0..50).map(|i| t.apply(f64::from(i) * 0.1)).collect();
        assert!(steps.windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn a_turned_volume_holds_what_stands_in_it() {
        let v = ProbeVolume {
            handshake: 1,
            origin: [100.0, 0.0, 0.0],
            yaw: 90.0,
            mins: [0.0, -10.0, 0.0],
            maxs: [40.0, 10.0, 20.0],
            size: [4, 2, 2],
            atlas: [0; 3],
        };
        // Turned by 90 degrees, its long side runs along +Y.
        let l = v.local([100.0, 20.0, 10.0]);
        for (a, b) in l.iter().zip([0.5, 0.5, 0.5]) {
            assert!((a - b).abs() < 1e-9, "{l:?}");
        }
        assert_eq!(v.outside([100.0, 20.0, 10.0]), 0.0);
        assert!((v.outside([100.0, 20.0, 50.0]) - 30.0).abs() < 1e-9);
        // The finer of two that hold it; none when all are too far.
        let coarse = ProbeVolume { size: [1; 3], ..v };
        assert_eq!(volume_at(&[coarse, v], [100.0, 20.0, 10.0], 0.0), Some(1));
        assert_eq!(volume_at(&[v], [100.0, 20.0, 50.0], 29.0), None);
        assert_eq!(volume_at(&[v], [100.0, 20.0, 50.0], 31.0), Some(0));
        // A long wall: the volume that holds most of it, not the finest at its
        // middle; a small thing in both: the finest.
        let along = |ys: [f64; 3]| ys.map(|y| [100.0, y, 10.0]);
        let long = along([-300.0, 20.0, 300.0]);
        let wide = ProbeVolume {
            mins: [-400.0; 3],
            maxs: [400.0; 3],
            ..v
        };
        assert_eq!(volume_around(&[v, wide], &long), Some(1));
        assert_eq!(
            volume_around(&[wide, v], &along([15.0, 20.0, 300.0])),
            Some(1)
        );
        assert_eq!(volume_around(&[v], &long), Some(0));
        assert_eq!(volume_around(&[v], &along([900.0; 3])), None);
    }

    #[test]
    fn entities_give_the_sun_fog_and_props() {
        let sun = entity(&[
            ("classname", text("light_environment")),
            ("angles", text("50 45 0")),
            ("Color", text("255 0 255")),
            ("brightness", Value::Float(4.0)),
            ("bakedshadowindex", text("0")),
            ("angulardiameter", text("0.4")),
        ]);
        let off = entity(&[
            ("classname", text("env_gradient_fog")),
            ("StartDisabled", Value::Bool(true)),
            ("fogend", Value::Float(100.0)),
            ("fogcolor", text("255 255 255")),
        ]);
        let mut fog = off.clone();
        fog[1].1 = Value::Bool(false);
        let prop = entity(&[
            ("classname", text("prop_dynamic")),
            ("model", text("models/a.vmdl")),
            ("origin", text("1 2 3")),
            ("rendercolor", text("255 51 0")),
        ]);
        let start =
            |class: &str, at: &str| entity(&[("classname", text(class)), ("origin", text(at))]);
        let mut env = Environment::default();
        for e in [
            &sun,
            &off,
            &prop,
            &start("info_player_terrorist", "1 2 -40"),
            &start("info_player_counterterrorist", "1 2 -30"),
            &start("info_player_terrorist", "1 2 -50"),
            &start("info_target", "1 2 900"),
        ] {
            env.take(&Entity(vec![e]));
        }
        assert_eq!(env.highest_start, Some(-30.0));
        let got = env.sun.unwrap();
        assert_eq!(got.color, [4.0, 0.0, 4.0]);
        assert_eq!(
            (got.angles, got.shadow_channel, got.width),
            ([50.0, 45.0, 0.0], Some(0), 0.4)
        );
        assert_eq!(env.fog, None, "one that starts off isn't shown");
        env.take(&Entity(vec![&fog]));
        assert_eq!(env.fog.unwrap().end, 100.0);
        assert_eq!(env.props[0].origin, [1.0, 2.0, 3.0]);
        assert_eq!(env.props[0].shade.tint, [1.0, 0.2, 0.0]);
        assert_eq!(env.off, [], "it is there from the start");
    }

    #[test]
    fn pieces_of_other_modes_are_off() {
        let mut env = Environment::default();
        for (name, off) in [
            ("[PR#]props.2v2", true),
            ("[PR#]brush.blocker", true),
            ("[PR#]props.2v2.a", true),
            ("[PR#]retake.asite", true),
            ("", true),
            ("[PR#]props.2v2", false),
        ] {
            env.take(&Entity(vec![&entity(&[
                ("classname", text("prop_dynamic")),
                ("targetname", text(name)),
                ("model", text("models/a.vmdl")),
                ("origin", text("1 2 3")),
                ("StartDisabled", Value::Bool(off)),
            ])]));
        }
        assert_eq!(env.props.len(), 6, "all keep their tint");
        let wingman: Vec<bool> = env.off.iter().map(|o| o.in_wingman).collect();
        assert_eq!(wingman, [true, true, false, false, false]);
        assert_eq!(env.off[0].origin, [1.0, 2.0, 3.0]);
    }

    fn sky_of(material: &str, off: bool) -> Vec<(String, Value)> {
        entity(&[
            ("classname", text("env_sky")),
            ("skyname", text(material)),
            ("StartDisabled", Value::Bool(off)),
        ])
    }

    #[test]
    fn the_map_behind_gives_its_sky_and_nothing_else() {
        let behind = entity(&[
            ("classname", text("skybox_reference")),
            ("targetMapName", text("maps/prefabs/a/a_sky.vmap")),
        ]);
        let sun = entity(&[("classname", text("light_environment"))]);
        let mut env = Environment::default();
        env.take(&Entity(vec![&sky_of("for_light.vmat", true)]));
        env.take(&Entity(vec![&behind]));
        assert_eq!((&env.sky, env.sun), (&None, None));
        let mut other = Environment::default();
        for e in [&sun, &sky_of("off.vmat", true), &sky_of("on.vmat", false)] {
            other.take_sky(&Entity(vec![e]));
        }
        assert_eq!(other.sun, None);
        env.show_sky_of(other);
        assert_eq!(env.sky.as_ref().unwrap().material, "on.vmat");
        // It counts before the map's own, which stays where there is none.
        let mut env = Environment::default();
        env.take(&Entity(vec![&sky_of("own.vmat", false)]));
        env.show_sky_of(Environment::default());
        assert_eq!(env.sky.as_ref().unwrap().material, "own.vmat");
        let mut other = Environment::default();
        other.take_sky(&Entity(vec![&sky_of("on.vmat", false)]));
        env.show_sky_of(other);
        assert_eq!(env.sky.unwrap().material, "on.vmat");
    }

    #[test]
    fn a_missing_map_behind_is_told_and_leaves_the_maps_own_sky() {
        let nowhere = Path::new("no such folder");
        let mut env = Environment {
            sky_map: Some("maps/prefabs/a/a_sky".into()),
            ..Default::default()
        };
        let mut errors = Vec::new();
        env.take(&Entity(vec![&sky_of("own.vmat", false)]));
        env.read_sky_map(nowhere, &mut errors);
        assert_eq!(env.sky.unwrap().material, "own.vmat");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, "maps/prefabs/a/a_sky");
    }

    #[test]
    fn only_a_plain_name_is_a_map_behind() {
        for (name, path) in [
            ("maps/prefabs/a/a_sky.vmap", Some("maps/prefabs/a/a_sky")),
            ("prefabs\\a\\3d-sky", Some("maps/prefabs/a/3d-sky")),
            ("", None),
            ("maps/../../a", None),
            ("maps//a", None),
            ("C:/a", None),
            ("//server/a", None),
        ] {
            let e = entity(&[("targetmapname", text(name))]);
            assert_eq!(map_behind(&Entity(vec![&e])).as_deref(), path, "{name}");
        }
    }

    #[test]
    fn a_lookup_table_must_be_whole() {
        let data = |bytes: usize| {
            Value::Object(entity(&[
                ("m_nColorCorrectionVolumeDim", Value::Int(2)),
                ("m_colorCorrectionVolumeData", Value::Blob(vec![7; bytes])),
            ]))
        };
        let read = |v: &Value| PostProcessing::from_kv3(v).lut;
        assert_eq!(read(&data(32)), Some((2, vec![7; 32])));
        assert_eq!(read(&data(31)), None);
    }

    fn cube_box(class: &str, more: &[(&str, Value)]) -> Vec<(String, Value)> {
        let mut e = entity(&[
            ("classname", text(class)),
            ("cubemaptexture", text("maps/a/cubes.vtex")),
            ("origin", text("100 0 0")),
            ("angles", text("0 90 0")),
            ("box_mins", text("0 -10 0")),
            ("box_maxs", text("40 10 20")),
        ]);
        e.extend(entity(more));
        e
    }

    #[test]
    fn boxes_that_mirror_cube_maps_are_read() {
        let index = |i: i64| ("array_index", Value::Int(i));
        let probes = "env_combined_light_probe_volume";
        let level = ("indoor_outdoor_level", Value::Int(3));
        let mut env = Environment::default();
        for e in [
            &cube_box(probes, &[index(7), level]),
            &cube_box("env_cubemap_box", &[index(0)]),
            // No cube, a cube that can't be, and another kind of entity.
            &cube_box(probes, &[]),
            &cube_box(probes, &[index(-1)]),
            &cube_box("env_light_probe_volume", &[index(1)]),
        ] {
            env.take(&Entity(vec![e]));
        }
        assert_eq!(env.cube_maps.as_deref(), Some("maps/a/cubes.vtex"));
        let got: Vec<_> = env.mirrors.iter().map(|m| (m.cube, m.level)).collect();
        assert_eq!(got, [(7, 3), (0, 0)]);
    }

    #[test]
    fn a_turned_box_knows_what_it_holds() {
        let e = cube_box("env_cubemap_box", &[("array_index", Value::Int(0))]);
        let (m, _) = mirror(&Entity(vec![&e])).unwrap();
        // Turned by 90 degrees, its long side runs along +Y.
        let (min, max) = m.around();
        for (a, b) in min
            .iter()
            .chain(&max)
            .zip([90.0, 0.0, 0.0, 110.0, 40.0, 20.0])
        {
            assert!((a - b).abs() < 1e-9, "{min:?} {max:?}");
        }
        let holds = |a, b| m.holds((a, b));
        assert_eq!(holds([95.0, 5.0, 5.0], [105.0, 35.0, 15.0]), (true, true));
        assert_eq!(holds([95.0, 30.0, 5.0], [105.0, 50.0, 15.0]), (true, false));
        assert_eq!(holds([120.0, 5.0, 5.0], [130.0, 9.0, 15.0]), (false, false));
    }
}
