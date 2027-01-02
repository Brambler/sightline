//! Compiled materials (`.vmat_c`): the shader, texture parameters and
//! attributes Sightline needs from the `DATA` block (KV3).
//!
//! Field names from ValveResourceFormat
//! ([`Material.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/Material.cs)
//! L130-170), research §18.3: `m_shaderName`, `m_textureParams`,
//! `m_intParams`, `m_floatParams`, `m_vectorParams` and `m_intAttributes`,
//! each entry with `m_name` and `m_pValue` / `m_nValue` / `m_flValue` /
//! `m_value`.
//!
//! [`Material::surface`] is how VRF's glTF export turns those into alpha
//! mode, cutoff, sides and tint
//! ([`GltfModelExporter.Material.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/GltfModelExporter.Material.cs)
//! L72-112), with the blend state guessed as VRF guesses it without the
//! game's shaders
//! ([`ShaderDataProvider.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/ShaderDataProvider.cs)
//! `BasicShaderDataProvider`: `GetBlendState` L817-862, `GetIntAttributes`
//! L933-970). Research §18.5.

use crate::Error;
use crate::kv3::{self, Value};
use crate::resource::Resource;

/// The parts of a material Sightline reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Material {
    pub shader: String,
    /// `(parameter, texture path)`, such as `("g_tColor",
    /// "materials/…/wall_color_psd_1a2b3c4d.vtex")`.
    pub textures: Vec<(String, String)>,
    /// Integer attributes, such as `("tools.toolsmaterial", 1)`.
    pub int_attributes: Vec<(String, i64)>,
    /// Integer parameters (shader combos), such as `("F_ALPHA_TEST", 1)`.
    pub int_params: Vec<(String, i64)>,
    pub float_params: Vec<(String, f64)>,
    pub vector_params: Vec<(String, [f64; 4])>,
    /// The `TEXCOORD` the shader reads the lightmap UV from, by the input
    /// signature (`INSG`), research §41.3.
    pub lightmap_semantic: Option<i64>,
}

/// How a material's surface is drawn, as VRF exports it to glTF.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surface {
    pub alpha: Alpha,
    /// `F_RENDER_BACKFACES`.
    pub double_sided: bool,
    /// `F_UNLIT`.
    pub unlit: bool,
    /// `g_vColorTint`, sRGB; white when absent.
    pub tint: [f64; 3],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Alpha {
    Opaque,
    /// Alpha test at this cutoff (`g_flAlphaTestReference`, else glTF's 0.5).
    Mask(f64),
    /// Any kind of blending, as glTF `BLEND`.
    Blend,
}

/// VRF's `TranslucentShaders`.
const TRANSLUCENT_SHADERS: [&str; 6] = [
    "vr_glass",
    "vr_glass_markable",
    "vr_energy_field",
    "csgo_glass",
    "csgo_effects",
    "citadel_overlay",
];

impl Material {
    /// Reads a whole `.vmat_c` file.
    pub fn parse(file: &[u8]) -> Result<Self, Error> {
        let res = Resource::parse(file)?;
        let data = res
            .block(b"DATA")
            .ok_or_else(|| Error::format("material has no DATA block"))?;
        let mut out = Self::from_kv3(&kv3::parse(data)?);
        out.lightmap_semantic = res
            .block(b"INSG")
            .and_then(|b| kv3::parse(b).ok())
            .and_then(|v| lightmap_semantic(&v));
        Ok(out)
    }

    pub fn from_kv3(data: &Value) -> Self {
        let pairs = |key: &str, value: &str| -> Vec<(String, Value)> {
            data.items(key)
                .iter()
                .filter_map(|p| {
                    let name = p.get("m_name")?.as_str()?;
                    Some((name.to_string(), p.get(value)?.clone()))
                })
                .collect()
        };
        let ints = |key: &str| -> Vec<(String, i64)> {
            pairs(key, "m_nValue")
                .into_iter()
                .filter_map(|(n, v)| Some((n, v.as_i64()?)))
                .collect()
        };
        Material {
            shader: data
                .get("m_shaderName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            textures: pairs("m_textureParams", "m_pValue")
                .into_iter()
                .filter_map(|(n, v)| Some((n, v.as_str()?.to_string())))
                .collect(),
            int_attributes: ints("m_intAttributes"),
            int_params: ints("m_intParams"),
            float_params: pairs("m_floatParams", "m_flValue")
                .into_iter()
                .filter_map(|(n, v)| Some((n, v.as_f64()?)))
                .collect(),
            vector_params: pairs("m_vectorParams", "m_value")
                .into_iter()
                .filter_map(|(n, v)| Some((n, vector4(&v)?)))
                .collect(),
            lightmap_semantic: None,
        }
    }

    /// Whether it is drawn just in front of the surface it lies on: VRF's
    /// `IsOverlay` and `hasDepthBias` (`RenderMaterial.cs`).
    pub fn lies_on_a_surface(&self) -> bool {
        self.int_attributes
            .iter()
            .any(|(n, v)| n == "overlay" && *v == 1)
            || self.int_param("F_DEPTH_BIAS") == 1
            || self.int_param("F_DEPTHBIAS") == 1
    }

    /// The texture bound to `param`, if any.
    pub fn texture(&self, param: &str) -> Option<&str> {
        self.textures
            .iter()
            .find(|(n, _)| n == param)
            .map(|(_, p)| p.as_str())
    }

    /// The colour texture Sightline draws: `g_tColor`, or for shaders with
    /// layers (`csgo_environment.vfx`, `csgo_environment_blend.vfx`) the
    /// first layer's `g_tColor1`. Blending the other layers is left out.
    pub fn color_texture(&self) -> Option<&str> {
        self.texture("g_tColor")
            .or_else(|| self.texture("g_tColor1"))
    }

    /// Tools materials (clip, nodraw, trigger …) aren't drawn in game.
    /// VRF's map export skips them the same way (`IsDrawCallSkipped`).
    pub fn is_tools(&self) -> bool {
        self.int_attributes
            .iter()
            .any(|(n, _)| n == "tools.toolsmaterial")
    }

    /// An integer parameter; 0 when absent, as VRF's `GetValueOrDefault`.
    pub fn int_param(&self, name: &str) -> i64 {
        self.int_params
            .iter()
            .find(|(n, _)| n == name)
            .map_or(0, |(_, v)| *v)
    }

    pub fn float_param(&self, name: &str) -> Option<f64> {
        self.float_params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    pub fn vector_param(&self, name: &str) -> Option<[f64; 4]> {
        self.vector_params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    /// The shader's file name without `.vfx`.
    pub fn shader_stem(&self) -> &str {
        let file = self.shader.rsplit(['/', '\\']).next().unwrap_or("");
        file.strip_suffix(".vfx").unwrap_or(file)
    }

    /// VRF's guess at `(BlendEnable, AlphaToCoverageEnable)`.
    fn blend_state(&self) -> (bool, bool) {
        let shader = self.shader_stem();
        if shader == "csgo_decalmodulate" {
            return (true, false);
        }
        let blend_mode = if shader.ends_with("static_overlay") || shader == "csgo_unlitgeneric" {
            self.int_param("F_BLEND_MODE")
        } else {
            0
        };
        let blends = self.int_param("F_TRANSLUCENT") == 1
            || self.int_param("F_ADDITIVE_BLEND") == 1
            || (TRANSLUCENT_SHADERS.contains(&shader)
                && self.int_param("F_OPAQUE_CUBEMAP_REFRACTION") != 1)
            || self
                .int_attributes
                .iter()
                .any(|(n, _)| n == "mapbuilder.water");
        match blend_mode {
            2 => (false, true),
            m if m > 0 => (true, false),
            _ if blends => (true, false),
            _ => (false, self.int_param("F_ALPHA_TEST") > 0),
        }
    }

    /// Alpha mode, sides and tint, as VRF's glTF export sets them.
    pub fn surface(&self) -> Surface {
        let (blend, alpha_to_coverage) = self.blend_state();
        // `GetIntAttributes`: blending, or water, is "translucent".
        let translucent = blend || self.shader_stem() == "csgo_water_fancy";
        let alpha = if translucent {
            Alpha::Blend
        } else if alpha_to_coverage {
            Alpha::Mask(
                self.float_param("g_flAlphaTestReference")
                    .or_else(|| self.float_param("g_flAlphaTestReference1"))
                    .unwrap_or(0.5),
            )
        } else {
            Alpha::Opaque
        };
        Surface {
            alpha,
            double_sided: self.int_param("F_RENDER_BACKFACES") > 0,
            unlit: self.int_param("F_UNLIT") > 0,
            tint: self
                .vector_param("g_vColorTint")
                .map_or([1.0; 3], |v| [v[0], v[1], v[2]]),
        }
    }
}

/// The `TEXCOORD` index of `vLightmapUV` (or `vLightmapUVW`) in an input
/// signature.
fn lightmap_semantic(signature: &Value) -> Option<i64> {
    signature.items("m_elems").iter().find_map(|e| {
        let text = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default();
        (text("m_pName").starts_with("vLightmapUV")
            && text("m_pD3DSemanticName").eq_ignore_ascii_case("TEXCOORD"))
        .then(|| e.get("m_nD3DSemanticIndex")?.as_i64())?
    })
}

/// A KV3 vector (`m_value`): an array of up to four numbers.
fn vector4(v: &Value) -> Option<[f64; 4]> {
    let mut out = [0.0; 4];
    for (o, i) in out.iter_mut().zip(v.as_array()?) {
        *o = i.as_f64()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(members: &[(&str, Value)]) -> Value {
        Value::Object(
            members
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        )
    }

    #[test]
    fn reads_textures_and_tools_flag() {
        let s = |v: &str| Value::String(v.into());
        let data = obj(&[
            ("m_shaderName", s("csgo_environment.vfx")),
            (
                "m_textureParams",
                Value::Array(vec![
                    obj(&[
                        ("m_name", s("g_tColor")),
                        ("m_pValue", s("materials/a.vtex")),
                    ]),
                    obj(&[
                        ("m_name", s("g_tNormal")),
                        ("m_pValue", s("materials/b.vtex")),
                    ]),
                ]),
            ),
            (
                "m_intAttributes",
                Value::Array(vec![obj(&[
                    ("m_name", s("tools.toolsmaterial")),
                    ("m_nValue", Value::Int(1)),
                ])]),
            ),
        ]);
        let m = Material::from_kv3(&data);
        assert_eq!(m.shader, "csgo_environment.vfx");
        assert_eq!(m.texture("g_tColor"), Some("materials/a.vtex"));
        assert_eq!(m.texture("g_tColor1"), None);
        assert_eq!(m.color_texture(), Some("materials/a.vtex"));
        let layered = Material {
            textures: vec![("g_tColor1".into(), "materials/c.vtex".into())],
            ..Default::default()
        };
        assert_eq!(layered.color_texture(), Some("materials/c.vtex"));
        assert!(m.is_tools());
        assert!(!Material::default().is_tools());
    }

    #[test]
    fn reads_params() {
        let s = |v: &str| Value::String(v.into());
        let data = obj(&[
            (
                "m_intParams",
                Value::Array(vec![obj(&[
                    ("m_name", s("F_ALPHA_TEST")),
                    ("m_nValue", Value::Int(1)),
                ])]),
            ),
            (
                "m_floatParams",
                Value::Array(vec![obj(&[
                    ("m_name", s("g_flAlphaTestReference")),
                    ("m_flValue", Value::Float(0.25)),
                ])]),
            ),
            (
                "m_vectorParams",
                Value::Array(vec![obj(&[
                    ("m_name", s("g_vColorTint")),
                    (
                        "m_value",
                        Value::Array(vec![
                            Value::Float(0.5),
                            Value::Float(1.0),
                            Value::Float(0.25),
                            Value::Float(0.0),
                        ]),
                    ),
                ])]),
            ),
        ]);
        let m = Material::from_kv3(&data);
        assert_eq!(m.int_param("F_ALPHA_TEST"), 1);
        assert_eq!(m.int_param("F_TRANSLUCENT"), 0);
        assert_eq!(m.float_param("g_flAlphaTestReference"), Some(0.25));
        let surface = m.surface();
        assert_eq!(surface.alpha, Alpha::Mask(0.25));
        assert_eq!(surface.tint, [0.5, 1.0, 0.25]);
    }

    #[test]
    fn the_input_signature_names_the_lightmap_uv() {
        let elem = |name: &str, semantic: &str, index: i64| {
            obj(&[
                ("m_pName", Value::String(name.into())),
                ("m_pD3DSemanticName", Value::String(semantic.into())),
                ("m_nD3DSemanticIndex", Value::Int(index)),
            ])
        };
        let signature = |elems| obj(&[("m_elems", Value::Array(elems))]);
        let both = signature(vec![
            elem("vTexCoord", "TEXCOORD", 0),
            elem("vLightmapUV", "TEXCOORD", 3),
        ]);
        assert_eq!(lightmap_semantic(&both), Some(3));
        let none = signature(vec![elem("vTexCoord", "TEXCOORD", 0)]);
        assert_eq!(lightmap_semantic(&none), None);
    }

    fn with_ints(shader: &str, ints: &[(&str, i64)]) -> Material {
        Material {
            shader: shader.into(),
            int_params: ints.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn surface_follows_vrf() {
        let opaque = with_ints("csgo_environment.vfx", &[]).surface();
        assert_eq!(opaque.alpha, Alpha::Opaque);
        assert_eq!(opaque.tint, [1.0; 3]);
        assert!(!opaque.double_sided);
        assert!(!opaque.unlit);

        let cut = with_ints(
            "csgo_complex.vfx",
            &[
                ("F_ALPHA_TEST", 1),
                ("F_RENDER_BACKFACES", 1),
                ("F_UNLIT", 1),
            ],
        )
        .surface();
        assert_eq!(cut.alpha, Alpha::Mask(0.5));
        assert!(cut.double_sided);
        assert!(cut.unlit);

        for m in [
            with_ints("csgo_complex.vfx", &[("F_TRANSLUCENT", 1)]),
            with_ints("csgo_complex.vfx", &[("F_ADDITIVE_BLEND", 1)]),
            with_ints("shaders/csgo_glass.vfx", &[]),
            with_ints("csgo_water_fancy.vfx", &[]),
            with_ints("csgo_decalmodulate.vfx", &[]),
            with_ints("csgo_static_overlay.vfx", &[("F_BLEND_MODE", 1)]),
        ] {
            assert_eq!(m.surface().alpha, Alpha::Blend, "{}", m.shader);
        }
        let overlay_cut = with_ints("csgo_static_overlay.vfx", &[("F_BLEND_MODE", 2)]);
        assert_eq!(overlay_cut.surface().alpha, Alpha::Mask(0.5));
        // F_BLEND_MODE only counts on overlay and unlit shaders.
        let other = with_ints("csgo_complex.vfx", &[("F_BLEND_MODE", 1)]);
        assert_eq!(other.surface().alpha, Alpha::Opaque);
        let refract = with_ints("csgo_glass.vfx", &[("F_OPAQUE_CUBEMAP_REFRACTION", 1)]);
        assert_eq!(refract.surface().alpha, Alpha::Opaque);
    }
}
