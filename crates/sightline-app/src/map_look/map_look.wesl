// The map, players and weapons, lit and shown as CS2 does it (research §41):
// colour texture × tints × (baked light + sun × baked shadow), fog, then the
// map's tone curve and colour lookup table. Everything happens in this one
// pass, so every camera shows the same picture.
//
// The game's textures and numbers are in Source space; `source_from_world`
// comes from `sightline_core::coords` and is the only conversion here.

import bevy_pbr::render::{
    forward_io::{Vertex, decompress_vertex},
    mesh_bindings::mesh,
    mesh_functions,
    mesh_view_bindings::view,
    skinning,
    view_transformations::position_world_to_clip,
};

@if(BINDLESS)
import bevy_render::bindless::{
    bindless_samplers_filtering, bindless_textures_2d, bindless_textures_3d,
};
@if(BINDLESS && SHINE)
import bevy_render::bindless::bindless_textures_cube_array;

// Must match `MapLookUniform` in map_look.rs.
struct MapLook {
    source_from_world: mat4x4<f32>,
    // Texture coordinates of the first and second layer: xyz · (u, v, 1).
    uv_a: vec4<f32>,
    uv_b: vec4<f32>,
    uv2_a: vec4<f32>,
    uv2_b: vec4<f32>,
    // Recolouring outside the tint mask and inside it: rows over (r, g, b, 1).
    plain: array<vec4<f32>, 3>,
    tinted: array<vec4<f32>, 3>,
    plain2: array<vec4<f32>, 3>,
    tinted2: array<vec4<f32>, 3>,
    // Contrast and brightness of each layer's mask.
    mask: vec4<f32>,
    // Each layer: how much of the object's tint it takes; its paint: -1 never,
    // 0 where the mask is, 1 everywhere.
    layers: vec4<f32>,
    // Occlusion levels of each layer: lowest, highest, exponent.
    occlusion: vec4<f32>,
    occlusion2: vec4<f32>,
    // Height zero point and scale of the first layer, then the second.
    heights: vec4<f32>,
    // Softness, how much the height masks, how much is replaced; the opacity.
    blend: vec4<f32>,
    // Multiplies the paint.
    paint: vec4<f32>,
    // Towards the sun, renderer space; how much a shadow's edge widens with
    // the distance to what throws it.
    to_sun: vec4<f32>,
    sun_color: vec4<f32>,
    // Picks the sun's channel of the baked shadow textures.
    sun_channel: vec4<f32>,
    // Light where there is neither a lightmap nor a probe volume.
    ambient: vec4<f32>,
    // rgb: colour; a: opacity.
    fog_color: vec4<f32>,
    // Distance scale and offset, exponent, height exponent.
    fog: vec4<f32>,
    // Height term: xyz · position + w.
    fog_height: vec4<f32>,
    // How much of the fog is gone where the camera is: xyz · position + w.
    fog_top: vec4<f32>,
    // The tone curve's numbers, see `display`.
    tone_a: vec4<f32>,
    tone_b: vec4<f32>,
    // Alpha cutoff, exposure, lookup table side, half a player's width.
    misc: vec4<f32>,
    // The lamps' grid: its corner and one over its cells' size; its cells and
    // the row of the table the lamps begin at.
    lamps: vec4<f32>,
    lamp_cells: vec4<u32>,
    // Two directions square to the sun and to each other, renderer space.
    across: array<vec4<f32>, 2>,
    // In y to w: the cells of the grid of boxes that mirror a cube map, ten
    // bits each way, and the rows of the table the boxes and the grid begin at.
    flags: vec4<u32>,
}
// What shines has its numbers where the ones above have room (`w`): uv_a and
// uv_b what the roughness texture is multiplied by and gets added, uv2_a the
// second layer's roughness, occlusion and uv2_b how much of each layer's metal
// mask counts; ambient and across the corner of the boxes' grid, sun_color one
// over its cells' size; paint how many of the cube maps' mips aren't there.

const MASKED: u32 = 1u;
const UNLIT: u32 = 2u;
const BLEND: u32 = 4u;
const MODULATE: u32 = 8u;
const OCCLUSION: u32 = 16u;
const OCCLUSION_IN_MASKS: u32 = 32u;
const OCCLUSION_TEXTURE: u32 = 64u;
const COLORIZE: u32 = 128u;
const LUT: u32 = 256u;
const RECOLOR: u32 = 512u;
const RED_MASK: u32 = 1024u;
const LAYER2: u32 = 2048u;
const BY_HEIGHT: u32 = 4096u;
const BY_MASK: u32 = 8192u;
const PAINT_BY_ALPHA: u32 = 16384u;
const PAINT_PLAIN: u32 = 32768u;
const NO_BODIES: u32 = 65536u;
const ROUGH_TEXTURE: u32 = 131072u;
const METAL_IN_COLOR: u32 = 262144u;
const METAL_IN_MASKS: u32 = 524288u;
const SHINES: u32 = 1048576u;

// Light: the lightmap, else a probe volume, else the ambient colour.
const NO_VOLUME: u32 = 1023u;
// The lightmap, and lamps may be near.
const LIGHTMAP_AND_LAMPS: u32 = 1022u;
// Added to a volume: light from one probe in front of the surface.
const IN_FRONT: u32 = 1024u;

// The darkest a surface gets (see `lift_black`), as linear light. In maps'
// light maps nothing lies between 0 and nearly twice this where players look
// (research §41).
const DARKEST: f32 = 0.03;

// The textures, bindless where the GPU can (so the whole map is one set of
// draws) and bound one by one where it can't.
//
// A material is read through a pointer (`look`), never copied: weaker GPUs
// would fetch all of its 700 bytes for every pixel and vertex.
@if(BINDLESS) {
struct MapLookBindings {
    look: u32,            // 0
    color: u32,           // 1
    color_sampler: u32,   // 2
    color2: u32,          // 3
    masks: u32,           // 4
    irradiance: u32,      // 5
    shadows: u32,         // 6
    volumes: u32,         // 7
    probes: u32,          // 8
    probe_shadows: u32,   // 9
    lut: u32,             // 10
    clamped: u32,         // 11
    masks2: u32,          // 12
    bodies: u32,          // 13
    cubes: u32,           // 14
}
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<storage> indices: array<MapLookBindings>;
@group(constants::MATERIAL_BIND_GROUP) @binding(10) var<storage> looks: array<MapLook>;

fn color_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(bindless_textures_2d[indices[slot].color],
        bindless_samplers_filtering[indices[slot].color_sampler], uv, view.mip_bias);
}
fn color2_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(bindless_textures_2d[indices[slot].color2],
        bindless_samplers_filtering[indices[slot].color_sampler], uv, view.mip_bias);
}
fn masks_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(bindless_textures_2d[indices[slot].masks],
        bindless_samplers_filtering[indices[slot].color_sampler], uv, view.mip_bias);
}
fn masks2_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(bindless_textures_2d[indices[slot].masks2],
        bindless_samplers_filtering[indices[slot].color_sampler], uv, view.mip_bias);
}
fn irradiance_at(slot: u32, uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(bindless_textures_2d[indices[slot].irradiance],
        bindless_samplers_filtering[indices[slot].clamped], uv, 0.0).rgb;
}
fn shadows_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(bindless_textures_2d[indices[slot].shadows],
        bindless_samplers_filtering[indices[slot].clamped], uv, 0.0);
}
fn volume_row(slot: u32, column: i32, row: i32) -> vec4<f32> {
    return textureLoad(bindless_textures_2d[indices[slot].volumes], vec2(column, row), 0);
}
fn body_texel(slot: u32, column: u32, row: u32) -> vec4<f32> {
    return textureLoad(bindless_textures_2d[indices[slot].bodies], vec2(column, row), 0);
}
fn probes_size(slot: u32) -> vec3<f32> {
    return vec3<f32>(textureDimensions(bindless_textures_3d[indices[slot].probes]));
}
fn probes_at(slot: u32, at: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(bindless_textures_3d[indices[slot].probes],
        bindless_samplers_filtering[indices[slot].clamped], at, 0.0).rgb;
}
fn probe_shadows_at(slot: u32, at: vec3<f32>) -> vec4<f32> {
    return textureSampleLevel(bindless_textures_3d[indices[slot].probe_shadows],
        bindless_samplers_filtering[indices[slot].clamped], at, 0.0);
}
fn lut_at(slot: u32, at: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(bindless_textures_3d[indices[slot].lut],
        bindless_samplers_filtering[indices[slot].clamped], at, 0.0).rgb;
}
@if(SHINE)
fn cubes_at(slot: u32, towards: vec3<f32>, cube: i32, level: f32) -> vec3<f32> {
    return textureSampleLevel(bindless_textures_cube_array[indices[slot].cubes],
        bindless_samplers_filtering[indices[slot].clamped], towards, cube, level).rgb;
}
}
@else {
@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> the_look: MapLook;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var t_color: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var s_color: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var t_color2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var t_masks: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var t_irradiance: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(6) var t_shadows: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(7) var t_volumes: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(8) var t_probes: texture_3d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(9) var t_probe_shadows: texture_3d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(10) var t_lut: texture_3d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(11) var s_clamped: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(12) var t_masks2: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(13) var t_bodies: texture_2d<f32>;
@if(SHINE)
@group(constants::MATERIAL_BIND_GROUP) @binding(14) var t_cubes: texture_cube_array<f32>;

fn color_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(t_color, s_color, uv, view.mip_bias);
}
fn color2_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(t_color2, s_color, uv, view.mip_bias);
}
fn masks_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(t_masks, s_color, uv, view.mip_bias);
}
fn masks2_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleBias(t_masks2, s_color, uv, view.mip_bias);
}
fn irradiance_at(slot: u32, uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(t_irradiance, s_clamped, uv, 0.0).rgb;
}
fn shadows_at(slot: u32, uv: vec2<f32>) -> vec4<f32> {
    return textureSampleLevel(t_shadows, s_clamped, uv, 0.0);
}
fn volume_row(slot: u32, column: i32, row: i32) -> vec4<f32> {
    return textureLoad(t_volumes, vec2(column, row), 0);
}
fn body_texel(slot: u32, column: u32, row: u32) -> vec4<f32> {
    return textureLoad(t_bodies, vec2(column, row), 0);
}
fn probes_size(slot: u32) -> vec3<f32> {
    return vec3<f32>(textureDimensions(t_probes));
}
fn probes_at(slot: u32, at: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(t_probes, s_clamped, at, 0.0).rgb;
}
fn probe_shadows_at(slot: u32, at: vec3<f32>) -> vec4<f32> {
    return textureSampleLevel(t_probe_shadows, s_clamped, at, 0.0);
}
fn lut_at(slot: u32, at: vec3<f32>) -> vec3<f32> {
    return textureSampleLevel(t_lut, s_clamped, at, 0.0).rgb;
}
@if(SHINE)
fn cubes_at(slot: u32, towards: vec3<f32>, cube: i32, level: f32) -> vec3<f32> {
    return textureSampleLevel(t_cubes, s_clamped, towards, cube, level).rgb;
}
}

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    // First layer in xy, second in zw.
    @location(2) uv: vec4<f32>,
    @location(3) lightmap_uv: vec2<f32>,
    // rgb: painted on the vertices; a: the second layer's paint.
    @location(4) paint: vec4<f32>,
    // rgb: the object's tint; a: the second layer's softness paint.
    @location(5) tint: vec4<f32>,
    // Material slot, probe volume.
    @location(6) @interpolate(flat) ids: vec2<u32>,
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

@vertex
fn vertex(
    packed: Vertex,
    @if(MAP_PAINT) @location(8) paint: vec4<f32>,
    @if(MAP_BLEND) @location(9) blend: vec4<f32>,
) -> Varyings {
    var out: Varyings;
    // `packed.instance_index` everywhere: naga issue 2416, as in Bevy's mesh.wesl.
    let v = decompress_vertex(packed, packed.instance_index);
@if(SKINNED)
    let world_from_local = skinning::skin_model(v.joint_indices, v.joint_weights, packed.instance_index);
@else
    let world_from_local = mesh_functions::get_world_from_local(packed.instance_index);

@if(VERTEX_NORMALS && SKINNED)
    out.normal = skinning::skin_normals(world_from_local, v.normal);
@if(VERTEX_NORMALS && !SKINNED)
    out.normal = mesh_functions::mesh_normal_local_to_world(v.normal, packed.instance_index);

    let world = mesh_functions::mesh_position_local_to_world(world_from_local, vec4(v.position, 1.0));
    out.world = world.xyz;
    out.position = position_world_to_clip(world.xyz);

    let tag = mesh_functions::get_tag(packed.instance_index);
    let tint = srgb_to_linear(vec3<f32>(vec3(tag, tag >> 7u, tag >> 14u) & vec3(127u)) / 127.0);
    let slot = mesh[packed.instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
    out.ids = vec2(slot, tag >> 21u);

@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
@if(VERTEX_UVS_A)
    out.uv = vec4(
        dot(look.uv_a.xyz, vec3(v.uv, 1.0)), dot(look.uv_b.xyz, vec3(v.uv, 1.0)),
        dot(look.uv2_a.xyz, vec3(v.uv, 1.0)), dot(look.uv2_b.xyz, vec3(v.uv, 1.0)),
    );
@if(VERTEX_UVS_B)
    out.lightmap_uv = v.uv_b;

    var painted = vec3(1.0);
@if(MAP_PAINT) {
    if (look.flags.x & PAINT_BY_ALPHA) != 0u {
        painted = mix(vec3(1.0), paint.rgb, paint.a);
    } else if (look.flags.x & PAINT_PLAIN) != 0u && dot(paint, vec4(1.0)) > 0.0 {
        painted = paint.rgb;
    }
}
    var layers = vec4(0.0);
@if(MAP_BLEND)
    layers = blend;
    out.paint = vec4(painted * look.paint.rgb, layers.x);
    out.tint = vec4(tint, layers.w);
    return out;
}

// Linear scene light to what the screen shows, linear: the "Uncharted 2"
// curve with the map's numbers, then its lookup table over sRGB.
fn display(light: vec3<f32>, slot: u32) -> vec3<f32> {
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    let x = min(light * look.misc.y, vec3(look.tone_b.w));
    let curve = (x * (look.tone_a.x * x + look.tone_a.y) + look.tone_a.z)
        / (x * (look.tone_a.x * x + look.tone_a.w) + look.tone_b.x) - look.tone_b.y;
    let c = saturate(curve * look.tone_b.z);
    if (look.flags.x & LUT) == 0u {
        return c;
    }
    let side = look.misc.z;
    let at = linear_to_srgb(c) * ((side - 1.0) / side) + 0.5 / side;
    return srgb_to_linear(lut_at(slot, at));
}

// Where tints count, from the mask's texel; no contrast and brightness 2 is
// everywhere.
fn mask_of(texel: f32, numbers: vec2<f32>) -> f32 {
    return saturate(((texel - 0.5) * numbers.x + 0.5) * numbers.y);
}

fn recolored(c: vec3<f32>, plain: array<vec4<f32>, 3>, tinted: array<vec4<f32>, 3>, mask: f32) -> vec3<f32> {
    let v = vec4(c, 1.0);
    return mix(
        vec3(dot(plain[0], v), dot(plain[1], v), dot(plain[2], v)),
        vec3(dot(tinted[0], v), dot(tinted[1], v), dot(tinted[2], v)),
        mask,
    );
}

fn leveled(occlusion: f32, levels: vec4<f32>) -> f32 {
    return saturate(mix(levels.x, levels.y, pow(max(occlusion, 1e-4), levels.z)));
}

// How much of the second layer shows: both heights in one range, the second's
// moved by the paint from fully under to fully over (`GetOldBlend` in VRF's
// surface_height_blend.slang, without its softening with distance).
fn height_weight(lower: f32, upper: f32, paint: f32, softness: f32, slot: u32) -> f32 {
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    let factor = saturate(paint * 1.1 - 0.05);
    let soft = clamp(softness + look.blend.x, 1e-4, 1.0);
    let zero = look.heights.xz;
    let scale = look.heights.yw + soft;
    var difference = look.heights.w - soft;
    if difference == 0.0 {
        difference = 1e-4;
    }
    let under = -zero.x * scale.x - (1.0 - zero.y) * scale.y - soft;
    let over = (1.0 - zero.x) * scale.x + zero.y * scale.y;
    let below = (lower - zero.x) * scale.x;
    let above = (upper - zero.y) * difference + mix(under, over, factor);
    let w = max(vec2(below, above) - max(below, above) + soft, vec2(0.0));
    let weight = saturate(w.y / (w.x + w.y + 1e-4) * mix(0.5, upper, look.blend.y) * 2.0);
    return select(0.0, weight, weight > 0.05);
}

// Hue-preserving recolour towards the object's tint.
fn colorize(albedo: vec3<f32>, tint: vec3<f32>, amount: f32) -> vec3<f32> {
    let luminance = vec3(0.2125, 0.7154, 0.0721);
    let hue = normalize(max(tint, vec3(0.001)));
    let luma = dot(albedo, luminance);
    let level = min(luma / dot(hue, luminance), 3.0 * luma * max(tint.x, max(tint.y, tint.z)));
    return saturate(mix(albedo, hue * level, amount));
}

struct Baked {
    light: vec3<f32>,
    // How much of the light in each shadow channel is kept out.
    blocked: vec4<f32>,
}

// Baked light from the probes of volume `row`, at a place and towards a
// normal in Source space, from `ahead` probes in front of it.
fn probe_light(slot: u32, row: i32, place: vec3<f32>, ns: vec3<f32>, ahead: f32) -> Baked {
    // Centre and cosine; one over the size and sine; first probe; probes; the
    // centre's small part (half floats hold neither place nor detail alone).
    let v0 = volume_row(slot, 0, row);
    let v1 = volume_row(slot, 1, row);
    let first = volume_row(slot, 2, row).xyz;
    let count = volume_row(slot, 3, row).xyz;
    let d = place - v0.xyz - volume_row(slot, 4, row).xyz;
    let turned = vec3(d.x * v0.w + d.y * v1.w, d.y * v0.w - d.x * v1.w, d.z);
    let front = vec3(ns.x * v0.w + ns.y * v1.w, ns.y * v0.w - ns.x * v1.w, ns.z) * ahead;
    // Never past the middle of the outermost probes.
    let at = first + clamp((turned * v1.xyz + 0.5) * count + front, vec3(0.5), count - 0.5);

    // Six ambient-cube faces, one under the other: +X +Y +Z -X -Y -Z.
    let weight = ns * ns / dot(ns, ns);
    let face = select(vec3(3.0, 4.0, 5.0), vec3(0.0, 1.0, 2.0), ns >= vec3(0.0));
    let size = probes_size(slot);
    let one = vec3(size.xy, size.z / 6.0);
    let uv = at / one;
    let light = weight.x * probes_at(slot, vec3(uv.xy, (uv.z + face.x) / 6.0))
        + weight.y * probes_at(slot, vec3(uv.xy, (uv.z + face.y) / 6.0))
        + weight.z * probes_at(slot, vec3(uv.xy, (uv.z + face.z) / 6.0));
    return Baked(light, probe_shadows_at(slot, uv));
}

// How much a barn lamp's soft edges let through; 1 is its rectangle's edge
// (`GetBarnLightSoftEdge` in VRF's lighting_barn.slang).
fn soft_edge(at: vec2<f32>, soft: vec2<f32>, round: f32) -> f32 {
    if round == 0.0 {
        let across = saturate((1.0 - at) / max(1.0 - soft, vec2(1e-4)));
        return smoothstep(0.0, 1.0, across.x) * smoothstep(0.0, 1.0, across.y);
    }
    let p = vec2(2.0 / round);
    let q = -0.5 * round;
    let tiny = 1e-20;
    let inner = soft.x * soft.y * pow(max(dot(pow(max(soft.yx * at, vec2(1e-6)), p), vec2(1.0)), tiny), q);
    let outer = pow(max(dot(pow(max(at, vec2(1e-6)), p), vec2(1.0)), tiny), q);
    if inner < outer {
        return 1.0 - smoothstep(inner, outer, 1.0);
    }
    return select(0.0, 1.0, outer > 1.0);
}

// One lamp's light at `place` on a surface facing `n`, both in Source space.
// Its numbers are written by `row` in table.rs.
fn lamp_light(slot: u32, row: i32, place: vec3<f32>, n: vec3<f32>, blocked: vec4<f32>) -> vec3<f32> {
    let t0 = volume_row(slot, 0, row);
    let t1 = volume_row(slot, 1, row);
    let t2 = volume_row(slot, 2, row);
    let t3 = volume_row(slot, 3, row);
    let t4 = volume_row(slot, 4, row);
    let t5 = volume_row(slot, 5, row);
    let t6 = volume_row(slot, 6, row);
    let d = place - t0.xyz - t1.xyz;
    // Along the beam, to its left, up.
    let at = vec3(dot(d, t3.xyz), dot(d, t4.xyz), dot(d, t5.xyz));
    let facing = vec3(dot(n, t3.xyz), dot(n, t4.xyz), dot(n, t5.xyz));
    let slant = vec2(t4.w, t5.w);
    var amount = 1.0;
    var to_lamp = -at;
    if t0.w == 0.0 {
        let wide = 1.0 + t3.w * at.x;
        let across = abs(at.yz - slant * at.x) / wide * t6.xy;
        if at.x <= 0.0 || at.x >= t2.w || max(across.x, across.y) >= 1.0 {
            return vec3(0.0);
        }
        let t7 = volume_row(slot, 7, row);
        to_lamp = -vec3(wide, slant + t3.w * at.yz);
        amount = t7.w / max(dot(to_lamp, to_lamp), t7.w) * soft_edge(across, t7.xy, t7.z);
        let depth = at.x / t2.w * (1.0 + t3.w * t2.w) / wide;
        if t6.z > 0.0 {
            amount *= smoothstep(0.0, 1.0, depth * t6.z);
        }
        if t6.w > 0.0 {
            amount *= smoothstep(0.0, 1.0, (1.0 - depth) * t6.w);
        }
    } else {
        // The angle is measured from the nearest point of the lamp's line.
        let off = vec3(at.x, at.y - clamp(at.y, -t5.w, t5.w), at.z);
        let away = max(length(at), 1e-3);
        amount = saturate(t3.w + t4.w * off.x / max(length(off), 1e-3))
            * smoothstep(0.0, 1.0, t6.x - t6.y * away) * t6.z / max(away * away, t6.z);
    }
    if t1.w >= 0.0 {
        amount *= saturate(1.0 - blocked[u32(t1.w)]);
    }
    return t2.rgb * (amount * saturate(dot(facing, normalize(to_lamp))));
}

// The light of all lamps that reach `place`.
fn lamps_light(slot: u32, place: vec3<f32>, n: vec3<f32>, blocked: vec4<f32>) -> vec3<f32> {
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    let cell = vec3<i32>(floor((place - look.lamps.xyz) * look.lamps.w));
    let cells = vec3<i32>(look.lamp_cells.xyz);
    if any(cell < vec3(0)) || any(cell >= cells) {
        return vec3(0.0);
    }
    let first = i32(look.lamp_cells.w);
    let i = cell.x + cells.x * (cell.y + cells.y * cell.z);
    let named = vec4<u32>(volume_row(slot, i % 64, first + 32 + i / 64));
    var left = named.x | (named.y << 8u) | (named.z << 16u) | (named.w << 24u);
    var light = vec3(0.0);
    while left != 0u {
        light += lamp_light(slot, first + i32(firstTrailingBit(left)), place, n, blocked);
        left &= left - 1u;
    }
    return light;
}

// As in bodies.rs. How far from a body its nearness darkens the baked light,
// metres; the ground plan's cells, metres, and how many it has each way.
const REACH: f32 = 0.9;
const CELL: f32 = 2.0;
const CELLS: u32 = 64u;
// Half the width of a shadow's edge right where it begins, metres.
const EDGE: f32 = 0.02;

// What players and what they hold leave of the sun and of the baked light at
// `p` on a surface facing `n`. A body is rounded rods, laid out in bodies.rs.
fn past_bodies(slot: u32, p: vec3<f32>, n: vec3<f32>, sunny: bool) -> vec2<f32> {
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    // The plan repeats, so a cell's last bits say where it is.
    let seen = vec2(dot(look.across[0].xyz, p), dot(look.across[1].xyz, p));
    let at = vec2<u32>(vec2<i32>(floor(seen / CELL))) & vec2(CELLS - 1u);
    let named = vec4<u32>(body_texel(slot, at.x, at.y));
    var left = named.x | (named.y << 8u) | (named.z << 16u) | (named.w << 24u);
    let to_sun = look.to_sun.xyz;
    // Baked light comes more from above than from all sides alike, so on a
    // floor a body keeps out up to twice its share of the view.
    let weight = 1.0 + saturate(n.y);
    var sun = 1.0;
    var open = 1.0;
    while left != 0u {
        let row = CELLS + firstTrailingBit(left);
        left &= left - 1u;
        let ball = body_texel(slot, 0u, row);
        let more = body_texel(slot, 1u, row);
        // From here to the body's middle, and its nearest point on the ray.
        let to = ball.xyz - p + more.xyz;
        let ahead = max(dot(to, to_sun), 0.0);
        let off = to - to_sun * ahead;
        let wide = ball.w + EDGE + ahead * look.to_sun.w;
        let shaded = sunny && dot(off, off) < wide * wide;
        let near = saturate((ball.w + REACH - length(to)) / REACH);
        if !shaded && near == 0.0 {
            continue;
        }
        var covered = 1.0;
        for (var i = 0u; i < u32(more.w); i++) {
            let start = body_texel(slot, 2u + 2u * i, row);
            let a = to + start.xyz;
            let rod = body_texel(slot, 3u + 2u * i, row).xyz - start.xyz;
            let square = max(dot(rod, rod), 1e-8);
            if shaded {
                // Where the rod and the ray are nearest to each other.
                let slant = dot(rod, to_sun);
                let along = saturate((slant * dot(a, to_sun) - dot(rod, a))
                    / max(square - slant * slant, 1e-8));
                let q = a + rod * along;
                let far = max(dot(q, to_sun), 0.0);
                let edge = EDGE + far * look.to_sun.w;
                sun = min(sun, smoothstep(-edge, edge, length(q - to_sun * far) - start.w));
            }
            if near > 0.0 {
                // A ball at the rod's nearest point keeps out this share.
                let q = a + rod * saturate(-dot(a, rod) / square);
                let r2 = start.w * start.w;
                let d2 = max(dot(q, q), r2);
                covered *= 1.0 - min(weight * saturate(dot(q, n) / sqrt(d2)) * r2 / d2, 1.0);
            }
        }
        open *= mix(1.0, covered, near);
    }
    return vec2(sun, open);
}

// The light that comes to `place` from `towards`, and in w the even light the
// cube map it is from holds towards `n`; all in Source space (`envmap.slang` in
// VRF). `w` is 0 where no box is.
@if(SHINE)
fn mirrored(slot: u32, place: vec3<f32>, towards: vec3<f32>, n: vec3<f32>, rough: f32) -> vec4<f32> {
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    let corner = vec3(look.ambient.w, look.across[0].w, look.across[1].w);
    let cell = vec3<i32>(floor((place - corner) * look.sun_color.w));
    let cells = vec3<i32>((vec3(look.flags.y) >> vec3(0u, 10u, 20u)) & vec3(1023u));
    if any(cell < vec3(0)) || any(cell >= cells) {
        return vec4(0.0);
    }
    let i = cell.x + cells.x * (cell.y + cells.y * cell.z);
    let named = vec4<i32>(volume_row(slot, i % 64, i32(look.flags.w) + i / 64));
    for (var k = 0; k < 4; k++) {
        let one = named[k] - 1;
        if one < 0 {
            break;
        }
        let row = i32(look.flags.z) + one / 16;
        let column = (one % 16) * 4;
        let t0 = volume_row(slot, column, row);
        let t1 = volume_row(slot, column + 1, row);
        let t2 = volume_row(slot, column + 2, row);
        let d = place - t0.xyz;
        let at = vec3(d.x * t0.w + d.y * t1.w, d.y * t0.w - d.x * t1.w, d.z);
        // The first box that holds the place. The last one named may miss it
        // by what half floats hold no finer.
        let slack = select(4.0, 0.0, k < 3 && named[min(k + 1, 3)] > 0);
        if any(at < t1.xyz - slack) || any(at > t2.xyz + slack) {
            continue;
        }
        let r = vec3(towards.x * t0.w + towards.y * t1.w, towards.y * t0.w - towards.x * t1.w, towards.z);
        // Where the ray leaves the box, seen from the box's middle. A ray
        // along a wall meets it far away, not at a division by nothing.
        let along = select(r, vec3(1e-6), abs(r) < vec3(1e-6));
        let walls = max((t1.xyz - at) / along, (t2.xyz - at) / along);
        let hit = normalize(at + r * abs(min(walls.x, min(walls.y, walls.z))));
        let level = max(sqrt(rough) * 5.0 - look.paint.w, 0.0);
        let light = cubes_at(slot, mix(hit, r, rough), i32(t2.w), level);
        return vec4(light, dot(volume_row(slot, column + 3, row), vec4(n, 1.0)));
    }
    return vec4(0.0);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

// Sightline's own choice, not the game's: hollows no player ever looks into
// (behind panelling, between two walls) are baked pitch black, and a follow
// camera can end up in one. What gets less light than `DARKEST` is lit
// faintly from the camera, so its shapes can be told apart; anything lighter
// stays exactly as it is. Closer than a player's eyes can get to a wall
// (`near`), it is lit up to four times as much.
fn lift_black(light: vec3<f32>, n: vec3<f32>, to_camera: vec3<f32>, far: f32, near: f32) -> vec3<f32> {
    let least = DARKEST * clamp(near / max(far, 1e-4), 1.0, 4.0) * (0.25 + 0.75 * abs(dot(n, to_camera)));
    return light + max(0.0, least - max(light.r, max(light.g, light.b)));
}

@fragment
fn fragment(in: Varyings, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let slot = in.ids.x;
@if(BINDLESS)
    let look = &looks[indices[slot].look];
@else
    let look = &the_look;
    let flags = look.flags.x;

    var color = color_at(slot, in.uv.xy);
    let opacity = color.a * look.blend.w;
    // Only in the materials with holes: a shader that may leave a pixel out has
    // to run for the hidden surfaces too, twice the time on Apple's chips.
    @if(MAY_DISCARD) {
        if (flags & MASKED) != 0u && opacity < look.misc.x {
            discard;
        }
    }

    var masks = vec4(1.0);
    if look.mask.x != 0.0 || (flags & (BY_HEIGHT | OCCLUSION_IN_MASKS | METAL_IN_MASKS)) != 0u {
        masks = masks_at(slot, in.uv.xy);
    }
    let mask = mask_of(select(masks.g, masks.r, (flags & RED_MASK) != 0u), look.mask.xy);
    var albedo = color.rgb;
    if (flags & MODULATE) != 0u {
        albedo = linear_to_srgb(albedo);
    }
    if (flags & RECOLOR) != 0u {
        albedo = recolored(albedo, look.plain, look.tinted, mask);
    }
    var occlusion = 1.0;
    if (flags & OCCLUSION) != 0u {
        if (flags & OCCLUSION_TEXTURE) != 0u {
            occlusion = masks2_at(slot, in.uv.xy).r;
        } else {
            occlusion = leveled(select(color.a, masks.b, (flags & OCCLUSION_IN_MASKS) != 0u), look.occlusion);
        }
    }
    @if(SHINE)
    let shines = (flags & SHINES) != 0u;
    @if(SHINE)
    var rough = look.uv_b.w;
    @if(SHINE)
    var metal = look.occlusion.w;
    @if(SHINE) {
        if (flags & ROUGH_TEXTURE) != 0u {
            rough = color2_at(slot, in.uv.xy).b * look.uv_a.w + look.uv_b.w;
        }
        if (flags & METAL_IN_COLOR) != 0u {
            metal *= color.a;
        } else if (flags & METAL_IN_MASKS) != 0u {
            metal *= masks.a;
        }
    }
    // Where the object's tint and the paint count.
    var tinted = mask * look.layers.x;
    var painted = select(max(mask, look.layers.y), 0.0, look.layers.y < 0.0);
    if (flags & LAYER2) != 0u {
        let upper = color2_at(slot, in.uv.zw);
        let masks2 = masks2_at(slot, in.uv.zw);
        let mask2 = mask_of(select(masks2.g, masks2.r, (flags & RED_MASK) != 0u), look.mask.zw);
        var weight = in.paint.a;
        var replace = 1.0;
        if (flags & BY_HEIGHT) != 0u {
            weight = height_weight(masks.r, masks2.r, in.paint.a, in.tint.a, slot);
            replace = look.blend.z;
        } else if (flags & BY_MASK) != 0u {
            let soft = max(in.tint.a, 0.1);
            weight = smoothstep(max(0.0, masks2.r - soft), min(1.0, masks2.r + soft), weight);
        }
        albedo = mix(albedo, recolored(upper.rgb, look.plain2, look.tinted2, mask2), weight * replace);
        if (flags & OCCLUSION) != 0u {
            occlusion = mix(occlusion, leveled(upper.a, look.occlusion2), weight);
        }
        @if(SHINE) {
            rough = mix(rough, look.uv2_a.w, weight);
            metal = mix(metal, masks2.a * look.uv2_b.w, weight);
        }
        tinted = mix(tinted, mask2 * look.layers.z, weight);
        painted = mix(painted, select(max(mask2, look.layers.w), 0.0, look.layers.w < 0.0), weight);
    }
    albedo = max(albedo, vec3(0.0));
    if (flags & COLORIZE) != 0u {
        let lowest = min(in.tint.x, min(in.tint.y, in.tint.z));
        if lowest < 0.999 {
            albedo = colorize(albedo, in.tint.rgb, (1.0 - lowest) * tinted);
        }
    } else {
        albedo *= mix(vec3(1.0), in.tint.rgb, tinted);
    }
    albedo *= mix(vec3(1.0), in.paint.rgb, painted);

    let far = distance(in.world, view.world_position);
    let to_camera = (view.world_position - in.world) / max(far, 1e-4);
    var light = vec3(1.0);
    // What a surface that shines sends on besides.
    @if(SHINE)
    var shine = vec3(0.0);
    if (flags & UNLIT) == 0u {
        let facing = normalize(in.normal);
        let n = select(-facing, facing, front);
        var baked = Baked(look.ambient.rgb, vec4(0.0));
        let volume = in.ids.y & 1023u;
        // Only what probes or lamps light needs its place in Source space.
        var place = vec3(0.0);
        var ns = vec3(0.0);
        var placed = volume != 0u;
        @if(SHINE) {
            placed = placed || shines;
        }
        if placed {
            place = (look.source_from_world * vec4(in.world, 1.0)).xyz;
            ns = normalize((look.source_from_world * vec4(n, 0.0)).xyz);
        }
        if volume == 0u || volume == LIGHTMAP_AND_LAMPS {
            baked = Baked(irradiance_at(slot, in.lightmap_uv), shadows_at(slot, in.lightmap_uv));
        } else if volume != NO_VOLUME {
            baked = probe_light(slot, i32(volume) - 1, place, ns, f32(in.ids.y / IN_FRONT));
        }
        light = baked.light * occlusion;
        @if(SHINE) {
            if shines {
                rough = clamp(rough, 0.05, 1.0);
                metal = saturate(metal);
                let facing_us = saturate(dot(n, to_camera));
                let own = mix(vec3(0.04), albedo, metal);
                // How much a surface sends on of light from all around: Karis' fit
                // of the table the game looks it up in, then what bounces on the
                // surface more than once (`EnvBRDF` in VRF's envmap.slang).
                let k = rough * vec4(-1.0, -0.0275, -0.572, 0.022) + vec4(1.0, 0.0425, 1.04, -0.04);
                let a = min(k.x * k.x, exp2(-9.28 * facing_us)) * k.x + k.y;
                let part = vec2(-1.04, 1.04) * a + k.zw;
                let once = own * part.x + part.y;
                let lost = 1.0 - part.x - part.y;
                let average = own + (1.0 - own) / 21.0;
                let more = once * average / (1.0 - average * lost) * lost;
                // Rough surfaces send light on around their normal.
                let square = rough * rough;
                let smoothness = 1.0 - square;
                let straight = reflect(-to_camera, n);
                let towards = normalize(mix(n, straight, smoothness * (sqrt(smoothness) + square)));
                // Under the lightmap rough non-metals mirror its light.
                let by_map = volume == 0u || volume == LIGHTMAP_AND_LAMPS || in.ids.y >= IN_FRONT;
                let dull = select(0.0, saturate(rough * 10.0 - 2.0) * (1.0 - metal), by_map);
                var around = baked.light;
                if dull < 1.0 {
                    let to = (look.source_from_world * vec4(towards, 0.0)).xyz;
                    let seen = mirrored(slot, place, normalize(to), ns, rough);
                    if seen.w > 0.0 {
                        // Less where less light comes to here than to the cube map.
                        around = mix(seen.rgb * min(luma(baked.light) / seen.w, 1.0), around, dull);
                    }
                }
                shine = (around * once + more * baked.light) * occlusion;
                light *= max(1.0 - once - more, vec3(0.0));
            }
        }
        if volume != 0u {
            light += lamps_light(slot, place, ns, baked.blocked);
        }
        // Not before the lamps: kept through them it slows every pixel down on
        // Apple's chips.
        var sun = saturate(dot(n, look.to_sun.xyz)) * saturate(1.0 - dot(baked.blocked, look.sun_channel));
        if (flags & (NO_BODIES | MODULATE)) == 0u {
            let past = past_bodies(slot, in.world, n, sun > 0.0);
            sun *= past.x;
            light *= past.y;
            @if(SHINE) {
                shine *= past.y;
            }
        }
        @if(SHINE) {
            if shines && sun > 0.0 {
                // The sun's own highlight (`SpecularLighting` in VRF's pbr.slang).
                let half_way = normalize(to_camera + look.to_sun.xyz);
                let nh = saturate(dot(n, half_way));
                let nv = saturate(dot(n, to_camera));
                let nl = saturate(dot(n, look.to_sun.xyz));
                let wide = rough * rough;
                let turn = nh * wide;
                let peak = min(wide / (1.0 - nh * nh + turn * turn), 453.5);
                let s = (rough + 1.0) * (rough + 1.0) / 8.0;
                let hidden = 4.0 * max((nl * (1.0 - s) + s) * (nv * (1.0 - s) + s), 1e-4);
                let own = mix(vec3(0.04), albedo, metal);
                let f = own + (1.0 - own) * pow(1.0 - saturate(dot(to_camera, half_way)), 5.0);
                shine += look.sun_color.rgb * f * (sun * peak * peak / hidden);
            }
        }
        light += look.sun_color.rgb * sun;
        @if(SHINE) {
            if shines {
                // Metal has no colour of its own but what it mirrors.
                shine -= albedo * light * metal;
            }
        }
        light = lift_black(light, n, to_camera, far, look.misc.w);
    }

    // The same all over the picture, so a view from high up skips the fog.
    let above = saturate(dot(look.fog_top, vec4(view.world_position, 1.0)));
    var fogged = 0.0;
    if above < 1.0 {
        fogged = look.fog_color.a * (1.0 - above * above * (3.0 - 2.0 * above))
            * pow(clamp(far * look.fog.x + look.fog.y, 1e-4, 1.0), look.fog.z)
            * pow(clamp(dot(look.fog_height, vec4(in.world, 1.0)), 1e-4, 1.0), look.fog.w);
    }
    if (flags & MODULATE) != 0u {
        // Doubles or darkens what is behind it; mid grey leaves it alone.
        return vec4(mix(vec3(0.5), albedo, saturate(opacity) * (1.0 - fogged)), 1.0);
    }
    var lit = albedo * light;
    @if(SHINE) {
        if shines {
            lit = max(lit + shine, vec3(0.0));
        }
    }
    let shown = display(mix(lit, look.fog_color.rgb, fogged), slot);
    return vec4(shown, select(1.0, saturate(opacity), (flags & BLEND) != 0u));
}
