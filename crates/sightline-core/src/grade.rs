//! The colour grade FFmpeg puts on a take after CS2 closes (research
//! §23.13): brightness, contrast and saturation sliders, and an optional
//! LUT file of the user's.
//!
//! The sliders act on the recorded sRGB values as 0-1, in this order:
//! contrast about mid grey, brightness, saturation about Rec. 709 luma,
//! then a clamp to 0-1 ([`ColourGrade::apply`]). FFmpeg applies them as a
//! 3D LUT written by [`ColourGrade::cube`], so the frames stay RGB (its
//! `eq` filter would round-trip them through YUV).
//!
//! Before the clamp the sliders are affine, which `lut3d`'s interpolation
//! reproduces exactly. So the cube holds the unclamped values and lets
//! `lut3d` clip its output, and adds half an 8-bit step because `lut3d`
//! truncates to 8 bits instead of rounding (research §23.13).

use std::fmt::Write as _;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Brightness: added to each channel.
pub const BRIGHTNESS_RANGE: RangeInclusive<f64> = -0.5..=0.5;
/// Contrast: the distance from mid grey is scaled by this.
pub const CONTRAST_RANGE: RangeInclusive<f64> = 0.0..=2.0;
/// Saturation: 0 is grey, 1 unchanged.
pub const SATURATION_RANGE: RangeInclusive<f64> = 0.0..=2.0;

/// The LUT files FFmpeg's `lut3d` reads, by extension (research §23.13).
pub const LUT_EXTENSIONS: [&str; 5] = ["cube", "3dl", "dat", "m3d", "csp"];

/// Points per side of the `.cube` the sliders are written as. The cube is
/// affine, so any size is exact; 17 leaves room for curved sliders.
pub const CUBE_SIZE: usize = 17;

/// Added to every cube value: half an 8-bit step, so `lut3d`'s truncation
/// to 8 bits rounds instead (research §23.13).
const HALF_STEP: f64 = 0.5 / 255.0;

/// Rec. 709 luma weights (red, green, blue).
const LUMA: [f64; 3] = [0.2126, 0.7152, 0.0722];

/// A take's colour grade. The default changes nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColourGrade {
    /// [`BRIGHTNESS_RANGE`]; 0 = unchanged.
    pub brightness: f64,
    /// [`CONTRAST_RANGE`]; 1 = unchanged.
    pub contrast: f64,
    /// [`SATURATION_RANGE`]; 1 = unchanged.
    pub saturation: f64,
    /// A LUT file applied before the sliders ([`LUT_EXTENSIONS`]).
    pub lut: Option<PathBuf>,
}

impl Default for ColourGrade {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            lut: None,
        }
    }
}

impl ColourGrade {
    /// Whether the sliders change anything.
    pub fn sliders_set(&self) -> bool {
        self.brightness != 0.0 || self.contrast != 1.0 || self.saturation != 1.0
    }

    /// Whether the grade changes anything (sliders or a LUT).
    pub fn is_set(&self) -> bool {
        self.sliders_set() || self.lut.is_some()
    }

    /// The sliders on one sRGB colour, each channel 0-1.
    pub fn apply(&self, rgb: [f64; 3]) -> [f64; 3] {
        self.unclamped(rgb).map(|c| c.clamp(0.0, 1.0))
    }

    /// [`Self::apply`] before the clamp: affine in `rgb`.
    fn unclamped(&self, rgb: [f64; 3]) -> [f64; 3] {
        let v = rgb.map(|c| (c - 0.5) * self.contrast + 0.5 + self.brightness);
        let y = LUMA[0] * v[0] + LUMA[1] * v[1] + LUMA[2] * v[2];
        v.map(|c| y + (c - y) * self.saturation)
    }

    /// The sliders as an Adobe `.cube` 3D LUT of `size` points per side
    /// for FFmpeg's `lut3d`: red changes fastest, then green, then blue
    /// (what its `parse_cube` reads). Values are unclamped, plus
    /// [`HALF_STEP`]; `lut3d` clips and truncates (research §23.13).
    pub fn cube(&self, size: usize) -> String {
        let size = size.max(2);
        let step = 1.0 / (size - 1) as f64;
        let mut out = String::with_capacity(size * size * size * 27 + 64);
        out.push_str("TITLE \"Sightline grade\"\n");
        let _ = writeln!(out, "LUT_3D_SIZE {size}");
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    let [r, g, b] = self
                        .unclamped([r as f64 * step, g as f64 * step, b as f64 * step])
                        .map(|c| c + HALF_STEP);
                    let _ = writeln!(out, "{r:.6} {g:.6} {b:.6}");
                }
            }
        }
        out
    }

    /// A one-line summary for card headers: "Brightness +0.10 · LUT film.cube".
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(name) = self.lut.as_deref().and_then(Path::file_name) {
            parts.push(format!("LUT {}", name.to_string_lossy()));
        }
        if self.brightness != 0.0 {
            parts.push(format!("brightness {:+.2}", self.brightness));
        }
        if self.contrast != 1.0 {
            parts.push(format!("contrast {:.2}", self.contrast));
        }
        if self.saturation != 1.0 {
            parts.push(format!("saturation {:.2}", self.saturation));
        }
        if parts.is_empty() {
            return "None".into();
        }
        let mut s = parts.join(" · ");
        if let Some(first) = s.get(..1) {
            s = first.to_uppercase() + &s[1..];
        }
        s
    }
}

/// Whether FFmpeg reads a LUT with this file's extension (case ignored).
pub fn lut_extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    LUT_EXTENSIONS.contains(&ext.as_str()).then_some(ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_changes_nothing() {
        let g = ColourGrade::default();
        assert!(!g.is_set());
        for c in [[0.0, 0.0, 0.0], [1.0, 0.5, 0.25], [0.3, 0.7, 0.9]] {
            let out = g.apply(c);
            for k in 0..3 {
                assert!((out[k] - c[k]).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn sliders_do_what_they_say() {
        let bright = ColourGrade {
            brightness: 0.1,
            ..ColourGrade::default()
        };
        assert!((bright.apply([0.2, 0.2, 0.2])[0] - 0.3).abs() < 1e-12);
        assert_eq!(bright.apply([0.95, 0.95, 0.95]), [1.0; 3]);

        let contrast = ColourGrade {
            contrast: 2.0,
            ..ColourGrade::default()
        };
        assert!((contrast.apply([0.6, 0.5, 0.4])[0] - 0.7).abs() < 1e-12);
        assert!((contrast.apply([0.6, 0.5, 0.4])[1] - 0.5).abs() < 1e-12);

        let grey = ColourGrade {
            saturation: 0.0,
            ..ColourGrade::default()
        };
        let out = grey.apply([1.0, 0.0, 0.0]);
        assert!((out[0] - 0.2126).abs() < 1e-12);
        assert_eq!(out[0], out[1]);
        assert_eq!(out[1], out[2]);
    }

    #[test]
    fn cube_is_red_fastest_and_the_right_size() {
        let g = ColourGrade {
            contrast: 1.5,
            ..ColourGrade::default()
        };
        let text = g.cube(3);
        let rows: Vec<[f64; 3]> = text
            .lines()
            .filter(|l| l.starts_with(|c: char| c.is_ascii_digit() || c == '-'))
            .map(|l| {
                let v: Vec<f64> = l.split(' ').map(|x| x.parse().unwrap()).collect();
                [v[0], v[1], v[2]]
            })
            .collect();
        assert!(text.contains("LUT_3D_SIZE 3\n"));
        assert_eq!(rows.len(), 27);
        // Row 1 is red = 0.5, green = blue = 0; row 3 is green = 0.5.
        // Unclamped, half a step up.
        let want = |rgb| g.unclamped(rgb).map(|c| c + HALF_STEP);
        let close = |a: [f64; 3], b: [f64; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-6);
        assert!(close(rows[1], want([0.5, 0.0, 0.0])));
        assert!(close(rows[3], want([0.0, 0.5, 0.0])));
        assert!(close(rows[9], want([0.0, 0.0, 0.5])));
        assert!(close(rows[26], want([1.0, 1.0, 1.0])));
        assert!(rows[26][0] > 1.0 && rows[0][0] < 0.0);
    }

    #[test]
    fn lut_extensions_and_summary() {
        assert_eq!(
            lut_extension(Path::new("a/Film.CUBE")).as_deref(),
            Some("cube")
        );
        assert_eq!(lut_extension(Path::new("a/x.3dl")).as_deref(), Some("3dl"));
        assert_eq!(lut_extension(Path::new("a/x.png")), None);
        assert_eq!(lut_extension(Path::new("a/cube")), None);
        assert_eq!(ColourGrade::default().summary(), "None");
        let g = ColourGrade {
            brightness: 0.1,
            saturation: 1.2,
            lut: Some(PathBuf::from(r"C:\luts\film.cube")),
            ..ColourGrade::default()
        };
        assert_eq!(
            g.summary(),
            "LUT film.cube · brightness +0.10 · saturation 1.20"
        );
    }

    #[test]
    fn older_files_load_with_no_grade() {
        let g: ColourGrade = serde_json::from_str(r#"{"brightness": 0.2}"#).unwrap();
        assert_eq!(g.contrast, 1.0);
        assert_eq!(g.lut, None);
    }
}
