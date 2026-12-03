//! CS2 crosshairs: share codes and the picture Sightline draws (F1).
//!
//! A POV recording always shows the observed player's own crosshair; the
//! game ignores the spectator's settings (research §23.8). So a chosen
//! crosshair is drawn on the frames after CS2 closes, while CS2 records
//! with its crosshair hidden. This module holds the crosshair itself
//! ([`Crosshair`], the fields of a share code), reads and writes share
//! codes ([`Crosshair::from_code`], [`Crosshair::code`]) and draws it
//! ([`Crosshair::sprite`]). The Look tab's preview and the frames use the
//! same [`Crosshair::sprite`].
//!
//! # Share codes (research §23.2)
//!
//! `CS` and 44 characters: one base-57 number, least significant digit
//! first, over [`ALPHABET`], written as 32 big-endian bytes. Byte 0 is the
//! sum of bytes 1-31 mod 256, byte 1 the version (1); the fields follow.
//! The old `CSGO-…` codes are refused, as CS2 refuses them.
//!
//! # Drawing
//!
//! Only the cross styles at rest and Dot only are drawn ([`Style::drawn`]);
//! no spread, no recoil, and it stays while scoped. Sizes are in pixels at
//! the code's `screen_height` and scale with the frame height. **The
//! geometry is not yet checked against CS2's own**: [`BASE_GAP`],
//! [`OUTLINE_WIDTH`] and the half outline are first guesses, to be
//! calibrated against a recording of a player whose code is known
//! (research §23.12).

use serde::{Deserialize, Serialize};

/// The share code's digits (research §23.2).
pub const ALPHABET: &[u8; 57] = b"ABCDEFGHJKLMNOPQRSTUVWXYZabcdefhijkmnopqrstuvwxyz23456789";
/// `CS` + this many digits.
pub const CODE_DIGITS: usize = 44;
/// The code version Sightline reads and writes.
pub const CODE_VERSION: u8 = 1;
/// Codes below this screen height are read as this height (research §23.2).
pub const MIN_SCREEN_HEIGHT: u16 = 240;
/// The largest thickness a code holds (6 bits, at most 32).
pub const MAX_THICKNESS: u8 = 32;
/// The gap a code may hold.
pub const GAP_RANGE: std::ops::RangeInclusive<i16> = -3840..=3840;

/// Distance from the centre to where a bar starts at gap 0, in pixels at
/// the code's screen height. Matches CS2 at gaps 0 and 1 (research §23.12).
pub const BASE_GAP: f32 = 0.0;
/// Width of a full outline, in pixels at the code's screen height (at
/// least one frame pixel). Matches CS2 at 960 and 1080 (research §23.12).
pub const OUTLINE_WIDTH: f32 = 1.0;

/// `cl_crosshairstyle` (research §23.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    DynamicCross,
    DynamicCircle,
    Legacy,
    StaticCircle,
    StaticCross,
    ShotFeedback,
    DotOnly,
    DynamicQuad,
    StaticSquare,
    StaticQuad,
}

impl Style {
    pub const ALL: [Self; 10] = [
        Self::DynamicCross,
        Self::DynamicCircle,
        Self::Legacy,
        Self::StaticCircle,
        Self::StaticCross,
        Self::ShotFeedback,
        Self::DotOnly,
        Self::DynamicQuad,
        Self::StaticSquare,
        Self::StaticQuad,
    ];

    pub fn from_raw(raw: u8) -> Option<Self> {
        Self::ALL.get(usize::from(raw)).copied()
    }

    pub fn raw(self) -> u8 {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0) as u8
    }

    /// client.dll's names (research §23.1).
    pub fn label(self) -> &'static str {
        match self {
            Self::DynamicCross => "Dynamic cross",
            Self::DynamicCircle => "Dynamic circle",
            Self::Legacy => "Dynamic cross (legacy)",
            Self::StaticCircle => "Static circle",
            Self::StaticCross => "Static cross",
            Self::ShotFeedback => "Static cross (shot feedback)",
            Self::DotOnly => "Dot only",
            Self::DynamicQuad => "Dynamic quad",
            Self::StaticSquare => "Static square",
            Self::StaticQuad => "Static quad",
        }
    }

    /// Whether Sightline draws it. The dynamic crosses are drawn at rest.
    pub fn drawn(self) -> bool {
        matches!(
            self,
            Self::DynamicCross
                | Self::Legacy
                | Self::StaticCross
                | Self::ShotFeedback
                | Self::DotOnly
        )
    }

    /// Whether it has bars (and so length, gap and T).
    pub fn has_bars(self) -> bool {
        self != Self::DotOnly
    }
}

/// `cl_crosshair_drawoutline`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outline {
    #[default]
    None,
    Full,
    Half,
}

impl Outline {
    pub const ALL: [Self; 3] = [Self::None, Self::Full, Self::Half];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Full => "Full",
            Self::Half => "Half",
        }
    }

    fn raw(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Full => 1,
            Self::Half => 2,
        }
    }

    fn from_raw(raw: u8) -> Option<Self> {
        Self::ALL.get(usize::from(raw)).copied()
    }

    /// The outline's width as a share of [`OUTLINE_WIDTH`]. Half is a
    /// guess, not checked in CS2 (research §23.12).
    fn share(self) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Full => 1.0,
            Self::Half => 0.5,
        }
    }
}

/// A crosshair: every field of a share code, raw (research §23.2), so a
/// code reads and writes back unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Crosshair {
    /// The screen height the sizes were made at.
    pub screen_height: u16,
    /// `cl_crosshairstyle`, 0-9 ([`Style`]).
    pub style: u8,
    /// Follow recoil (not drawn by Sightline).
    pub recoil: bool,
    pub dot: bool,
    /// T style: no top bar.
    pub t: bool,
    /// R, G, B, A.
    pub color: [u8; 4],
    pub outline_color: [u8; 4],
    /// 0-32.
    pub thickness: u8,
    pub outline: Outline,
    pub gap: i16,
    pub length: u8,
    /// The dynamic styles' spread limit (not drawn by Sightline).
    pub spread_limit: u8,
    /// Bytes 18-21: the legacy style's split and the scope dot colour flag.
    pub split: u32,
    /// Byte 22: the scope dot's scale.
    pub scope_dot: u8,
}

impl Default for Crosshair {
    /// A green static cross with a black outline, as a starting point.
    fn default() -> Self {
        Self {
            screen_height: 1080,
            style: Style::StaticCross.raw(),
            recoil: false,
            dot: false,
            t: false,
            color: [0, 255, 0, 255],
            outline_color: [0, 0, 0, 255],
            thickness: 2,
            outline: Outline::Full,
            gap: 4,
            length: 8,
            spread_limit: 255,
            split: 0,
            scope_dot: 0,
        }
    }
}

/// Why a share code was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeError {
    /// A pre-September 2026 `CSGO-…` code.
    OldFormat,
    /// Not `CS` + 44 characters.
    Shape,
    /// A character outside [`ALPHABET`].
    Digit(char),
    /// The number doesn't fit in 32 bytes.
    TooLarge,
    Checksum,
    Version(u8),
    /// A field outside what CS2 accepts.
    Field(&'static str),
}

impl std::fmt::Display for CodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OldFormat => write!(
                f,
                "this is an old CSGO- code; CS2 takes only the new CS… codes since 30 September 2026"
            ),
            Self::Shape => write!(
                f,
                "a crosshair code is CS followed by 44 letters and digits"
            ),
            Self::Digit(c) => write!(f, "'{c}' can't be in a crosshair code"),
            Self::TooLarge | Self::Checksum => {
                write!(f, "not a valid crosshair code (check for typos)")
            }
            Self::Version(v) => write!(f, "crosshair code version {v} isn't supported"),
            Self::Field(what) => write!(f, "the code's {what} is out of range"),
        }
    }
}

impl std::error::Error for CodeError {}

impl Crosshair {
    /// Reads a share code. Spaces around it are ignored.
    pub fn from_code(code: &str) -> Result<Self, CodeError> {
        let code = code.trim();
        if code.len() >= 5 && code[..5].eq_ignore_ascii_case("CSGO-") {
            return Err(CodeError::OldFormat);
        }
        let digits = code
            .strip_prefix("CS")
            .filter(|d| d.len() == CODE_DIGITS)
            .ok_or(CodeError::Shape)?;
        let mut bytes = [0u8; 32];
        // Most significant digit last: n = n * 57 + d from the end.
        for c in digits.chars().rev() {
            let d = ALPHABET
                .iter()
                .position(|a| char::from(*a) == c)
                .ok_or(CodeError::Digit(c))?;
            let mut carry = d as u32;
            for b in bytes.iter_mut().rev() {
                let v = u32::from(*b) * 57 + carry;
                *b = (v & 0xff) as u8;
                carry = v >> 8;
            }
            if carry != 0 {
                return Err(CodeError::TooLarge);
            }
        }
        Self::from_bytes(&bytes)
    }

    fn from_bytes(b: &[u8; 32]) -> Result<Self, CodeError> {
        if checksum(b) != b[0] {
            return Err(CodeError::Checksum);
        }
        if b[1] != CODE_VERSION {
            return Err(CodeError::Version(b[1]));
        }
        let screen_height = u16::from_le_bytes([b[2], b[3]]);
        if screen_height == 0 {
            return Err(CodeError::Field("screen height"));
        }
        let style = b[4] & 0x1f;
        Style::from_raw(style).ok_or(CodeError::Field("style"))?;
        let thickness = b[13] & 0x3f;
        if thickness > MAX_THICKNESS {
            return Err(CodeError::Field("thickness"));
        }
        let outline = Outline::from_raw(b[13] >> 6).ok_or(CodeError::Field("outline"))?;
        let gap = i16::from_le_bytes([b[14], b[15]]);
        if !GAP_RANGE.contains(&gap) {
            return Err(CodeError::Field("gap"));
        }
        Ok(Self {
            screen_height,
            style,
            recoil: b[4] & 0x20 != 0,
            dot: b[4] & 0x40 != 0,
            t: b[4] & 0x80 != 0,
            color: [b[5], b[6], b[7], b[8]],
            outline_color: [b[9], b[10], b[11], b[12]],
            thickness,
            outline,
            gap,
            length: b[16],
            spread_limit: b[17],
            split: u32::from_le_bytes([b[18], b[19], b[20], b[21]]),
            scope_dot: b[22],
        })
    }

    fn bytes(&self) -> [u8; 32] {
        let mut b = [0u8; 32];
        b[1] = CODE_VERSION;
        b[2..4].copy_from_slice(&self.screen_height.max(1).to_le_bytes());
        b[4] = (self.style.min(9) & 0x1f)
            | u8::from(self.recoil) << 5
            | u8::from(self.dot) << 6
            | u8::from(self.t) << 7;
        b[5..9].copy_from_slice(&self.color);
        b[9..13].copy_from_slice(&self.outline_color);
        b[13] = self.thickness.min(MAX_THICKNESS) | self.outline.raw() << 6;
        let gap = self.gap.clamp(*GAP_RANGE.start(), *GAP_RANGE.end());
        b[14..16].copy_from_slice(&gap.to_le_bytes());
        b[16] = self.length;
        b[17] = self.spread_limit;
        b[18..22].copy_from_slice(&self.split.to_le_bytes());
        b[22] = self.scope_dot;
        b[0] = checksum(&b);
        b
    }

    /// The share code, for CS2's `apply_crosshair_code` or its crosshair
    /// menu.
    pub fn code(&self) -> String {
        let mut n = self.bytes();
        let mut out = String::with_capacity(2 + CODE_DIGITS);
        out.push_str("CS");
        for _ in 0..CODE_DIGITS {
            // n /= 57, least significant digit first.
            let mut rem = 0u32;
            for b in &mut n {
                let v = (rem << 8) | u32::from(*b);
                *b = (v / 57) as u8;
                rem = v % 57;
            }
            out.push(char::from(ALPHABET[rem as usize]));
        }
        out
    }

    pub fn style(&self) -> Option<Style> {
        Style::from_raw(self.style)
    }

    /// Whether Sightline can draw it ([`Style::drawn`]).
    pub fn drawable(&self) -> bool {
        self.style().is_some_and(Style::drawn)
    }

    /// What of this crosshair hasn't been compared with CS2's own yet
    /// (research §23.12). A static cross with no outline or a full one, an
    /// even thickness and with or without a dot drew the same pixels as CS2.
    pub fn unchecked(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.style() != Some(Style::StaticCross) {
            out.push("drawn crosshair's style");
        }
        if self.outline == Outline::Half {
            out.push("drawn crosshair's half outline");
        }
        if self.t {
            out.push("drawn T crosshair");
        }
        // Thickness in pixels at 1080, the default output height.
        let scale = 1080.0 / f32::from(self.screen_height.max(MIN_SCREEN_HEIGHT));
        if (f32::from(self.thickness) * scale).round().max(1.0) as u32 % 2 == 1 {
            out.push("drawn crosshair's odd thickness");
        }
        out
    }

    /// The crosshair for a frame `frame_height` pixels high, as a straight
    /// (not premultiplied) RGBA sprite whose centre goes on the frame's
    /// centre. The sprite's sides are even, like a recorded frame's, so
    /// `(W - w) / 2` puts the centres together exactly.
    pub fn sprite(&self, frame_height: u32) -> Sprite {
        let scale =
            frame_height.max(1) as f32 / f32::from(self.screen_height.max(MIN_SCREEN_HEIGHT));
        // Whole pixels, like the game's crisp crosshair.
        let px = |v: f32| (v * scale).round();
        let style = self.style().unwrap_or(Style::StaticCross);
        let thick = px(f32::from(self.thickness)).max(1.0);
        // An odd thickness can't straddle an even frame's centre evenly; it
        // takes the extra row above / column left (not checked in CS2).
        let lo = -(thick / 2.0).ceil();
        let hi = lo + thick;
        let outline = if self.outline == Outline::None {
            0.0
        } else {
            px(OUTLINE_WIDTH * self.outline.share()).max(1.0)
        };
        let mut fills: Vec<Rect> = Vec::new();
        let bars = style.has_bars() && self.length > 0;
        let reach = if bars {
            let start = px(BASE_GAP + f32::from(self.gap));
            let end = start + px(f32::from(self.length));
            // Right, left, bottom, top (y down).
            fills.push(Rect::new(start, lo, end, hi));
            fills.push(Rect::new(-end, lo, -start, hi));
            fills.push(Rect::new(lo, start, hi, end));
            if !self.t {
                fills.push(Rect::new(lo, -end, hi, -start));
            }
            end.abs().max(start.abs())
        } else {
            0.0
        };
        if self.dot || style == Style::DotOnly {
            fills.push(Rect::new(lo, lo, hi, hi));
        }
        let half = (reach.max(thick) + outline + 2.0).ceil() as u32;
        let size = (half * 2).max(2);
        let mut sprite = Sprite {
            width: size,
            height: size,
            rgba: vec![0; (size * size * 4) as usize],
        };
        if fills.is_empty() {
            return sprite;
        }
        let c = half as f32;
        let fills: Vec<Rect> = fills.into_iter().map(|r| r.offset(c)).collect();
        let outlines: Vec<Rect> = fills.iter().map(|r| r.grow(outline)).collect();
        for y in 0..size {
            for x in 0..size {
                let fill = coverage(&fills, x, y) * f32::from(self.color[3]) / 255.0;
                let line = if outline > 0.0 {
                    coverage(&outlines, x, y) * f32::from(self.outline_color[3]) / 255.0
                } else {
                    0.0
                };
                let a = fill + line * (1.0 - fill);
                if a <= 0.0 {
                    continue;
                }
                let i = ((y * size + x) * 4) as usize;
                for ch in 0..3 {
                    let v = (f32::from(self.color[ch]) * fill
                        + f32::from(self.outline_color[ch]) * line * (1.0 - fill))
                        / a;
                    sprite.rgba[i + ch] = v.round().clamp(0.0, 255.0) as u8;
                }
                sprite.rgba[i + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        sprite
    }
}

fn checksum(b: &[u8; 32]) -> u8 {
    b[1..].iter().fold(0u8, |s, v| s.wrapping_add(*v))
}

/// A straight-alpha RGBA picture, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sprite {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Sprite {
    /// The pixel at (x, y).
    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }

    /// As a 32-bit uncompressed TGA, top-left origin, for FFmpeg.
    pub fn tga(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(18 + self.rgba.len());
        out.extend_from_slice(&[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&(self.width as u16).to_le_bytes());
        out.extend_from_slice(&(self.height as u16).to_le_bytes());
        // 32 bits per pixel; descriptor: 8 alpha bits, top-left origin.
        out.extend_from_slice(&[32, 0x28]);
        for p in self.rgba.as_chunks::<4>().0 {
            out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
        out
    }
}

/// An axis-aligned rectangle in sprite pixels.
#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Rect {
    fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    fn offset(self, c: f32) -> Self {
        Self::new(self.x0 + c, self.y0 + c, self.x1 + c, self.y1 + c)
    }

    fn grow(self, by: f32) -> Self {
        Self::new(self.x0 - by, self.y0 - by, self.x1 + by, self.y1 + by)
    }

    /// The share of pixel (x, y) it covers.
    fn covers(&self, x: u32, y: u32) -> f32 {
        let (x, y) = (x as f32, y as f32);
        let w = (self.x1.min(x + 1.0) - self.x0.max(x)).max(0.0);
        let h = (self.y1.min(y + 1.0) - self.y0.max(y)).max(0.0);
        w * h
    }
}

/// How much of the pixel the rectangles cover together (the most any one
/// covers, so overlapping bars don't add up).
fn coverage(rects: &[Rect], x: u32, y: u32) -> f32 {
    rects
        .iter()
        .map(|r| r.covers(x, y))
        .fold(0.0, f32::max)
        .min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A player's code from a current-patch demo (no name kept).
    const REAL: &str = "CSEdromTGM7ij4BWeDiWRhvP5pGSYTZoO3TFLyE2uKT4PF";

    #[test]
    fn a_real_code_reads_and_writes_back_unchanged() {
        let c = Crosshair::from_code(REAL).expect("valid code");
        assert!(c.style().is_some());
        assert_eq!(c.code(), REAL);
    }

    #[test]
    fn every_field_survives_a_round_trip() {
        let c = Crosshair {
            screen_height: 720,
            style: Style::DotOnly.raw(),
            recoil: true,
            dot: true,
            t: true,
            color: [1, 2, 3, 4],
            outline_color: [250, 251, 252, 253],
            thickness: 32,
            outline: Outline::Half,
            gap: -3840,
            length: 255,
            spread_limit: 9,
            split: 0x1fff_ffff,
            scope_dot: 190,
        };
        let code = c.code();
        assert_eq!(code.len(), 46);
        assert_eq!(Crosshair::from_code(&code), Ok(c));
        let d = Crosshair::default();
        assert_eq!(Crosshair::from_code(&format!("  {}\n", d.code())), Ok(d));
    }

    #[test]
    fn bad_codes_are_refused() {
        assert_eq!(
            Crosshair::from_code("CSGO-O4Jsi-V36wY-rTMGK-9w7qF-jQ8WB"),
            Err(CodeError::OldFormat)
        );
        assert_eq!(Crosshair::from_code("CS123"), Err(CodeError::Shape));
        let mut typo = REAL.to_string();
        typo.replace_range(10..11, "0");
        assert_eq!(Crosshair::from_code(&typo), Err(CodeError::Digit('0')));
        let mut swapped: Vec<char> = REAL.chars().collect();
        swapped.swap(10, 11);
        let swapped: String = swapped.into_iter().collect();
        if swapped != REAL {
            assert!(Crosshair::from_code(&swapped).is_err());
        }
        // 44 of the largest digit is more than 32 bytes hold.
        assert_eq!(
            Crosshair::from_code(&format!("CS{}", "9".repeat(44))),
            Err(CodeError::TooLarge)
        );
    }

    #[test]
    fn styles_map_to_their_numbers() {
        for (i, s) in Style::ALL.iter().enumerate() {
            assert_eq!(usize::from(s.raw()), i);
            assert_eq!(Style::from_raw(i as u8), Some(*s));
        }
        assert_eq!(Style::from_raw(10), None);
    }

    fn plain() -> Crosshair {
        Crosshair {
            outline: Outline::None,
            color: [255, 0, 0, 255],
            ..Crosshair::default()
        }
    }

    #[test]
    fn bars_sit_where_the_numbers_say_at_the_codes_height() {
        // 1080 frame, 1080 code: gap 4, length 8, thickness 2.
        let s = plain().sprite(1080);
        assert_eq!(s.width % 2, 0);
        let c = s.width / 2;
        // Right bar covers x in [c+4, c+12), y in [c-1, c+1).
        assert_eq!(s.at(c + 4, c), [255, 0, 0, 255]);
        assert_eq!(s.at(c + 11, c - 1), [255, 0, 0, 255]);
        assert_eq!(s.at(c + 3, c)[3], 0);
        assert_eq!(s.at(c + 12, c)[3], 0);
        assert_eq!(s.at(c + 4, c + 1)[3], 0);
        // Top bar is there, the centre is empty.
        assert_eq!(s.at(c, c - 5)[3], 255);
        assert_eq!(s.at(c, c)[3], 0);
    }

    #[test]
    fn sizes_scale_with_the_frame_height() {
        // Half the height: gap 2, length 4, thickness 1.
        let s = plain().sprite(540);
        let c = s.width / 2;
        assert_eq!(s.at(c + 2, c - 1)[3], 255);
        assert_eq!(s.at(c + 5, c - 1)[3], 255);
        assert_eq!(s.at(c + 6, c - 1)[3], 0);
        // An odd thickness takes the row above the centre.
        assert_eq!(s.at(c + 2, c)[3], 0);
    }

    #[test]
    fn t_style_has_no_top_bar_and_dot_only_has_no_bars() {
        let t = Crosshair { t: true, ..plain() }.sprite(1080);
        let c = t.width / 2;
        assert_eq!(t.at(c, c - 5)[3], 0);
        assert_eq!(t.at(c, c + 5)[3], 255);
        let dot = Crosshair {
            style: Style::DotOnly.raw(),
            ..plain()
        }
        .sprite(1080);
        let c = dot.width / 2;
        assert_eq!(dot.at(c, c)[3], 255);
        assert_eq!(dot.at(c + 5, c)[3], 0);
    }

    #[test]
    fn the_outline_goes_under_the_bars() {
        let s = Crosshair::default().sprite(1080);
        let c = s.width / 2;
        assert_eq!(s.at(c + 6, c), [0, 255, 0, 255]);
        assert_eq!(s.at(c + 6, c + 1), [0, 0, 0, 255]);
        assert_eq!(s.at(c + 3, c), [0, 0, 0, 255]);
        assert_eq!(s.at(c + 6, c + 2)[3], 0);
    }

    /// The sprite around the frame's centre, x and y from -4 to 3: `f` fill,
    /// `o` outline, `.` empty.
    fn centre(c: &Crosshair, frame_height: u32) -> Vec<String> {
        let s = c.sprite(frame_height);
        let m = s.width / 2;
        (0..8)
            .map(|y| {
                (0..8)
                    .map(|x| match s.at(m + x - 4, m + y - 4) {
                        p if p[3] == 0 => '.',
                        p if p[..3] == c.color[..3] => 'f',
                        _ => 'o',
                    })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn matches_cs2s_own_crosshair() {
        // Each pattern is what CS2 drew for a player's own crosshair on a
        // 1920x1080 POV take, compared pixel for pixel (research §23.12).
        let player = |screen_height, gap, length, outline, dot| Crosshair {
            screen_height,
            color: [0, 240, 255, 255],
            thickness: 2,
            outline,
            gap,
            length,
            dot,
            ..Crosshair::default()
        };
        assert_eq!(
            centre(&player(1080, 1, 2, Outline::None, false), 1080),
            [
                "........", "...ff...", "...ff...", ".ff..ff.", ".ff..ff.", "...ff...", "...ff...",
                "........"
            ]
        );
        assert_eq!(
            centre(&player(960, 0, 3, Outline::None, false), 1080),
            [
                "........", "...ff...", "...ff...", ".ffffff.", ".ffffff.", "...ff...", "...ff...",
                "........"
            ]
        );
        assert_eq!(
            centre(&player(960, 1, 0, Outline::Full, true), 1080),
            [
                "........", "........", "..oooo..", "..offo..", "..offo..", "..oooo..", "........",
                "........"
            ]
        );
    }

    #[test]
    fn odd_sizes_snap_to_whole_pixels() {
        // Thickness 1 at 1080 is 1.5 px at 1620: drawn 2 px, crisp.
        let s = Crosshair {
            thickness: 1,
            ..plain()
        }
        .sprite(1620);
        let c = s.width / 2;
        assert_eq!(s.at(c + 8, c - 1)[3], 255);
        assert_eq!(s.at(c + 8, c)[3], 255);
        assert!(
            s.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 0 || p[3] == 255)
        );
    }

    #[test]
    fn the_tga_header_says_32_bit_top_left() {
        let s = plain().sprite(1080);
        let t = s.tga();
        assert_eq!(t.len(), 18 + s.rgba.len());
        assert_eq!(t[2], 2);
        assert_eq!(u16::from_le_bytes([t[12], t[13]]) as u32, s.width);
        assert_eq!(&t[16..18], &[32, 0x28]);
    }
}
