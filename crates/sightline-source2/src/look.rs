//! What a material looks like: its textures and the numbers that recolour,
//! tint, mask and blend them, for each of CS2's shader families.
//!
//! From ValveResourceFormat's renderer at
//! [`b995fe6`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/b995fe6e71df4738b40a9b4e908f98195601400e/Renderer/Shaders),
//! which follows the game's own shaders (research §41.4, §41.5):
//!
//! - `csgo_environment` and `csgo_environment_blend` (`surface_height_layers.slang`,
//!   `surface_height_blend.slang`): one or two layers of `g_tColorN` and
//!   `g_tHeightN` (red: height, green: tint mask, blue: occlusion of an alpha
//!   tested one), each recoloured where its mask is; the object's tint keeps
//!   the texture's brightness.
//! - `csgo_lightmappedgeneric` and `csgo_simple_2way_blend`: two layers mixed
//!   by the vertex paint, or by the paint through a mask.
//! - The others (`csgo_complex`, `csgo_simple`, `csgo_static_overlay`, …):
//!   `g_tColor` times the tints, where `g_tTintMask` lets them.
//! - `csgo_water_fancy`: no texture of its own colour, but the fog and decay it
//!   takes on with depth (`Material::water`).
//! - The matrices are `MatrixColorCorrect2` and `MatrixColorTint2` of
//!   `VfxEvalFunctions.cs`.
//!
//! - How a surface mirrors ([`Gloss`]): roughness is the blue of the normal
//!   texture. Metalness is the alpha of `g_tHeightN` (environment), the alpha
//!   of `g_tColor` or, where that is needed for holes, `g_tMetalness`'s green
//!   (`csgo_complex`, `csgo_simple`), or one number.
//!
//! Left out: the bumps of normal maps, detail textures, a third layer, borders
//! between layers, the shared colour overlay, self-illumination, and the gloss
//! of overlays, plants, glass and water.

use crate::environment::srgb_to_linear;
use crate::material::{Alpha, Material, Surface};

#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub surface: Surface,
    pub base: Layer,
    pub upper: Option<(Layer, Blend)>,
    pub tinting: Tinting,
    pub paint: Paint,
    /// Multiplies the paint, and counts where it does (linear).
    pub paint_tint: [f64; 3],
    /// How much of the object's tint counts, 0 to 1.
    pub model_tint: f64,
    /// Multiplies the texture's opacity.
    pub opacity: f64,
    /// Twice the colour times what is behind it, instead of covering it.
    pub modulate: bool,
    /// Lies on another surface, and is drawn just in front of it.
    pub overlay: bool,
}

impl Look {
    /// Solid grey of this brightness (linear), for a surface whose material
    /// isn't known.
    pub fn grey(level: f64) -> Self {
        let grey = times([level; 3]);
        Self {
            surface: Surface {
                alpha: Alpha::Opaque,
                double_sided: false,
                unlit: false,
                tint: [1.0; 3],
            },
            base: Layer {
                color: None,
                masks: None,
                uv: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
                plain: grey,
                tinted: grey,
                mask: Mask {
                    red: true,
                    contrast: 1.0,
                    brightness: 1.0,
                },
                model_tint: false,
                painted: None,
                occlusion: Occlusion::None,
                gloss: None,
            },
            upper: None,
            tinting: Tinting::Multiply,
            paint: Paint::Unused,
            paint_tint: [1.0; 3],
            model_tint: 0.0,
            opacity: 1.0,
            modulate: false,
            overlay: false,
        }
    }
}

/// One layer's textures and numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// `None`: white.
    pub color: Option<String>,
    /// Where tints count, and heights.
    pub masks: Option<String>,
    /// Texture coordinates: two rows over `(u, v, 1)`.
    pub uv: [[f64; 3]; 2],
    /// Recolouring outside the mask and inside it, applied to linear light.
    pub plain: Recolor,
    pub tinted: Recolor,
    pub mask: Mask,
    /// Whether the object's tint counts on this layer.
    pub model_tint: bool,
    /// Whether the paint counts, and whether only where the mask is.
    pub painted: Option<bool>,
    pub occlusion: Occlusion,
    /// `None`: not known, or a kind of surface Sightline shows without.
    pub gloss: Option<Gloss>,
}

/// How a layer mirrors what is around it.
#[derive(Debug, Clone, PartialEq)]
pub struct Gloss {
    /// The texture with the roughness in its blue, on the layer's own
    /// coordinates if `fits`.
    pub normal: String,
    pub fits: bool,
    /// The roughness is `((value - 0.5) × contrast + 0.5) × brightness`.
    pub contrast: f64,
    pub brightness: f64,
    pub metal: Metal,
}

impl Gloss {
    /// The roughness where the texture's blue is `value`.
    pub fn roughness(&self, value: f64) -> f64 {
        (((value - 0.5) * self.contrast + 0.5) * self.brightness).clamp(0.0, 1.0)
    }
}

/// Where a layer is metal, 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub enum Metal {
    Level(f64),
    ColorAlpha,
    MasksAlpha,
    /// The green of a texture of its own.
    Texture(String),
}

/// Rows over `(r, g, b, 1)`.
pub type Recolor = [[f64; 4]; 3];

pub const SAME: Recolor = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

/// White becomes `color` (linear).
fn times(color: [f64; 3]) -> Recolor {
    let mut m = SAME;
    for (i, row) in m.iter_mut().enumerate() {
        row[i] = color[i];
    }
    m
}

/// Reads the mask from its texture: `((value - 0.5) × contrast + 0.5) ×
/// brightness`, of the green channel or the red one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mask {
    pub red: bool,
    pub contrast: f64,
    pub brightness: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Occlusion {
    None,
    /// In the colour's alpha, or in the masks' blue: lowest, highest,
    /// exponent.
    ColorAlpha([f64; 3]),
    MasksBlue([f64; 3]),
    /// The red of a texture of its own, as it is.
    Texture(String),
}

/// How the object's tint counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tinting {
    /// Multiplies.
    Multiply,
    /// Takes the tint's hue and keeps the texture's brightness.
    Hue,
}

/// What the vertices' colours mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Unused,
    /// Colour in rgb, how much of it in alpha.
    ByAlpha,
    /// Multiplies as it is; all zero is unpainted.
    Plain,
}

/// How much of the upper layer shows, from the blend paint (`TEXCOORD4`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Blend {
    /// Whichever layer's height reaches further, moved by the paint.
    Heights {
        /// Height zero points and scales of the lower and upper layer.
        zero: [f64; 2],
        scale: [f64; 2],
        softness: f64,
        /// How much the upper layer's height also masks it.
        mask_with_height: f64,
        /// How much of the lower colour the upper one replaces.
        replace: f64,
    },
    /// The paint through the red of the upper layer's masks.
    Mask,
    /// The paint alone.
    Paint,
}

/// `normalize(0.2125, 0.7154, 0.0721)`: Rec. 709 luminance as a direction.
fn luminance() -> [f64; 3] {
    let v: [f64; 3] = [0.2125, 0.7154, 0.0721];
    let len = v.iter().map(|c| c * c).sum::<f64>().sqrt();
    v.map(|c| c / len)
}

/// A matrix that, in luminance-scaled colour, keeps `along` of the part along
/// the luminance axis and `across` of the rest, then adds `offset` (in scaled
/// colour).
fn split(along: f64, across: f64, offset: [f64; 3]) -> Recolor {
    let l = luminance();
    std::array::from_fn(|i| {
        let mut row = [0.0; 4];
        for (j, out) in row.iter_mut().take(3).enumerate() {
            let same = if i == j { across } else { 0.0 };
            *out = (same + (along - across) * l[i] * l[j]) * l[j] / l[i];
        }
        row[3] = offset[i] / l[i];
        row
    })
}

/// `a` then `b`.
fn then(a: &Recolor, b: &Recolor) -> Recolor {
    std::array::from_fn(|i| {
        let mut row: [f64; 4] =
            std::array::from_fn(|j| (0..3).map(|k| b[i][k] * a[k][j]).sum::<f64>());
        row[3] += b[i][3];
        row
    })
}

/// `MatrixColorCorrect2`: contrast about the texture's average colour, then
/// brightness, then saturation.
fn correct(contrast: f64, saturation: f64, brightness: f64, average: [f64; 3]) -> Recolor {
    let mut scale = SAME;
    for i in 0..3 {
        scale[i][i] = contrast * brightness;
        scale[i][3] = average[i] * (1.0 - contrast) * brightness;
    }
    then(&scale, &split(1.0, saturation, [0.0; 3]))
}

/// `MatrixColorTint2` at full strength: towards the tint's hue, brightness
/// kept as far as the tint's saturation lets it.
fn retint(tint: [f64; 3]) -> Recolor {
    let l = luminance();
    let high = tint.iter().copied().fold(f64::MIN, f64::max);
    let low = tint.iter().copied().fold(f64::MAX, f64::min);
    let saturation = if high == 0.0 {
        0.0
    } else {
        (high - low) / high
    };
    let scaled: [f64; 3] = std::array::from_fn(|i| tint[i] * l[i]);
    let along: f64 = (0..3).map(|i| scaled[i] * l[i]).sum();
    // Across: ×(1 - s) about the tint, so `s` of the tint's own is added.
    // Along: ×(1 - s²), plus s² of the tint's.
    let offset = std::array::from_fn(|i| {
        let across = scaled[i] - along * l[i];
        across * saturation + along * l[i] * saturation * saturation
    });
    split(1.0 - saturation * saturation, 1.0 - saturation, offset)
}

/// The names one layer's parameters end in or start with.
struct Names<'a> {
    before: &'a str,
    after: &'a str,
}

impl Material {
    fn number(&self, name: &str, default: f64) -> f64 {
        self.float_param(name)
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    fn flag(&self, name: &str, default: bool) -> bool {
        let found = self.int_params.iter().find(|(n, _)| n == name);
        found.map_or(default, |(_, v)| *v != 0)
    }

    /// `TexCoordXform0/1`: scaled and turned about the centre, then moved.
    fn transform(&self, n: &Names) -> [[f64; 3]; 2] {
        let two = |what: &str, default: f64| {
            let name = format!("g_v{}TexCoord{what}{}", n.before, n.after);
            self.vector_param(&name)
                .filter(|v| v[0].is_finite() && v[1].is_finite())
                .map_or([default; 2], |v| [v[0], v[1]])
        };
        let (scale, offset, center) = (two("Scale", 1.0), two("Offset", 0.0), two("Center", 0.5));
        let turn = self.number(&format!("g_fl{}TexCoordRotation{}", n.before, n.after), 0.0);
        let (s, c) = turn.to_radians().sin_cos();
        [
            [
                c * scale[0],
                -s * scale[1],
                center[0] + offset[0] + s * center[1] - c * center[0],
            ],
            [
                s * scale[0],
                c * scale[1],
                center[1] + offset[1] - (s * center[0] + c * center[1]),
            ],
        ]
    }

    /// `MatrixColorCorrect2` and `TextureColorAdjust` of the layer whose
    /// parameters end in `after`.
    fn recolors(&self, tint: &str, after: &str, average: [f64; 3]) -> (Recolor, Recolor) {
        let n = |what: &str| self.number(&format!("g_fTextureColor{what}{after}"), 1.0);
        let (contrast, saturation) = (n("Contrast"), n("Saturation"));
        let corrected = correct(contrast, saturation, n("Brightness"), average);
        let tint = self.vector_param(tint).unwrap_or([1.0; 4]);
        let tinted = then(&corrected, &retint([tint[0], tint[1], tint[2]]));
        (corrected, tinted)
    }

    /// Layer `n` of an environment material.
    fn height_layer(&self, n: char, average: &mut dyn FnMut(&str) -> [f64; 3]) -> Option<Layer> {
        let after = n.to_string();
        let color = self.texture(&format!("g_tColor{n}"))?.to_string();
        let blends = self.shader_stem() != "csgo_environment";
        let (corrected, tinted) = if blends || self.int_param("F_MATERIAL_REFERENCE") > 0 {
            let name = format!("g_vTextureColorTint{n}");
            self.recolors(&name, &after, average(&color))
        } else {
            (SAME, SAME)
        };
        let everywhere = self.int_param(&format!("g_nColorCorrectionMode{n}")) == 1;
        let levels = self
            .vector_param(&format!("g_vAmbientOcclusionLevels{n}"))
            .unwrap_or([0.0, 0.5, 1.0, 0.0]);
        let levels = [
            -levels[0],
            2.0 - levels[2],
            -(1.0 - levels[1]).max(1e-4).log2(),
        ];
        Some(Layer {
            color: Some(color),
            masks: self.texture(&format!("g_tHeight{n}")).map(str::to_string),
            uv: self.transform(&Names {
                before: "",
                after: &after,
            }),
            plain: if everywhere { corrected } else { SAME },
            tinted,
            mask: Mask {
                red: false,
                contrast: self.number(&format!("g_fTintMaskContrast{n}"), 1.0),
                brightness: self.number(&format!("g_fTintMaskBrightness{n}"), 1.0),
            },
            model_tint: self.flag(&format!("g_bModelTint{n}"), true),
            painted: match self.int_param(&format!("g_nVertexColorMode{n}")) {
                0 => Some(true),
                2 => None,
                _ => Some(false),
            },
            occlusion: if n == '1' && self.int_param("F_ALPHA_TEST") > 0 {
                Occlusion::MasksBlue(levels)
            } else {
                Occlusion::ColorAlpha(levels)
            },
            gloss: self.texture(&format!("g_tNormal{n}")).map(|t| Gloss {
                normal: t.to_string(),
                fits: true,
                contrast: self.number(&format!("g_fTextureRoughnessContrast{n}"), 1.0),
                brightness: self.number(&format!("g_fTextureRoughnessBrightness{n}"), 1.0),
                metal: if self.flag(&format!("g_bMetalness{n}"), true) {
                    Metal::MasksAlpha
                } else {
                    Metal::Level(0.0)
                },
            }),
        })
    }

    /// A layer of `color`, tinted by the sRGB vector `tint`.
    fn plain_layer(&self, color: Option<&str>, tint: Option<&str>, names: &Names) -> Layer {
        let tint = tint.and_then(|t| self.vector_param(t));
        let tint = tint.map_or([1.0; 3], |t| [t[0], t[1], t[2]].map(srgb_to_linear));
        let tinted = times(tint);
        let masks = (self.int_param("F_TINT_MASK") > 0)
            .then(|| self.texture("g_tTintMask"))
            .flatten();
        // A map of its own, unless it lies on the second set of coordinates.
        let occlusion = self
            .texture("g_tAmbientOcclusion")
            .filter(|t| self.int_param("F_SECONDARY_UV") == 0 && !t.contains("/default/"));
        Layer {
            color: color.map(str::to_string),
            masks: masks.map(str::to_string),
            uv: self.transform(names),
            plain: SAME,
            tinted,
            mask: Mask {
                red: true,
                contrast: 1.0,
                brightness: 1.0,
            },
            model_tint: self.int_param("F_NOTINT") == 0,
            painted: Some(true),
            occlusion: occlusion.map_or(Occlusion::None, |t| Occlusion::Texture(t.to_string())),
            gloss: None,
        }
    }

    /// The gloss of the shaders with one texture for bumps and roughness.
    fn plain_gloss(&self, normal: &str, fits: bool) -> Option<Gloss> {
        let holes = self.int_param("F_ALPHA_TEST") > 0 || self.int_param("F_TRANSLUCENT") > 0;
        let metal = if self.int_param("F_METALNESS_TEXTURE") == 0 {
            Metal::Level(self.number("g_flMetalness", 0.0).clamp(0.0, 1.0))
        } else if holes {
            let own = self.texture("g_tMetalness");
            own.map_or(Metal::Level(0.0), |t| Metal::Texture(t.to_string()))
        } else {
            Metal::ColorAlpha
        };
        Some(Gloss {
            normal: self.texture(normal)?.to_string(),
            fits,
            contrast: 1.0,
            brightness: 1.0,
            metal,
        })
    }

    /// Calm water, without waves, foam or reflections: `ShadeWater` in VRF's
    /// `csgo_water_fancy.frag.slang`. What lies under it fades with depth, and
    /// the water's own colour, four times as bright as a surface's, takes its
    /// place. The game reads the depth behind each pixel, in hundreds of units.
    /// Sightline has one pass and takes a depth the material was made for: where
    /// 1/e of the light gets through (research §41.5). `None` without a colour.
    fn water(&self, mut look: Look, names: &Names) -> Option<Look> {
        let fog = self.vector_param("g_vWaterFogColor")?;
        let decay = self.vector_param("g_vWaterDecayColor").unwrap_or([1.0; 4]);
        let decay_strength = self.number("g_flWaterDecayStrength", 8.0);
        let fog_strength = self.number("g_flWaterFogStrength", 0.5);
        let shadow = self.number("g_flWaterFogShadowStrength", 0.5);
        let darkening = self.number("g_flUnderwaterDarkening", 0.6);
        let deepest = self.number("g_flWaterMaxDepth", 100.0);

        let decay: [f64; 3] = std::array::from_fn(|i| (1.0 - decay[i]) * decay_strength);
        let luminance = decay[0] * 0.2126 + decay[1] * 0.7152 + decay[2] * 0.0722;
        let clouding = (luminance + fog_strength).max(1e-3);
        let depth = (1.0 / clouding).min(deepest);
        let fogged = 1.0 - (-depth * fog_strength).exp();
        // The part that takes no notice of shadows, and what is left for the
        // other part and the ground.
        let even = fogged * (1.0 - shadow);
        let own = 4.0 * even + fogged * fogged * shadow * (1.0 - even);
        let ground = (-depth * clouding).exp() * (1.0 - even) * darkening;
        look.opacity = (1.0 - ground).clamp(0.01, 1.0);
        let kept = (fog_strength * 0.04).clamp(0.0, 1.0);
        look.base = self.plain_layer(None, None, names);
        look.base.tinted = times(std::array::from_fn(|i| {
            let faded = (-decay[i] * depth).exp() * (1.0 - kept) + kept;
            srgb_to_linear(fog[i]) * faded * own / look.opacity
        }));
        look.base.model_tint = false;
        look.paint = Paint::Unused;
        look.surface.tint = [fog[0], fog[1], fog[2]];
        Some(look)
    }

    /// What the material looks like; `None` for one Sightline doesn't draw (no
    /// colour texture it knows, or glows and light shafts). `average` gives a
    /// texture's average colour (linear), which its contrast turns about.
    pub fn look(&self, average: &mut dyn FnMut(&str) -> [f64; 3]) -> Option<Look> {
        let surface = self.surface();
        let own = Names {
            before: "",
            after: "",
        };
        let mut look = Look {
            surface,
            base: self.plain_layer(self.texture("g_tColor"), Some("g_vColorTint"), &own),
            upper: None,
            tinting: Tinting::Multiply,
            paint: Paint::Unused,
            paint_tint: [1.0; 3],
            model_tint: self.number("g_flModelTintAmount", 1.0).clamp(0.0, 1.0),
            opacity: self.number("g_flOpacityScale", 1.0),
            modulate: false,
            overlay: self.lies_on_a_surface(),
        };
        let has_paint = self.int_param("F_PAINT_VERTEX_COLORS") > 0
            || self.int_param("F_VERTEX_COLOR") > 0
            || self.int_param("F_PAINT_VERTEX_COLOR") > 0;
        if has_paint {
            look.paint = Paint::Plain;
        }
        match self.shader_stem() {
            "csgo_environment" | "csgo_environment_blend" => {
                look.base = self.height_layer('1', average)?;
                look.tinting = Tinting::Hue;
                look.paint = Paint::ByAlpha;
                look.paint_tint = self
                    .vector_param("g_vColorTint")
                    .map_or([1.0; 3], |t| [t[0], t[1], t[2]].map(srgb_to_linear));
                look.opacity = 1.0;
                if self.shader_stem() == "csgo_environment_blend" {
                    let two = |name: &str, default: f64| {
                        ['1', '2'].map(|n| self.number(&format!("{name}{n}"), default))
                    };
                    let blend = Blend::Heights {
                        zero: two("g_flHeightMapZeroPoint", 0.5),
                        scale: two("g_flHeightMapScale", 1.0),
                        softness: self.number("g_flBlendSoftness2", 0.01),
                        mask_with_height: self.number("g_flMaskWithHeight2", 0.0),
                        replace: self.number("g_flColorReplace2", 1.0),
                    };
                    look.upper = self.height_layer('2', average).map(|l| (l, blend));
                }
            }
            "csgo_lightmappedgeneric" => {
                let moved = self.int_param("F_TEXTURETRANSFORMS") > 0;
                let layer = |color: &str, tint: &str, before: &str| {
                    let names = Names { before, after: "" };
                    let mut l = self.plain_layer(self.texture(color), Some(tint), &names);
                    l.occlusion = Occlusion::None;
                    if !moved {
                        l.uv = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
                    }
                    l
                };
                look.base = layer("g_tColor", "g_vLayer1Tint", "Layer1");
                if self.int_param("F_LAYERS") > 0 {
                    let mut upper = layer("g_tLayer2Color", "g_vLayer2Tint", "Layer2");
                    upper.uv = chain(&look.base.uv, &upper.uv);
                    look.upper = upper.color.is_some().then_some((upper, Blend::Paint));
                } else if self.int_param("F_SPECULAR_INDIRECT") > 0 {
                    look.base.gloss = self.plain_gloss("g_tLayer1NormalRoughness", !moved);
                }
            }
            "csgo_complex" | "csgo_simple" => {
                look.base.gloss = self.plain_gloss("g_tNormal", true);
            }
            "csgo_simple_2way_blend" => {
                let color = |n: &str| self.texture(n);
                look.base = self.plain_layer(color("g_tColorA"), Some("g_vColorTint"), &own);
                let mut upper = look.base.clone();
                upper.color = color("g_tColorB").map(str::to_string);
                let scale = self.vector_param("g_vTexCoordScale2").unwrap_or([1.0; 4]);
                for (row, by) in upper.uv.iter_mut().zip(scale) {
                    *row = row.map(|v| v * by);
                }
                upper.masks = self.texture("g_tMask").map(str::to_string);
                look.upper = upper.color.is_some().then_some((upper, Blend::Mask));
            }
            "csgo_static_overlay" => {
                if look.base.color.is_none() {
                    look.base.color = self.texture("g_tColor1").map(str::to_string);
                }
                let (_, adjusted) = self.recolors(
                    "g_vTextureColorCorrectionTint",
                    "",
                    look.base.color.as_deref().map_or([0.5; 3], &mut *average),
                );
                look.base.tinted = then(&look.base.tinted, &adjusted);
                look.surface.unlit = self.int_param("F_LIT") == 0;
                look.modulate = self.int_param("F_BLEND_MODE") == 3;
            }
            "csgo_foliage" => {
                let t = "g_vTextureColorCorrectionTint";
                let color = look.base.color.as_deref();
                let (_, adjusted) = self.recolors(t, "", color.map_or([0.5; 3], &mut *average));
                look.base.plain = then(&look.base.plain, &adjusted);
                look.base.tinted = then(&look.base.tinted, &adjusted);
                // The plant's vertex colours move it, they don't paint it.
                look.paint = Paint::Unused;
            }
            "csgo_decalmodulate" => {
                look.modulate = true;
                look.surface.unlit = true;
            }
            "csgo_glass" => {
                look.base = self.plain_layer(self.texture("g_tGlassDust"), None, &own);
                let range = self.vector_param("g_flTranslucencyRemap");
                look.opacity = range.map_or(1.0, |r| r[1]);
                look.surface.alpha = Alpha::Blend;
            }
            "csgo_black_unlit" => {
                look.base = self.plain_layer(None, None, &own);
                look.base.tinted = [[0.0; 4]; 3];
                look.surface.unlit = true;
                look.model_tint = 0.0;
                return Some(look);
            }
            "csgo_water_fancy" => return self.water(look, &own),
            // Glows and light shafts, faded by masks that move.
            "csgo_effects" => return None,
            _ => {}
        }
        look.base.color.is_some().then_some(look)
    }
}

/// Texture coordinates `a`, then `b`.
fn chain(a: &[[f64; 3]; 2], b: &[[f64; 3]; 2]) -> [[f64; 3]; 2] {
    std::array::from_fn(|i| {
        let mut row = std::array::from_fn(|j| b[i][0] * a[0][j] + b[i][1] * a[1][j]);
        row[2] += b[i][2];
        row
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &Recolor, c: [f64; 3]) -> [f64; 3] {
        std::array::from_fn(|i| m[i][0] * c[0] + m[i][1] * c[1] + m[i][2] * c[2] + m[i][3])
    }

    fn near(a: [f64; 3], b: [f64; 3]) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() < 1e-9, "{a:?} {b:?}");
        }
    }

    const C: [f64; 3] = [0.3, 0.2, 0.1];

    #[test]
    fn neutral_numbers_change_nothing() {
        near(apply(&correct(1.0, 1.0, 1.0, [0.4; 3]), C), C);
        near(apply(&retint([1.0; 3]), C), C);
        // Any grey has no hue to give.
        near(apply(&retint([0.3; 3]), C), C);
    }

    #[test]
    fn correction_is_contrast_brightness_then_saturation() {
        let average = [0.2, 0.25, 0.3];
        let got = apply(&correct(1.5, 1.0, 2.0, average), C);
        near(
            got,
            std::array::from_fn(|i| ((C[i] - average[i]) * 1.5 + average[i]) * 2.0),
        );
        // No saturation: the same grey-scaled colour whatever the hue, with
        // the luminance along the axis kept.
        let l = luminance();
        let grey = apply(&correct(1.0, 0.0, 1.0, average), C);
        let along: f64 = (0..3).map(|i| C[i] * l[i] * l[i]).sum();
        near(grey, [along; 3]);
    }

    #[test]
    fn a_full_tint_takes_the_colour_over() {
        // Fully saturated: everything becomes the tint.
        let red = [0.6, 0.0, 0.0];
        near(apply(&retint(red), C), red);
        near(apply(&retint(red), [1.0; 3]), red);
        // In between, a colour moves towards it.
        let warm = [1.0, 0.8, 0.6];
        let got = apply(&retint(warm), [0.5; 3]);
        assert!(got[0] > got[1] && got[1] > got[2], "{got:?}");
    }

    #[test]
    fn coordinates_turn_and_scale_about_the_centre() {
        let m = |rotation: f64| Material {
            float_params: vec![("g_flTexCoordRotation1".into(), rotation)],
            vector_params: vec![
                ("g_vTexCoordScale1".into(), [2.0, 2.0, 0.0, 0.0]),
                ("g_vTexCoordOffset1".into(), [0.25, 0.0, 0.0, 0.0]),
            ],
            ..Default::default()
        };
        let names = Names {
            before: "",
            after: "1",
        };
        let at =
            |m: &Material, u: f64, v: f64| m.transform(&names).map(|r| r[0] * u + r[1] * v + r[2]);
        let flat = at(&m(0.0), 0.5, 0.25);
        assert!((flat[0] - 1.25).abs() < 1e-9 && (flat[1] - 0.5).abs() < 1e-9);
        // A quarter turn: (2u, 2v) about the centre.
        let turned = at(&m(90.0), 0.5, 0.25);
        assert!(
            (turned[0] - 0.75).abs() < 1e-9 && (turned[1] - 1.0).abs() < 1e-9,
            "{turned:?}"
        );
    }

    fn material(shader: &str, textures: &[&str], ints: &[(&str, i64)]) -> Material {
        Material {
            shader: format!("{shader}.vfx"),
            textures: textures
                .iter()
                .map(|t| (t.to_string(), format!("materials/{t}.vtex")))
                .collect(),
            int_params: ints.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
            ..Default::default()
        }
    }

    fn look(m: &Material) -> Option<Look> {
        m.look(&mut |_| [0.2; 3])
    }

    #[test]
    fn environment_materials_have_layers_with_masks() {
        let names = ["g_tColor1", "g_tHeight1", "g_tColor2", "g_tHeight2"];
        let ints = [("g_nVertexColorMode2", 2), ("g_bModelTint2", 0)];
        let l = look(&material("csgo_environment_blend", &names, &ints)).unwrap();
        assert_eq!(l.tinting, Tinting::Hue);
        assert_eq!(l.base.masks.as_deref(), Some("materials/g_tHeight1.vtex"));
        assert_eq!((l.base.painted, l.base.model_tint), (Some(true), true));
        let (upper, blend) = l.upper.unwrap();
        assert_eq!((upper.painted, upper.model_tint), (None, false));
        assert!(matches!(blend, Blend::Heights { zero, .. } if zero == [0.5; 2]));
        // The default levels leave the occlusion as it is.
        let Occlusion::ColorAlpha([low, high, power]) = upper.occlusion else {
            panic!("{:?}", upper.occlusion)
        };
        assert!(low == 0.0 && high == 1.0 && (power - 1.0).abs() < 1e-4);
        let one = look(&material(
            "csgo_environment",
            &names,
            &[("F_ALPHA_TEST", 1)],
        ))
        .unwrap();
        assert!(one.upper.is_none());
        assert!(matches!(one.base.occlusion, Occlusion::MasksBlue(_)));
    }

    /// Two waters' own numbers: Nuke's pool, 262 units deep, and Ancient's
    /// streams, about 18.
    #[test]
    fn water_takes_its_colour_from_its_fog_and_decay() {
        let water = |fog: [f64; 3], decay: [f64; 3], numbers: [f64; 4]| {
            let names = [
                "WaterFog",
                "WaterDecay",
                "WaterFogShadow",
                "UnderwaterDarkening",
            ];
            let suffix = ["Strength", "Strength", "Strength", ""];
            let mut m = material("csgo_water_fancy", &["g_tFoam"], &[]);
            m.float_params = std::iter::zip(names, suffix)
                .zip(numbers)
                .map(|((n, s), v)| (format!("g_fl{n}{s}"), v))
                .collect();
            m.vector_params = [("g_vWaterFogColor", fog), ("g_vWaterDecayColor", decay)]
                .map(|(n, [r, g, b])| (n.to_string(), [r, g, b, 1.0]))
                .to_vec();
            look(&m).unwrap()
        };
        let pool = water(
            [0.427, 0.737, 0.894],
            [0.439, 0.878, 0.957],
            [0.5, 0.8, 0.0, 1.0],
        );
        assert_eq!(pool.surface.alpha, Alpha::Blend);
        assert!(!pool.surface.unlit && pool.base.color.is_none());
        let [r, g, b] = apply(&pool.base.tinted, [1.0; 3]);
        // Bright cyan, brighter than white paint.
        assert!(r < 0.3 && g > 1.0 && b > g && b < 2.5, "{r} {g} {b}");
        assert!((0.8..0.9).contains(&pool.opacity), "{}", pool.opacity);

        let stream = water(
            [0.592, 0.49, 0.349],
            [0.38, 0.502, 0.231],
            [0.7, 6.0, 0.8, 0.6],
        );
        let [r, g, b] = apply(&stream.base.tinted, [1.0; 3]);
        assert!(r > g && g > b && r < 0.05, "{r} {g} {b}");
        assert!((0.7..0.85).contains(&stream.opacity), "{}", stream.opacity);

        // Without its colour it is as unknown as any other.
        assert_eq!(look(&material("csgo_water_fancy", &["g_tFoam"], &[])), None);
    }

    #[test]
    fn overlays_glass_and_glows() {
        let mode = |m: i64| {
            let ints = [("F_BLEND_MODE", m), ("F_LIT", 1)];
            look(&material("csgo_static_overlay", &["g_tColor"], &ints)).unwrap()
        };
        assert_eq!(mode(1).surface.alpha, Alpha::Blend);
        assert!(mode(3).modulate && !mode(1).modulate);
        let glass = look(&material("csgo_glass", &["g_tGlassDust"], &[])).unwrap();
        assert_eq!(glass.surface.alpha, Alpha::Blend);
        assert_eq!(look(&material("csgo_effects", &["g_tColor"], &[])), None);
        assert_eq!(look(&material("csgo_complex", &[], &[])), None);
        let black = look(&material("csgo_black_unlit", &[], &[])).unwrap();
        near(apply(&black.base.tinted, C), [0.0; 3]);
    }

    #[test]
    fn environment_materials_say_how_they_mirror() {
        let names = ["g_tColor1", "g_tHeight1", "g_tNormal1"];
        let mut m = material("csgo_environment", &names, &[]);
        let gloss = |m: &Material| look(m).unwrap().base.gloss.unwrap();
        let g = gloss(&m);
        assert_eq!(g.normal, "materials/g_tNormal1.vtex");
        assert_eq!((g.fits, g.metal.clone()), (true, Metal::MasksAlpha));
        assert_eq!(g.roughness(0.7), 0.7);
        m.int_params.push(("g_bMetalness1".into(), 0));
        m.float_params = vec![
            ("g_fTextureRoughnessContrast1".into(), 2.0),
            ("g_fTextureRoughnessBrightness1".into(), 0.5),
        ];
        let g = gloss(&m);
        assert_eq!(g.metal, Metal::Level(0.0));
        assert!((g.roughness(0.6) - 0.35).abs() < 1e-9);
        assert_eq!((g.roughness(0.0), g.roughness(9.0)), (0.0, 1.0));
        // Without the texture nothing is known.
        m.textures.retain(|t| t.0 != "g_tNormal1");
        assert_eq!(look(&m).unwrap().base.gloss, None);
    }

    #[test]
    fn plain_materials_have_their_metal_in_one_of_three_places() {
        let names = ["g_tColor", "g_tNormal", "g_tMetalness"];
        let metal = |ints: &[(&str, i64)], level: f64| {
            let mut m = material("csgo_complex", &names, ints);
            m.float_params = vec![("g_flMetalness".into(), level)];
            look(&m).unwrap().base.gloss.unwrap().metal
        };
        assert_eq!(metal(&[], 0.8), Metal::Level(0.8));
        let textured = ("F_METALNESS_TEXTURE", 1);
        assert_eq!(metal(&[textured], 0.8), Metal::ColorAlpha);
        // The colour's alpha is its holes there.
        assert_eq!(
            metal(&[textured, ("F_ALPHA_TEST", 1)], 0.8),
            Metal::Texture("materials/g_tMetalness.vtex".into())
        );
        // Lightmapped ones mirror only if they were made to.
        let names = ["g_tColor", "g_tLayer1NormalRoughness"];
        let one = |ints: &[(&str, i64)]| {
            look(&material("csgo_lightmappedgeneric", &names, ints))
                .unwrap()
                .base
                .gloss
        };
        assert_eq!(one(&[]), None);
        assert!(one(&[("F_SPECULAR_INDIRECT", 1)]).unwrap().fits);
        let moved = [("F_SPECULAR_INDIRECT", 1), ("F_TEXTURETRANSFORMS", 1)];
        assert!(!one(&moved).unwrap().fits);
    }
}
