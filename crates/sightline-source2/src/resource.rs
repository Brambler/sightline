//! Compiled resources (`.vmat_c`, `.vtex_c`, `.vmdl_c`, `.vmesh_c`,
//! `.vwrld_c`, `.vwnod_c` …): the header and the block table.
//!
//! Layout from ValveResourceFormat
//! ([`Resource.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/8e8d5d966d79da430c93f6f293162dfce01ef7a0/ValveResourceFormat/Resource/Resource.cs)
//! L215-290), research §18.2:
//!
//! - `file_size u32, header_version u16 = 12, version u16, block_offset u32,
//!   block_count u32`. The block table starts at byte `8 + block_offset`
//!   (the offset is relative to its own field).
//! - Each block is `type [u8; 4], offset u32, size u32`, the offset again
//!   relative to its own field.

use crate::Error;

const HEADER_VERSION: u16 = 12;

/// One block of a resource: its four-character type and where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub kind: [u8; 4],
    pub offset: usize,
    pub size: usize,
}

/// A parsed resource header over the file's bytes.
#[derive(Debug)]
pub struct Resource<'a> {
    data: &'a [u8],
    pub version: u16,
    pub blocks: Vec<Block>,
}

impl<'a> Resource<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, Error> {
        let u16_at = |at: usize| {
            data.get(at..at + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
        };
        let u32_at = |at: usize| {
            data.get(at..at + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        };
        let truncated = || Error::format("resource header is truncated");
        let header_version = u16_at(4).ok_or_else(truncated)?;
        if header_version != HEADER_VERSION {
            return Err(Error::unsupported(format!(
                "resource header version {header_version}"
            )));
        }
        let version = u16_at(6).ok_or_else(truncated)?;
        let table = 8 + u32_at(8).ok_or_else(truncated)?;
        let count = u32_at(12).ok_or_else(truncated)?;
        if count > data.len() / 12 {
            return Err(truncated());
        }
        let mut blocks = Vec::with_capacity(count);
        for i in 0..count {
            let at = table + i * 12;
            let kind: [u8; 4] = data
                .get(at..at + 4)
                .ok_or_else(truncated)?
                .try_into()
                .expect("4 bytes");
            let offset = at + 4 + u32_at(at + 4).ok_or_else(truncated)?;
            let size = u32_at(at + 8).ok_or_else(truncated)?;
            if offset.checked_add(size).is_none_or(|end| end > data.len()) {
                return Err(Error::format(format!(
                    "block {} lies outside the file",
                    String::from_utf8_lossy(&kind)
                )));
            }
            blocks.push(Block { kind, offset, size });
        }
        Ok(Self {
            data,
            version,
            blocks,
        })
    }

    /// The bytes of the first block of type `kind` (such as `b"DATA"`).
    pub fn block(&self, kind: &[u8; 4]) -> Option<&'a [u8]> {
        self.blocks
            .iter()
            .find(|b| &b.kind == kind)
            .map(|b| self.bytes(b))
    }

    /// The bytes of block number `index` (models and meshes refer to blocks
    /// by index).
    pub fn block_at(&self, index: usize) -> Option<&'a [u8]> {
        self.blocks.get(index).map(|b| self.bytes(b))
    }

    /// The whole file.
    pub fn data(&self) -> &'a [u8] {
        self.data
    }

    fn bytes(&self, b: &Block) -> &'a [u8] {
        &self.data[b.offset..b.offset + b.size]
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A resource with the given blocks laid out after the table.
    pub(crate) fn build(blocks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let table = 16usize;
        let data_start = table + blocks.len() * 12;
        let mut out = Vec::new();
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&HEADER_VERSION.to_le_bytes());
        out.extend_from_slice(&3u16.to_le_bytes());
        out.extend_from_slice(&((table - 8) as u32).to_le_bytes());
        out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
        let mut at = data_start;
        for (i, (kind, body)) in blocks.iter().enumerate() {
            let field = table + i * 12 + 4;
            out.extend_from_slice(*kind);
            out.extend_from_slice(&((at - field) as u32).to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            at += body.len();
        }
        for (_, body) in blocks {
            out.extend_from_slice(body);
        }
        let size = out.len() as u32;
        out[..4].copy_from_slice(&size.to_le_bytes());
        out
    }

    #[test]
    fn finds_blocks_by_type_and_index() {
        let bytes = build(&[(b"RED2", b"abc"), (b"DATA", b"hello"), (b"DATA", b"x")]);
        let res = Resource::parse(&bytes).unwrap();
        assert_eq!(res.version, 3);
        assert_eq!(res.block(b"DATA"), Some(&b"hello"[..]));
        assert_eq!(res.block_at(2), Some(&b"x"[..]));
        assert_eq!(res.block(b"MDAT"), None);
    }

    #[test]
    fn rejects_bad_headers() {
        let mut bytes = build(&[(b"DATA", b"hello")]);
        assert!(Resource::parse(&bytes[..10]).is_err());
        // Block running past the end.
        let mut short = bytes.clone();
        short.truncate(short.len() - 1);
        assert!(Resource::parse(&short).is_err());
        bytes[4] = 11;
        assert!(Resource::parse(&bytes).is_err());
    }
}
