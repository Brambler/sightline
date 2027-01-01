//! The map, players and weapons lit and shown as CS2 does it: the map's own
//! baked light, sun, sky, fog, tone curve and colour lookup table, read from
//! its VPKs (`sightline_source2::environment`, research §41).
//!
//! Everything is one material, [`MapLook`], whose shader
//! (`map_look/map_look.wesl`) goes from the colour texture to the colour on
//! screen in one pass. So the viewport, the key preview, the Angles tiles
//! and add-on pictures all look alike, and no camera needs HDR, shadow maps
//! or a post pass. What lights a mesh is in its [`MeshTag`] ([`Tag`]): its
//! object's tint and the light probe volume it stands in, or its lightmap.
//!
//! `map_textures` reads a [`Light`] on its background thread together with
//! the textures and turns it into [`SceneLight`]. A map without lightmaps
//! has none, and then everything keeps Bevy's `StandardMaterial` and the
//! plain lights of `scene`.

use bevy::asset::{AssetPath, RenderAssetUsages, embedded_asset, embedded_path};
use bevy::camera::visibility::{NoFrustumCulling, VisibilitySystems};
use bevy::image::{
    CompressedImageFormats, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor,
};
use bevy::math::{Mat4, UVec4, Vec3, Vec4};
use bevy::mesh::{MeshTag, MeshVertexAttribute, MeshVertexBufferLayoutRef, VertexFormat};
use bevy::pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin};
use bevy::prelude::{
    AlphaMode, App, Asset, Assets, Commands, Component, Cuboid, Entity, Handle, Image,
    IntoScheduleConfigs, Mesh, Mesh3d, MeshMaterial3d, Name, Plugin, PostUpdate, ResMut, Resource,
    TransformSystems, TypePath,
};
use bevy::render::erased_render_asset::{ExtractedAssets, prepare_erased_assets};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AsBindGroup, AsBindGroupShaderType, BlendComponent, BlendFactor, BlendOperation, BlendState,
    Extent3d, Face, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension, WgpuFeatures,
};
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::shader::ShaderRef;
use sightline_core::coords;
use sightline_core::quat::QEulerAngles;
use sightline_source2::environment::{
    Environment, GradientFog, PostProcessing, ProbeVolume, ToneCurve, volume_around, volume_at,
};
use sightline_source2::look::{
    Blend, Layer, Look, Metal, Occlusion, Paint, Recolor, SAME, Tinting,
};
use sightline_source2::material::{Alpha, Material as SourceMaterial};
use sightline_source2::mesh_names::Library;
use sightline_source2::texture::{Texture, format};

/// The vertices' painted colour (`COLOR_0`), on the map meshes that have any.
/// An attribute of its own, so the plain material doesn't show it.
pub const ATTRIBUTE_PAINT: MeshVertexAttribute =
    MeshVertexAttribute::new("Map_Paint", 988_540_917_233, VertexFormat::Unorm8x4);

/// The blend paint (`TEXCOORD4`): how much of the second layer shows in x, how
/// softly in w.
pub const ATTRIBUTE_BLEND: MeshVertexAttribute =
    MeshVertexAttribute::new("Map_Blend", 988_540_917_234, VertexFormat::Unorm8x4);

/// Longest side of the baked light kept. It is smooth, and half of its full
/// size is a quarter of the memory.
const MAX_IRRADIANCE: usize = 4096;
/// Longest side of the baked sun shadows kept: their full size, which their
/// edges need.
const MAX_SHADOWS: usize = 8192;

/// Whether smooth and metal surfaces of the map mirror its cube maps and the
/// sun. Off, nothing for it is read and no shader has any of it.
pub const SHINE: bool = true;
/// Longest side of a cube map's face kept. The game has 256, for mirrors
/// smoother than nearly all of a map's surfaces.
const MAX_CUBE: usize = 64;
const GAME_CUBE: f32 = 256.0;

/// A model lights from the volume it is in, or one this close (Source units).
pub const REACH: f64 = 128.0;

mod bodies;
mod table;

pub use bodies::{Rod, Throws, rods_of};

pub struct MapLookPlugin;

impl Plugin for MapLookPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "map_look/map_look.wesl");
        embedded_asset!(app, "map_look/sky.wesl");
        app.add_plugins((
            MaterialPlugin::<MapLook>::default(),
            MaterialPlugin::<SkyLook>::default(),
        ))
        .init_resource::<SceneLight>()
        .add_systems(
            PostUpdate,
            bodies::write
                .after(TransformSystems::Propagate)
                .after(VisibilitySystems::VisibilityPropagate),
        );
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(
                Render,
                sort_by_kind
                    .in_set(RenderSystems::PrepareAssets)
                    .before(prepare_erased_assets::<MeshMaterial3d<MapLook>>),
            );
        }
    }
}

/// Bevy fills its sets of textures in the order new materials come, which is
/// a hash's, and draws each pipeline in each set for itself. On a Mac a set
/// holds 64 textures, so a map has many, and materials of all kinds in each
/// make many more draws than the same materials in order.
fn sort_by_kind(mut new: ResMut<ExtractedAssets<MeshMaterial3d<MapLook>>>) {
    if !new.extracted.is_empty() {
        new.extracted.sort_by_key(|(_, m)| m.kind());
    }
}

// ---- What a mesh carries ----

/// What lights a mesh and its object's tint, packed into its `MeshTag`:
/// 7 bits per sRGB channel, then 10 bits for the light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tag {
    /// sRGB, 0 to 1.
    pub tint: [f32; 3],
    pub light: LitBy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LitBy {
    /// `lamps`: lamps may be near (`table::Lamps`).
    Lightmap { lamps: bool },
    /// A volume of [`SceneLight::volumes`].
    Volume(usize),
    /// The same, for a wall or floor of an outdated map: probes stand a good
    /// step apart and the nearest can be inside the wall, where it is dark, so
    /// each point takes the light one probe in front of it.
    InFrontOf(usize),
    /// Nothing baked is near: an even light.
    Even,
}

/// The value for [`LitBy::Even`], the largest of the 10 bits.
const EVEN: u32 = 1023;
/// Added to a volume's value for [`LitBy::InFrontOf`].
const IN_FRONT: u32 = 1024;
/// The value for a lightmap with lamps.
const LAMPS: u32 = 1022;

/// White, in an even light.
impl Default for Tag {
    fn default() -> Self {
        Self {
            tint: [1.0; 3],
            light: LitBy::Even,
        }
    }
}

impl Tag {
    pub fn pack(self) -> MeshTag {
        let [r, g, b] = self
            .tint
            .map(|c| (c.clamp(0.0, 1.0) * 127.0).round() as u32);
        let light = match self.light {
            LitBy::Lightmap { lamps: false } => 0,
            LitBy::Lightmap { lamps: true } => LAMPS,
            LitBy::Volume(i) if i < LAMPS as usize - 1 => i as u32 + 1,
            LitBy::InFrontOf(i) if i < LAMPS as usize - 1 => (i as u32 + 1) | IN_FRONT,
            LitBy::Volume(_) | LitBy::InFrontOf(_) | LitBy::Even => EVEN,
        };
        MeshTag::new(r | g << 7 | b << 14 | light << 21)
    }
}

// ---- The material ----

/// See the module's top. Built by [`SceneLight::material`].
#[derive(Asset, AsBindGroup, TypePath, Clone, Debug)]
#[data(0, MapLookUniform, binding_array(10))]
#[bindless(index_table(range(0..15)))]
#[bind_group_data(MapLookKey)]
pub struct MapLook {
    #[texture(1)]
    #[sampler(2)]
    color: Option<Handle<Image>>,
    #[texture(3)]
    /// The second layer's colour, or a one-layer material's roughness.
    color2: Option<Handle<Image>>,
    #[texture(4)]
    masks: Option<Handle<Image>>,
    #[texture(5)]
    irradiance: Option<Handle<Image>>,
    #[texture(6)]
    shadows: Option<Handle<Image>>,
    #[texture(7)]
    volumes: Option<Handle<Image>>,
    #[texture(8, dimension = "3d")]
    probes: Option<Handle<Image>>,
    #[texture(9, dimension = "3d")]
    probe_shadows: Option<Handle<Image>>,
    #[texture(10, dimension = "3d")]
    #[sampler(11)]
    lut: Option<Handle<Image>>,
    /// The second layer's masks, or a one-layer material's occlusion.
    #[texture(12)]
    masks2: Option<Handle<Image>>,
    /// Everybody who throws a shadow (`bodies`).
    #[texture(13)]
    bodies: Handle<Image>,
    /// What shines mirrors these. A dull material of a rare kind has them too
    /// ([`SceneLight::material`]).
    #[texture(14, dimension = "cube_array")]
    cubes: Option<Handle<Image>>,
    uniform: MapLookUniform,
    alpha: AlphaMode,
    double_sided: bool,
    modulate: bool,
    overlay: bool,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MapLookKey {
    double_sided: bool,
    modulate: bool,
    overlay: bool,
    shine: bool,
}

impl MapLook {
    /// Materials of one kind share a pipeline. The see-through ones, which are
    /// few, come last; before that what shines is kept apart from the rest.
    fn kind(&self) -> (u8, bool, bool, bool, bool) {
        let alpha = match self.alpha {
            AlphaMode::Opaque => 0,
            AlphaMode::Mask(_) => 1,
            _ => 2,
        };
        let k = MapLookKey::from(self);
        (alpha, !k.shine, k.double_sided, k.modulate, k.overlay)
    }
}

impl From<&MapLook> for MapLookKey {
    fn from(m: &MapLook) -> Self {
        Self {
            double_sided: m.double_sided,
            modulate: m.modulate,
            overlay: m.overlay,
            shine: m.cubes.is_some(),
        }
    }
}

/// Must match `MapLook` in the shader, which says what each is.
#[derive(Clone, Copy, Debug, Default, ShaderType)]
pub struct MapLookUniform {
    source_from_world: Mat4,
    uv_a: Vec4,
    uv_b: Vec4,
    uv2_a: Vec4,
    uv2_b: Vec4,
    plain: [Vec4; 3],
    tinted: [Vec4; 3],
    plain2: [Vec4; 3],
    tinted2: [Vec4; 3],
    mask: Vec4,
    layers: Vec4,
    occlusion: Vec4,
    occlusion2: Vec4,
    heights: Vec4,
    blend: Vec4,
    paint: Vec4,
    to_sun: Vec4,
    sun_color: Vec4,
    sun_channel: Vec4,
    ambient: Vec4,
    fog_color: Vec4,
    fog: Vec4,
    fog_height: Vec4,
    fog_top: Vec4,
    tone_a: Vec4,
    tone_b: Vec4,
    misc: Vec4,
    /// `table::Lamps`' grid.
    lamps: Vec4,
    lamp_cells: UVec4,
    across: [Vec4; 2],
    flags: UVec4,
}

const MASKED: u32 = 1;
const UNLIT: u32 = 2;
const BLEND: u32 = 4;
const MODULATE: u32 = 8;
const OCCLUSION: u32 = 16;
const OCCLUSION_IN_MASKS: u32 = 32;
const OCCLUSION_TEXTURE: u32 = 64;
const COLORIZE: u32 = 128;
const LUT: u32 = 256;
const RECOLOR: u32 = 512;
const RED_MASK: u32 = 1024;
const LAYER2: u32 = 2048;
const BY_HEIGHT: u32 = 4096;
const BY_MASK: u32 = 8192;
const PAINT_BY_ALPHA: u32 = 16384;
const PAINT_PLAIN: u32 = 32768;
const NO_BODIES: u32 = 65536;
const ROUGH_TEXTURE: u32 = 131072;
const METAL_IN_COLOR: u32 = 262144;
const METAL_IN_MASKS: u32 = 524288;
const SHINES: u32 = 1048576;

impl AsBindGroupShaderType<MapLookUniform> for MapLook {
    fn as_bind_group_shader_type(&self, _: &RenderAssets<GpuImage>) -> MapLookUniform {
        self.uniform
    }
}

fn embedded(path: std::path::PathBuf) -> ShaderRef {
    ShaderRef::Path(AssetPath::from_path_buf(path).with_source("embedded"))
}

impl Material for MapLook {
    fn vertex_shader() -> ShaderRef {
        embedded(embedded_path!("map_look/map_look.wesl"))
    }

    fn fragment_shader() -> ShaderRef {
        embedded(embedded_path!("map_look/map_look.wesl"))
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        for (attribute, location, def) in [
            (ATTRIBUTE_PAINT, 8, "MAP_PAINT"),
            (ATTRIBUTE_BLEND, 9, "MAP_BLEND"),
        ] {
            if layout.0.contains(attribute.id) {
                let own = layout
                    .0
                    .get_layout(&[attribute.at_shader_location(location)])?;
                if let Some(buffer) = descriptor.vertex.buffers.first_mut() {
                    buffer.attributes.extend(own.attributes);
                }
                descriptor.vertex.shader_defs.push(def.into());
            }
        }
        if key.bind_group_data.shine {
            descriptor.vertex.shader_defs.push("SHINE".into());
            if let Some(fragment) = &mut descriptor.fragment {
                fragment.shader_defs.push("SHINE".into());
            }
        }
        descriptor.primitive.cull_mode = (!key.bind_group_data.double_sided).then_some(Face::Back);
        if key.bind_group_data.overlay
            && let Some(depth) = &mut descriptor.depth_stencil
        {
            // Nearer is larger here. The first number is VRF's.
            depth.bias.constant = OVERLAY_BIAS;
            depth.bias.slope_scale = OVERLAY_SLOPE;
        }
        if key.bind_group_data.modulate
            && let Some(fragment) = &mut descriptor.fragment
        {
            // 2 × what it draws × what is there.
            let twice = BlendComponent {
                src_factor: BlendFactor::Dst,
                dst_factor: BlendFactor::Src,
                operation: BlendOperation::Add,
            };
            for target in fragment.targets.iter_mut().flatten() {
                target.blend = Some(BlendState {
                    color: twice,
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                });
            }
        }
        Ok(())
    }
}

// ---- The sky ----

/// The map's sky: a cube around the map that is far away wherever the camera
/// stands.
#[derive(Asset, AsBindGroup, TypePath, Clone, Debug)]
pub struct SkyLook {
    #[uniform(0)]
    uniform: SkyUniform,
    #[texture(1, dimension = "cube")]
    #[sampler(2)]
    sky: Handle<Image>,
    #[texture(3, dimension = "3d")]
    #[sampler(4)]
    lut: Handle<Image>,
}

#[derive(Clone, Copy, Debug, Default, ShaderType)]
pub struct SkyUniform {
    /// World direction to the sky texture's.
    sky_from_world: Mat4,
    tint: Vec4,
    tone_a: Vec4,
    tone_b: Vec4,
    misc: Vec4,
    flags: UVec4,
}

impl Material for SkyLook {
    fn vertex_shader() -> ShaderRef {
        embedded(embedded_path!("map_look/sky.wesl"))
    }

    fn fragment_shader() -> ShaderRef {
        embedded(embedded_path!("map_look/sky.wesl"))
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Seen from the inside, always at the far end of the depth range.
        descriptor.primitive.cull_mode = None;
        if let Some(depth) = &mut descriptor.depth_stencil {
            depth.depth_write_enabled = Some(false);
        }
        Ok(())
    }
}

/// The sky's entity.
#[derive(Component)]
pub struct MapSky;

// ---- Reading ----

/// A texture's bytes, ready for the GPU.
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mips: u32,
    pub cube: bool,
    pub format: TextureFormat,
    pub data: Vec<u8>,
}

impl Pixels {
    /// One texel without light.
    fn dark() -> Self {
        Self {
            width: 1,
            height: 1,
            depth: 1,
            mips: 1,
            cube: false,
            format: TextureFormat::Rgba16Float,
            data: vec![0; 8],
        }
    }
}

/// What the GPU can take.
#[derive(Clone, Copy, Debug)]
pub struct Gpu {
    pub formats: CompressedImageFormats,
    /// Block-compressed volume textures, which light probes are.
    pub volumes: bool,
    pub max_side: usize,
}

impl Gpu {
    pub fn new(
        formats: CompressedImageFormats,
        features: Option<WgpuFeatures>,
        max_side: u32,
    ) -> Self {
        Self {
            formats,
            volumes: features
                .is_some_and(|f| f.contains(WgpuFeatures::TEXTURE_COMPRESSION_BC_SLICED_3D)),
            max_side: max_side as usize,
        }
    }
}

/// A map's light, read on the background thread.
pub struct Light {
    env: Environment,
    irradiance: Pixels,
    shadows: Option<Pixels>,
    probes: Option<Pixels>,
    probe_shadows: Option<Pixels>,
    /// The cube maps surfaces mirror, and the light in each.
    cubes: Option<(Pixels, Vec<f32>)>,
    sky: Option<(Pixels, Vec3)>,
    post: PostProcessing,
}

impl Light {
    /// Map `map`'s light, or why there is none. What a map lacks besides its
    /// lightmap is left out, with a line in `notes`.
    /// Without `lightmaps` they aren't read, for a map they don't fit.
    /// `game` is CS2's `csgo` folder.
    pub fn read(
        lib: &Library,
        game: &std::path::Path,
        map: &str,
        gpu: Gpu,
        lightmaps: bool,
        notes: &mut Vec<String>,
    ) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let mut errors = Vec::new();
        let mut env = Environment::read(lib, map, &mut errors)?;
        env.read_sky_map(game, &mut errors);
        notes.extend(errors.into_iter().map(|(p, e)| format!("{p}: {e}")));
        let maps = env
            .lightmaps
            .as_ref()
            .context("the map has no lightmaps Sightline can read")?;
        let irradiance = if lightmaps {
            light_texture(lib, &maps.irradiance, gpu, MAX_IRRADIANCE)
                .with_context(|| format!("reading {}", maps.irradiance))?
        } else {
            Pixels::dark()
        };
        let mut optional = |path: Option<&String>, max: usize| {
            let path = path?;
            light_texture(lib, path, gpu, max)
                .map_err(|e| notes.push(format!("{path}: {e:#}")))
                .ok()
        };
        let shadows = optional(maps.shadows.as_ref().filter(|_| lightmaps), MAX_SHADOWS);
        let probes = optional(env.probe_atlas.as_ref(), gpu.max_side);
        let probe_shadows = optional(env.probe_shadows.as_ref(), gpu.max_side);
        let cubes = env.cube_maps.as_ref().filter(|_| SHINE).and_then(|path| {
            read_cubes(lib, path, gpu)
                .map_err(|e| notes.push(format!("{path}: {e:#}")))
                .ok()
        });
        let sky = env.sky.as_ref().and_then(|s| {
            read_sky(lib, s, gpu)
                .map_err(|e| notes.push(format!("{}: {e:#}", s.material)))
                .ok()
        });
        let post = env
            .post_processing
            .as_ref()
            .and_then(|path| {
                let read = || PostProcessing::parse(&lib.read(path)?.unwrap_or_default());
                read().map_err(|e| notes.push(format!("{path}: {e}"))).ok()
            })
            .unwrap_or(PostProcessing {
                tone: ToneCurve::default(),
                lut: None,
            });
        Ok(Self {
            env,
            irradiance,
            shadows,
            probes,
            probe_shadows,
            cubes,
            sky,
            post,
        })
    }

    pub fn env(&self) -> &Environment {
        &self.env
    }

    /// Texture bytes to upload.
    pub fn bytes(&self) -> usize {
        [
            Some(&self.irradiance),
            self.shadows.as_ref(),
            self.probes.as_ref(),
            self.probe_shadows.as_ref(),
            self.cubes.as_ref().map(|c| &c.0),
            self.sky.as_ref().map(|s| &s.0),
        ]
        .into_iter()
        .flatten()
        .map(|p| p.data.len())
        .sum()
    }
}

/// A light texture's mips from the largest within `max` down, as stored.
fn light_texture(lib: &Library, path: &str, gpu: Gpu, max: usize) -> anyhow::Result<Pixels> {
    use anyhow::{Context as _, bail};
    let bytes = lib.read(path)?.context("not in the VPKs")?;
    let tex = Texture::parse(&bytes)?;
    let format = match tex.format {
        format::BC6H => TextureFormat::Bc6hRgbUfloat,
        format::BC7 => TextureFormat::Bc7RgbaUnorm,
        format::ATI2N => TextureFormat::Bc5RgUnorm,
        format::ATI1N => TextureFormat::Bc4RUnorm,
        format::DXT1 => TextureFormat::Bc1RgbaUnorm,
        format::RGBA16161616F => TextureFormat::Rgba16Float,
        format::RGBA8888 => TextureFormat::Rgba8Unorm,
        f => bail!("texture format {f}"),
    };
    if !gpu.formats.supports(format) {
        bail!("the graphics card can't read {format:?}");
    }
    if tex.is_volume() && tex.is_block_compressed() && !gpu.volumes {
        bail!("the graphics card can't read compressed volume textures");
    }
    let level = tex.level_within(max.min(gpu.max_side));
    let (w, h, d) = tex.mip_dims(level);
    if tex.is_block_compressed() && (w % 4 != 0 || h % 4 != 0) {
        bail!("{w}x{h} isn't whole blocks");
    }
    let last = u32::from(tex.mips.max(1));
    // Volumes shrink in depth too, which nothing here samples.
    let last = if tex.is_volume() { level + 1 } else { last };
    let mips: Vec<Vec<u8>> = (level..last)
        .map(|l| tex.read_mip(l))
        .collect::<Result<_, _>>()?;
    Ok(Pixels {
        width: w as u32,
        height: h as u32,
        depth: d as u32,
        mips: last - level,
        cube: tex.is_cube(),
        format,
        data: mips.concat(),
    })
}

/// The map's cube maps and the light in each.
fn read_cubes(lib: &Library, path: &str, gpu: Gpu) -> anyhow::Result<(Pixels, Vec<f32>)> {
    use anyhow::ensure;
    let pixels = light_texture(lib, path, gpu, MAX_CUBE)?;
    ensure!(pixels.cube, "not cube maps");
    let start = lib.read_start(path, crate::map_textures::HEADER)?;
    let radiance = Texture::parse(&start.unwrap_or_default())?.radiance;
    Ok((pixels, radiance))
}

/// The sky's texture and tint.
fn read_sky(
    lib: &Library,
    sky: &sightline_source2::environment::Sky,
    gpu: Gpu,
) -> anyhow::Result<(Pixels, Vec3)> {
    use anyhow::{Context as _, ensure};
    let file = lib.read(&sky.material)?.context("not in the VPKs")?;
    let m = SourceMaterial::parse(&file)?;
    let path = m.texture("g_tSkyTexture").context("no sky texture")?;
    let pixels = light_texture(lib, path, gpu, 1024)?;
    ensure!(pixels.cube, "the sky texture isn't a cube");
    let stops = m.float_param("g_flBrightnessExposureBias").unwrap_or(0.0)
        + m.float_param("g_flRenderOnlyExposureBias").unwrap_or(0.0);
    let own = m.vector_param("g_vTint").unwrap_or([1.0; 4]);
    let tint: [f64; 3] = std::array::from_fn(|i| sky.tint[i] * own[i] * stops.exp2());
    Ok((pixels, Vec3::from_array(tint.map(|c| c as f32))))
}

// ---- On the main thread ----

/// The current map's light, on the GPU.
#[derive(Resource, Default)]
pub struct SceneLight {
    ready: Option<Ready>,
}

struct Ready {
    irradiance: Handle<Image>,
    shadows: Option<Handle<Image>>,
    volumes: Option<Handle<Image>>,
    probes: Option<Handle<Image>>,
    probe_shadows: Option<Handle<Image>>,
    lut: Handle<Image>,
    boxes: Vec<ProbeVolume>,
    lamps: table::Lamps,
    bodies: Handle<Image>,
    cubes: Option<Handle<Image>>,
    shared: MapLookUniform,
    sky: Option<Entity>,
}

/// What a material is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// The map, where players' shadows fall.
    Map,
    /// Players and weapons, which throw them and get none.
    Model,
}

/// The exposure a scene's brightness asks for. The game measures it in the
/// frame it draws; Sightline shows every frame at the same one, which the
/// map then bounds.
const EXPOSURE: f64 = 1.0;

/// How far in front of its wall an overlay is drawn, in steps of the depth
/// buffer, and how much more the steeper it is seen.
const OVERLAY_BIAS: i32 = 64;
const OVERLAY_SLOPE: f32 = 1.0;

impl SceneLight {
    /// The probe volume that lights something at `p` (renderer space).
    pub fn lit_by(&self, p: Vec3) -> LitBy {
        let Some(r) = &self.ready else {
            return LitBy::Even;
        };
        let p = coords::world_to_source(p.as_dvec3().to_array());
        volume_at(&r.boxes, p, REACH).map_or(LitBy::Even, LitBy::Volume)
    }

    /// What lights a wall, floor or other piece of an outdated map that fills
    /// the box from `min` to `max` (renderer space).
    pub fn lit_in(&self, min: Vec3, max: Vec3) -> LitBy {
        let Some(r) = &self.ready else {
            return LitBy::Even;
        };
        let mut points: Vec<[f64; 3]> = (0..8)
            .map(|c: usize| Vec3::from_array(std::array::from_fn(|i| [min, max][c >> i & 1][i])))
            .chain([(min + max) / 2.0])
            .map(|p| coords::world_to_source(p.as_dvec3().to_array()))
            .collect();
        let middle = points[8];
        // A corner on the edge of a volume counts as in it.
        for p in &mut points {
            *p = std::array::from_fn(|i| p[i] + (middle[i] - p[i]) * 0.02);
        }
        volume_around(&r.boxes, &points)
            .or_else(|| volume_at(&r.boxes, middle, REACH))
            .map_or(LitBy::Even, LitBy::InFrontOf)
    }

    /// Whether a lamp reaches into the box from `min` to `max` (renderer
    /// space).
    pub fn has_lamps(&self, min: Vec3, max: Vec3) -> bool {
        let corner = |p: Vec3| coords::world_to_source(p.as_dvec3().to_array());
        let (a, b) = (corner(min), corner(max));
        self.ready.as_ref().is_some_and(|r| {
            r.lamps.reach(
                std::array::from_fn(|i| a[i].min(b[i])),
                std::array::from_fn(|i| a[i].max(b[i])),
            )
        })
    }

    /// The texture players' shadows are thrown from, and two directions
    /// square to the sun and to each other.
    fn bodies(&self) -> Option<(&Handle<Image>, [Vec3; 2])> {
        let r = self.ready.as_ref()?;
        Some((&r.bodies, r.shared.across.map(|a| a.truncate())))
    }

    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        self.ready.is_some()
    }

    /// The light of a map without anything in it.
    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self::with_volumes(Vec::new())
    }

    #[cfg(test)]
    pub fn with_volumes(boxes: Vec<ProbeVolume>) -> Self {
        Self {
            ready: Some(Ready {
                irradiance: Handle::default(),
                shadows: None,
                volumes: None,
                probes: None,
                probe_shadows: None,
                lut: Handle::default(),
                boxes,
                lamps: table::Lamps::default(),
                bodies: Handle::default(),
                cubes: None,
                shared: MapLookUniform::default(),
                sky: None,
            }),
        }
    }

    /// Forgets the map's light and takes its sky down.
    pub fn clear(&mut self, commands: &mut Commands) {
        if let Some(sky) = self.ready.take().and_then(|r| r.sky) {
            commands.entity(sky).try_despawn();
        }
    }

    /// Puts `light` on the GPU and the sky into the scene.
    pub fn set(
        &mut self,
        light: Light,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        meshes: &mut Assets<Mesh>,
        skies: &mut Assets<SkyLook>,
    ) {
        self.clear(commands);
        let mut shared = shared(&light);
        let lut = images.add(lut_image(&light.post));
        let sky = light.sky.map(|(pixels, tint)| {
            let turn = light.env.sky.as_ref().map_or(0.0, |s| s.angles[1]);
            let uniform = SkyUniform {
                sky_from_world: sky_from_world(turn),
                tint: tint.extend(1.0),
                tone_a: shared.tone_a,
                tone_b: shared.tone_b,
                misc: shared.misc,
                flags: shared.flags,
            };
            let material = skies.add(SkyLook {
                uniform,
                sky: images.add(image(pixels, ImageAddressMode::ClampToEdge)),
                lut: lut.clone(),
            });
            commands
                .spawn((
                    MapSky,
                    Name::new("Sky"),
                    Mesh3d(meshes.add(Cuboid::from_length(2.0))),
                    MeshMaterial3d(material),
                    NoFrustumCulling,
                ))
                .id()
        });
        let mut add = |p: Pixels| images.add(image(p, ImageAddressMode::ClampToEdge));
        let mut boxes = light.env.probes;
        if light.probes.is_none() || light.probe_shadows.is_none() {
            boxes.clear();
        }
        let lamps = table::Lamps::new(&light.env.lamps, boxes.len());
        shared.lamps = lamps.grid;
        shared.lamp_cells = lamps.cells;
        let mirrors = light
            .cubes
            .as_ref()
            .map_or_else(Default::default, |(_, light_in)| {
                table::Mirrors::new(&light.env.mirrors, light_in)
            });
        if !mirrors.is_empty() {
            share_mirrors(&mut shared, &mirrors, table::mirrors_at(&boxes, &lamps));
        }
        let (irradiance, shadows) = (add(light.irradiance), light.shadows.map(&mut add));
        let (probes, probe_shadows) = (
            light.probes.map(&mut add),
            light.probe_shadows.map(&mut add),
        );
        self.ready = Some(Ready {
            irradiance,
            shadows,
            volumes: (!boxes.is_empty() || !lamps.is_empty() || !mirrors.is_empty())
                .then(|| images.add(table::image(&boxes, &lamps, &mirrors))),
            probes,
            probe_shadows,
            lut,
            boxes,
            lamps,
            bodies: images.add(bodies::image()),
            cubes: light.cubes.filter(|_| !mirrors.is_empty()).map(|(p, _)| {
                let mut cubes = image(p, ImageAddressMode::ClampToEdge);
                if let Some(view) = &mut cubes.texture_view_descriptor {
                    view.dimension = Some(TextureViewDimension::CubeArray);
                }
                images.add(cubes)
            }),
            shared,
            sky,
        });
    }

    /// The material for `look`, once the light is here. `image` gives the
    /// texture at a path, if it could be read.
    pub fn material(
        &self,
        look: &Look,
        on: On,
        image: impl Fn(Option<&String>) -> Option<Handle<Image>>,
    ) -> Option<MapLook> {
        let r = self.ready.as_ref()?;
        let mut u = r.shared;
        let v3 = |v: [f64; 3], w: f64| Vec4::new(v[0] as f32, v[1] as f32, v[2] as f32, w as f32);
        let v4 = |v: [f64; 4]| Vec4::from_array(v.map(|c| c as f32));
        let rows = |m: &Recolor| m.map(v4);
        let mut flags = u.flags.x;
        if on == On::Model {
            flags |= NO_BODIES;
        }

        let base = &look.base;
        let masks = image(base.masks.as_ref());
        // Without its colour texture the upper layer would be white.
        let upper = look.upper.as_ref().and_then(|(l, blend)| {
            let color = image(l.color.as_ref())?;
            Some((l, blend, color, image(l.masks.as_ref())))
        });
        [u.uv_a, u.uv_b] = base.uv.map(|r| v3(r, 0.0));
        u.plain = rows(&base.plain);
        u.tinted = rows(&base.tinted);
        // How much of the object's tint and of the paint each layer takes; a
        // layer whose masks couldn't be read is all inside them.
        let takes = |l: &Layer, masked: bool| {
            let tint = if l.model_tint { look.model_tint } else { 0.0 };
            let paint = match l.painted {
                None => -1.0,
                Some(only_masked) if only_masked && masked => 0.0,
                Some(_) => 1.0,
            };
            let contrast = if masked { l.mask.contrast } else { 0.0 };
            let brightness = if masked { l.mask.brightness } else { 2.0 };
            ([tint, paint], [contrast, brightness])
        };
        let (own, mask) = takes(base, masks.is_some());
        let (own2, mask2) = upper
            .as_ref()
            .map_or((own, mask), |(l, _, _, m)| takes(l, m.is_some()));
        u.layers = v4([own[0], own[1], own2[0], own2[1]]);
        u.mask = v4([mask[0], mask[1], mask2[0], mask2[1]]);
        if base.mask.red {
            flags |= RED_MASK;
        }
        let mut recolors = base.plain != SAME || base.tinted != SAME;

        let mut masks2 = None;
        match &base.occlusion {
            Occlusion::None => {}
            Occlusion::ColorAlpha(levels) => {
                u.occlusion = v3(*levels, 0.0);
                flags |= OCCLUSION;
            }
            Occlusion::MasksBlue(levels) if masks.is_some() => {
                u.occlusion = v3(*levels, 0.0);
                flags |= OCCLUSION | OCCLUSION_IN_MASKS;
            }
            Occlusion::MasksBlue(_) => {}
            Occlusion::Texture(path) => {
                masks2 = image(Some(path)).filter(|_| upper.is_none());
                if masks2.is_some() {
                    flags |= OCCLUSION | OCCLUSION_TEXTURE;
                }
            }
        }
        let mut color2 = None;
        u.blend.w = look.opacity as f32;
        if let Some((l, blend, color, m)) = upper {
            [u.uv2_a, u.uv2_b] = l.uv.map(|r| v3(r, 0.0));
            u.plain2 = rows(&l.plain);
            u.tinted2 = rows(&l.tinted);
            recolors |= l.plain != SAME || l.tinted != SAME;
            if let Occlusion::ColorAlpha(levels) = &l.occlusion {
                u.occlusion2 = v3(*levels, 0.0);
            }
            flags |= LAYER2;
            match blend {
                Blend::Heights {
                    zero,
                    scale,
                    softness,
                    mask_with_height,
                    replace,
                } if masks.is_some() && m.is_some() => {
                    flags |= BY_HEIGHT;
                    u.heights = v4([zero[0], scale[0], zero[1], scale[1]]);
                    u.blend = v4([*softness, *mask_with_height, *replace, look.opacity]);
                }
                Blend::Mask if m.is_some() => flags |= BY_MASK,
                _ => {}
            }
            color2 = Some(color);
            masks2 = m;
        }
        if recolors {
            flags |= RECOLOR;
        }
        u.paint = v3(look.paint_tint, f64::from(u.paint.w));
        let gloss = base.gloss.as_ref().filter(|_| r.cubes.is_some());
        if let Some(g) = gloss {
            flags |= SHINES;
            // Roughness is the texture's value times one number plus another.
            u.uv_b.w = if g.fits { 1.0 } else { g.roughness(0.0) as f32 };
            if g.fits && color2.is_none() {
                color2 = image(Some(&g.normal));
                if color2.is_some() {
                    flags |= ROUGH_TEXTURE;
                    u.uv_a.w = (g.contrast * g.brightness) as f32;
                    u.uv_b.w = ((0.5 - 0.5 * g.contrast) * g.brightness) as f32;
                }
            }
            let mut metal = |of: &Metal, masks: bool| match of {
                Metal::Level(m) => *m as f32,
                Metal::ColorAlpha => {
                    flags |= METAL_IN_COLOR;
                    1.0
                }
                Metal::MasksAlpha if masks => {
                    flags |= METAL_IN_MASKS;
                    1.0
                }
                Metal::MasksAlpha | Metal::Texture(_) => 0.0,
            };
            u.occlusion.w = metal(&g.metal, masks.is_some());
            if let Some(g) = look.upper.as_ref().and_then(|(l, _)| l.gloss.as_ref()) {
                u.uv2_a.w = g.roughness(0.0) as f32;
                u.uv2_b.w = metal(&g.metal, masks2.is_some());
            }
        }
        flags |= match look.paint {
            Paint::Unused => 0,
            Paint::ByAlpha => PAINT_BY_ALPHA,
            Paint::Plain => PAINT_PLAIN,
        };
        if look.tinting == Tinting::Hue {
            flags |= COLORIZE;
        }
        if look.surface.unlit {
            flags |= UNLIT;
        }
        let alpha = match look.surface.alpha {
            _ if look.modulate => {
                flags |= MODULATE;
                AlphaMode::Blend
            }
            Alpha::Opaque => AlphaMode::Opaque,
            Alpha::Mask(c) => {
                flags |= MASKED;
                u.misc.x = c as f32;
                AlphaMode::Mask(c as f32)
            }
            Alpha::Blend => {
                flags |= BLEND;
                AlphaMode::Blend
            }
        };
        u.flags.x = flags;
        let overlay = look.overlay || matches!(alpha, AlphaMode::Blend);
        // Whoever has the cube maps is drawn by the shader that can shine, and
        // each kind of material times each shader is a group of its own, which
        // costs the processor (research §41.11). So only the kind that fills the
        // picture has a shader without it; the few pixels of the others cost
        // the graphics card less than their groups would.
        let common = alpha == AlphaMode::Opaque
            && on == On::Map
            && !(look.surface.double_sided || look.modulate || overlay);
        Some(MapLook {
            color: image(base.color.as_ref()),
            color2,
            masks,
            irradiance: Some(r.irradiance.clone()),
            shadows: r.shadows.clone(),
            volumes: r.volumes.clone(),
            probes: r.probes.clone(),
            probe_shadows: r.probe_shadows.clone(),
            lut: Some(r.lut.clone()),
            masks2,
            bodies: r.bodies.clone(),
            cubes: r.cubes.clone().filter(|_| gloss.is_some() || !common),
            uniform: u,
            alpha,
            double_sided: look.surface.double_sided,
            modulate: look.modulate,
            // Everything see-through too, which changes nothing there: it is drawn
            // one by one from far to near, faster the fewer kinds there are.
            overlay,
        })
    }
}

/// What every material of the map shares.
fn shared(light: &Light) -> MapLookUniform {
    let env = &light.env;
    let v = |c: [f64; 3], w: f64| Vec4::new(c[0] as f32, c[1] as f32, c[2] as f32, w as f32);
    let (to_sun, sun_color, sun_channel) = env.sun.map_or(Default::default(), |s| {
        let [pitch, yaw, roll] = s.angles;
        let along = coords::source_forward(QEulerAngles::new(pitch, yaw, roll));
        let to_sun = coords::source_dir_to_world(along.map(|c| -c));
        let mut channel = Vec4::ZERO;
        if let (Some(i), Some(_)) = (s.shadow_channel, &light.shadows) {
            channel[usize::from(i)] = 1.0;
        }
        let widening = (s.width / 2.0).to_radians().tan();
        (v(to_sun, widening), v(s.color, 0.0), channel)
    });
    let (fog_color, fog, fog_height) = fog(env.fog.as_ref());
    let (tone_a, tone_b) = tone(&light.post.tone);
    let exposure = env.exposure.bound(EXPOSURE) * light.post.tone.exposure_bias.exp2() * 2.8;
    let side = light.post.lut.as_ref().map_or(2, |(side, _)| *side);
    let reach = coords::source_len_to_world(crate::scene::HULL_RADIUS) as f32;
    MapLookUniform {
        source_from_world: source_from_world(),
        to_sun,
        sun_color,
        sun_channel,
        // Half the sun: about what de_nuke's and de_inferno's open shade gets.
        ambient: (sun_color * 0.25).max(Vec4::splat(0.2)),
        fog_color,
        fog,
        fog_height,
        fog_top: env.highest_start.map_or(Vec4::ZERO, fog_top),
        tone_a,
        tone_b,
        misc: Vec4::new(0.0, exposure as f32, side as f32, reach),
        across: across(to_sun.truncate()).map(|a| a.extend(0.0)),
        flags: UVec4::new(if light.post.lut.is_some() { LUT } else { 0 }, 0, 0, 0),
        ..Default::default()
    }
}

/// Where the shader finds the boxes with cube maps, in numbers `MapLook` in
/// the shader has to spare: the grid's corner, one over its cells' size, its
/// cells each way (ten bits each), the rows the boxes and the grid begin at,
/// and how many of the game's mips are left out.
fn share_mirrors(u: &mut MapLookUniform, m: &table::Mirrors, row: usize) {
    [u.ambient.w, u.across[0].w, u.across[1].w] = m.grid.truncate().to_array();
    u.sun_color.w = m.grid.w;
    u.flags.y = m.cells[0] | m.cells[1] << 10 | m.cells[2] << 20;
    u.flags.z = row as u32;
    u.flags.w = (row + m.box_rows()) as u32;
    u.paint.w = (GAME_CUBE / MAX_CUBE as f32).log2();
}

/// Two directions square to `v` and to each other; any two if it is none.
fn across(v: Vec3) -> [Vec3; 2] {
    let (a, b) = v.try_normalize().unwrap_or(Vec3::Y).any_orthonormal_pair();
    [a, b]
}

/// Renderer space (metres) to Source space (units), as a matrix.
fn source_from_world() -> Mat4 {
    let at = |p: [f64; 3]| Vec3::from_array(coords::world_to_source(p).map(|c| c as f32));
    let zero = at([0.0; 3]);
    let axis = |i: usize| {
        let mut p = [0.0; 3];
        p[i] = 1.0;
        (at(p) - zero).extend(0.0)
    };
    Mat4::from_cols(axis(0), axis(1), axis(2), zero.extend(1.0))
}

/// A direction in renderer space to the sky's, which is turned by `yaw`
/// degrees.
fn sky_from_world(yaw: f64) -> Mat4 {
    let axis = |i: usize| {
        let mut p = [0.0; 3];
        p[i] = 1.0;
        let [x, y, z] = coords::world_dir_to_source(p);
        let (sin, cos) = yaw.to_radians().sin_cos();
        let turned = [x * cos + y * sin, y * cos - x * sin, z];
        Vec3::from_array(turned.map(|c| c as f32)).extend(0.0)
    };
    Mat4::from_cols(axis(0), axis(1), axis(2), Vec4::W)
}

/// Fog colour and opacity, then its distance and height terms over renderer
/// distances and positions.
fn fog(fog: Option<&GradientFog>) -> (Vec4, Vec4, Vec4) {
    let none = Vec4::new(0.0, 0.0, 0.0, 1.0);
    let Some(f) = fog else {
        return (Vec4::ZERO, Vec4::new(0.0, 1.0, 1.0, 1.0), none);
    };
    let unit = coords::source_len_to_world(1.0);
    let scale = 1.0 / (f.end - f.start);
    let height = f.heights.map_or(none, |[full, clear]| {
        let scale = 1.0 / (full - clear);
        let up = coords::source_dir_to_world([0.0, 0.0, 1.0]);
        Vec3::from_array(up.map(|c| (c * scale / unit) as f32)).extend((-clear * scale) as f32)
    });
    (
        Vec3::from_array(f.color.map(|c| c as f32)).extend(f.opacity as f32),
        Vec4::new(
            (scale / unit) as f32,
            (-f.start * scale) as f32,
            f.exponent as f32,
            f.height_exponent as f32,
        ),
        height,
    )
}

/// How far above the highest player start a camera sees the map's fog as it
/// is, and over how many units more it goes (Source units). Players climb a
/// few hundred units above where they start, and a follow camera at most 500
/// above them.
const FOG_ROOM: f64 = 1000.0;
const FOG_FADE: f64 = 1000.0;

/// Sightline's own choice, not the game's: a map's fog is made for cameras
/// where players are, and lies over everything from high above. So it goes as
/// the camera rises: 0 at [`FOG_ROOM`] above the highest `start`, 1 where none
/// is left, as a term over renderer positions.
fn fog_top(start: f64) -> Vec4 {
    let up = coords::source_dir_to_world([0.0, 0.0, 1.0]);
    let per_unit = 1.0 / (coords::source_len_to_world(1.0) * FOG_FADE);
    Vec3::from_array(up.map(|c| (c * per_unit) as f32))
        .extend((-(start + FOG_ROOM) / FOG_FADE) as f32)
}

/// The curve's numbers as the shader wants them:
/// `(x(ax + b) + c) / (x(ax + d) + e) - f`, times `g`, for `x` up to `white`.
fn tone(t: &ToneCurve) -> (Vec4, Vec4) {
    let d = t.toe_strength;
    let a = [
        t.shoulder,
        t.linear_angle * t.linear_strength,
        d * t.toe_num,
        t.linear_strength,
    ];
    let b = [
        d * t.toe_denom,
        t.toe_num / t.toe_denom,
        1.0 / t.at_white(),
        t.white,
    ];
    (
        Vec4::from_array(a.map(|c| c as f32)),
        Vec4::from_array(b.map(|c| c as f32)),
    )
}

fn clamped() -> ImageSamplerDescriptor {
    sampler(ImageAddressMode::ClampToEdge)
}

fn sampler(mode: ImageAddressMode) -> ImageSamplerDescriptor {
    ImageSamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        address_mode_w: mode,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..Default::default()
    }
}

fn image(p: Pixels, mode: ImageAddressMode) -> Image {
    let three = p.depth > 1 && !p.cube;
    let mut out = Image::new_uninit(
        Extent3d {
            width: p.width,
            height: p.height,
            depth_or_array_layers: p.depth,
        },
        if three {
            TextureDimension::D3
        } else {
            TextureDimension::D2
        },
        p.format,
        RenderAssetUsages::RENDER_WORLD,
    );
    out.texture_descriptor.mip_level_count = p.mips;
    if p.cube {
        // Source stores all six faces of a mip together.
        out.data_order = bevy::render::render_resource::TextureDataOrder::MipMajor;
        out.texture_view_descriptor = Some(TextureViewDescriptor {
            dimension: Some(TextureViewDimension::Cube),
            ..Default::default()
        });
    }
    out.data = Some(p.data);
    out.sampler = ImageSampler::Descriptor(sampler(mode));
    out
}

/// The lookup table, or one that changes nothing.
fn lut_image(post: &PostProcessing) -> Image {
    let (side, data) = post.lut.clone().unwrap_or_else(|| {
        let corner = |i: u32| (0..3).map(move |c| ((i >> c) & 1) as u8 * 255);
        (2, (0..8).flat_map(|i| corner(i).chain([255])).collect())
    });
    let mut out = Image::new_uninit(
        Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: side,
        },
        TextureDimension::D3,
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    out.data = Some(data);
    out.sampler = ImageSampler::Descriptor(clamped());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_holds_the_tint_and_the_light() {
        let tag = |tint, light| Tag { tint, light }.pack().value;
        let baked = |lamps| LitBy::Lightmap { lamps };
        assert_eq!(tag([1.0; 3], baked(false)), 0x1f_ffff);
        assert_eq!(tag([0.0; 3], baked(true)), 1022 << 21);
        assert_eq!(tag([0.0, 0.0, 0.0], LitBy::Volume(0)), 1 << 21);
        assert_eq!(tag([1.0, 0.0, 0.0], LitBy::Volume(4)), 127 | 5 << 21);
        assert_eq!(tag([0.0, 1.0, 0.0], LitBy::Even), 127 << 7 | 1023 << 21);
        // More volumes than fit: even light, never a wrong volume.
        assert_eq!(tag([0.0; 3], LitBy::Volume(1021)), 1023 << 21);
        assert_eq!(tag([0.0; 3], LitBy::Volume(1020)), 1021 << 21);
        // The shader takes the volume from the low ten bits.
        let front = tag([1.0; 3], LitBy::InFrontOf(1020)) >> 21;
        assert_eq!((front & 1023, front / IN_FRONT), (1021, 1));
        assert_eq!(tag([0.0; 3], LitBy::InFrontOf(1021)), 1023 << 21);
    }

    #[test]
    fn a_wall_of_an_outdated_map_takes_the_volume_it_is_mostly_in() {
        let volume = |maxs: [f64; 3], size| ProbeVolume {
            handshake: 0,
            origin: [0.0; 3],
            yaw: 0.0,
            mins: [0.0; 3],
            maxs,
            size: [size; 3],
            atlas: [0; 3],
        };
        let light = SceneLight::with_volumes(vec![
            volume([1000.0, 100.0, 100.0], 10),
            volume([400.0, 100.0, 100.0], 100),
        ]);
        let lit = |a: [f64; 3], b: [f64; 3]| {
            let [a, b] =
                [a, b].map(|p| Vec3::from_array(coords::source_to_world(p).map(|c| c as f32)));
            light.lit_in(a.min(b), a.max(b))
        };
        // Its middle is in the fine one, its far end isn't.
        let wall = lit([0.0; 3], [700.0, 100.0, 100.0]);
        assert_eq!(wall, LitBy::InFrontOf(0));
        // One that fills the fine volume to its edges is in it.
        assert_eq!(lit([0.0; 3], [400.0, 100.0, 100.0]), LitBy::InFrontOf(1));
        // Outside, but near: the nearest.
        let near = lit([1010.0, 0.0, 0.0], [1020.0, 10.0, 10.0]);
        assert_eq!(near, LitBy::InFrontOf(0));
        let far = REACH + 1100.0;
        assert_eq!(lit([far; 3], [far + 10.0; 3]), LitBy::Even);
    }

    #[test]
    fn matrices_say_what_coords_says() {
        let m = source_from_world();
        for p in [[0.0; 3], [1.0, -2.0, 3.5], [-40.0, 12.0, 0.25]] {
            let want = coords::world_to_source(p);
            let got = m.transform_point3(Vec3::from_array(p.map(|c| c as f32)));
            for i in 0..3 {
                assert!((f64::from(got[i]) - want[i]).abs() < 1e-3, "{p:?}");
            }
        }
        // A sky turned by 90 degrees shows at its left what was in front.
        let left = coords::source_dir_to_world([0.0, 1.0, 0.0]);
        let seen = sky_from_world(90.0).transform_vector3(Vec3::from_array(left.map(|c| c as f32)));
        assert!((seen - Vec3::X).length() < 1e-6, "{seen}");
    }

    #[test]
    fn fog_grows_with_distance_and_falls_with_height() {
        let f = GradientFog {
            color: [0.2, 0.3, 0.4],
            opacity: 0.5,
            start: 1000.0,
            end: 5000.0,
            exponent: 2.0,
            heights: Some([0.0, 400.0]),
            height_exponent: 1.5,
        };
        let (color, d, h) = fog(Some(&f));
        assert_eq!(color.w, 0.5);
        let at = |units: f64| coords::source_len_to_world(units) as f32 * d.x + d.y;
        assert!(at(1000.0).abs() < 1e-5 && (at(5000.0) - 1.0).abs() < 1e-5);
        let height = |z: f64| {
            let p = coords::source_to_world([123.0, -55.0, z]).map(|c| c as f32);
            h.dot(Vec3::from_array(p).extend(1.0))
        };
        assert!((height(0.0) - 1.0).abs() < 1e-5 && height(400.0).abs() < 1e-5);
        // No fog: no opacity.
        assert_eq!(fog(None).0.w, 0.0);
    }

    #[test]
    fn fog_goes_only_high_above_where_players_start() {
        let left = |start: f64, z: f64| {
            let p = coords::source_to_world([500.0, -70.0, z]).map(|c| c as f32);
            fog_top(start).dot(Vec3::from_array(p).extend(1.0))
        };
        for start in [-400.0, 160.0, 11_700.0] {
            assert!(left(start, start - 300.0) < 0.0, "whole among players");
            assert!(left(start, start + 999.0) < 0.0);
            assert!((left(start, start + 1500.0) - 0.5).abs() < 1e-3);
            assert!((left(start, start + 2000.0) - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn the_curves_numbers_give_the_curve() {
        let t = ToneCurve::default();
        let (a, b) = tone(&t);
        for x in [0.0f32, 0.1, 0.5, 1.0, 3.0] {
            let v = (x * 2.8).min(b.w);
            let got = ((v * (a.x * v + a.y) + a.z) / (v * (a.x * v + a.w) + b.x) - b.y) * b.z;
            assert!((f64::from(got) - t.apply(f64::from(x))).abs() < 1e-5, "{x}");
        }
    }

    #[test]
    fn without_a_lookup_table_colours_stay() {
        let i = lut_image(&PostProcessing {
            tone: ToneCurve::default(),
            lut: None,
        });
        let data = i.data.unwrap();
        assert_eq!(data.len(), 2 * 2 * 2 * 4);
        assert_eq!(&data[4..8], &[255, 0, 0, 255]);
        assert_eq!(&data[16..20], &[0, 0, 255, 255]);
    }

    #[test]
    fn the_shader_has_the_same_flags() {
        let shader = include_str!("map_look/map_look.wesl");
        for (name, value) in [
            ("NO_BODIES", NO_BODIES),
            ("ROUGH_TEXTURE", ROUGH_TEXTURE),
            ("METAL_IN_COLOR", METAL_IN_COLOR),
            ("METAL_IN_MASKS", METAL_IN_MASKS),
            ("SHINES", SHINES),
        ] {
            let line = format!("const {name}: u32 = {value}u;");
            assert!(shader.contains(&line), "{line}");
        }
    }

    /// A one-layer material of the map with a roughness texture.
    fn glossy() -> Look {
        let textures = ["g_tColor1", "g_tHeight1", "g_tNormal1"];
        let mut look = SourceMaterial {
            shader: "csgo_environment.vfx".into(),
            textures: textures.map(|t| (t.into(), t.into())).to_vec(),
            ..Default::default()
        }
        .look(&mut |_| [0.2; 3])
        .unwrap();
        let gloss = look.base.gloss.as_mut().unwrap();
        (gloss.contrast, gloss.brightness) = (2.0, 0.5);
        look
    }

    #[test]
    fn new_materials_come_sorted_by_kind() {
        use bevy::ecs::system::RunSystemOnce;
        let mut light = SceneLight::for_tests();
        light.ready.as_mut().unwrap().cubes = Some(Handle::default());
        let all = |_: Option<&String>| Some(Handle::default());
        let shiny = light.material(&glossy(), On::Map, all).unwrap();
        let plain = MapLook {
            cubes: None,
            ..shiny.clone()
        };
        let with = |alpha, double_sided| MapLook {
            alpha,
            double_sided,
            ..plain.clone()
        };
        // As a hash gives them: nothing in its place.
        let mixed = [
            with(AlphaMode::Blend, false),
            plain.clone(),
            shiny.clone(),
            with(AlphaMode::Mask(0.5), false),
            with(AlphaMode::Opaque, true),
            shiny.clone(),
            with(AlphaMode::Mask(0.3), false),
            plain.clone(),
        ];
        let mut store = Assets::default();
        let new = ExtractedAssets::<MeshMaterial3d<MapLook>> {
            extracted: mixed.map(|m| (store.add(m.clone()).id(), m)).to_vec(),
            ..Default::default()
        };
        let mut world = bevy::prelude::World::new();
        world.insert_resource(new);
        world.run_system_once(sort_by_kind).unwrap();
        let new = &world
            .resource::<ExtractedAssets<MeshMaterial3d<MapLook>>>()
            .extracted;
        let told: Vec<_> = new
            .iter()
            .map(|(_, m)| match m.alpha {
                AlphaMode::Opaque if m.cubes.is_some() => "shiny",
                AlphaMode::Opaque if m.double_sided => "double",
                AlphaMode::Opaque => "plain",
                AlphaMode::Mask(_) => "holes",
                _ => "blend",
            })
            .collect();
        let want = [
            "shiny", "shiny", "plain", "plain", "double", "holes", "holes", "blend",
        ];
        assert_eq!(told, want);
    }

    #[test]
    fn what_mirrors_brings_its_roughness_and_metal() {
        let mut light = SceneLight::for_tests();
        let all = |_: Option<&String>| Some(Handle::default());
        let dull = light.material(&glossy(), On::Map, all).unwrap();
        assert!(dull.color2.is_none() && dull.cubes.is_none());
        let shines = |m: &MapLook| MapLookKey::from(m).shine;
        assert!(
            !shines(&dull),
            "a map without cube maps has nothing to mirror"
        );

        light.ready.as_mut().unwrap().cubes = Some(Handle::default());
        let m = light.material(&glossy(), On::Map, all).unwrap();
        assert!(shines(&m) && m.color2.is_some());
        let flags = m.uniform.flags.x;
        assert_eq!(flags & ROUGH_TEXTURE, ROUGH_TEXTURE);
        assert_eq!(flags & (METAL_IN_COLOR | METAL_IN_MASKS), METAL_IN_MASKS);
        // As `Gloss::roughness`: ((0.6 - 0.5) x 2 + 0.5) x 0.5.
        let rough = 0.6 * m.uniform.uv_a.w + m.uniform.uv_b.w;
        assert!((rough - 0.35).abs() < 1e-6, "{rough}");
        assert_eq!(m.uniform.occlusion.w, 1.0);

        // Its roughness couldn't be read: rough, not a mirror.
        let but = |t: Option<&String>| t.filter(|t| *t != "g_tNormal1").map(|_| Handle::default());
        let m = light.material(&glossy(), On::Map, but).unwrap();
        assert_eq!(m.uniform.flags.x & ROUGH_TEXTURE, 0);
        assert_eq!((m.uniform.uv_a.w, m.uniform.uv_b.w), (0.0, 1.0));
        // Without gloss a map with cube maps is what one without them is.
        let mut look = glossy();
        look.base.gloss = None;
        let m = light.material(&look, On::Map, all).unwrap();
        assert!(!shines(&m) && m.color2.is_none());
        assert_eq!(m.uniform.flags.x, dull.uniform.flags.x);
    }

    #[test]
    fn only_the_common_kind_is_drawn_by_two_shaders() {
        let mut light = SceneLight::for_tests();
        light.ready.as_mut().unwrap().cubes = Some(Handle::default());
        let all = |_: Option<&String>| Some(Handle::default());
        let kinds = |change: &dyn Fn(&mut Look), on| {
            let of = |shiny: bool| {
                let mut look = glossy();
                change(&mut look);
                if !shiny {
                    look.base.gloss = None;
                }
                let m = light.material(&look, on, all).unwrap();
                assert_eq!(m.uniform.flags.x & SHINES != 0, shiny);
                m.kind()
            };
            if of(true) == of(false) { 1 } else { 2 }
        };
        assert_eq!(kinds(&|_| (), On::Map), 2);
        assert_eq!(kinds(&|_| (), On::Model), 1);
        assert_eq!(kinds(&|l| l.surface.double_sided = true, On::Map), 1);
        assert_eq!(kinds(&|l| l.surface.alpha = Alpha::Mask(0.5), On::Map), 1);
        assert_eq!(kinds(&|l| l.surface.alpha = Alpha::Blend, On::Map), 1);
        assert_eq!(kinds(&|l| l.overlay = true, On::Map), 1);
    }

    #[test]
    fn two_layers_mirror_with_a_roughness_each() {
        let mut light = SceneLight::for_tests();
        light.ready.as_mut().unwrap().cubes = Some(Handle::default());
        let mut look = glossy();
        let mut upper = look.base.clone();
        for (l, brightness) in [(&mut look.base, 0.6), (&mut upper, 1.8)] {
            let g = l.gloss.as_mut().unwrap();
            (g.fits, g.contrast, g.brightness) = (false, 0.0, brightness);
        }
        upper.gloss.as_mut().unwrap().metal = Metal::Level(0.0);
        look.upper = Some((upper, Blend::Paint));
        let all = |_: Option<&String>| Some(Handle::default());
        let u = light.material(&look, On::Map, all).unwrap().uniform;
        assert_eq!(u.flags.x & (ROUGH_TEXTURE | LAYER2), LAYER2);
        assert!((u.uv_b.w - 0.3).abs() < 1e-6 && (u.uv2_a.w - 0.9).abs() < 1e-6);
        assert_eq!((u.occlusion.w, u.uv2_b.w), (1.0, 0.0));
    }

    #[test]
    fn the_shader_finds_the_boxes_from_spare_numbers() {
        let b = sightline_source2::environment::Mirror {
            origin: [-3000.0, 500.0, 70.0],
            yaw: 0.0,
            mins: [-100.0; 3],
            maxs: [500.0, 100.0, 300.0],
            cube: 0,
            level: 0,
        };
        let m = table::Mirrors::new(&[b], &[]);
        let mut u = MapLookUniform::default();
        share_mirrors(&mut u, &m, 40);
        // What `mirrored` in the shader does.
        let corner = Vec3::new(u.ambient.w, u.across[0].w, u.across[1].w);
        let cells = [0, 10, 20].map(|by| u.flags.y >> by & 1023);
        assert_eq!(cells, m.cells);
        let cell = (Vec3::new(-2501.0, 599.0, 369.0) - corner) * u.sun_color.w;
        assert!((0..3).all(|i| cell[i] >= 0.0 && (cell[i] as u32) < cells[i]));
        assert_eq!((u.flags.z, u.flags.w), (40, 41));
        // 64 of the game's 256 texels: two mips fewer.
        assert_eq!(u.paint.w, 2.0);
    }
}
