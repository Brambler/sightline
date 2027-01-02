//! Phase 7: the map's colour textures, read straight from CS2's VPKs.
//!
//! Maps are exported geometry-only (research §3), so the glb has UVs but no
//! materials. When a map starts loading (and View > Map textures is on), a
//! background thread:
//!
//! 1. reads the glb's JSON chunk only (mesh names and primitive counts);
//! 2. opens `game\csgo\maps\<map>.vpk` and `game\csgo\pak01_dir.vpk`;
//! 3. finds each mesh's materials from its name
//!    (`sightline_source2::mesh_names`, research §18.4), with aggregate
//!    fragments' draw calls from the map's world nodes (research §18.8);
//! 4. reads each material's textures (`sightline_source2::look`: colour of
//!    one or two layers, masks), from the largest mip within [`MAX_TEXTURE`]
//!    or [`MAX_MASKS`] px down to the smallest, as stored (BC1, BC3, BC7,
//!    RGBA8 or BGRA8);
//! 5. reads the map's light (`map_look::Light`) and what tints and lights
//!    each placed object ([`Placed`]).
//!
//! The main thread then turns them into `Image`s (render world only, so the
//! bytes are freed once uploaded) and one `MapLook` per material, lit and
//! shown as the game does it (`map_look`). A map whose light can't be read
//! gets a `StandardMaterial` per material instead, with alpha mode, cutoff,
//! sides, unlit and tint as VRF's glTF export sets them
//! (`Material::surface`, research §18.5). Every primitive tagged
//! [`MapPrimitive`] whose material was found gets its material; its original
//! one is kept in [`Untextured`] so turning textures off puts it back.
//!
//! Textures the GPU can't sample (no BC support), whose largest kept mip
//! isn't a multiple of 4 px (BC formats), or that are cubemaps, volumes or
//! YCoCg-encoded are skipped, and their primitives keep the plain material.
//! The Map tab shows the coverage.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::camera::primitives::Aabb;
use bevy::gltf::gltf;
use bevy::image::{
    CompressedImageFormatSupport, CompressedImageFormats, Image, ImageAddressMode, ImageFilterMode,
    ImageSampler, ImageSamplerDescriptor,
};
use bevy::mesh::skinning::SkinnedMesh;
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::{
    Added, AlphaMode, App, Color, Commands, Component, DetectChanges, DetectChangesMut, Entity,
    GlobalTransform, IntoScheduleConfigs, Local, Mat4, Mesh, Plugin, Query, Res, ResMut, Resource,
    Startup, Update, Vec3, Visibility, With, debug, info, warn,
};
use bevy::render::render_resource::{Extent3d, Face, TextureDimension, TextureFormat};
use bevy::render::renderer::RenderDevice;
use sightline_core::coords;
use sightline_hlae::launch::{InstallPaths, Installs};
use sightline_source2::environment::{OffPiece, volume_at};
use sightline_source2::look::{Look, Metal, Occlusion};
use sightline_source2::material::{Alpha, Material, Surface};
use sightline_source2::mesh_names::{Library, Older, Resolved, Resolver, model_stem};
use sightline_source2::model::DrawCall;
use sightline_source2::texture::{Texture, format};

use crate::demo::{AppConfig, DemoTimeline};
use crate::map_look::{
    Gpu, Light, LitBy, MapLook, MapSky, On, REACH, SHINE, SceneLight, SkyLook, Tag,
};
use crate::map_mesh::{self, MapPrimitive};
use crate::scene::{MapReads, MapStatus, SceneView, shown_map};
use crate::settings::UserSettingsFile;

/// Largest texture side kept, in pixels (the plan's cap).
pub const MAX_TEXTURE: usize = 1024;
/// Largest side of the textures that say where tints and layers go.
const MAX_MASKS: usize = 512;

pub struct MapTexturesPlugin;

impl Plugin for MapTexturesPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(crate::map_look::MapLookPlugin)
            .register_type::<MapPrimitive>()
            .init_resource::<MapTextures>()
            .add_systems(Startup, setting_to_view)
            .add_systems(
                Update,
                (
                    view_to_setting,
                    forget_old_map,
                    start_reading,
                    finish_reading,
                    apply_textures,
                    show_sky,
                )
                    .chain(),
            );
    }
}

/// The current map's textures: what is known, and the material of every
/// primitive that has one.
#[derive(Resource, Default)]
pub struct MapTextures {
    pub state: TextureState,
    /// The map all of this is for ([`shown_map`]).
    for_map: Option<(PathBuf, u32)>,
    job: Option<JoinHandle<Result<Read_>>>,
    started: Option<Instant>,
    by_primitive: HashMap<MapPrimitive, Wear>,
    /// Drawn in the game in ways Sightline doesn't: not drawn at all.
    hidden: HashSet<MapPrimitive>,
    /// Tint, and whether the lightmap lights it, of each primitive.
    drawn: HashMap<MapPrimitive, Drawn>,
    /// The nodes of each glb mesh.
    placed: HashMap<u32, Vec<Placed>>,
    /// [`Coverage::outdated`].
    outdated: bool,
    /// Meshes resolved of the glb's meshes, for the loading panel.
    pub progress: Arc<crate::loading::Counter>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TextureState {
    /// Nothing asked for yet (no map, or textures off).
    #[default]
    Idle,
    Reading,
    Ready(Coverage),
    Failed(String),
}

/// What the Map tab reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    /// Primitives in the glb.
    pub primitives: usize,
    /// Primitives that got a texture.
    pub textured: usize,
    /// Mesh names that didn't resolve to one material per primitive,
    /// counted in primitives.
    pub unresolved: usize,
    /// Of those, aggregate fragments that could be one of several materials.
    pub ambiguous: usize,
    /// Aggregates read from the map's world nodes.
    pub aggregates: usize,
    /// Primitives whose material has no colour texture Sightline can draw.
    pub no_texture: usize,
    pub materials: usize,
    pub textures: usize,
    /// Textures skipped (format, size, or read error).
    pub skipped: usize,
    /// Texture bytes uploaded.
    pub bytes: usize,
    pub seconds: f64,
    /// CS2 changed the map after this copy was made ([`map_import::is_outdated`]),
    /// so its lightmaps don't fit and light probes light everything.
    pub outdated: bool,
}

/// The original material of a textured primitive.
#[derive(Component, Clone)]
pub struct Untextured(Handle<StandardMaterial>);

/// A material to put on a mesh.
#[derive(Clone, Debug, PartialEq)]
pub enum Wear {
    /// Bevy's, under the plain lights of `scene`.
    Plain(Handle<StandardMaterial>),
    /// The game's look, under the map's own light.
    Look(Handle<MapLook>),
}

impl Wear {
    /// Puts it on mesh `e` in place of the other kind.
    pub fn put_on(&self, commands: &mut Commands, e: Entity) {
        let mut e = commands.entity(e);
        match self {
            Self::Plain(h) => e
                .try_insert(MeshMaterial3d(h.clone()))
                .try_remove::<MeshMaterial3d<MapLook>>(),
            // The tag says what lights it; `light_models` sets a model's.
            Self::Look(h) => e
                .try_insert(MeshMaterial3d(h.clone()))
                .try_insert_if_new(Tag::default().pack())
                .try_remove::<MeshMaterial3d<StandardMaterial>>(),
        };
    }

    /// Whether a mesh that has these wears it already.
    pub fn is_on(
        &self,
        plain: Option<&MeshMaterial3d<StandardMaterial>>,
        look: Option<&MeshMaterial3d<MapLook>>,
    ) -> bool {
        match self {
            Self::Plain(h) => plain.is_some_and(|m| m.0 == *h) && look.is_none(),
            Self::Look(h) => look.is_some_and(|m| m.0 == *h) && plain.is_none(),
        }
    }
}

/// What a primitive's draw call says about its light.
#[derive(Clone, Copy, Debug)]
struct Drawn {
    /// sRGB.
    tint: [f32; 3],
    /// Its mesh has the lightmap's coordinates.
    baked: bool,
    /// Its name means another piece of the map now ([`Older::Like`]), so
    /// `tint` is all there is and what lights it is found by where it is.
    guessed: bool,
}

/// One place a glb mesh stands in.
#[derive(Clone, Copy, Debug)]
struct Placed {
    /// Renderer space.
    at: Vec3,
    /// The object's own tint, sRGB.
    tint: [f32; 3],
    /// What lights it where no lightmap does.
    light: LitBy,
    /// Not there when a match starts, and whether it is in Wingman
    /// ([`OffPiece`]).
    off: Option<bool>,
}

/// What the background thread hands back.
struct Read_ {
    set: MaterialSet,
    primitives: Vec<(MapPrimitive, usize)>,
    hidden: HashSet<MapPrimitive>,
    drawn: HashMap<MapPrimitive, Drawn>,
    placed: HashMap<u32, Vec<Placed>>,
    light: Option<Light>,
    coverage: Coverage,
}

/// Materials and their textures, read on a background thread, each once.
/// Shared with `model_textures`.
#[derive(Default)]
pub struct MaterialSet {
    textures: Vec<TextureData>,
    materials: Vec<Look>,
    /// Material path → what to do with it.
    material_at: HashMap<String, Found>,
    /// Texture path → index in `textures` (None: skipped).
    texture_at: HashMap<String, Option<usize>>,
    /// Textures [`fetch`](Self::fetch) read that no material took yet.
    fetched: HashMap<String, Result<Option<TextureData>>>,
    /// Whether what mirrors is shown so ([`settle_gloss`]).
    glossy: bool,
    averages: Averages,
}

/// Average colour and alpha by texture path, from the textures' headers.
type Averages = HashMap<String, Option<[f64; 4]>>;

/// More than a compiled texture's header takes (6 KB at most in CS2's maps).
pub const HEADER: usize = 64 * 1024;

fn average_of(averages: &mut Averages, lib: &Library, path: &str) -> Option<[f64; 4]> {
    if let Some(known) = averages.get(path) {
        return *known;
    }
    let read = || {
        let start = lib.read_start(path, HEADER).ok()??;
        let t = Texture::parse(&start).ok()?;
        let [r, g, b] = t.average;
        Some([r, g, b, t.average_alpha].map(f64::from))
    };
    let got = read();
    averages.insert(path.to_string(), got);
    got
}

/// Keeps the gloss of a look that mirrors something and takes it from all
/// others, so only they pay for it. One that has no room for the texture of
/// its roughness gets the average instead.
fn settle_gloss(averages: &mut Averages, lib: &Library, glossy: bool, look: &mut Look) {
    let solid = !matches!(look.surface.alpha, Alpha::Blend) && !look.surface.unlit;
    let mut keep = false;
    let one = look.upper.is_none();
    let mut layers = vec![&mut look.base];
    layers.extend(look.upper.as_mut().map(|(l, _)| l));
    let all = glossy && solid && layers.iter().all(|l| l.gloss.is_some());
    for l in layers.iter_mut().filter(|_| all) {
        let (color, masks) = (l.color.clone(), l.masks.clone());
        let Some(g) = &mut l.gloss else { continue };
        let mut average = |path: Option<&String>| average_of(averages, lib, path?);
        let rough = average(Some(&g.normal)).map_or(1.0, |a| g.roughness(a[2]));
        let metal = match &g.metal {
            Metal::Level(m) => *m,
            Metal::ColorAlpha => average(color.as_ref()).map_or(0.0, |a| a[3]),
            Metal::MasksAlpha => average(masks.as_ref()).map_or(0.0, |a| a[3]),
            Metal::Texture(t) => average(Some(t)).map_or(0.0, |a| a[1]),
        };
        if let Metal::Texture(_) = g.metal {
            g.metal = Metal::Level(metal);
        }
        if !(g.fits && one) {
            (g.fits, g.contrast, g.brightness) = (false, 0.0, 2.0 * rough);
        }
        keep |= rough < MIRRORS_BELOW || metal > METAL_ABOVE;
    }
    if !keep {
        for l in layers {
            l.gloss = None;
        }
    }
}

/// Average roughness and metalness from which on a material mirrors.
/// Sightline's own numbers: a non-metal under the lightmap mirrors nothing
/// from 0.3 on, and a texture is smoother in places than on average.
const MIRRORS_BELOW: f64 = 0.4;
const METAL_ABOVE: f64 = 0.05;

/// Threads one [`MaterialSet::fetch`] reads with, at most.
const READERS: usize = 6;

/// The textures `look` wants besides its first layer's colour: path, largest
/// side, whether it is a colour.
fn other_textures(look: &Look) -> Vec<(&String, usize, bool)> {
    let mut out = Vec::new();
    if let Some((upper, _)) = &look.upper {
        out.extend(upper.color.as_ref().map(|c| (c, MAX_TEXTURE, true)));
        out.extend(upper.masks.as_ref().map(|m| (m, MAX_MASKS, false)));
    } else if let Occlusion::Texture(t) = &look.base.occlusion {
        out.push((t, MAX_MASKS, false));
    }
    if let (None, Some(g)) = (&look.upper, &look.base.gloss) {
        out.extend(g.fits.then_some((&g.normal, MAX_MASKS, false)));
    }
    out.extend(look.base.masks.as_ref().map(|m| (m, MAX_MASKS, false)));
    out
}

/// Glows and light shafts: see [`Found::Hidden`].
fn is_effect(m: &Material) -> bool {
    m.shader_stem() == "csgo_effects"
}

/// What became of a material.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// Its number in [`MaterialSet::upload`]'s list.
    Material(usize),
    /// Something the game draws that Sightline leaves out (glows and light
    /// shafts), which would only be in the way.
    Hidden,
    /// No colour texture Sightline can draw.
    Nothing,
}

impl MaterialSet {
    /// Reads the textures of the materials at `paths` on a few threads at
    /// once, for [`add`](Self::add) to find: reading and unpacking them is
    /// most of the time a map's textures take. It changes nothing else; `add`
    /// reads what isn't here itself.
    pub fn fetch<'p>(
        &mut self,
        r: &mut Resolver,
        lib: &Library,
        paths: impl Iterator<Item = &'p str>,
        formats: CompressedImageFormats,
    ) {
        let mut seen = HashSet::new();
        let mut todo: Vec<(String, usize, bool)> = Vec::new();
        for path in paths {
            if self.material_at.contains_key(path) || !seen.insert(path.to_string()) {
                continue;
            }
            let Some(m) = r.material(path).filter(|m| !is_effect(m)) else {
                continue;
            };
            let mut want = |path: &str, max, srgb| {
                if !self.texture_at.contains_key(path)
                    && !self.fetched.contains_key(path)
                    && !todo.iter().any(|t| t.0 == path)
                {
                    todo.push((path.to_string(), max, srgb));
                }
            };
            let mut look = m.look(&mut |path: &str| {
                want(path, MAX_TEXTURE, true);
                [0.2; 3]
            });
            if let Some(look) = &mut look {
                settle_gloss(&mut self.averages, lib, self.glossy, look);
                for (path, max, srgb) in (look.base.color.iter().map(|c| (c, MAX_TEXTURE, true)))
                    .chain(other_textures(look))
                {
                    want(path, max, srgb);
                }
            }
        }
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = (cores / 2).clamp(1, READERS).min(todo.len());
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            let work = || {
                let mut out = Vec::new();
                while let Some((path, max, srgb)) = todo.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let got = read_texture(lib, path, formats, *max, *srgb);
                    out.push((path.clone(), got));
                }
                out
            };
            let all: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
            for t in all {
                self.fetched.extend(t.join().unwrap_or_default());
            }
        });
    }

    /// Material `path` and its textures, read once.
    pub fn add(
        &mut self,
        r: &mut Resolver,
        lib: &Library,
        path: &str,
        formats: CompressedImageFormats,
    ) -> Found {
        if let Some(&at) = self.material_at.get(path) {
            return at;
        }
        let at = self.read_material(r, lib, path, formats);
        self.material_at.insert(path.to_string(), at);
        at
    }

    fn read_material(
        &mut self,
        r: &mut Resolver,
        lib: &Library,
        path: &str,
        formats: CompressedImageFormats,
    ) -> Found {
        let Some(m) = r.material(path) else {
            return Found::Nothing;
        };
        if is_effect(m) {
            return Found::Hidden;
        }
        let mut average = |path: &str| {
            let at = self.texture(lib, path, formats, MAX_TEXTURE, true);
            at.map_or([0.2; 3], |t| self.textures[t].average.map(f64::from))
        };
        let Some(mut look) = m.look(&mut average) else {
            return Found::Nothing;
        };
        settle_gloss(&mut self.averages, lib, self.glossy, &mut look);
        if let Some(c) = &look.base.color
            && self.texture(lib, c, formats, MAX_TEXTURE, true).is_none()
        {
            return Found::Nothing;
        }
        for (path, max, srgb) in other_textures(&look) {
            self.texture(lib, path, formats, max, srgb);
        }
        self.materials.push(look);
        Found::Material(self.materials.len() - 1)
    }

    /// The texture at `path`, read once; `None` when it is skipped.
    fn texture(
        &mut self,
        lib: &Library,
        path: &str,
        formats: CompressedImageFormats,
        max: usize,
        srgb: bool,
    ) -> Option<usize> {
        if let Some(&t) = self.texture_at.get(path) {
            return t;
        }
        let got = self.fetched.remove(path);
        let got = got.unwrap_or_else(|| read_texture(lib, path, formats, max, srgb));
        let t = match got {
            Ok(Some(data)) => {
                self.textures.push(data);
                Some(self.textures.len() - 1)
            }
            Ok(None) => None,
            Err(e) => {
                warn!("texture {path}: {e:#}");
                None
            }
        };
        self.texture_at.insert(path.to_string(), t);
        t
    }

    /// A look of Sightline's own.
    fn add_look(&mut self, look: Look) -> usize {
        self.materials.push(look);
        self.materials.len() - 1
    }

    pub fn materials(&self) -> usize {
        self.materials.len()
    }

    pub fn textures(&self) -> usize {
        self.textures.len()
    }

    /// Textures skipped (format, size, or read error).
    pub fn skipped(&self) -> usize {
        self.texture_at.values().filter(|t| t.is_none()).count()
    }

    /// Texture bytes to upload.
    pub fn bytes(&self) -> usize {
        self.textures.iter().map(|t| t.data.len()).sum()
    }

    /// Main thread: one `Image` per texture.
    pub fn upload(self, images: &mut Assets<Image>) -> Materials {
        let handles: Vec<Handle<Image>> = self
            .textures
            .into_iter()
            .map(|t| images.add(make_image(t)))
            .collect();
        Materials {
            images: self
                .texture_at
                .into_iter()
                .filter_map(|(path, t)| Some((path, handles[t?].clone())))
                .collect(),
            looks: self.materials,
        }
    }
}

/// Materials whose textures are on the GPU.
#[derive(Default)]
pub struct Materials {
    images: HashMap<String, Handle<Image>>,
    looks: Vec<Look>,
}

impl Materials {
    /// One material without a texture.
    #[cfg(test)]
    pub fn one_for_tests() -> Self {
        Self {
            images: HashMap::new(),
            looks: vec![Look::grey(0.5)],
        }
    }

    /// What each material is under `light`, in the order [`MaterialSet::add`]
    /// numbered them.
    pub fn wear(
        &self,
        light: &SceneLight,
        on: On,
        looks: &mut Assets<MapLook>,
        plain: &mut Assets<StandardMaterial>,
    ) -> Vec<Wear> {
        let image = |path: Option<&String>| self.images.get(path?).cloned();
        self.looks
            .iter()
            .map(|look| match light.material(look, on, image) {
                Some(m) => Wear::Look(looks.add(m)),
                None => {
                    let color = image(look.base.color.as_ref());
                    Wear::Plain(plain.add(make_material(color, &look.surface)))
                }
            })
            .collect()
    }
}

struct TextureData {
    width: u32,
    height: u32,
    mips: u32,
    format: TextureFormat,
    /// The whole texture's average colour, linear.
    average: [f32; 3],
    /// Every kept mip, largest first.
    data: Vec<u8>,
}

fn setting_to_view(user: Res<UserSettingsFile>, mut view: ResMut<SceneView>) {
    view.textures = user.settings.map_textures;
}

/// Saves the switch when it changes (View menu, Map tab).
fn view_to_setting(view: Res<SceneView>, mut user: ResMut<UserSettingsFile>) {
    if !view.is_changed() || view.textures == user.settings.map_textures {
        return;
    }
    user.settings.map_textures = view.textures;
    if let Err(e) = user.save() {
        warn!("could not save the map textures setting: {e:#}");
    }
}

/// What was read for a map, its light included, goes when the map changes,
/// goes or its file is read again. Until the new one is read, and for good
/// if that fails, models wear plain materials under the plain lights.
fn forget_old_map(
    mut commands: Commands,
    status: Res<MapStatus>,
    reads: Res<MapReads>,
    mut tex: ResMut<MapTextures>,
    mut light: ResMut<SceneLight>,
) {
    let now = shown_map(&status, *reads);
    if tex.for_map.as_ref().map(|(p, n)| (p.as_path(), *n)) == now {
        return;
    }
    // A reader still at work on the old map is left to end by itself.
    *tex = MapTextures {
        for_map: now.map(|(p, n)| (p.to_path_buf(), n)),
        ..Default::default()
    };
    light.clear(&mut commands);
}

fn start_reading(
    cfg: Res<AppConfig>,
    demo: Option<Res<DemoTimeline>>,
    view: Res<SceneView>,
    support: Option<Res<CompressedImageFormatSupport>>,
    device: Option<Res<RenderDevice>>,
    mut tex: ResMut<MapTextures>,
) {
    if !view.textures || tex.state != TextureState::Idle {
        return;
    }
    let (Some((path, _)), Some(root), Some(demo)) = (&tex.for_map, &cfg.0.map_root, demo) else {
        return;
    };
    let glb = root.join(path);
    let tex = &mut *tex;
    let map_name = demo.0.info.map_name.clone();
    let vpks = match game_vpks(&cfg.0.installs, &map_name) {
        Ok(v) => v,
        Err(e) => {
            tex.state = TextureState::Failed(format!("{e:#}"));
            return;
        }
    };
    let formats = support.map_or(CompressedImageFormats::NONE, |s| s.0);
    let gpu = Gpu::new(
        formats,
        device.as_ref().map(|d| d.features()),
        device.map_or(0, |d| d.limits().max_texture_dimension_2d),
    );
    tex.progress = Arc::new(crate::loading::Counter::default());
    let progress = Arc::clone(&tex.progress);
    let job = std::thread::Builder::new()
        .name("sightline-map-textures".into())
        .spawn(move || read_textures(&glb, &vpks, &map_name, gpu, &progress));
    match job {
        Ok(job) => {
            tex.job = Some(job);
            tex.started = Some(Instant::now());
            tex.state = TextureState::Reading;
        }
        Err(e) => tex.state = TextureState::Failed(format!("could not start a thread: {e}")),
    }
}

/// `maps\<map>.vpk` and `pak01_dir.vpk` in CS2's `game\csgo`.
fn game_vpks(installs: &InstallPaths, map: &str) -> Result<[PathBuf; 2]> {
    if map.is_empty() || map.contains(['/', '\\', ':']) || map.contains("..") {
        bail!("the demo's map name {map:?} isn't a plain name");
    }
    let cs2 = Installs::locate_cs2(installs)?;
    let game = crate::map_import::game_dir(&cs2).context("CS2's game folder not found")?;
    let map_vpk = game.join("maps").join(format!("{map}.vpk"));
    let pak = game.join("pak01_dir.vpk");
    for p in [&map_vpk, &pak] {
        if !p.is_file() {
            bail!("{} not found", p.display());
        }
    }
    Ok([map_vpk, pak])
}

#[allow(clippy::too_many_arguments)]
fn finish_reading(
    mut commands: Commands,
    mut tex: ResMut<MapTextures>,
    mut light: ResMut<SceneLight>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut looks: ResMut<Assets<MapLook>>,
    mut skies: ResMut<Assets<SkyLook>>,
) {
    if !tex.job.as_ref().is_some_and(JoinHandle::is_finished) {
        return;
    }
    let tex = &mut *tex;
    let result = tex.job.take().expect("checked above").join();
    let mut read = match result {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            warn!("map textures: {e:#}");
            tex.state = TextureState::Failed(format!("{e:#}"));
            return;
        }
        Err(_) => {
            tex.state = TextureState::Failed("the texture reader crashed".into());
            return;
        }
    };
    let light_bytes = read.light.as_ref().map_or(0, Light::bytes);
    match read.light.take() {
        Some(l) => light.set(l, &mut commands, &mut images, &mut meshes, &mut skies),
        None => light.clear(&mut commands),
    }
    let wear = std::mem::take(&mut read.set).upload(&mut images).wear(
        &light,
        On::Map,
        &mut looks,
        &mut materials,
    );
    tex.by_primitive = read
        .primitives
        .iter()
        .map(|(p, m)| (*p, wear[*m].clone()))
        .collect();
    tex.hidden = read.hidden;
    tex.drawn = read.drawn;
    tex.placed = read.placed;
    tex.outdated = read.coverage.outdated;
    read.coverage.seconds = tex.started.map_or(0.0, |s| s.elapsed().as_secs_f64());
    let c = &read.coverage;
    info!(
        "map textures: {}/{} primitives ({} unresolved, {} of them ambiguous; {} aggregates; {} without colour), {} materials, {} textures ({:.1} MiB), {} skipped, light {:.1} MiB, {:.1} s",
        c.textured,
        c.primitives,
        c.unresolved,
        c.ambiguous,
        c.aggregates,
        c.no_texture,
        c.materials,
        c.textures,
        c.bytes as f64 / 1048576.0,
        c.skipped,
        light_bytes as f64 / 1048576.0,
        c.seconds
    );
    tex.state = TextureState::Ready(read.coverage);
}

fn make_image(t: TextureData) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: t.width,
            height: t.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        t.format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = t.mips;
    image.data = Some(t.data);
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..Default::default()
    });
    image
}

fn make_material(texture: Option<Handle<Image>>, s: &Surface) -> StandardMaterial {
    let [r, g, b] = s.tint.map(|c| c as f32);
    StandardMaterial {
        base_color: Color::srgb(r, g, b),
        base_color_texture: texture,
        alpha_mode: match s.alpha {
            Alpha::Opaque => AlphaMode::Opaque,
            Alpha::Mask(c) => AlphaMode::Mask(c as f32),
            Alpha::Blend => AlphaMode::Blend,
        },
        double_sided: s.double_sided,
        cull_mode: (!s.double_sided).then_some(Face::Back),
        unlit: s.unlit,
        perceptual_roughness: 1.0,
        metallic: 0.0,
        ..Default::default()
    }
}

/// Puts each primitive's material on, or back, when the switch, the
/// textures or the map's entities change.
#[allow(clippy::type_complexity)]
#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn apply_textures(
    mut commands: Commands,
    mut shown: Local<Option<bool>>,
    view: Res<SceneView>,
    tex: Res<MapTextures>,
    light: Res<SceneLight>,
    demo: Option<Res<DemoTimeline>>,
    (added, bones): (Query<(), Added<MapPrimitive>>, Query<&GlobalTransform>),
    mut prims: Query<(
        Entity,
        &MapPrimitive,
        &GlobalTransform,
        Option<&SkinnedMesh>,
        Option<&Aabb>,
        &mut Visibility,
        Option<&MeshMaterial3d<StandardMaterial>>,
        Option<&MeshMaterial3d<MapLook>>,
        Option<&Untextured>,
    )>,
) {
    // The value, not `is_changed`: the panels borrow the view every frame, and
    // looking at every surface of a map takes a millisecond.
    let switched = shown.replace(view.textures) != Some(view.textures);
    let other_demo = demo.as_ref().is_some_and(|d| d.is_changed());
    if !switched && !tex.is_changed() && added.is_empty() && !other_demo {
        return;
    }
    let wingman = demo.is_some_and(|d| d.0.is_wingman());
    for (e, p, at, skin, bounds, mut visibility, plain, look, original) in &mut prims {
        // As `stands` has it.
        let stands = || {
            let bone = skin.and_then(|s| bones.get(*s.joints.first()?).ok());
            bone.unwrap_or(at).translation()
        };
        // What another mode's match has isn't there with textures off either.
        let hide = view.textures && tex.hidden.contains(p) || tex.is_off(p.mesh, stands(), wingman);
        let shown = if hide {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        if *visibility != shown {
            *visibility = shown;
        }
        let want = view.textures.then(|| tex.by_primitive.get(p)).flatten();
        match (want, original) {
            (Some(w), _) if !w.is_on(plain, look) => {
                w.put_on(&mut commands, e);
                if let (None, Some(plain)) = (original, plain) {
                    commands.entity(e).try_insert(Untextured(plain.0.clone()));
                }
                if matches!(w, Wear::Look(_)) {
                    // Turned boxes grow; that only asks for a look at the lamps.
                    let (min, max) = bounds.map_or((Vec3::MIN, Vec3::MAX), |b| {
                        let m = at.affine();
                        let mid = m.transform_point3a(b.center);
                        let half = m.matrix3.abs() * b.half_extents;
                        (Vec3::from(mid - half), Vec3::from(mid + half))
                    });
                    let mut tag = tex.tag(p, stands());
                    if let LitBy::Lightmap { lamps } = &mut tag.light {
                        *lamps = light.has_lamps(min, max);
                        if tex.outdated && bounds.is_some() {
                            tag.light = light.lit_in(min, max);
                        }
                    }
                    let tag = tag.pack();
                    commands.entity(e).try_insert(tag);
                }
            }
            (None, Some(o)) => {
                Wear::Plain(o.0.clone()).put_on(&mut commands, e);
                commands.entity(e).try_remove::<Untextured>();
            }
            _ => {}
        }
    }
}

/// The sky belongs to the textures: without them the backdrop is Sightline's.
fn show_sky(view: Res<SceneView>, mut sky: Query<&mut Visibility, With<MapSky>>) {
    for mut visibility in &mut sky {
        visibility.set_if_neq(if view.textures {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
    }
}

impl MapTextures {
    /// CS2 changed the shown map after this copy was made.
    pub fn is_outdated(&self) -> bool {
        self.outdated
    }

    /// The node of `mesh` that stands at `at`, or nearest to it.
    fn node(&self, mesh: u32, at: Vec3) -> Option<&Placed> {
        let far = |o: &Placed| o.at.distance_squared(at);
        let all = self.placed.get(&mesh)?;
        all.iter().min_by(|a, b| far(a).total_cmp(&far(b)))
    }

    /// Whether the piece of `mesh` at `at` belongs to another game mode than
    /// the match's.
    fn is_off(&self, mesh: u32, at: Vec3, wingman: bool) -> bool {
        let off = self.node(mesh, at).and_then(|n| n.off);
        off.is_some_and(|in_wingman| !(wingman && in_wingman))
    }

    /// Tint and light of primitive `p` of the node that stands at `at`.
    fn tag(&self, p: &MapPrimitive, at: Vec3) -> Tag {
        let drawn = self.drawn.get(p).copied().unwrap_or(Drawn {
            tint: [1.0; 3],
            baked: false,
            guessed: false,
        });
        let node = self.node(p.mesh, at);
        let tint = node.map_or([1.0; 3], |n| if drawn.guessed { [1.0; 3] } else { n.tint });
        Tag {
            tint: std::array::from_fn(|i| drawn.tint[i] * tint[i]),
            light: match node {
                // `apply_textures` finds the volume around a guessed piece.
                _ if drawn.baked || drawn.guessed => LitBy::Lightmap { lamps: false },
                Some(n) => n.light,
                None => LitBy::Even,
            },
        }
    }
}

/// Meshes whose textures are read together, so the count of done ones moves.
const BATCH: usize = 512;

/// The background half: names → materials → texture mips.
fn read_textures(
    glb: &Path,
    vpks: &[PathBuf; 2],
    map: &str,
    gpu: Gpu,
    progress: &crate::loading::Counter,
) -> Result<Read_> {
    let formats = gpu.formats;
    let json = gltf_json(glb)?;
    let doc = gltf::Gltf::from_slice_without_validation(&json)
        .with_context(|| format!("reading {}", glb.display()))?;
    let lib = Library::open(&[&vpks[0], &vpks[1]]).context("opening CS2's VPKs")?;
    let mut r = Resolver::new(&lib);
    let mut out = Read_ {
        set: MaterialSet {
            glossy: SHINE,
            ..Default::default()
        },
        primitives: Vec::new(),
        hidden: HashSet::new(),
        drawn: HashMap::new(),
        placed: HashMap::new(),
        light: None,
        coverage: Coverage::default(),
    };
    out.coverage.outdated = crate::map_import::is_outdated(glb, &vpks[0]);
    if out.coverage.outdated {
        warn!("map light: {map} was exported before CS2 last changed it; no lightmaps");
    }
    let mut notes = Vec::new();
    let lightmaps = !out.coverage.outdated;
    let game = vpks[1].parent().context("CS2's game folder not found")?;
    let (world, light) = std::thread::scope(|s| {
        let light = s.spawn(|| Light::read(&lib, game, map, gpu, lightmaps, &mut notes));
        (r.read_world(map), light.join())
    });
    // Without the world, fragments fall back to their model's materials.
    match world {
        Ok(n) => out.coverage.aggregates = n,
        Err(e) => warn!("map textures: reading the world of {map}: {e}"),
    }
    match light.unwrap_or_else(|_| Err(anyhow::anyhow!("the reader crashed"))) {
        Ok(l) => out.light = Some(l),
        Err(e) => warn!("map light: {map} keeps the plain look: {e:#}"),
    }
    for note in notes {
        warn!("map light: {note}");
    }
    // What is drawn where no material is known: grey under the map's light, as
    // plain white stands out.
    let unknown = out
        .light
        .is_some()
        .then(|| out.set.add_look(Look::grey(0.2)));
    if let Some(l) = &out.light {
        for prop in &l.env().props {
            r.place(prop.clone());
        }
        out.placed = place(&doc, &r, l);
    }
    progress.set_total(doc.meshes().len());
    let mut found = Vec::new();
    for (n, mesh) in doc.meshes().enumerate() {
        if n % BATCH == 0 {
            let batch = doc.meshes().skip(n).take(BATCH);
            found = batch
                .map(|m| meaning(&mut r, &m, out.coverage.outdated))
                .collect();
            let draws = found.iter().filter_map(|f| match f {
                Meaning::Draws { draws, .. } => Some(draws),
                _ => None,
            });
            let materials = draws.flatten().flatten().map(|d| d.material.as_str());
            out.set.fetch(&mut r, &lib, materials, formats);
        }
        progress.tick();
        let count = mesh.primitives().len();
        let c = &mut out.coverage;
        c.primitives += count;
        let key = |i: usize| MapPrimitive {
            mesh: mesh.index() as u32,
            primitive: i as u32,
        };
        let (draws, guessed) = match &found[n % BATCH] {
            Meaning::Draws { draws, guessed } => (draws, *guessed),
            Meaning::Unknown { ambiguous } => {
                c.unresolved += count;
                c.ambiguous += if *ambiguous { count } else { 0 };
                let grey = unknown
                    .iter()
                    .flat_map(|at| (0..count).map(|i| (key(i), *at)));
                out.primitives.extend(grey);
                continue;
            }
            Meaning::Decal => {
                c.unresolved += count;
                if unknown.is_some() {
                    out.hidden.extend((0..count).map(key));
                }
                continue;
            }
        };
        for ((i, draw), prim) in draws.iter().enumerate().zip(mesh.primitives()) {
            let key = key(i);
            let Some(draw) = draw else {
                out.coverage.unresolved += 1;
                out.primitives.extend(unknown.map(|at| (key, at)));
                continue;
            };
            let set = map_mesh::lightmap_set(&prim);
            out.drawn.insert(
                key,
                Drawn {
                    tint: draw.tint,
                    baked: set.is_some() && set == draw.lightmap_uv,
                    guessed,
                },
            );
            match out.set.add(&mut r, &lib, &draw.material, formats) {
                Found::Material(at) => {
                    out.primitives.push((key, at));
                    out.coverage.textured += 1;
                }
                Found::Hidden => {
                    out.hidden.insert(key);
                    out.coverage.no_texture += 1;
                }
                Found::Nothing => {
                    debug!(
                        "map textures: {} draws {}, which has no colour texture",
                        mesh.name().unwrap_or_default(),
                        draw.material
                    );
                    out.coverage.no_texture += 1;
                    out.primitives.extend(unknown.map(|at| (key, at)));
                }
            }
        }
    }
    if let Some((path, e)) = r.errors.first() {
        warn!(
            "map textures: {} files couldn't be read, the first {path}: {e}",
            r.errors.len()
        );
    }
    out.coverage.materials = out.set.materials();
    out.coverage.textures = out.set.textures();
    out.coverage.skipped = out.set.skipped();
    out.coverage.bytes = out.set.bytes();
    Ok(out)
}

/// What a glb mesh is to be drawn with.
enum Meaning {
    /// `None` where not known; `guessed` as in [`Drawn`].
    Draws {
        draws: Vec<Option<DrawCall>>,
        guessed: bool,
    },
    /// Better not drawn than with the wrong picture.
    Decal,
    /// `ambiguous`: one of several materials.
    Unknown { ambiguous: bool },
}

fn meaning(r: &mut Resolver, mesh: &gltf::Mesh, outdated: bool) -> Meaning {
    let name = mesh.name().unwrap_or_default();
    let found = if outdated {
        let corners = |p: gltf::Primitive| p.indices().map_or(0, |a| a.count() as u32);
        let indices: Vec<u32> = mesh.primitives().map(corners).collect();
        match r.resolve_older(name, &indices) {
            Older::Same(draws) => (draws.into_iter().map(Some).collect(), false),
            Older::Like(draws) => (draws, true),
            Older::Decal => return Meaning::Decal,
        }
    } else {
        match r.resolve(name, mesh.primitives().len()) {
            Resolved::Draws(draws) => (draws.into_iter().map(Some).collect(), false),
            Resolved::Ambiguous(_) => return Meaning::Unknown { ambiguous: true },
            Resolved::Unresolved(_) => return Meaning::Unknown { ambiguous: false },
        }
    };
    let (draws, guessed) = found;
    Meaning::Draws { draws, guessed }
}

/// Where every node stands (renderer space). A mesh with bones (a door, a
/// fan) stands where its skeleton does, whatever its own node says: that is
/// where glTF draws it, and Source2Viewer leaves those nodes at the origin.
fn stands(doc: &gltf::Gltf) -> Vec<Vec3> {
    let mut parent = vec![None; doc.nodes().len()];
    for node in doc.nodes() {
        for child in node.children() {
            parent[child.index()] = Some(node.index());
        }
    }
    let own: Vec<Mat4> = doc
        .nodes()
        .map(|n| Mat4::from_cols_array_2d(&n.transform().matrix()))
        .collect();
    let place = |node: usize| {
        let mut at = own[node];
        let mut next = parent[node];
        // No deeper than there are nodes, whatever a broken file says.
        for _ in 0..own.len() {
            let Some(p) = next else { break };
            at = own[p] * at;
            next = parent[p];
        }
        at.w_axis.truncate()
    };
    doc.nodes()
        .map(|n| {
            let bone = n.skin().and_then(|s| s.joints().next());
            place(bone.map_or(n.index(), |b| b.index()))
        })
        .collect()
}

/// Whether the mesh `name` at `origin` (Source units) is one of the pieces
/// that are `off`, by their model's name, and is there in Wingman.
fn off_piece(off: &HashMap<String, Vec<&OffPiece>>, name: &str, origin: [f64; 3]) -> Option<bool> {
    let model = name.split('.').next()?.to_ascii_lowercase();
    let same = |p: &&&OffPiece| (0..3).all(|i| (f64::from(p.origin[i]) - origin[i]).abs() < 0.5);
    let piece = off.get(&model)?.iter().find(same)?;
    Some(piece.in_wingman)
}

/// Where every node with a mesh stands, its object's tint and its light.
fn place(doc: &gltf::Gltf, r: &Resolver, light: &Light) -> HashMap<u32, Vec<Placed>> {
    let env = light.env();
    let mut off: HashMap<String, Vec<&OffPiece>> = HashMap::new();
    for piece in &env.off {
        off.entry(model_stem(&piece.model)).or_default().push(piece);
    }
    let mut out: HashMap<u32, Vec<Placed>> = HashMap::new();
    let (mut known, mut all) = (0, 0);
    let stands = stands(doc);
    for node in doc.nodes() {
        let Some(mesh) = node.mesh() else { continue };
        let at = stands[node.index()].to_array();
        let origin = coords::world_to_source(at.map(f64::from));
        let shade = r.shade(mesh.name().unwrap_or_default(), origin.map(|c| c as f32));
        all += 1;
        known += usize::from(shade.is_some());
        let named = shade
            .filter(|s| s.probe != 0)
            .and_then(|s| env.probes.iter().position(|v| v.handshake == s.probe));
        let volume = named.or_else(|| volume_at(&env.probes, origin, REACH));
        out.entry(mesh.index() as u32).or_default().push(Placed {
            at: Vec3::from_array(at),
            tint: shade.map_or([1.0; 3], |s| s.tint),
            off: off_piece(&off, mesh.name().unwrap_or_default(), origin),
            light: volume.map_or(LitBy::Even, LitBy::Volume),
        });
    }
    info!("map light: {known} of {all} objects found in the world");
    out
}

/// The largest glTF JSON read: a `.gltf` file, or a `.glb`'s JSON chunk.
/// Real map exports' JSON is a few MB; this keeps a corrupt header from
/// asking for gigabytes.
const MAX_JSON: u64 = 256 << 20;

/// The glTF JSON: a `.glb`'s first chunk (glTF 2.0 §4.4), or a whole
/// `.gltf`. The binary chunk is never read. Everything is read through the one
/// open handle, never by reopening the path, and no more than [`MAX_JSON`] is
/// ever taken from it, so a file replaced, grown or truncated while this runs
/// is an error, not a bypass of the cap or a panic.
pub fn gltf_json(path: &Path) -> Result<Vec<u8>> {
    let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let size = f.metadata()?.len();
    read_gltf_json(f, size, MAX_JSON).with_context(|| format!("reading {}", path.display()))
}

/// [`gltf_json`] over any reader: `size` is what the source claimed (a file's
/// length) and `max` the cap.
fn read_gltf_json<R: Read>(mut f: R, size: u64, max: u64) -> Result<Vec<u8>> {
    let mut head = Vec::with_capacity(20);
    (&mut f).take(20).read_to_end(&mut head)?;
    if !head.starts_with(b"glTF") {
        // A `.gltf`: the whole file, but never more than `max` of it.
        (&mut f)
            .take(max.saturating_add(1).saturating_sub(head.len() as u64))
            .read_to_end(&mut head)?;
        if head.len() as u64 > max {
            bail!("too large to be glTF JSON (over {max} bytes)");
        }
        return Ok(head);
    }
    let len = <&[u8; 20]>::try_from(head.as_slice())
        .ok()
        .and_then(glb_json_len)
        .filter(|&len| len as u64 <= max && len as u64 <= size.saturating_sub(20))
        .context("not a glTF 2.0 binary")?;
    let mut json = Vec::new();
    (&mut f).take(len as u64).read_to_end(&mut json)?;
    if json.len() != len {
        bail!("not a glTF 2.0 binary: cut short");
    }
    Ok(json)
}

/// The JSON chunk's length from a glb's first 20 bytes: magic, version 2,
/// total length, then chunk 0's length and type `JSON`.
fn glb_json_len(head: &[u8; 20]) -> Option<usize> {
    let u32_at = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().expect("4 bytes"));
    (&head[..4] == b"glTF" && u32_at(4) == 2 && &head[16..20] == b"JSON")
        .then(|| u32_at(12) as usize)
}

/// The GPU format for a Source 2 texture format: sRGB colour, or numbers as
/// they are.
fn gpu_format(f: u8, srgb: bool) -> Option<TextureFormat> {
    let linear = match f {
        format::DXT1 => TextureFormat::Bc1RgbaUnorm,
        format::DXT5 => TextureFormat::Bc3RgbaUnorm,
        format::BC7 => TextureFormat::Bc7RgbaUnorm,
        format::RGBA8888 => TextureFormat::Rgba8Unorm,
        format::BGRA8888 => TextureFormat::Bgra8Unorm,
        // One and two channels: masks only.
        format::ATI1N if !srgb => TextureFormat::Bc4RUnorm,
        format::ATI2N if !srgb => TextureFormat::Bc5RgUnorm,
        _ => return None,
    };
    Some(if srgb {
        linear.add_srgb_suffix()
    } else {
        linear
    })
}

/// A texture's mips from the largest within `max` px down; `None`
/// when it is skipped.
fn read_texture(
    lib: &Library,
    path: &str,
    formats: CompressedImageFormats,
    max: usize,
    srgb: bool,
) -> Result<Option<TextureData>> {
    let Some(bytes) = lib.read(path)? else {
        bail!("not in the VPKs");
    };
    let tex = Texture::parse(&bytes)?;
    let Some(gpu) = gpu_format(tex.format, srgb).filter(|f| formats.supports(*f)) else {
        return Ok(None);
    };
    let level = tex.level_within(max);
    let (w, h, d) = tex.mip_dims(level);
    if d != 1 || tex.ycocg || (tex.is_block_compressed() && (w % 4 != 0 || h % 4 != 0)) {
        return Ok(None);
    }
    let last = u32::from(tex.mips.max(1));
    let mut data = Vec::new();
    for l in level..last {
        data.extend(tex.read_mip(l)?);
    }
    Ok(Some(TextureData {
        width: w as u32,
        height: h as u32,
        mips: last - level,
        format: gpu,
        average: tex.average,
        data,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A glb's first 20 bytes claiming a JSON chunk of `len`, then `body`.
    fn glb_head(len: u32, body: &[u8]) -> Vec<u8> {
        let mut v = b"glTF".to_vec();
        v.extend_from_slice(&2u32.to_le_bytes());
        v.extend_from_slice(&(20 + len).to_le_bytes());
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(b"JSON");
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn gltf_json_reads_through_one_handle_and_never_past_the_cap() {
        // A .gltf: all of it, up to the cap, and no more.
        let text = br#"{"asset":{"version":"2.0"}}"#;
        let got = read_gltf_json(Cursor::new(&text[..]), text.len() as u64, 64).unwrap();
        assert_eq!(got, text);
        let at_cap = vec![b' '; 64];
        assert_eq!(
            read_gltf_json(Cursor::new(&at_cap), 64, 64).unwrap().len(),
            64
        );
        // The file grew after its size was read: still stopped at the cap, and
        // never reads more than cap + 1 of an endless source.
        let endless = std::io::repeat(b' ');
        let err = read_gltf_json(endless, 10, 64).unwrap_err();
        assert!(format!("{err:#}").contains("too large"), "{err:#}");
        // Short or empty files are fine to read; the parser rejects them later.
        assert!(
            read_gltf_json(Cursor::new(&b""[..]), 0, 64)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            read_gltf_json(Cursor::new(&b"{}"[..]), 2, 64).unwrap(),
            b"{}"
        );
    }

    #[test]
    fn a_glb_json_chunk_that_lies_is_an_error_not_a_panic() {
        let json = br#"{"asset":{"version":"2.0"}}"#;
        let ok = glb_head(json.len() as u32, json);
        let got = read_gltf_json(Cursor::new(&ok), ok.len() as u64, 1 << 20).unwrap();
        assert_eq!(got, json);
        // The file was cut after its size was read: fewer bytes than the header says.
        let cut = &ok[..ok.len() - 5];
        assert!(read_gltf_json(Cursor::new(cut), ok.len() as u64, 1 << 20).is_err());
        // A length past the file's end, or over the cap.
        let long = glb_head(1000, json);
        assert!(read_gltf_json(Cursor::new(&long), long.len() as u64, 1 << 20).is_err());
        assert!(read_gltf_json(Cursor::new(&ok), ok.len() as u64, 8).is_err());
        // Magic with a header cut short, and a wrong version or chunk type.
        for n in 4..20 {
            assert!(read_gltf_json(Cursor::new(&ok[..n]), n as u64, 1 << 20).is_err());
        }
        let mut v1 = ok.clone();
        v1[4] = 1;
        assert!(read_gltf_json(Cursor::new(&v1), v1.len() as u64, 1 << 20).is_err());
    }

    #[test]
    fn glb_header_gives_json_length() {
        let mut head = [0u8; 20];
        head[..4].copy_from_slice(b"glTF");
        head[4..8].copy_from_slice(&2u32.to_le_bytes());
        head[8..12].copy_from_slice(&1000u32.to_le_bytes());
        head[12..16].copy_from_slice(&321u32.to_le_bytes());
        head[16..20].copy_from_slice(b"JSON");
        assert_eq!(glb_json_len(&head), Some(321));
        head[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(glb_json_len(&head), None, "glTF 1 binaries aren't read");
    }

    /// A door hangs on a bone, and its mesh's own node stands at the origin.
    #[test]
    fn an_off_piece_is_found_by_its_model_and_place() {
        let piece = |at: f32, in_wingman| OffPiece {
            model: "models/props/Cone_1.vmdl".into(),
            origin: [at, 2.0, 3.0],
            in_wingman,
        };
        let (a, b) = (piece(1.0, true), piece(50.0, false));
        let off = HashMap::from([("cone_1".to_string(), vec![&a, &b])]);
        let find = |name: &str, x: f64| off_piece(&off, name, [x, 2.0, 3.0]);
        assert_eq!(find("cone_1.cone_model", 1.01), Some(true));
        assert_eq!(find("Cone_1.cone_model", 50.0), Some(false));
        assert_eq!(find("cone_1.cone_model", 20.0), None, "one that is there");
        assert_eq!(find("cone_12.cone_model", 1.0), None);
        assert_eq!(find("", 1.0), None);
    }

    /// One mesh, three places: there from the start, only in Wingman, and in
    /// no match Sightline knows. Another demo on the same map is asked again.
    #[test]
    fn pieces_of_another_mode_are_not_drawn() {
        let mut app = lit_app();
        app.add_systems(Update, apply_textures);
        let at = |x: f32| Vec3::new(x, 0.0, 0.0);
        let placed = |(x, off): (f32, Option<bool>)| Placed {
            at: at(x),
            tint: [1.0; 3],
            light: LitBy::Even,
            off,
        };
        let places = [(0.0, None), (10.0, Some(true)), (20.0, Some(false))];
        let mut tex = app.world_mut().resource_mut::<MapTextures>();
        tex.hidden = HashSet::new();
        tex.placed = HashMap::from([(0, places.map(placed).to_vec())]);
        let nodes = places.map(|(x, _)| {
            let here = GlobalTransform::from_translation(at(x));
            app.world_mut()
                .spawn((ONE, here, Visibility::Inherited))
                .id()
        });
        let seen = |app: &mut App| {
            app.update();
            nodes.map(|e| app.world().get::<Visibility>(e) == Some(&Visibility::Inherited))
        };
        assert_eq!(seen(&mut app), [true, false, false], "not a Wingman demo");
        let mut demo = sightline_demo::Timeline::two_against_two();
        demo.info.map_name = "no/map".into();
        app.insert_resource(DemoTimeline(Arc::new(demo)));
        assert_eq!(seen(&mut app), [true, true, false], "a Wingman demo");
        app.world_mut().resource_mut::<SceneView>().textures = false;
        assert_eq!(seen(&mut app), [true, true, false], "without textures");
    }

    #[test]
    fn a_door_stands_where_its_bone_does() {
        let json = br#"{"asset":{"version":"2.0"},"meshes":[{"name":"door.body","primitives":[]}],
            "nodes":[
                {"translation":[3,4,5],"rotation":[0,1,0,0],"children":[1]},
                {"name":"hinge","translation":[1,0,0]},
                {"mesh":0,"skin":0},
                {"mesh":0,"translation":[7,8,9]}],
            "skins":[{"joints":[1]}]}"#;
        let doc = gltf::Gltf::from_slice_without_validation(json).unwrap();
        // Turned half round, the hinge is a step the other way.
        let door = Vec3::new(2.0, 4.0, 5.0);
        let at = stands(&doc);
        assert!(at[2].distance(door) < 1e-5);
        assert_eq!(at[3], Vec3::new(7.0, 8.0, 9.0));

        // Every door gets the colour and light of its own place.
        let mut app = lit_app();
        app.add_systems(Update, apply_textures);
        let mut tex = app.world_mut().resource_mut::<MapTextures>();
        (tex.outdated, tex.hidden) = (false, HashSet::new());
        tex.drawn.get_mut(&ONE).unwrap().baked = false;
        let placed = |at, red, volume| Placed {
            at,
            tint: [red, 1.0, 1.0],
            light: LitBy::Volume(volume),
            off: None,
        };
        let far = Vec3::new(50.0, 0.0, 0.0);
        tex.placed = HashMap::from([(0, vec![placed(door, 0.0, 1), placed(far, 1.0, 2)])]);
        let world = app.world_mut();
        let mut spawn = |at: Vec3| {
            let bone = world.spawn(GlobalTransform::from_translation(at)).id();
            let skin = SkinnedMesh {
                joints: vec![bone],
                ..Default::default()
            };
            let mesh = (ONE, skin, GlobalTransform::IDENTITY, Visibility::Inherited);
            world.spawn(mesh).id()
        };
        for (e, red, volume) in [(spawn(far), 1.0, 2), (spawn(door), 0.0, 1)] {
            app.update();
            let want = Tag {
                tint: [red, 1.0, 1.0],
                light: LitBy::Volume(volume),
            };
            let tag = app.world().get::<bevy::mesh::MeshTag>(e);
            assert_eq!(tag, Some(&want.pack()));
        }
    }

    #[test]
    fn a_decal_of_an_outdated_map_goes_and_other_unknown_pieces_stay() {
        let json = br#"{"asset":{"version":"2.0"},
            "accessors":[{"componentType":5125,"count":6,"type":"SCALAR"}],
            "meshes":[
                {"name":"n0_lr0_c5_s_mesh_overlay5.m","primitives":[{"attributes":{},"indices":0}]},
                {"name":"n0_lr0_c5_s_mesh.m","primitives":[{"attributes":{},"indices":0}]}]}"#;
        let doc = gltf::Gltf::from_slice_without_validation(json).unwrap();
        let lib = Library::open(&[]).unwrap();
        let mut r = Resolver::new(&lib);
        let mut all = |outdated| -> Vec<Meaning> {
            doc.meshes()
                .map(|m| meaning(&mut r, &m, outdated))
                .collect()
        };
        let old = all(true);
        assert!(matches!(old[0], Meaning::Decal));
        assert!(matches!(&old[1], Meaning::Draws { draws, guessed: true } if draws == &[None]));
        // In a current map nothing is left out.
        for m in all(false) {
            assert!(matches!(m, Meaning::Unknown { ambiguous: false }));
        }
    }

    /// An app that shows `de_x.glb` under a light, all read.
    fn lit_app() -> App {
        // No plain map name, so its packages are never looked for.
        let mut demo = sightline_demo::Timeline::default();
        demo.info.map_name = "no/map".into();
        let mut app = App::new();
        app.init_resource::<MapReads>()
            .init_resource::<SceneView>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<MapLook>>()
            .init_resource::<Assets<SkyLook>>()
            .insert_resource(AppConfig(crate::config::Config {
                map_root: Some("no such folder".into()),
                ..Default::default()
            }))
            .insert_resource(MapStatus::Loaded {
                path: "de_x.glb".into(),
            })
            .insert_resource(DemoTimeline(Arc::new(demo)))
            .insert_resource(MapTextures {
                state: TextureState::Ready(Coverage::default()),
                for_map: Some(("de_x.glb".into(), 0)),
                by_primitive: HashMap::from([(ONE, Wear::Look(Handle::default()))]),
                hidden: HashSet::from([ONE]),
                drawn: HashMap::from([(
                    ONE,
                    Drawn {
                        tint: [1.0; 3],
                        baked: true,
                        guessed: false,
                    },
                )]),
                placed: HashMap::from([(0, Vec::new())]),
                outdated: true,
                ..Default::default()
            })
            .insert_resource(SceneLight::for_tests())
            .add_systems(
                Update,
                (forget_old_map, start_reading, finish_reading).chain(),
            );
        app
    }

    const ONE: MapPrimitive = MapPrimitive {
        mesh: 0,
        primitive: 0,
    };

    /// Whether anything is left of the map that was shown.
    fn left(app: &App) -> bool {
        let t = app.world().resource::<MapTextures>();
        app.world().resource::<SceneLight>().is_ready()
            || t.outdated
            || !(t.by_primitive.is_empty()
                && t.hidden.is_empty()
                && t.drawn.is_empty()
                && t.placed.is_empty())
    }

    #[test]
    fn a_shown_map_keeps_its_light() {
        let mut app = lit_app();
        app.update();
        assert!(app.world().resource::<SceneLight>().is_ready());
        // Another demo on the same map loads the same file.
        app.insert_resource(MapStatus::Loading {
            path: "de_x.glb".into(),
            handle: None,
        });
        app.update();
        let t = app.world().resource::<MapTextures>();
        assert!(matches!(t.state, TextureState::Ready(_)));
        assert!(app.world().resource::<SceneLight>().is_ready());
    }

    #[test]
    fn the_old_maps_light_goes_with_the_map() {
        let loading = || MapStatus::Loading {
            path: "de_y.glb".into(),
            handle: None,
        };
        // Its packages can't be found.
        let mut app = lit_app();
        app.insert_resource(loading());
        app.update();
        assert!(!left(&app));
        let t = app.world().resource::<MapTextures>();
        assert!(matches!(t.state, TextureState::Failed(_)), "{:?}", t.state);
        // The next map is missing, or didn't load.
        for status in [
            MapStatus::NotFound {
                map_name: "de_y".into(),
            },
            MapStatus::Failed {
                path: "de_y.glb".into(),
                error: String::new(),
            },
        ] {
            let mut app = lit_app();
            app.insert_resource(status);
            app.update();
            assert!(!left(&app));
            assert_eq!(
                app.world().resource::<MapTextures>().state,
                TextureState::Idle
            );
        }
        // With the textures off nothing is read, and it goes all the same.
        let mut app = lit_app();
        app.world_mut().resource_mut::<SceneView>().textures = false;
        app.insert_resource(loading());
        app.update();
        assert!(!left(&app));
    }

    #[test]
    fn the_old_maps_light_is_gone_while_the_new_map_is_read_and_when_that_fails() {
        for crash in [false, true] {
            let mut app = lit_app();
            app.world_mut().resource_mut::<SceneView>().textures = false;
            app.insert_resource(MapStatus::Loading {
                path: "de_y.glb".into(),
                handle: None,
            });
            app.update();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let job = std::thread::spawn(move || {
                let _ = wait.recv();
                assert!(!crash, "the reader crashes, as this test wants");
                bail!("no such file")
            });
            let mut t = app.world_mut().resource_mut::<MapTextures>();
            t.job = Some(job);
            t.state = TextureState::Reading;
            app.update();
            assert!(!left(&app), "while it is read");
            drop(go);
            while app.world().resource::<MapTextures>().state == TextureState::Reading {
                app.update();
                std::thread::yield_now();
            }
            assert!(!left(&app), "after it failed");
        }
    }

    /// The same path under a new file: nothing of the old file's is kept, nor
    /// taken from a reader that is still at work on it.
    #[test]
    fn a_file_read_again_starts_over() {
        let mut app = lit_app();
        app.world_mut().resource_mut::<MapTextures>().job =
            Some(std::thread::spawn(|| bail!("read from the old file")));
        app.insert_resource(MapReads::default().next());
        app.update();
        assert!(!left(&app));
        let t = app.world().resource::<MapTextures>();
        assert!(t.job.is_none());
        assert_eq!(t.for_map, Some(("de_x.glb".into(), 1)));
        // Started afresh (and failed: there is no such map).
        assert!(matches!(&t.state, TextureState::Failed(e) if e.contains("no/map")));
    }

    #[test]
    fn the_sky_goes_and_comes_back_with_the_textures() {
        let mut app = App::new();
        app.init_resource::<SceneView>()
            .add_systems(Update, show_sky);
        let sky = app.world_mut().spawn((MapSky, Visibility::Inherited)).id();
        for (on, want) in [(false, Visibility::Hidden), (true, Visibility::Inherited)] {
            app.world_mut().resource_mut::<SceneView>().textures = on;
            app.update();
            assert_eq!(app.world().get::<Visibility>(sky), Some(&want));
        }
    }

    #[test]
    fn formats_are_srgb_colour() {
        assert_eq!(
            gpu_format(format::DXT1, true),
            Some(TextureFormat::Bc1RgbaUnormSrgb)
        );
        assert_eq!(
            gpu_format(format::BC7, true),
            Some(TextureFormat::Bc7RgbaUnormSrgb)
        );
        assert_eq!(
            gpu_format(format::BGRA8888, true),
            Some(TextureFormat::Bgra8UnormSrgb)
        );
        let two = format::ATI2N;
        assert_eq!(gpu_format(two, true), None, "normal maps aren't colour");
        assert_eq!(gpu_format(two, false), Some(TextureFormat::Bc5RgUnorm));
        assert_eq!(
            gpu_format(format::BC7, false),
            Some(TextureFormat::Bc7RgbaUnorm)
        );
        assert!(!CompressedImageFormats::NONE.supports(TextureFormat::Bc7RgbaUnormSrgb));
        assert!(CompressedImageFormats::NONE.supports(TextureFormat::Rgba8UnormSrgb));
    }

    #[test]
    fn material_follows_surface() {
        let s = Surface {
            alpha: Alpha::Mask(0.3),
            double_sided: true,
            unlit: false,
            tint: [1.0, 0.5, 0.0],
        };
        let m = make_material(None, &s);
        assert_eq!(m.alpha_mode, AlphaMode::Mask(0.3));
        assert_eq!(m.cull_mode, None);
        assert_eq!(m.base_color, Color::srgb(1.0, 0.5, 0.0));
        let opaque = make_material(
            None,
            &Surface {
                alpha: Alpha::Opaque,
                double_sided: false,
                ..s
            },
        );
        assert_eq!(opaque.cull_mode, Some(Face::Back));
        assert_eq!(opaque.alpha_mode, AlphaMode::Opaque);
    }

    #[test]
    fn only_what_is_smooth_or_metal_mirrors() {
        let lib = Library::open(&[]).unwrap();
        let of = |shader: &str, ints: &[(&str, i64)]| {
            let names = [
                "g_tColor",
                "g_tNormal",
                "g_tColor1",
                "g_tHeight1",
                "g_tNormal1",
                "g_tColor2",
                "g_tHeight2",
                "g_tNormal2",
            ];
            Material {
                shader: format!("{shader}.vfx"),
                textures: names.map(|t| (t.into(), t.into())).to_vec(),
                int_params: ints.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
                ..Default::default()
            }
            .look(&mut |_| [0.2; 3])
            .unwrap()
        };
        // Roughness in the normals' blue, metal in the masks' alpha.
        let settle = |mut look: Look, glossy, rough: [f64; 2], metal: f64| {
            let known = |v: [f64; 4]| Some(v);
            let mut averages = Averages::from([
                ("g_tNormal".to_string(), known([0.5, 0.5, rough[0], 0.0])),
                ("g_tNormal1".to_string(), known([0.5, 0.5, rough[0], 0.0])),
                ("g_tNormal2".to_string(), known([0.5, 0.5, rough[1], 0.0])),
                ("g_tHeight1".to_string(), known([0.5, 0.5, 0.5, metal])),
                ("g_tHeight2".to_string(), known([0.5, 0.5, 0.5, 0.0])),
            ]);
            settle_gloss(&mut averages, &lib, glossy, &mut look);
            look
        };
        let one = || of("csgo_environment", &[]);
        assert_eq!(settle(one(), true, [0.8, 0.0], 0.0).base.gloss, None);
        let smooth = settle(one(), true, [0.3, 0.0], 0.0);
        assert!(smooth.base.gloss.as_ref().unwrap().fits);
        let reads = |l: &Look| other_textures(l).iter().any(|t| *t.0 == "g_tNormal1");
        assert!(reads(&smooth), "the roughness is read");
        assert!(settle(one(), true, [0.8, 0.0], 0.1).base.gloss.is_some());
        // Switched off, for models: nothing kept, nothing more to read.
        let off = settle(one(), false, [0.3, 0.0], 1.0);
        assert!(off.base.gloss.is_none() && !reads(&off));
        // See-through things don't.
        let glass = of("csgo_complex", &[("F_TRANSLUCENT", 1)]);
        assert_eq!(settle(glass, true, [0.1, 0.0], 1.0).base.gloss, None);
        // One smooth layer of two is enough, and both get their average.
        let two = settle(of("csgo_environment_blend", &[]), true, [0.8, 0.2], 0.0);
        let rough = |l: &sightline_source2::look::Layer| {
            let g = l.gloss.as_ref().unwrap();
            assert!(!g.fits);
            g.roughness(0.77)
        };
        assert!((rough(&two.base) - 0.8).abs() < 1e-9);
        assert!((rough(&two.upper.as_ref().unwrap().0) - 0.2).abs() < 1e-9);
        assert!(!reads(&two));
    }
}
