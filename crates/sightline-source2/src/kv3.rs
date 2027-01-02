//! Binary KeyValues3 (KV3), the format of most compiled-resource blocks:
//! materials, models, meshes, worlds and world nodes.
//!
//! Ported from ValveResourceFormat
//! ([`BinaryKV3.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/BinaryKV3.cs)
//! at the 21.2 tag, `6203e8a`), research §18.2. Versions 1-5 are read,
//! uncompressed, LZ4 or zstd (Sightline's own [`zstd`] decoder, research
//! §18.7). zstd with a dictionary and the old `VKV3` form give
//! [`Error::Unsupported`]; CS2's files don't use them.
//!
//! - Magic `KV3\x01`..`KV3\x05` (`0x4B563301`..), a 16-byte format GUID,
//!   a compression method `u32` (0 none, 1 LZ4, 2 zstd), then counts
//!   (`ReadHeader`, L424-518).
//! - The data is split into lanes of 1-, 2-, 4- and 8-byte values, each
//!   lane aligned to its size, plus a string table and a stream of type
//!   bytes. Before version 5 all of it is one buffer. Version 5 has two
//!   buffers: the second holds object lengths, its own lanes and the types
//!   (the main buffer); the first holds the strings and the lanes that
//!   `ARRAY_TYPE_AUXILIARY_BUFFER` elements read from (`ReadBuffer`,
//!   L536-858).
//! - Each LZ4 buffer is one block of known size. Binary blobs follow the
//!   buffers in 16 KiB LZ4 frames that chain across blobs.
//! - Each zstd buffer is a zstd stream of known size. In version 5 the
//!   blobs follow as one more zstd stream that decodes to all of them in
//!   order. Before version 5 the first buffer's stream decodes to the
//!   buffer and then the blobs (`SizeDecompressedBuffer1`, L172-176;
//!   blobs L800-822).
//! - Values are read depth first: a type byte (with an optional flag byte),
//!   object member names from the main 4-byte lane as string indices,
//!   lengths from the main 4-byte lane (object lengths from their own list
//!   in version 5), primitives from their lane (`ReadValue`, L1009-1150).

use crate::{Error, lz4, zstd};

const MAGIC0: u32 = 0x0356_4B56; // "VKV\x03"
const SIGNATURE: u32 = 0x4B56_3300; // "\x00 3VK" before the version byte
const TRAILER: u32 = 0xFFEE_DD00;
const LZ4_FRAME_SIZE: usize = 16384;
/// Deeper nesting than this is refused rather than risking the stack.
const MAX_DEPTH: usize = 256;

/// A KV3 value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// Both FLOAT and DOUBLE.
    Float(f64),
    String(String),
    Blob(Vec<u8>),
    Array(Vec<Value>),
    /// Members in file order. A repeated name replaces the earlier value,
    /// as VRF does.
    Object(Vec<(String, Value)>),
}

impl Value {
    /// The member `key` of an object.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// Any integer that fits, or a bool.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Value::Int(i) => Some(i),
            Value::UInt(u) => i64::try_from(u).ok(),
            Value::Bool(b) => Some(i64::from(b)),
            _ => None,
        }
    }

    /// Any number.
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Float(f) => Some(f),
            Value::Int(i) => Some(i as f64),
            Value::UInt(u) => Some(u as f64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            Value::Int(i) => Some(i != 0),
            Value::UInt(u) => Some(u != 0),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The bytes of a binary blob.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Blob(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }

    /// Elements of an array member, or nothing.
    pub fn items(&self, key: &str) -> &[Value] {
        self.get(key).and_then(Value::as_array).unwrap_or_default()
    }
}

/// Whether `block` starts with a binary KV3 magic (any version, including
/// the unsupported `VKV3`).
pub fn is_kv3(block: &[u8]) -> bool {
    block.get(..4).is_some_and(|m| {
        let m = u32::from_le_bytes([m[0], m[1], m[2], m[3]]);
        m == MAGIC0 || (m & 0xFFFF_FF00 == SIGNATURE && (1..=5).contains(&(m & 0xFF)))
    })
}

/// Parses a binary KV3 block into its root value.
pub fn parse(block: &[u8]) -> Result<Value, Error> {
    let mut r = Cursor {
        data: block,
        pos: 0,
    };
    let magic = r.u32()?;
    if magic == MAGIC0 {
        return Err(Error::unsupported("KV3 version 0 (VKV3)"));
    }
    if magic & 0xFFFF_FF00 != SIGNATURE {
        return Err(Error::format(format!(
            "not binary KV3 (magic {magic:#010x})"
        )));
    }
    let version = (magic & 0xFF) as u8;
    if !(1..=5).contains(&version) {
        return Err(Error::unsupported(format!("KV3 version {version}")));
    }
    let h = Header::read(version, &mut r)?;

    // Buffer 1: lanes, then (before v5) strings, types and blob sizes.
    // Before v5, zstd's stream goes on into the blobs (L172-176).
    let zstd_blobs_in_buffer1 = h.compression == ZSTD && version < 5;
    let mut buffer1 = read_buffer(
        &mut r,
        h.compression,
        if zstd_blobs_in_buffer1 {
            h.size_buffer1
                .checked_add(h.size_blobs)
                .ok_or_else(|| Error::format("KV3 sizes overflow"))?
        } else {
            h.size_buffer1
        },
        h.size_compressed_buffer1,
    )?;
    let blob_data = zstd_blobs_in_buffer1.then(|| buffer1.split_off(h.size_buffer1));
    let (mut lanes1, mut offset) = split_lanes(
        &buffer1,
        0,
        [
            h.count_bytes1,
            h.count_bytes2,
            h.count_bytes4,
            h.count_bytes8,
        ],
        version < 5,
    )?;
    let count_strings = nonneg(lanes1.read_i32_from(Lane::B4)?, "string count")?;
    let mut strings = Vec::new();

    let buffer2;
    let main: Lanes;
    let aux: Option<Lanes>;
    let types: &[u8];
    let object_lengths: &[u8];
    let mut blob_sizes: &[u8] = &[];

    if version >= 5 {
        let mut b1 = lanes1.b1;
        read_strings(&mut b1, count_strings, &mut strings)?;
        lanes1.b1 = b1;
        buffer2 = read_buffer(
            &mut r,
            h.compression,
            h.size_buffer2,
            h.size_compressed_buffer2,
        )?;
        let lengths_end = mul(h.count_objects_buffer2, 4)?;
        object_lengths = buffer2
            .get(..lengths_end)
            .ok_or_else(|| Error::format("KV3 object lengths run past buffer 2"))?;
        let (lanes2, mut off2) = split_lanes(
            &buffer2,
            lengths_end,
            [
                h.count_bytes1_buffer2,
                h.count_bytes2_buffer2,
                h.count_bytes4_buffer2,
                h.count_bytes8_buffer2,
            ],
            false,
        )?;
        types = slice(&buffer2, off2, h.count_types, "types")?;
        off2 += h.count_types;
        if h.count_blocks == 0 {
            check_trailer(&buffer2, off2)?;
        } else {
            blob_sizes = &buffer2[off2..];
        }
        main = lanes2;
        aux = Some(lanes1);
    } else {
        let mut rest = buffer1.get(offset..).unwrap_or_default();
        let strings_start = offset;
        offset += read_strings(&mut rest, count_strings, &mut strings)?;
        let types_len = if version == 1 {
            h.size_uncompressed_total
                .checked_sub(offset + 4)
                .ok_or_else(|| Error::format("KV3 types length is negative"))?
        } else {
            (h.count_types + strings_start)
                .checked_sub(offset)
                .ok_or_else(|| Error::format("KV3 types length is negative"))?
        };
        types = slice(&buffer1, offset, types_len, "types")?;
        offset += types_len;
        if h.count_blocks == 0 {
            check_trailer(&buffer1, offset)?;
        } else {
            blob_sizes = &buffer1[offset..];
        }
        object_lengths = &[];
        main = lanes1;
        aux = None;
    }

    let blobs = if h.count_blocks > 0 {
        read_blobs(&mut r, &h, blob_sizes, blob_data)?
    } else {
        Vec::new()
    };

    let mut ctx = Context {
        version,
        types,
        strings,
        main,
        aux,
        object_lengths,
        blobs,
        next_blob: 0,
    };
    let root_type = ctx.read_type()?;
    ctx.read_value(root_type, LaneSel::Main, 0)
}

#[derive(Debug, Default)]
struct Header {
    compression: u32,
    frame_size: usize,
    count_bytes1: usize,
    count_bytes2: usize,
    count_bytes4: usize,
    count_bytes8: usize,
    count_types: usize,
    size_uncompressed_total: usize,
    size_compressed_total: usize,
    count_blocks: usize,
    size_blobs: usize,
    size_buffer1: usize,
    size_compressed_buffer1: usize,
    size_buffer2: usize,
    size_compressed_buffer2: usize,
    count_bytes1_buffer2: usize,
    count_bytes2_buffer2: usize,
    count_bytes4_buffer2: usize,
    count_bytes8_buffer2: usize,
    count_objects_buffer2: usize,
}

const NONE: u32 = 0;
const LZ4: u32 = 1;
const ZSTD: u32 = 2;

impl Header {
    fn read(version: u8, r: &mut Cursor) -> Result<Self, Error> {
        r.bytes(16)?; // format GUID
        let mut h = Header {
            compression: r.u32()?,
            ..Header::default()
        };
        match h.compression {
            NONE | LZ4 | ZSTD => {}
            c => return Err(Error::unsupported(format!("KV3 compression method {c}"))),
        }
        if version == 1 {
            h.count_bytes1 = r.count("bytes1")?;
            h.count_bytes4 = r.count("bytes4")?;
            h.count_bytes8 = r.count("bytes8")?;
            h.size_uncompressed_total = r.count("size")?;
            h.size_compressed_total = r.data.len() - r.pos;
        } else {
            let dictionary = r.u16()?;
            if dictionary != 0 {
                return Err(Error::unsupported(format!(
                    "KV3 compression dictionary {dictionary}"
                )));
            }
            h.frame_size = usize::from(r.u16()?);
            let expected = if h.compression == LZ4 {
                LZ4_FRAME_SIZE
            } else {
                0
            };
            if h.frame_size != expected {
                return Err(Error::format(format!("KV3 frame size {}", h.frame_size)));
            }
            h.count_bytes1 = r.count("bytes1")?;
            h.count_bytes4 = r.count("bytes4")?;
            h.count_bytes8 = r.count("bytes8")?;
            h.count_types = r.count("types")?;
            r.u16()?; // object count (a hint)
            r.u16()?; // array count (a hint)
            h.size_uncompressed_total = r.count("size")?;
            h.size_compressed_total = r.count("compressed size")?;
            h.count_blocks = r.count("blob count")?;
            h.size_blobs = r.count("blob size")?;
        }
        if version >= 4 {
            h.count_bytes2 = r.count("bytes2")?;
            let frame_sizes = r.count("blob frame sizes")?;
            if h.compression == ZSTD && version >= 5 && frame_sizes != 0 {
                return Err(Error::format(format!(
                    "zstd KV3 has {frame_sizes} bytes of blob frame sizes"
                )));
            }
        }
        if version >= 5 {
            h.size_buffer1 = r.count("buffer 1 size")?;
            h.size_compressed_buffer1 = r.count("buffer 1 compressed size")?;
            h.size_buffer2 = r.count("buffer 2 size")?;
            h.size_compressed_buffer2 = r.count("buffer 2 compressed size")?;
            h.count_bytes1_buffer2 = r.count("buffer 2 bytes1")?;
            h.count_bytes2_buffer2 = r.count("buffer 2 bytes2")?;
            h.count_bytes4_buffer2 = r.count("buffer 2 bytes4")?;
            h.count_bytes8_buffer2 = r.count("buffer 2 bytes8")?;
            r.u32()?; // node count (a hint)
            h.count_objects_buffer2 = r.count("buffer 2 objects")?;
            r.u32()?; // array count (a hint)
            r.u32()?; // array element count (a hint)
        } else {
            h.size_buffer1 = h.size_uncompressed_total;
            h.size_compressed_buffer1 = h.size_compressed_total;
        }
        Ok(h)
    }
}

fn read_buffer(
    r: &mut Cursor,
    compression: u32,
    size: usize,
    compressed: usize,
) -> Result<Vec<u8>, Error> {
    match compression {
        LZ4 => Ok(lz4::decompress(r.bytes(compressed)?, size)?),
        ZSTD => Ok(zstd::decompress(r.bytes(compressed)?, size)?),
        _ => Ok(r.bytes(size)?.to_vec()),
    }
}

/// Splits the 1/2/4/8-byte lanes off `buf` from `start`, each aligned to
/// its size. Before v5 the end is aligned to 8 even with no 8-byte lane.
fn split_lanes(
    buf: &[u8],
    start: usize,
    counts: [usize; 4],
    pad_to_8: bool,
) -> Result<(Lanes<'_>, usize), Error> {
    let mut offset = start;
    let mut lanes = Lanes::default();
    for (i, (&count, size)) in counts.iter().zip([1usize, 2, 4, 8]).enumerate() {
        if count == 0 {
            continue;
        }
        offset = offset.next_multiple_of(size);
        let lane = slice(buf, offset, mul(count, size)?, "lane")?;
        offset += lane.len();
        match i {
            0 => lanes.b1 = lane,
            1 => lanes.b2 = lane,
            2 => lanes.b4 = lane,
            _ => lanes.b8 = lane,
        }
    }
    if counts[3] == 0 && pad_to_8 {
        offset = offset.next_multiple_of(8);
    }
    Ok((lanes, offset))
}

/// Reads `count` null-terminated strings from the front of `buf`, advancing
/// it. Returns the bytes used.
fn read_strings(buf: &mut &[u8], count: usize, out: &mut Vec<String>) -> Result<usize, Error> {
    if count > buf.len() {
        return Err(Error::format("KV3 string table is truncated"));
    }
    out.reserve(count);
    let mut used = 0;
    for _ in 0..count {
        let end = buf
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| Error::format("KV3 string table is truncated"))?;
        out.push(String::from_utf8_lossy(&buf[..end]).into_owned());
        *buf = &buf[end + 1..];
        used += end + 1;
    }
    Ok(used)
}

/// Blob lengths, then a trailer, then (LZ4) the compressed size of each
/// frame. Blob data follows the buffers in the block (L700-822), or for
/// zstd before v5 is `decoded`, the end of buffer 1's stream.
fn read_blobs(
    r: &mut Cursor,
    h: &Header,
    sizes: &[u8],
    decoded: Option<Vec<u8>>,
) -> Result<Vec<Vec<u8>>, Error> {
    let mut sizes = Cursor {
        data: sizes,
        pos: 0,
    };
    let mut lengths = Vec::with_capacity(h.count_blocks.min(sizes.data.len() / 4));
    let mut remaining = h.size_blobs;
    for _ in 0..h.count_blocks {
        let len = sizes.count("blob length")?;
        remaining = remaining
            .checked_sub(len)
            .ok_or_else(|| Error::format("KV3 blob lengths exceed the blob total"))?;
        lengths.push(len);
    }
    if remaining != 0 {
        return Err(Error::format(
            "KV3 blob lengths fall short of the blob total",
        ));
    }
    if sizes.u32()? != TRAILER {
        return Err(Error::format("KV3 blob sizes trailer is wrong"));
    }
    let mut blobs = Vec::with_capacity(lengths.len());
    if h.compression == LZ4 {
        // One buffer for all blobs, so frames can refer back across blobs.
        let mut all = Vec::with_capacity(h.size_blobs);
        for &len in &lengths {
            let start = all.len();
            while all.len() - start < len {
                let compressed = usize::from(sizes.u16()?);
                let want = (len - (all.len() - start)).min(h.frame_size);
                lz4::decompress_append(r.bytes(compressed)?, &mut all, want)?;
            }
        }
        split_blobs(&all, &lengths, &mut blobs);
    } else if h.compression == ZSTD {
        let all = match decoded {
            Some(all) => all,
            None => {
                // v5: one more stream that decodes to exactly the blobs.
                let compressed = h
                    .size_compressed_total
                    .checked_sub(h.size_compressed_buffer1)
                    .and_then(|n| n.checked_sub(h.size_compressed_buffer2))
                    .ok_or_else(|| Error::format("KV3 compressed sizes don't add up"))?;
                zstd::decompress(r.bytes(compressed)?, h.size_blobs)?
            }
        };
        split_blobs(&all, &lengths, &mut blobs);
    } else {
        for &len in &lengths {
            blobs.push(r.bytes(len)?.to_vec());
        }
    }
    if r.u32()? != TRAILER {
        return Err(Error::format("KV3 blob trailer is wrong"));
    }
    Ok(blobs)
}

/// Cuts `all` (exactly the sum of `lengths`) into one blob per length.
fn split_blobs(all: &[u8], lengths: &[usize], blobs: &mut Vec<Vec<u8>>) {
    let mut at = 0;
    for &len in lengths {
        blobs.push(all[at..at + len].to_vec());
        at += len;
    }
}

fn check_trailer(buf: &[u8], at: usize) -> Result<(), Error> {
    let t = slice(buf, at, 4, "trailer")?;
    if u32::from_le_bytes([t[0], t[1], t[2], t[3]]) != TRAILER {
        return Err(Error::format("KV3 trailer is wrong"));
    }
    Ok(())
}

fn slice<'a>(buf: &'a [u8], at: usize, len: usize, what: &str) -> Result<&'a [u8], Error> {
    at.checked_add(len)
        .and_then(|end| buf.get(at..end))
        .ok_or_else(|| Error::format(format!("KV3 {what} runs past its buffer")))
}

fn mul(count: usize, size: usize) -> Result<usize, Error> {
    count
        .checked_mul(size)
        .ok_or_else(|| Error::format("KV3 count overflows"))
}

fn nonneg(v: i32, what: &str) -> Result<usize, Error> {
    usize::try_from(v).map_err(|_| Error::format(format!("KV3 {what} is negative ({v})")))
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let b = slice(self.data, self.pos, n, "data")?;
        self.pos += n;
        Ok(b)
    }
    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// An `i32` count or size, refused if negative.
    fn count(&mut self, what: &str) -> Result<usize, Error> {
        nonneg(self.u32()? as i32, what)
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Lanes<'a> {
    b1: &'a [u8],
    b2: &'a [u8],
    b4: &'a [u8],
    b8: &'a [u8],
}

#[derive(Clone, Copy)]
enum Lane {
    B1,
    B2,
    B4,
    B8,
}

impl<'a> Lanes<'a> {
    fn take<const N: usize>(&mut self, lane: Lane) -> Result<[u8; N], Error> {
        let l = match lane {
            Lane::B1 => &mut self.b1,
            Lane::B2 => &mut self.b2,
            Lane::B4 => &mut self.b4,
            Lane::B8 => &mut self.b8,
        };
        if l.len() < N {
            return Err(Error::format("KV3 value lane ran out"));
        }
        let (head, rest) = l.split_at(N);
        *l = rest;
        Ok(head.try_into().expect("N bytes"))
    }
    fn read_i32_from(&mut self, lane: Lane) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.take::<4>(lane)?))
    }
}

#[derive(Clone, Copy)]
enum LaneSel {
    Main,
    Aux,
}

struct Context<'a> {
    version: u8,
    types: &'a [u8],
    strings: Vec<String>,
    main: Lanes<'a>,
    /// Version 5's buffer 1 lanes. Before v5 the auxiliary lanes are the
    /// main ones.
    aux: Option<Lanes<'a>>,
    object_lengths: &'a [u8],
    blobs: Vec<Vec<u8>>,
    next_blob: usize,
}

// Node types (`BinaryKV3.NodeType.cs`).
const NULL: u8 = 1;
const BOOLEAN: u8 = 2;
const INT64: u8 = 3;
const UINT64: u8 = 4;
const DOUBLE: u8 = 5;
const STRING: u8 = 6;
const BINARY_BLOB: u8 = 7;
const ARRAY: u8 = 8;
const OBJECT: u8 = 9;
const ARRAY_TYPED: u8 = 10;
const INT32: u8 = 11;
const UINT32: u8 = 12;
const BOOLEAN_TRUE: u8 = 13;
const BOOLEAN_FALSE: u8 = 14;
const INT64_ZERO: u8 = 15;
const INT64_ONE: u8 = 16;
const DOUBLE_ZERO: u8 = 17;
const DOUBLE_ONE: u8 = 18;
const FLOAT: u8 = 19;
const INT16: u8 = 20;
const UINT16: u8 = 21;
const INT8: u8 = 22;
const UINT8: u8 = 23;
const ARRAY_TYPE_BYTE_LENGTH: u8 = 24;
const ARRAY_TYPE_AUXILIARY_BUFFER: u8 = 25;
const UINT32_ZERO: u8 = 26;
const UINT32_ONE: u8 = 27;

impl<'a> Context<'a> {
    fn lanes(&mut self, sel: LaneSel) -> &mut Lanes<'a> {
        match (sel, &mut self.aux) {
            (LaneSel::Aux, Some(aux)) => aux,
            _ => &mut self.main,
        }
    }

    fn type_byte(&mut self) -> Result<u8, Error> {
        let (&b, rest) = self
            .types
            .split_first()
            .ok_or_else(|| Error::format("KV3 types ran out"))?;
        self.types = rest;
        Ok(b)
    }

    /// The node type. Flags (string resource kinds, object subclasses) are
    /// read past and dropped (`ReadType`, L859-900).
    fn read_type(&mut self) -> Result<u8, Error> {
        let b = self.type_byte()?;
        if self.version >= 3 {
            if b & 0x80 != 0 {
                self.type_byte()?;
            }
            if b & 0x40 != 0 {
                self.type_byte()?;
            }
            Ok(b & 0x3F)
        } else {
            if b & 0x80 != 0 {
                self.type_byte()?;
            }
            Ok(b & 0x7F)
        }
    }

    /// Out-of-range string indices, including -1, are the empty string.
    fn string(&self, id: i32) -> String {
        usize::try_from(id)
            .ok()
            .and_then(|i| self.strings.get(i))
            .cloned()
            .unwrap_or_default()
    }

    fn main_i32(&mut self) -> Result<i32, Error> {
        self.main.read_i32_from(Lane::B4)
    }

    fn read_value(&mut self, kind: u8, lane: LaneSel, depth: usize) -> Result<Value, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::format("KV3 nesting is too deep"));
        }
        Ok(match kind {
            NULL => Value::Null,
            BOOLEAN_TRUE => Value::Bool(true),
            BOOLEAN_FALSE => Value::Bool(false),
            INT64_ZERO => Value::Int(0),
            INT64_ONE => Value::Int(1),
            DOUBLE_ZERO => Value::Float(0.0),
            DOUBLE_ONE => Value::Float(1.0),
            UINT32_ZERO => Value::UInt(0),
            UINT32_ONE => Value::UInt(1),
            BOOLEAN => Value::Bool(self.lanes(lane).take::<1>(Lane::B1)?[0] != 0),
            INT8 => Value::Int(i64::from(self.lanes(lane).take::<1>(Lane::B1)?[0] as i8)),
            UINT8 => Value::UInt(u64::from(self.lanes(lane).take::<1>(Lane::B1)?[0])),
            INT16 => Value::Int(i64::from(i16::from_le_bytes(
                self.lanes(lane).take(Lane::B2)?,
            ))),
            UINT16 => Value::UInt(u64::from(u16::from_le_bytes(
                self.lanes(lane).take(Lane::B2)?,
            ))),
            INT32 => Value::Int(i64::from(i32::from_le_bytes(
                self.lanes(lane).take(Lane::B4)?,
            ))),
            UINT32 => Value::UInt(u64::from(u32::from_le_bytes(
                self.lanes(lane).take(Lane::B4)?,
            ))),
            FLOAT => Value::Float(f64::from(f32::from_le_bytes(
                self.lanes(lane).take(Lane::B4)?,
            ))),
            INT64 => Value::Int(i64::from_le_bytes(self.lanes(lane).take(Lane::B8)?)),
            UINT64 => Value::UInt(u64::from_le_bytes(self.lanes(lane).take(Lane::B8)?)),
            DOUBLE => Value::Float(f64::from_le_bytes(self.lanes(lane).take(Lane::B8)?)),
            STRING => {
                let id = self.main_i32()?;
                Value::String(self.string(id))
            }
            BINARY_BLOB if self.version < 2 => {
                let len = self.main_i32()?;
                let len = usize::try_from(len).unwrap_or(0);
                if self.main.b1.len() < len {
                    return Err(Error::format("KV3 v1 blob runs past its lane"));
                }
                let (blob, rest) = self.main.b1.split_at(len);
                self.main.b1 = rest;
                Value::Blob(blob.to_vec())
            }
            BINARY_BLOB => {
                let blob = self
                    .blobs
                    .get_mut(self.next_blob)
                    .ok_or_else(|| Error::format("KV3 has fewer blobs than it uses"))?;
                self.next_blob += 1;
                Value::Blob(std::mem::take(blob))
            }
            ARRAY => {
                let len = nonneg(self.main_i32()?, "array length")?;
                let mut items = Vec::with_capacity(len.min(self.types.len()));
                for _ in 0..len {
                    let t = self.read_type()?;
                    items.push(self.read_value(t, LaneSel::Main, depth + 1)?);
                }
                Value::Array(items)
            }
            ARRAY_TYPED | ARRAY_TYPE_BYTE_LENGTH | ARRAY_TYPE_AUXILIARY_BUFFER => {
                let len = if kind == ARRAY_TYPED {
                    nonneg(self.main_i32()?, "typed array length")?
                } else {
                    usize::from(self.main.take::<1>(Lane::B1)?[0])
                };
                if len == 0 && self.version >= 2 {
                    return Err(Error::format("KV3 typed array is empty"));
                }
                let sub = self.read_type()?;
                let elements = if kind == ARRAY_TYPE_AUXILIARY_BUFFER {
                    LaneSel::Aux
                } else {
                    LaneSel::Main
                };
                // Elements are read one after another from the lane, which is
                // what VRF's packed arrays do in one go (L941-993).
                let mut items = Vec::with_capacity(len.min(1 << 20));
                for _ in 0..len {
                    items.push(self.read_value(sub, elements, depth + 1)?);
                }
                Value::Array(items)
            }
            OBJECT => {
                let len = if self.version >= 5 {
                    if self.object_lengths.len() < 4 {
                        return Err(Error::format("KV3 object lengths ran out"));
                    }
                    let (head, rest) = self.object_lengths.split_at(4);
                    self.object_lengths = rest;
                    i32::from_le_bytes(head.try_into().expect("4 bytes"))
                } else {
                    self.main_i32()?
                };
                let len = nonneg(len, "object length")?;
                let mut members: Vec<(String, Value)> =
                    Vec::with_capacity(len.min(self.types.len()));
                for _ in 0..len {
                    let t = self.read_type()?;
                    let id = self.main_i32()?;
                    let name = self.string(id);
                    let value = self.read_value(t, LaneSel::Main, depth + 1)?;
                    match members.iter_mut().find(|(k, _)| *k == name) {
                        Some(slot) => slot.1 = value,
                        None => members.push((name, value)),
                    }
                }
                Value::Object(members)
            }
            other => return Err(Error::format(format!("unknown KV3 node type {other}"))),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds an uncompressed version 4 KV3 (one buffer) from lanes,
    /// strings and types.
    fn build_v4(
        b1: &[u8],
        b2: &[u8],
        b4: &[u8],
        b8: &[u8],
        strings: &[&str],
        types: &[u8],
    ) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b1);
        if !b2.is_empty() {
            buf.resize(buf.len().next_multiple_of(2), 0);
            buf.extend_from_slice(b2);
        }
        // The 4-byte lane always holds the string count first.
        buf.resize(buf.len().next_multiple_of(4), 0);
        buf.extend_from_slice(&(strings.len() as i32).to_le_bytes());
        buf.extend_from_slice(b4);
        buf.resize(buf.len().next_multiple_of(8), 0);
        buf.extend_from_slice(b8);
        let strings_start = buf.len();
        for s in strings {
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        let count_types = buf.len() - strings_start + types.len();
        buf.extend_from_slice(types);
        buf.extend_from_slice(&TRAILER.to_le_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(&(SIGNATURE | 4).to_le_bytes());
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&NONE.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // dictionary
        out.extend_from_slice(&0u16.to_le_bytes()); // frame size
        for v in [b1.len(), b4.len() / 4 + 1, b8.len() / 8, count_types] {
            out.extend_from_slice(&(v as i32).to_le_bytes());
        }
        out.extend_from_slice(&[0; 4]); // object/array count hints
        for v in [buf.len(), buf.len(), 0, 0, b2.len() / 2, 0] {
            out.extend_from_slice(&(v as i32).to_le_bytes());
        }
        out.extend_from_slice(&buf);
        out
    }

    fn i32s(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn reads_an_object_of_every_lane() {
        // { name = "wall", n = -2 (int16), f = 0.5 (float), big = 7 (int64),
        //   ok = true, list = [1u8, 2u8] (typed by byte length) }
        let b4 = [
            i32s(&[6, 0, 1]),              // object length, key "name", value "wall"
            i32s(&[2]),                    // key "n"
            i32s(&[3]),                    // key "f"
            0.5f32.to_le_bytes().to_vec(), // value
            i32s(&[4, 5, 6]),              // keys "big", "ok", "list"
        ]
        .concat();
        let b1 = [2u8, 1, 2]; // list length 2, elements 1 and 2
        let b2 = (-2i16).to_le_bytes();
        let b8 = 7i64.to_le_bytes();
        let types = [
            OBJECT,
            STRING,
            INT16,
            FLOAT,
            INT64,
            BOOLEAN_TRUE,
            ARRAY_TYPE_BYTE_LENGTH,
            UINT8,
        ];
        let kv = build_v4(
            &b1,
            &b2,
            &b4,
            &b8,
            &["name", "wall", "n", "f", "big", "ok", "list"],
            &types,
        );
        let v = parse(&kv).unwrap();
        assert_eq!(v.get("name").and_then(Value::as_str), Some("wall"));
        assert_eq!(v.get("n").and_then(Value::as_i64), Some(-2));
        assert_eq!(v.get("f").and_then(Value::as_f64), Some(0.5));
        assert_eq!(v.get("big").and_then(Value::as_i64), Some(7));
        assert_eq!(v.get("ok").and_then(Value::as_bool), Some(true));
        assert_eq!(v.items("list"), &[Value::UInt(1), Value::UInt(2)]);
    }

    #[test]
    fn repeated_names_replace_and_bad_strings_are_empty() {
        // { a = 1, a = 2, (string -1) = null }
        let b4 = i32s(&[3, 0, 0, -1]);
        let types = [OBJECT, UINT32_ONE, INT32, NULL];
        let mut b4_full = b4.clone();
        b4_full.splice(12..12, i32s(&[2])); // value of the second "a"
        let kv = build_v4(&[], &[], &b4_full, &[], &["a"], &types);
        let v = parse(&kv).unwrap();
        let members = v.as_object().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(v.get("a"), Some(&Value::Int(2)));
        assert_eq!(v.get(""), Some(&Value::Null));
    }

    #[test]
    fn refuses_truncated_and_unsupported() {
        let kv = build_v4(&[], &[], &i32s(&[0]), &[], &[], &[OBJECT]);
        assert!(parse(&kv).is_ok());
        assert!(parse(&kv[..kv.len() - 2]).is_err());
        let mut dictionary = to_zstd_v4(&kv, &[]);
        dictionary[24] = 1;
        assert!(matches!(parse(&dictionary), Err(Error::Unsupported(_))));
        assert!(matches!(
            parse(&MAGIC0.to_le_bytes()),
            Err(Error::Unsupported(_))
        ));
        assert!(parse(b"nope").is_err());
        assert!(is_kv3(&kv) && !is_kv3(b"nope"));
    }

    /// One zstd frame holding `data` in a single raw block.
    fn zstd_raw(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x28, 0xB5, 0x2F, 0xFD];
        if data.len() < 256 {
            out.push(0x20); // single segment, 1-byte content size
            out.push(data.len() as u8);
        } else {
            out.push(0x60); // single segment, 2-byte content size - 256
            out.extend_from_slice(&((data.len() - 256) as u16).to_le_bytes());
        }
        out.extend_from_slice(&((data.len() as u32) << 3 | 1).to_le_bytes()[..3]);
        out.extend_from_slice(data);
        out
    }

    /// Turns `build_v4`'s output into zstd, with `blob` as its one blob if
    /// not empty: before v5 the buffer and the blobs are two frames of one
    /// stream (L172-176).
    fn to_zstd_v4(kv: &[u8], blob: &[u8]) -> Vec<u8> {
        let (header, buf) = kv.split_at(72);
        let mut header = header.to_vec();
        let mut buf = buf.to_vec();
        if !blob.is_empty() {
            let at = buf.len() - 4; // blob lengths go before the trailer
            buf.splice(at..at, i32s(&[blob.len() as i32]));
            header[56..60].copy_from_slice(&1i32.to_le_bytes());
            header[60..64].copy_from_slice(&(blob.len() as i32).to_le_bytes());
        }
        let mut stream = zstd_raw(&buf);
        if !blob.is_empty() {
            stream.extend(zstd_raw(blob));
        }
        header[20..24].copy_from_slice(&ZSTD.to_le_bytes());
        header[48..52].copy_from_slice(&(buf.len() as i32).to_le_bytes());
        header[52..56].copy_from_slice(&(stream.len() as i32).to_le_bytes());
        let mut out = header;
        out.extend(stream);
        if !blob.is_empty() {
            out.extend_from_slice(&TRAILER.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_zstd_with_blobs_in_the_buffer_stream() {
        let kv = build_v4(&[], &[], &i32s(&[0]), &[], &[], &[OBJECT]);
        let v = parse(&to_zstd_v4(&kv, &[])).unwrap();
        assert_eq!(v.as_object().map(|m| m.len()), Some(0));

        let kv = build_v4(&[], &[], &[], &[], &[], &[BINARY_BLOB]);
        let blob: Vec<u8> = (0..300u16).map(|i| (i * 7) as u8).collect();
        let z = to_zstd_v4(&kv, &blob);
        assert_eq!(parse(&z).unwrap(), Value::Blob(blob.clone()));
        // The stream must decode to exactly the buffer and the blobs.
        let mut short = z.clone();
        short[60..64].copy_from_slice(&299i32.to_le_bytes());
        assert!(parse(&short).is_err());
        let mut cut = z.clone();
        cut.truncate(z.len() - 5);
        assert!(parse(&cut).is_err());
    }

    #[test]
    fn deep_nesting_is_refused() {
        let types = vec![ARRAY; 400];
        let b4 = i32s(&vec![1; 400]);
        let kv = build_v4(&[], &[], &b4, &[], &[], &types);
        assert!(parse(&kv).is_err());
    }
}
