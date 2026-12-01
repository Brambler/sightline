//! Compiled textures (`.vtex_c`): the header and one mip level's bytes,
//! still block-compressed (BC1/BC3/BC7 …) as the GPU takes them.
//!
//! Layout from ValveResourceFormat at
//! [`6203e8a`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/Texture.cs)
//! (`Read` L505-620, `CalculateBufferSizeForMipLevel` L1067-1129,
//! `SkipMipmaps` L1131-1156, `ReadTexture` L1158-1200), research §18.5:
//!
//! - The `DATA` block holds the header: `version u16` (1), `flags u16`,
//!   reflectivity `4 × f32`, `width u16`, `height u16`, `depth u16`,
//!   `format u8`, `mips u8`, `picmip0 u32`, then `extra_offset u32` and
//!   `extra_count u32`. Offsets in the header count from their own field.
//! - Each extra-data entry is `type u32, offset u32, size u32`. Type 4
//!   (`COMPRESSED_MIP_SIZE`) is `method u32` (0 none, 1 LZ4, 2 zstd),
//!   `offset u32`, `count u32`, then an `i32` stored size per mip.
//! - Pixel data starts right after the `DATA` block. Mips are stored
//!   smallest first; each takes `min(uncompressed, stored)` bytes. A mip whose
//!   stored size is at least its uncompressed size is raw; otherwise it is
//!   one LZ4 block of exactly the uncompressed size.
//! - A mip's size is `max(1, size >> level)`. Block-compressed formats round
//!   width and height up to whole 4×4 blocks.
//! - The `RED2` block (KV3) lists the compiler's steps in
//!   `m_SpecialDependencies[]` (`m_String`, `m_CompilerIdentifier`); "Texture
//!   Compiler Version Image YCoCg Conversion" means colour is stored as YCoCg
//!   (`RetrieveCodecFromResourceEditInfo` L1451-1520).

use crate::kv3::{self, Value};
use crate::resource::Resource;
use crate::{Error, lz4};

const CUBE_TEXTURE: u16 = 1 << 4;
const VOLUME_TEXTURE: u16 = 1 << 5;
const COMPRESSED_MIP_SIZE: u32 = 4;

/// VRF's `VTexFormat` numbers for the formats Sightline names.
pub mod format {
    pub const DXT1: u8 = 1;
    pub const DXT5: u8 = 2;
    pub const RGBA8888: u8 = 4;
    pub const BC6H: u8 = 19;
    pub const BC7: u8 = 20;
    pub const ATI2N: u8 = 21;
    pub const ATI1N: u8 = 27;
    pub const BGRA8888: u8 = 28;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MipCompression {
    None,
    Lz4,
    Zstd,
}

/// A parsed `.vtex_c` header over the file's bytes.
#[derive(Debug, Clone)]
pub struct Texture<'a> {
    file: &'a [u8],
    data_offset: usize,
    pub flags: u16,
    pub width: u16,
    pub height: u16,
    pub depth: u16,
    /// VRF's `VTexFormat` number, see [`format`].
    pub format: u8,
    pub mips: u8,
    pub compression: MipCompression,
    /// Stored size of each mip, when the file lists them.
    stored: Option<Vec<i32>>,
    /// The texture compiler stored colour as YCoCg (VRF
    /// `RetrieveCodecFromResourceEditInfo`), so its bytes aren't RGB.
    pub ycocg: bool,
}

impl<'a> Texture<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Self, Error> {
        let res = Resource::parse(file)?;
        if res.version == 0 {
            return Err(Error::unsupported("legacy texture header"));
        }
        let block = res
            .blocks
            .iter()
            .find(|b| &b.kind == b"DATA")
            .ok_or_else(|| Error::format("texture has no DATA block"))?;
        let d = res.block(b"DATA").unwrap_or_default();
        let r = Reader(d);
        if r.u16(0)? != 1 {
            return Err(Error::format("unknown texture version"));
        }
        let flags = r.u16(2)?;
        let width = r.u16(20)?;
        let height = r.u16(22)?;
        let depth = r.u16(24)?;
        let format = r.u8(26)?;
        let mips = r.u8(27)?;
        let extra_at = 32 + r.u32(32)? as usize;
        let extra_count = r.u32(36)? as usize;

        let mut compression = MipCompression::None;
        let mut stored = None;
        for i in 0..extra_count {
            let e = extra_at + i * 12;
            if r.u32(e)? != COMPRESSED_MIP_SIZE {
                continue;
            }
            let at = e + 4 + r.u32(e + 4)? as usize;
            compression = match r.u32(at)? {
                0 => MipCompression::None,
                1 => MipCompression::Lz4,
                2 => MipCompression::Zstd,
                m => return Err(Error::format(format!("unknown mip compression {m}"))),
            };
            let sizes_at = at + 4 + r.u32(at + 4)? as usize;
            let count = r.u32(at + 8)? as usize;
            stored = Some(
                (0..count)
                    .map(|j| r.u32(sizes_at + j * 4).map(|v| v as i32))
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
        let ycocg = res
            .block(b"RED2")
            .and_then(|b| kv3::parse(b).ok())
            .is_some_and(|v| {
                v.items("m_SpecialDependencies").iter().any(|d| {
                    d.get("m_CompilerIdentifier").and_then(Value::as_str) == Some("CompileTexture")
                        && d.get("m_String").and_then(Value::as_str)
                            == Some("Texture Compiler Version Image YCoCg Conversion")
                })
            });
        let t = Texture {
            file,
            data_offset: block.offset + block.size,
            flags,
            width,
            height,
            depth,
            format,
            mips,
            compression,
            stored,
            ycocg,
        };
        if t.block_size().is_none() {
            return Err(Error::unsupported(format!("texture format {format}")));
        }
        Ok(t)
    }

    /// Bytes per pixel, or per 4×4 block for block-compressed formats. `None`
    /// for images stored as PNG/JPEG/WebP, which Sightline doesn't read.
    fn block_size(&self) -> Option<usize> {
        Some(match self.format {
            15..=18 | 29 | 30 => return None,
            1 | 23 | 25 | 27 => 8,
            2 | 14 | 19 | 20 | 21 | 24 | 26 => 16,
            4 | 6 | 9 | 11 | 28 | 31 => 4,
            5 | 8 | 22 => 2,
            7 | 10 | 12 => 8,
            13 => 12,
            _ => 1,
        })
    }

    pub fn is_block_compressed(&self) -> bool {
        matches!(self.format, 1 | 2 | 19 | 20 | 23 | 24 | 25 | 26 | 21 | 27)
    }

    /// Width, height and depth (×6 for cubemaps) of mip `level`.
    pub fn mip_dims(&self, level: u32) -> (usize, usize, usize) {
        let size = |s: u16| (usize::from(s) >> level.min(31)).max(1);
        let mut depth = if self.flags & VOLUME_TEXTURE != 0 {
            size(self.depth)
        } else {
            usize::from(self.depth)
        };
        if self.flags & CUBE_TEXTURE != 0 {
            depth *= 6;
        }
        (size(self.width), size(self.height), depth)
    }

    /// Uncompressed bytes of mip `level`.
    pub fn mip_len(&self, level: u32) -> usize {
        let (mut w, mut h, mut d) = self.mip_dims(level);
        let bs = self.block_size().unwrap_or(1);
        if self.is_block_compressed() {
            w = w.div_ceil(4) * 4;
            h = h.div_ceil(4) * 4;
            if d > 1 && d < 4 {
                d = 4;
            }
            ((w * h) >> 4) * d * bs
        } else {
            w * h * d * bs
        }
    }

    /// The largest mip whose width and height are at most `max` (the
    /// smallest mip when none is).
    pub fn level_within(&self, max: usize) -> u32 {
        let last = u32::from(self.mips.max(1)) - 1;
        (0..=last)
            .find(|&l| {
                let (w, h, _) = self.mip_dims(l);
                w <= max && h <= max
            })
            .unwrap_or(last)
    }

    fn stored_len(&self, level: u32) -> usize {
        let len = self.mip_len(level);
        match self.stored.as_ref().and_then(|s| s.get(level as usize)) {
            Some(&s) if s >= 0 => len.min(s as usize),
            _ => len,
        }
    }

    /// Mip `level`'s bytes, decompressed.
    pub fn read_mip(&self, level: u32) -> Result<Vec<u8>, Error> {
        if level >= u32::from(self.mips.max(1)) {
            return Err(Error::format("no such mip level"));
        }
        let mut at = self.data_offset;
        if self.mips >= 2 {
            for j in (level + 1..u32::from(self.mips)).rev() {
                at += self.stored_len(j);
            }
        }
        let len = self.mip_len(level);
        let stored = self.stored_len(level);
        let bytes = self
            .file
            .get(at..at + stored)
            .ok_or_else(|| Error::format("texture data is cut short"))?;
        if stored >= len || self.compression == MipCompression::None || self.stored.is_none() {
            return Ok(bytes.to_vec());
        }
        match self.compression {
            MipCompression::Lz4 => Ok(lz4::decompress(bytes, len)?),
            _ => Err(Error::unsupported("zstd texture mip")),
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&self, at: usize) -> Result<[u8; N], Error> {
        self.0
            .get(at..at + N)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::format("texture header is cut short"))
    }
    fn u8(&self, at: usize) -> Result<u8, Error> {
        Ok(self.bytes::<1>(at)?[0])
    }
    fn u16(&self, at: usize) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.bytes(at)?))
    }
    fn u32(&self, at: usize) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.bytes(at)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex(format: u8, w: u16, h: u16, mips: u8) -> Texture<'static> {
        Texture {
            file: &[],
            data_offset: 0,
            flags: 0,
            width: w,
            height: h,
            depth: 1,
            format,
            mips,
            compression: MipCompression::None,
            stored: None,
            ycocg: false,
        }
    }

    #[test]
    fn mip_sizes_round_to_blocks() {
        let t = tex(format::DXT1, 2048, 1024, 12);
        assert_eq!(t.mip_len(0), 2048 * 1024 / 16 * 8);
        // 2x1 still takes one 4x4 block.
        assert_eq!(t.mip_dims(10), (2, 1, 1));
        assert_eq!(t.mip_len(10), 8);
        assert_eq!(tex(format::BC7, 4, 4, 1).mip_len(0), 16);
        assert_eq!(tex(format::RGBA8888, 3, 5, 1).mip_len(0), 60);
    }

    #[test]
    fn level_within_cap() {
        let t = tex(format::BC7, 4096, 2048, 13);
        assert_eq!(t.level_within(1024), 2);
        assert_eq!(tex(format::BC7, 512, 512, 10).level_within(1024), 0);
        assert_eq!(tex(format::BC7, 4096, 4096, 1).level_within(1024), 0);
    }

    #[test]
    fn reads_mips_smallest_first() {
        // 8x8 DXT1, 2 mips: mip 1 (4x4, 8 bytes) then mip 0 (8x8, 32 bytes).
        let mut data = vec![1u8; 8];
        data.extend(vec![0u8; 32]);
        let mut t = tex(format::DXT1, 8, 8, 2);
        t.file = Box::leak(data.into_boxed_slice());
        assert_eq!(t.read_mip(1).unwrap(), vec![1u8; 8]);
        assert_eq!(t.read_mip(0).unwrap(), vec![0u8; 32]);
        assert!(t.read_mip(2).is_err());
    }

    #[test]
    fn reads_lz4_mip() {
        // Mip 0 of 8x8 DXT1 (32 zero bytes): 1 literal and a match of
        // 15 + 7 + 4 = 26 at offset 1, then the last 5 bytes as literals.
        let mut block = vec![0x1F, 0, 0x01, 0x00, 0x07];
        block.extend([0x50, 0, 0, 0, 0, 0]);
        let mut t = tex(format::DXT1, 8, 8, 1);
        t.compression = MipCompression::Lz4;
        t.stored = Some(vec![block.len() as i32]);
        t.file = Box::leak(block.into_boxed_slice());
        assert_eq!(t.read_mip(0).unwrap(), vec![0u8; 32]);
    }
}
