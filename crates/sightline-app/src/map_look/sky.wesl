// The map's sky: its cube texture × tint, through the same tone curve and
// lookup table as the map (map_look.wesl). Drawn as a box around the camera at
// the far end of the depth range, so it costs only the pixels nothing else
// covers.

import bevy_pbr::render::{
    forward_io::Vertex,
    mesh_view_bindings::view,
};

struct Sky {
    sky_from_world: mat4x4<f32>,
    tint: vec4<f32>,
    tone_a: vec4<f32>,
    tone_b: vec4<f32>,
    misc: vec4<f32>,
    flags: vec4<u32>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> look: Sky;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var t_sky: texture_cube<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var s_sky: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var t_lut: texture_3d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var s_lut: sampler;

const LUT: u32 = 256u;
/// The backdrop straight down, linear.
const BELOW = vec3(0.012, 0.015, 0.02);

struct Varyings {
    @builtin(position) position: vec4<f32>,
    @location(0) direction: vec3<f32>,
}

@vertex
fn vertex(v: Vertex) -> Varyings {
    var out: Varyings;
    let turned = view.view_from_world * vec4(v.position, 0.0);
    let clip = view.clip_from_view * vec4(turned.xyz, 1.0);
    // Reversed depth: 0 is as far as it goes.
    out.position = vec4(clip.xy, 0.0, clip.w);
    out.direction = (look.sky_from_world * vec4(v.position, 0.0)).xyz;
    return out;
}

@fragment
fn fragment(in: Varyings) -> @location(0) vec4<f32> {
    let light = textureSample(t_sky, s_sky, in.direction).rgb * look.tint.rgb;
    let x = min(light * look.misc.y, vec3(look.tone_b.w));
    let curve = (x * (look.tone_a.x * x + look.tone_a.y) + look.tone_a.z)
        / (x * (look.tone_a.x * x + look.tone_a.w) + look.tone_b.x) - look.tone_b.y;
    var c = saturate(curve * look.tone_b.z);
    if (look.flags.x & LUT) != 0u {
        let side = look.misc.z;
        let s = select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
        let t = textureSampleLevel(t_lut, s_lut, s * ((side - 1.0) / side) + 0.5 / side, 0.0).rgb;
        c = select(pow((t + 0.055) / 1.055, vec3(2.4)), t / 12.92, t <= vec3(0.04045));
    }
    // Under the horizon there is nothing to see in the game, and many skies
    // are glaring white there. From above, past a map's edge, that would be
    // the backdrop, so it darkens on the way down.
    let up = normalize(in.direction).z;
    return vec4(mix(BELOW, c, smoothstep(-0.35, -0.05, up)), 1.0);
}
