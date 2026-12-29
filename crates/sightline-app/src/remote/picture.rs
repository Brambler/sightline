//! Pixels for add-on captures: a read-back frame to RGBA, frames laid out
//! into a contact sheet with each tick written under it, and PNG bytes.
//! Pure functions, so tested without a GPU.

use std::io::Cursor;

use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageFormat};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// An RGBA8 picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba {
    pub fn filled(width: u32, height: u32, px: [u8; 4]) -> Self {
        let n = width as usize * height as usize;
        Rgba {
            width,
            height,
            data: px.repeat(n),
        }
    }

    fn put(&mut self, x: u32, y: u32, px: [u8; 4]) {
        if x < self.width && y < self.height {
            let i = (y as usize * self.width as usize + x as usize) * 4;
            self.data[i..i + 4].copy_from_slice(&px);
        }
    }

    fn blit(&mut self, src: &Rgba, x0: u32, y0: u32) {
        for y in 0..src.height {
            for x in 0..src.width {
                let i = (y as usize * src.width as usize + x as usize) * 4;
                let px = [
                    src.data[i],
                    src.data[i + 1],
                    src.data[i + 2],
                    src.data[i + 3],
                ];
                self.put(x0 + x, y0 + y, px);
            }
        }
    }
}

/// A read-back frame as opaque RGBA, or `None` for a format this doesn't
/// read (offscreen targets and windows are 8-bit BGRA or RGBA).
pub fn from_image(img: &Image) -> Option<Rgba> {
    let size = img.texture_descriptor.size;
    let data = img.data.as_ref()?;
    let n = size.width as usize * size.height as usize * 4;
    if data.len() < n || size.width == 0 || size.height == 0 {
        return None;
    }
    let bgra = match img.texture_descriptor.format {
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => true,
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => false,
        _ => return None,
    };
    let mut out = Vec::with_capacity(n);
    for px in data[..n].as_chunks::<4>().0 {
        if bgra {
            out.extend_from_slice(&[px[2], px[1], px[0], 255]);
        } else {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
    }
    Some(Rgba {
        width: size.width,
        height: size.height,
        data: out,
    })
}

/// The frame is one flat colour: nothing was drawn into it.
pub fn is_blank(p: &Rgba) -> bool {
    p.data
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[..] == p.data[..4])
}

/// Columns in a contact sheet.
pub const SHEET_COLUMNS: u32 = 4;
/// Space between frames and round the edge, px.
pub const GAP: u32 = 4;
/// Height of the tick label under each frame, px.
pub const LABEL: u32 = 14;
const BACKGROUND: [u8; 4] = [24, 24, 27, 255];
const INK: [u8; 4] = [230, 230, 230, 255];

/// 3×5 digits, rows top to bottom, bit 2 is the left column.
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];
const SCALE: u32 = 2;

fn draw_number(p: &mut Rgba, n: u64, x0: u32, y0: u32) {
    for (i, ch) in n.to_string().bytes().enumerate() {
        let d = DIGITS[usize::from(ch - b'0')];
        let cx = x0 + i as u32 * 4 * SCALE;
        for (row, bits) in d.iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    for dy in 0..SCALE {
                        for dx in 0..SCALE {
                            p.put(cx + col * SCALE + dx, y0 + row as u32 * SCALE + dy, INK);
                        }
                    }
                }
            }
        }
    }
}

/// Lay frames out in rows of [`SHEET_COLUMNS`], each with its tick under
/// it. Every frame must be the same size.
pub fn sheet(frames: &[Rgba], ticks: &[f64]) -> Rgba {
    let Some(first) = frames.first() else {
        return Rgba::filled(1, 1, BACKGROUND);
    };
    let (w, h) = (first.width, first.height);
    let n = frames.len() as u32;
    let cols = n.min(SHEET_COLUMNS);
    let rows = n.div_ceil(SHEET_COLUMNS);
    let cell_h = h + LABEL;
    let mut out = Rgba::filled(
        GAP + cols * (w + GAP),
        GAP + rows * (cell_h + GAP),
        BACKGROUND,
    );
    for (i, f) in frames.iter().enumerate() {
        let (c, r) = (i as u32 % SHEET_COLUMNS, i as u32 / SHEET_COLUMNS);
        let (x, y) = (GAP + c * (w + GAP), GAP + r * (cell_h + GAP));
        out.blit(f, x, y);
        if let Some(t) = ticks.get(i) {
            draw_number(&mut out, t.round().max(0.0) as u64, x + 2, y + h + 2);
        }
    }
    out
}

/// PNG bytes.
pub fn png(p: &Rgba) -> Result<Vec<u8>, String> {
    let img = Image::new(
        Extent3d {
            width: p.width,
            height: p.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        p.data.clone(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD,
    );
    let dynamic = img.try_into_dynamic().map_err(|e| e.to_string())?;
    let format = ImageFormat::Png
        .as_image_crate_format()
        .ok_or("PNG isn't built in")?;
    let mut out = Cursor::new(Vec::new());
    dynamic
        .write_to(&mut out, format)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bgra_is_swapped_and_made_opaque() {
        let img = Image::new(
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            vec![1, 2, 3, 0],
            TextureFormat::Bgra8UnormSrgb,
            RenderAssetUsages::MAIN_WORLD,
        );
        assert_eq!(from_image(&img).unwrap().data, vec![3, 2, 1, 255]);
    }

    #[test]
    fn a_sheet_has_rows_of_four_and_labels() {
        let f = Rgba::filled(10, 6, [200, 0, 0, 255]);
        let s = sheet(&vec![f; 5], &[100.0, 200.0, 300.0, 400.0, 500.0]);
        assert_eq!(s.width, GAP + 4 * (10 + GAP));
        assert_eq!(s.height, GAP + 2 * (6 + LABEL + GAP));
        assert!(s.data.as_chunks::<4>().0.iter().any(|p| p[..] == INK[..]));
        assert!(!is_blank(&s));
        assert!(is_blank(&Rgba::filled(3, 3, [0, 0, 0, 255])));
    }

    #[test]
    fn png_round_trips() {
        let mut p = Rgba::filled(4, 3, [10, 20, 30, 255]);
        p.put(1, 1, [255, 255, 255, 255]);
        let bytes = png(&p).unwrap();
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let back = Image::from_buffer(
            &bytes,
            bevy::image::ImageType::Format(ImageFormat::Png),
            bevy::image::CompressedImageFormats::NONE,
            true,
            bevy::image::ImageSampler::Default,
            RenderAssetUsages::MAIN_WORLD,
        )
        .unwrap();
        assert_eq!(from_image(&back).unwrap(), p);
    }
}
