//! Zstandard (zstd) decoder.
//!
//! CS2 compresses the binary KeyValues3 of world nodes (`.vwnod_c`) with
//! zstd. Those say which material each aggregate fragment of the map uses
//! (research §18.4, §18.7). This is Sightline's own decoder, written from
//! the format specification
//! [`doc/zstd_compression_format.md`](https://github.com/facebook/zstd/blob/f8745da6ff1ad1e7bab384bd1f9d742439278e99/doc/zstd_compression_format.md)
//! at zstd v1.5.7 (`f8745da`), section names below are that document's:
//!
//! - **Frames**: magic `0xFD2FB528`, a frame header (descriptor, window,
//!   dictionary id, content size), blocks, then an optional checksum: the
//!   low 4 bytes of XXH64 (seed 0) of the frame's output. Skippable frames
//!   (magic `0x184D2A50..=0x184D2A5F`, a 4-byte size) are skipped. Frames
//!   may follow one another; the output is all of them in order.
//! - **Blocks**: raw, RLE (one byte repeated) or compressed, at most
//!   `Block_Maximum_Size` (the window size or 128 KiB, whichever is less).
//! - **Compressed blocks**: a literals section (raw, RLE, or Huffman coded
//!   in 1 or 4 streams, with a new tree or the previous block's) and a
//!   sequences section (literal length, offset and match length codes,
//!   each FSE coded with a predefined, RLE, new or repeated table), then
//!   sequence execution with the three repeat offsets.
//! - **FSE** tables come from a normalised distribution
//!   (`FSE Table Description`, `From normalized distribution to decoding
//!   tables`); Huffman trees from weights given directly or FSE coded
//!   (`Huffman Tree Description`). FSE and Huffman bitstreams are read
//!   backwards from a final 1-bit.
//!
//! Dictionaries are not supported: a frame naming one (a non-zero
//! `Dictionary_ID`) is refused. KV3 never uses one here (its dictionary id
//! must be 0, `BinaryKV3.cs`).
//!
//! As with [`crate::lz4`], the caller gives the exact decompressed size,
//! from KV3's header. The decoder fails unless the frames produce exactly
//! that many bytes, as ValveResourceFormat does (`BinaryKV3.DecompressZSTD`),
//! and never writes more than that. It never panics or reads out of bounds
//! on bad input: every size is checked against the input left, and a match
//! may not reach back before the start of its frame.
//!
//! XXH64 follows
//! [`doc/xxhash_spec.md`](https://github.com/Cyan4973/xxHash/blob/e626a72bc2321cd320e953a0ccf1584cad60f363/doc/xxhash_spec.md)
//! at xxHash v0.8.3 (`e626a72`).

use std::fmt;

/// What was wrong with a zstd stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZstdError {
    /// The bytes don't follow the format (the reason says where).
    Corrupt(&'static str),
    /// A valid frame using something this decoder doesn't (a dictionary).
    Unsupported(&'static str),
    /// The frames would write more than the expected size.
    TooLong { expected: usize },
    /// The frames ended before writing the expected size.
    TooShort { expected: usize, got: usize },
    /// A frame's content checksum didn't match its output.
    Checksum,
}

impl fmt::Display for ZstdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZstdError::Corrupt(m) => write!(f, "corrupt zstd data: {m}"),
            ZstdError::Unsupported(m) => write!(f, "zstd {m} not supported"),
            ZstdError::TooLong { expected } => {
                write!(f, "zstd data decompresses to more than {expected} bytes")
            }
            ZstdError::TooShort { expected, got } => {
                write!(
                    f,
                    "zstd data decompresses to {got} bytes, expected {expected}"
                )
            }
            ZstdError::Checksum => write!(f, "zstd frame checksum doesn't match"),
        }
    }
}

impl std::error::Error for ZstdError {}

type Result<T> = std::result::Result<T, ZstdError>;

fn corrupt<T>(msg: &'static str) -> Result<T> {
    Err(ZstdError::Corrupt(msg))
}

const MAGIC: u32 = 0xFD2F_B528;
/// Skippable frames: any magic from `0x184D2A50` to `0x184D2A5F`.
const SKIPPABLE_MASK: u32 = 0xFFFF_FFF0;
const SKIPPABLE_MAGIC: u32 = 0x184D_2A50;
/// The largest block, whatever the window (`Block_Maximum_Size`).
const MAX_BLOCK: usize = 128 * 1024;

/// Decodes every frame in `input`; together they must decompress to
/// exactly `len` bytes.
pub fn decompress(input: &[u8], len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(len);
    let mut rest = input;
    while !rest.is_empty() {
        let magic = read_u32(rest, 0).ok_or(ZstdError::Corrupt("frame shorter than its magic"))?;
        if magic & SKIPPABLE_MASK == SKIPPABLE_MAGIC {
            let size =
                read_u32(rest, 4).ok_or(ZstdError::Corrupt("skippable frame without a size"))?;
            let end = 8usize
                .checked_add(size as usize)
                .filter(|&e| e <= rest.len())
                .ok_or(ZstdError::Corrupt("skippable frame runs past the input"))?;
            rest = &rest[end..];
        } else if magic == MAGIC {
            let used = Frame::decode(&rest[4..], &mut out, len)?;
            rest = &rest[4 + used..];
        } else {
            return corrupt("unknown frame magic");
        }
    }
    if out.len() != len {
        return Err(ZstdError::TooShort {
            expected: len,
            got: out.len(),
        });
    }
    Ok(out)
}

fn read_u32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Reads `n` (≤ 8) bytes little-endian.
fn read_le(b: &[u8], at: usize, n: usize) -> Option<u64> {
    let s = b.get(at..at.checked_add(n)?)?;
    Some(s.iter().rev().fold(0u64, |v, &x| (v << 8) | x as u64))
}

/// Index of the highest set bit; `n` must not be 0.
fn highbit(n: u32) -> u32 {
    31 - n.leading_zeros()
}

/// Everything one frame's blocks share.
struct Frame {
    /// Where this frame's output starts in `out`; matches can't reach before.
    start: usize,
    block_max: usize,
    /// Repeated_Offset1..3.
    rep: [u64; 3],
    huffman: Option<Huffman>,
    ll: Option<Fse>,
    of: Option<Fse>,
    ml: Option<Fse>,
    /// Scratch for one block's literals.
    literals: Vec<u8>,
}

impl Frame {
    /// Decodes the frame after its magic, appending to `out` (never past
    /// `limit` bytes in total). Returns the bytes of `input` it used.
    fn decode(input: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<usize> {
        let fhd = *input
            .first()
            .ok_or(ZstdError::Corrupt("missing frame header"))?;
        let fcs_flag = fhd >> 6;
        let single_segment = fhd & 0x20 != 0;
        if fhd & 0x08 != 0 {
            return corrupt("frame header's reserved bit is set");
        }
        let checksum = fhd & 0x04 != 0;
        let did_size = [0usize, 1, 2, 4][(fhd & 3) as usize];
        let fcs_size = match fcs_flag {
            0 if single_segment => 1,
            0 => 0,
            1 => 2,
            2 => 4,
            _ => 8,
        };
        let mut pos = 1;
        let mut window: Option<u64> = None;
        if !single_segment {
            let wd = *input
                .get(pos)
                .ok_or(ZstdError::Corrupt("missing window descriptor"))?;
            pos += 1;
            let log = 10 + (wd >> 3) as u32;
            let base = 1u64 << log;
            window = Some(base + (base / 8) * (wd & 7) as u64);
        }
        let did =
            read_le(input, pos, did_size).ok_or(ZstdError::Corrupt("frame header truncated"))?;
        pos += did_size;
        if did != 0 {
            return Err(ZstdError::Unsupported("dictionaries"));
        }
        let content_size = if fcs_size == 0 {
            None
        } else {
            let v = read_le(input, pos, fcs_size)
                .ok_or(ZstdError::Corrupt("frame header truncated"))?;
            pos += fcs_size;
            Some(if fcs_size == 2 { v + 256 } else { v })
        };
        let window = match (window, content_size) {
            (Some(w), _) => w,
            (None, Some(c)) => c,
            (None, None) => return corrupt("single-segment frame without a content size"),
        };
        if let Some(c) = content_size
            && c > (limit - out.len()) as u64
        {
            return Err(ZstdError::TooLong { expected: limit });
        }

        let mut frame = Frame {
            start: out.len(),
            block_max: window.min(MAX_BLOCK as u64) as usize,
            rep: [1, 4, 8],
            huffman: None,
            ll: None,
            of: None,
            ml: None,
            literals: Vec::new(),
        };
        loop {
            let header =
                read_le(input, pos, 3).ok_or(ZstdError::Corrupt("block header truncated"))?;
            pos += 3;
            let last = header & 1 != 0;
            let size = (header >> 3) as usize;
            if size > frame.block_max {
                return corrupt("block larger than the block maximum");
            }
            match (header >> 1) & 3 {
                0 => {
                    let data = input
                        .get(pos..pos + size)
                        .ok_or(ZstdError::Corrupt("raw block runs past the input"))?;
                    pos += size;
                    reserve(out, size, limit)?;
                    out.extend_from_slice(data);
                }
                1 => {
                    let b = *input
                        .get(pos)
                        .ok_or(ZstdError::Corrupt("RLE block runs past the input"))?;
                    pos += 1;
                    reserve(out, size, limit)?;
                    out.resize(out.len() + size, b);
                }
                2 => {
                    let data = input
                        .get(pos..pos + size)
                        .ok_or(ZstdError::Corrupt("compressed block runs past the input"))?;
                    pos += size;
                    frame.compressed_block(data, out, limit)?;
                }
                _ => return corrupt("reserved block type"),
            }
            if last {
                break;
            }
        }
        let produced = &out[frame.start..];
        if let Some(c) = content_size
            && produced.len() as u64 != c
        {
            return corrupt("frame output differs from its content size");
        }
        if checksum {
            let want = read_u32(input, pos).ok_or(ZstdError::Corrupt("checksum truncated"))?;
            pos += 4;
            if xxh64(produced, 0) as u32 != want {
                return Err(ZstdError::Checksum);
            }
        }
        Ok(pos)
    }

    fn compressed_block(&mut self, data: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<()> {
        let block_start = out.len();
        let lit_size = self.literals_section(data)?;
        let seq = &data[lit_size..];
        let b0 = *seq
            .first()
            .ok_or(ZstdError::Corrupt("missing sequences section"))?;
        let (count, mut pos) = match b0 {
            0..=127 => (b0 as usize, 1),
            128..=254 => {
                let b1 = *seq
                    .get(1)
                    .ok_or(ZstdError::Corrupt("sequence count truncated"))?;
                ((((b0 - 128) as usize) << 8) + b1 as usize, 2)
            }
            255 => {
                let v = read_le(seq, 1, 2).ok_or(ZstdError::Corrupt("sequence count truncated"))?;
                (v as usize + 0x7F00, 3)
            }
        };

        let mut lit_pos = 0usize;
        if count > 0 {
            let modes = *seq
                .get(pos)
                .ok_or(ZstdError::Corrupt("missing compression modes"))?;
            pos += 1;
            if modes & 3 != 0 {
                return corrupt("compression modes' reserved bits are set");
            }
            pos += read_table(&mut self.ll, modes >> 6, &seq[pos..], &LL_TABLE)?;
            pos += read_table(&mut self.of, (modes >> 4) & 3, &seq[pos..], &OF_TABLE)?;
            pos += read_table(&mut self.ml, (modes >> 2) & 3, &seq[pos..], &ML_TABLE)?;
            let (ll, of, ml) = match (&self.ll, &self.of, &self.ml) {
                (Some(ll), Some(of), Some(ml)) => (ll, of, ml),
                _ => return corrupt("sequence table missing"),
            };

            let mut bits = BackBits::new(&seq[pos..])?;
            let mut ll_state = bits.read(ll.log) as usize;
            let mut of_state = bits.read(of.log) as usize;
            let mut ml_state = bits.read(ml.log) as usize;
            for i in 0..count {
                let (lle, ofe, mle) = (
                    ll.entries[ll_state],
                    of.entries[of_state],
                    ml.entries[ml_state],
                );
                let of_code = ofe.symbol as u32;
                let of_value = (1u64 << of_code) + bits.read(of_code);
                let ml_code = mle.symbol as usize;
                let match_len = ML_BASE[ml_code] as u64 + bits.read(ML_BITS[ml_code] as u32);
                let ll_code = lle.symbol as usize;
                let lit_len = LL_BASE[ll_code] as u64 + bits.read(LL_BITS[ll_code] as u32);

                let offset = Self::next_offset(&mut self.rep, of_value, lit_len)?;
                let lit_len = lit_len as usize;
                let lits =
                    self.literals
                        .get(lit_pos..lit_pos + lit_len)
                        .ok_or(ZstdError::Corrupt(
                            "sequence uses more literals than the block has",
                        ))?;
                reserve(out, lit_len, limit)?;
                out.extend_from_slice(lits);
                lit_pos += lit_len;
                copy_match(out, self.start, offset, match_len as usize, limit)?;

                if i + 1 < count {
                    ll_state = lle.base as usize + bits.read(lle.bits as u32) as usize;
                    ml_state = mle.base as usize + bits.read(mle.bits as u32) as usize;
                    of_state = ofe.base as usize + bits.read(ofe.bits as u32) as usize;
                }
            }
            if bits.remaining() != 0 {
                return corrupt("sequence bitstream not used exactly");
            }
        } else if pos != seq.len() {
            return corrupt("bytes after an empty sequences section");
        }

        let tail = &self.literals[lit_pos..];
        reserve(out, tail.len(), limit)?;
        out.extend_from_slice(tail);
        if out.len() - block_start > self.block_max {
            return corrupt("block decompresses past the block maximum");
        }
        Ok(())
    }

    /// The match offset for `of_value`, updating the repeat offsets
    /// (`Repeat offsets`, `Offset updates rules`).
    fn next_offset(rep: &mut [u64; 3], of_value: u64, lit_len: u64) -> Result<u64> {
        if of_value > 3 {
            let o = of_value - 3;
            *rep = [o, rep[0], rep[1]];
            return Ok(o);
        }
        // With no literals, repeat codes shift by one.
        let idx = of_value - 1 + u64::from(lit_len == 0);
        Ok(match idx {
            0 => rep[0],
            1 => {
                let o = rep[1];
                *rep = [o, rep[0], rep[2]];
                o
            }
            2 => {
                let o = rep[2];
                *rep = [o, rep[0], rep[1]];
                o
            }
            _ => {
                let o = rep[0] - 1;
                if o == 0 {
                    return corrupt("repeat offset 1 minus 1 is 0");
                }
                *rep = [o, rep[0], rep[1]];
                o
            }
        })
    }

    /// Decodes the literals section into `self.literals`; returns its size.
    fn literals_section(&mut self, data: &[u8]) -> Result<usize> {
        let b0 = *data
            .first()
            .ok_or(ZstdError::Corrupt("missing literals section"))?;
        let kind = b0 & 3;
        let size_format = (b0 >> 2) & 3;
        self.literals.clear();
        if kind < 2 {
            let (regen, header) = match size_format {
                0 | 2 => ((b0 >> 3) as usize, 1),
                1 => (
                    read_le(data, 0, 2).ok_or(ZstdError::Corrupt("literals header truncated"))?
                        as usize
                        >> 4,
                    2,
                ),
                _ => (
                    read_le(data, 0, 3).ok_or(ZstdError::Corrupt("literals header truncated"))?
                        as usize
                        >> 4,
                    3,
                ),
            };
            if regen > self.block_max {
                return corrupt("literals larger than the block maximum");
            }
            if kind == 0 {
                let raw = data
                    .get(header..header + regen)
                    .ok_or(ZstdError::Corrupt("raw literals run past the block"))?;
                self.literals.extend_from_slice(raw);
                return Ok(header + regen);
            }
            let b = *data
                .get(header)
                .ok_or(ZstdError::Corrupt("RLE literals truncated"))?;
            self.literals.resize(regen, b);
            return Ok(header + 1);
        }

        let (four, header, bits) = match size_format {
            0 => (false, 3, 10),
            1 => (true, 3, 10),
            2 => (true, 4, 14),
            _ => (true, 5, 18),
        };
        let v = read_le(data, 0, header).ok_or(ZstdError::Corrupt("literals header truncated"))?;
        let mask = (1u64 << bits) - 1;
        let regen = ((v >> 4) & mask) as usize;
        let compressed = ((v >> (4 + bits)) & mask) as usize;
        if regen > self.block_max {
            return corrupt("literals larger than the block maximum");
        }
        let payload = data
            .get(header..header + compressed)
            .ok_or(ZstdError::Corrupt("compressed literals run past the block"))?;
        let streams = if kind == 2 {
            let (tree, used) = Huffman::read(payload)?;
            self.huffman = Some(tree);
            &payload[used..]
        } else {
            payload
        };
        let tree = self.huffman.as_ref().ok_or(ZstdError::Corrupt(
            "treeless literals with no earlier Huffman tree",
        ))?;
        self.literals.reserve(regen);
        if !four {
            tree.decode_stream(streams, regen, &mut self.literals)?;
        } else {
            let jump = streams
                .get(..6)
                .ok_or(ZstdError::Corrupt("jump table truncated"))?;
            let s1 = u16::from_le_bytes([jump[0], jump[1]]) as usize;
            let s2 = u16::from_le_bytes([jump[2], jump[3]]) as usize;
            let s3 = u16::from_le_bytes([jump[4], jump[5]]) as usize;
            let total = streams.len();
            if total < 6 + s1 + s2 + s3 + 1 {
                return corrupt("jump table larger than the streams");
            }
            let each = regen.div_ceil(4);
            let last = regen
                .checked_sub(3 * each)
                .ok_or(ZstdError::Corrupt("too few literals for 4 streams"))?;
            let mut at = 6;
            for (i, size) in [s1, s2, s3, total - 6 - s1 - s2 - s3]
                .into_iter()
                .enumerate()
            {
                let n = if i == 3 { last } else { each };
                tree.decode_stream(&streams[at..at + size], n, &mut self.literals)?;
                at += size;
            }
        }
        Ok(header + compressed)
    }
}

/// Makes sure `n` more bytes fit under `limit`.
fn reserve(out: &[u8], n: usize, limit: usize) -> Result<()> {
    if n > limit - out.len() {
        return Err(ZstdError::TooLong { expected: limit });
    }
    Ok(())
}

/// Copies `len` bytes from `offset` back, byte by byte where they overlap.
fn copy_match(
    out: &mut Vec<u8>,
    start: usize,
    offset: u64,
    len: usize,
    limit: usize,
) -> Result<()> {
    if offset == 0 || offset > (out.len() - start) as u64 {
        return corrupt("match offset reaches before the frame's start");
    }
    reserve(out, len, limit)?;
    let offset = offset as usize;
    let from = out.len() - offset;
    if offset >= len {
        out.extend_from_within(from..from + len);
    } else {
        for i in 0..len {
            let b = out[from + i];
            out.push(b);
        }
    }
    Ok(())
}

/// Reads one sequence table (`Symbol compression modes`) into `slot`;
/// returns the bytes it used.
fn read_table(slot: &mut Option<Fse>, mode: u8, data: &[u8], kind: &TableKind) -> Result<usize> {
    match mode {
        0 => {
            *slot = Some(Fse::build(kind.default, kind.default_log)?);
            Ok(0)
        }
        1 => {
            let s = *data
                .first()
                .ok_or(ZstdError::Corrupt("RLE table truncated"))?;
            if s as usize > kind.max_symbol {
                return corrupt("RLE table symbol out of range");
            }
            *slot = Some(Fse {
                log: 0,
                entries: vec![FseEntry {
                    symbol: s,
                    bits: 0,
                    base: 0,
                }],
            });
            Ok(1)
        }
        2 => {
            let (table, used) = Fse::read(data, kind.max_symbol, kind.max_log)?;
            *slot = Some(table);
            Ok(used)
        }
        _ => {
            if slot.is_none() {
                return corrupt("repeat mode with no earlier table");
            }
            Ok(0)
        }
    }
}

struct TableKind {
    default: &'static [i16],
    default_log: u32,
    max_symbol: usize,
    max_log: u32,
}

/// `Default Distributions` and the limits in `Symbol compression modes`.
/// Offset codes go up to 31, the reference decoder's limit (`Offset codes`).
const LL_TABLE: TableKind = TableKind {
    default: &[
        4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1,
        1, 1, -1, -1, -1, -1,
    ],
    default_log: 6,
    max_symbol: 35,
    max_log: 9,
};
const ML_TABLE: TableKind = TableKind {
    default: &[
        1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
    ],
    default_log: 6,
    max_symbol: 52,
    max_log: 9,
};
const OF_TABLE: TableKind = TableKind {
    default: &[
        1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
    ],
    default_log: 5,
    max_symbol: 31,
    max_log: 8,
};

/// `Literals length codes`: baseline and extra bits for codes 0-35.
const LL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64,
    128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536,
];
const LL_BITS: [u8; 36] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11,
    12, 13, 14, 15, 16,
];
/// `Match length codes`: baseline and extra bits for codes 0-52.
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
    28, 29, 30, 31, 32, 33, 34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027,
    2051, 4099, 8195, 16387, 32771, 65539,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FseEntry {
    symbol: u8,
    bits: u8,
    base: u16,
}

/// An FSE decoding table: `1 << log` rows.
#[derive(Clone, Debug)]
struct Fse {
    log: u32,
    entries: Vec<FseEntry>,
}

impl Fse {
    /// Reads a distribution (`FSE Table Description`) and builds its table.
    /// Returns the table and the whole bytes the description used.
    fn read(data: &[u8], max_symbol: usize, max_log: u32) -> Result<(Fse, usize)> {
        let first = *data
            .first()
            .ok_or(ZstdError::Corrupt("FSE description truncated"))?;
        let log = (first & 15) as u32 + 5;
        if log > max_log {
            return corrupt("FSE accuracy log too large");
        }
        let mut bits = ForwardBits { data, pos: 4 };
        // Probability points left to give out, plus one.
        let mut remaining = (1i32 << log) + 1;
        let mut probs: Vec<i16> = Vec::new();
        while remaining > 1 {
            if probs.len() > max_symbol {
                return corrupt("FSE distribution has too many symbols");
            }
            // Values 0..=remaining; the low ones take one bit less.
            let t = 32 - (remaining as u32).leading_zeros();
            let low = (1u32 << t) - 1 - remaining as u32;
            let v = bits.peek(t - 1) as u32;
            let value = if v < low {
                bits.pos += t as usize - 1;
                v
            } else {
                let v = bits.peek(t) as u32;
                bits.pos += t as usize;
                if v >= 1 << (t - 1) { v - low } else { v }
            };
            let prob = value as i32 - 1;
            remaining -= prob.abs();
            probs.push(prob as i16);
            if prob == 0 {
                loop {
                    let repeat = bits.peek(2);
                    bits.pos += 2;
                    probs.extend(std::iter::repeat_n(0, repeat as usize));
                    if probs.len() > max_symbol + 1 {
                        return corrupt("FSE distribution has too many symbols");
                    }
                    if repeat != 3 {
                        break;
                    }
                }
            }
        }
        if remaining != 1 || probs.len() > max_symbol + 1 {
            return corrupt("FSE distribution doesn't add up");
        }
        let used = bits.pos.div_ceil(8);
        if used > data.len() {
            return corrupt("FSE description runs past its data");
        }
        Ok((Fse::build(&probs, log)?, used))
    }

    /// Builds the decoding table (`From normalized distribution to decoding
    /// tables`). A probability of -1 means "less than 1".
    fn build(probs: &[i16], log: u32) -> Result<Fse> {
        let size = 1usize << log;
        let mask = size - 1;
        let mut entries = vec![
            FseEntry {
                symbol: 0,
                bits: 0,
                base: 0
            };
            size
        ];
        let mut next = vec![0u32; probs.len()];
        // Rows at or below `high` are free for the ordinary symbols.
        let mut high = size as isize - 1;
        for (s, &p) in probs.iter().enumerate() {
            if p == -1 {
                if high < 0 {
                    return corrupt("FSE distribution overfills its table");
                }
                entries[high as usize].symbol = s as u8;
                high -= 1;
                next[s] = 1;
            } else {
                next[s] = p.max(0) as u32;
            }
        }
        let step = (size >> 1) + (size >> 3) + 3;
        let mut pos = 0usize;
        for (s, &p) in probs.iter().enumerate() {
            for _ in 0..p.max(0) {
                if pos as isize > high {
                    return corrupt("FSE distribution overfills its table");
                }
                entries[pos].symbol = s as u8;
                pos = (pos + step) & mask;
                while pos as isize > high {
                    pos = (pos + step) & mask;
                }
            }
        }
        if pos != 0 {
            return corrupt("FSE distribution doesn't fill its table");
        }
        for e in &mut entries {
            let n = &mut next[e.symbol as usize];
            if *n == 0 {
                return corrupt("FSE distribution doesn't add up");
            }
            let bits = log - highbit(*n);
            e.bits = bits as u8;
            e.base = ((*n << bits) as usize - size) as u16;
            *n += 1;
        }
        Ok(Fse { log, entries })
    }
}

/// A Huffman decoding table: `1 << max_bits` rows of (symbol, code length).
#[derive(Clone, Debug)]
struct Huffman {
    max_bits: u32,
    entries: Vec<(u8, u8)>,
}

impl Huffman {
    /// Reads a `Huffman_Tree_Description`; returns the table and its size.
    fn read(data: &[u8]) -> Result<(Huffman, usize)> {
        let header = *data
            .first()
            .ok_or(ZstdError::Corrupt("Huffman tree truncated"))? as usize;
        let mut weights: Vec<u8> = Vec::new();
        let used = if header < 128 {
            // FSE-coded weights: two states sharing one table.
            let body = data
                .get(1..1 + header)
                .ok_or(ZstdError::Corrupt("Huffman weights run past the block"))?;
            let (table, at) = Fse::read(body, 12, 6)?;
            let mut bits = BackBits::new(&body[at..])?;
            let mut s1 = bits.read(table.log) as usize;
            let mut s2 = bits.read(table.log) as usize;
            if bits.remaining() < 0 {
                return corrupt("Huffman weight states truncated");
            }
            loop {
                if weights.len() > 253 {
                    return corrupt("too many Huffman weights");
                }
                let e = table.entries[s1];
                weights.push(e.symbol);
                s1 = e.base as usize + bits.read(e.bits as u32) as usize;
                if bits.remaining() < 0 {
                    weights.push(table.entries[s2].symbol);
                    break;
                }
                let e = table.entries[s2];
                weights.push(e.symbol);
                s2 = e.base as usize + bits.read(e.bits as u32) as usize;
                if bits.remaining() < 0 {
                    weights.push(table.entries[s1].symbol);
                    break;
                }
            }
            1 + header
        } else {
            let n = header - 127;
            let body = data
                .get(1..1 + n.div_ceil(2))
                .ok_or(ZstdError::Corrupt("Huffman weights run past the block"))?;
            for i in 0..n {
                let b = body[i / 2];
                weights.push(if i % 2 == 0 { b >> 4 } else { b & 15 });
            }
            1 + n.div_ceil(2)
        };
        Ok((Huffman::from_weights(weights)?, used))
    }

    /// Completes the weights with the last symbol's and builds the table
    /// (`Conversion from weights to Huffman prefix codes`).
    fn from_weights(mut weights: Vec<u8>) -> Result<Huffman> {
        if weights.len() > 255 {
            return corrupt("too many Huffman weights");
        }
        let mut total = 0u32;
        for &w in &weights {
            if w > 11 {
                return corrupt("Huffman weight above 11");
            }
            if w > 0 {
                total += 1 << (w - 1);
            }
        }
        if total == 0 {
            return corrupt("Huffman weights all 0");
        }
        let max_bits = highbit(total) + 1;
        if max_bits > 11 {
            return corrupt("Huffman tree deeper than 11 bits");
        }
        let rest = (1u32 << max_bits) - total;
        if !rest.is_power_of_two() {
            return corrupt("Huffman weights don't complete to a power of 2");
        }
        weights.push((highbit(rest) + 1) as u8);
        let ones = weights.iter().filter(|&&w| w == 1).count();
        if ones < 2 || ones % 2 != 0 {
            return corrupt("Huffman weights have a bad count of weight 1");
        }
        let mut entries = vec![(0u8, 0u8); 1 << max_bits];
        let mut pos = 0usize;
        for w in 1..=max_bits as u8 {
            for (symbol, _) in weights.iter().enumerate().filter(|&(_, &sw)| sw == w) {
                let len = 1usize << (w - 1);
                let bits = (max_bits + 1 - w as u32) as u8;
                entries[pos..pos + len].fill((symbol as u8, bits));
                pos += len;
            }
        }
        Ok(Huffman { max_bits, entries })
    }

    /// Decodes `n` literals from one stream, which must be used exactly.
    fn decode_stream(&self, stream: &[u8], n: usize, out: &mut Vec<u8>) -> Result<()> {
        let mut bits = BackBits::new(stream)?;
        for _ in 0..n {
            let (symbol, len) = self.entries[bits.peek(self.max_bits) as usize];
            bits.pos -= len as isize;
            out.push(symbol);
        }
        if bits.remaining() != 0 {
            return corrupt("Huffman stream not used exactly");
        }
        Ok(())
    }
}

/// A bitstream read backwards from its final 1-bit (FSE and Huffman). Bits
/// below the stream's start read as 0; `remaining` then goes negative.
struct BackBits<'a> {
    data: &'a [u8],
    /// Bits not read yet, counted from the first byte's lowest bit.
    pos: isize,
}

impl<'a> BackBits<'a> {
    fn new(data: &'a [u8]) -> Result<Self> {
        let last = *data.last().ok_or(ZstdError::Corrupt("empty bitstream"))?;
        if last == 0 {
            return corrupt("bitstream's last byte is 0");
        }
        let padding = last.leading_zeros() as isize + 1;
        Ok(BackBits {
            data,
            pos: data.len() as isize * 8 - padding,
        })
    }

    fn remaining(&self) -> isize {
        self.pos
    }

    /// The next `n` (≤ 56) bits, highest first, without using them.
    fn peek(&self, n: u32) -> u64 {
        if n == 0 || self.pos <= 0 {
            return 0;
        }
        let start = self.pos - n as isize;
        if start >= 0 {
            let s = start as usize;
            (self.word(s / 8) >> (s % 8)) & ((1u64 << n) - 1)
        } else {
            let have = self.pos as u32;
            (self.word(0) & ((1u64 << have) - 1)) << (n - have)
        }
    }

    fn read(&mut self, n: u32) -> u64 {
        let v = self.peek(n);
        self.pos -= n as isize;
        v
    }

    /// Up to 8 bytes from `at`, little-endian, zero past the end.
    fn word(&self, at: usize) -> u64 {
        let end = (at + 8).min(self.data.len());
        self.data[at..end]
            .iter()
            .rev()
            .fold(0u64, |v, &x| (v << 8) | x as u64)
    }
}

/// A bitstream read forwards, little-endian (FSE table descriptions). Bits
/// past the end read as 0; the caller checks how far it went.
struct ForwardBits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl ForwardBits<'_> {
    /// The next `n` (≤ 32) bits.
    fn peek(&self, n: u32) -> u64 {
        if n == 0 {
            return 0;
        }
        let at = self.pos / 8;
        let word = if at >= self.data.len() {
            0
        } else {
            let end = (at + 8).min(self.data.len());
            self.data[at..end]
                .iter()
                .rev()
                .fold(0u64, |v, &x| (v << 8) | x as u64)
        };
        (word >> (self.pos % 8)) & ((1u64 << n) - 1)
    }
}

const PRIME64_1: u64 = 0x9E37_79B1_85EB_CA87;
const PRIME64_2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const PRIME64_3: u64 = 0x1656_67B1_9E37_79F9;
const PRIME64_4: u64 = 0x85EB_CA77_C2B2_AE63;
const PRIME64_5: u64 = 0x27D4_EB2F_1656_67C5;

fn xxh_round(acc: u64, lane: u64) -> u64 {
    acc.wrapping_add(lane.wrapping_mul(PRIME64_2))
        .rotate_left(31)
        .wrapping_mul(PRIME64_1)
}

fn xxh_merge(acc: u64, lane_acc: u64) -> u64 {
    (acc ^ xxh_round(0, lane_acc))
        .wrapping_mul(PRIME64_1)
        .wrapping_add(PRIME64_4)
}

fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

/// XXH64 (`XXH64 Algorithm Description`, steps 1-7).
pub fn xxh64(input: &[u8], seed: u64) -> u64 {
    let mut rest = input;
    let mut acc = if input.len() < 32 {
        seed.wrapping_add(PRIME64_5)
    } else {
        let mut a = [
            seed.wrapping_add(PRIME64_1).wrapping_add(PRIME64_2),
            seed.wrapping_add(PRIME64_2),
            seed,
            seed.wrapping_sub(PRIME64_1),
        ];
        while rest.len() >= 32 {
            for (i, acc) in a.iter_mut().enumerate() {
                *acc = xxh_round(*acc, le64(&rest[i * 8..]));
            }
            rest = &rest[32..];
        }
        let mut acc = a[0]
            .rotate_left(1)
            .wrapping_add(a[1].rotate_left(7))
            .wrapping_add(a[2].rotate_left(12))
            .wrapping_add(a[3].rotate_left(18));
        for lane_acc in a {
            acc = xxh_merge(acc, lane_acc);
        }
        acc
    };
    acc = acc.wrapping_add(input.len() as u64);
    while rest.len() >= 8 {
        acc ^= xxh_round(0, le64(rest));
        acc = acc
            .rotate_left(27)
            .wrapping_mul(PRIME64_1)
            .wrapping_add(PRIME64_4);
        rest = &rest[8..];
    }
    if rest.len() >= 4 {
        let lane = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as u64;
        acc ^= lane.wrapping_mul(PRIME64_1);
        acc = acc
            .rotate_left(23)
            .wrapping_mul(PRIME64_2)
            .wrapping_add(PRIME64_3);
        rest = &rest[4..];
    }
    for &b in rest {
        acc ^= (b as u64).wrapping_mul(PRIME64_5);
        acc = acc.rotate_left(11).wrapping_mul(PRIME64_1);
    }
    acc ^= acc >> 33;
    acc = acc.wrapping_mul(PRIME64_2);
    acc ^= acc >> 29;
    acc = acc.wrapping_mul(PRIME64_3);
    acc ^ (acc >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame header: single segment, 1-byte content size, optional checksum.
    fn frame(content: &[u8], blocks: &[u8], checksum: bool) -> Vec<u8> {
        let mut f = MAGIC.to_le_bytes().to_vec();
        f.push(0x20 | if checksum { 4 } else { 0 });
        f.push(content.len() as u8);
        f.extend_from_slice(blocks);
        if checksum {
            f.extend_from_slice(&(xxh64(content, 0) as u32).to_le_bytes());
        }
        f
    }

    fn block_header(last: bool, kind: u32, size: u32) -> [u8; 3] {
        let v = (size << 3) | (kind << 1) | last as u32;
        [v as u8, (v >> 8) as u8, (v >> 16) as u8]
    }

    #[test]
    fn raw_and_rle_blocks_and_checksum() {
        let mut blocks = block_header(false, 0, 5).to_vec();
        blocks.extend_from_slice(b"hello");
        blocks.extend_from_slice(&block_header(true, 1, 3));
        blocks.push(b'!');
        let data = frame(b"hello!!!", &blocks, true);
        assert_eq!(decompress(&data, 8).unwrap(), b"hello!!!");

        let mut bad = data.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(decompress(&bad, 8), Err(ZstdError::Checksum));
        assert!(matches!(
            decompress(&data, 7),
            Err(ZstdError::TooLong { .. })
        ));
        assert!(matches!(
            decompress(&data, 9),
            Err(ZstdError::TooShort { .. })
        ));
    }

    #[test]
    fn concatenated_and_skippable_frames() {
        let mut blocks = block_header(true, 0, 2).to_vec();
        blocks.extend_from_slice(b"ab");
        let mut data = frame(b"ab", &blocks, false);
        data.extend_from_slice(&0x184D_2A5Fu32.to_le_bytes());
        data.extend_from_slice(&3u32.to_le_bytes());
        data.extend_from_slice(b"xyz");
        data.extend_from_slice(&frame(b"ab", &blocks, true));
        assert_eq!(decompress(&data, 4).unwrap(), b"abab");
        assert_eq!(decompress(&[], 0).unwrap(), b"");
    }

    #[test]
    fn refuses_bad_frames() {
        assert!(decompress(b"\x28\xB5\x2F", 0).is_err());
        assert!(decompress(b"\x00\x00\x00\x00", 0).is_err());
        // Dictionary id 7.
        let data = [0x28, 0xB5, 0x2F, 0xFD, 0x21, 7, 0, 1, 0, 0];
        assert_eq!(
            decompress(&data, 0),
            Err(ZstdError::Unsupported("dictionaries"))
        );
        // Reserved block type.
        let mut blocks = block_header(true, 3, 0).to_vec();
        blocks.push(0);
        assert!(decompress(&frame(b"", &blocks, false), 0).is_err());
    }

    /// Appendix A of the format document lists the predefined tables.
    #[test]
    fn predefined_tables_match_appendix_a() {
        let ll = Fse::build(LL_TABLE.default, 6).unwrap();
        let row = |t: &Fse, i: usize| (t.entries[i].symbol, t.entries[i].bits, t.entries[i].base);
        assert_eq!(row(&ll, 0), (0, 4, 0));
        assert_eq!(row(&ll, 1), (0, 4, 16));
        assert_eq!(row(&ll, 2), (1, 5, 32));
        assert_eq!(row(&ll, 8), (10, 5, 0));
        assert_eq!(row(&ll, 53), (15, 6, 0));
        assert_eq!(row(&ll, 54), (17, 5, 32));
        assert_eq!(row(&ll, 59), (24, 5, 32));
        assert_eq!(row(&ll, 60), (35, 6, 0));
        assert_eq!(row(&ll, 63), (32, 6, 0));

        let of = Fse::build(OF_TABLE.default, 5).unwrap();
        let want: [(u8, u8, u16); 32] = [
            (0, 5, 0),
            (6, 4, 0),
            (9, 5, 0),
            (15, 5, 0),
            (21, 5, 0),
            (3, 5, 0),
            (7, 4, 0),
            (12, 5, 0),
            (18, 5, 0),
            (23, 5, 0),
            (5, 5, 0),
            (8, 4, 0),
            (14, 5, 0),
            (20, 5, 0),
            (2, 5, 0),
            (7, 4, 16),
            (11, 5, 0),
            (17, 5, 0),
            (22, 5, 0),
            (4, 5, 0),
            (8, 4, 16),
            (13, 5, 0),
            (19, 5, 0),
            (1, 5, 0),
            (6, 4, 16),
            (10, 5, 0),
            (16, 5, 0),
            (28, 5, 0),
            (27, 5, 0),
            (26, 5, 0),
            (25, 5, 0),
            (24, 5, 0),
        ];
        for (i, w) in want.into_iter().enumerate() {
            assert_eq!(row(&of, i), w, "offset row {i}");
        }
        assert!(Fse::build(ML_TABLE.default, 6).is_ok());
    }

    /// The worked example in `From normalized distribution to decoding
    /// tables`: probability 5 at accuracy log 7. There the symbol starts at
    /// state 1 (1, 84, 39, 122, 77); here at 0, one lower each, which gives
    /// the same widths and baselines.
    #[test]
    fn fse_spreads_like_the_worked_example() {
        let t = Fse::build(&[5, 123], 7).unwrap();
        let rows: Vec<_> = (0..128)
            .filter(|&i| t.entries[i].symbol == 0)
            .map(|i| (i, t.entries[i].bits, t.entries[i].base))
            .collect();
        assert_eq!(
            rows,
            [
                (0, 5, 32),
                (38, 5, 64),
                (76, 5, 96),
                (83, 4, 0),
                (121, 4, 16)
            ]
        );
    }

    /// The example in `Huffman Tree Description`: weights A-E given, F
    /// deduced; codes from `Conversion from weights to Huffman prefix codes`.
    #[test]
    fn huffman_example() {
        let mut w = vec![0u8; 65];
        w.extend_from_slice(&[4, 3, 2, 0, 1]);
        let h = Huffman::from_weights(w).unwrap();
        assert_eq!(h.max_bits, 4);
        assert_eq!(h.entries[0], (b'E', 4));
        assert_eq!(h.entries[1], (b'F', 4));
        assert_eq!(h.entries[2], (b'C', 3));
        assert_eq!(h.entries[4], (b'B', 2));
        assert_eq!(h.entries[8], (b'A', 1));
        // `ABEF` (`Huffman-coded Streams`). The document's sample stream,
        // `00010000 00001101`, gives E the code 0001 and F 0000, the other way
        // round from its own table above, so it reads back as `ABFE`. This
        // follows the table (codes ascend in symbol order within a weight).
        let mut out = Vec::new();
        h.decode_stream(&[0b0000_0001, 0b0000_1101], 4, &mut out)
            .unwrap();
        assert_eq!(out, b"ABEF");
    }

    #[test]
    fn repeat_offsets_follow_the_table() {
        let mut reps = [1u64, 4, 8];
        // (offset_value, literals_length, Repeated_Offset1..3 after).
        let steps = [
            (1114, 11, [1111, 1, 4]),
            (1, 22, [1111, 1, 4]),
            (2225, 22, [2222, 1111, 1]),
            (1114, 111, [1111, 2222, 1111]),
            (3336, 33, [3333, 1111, 2222]),
            (2, 22, [1111, 3333, 2222]),
            (3, 33, [2222, 1111, 3333]),
            (3, 0, [2221, 2222, 1111]),
            (1, 0, [2222, 2221, 1111]),
        ];
        for (value, ll, rep) in steps {
            Frame::next_offset(&mut reps, value, ll).unwrap();
            assert_eq!(reps, rep, "after {value}");
        }
    }

    #[test]
    fn backward_bits_skip_padding() {
        let mut b = BackBits::new(&[0b1010_1010, 0b0000_0101]).unwrap();
        assert_eq!(b.remaining(), 10);
        assert_eq!(b.read(2), 0b01);
        assert_eq!(b.read(4), 0b1010);
        assert_eq!(b.read(6), 0b10_1000);
        assert_eq!(b.remaining(), -2);
        assert!(BackBits::new(&[1, 0]).is_err());
    }
}
