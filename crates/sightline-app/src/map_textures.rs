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
//! 4. reads each material's colour texture (`g_tColor`, or `g_tColor1` on
//!    layered shaders), from the largest mip within [`MAX_TEXTURE`] px down
//!    to the smallest, as stored (BC1, BC3, BC7, RGBA8 or BGRA8).
//!
//! The main thread then turns them into `Image`s (render world only, so the
//! bytes are freed once uploaded) and one `StandardMaterial` per material,
//! with alpha mode, cutoff, sides, unlit and tint as VRF's glTF export sets
//! them (`Material::surface`, research §18.5). Colour textures are sampled
//! as sRGB, as glTF base colour textures are. Every primitive tagged
//! [`MapPrimitive`] whose material was found gets its material; its original
//! one is kept in [`Untextured`] so turning textures off puts it back.
//!
//! Textures the GPU can't sample (no BC support), whose largest kept mip
//! isn't a multiple of 4 px (BC formats), or that are cubemaps, volumes or
//! YCoCg-encoded are skipped, and their primitives keep the plain material.
//! The Map tab shows the coverage.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context as _, Result, bail};
use bevy::asset::{Assets, Handle, RenderAssetUsages};
use bevy::gltf::gltf;
use bevy::image::{
    CompressedImageFormatSupport, CompressedImageFormats, Image, ImageAddressMode, ImageFilterMode,
    ImageSampler, ImageSamplerDescriptor,
};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::{
    Added, AlphaMode, App, Color, Commands, Component, DetectChanges, Entity, IntoScheduleConfigs,
    Plugin, Query, Res, ResMut, Resource, Startup, Update, debug, info, warn,
};
use bevy::render::render_resource::{Extent3d, Face, TextureDimension, TextureFormat};
use sightline_hlae::launch::{InstallPaths, Installs};
use sightline_source2::material::{Alpha, Surface};
use sightline_source2::mesh_names::{Library, Resolved, Resolver};
use sightline_source2::texture::{Texture, format};

use crate::demo::{AppConfig, DemoTimeline};
use crate::map_mesh::MapPrimitive;
use crate::scene::{MapStatus, SceneView};
use crate::settings::UserSettingsFile;

/// Largest texture side kept, in pixels (the plan's cap).
pub const MAX_TEXTURE: usize = 1024;

pub struct MapTexturesPlugin;

impl Plugin for MapTexturesPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<MapPrimitive>()
            .init_resource::<MapTextures>()
            .add_systems(Startup, setting_to_view)
            .add_systems(
                Update,
                (
                    view_to_setting,
                    start_reading,
                    finish_reading,
                    apply_textures,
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
    /// The map (relative to the map folder) the state is for.
    for_map: Option<PathBuf>,
    job: Option<JoinHandle<Result<Read_>>>,
    started: Option<Instant>,
    by_primitive: HashMap<MapPrimitive, Handle<StandardMaterial>>,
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
}

/// The original material of a textured primitive.
#[derive(Component, Clone)]
pub struct Untextured(Handle<StandardMaterial>);

/// What the background thread hands back.
struct Read_ {
    set: MaterialSet,
    primitives: Vec<(MapPrimitive, usize)>,
    coverage: Coverage,
}

/// Materials and their colour textures, read on a background thread, each
/// once. Shared with `model_textures`.
#[derive(Default)]
pub struct MaterialSet {
    textures: Vec<TextureData>,
    /// Texture index and surface of each material.
    materials: Vec<(usize, Surface)>,
    /// Material path → index in `materials` (None: nothing to draw).
    material_at: HashMap<String, Option<usize>>,
    /// Texture path → index in `textures` (None: skipped).
    texture_at: HashMap<String, Option<usize>>,
}

impl MaterialSet {
    /// Material `path` and its colour texture, read once; `None` when there
    /// is nothing Sightline can draw for it.
    pub fn add(
        &mut self,
        r: &mut Resolver,
        lib: &Library,
        path: &str,
        formats: CompressedImageFormats,
    ) -> Option<usize> {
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
    ) -> Option<usize> {
        let m = r.material(path)?;
        let texture = m.color_texture()?.to_string();
        let surface = m.surface();
        let t = match self.texture_at.get(&texture) {
            Some(&t) => t,
            None => {
                let t = match read_texture(lib, &texture, formats) {
                    Ok(Some(data)) => {
                        self.textures.push(data);
                        Some(self.textures.len() - 1)
                    }
                    Ok(None) => None,
                    Err(e) => {
                        warn!("texture {texture}: {e:#}");
                        None
                    }
                };
                self.texture_at.insert(texture, t);
                t
            }
        }?;
        self.materials.push((t, surface));
        Some(self.materials.len() - 1)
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

    /// Main thread: one `Image` per texture and one `StandardMaterial` per
    /// material, in the order [`MaterialSet::add`] numbered them.
    pub fn upload(
        self,
        images: &mut Assets<Image>,
        materials: &mut Assets<StandardMaterial>,
    ) -> Vec<Handle<StandardMaterial>> {
        let image_handles: Vec<Handle<Image>> = self
            .textures
            .into_iter()
            .map(|t| images.add(make_image(t)))
            .collect();
        self.materials
            .iter()
            .map(|(t, s)| materials.add(make_material(image_handles[*t].clone(), s)))
            .collect()
    }
}

struct TextureData {
    width: u32,
    height: u32,
    mips: u32,
    format: TextureFormat,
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

fn start_reading(
    cfg: Res<AppConfig>,
    demo: Option<Res<DemoTimeline>>,
    status: Res<MapStatus>,
    view: Res<SceneView>,
    support: Option<Res<CompressedImageFormatSupport>>,
    mut tex: ResMut<MapTextures>,
) {
    if !view.textures {
        return;
    }
    let (MapStatus::Loading { path, .. } | MapStatus::Loaded { path }) = &*status else {
        return;
    };
    if tex.for_map.as_ref() == Some(path) {
        return;
    }
    let (Some(root), Some(demo)) = (&cfg.0.map_root, demo) else {
        return;
    };
    let tex = &mut *tex;
    tex.for_map = Some(path.clone());
    tex.by_primitive.clear();
    tex.job = None;
    let glb = root.join(path);
    let map_name = demo.0.info.map_name.clone();
    let vpks = match game_vpks(&cfg.0.installs, &map_name) {
        Ok(v) => v,
        Err(e) => {
            tex.state = TextureState::Failed(format!("{e:#}"));
            return;
        }
    };
    let formats = support.map_or(CompressedImageFormats::NONE, |s| s.0);
    tex.progress = Arc::new(crate::loading::Counter::default());
    let progress = Arc::clone(&tex.progress);
    let job = std::thread::Builder::new()
        .name("sightline-map-textures".into())
        .spawn(move || read_textures(&glb, &vpks, &map_name, formats, &progress));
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

fn finish_reading(
    mut tex: ResMut<MapTextures>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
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
    let material_handles = std::mem::take(&mut read.set).upload(&mut images, &mut materials);
    tex.by_primitive = read
        .primitives
        .iter()
        .map(|(p, m)| (*p, material_handles[*m].clone()))
        .collect();
    read.coverage.seconds = tex.started.map_or(0.0, |s| s.elapsed().as_secs_f64());
    let c = &read.coverage;
    info!(
        "map textures: {}/{} primitives ({} unresolved, {} of them ambiguous; {} aggregates; {} without colour), {} materials, {} textures ({:.1} MiB), {} skipped, {:.1} s",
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

fn make_material(texture: Handle<Image>, s: &Surface) -> StandardMaterial {
    let [r, g, b] = s.tint.map(|c| c as f32);
    StandardMaterial {
        base_color: Color::srgb(r, g, b),
        base_color_texture: Some(texture),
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
fn apply_textures(
    mut commands: Commands,
    view: Res<SceneView>,
    tex: Res<MapTextures>,
    added: Query<(), Added<MapPrimitive>>,
    prims: Query<(
        Entity,
        &MapPrimitive,
        &MeshMaterial3d<StandardMaterial>,
        Option<&Untextured>,
    )>,
) {
    if !view.is_changed() && !tex.is_changed() && added.is_empty() {
        return;
    }
    for (e, p, current, original) in &prims {
        let want = if view.textures {
            tex.by_primitive.get(p)
        } else {
            None
        };
        match (want, original) {
            (Some(h), None) => {
                commands
                    .entity(e)
                    .insert((Untextured(current.0.clone()), MeshMaterial3d(h.clone())));
            }
            (Some(h), Some(_)) if current.0 != *h => {
                commands.entity(e).insert(MeshMaterial3d(h.clone()));
            }
            (None, Some(o)) => {
                commands
                    .entity(e)
                    .insert(MeshMaterial3d(o.0.clone()))
                    .remove::<Untextured>();
            }
            _ => {}
        }
    }
}

/// The background half: names → materials → texture mips.
fn read_textures(
    glb: &Path,
    vpks: &[PathBuf; 2],
    map: &str,
    formats: CompressedImageFormats,
    progress: &crate::loading::Counter,
) -> Result<Read_> {
    let json = gltf_json(glb)?;
    let doc = gltf::Gltf::from_slice_without_validation(&json)
        .with_context(|| format!("reading {}", glb.display()))?;
    let lib = Library::open(&[&vpks[0], &vpks[1]]).context("opening CS2's VPKs")?;
    let mut r = Resolver::new(&lib);
    let mut out = Read_ {
        set: MaterialSet::default(),
        primitives: Vec::new(),
        coverage: Coverage::default(),
    };
    // Without the world, fragments fall back to their model's materials.
    match r.read_world(map) {
        Ok(n) => out.coverage.aggregates = n,
        Err(e) => warn!("map textures: reading the world of {map}: {e}"),
    }
    progress.set_total(doc.meshes().len());
    for mesh in doc.meshes() {
        progress.tick();
        let count = mesh.primitives().len();
        let c = &mut out.coverage;
        c.primitives += count;
        let paths = match r.resolve(mesh.name().unwrap_or_default(), count) {
            Resolved::Materials(paths) => paths,
            Resolved::Ambiguous(_) => {
                c.unresolved += count;
                c.ambiguous += count;
                continue;
            }
            Resolved::Unresolved(_) => {
                c.unresolved += count;
                continue;
            }
        };
        for (i, path) in paths.iter().enumerate() {
            match out.set.add(&mut r, &lib, path, formats) {
                Some(at) => {
                    out.primitives.push((
                        MapPrimitive {
                            mesh: mesh.index() as u32,
                            primitive: i as u32,
                        },
                        at,
                    ));
                    out.coverage.textured += 1;
                }
                None => {
                    debug!(
                        "map textures: {} draws {path}, which has no colour texture",
                        mesh.name().unwrap_or_default()
                    );
                    out.coverage.no_texture += 1;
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

/// The GPU format for a Source 2 texture format, as sRGB colour.
fn gpu_format(f: u8) -> Option<TextureFormat> {
    Some(match f {
        format::DXT1 => TextureFormat::Bc1RgbaUnormSrgb,
        format::DXT5 => TextureFormat::Bc3RgbaUnormSrgb,
        format::BC7 => TextureFormat::Bc7RgbaUnormSrgb,
        format::RGBA8888 => TextureFormat::Rgba8UnormSrgb,
        format::BGRA8888 => TextureFormat::Bgra8UnormSrgb,
        _ => return None,
    })
}

/// A texture's mips from the largest within [`MAX_TEXTURE`] down; `None`
/// when it is skipped.
fn read_texture(
    lib: &Library,
    path: &str,
    formats: CompressedImageFormats,
) -> Result<Option<TextureData>> {
    let Some(bytes) = lib.read(path)? else {
        bail!("not in the VPKs");
    };
    let tex = Texture::parse(&bytes)?;
    let Some(gpu) = gpu_format(tex.format).filter(|f| formats.supports(*f)) else {
        return Ok(None);
    };
    let level = tex.level_within(MAX_TEXTURE);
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

    #[test]
    fn formats_are_srgb_colour() {
        assert_eq!(
            gpu_format(format::DXT1),
            Some(TextureFormat::Bc1RgbaUnormSrgb)
        );
        assert_eq!(
            gpu_format(format::BC7),
            Some(TextureFormat::Bc7RgbaUnormSrgb)
        );
        assert_eq!(
            gpu_format(format::BGRA8888),
            Some(TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(gpu_format(format::ATI2N), None, "normal maps aren't colour");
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
        let m = make_material(Handle::default(), &s);
        assert_eq!(m.alpha_mode, AlphaMode::Mask(0.3));
        assert_eq!(m.cull_mode, None);
        assert_eq!(m.base_color, Color::srgb(1.0, 0.5, 0.0));
        let opaque = make_material(
            Handle::default(),
            &Surface {
                alpha: Alpha::Opaque,
                double_sided: false,
                ..s
            },
        );
        assert_eq!(opaque.cull_mode, Some(Face::Back));
        assert_eq!(opaque.alpha_mode, AlphaMode::Opaque);
    }
}
