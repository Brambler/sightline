//! LZ4 block decoder.
//!
//! CS2 compresses the binary KeyValues3 inside compiled materials and most
//! texture mips with LZ4 blocks (research §18). The format, from
//! [`doc/lz4_Block_format.md`](https://github.com/lz4/lz4/blob/a3fefb733cc3506be4087ac77e85e09bccae83ab/doc/lz4_Block_format.md)
//! at lz4 commit `a3fefb7`:
//!
//! - A block is a series of sequences. Each starts with a `token` byte.
//! - The token's high 4 bits are the literal length. 15 means more bytes
//!   follow; each is added, and a 255 means yet another byte follows.
//! - Then come that many literal bytes, copied to the output as they are.
//! - Then a 2-byte little-endian `offset`: how far back in the output the
//!   match starts. 0 is invalid.
//! - The token's low 4 bits plus 4 (`minmatch`) are the match length, with
//!   the same 15-means-more rule.
//! - Match bytes are copied one at a time, so a match may be longer than its
//!   offset and repeat bytes it has just written.
//! - The last sequence is literals only: the block ends right after them.
//!   (An empty block is the single token `0x00`.)
//!
//! The block doesn't carry its decompressed size; the container does (KV3's
//! header, a texture's mip sizes). This decoder takes the exact size and
//! fails unless the block produces exactly that many bytes, as
//! ValveResourceFormat does (`BinaryKV3.DecompressLZ4`).
//!
//! It never panics or reads out of bounds on bad input: every length is
//! checked against the input left and the output still wanted, and a match
//! may not reach back before the start of the output.
//!
//! [`decompress_append`] keeps what is already in the output as history, so
//! chained blocks (KV3's binary blobs are split into frames that may refer
//! back to earlier frames, `BinaryKV3.cs` L770-791) decode one after another
//! into one buffer.

use std::fmt;

/// `minmatch`: the shortest match, added to the token's match-length field.
const MIN_MATCH: usize = 4;

/// What was wrong with a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lz4Error {
    /// The input ended in the middle of a sequence.
    Truncated,
    /// A match had offset 0, which the format forbids.
    ZeroOffset,
    /// A match reached back before the start of the output.
    OffsetBeyondOutput { offset: usize, available: usize },
    /// The block would write more than the expected size.
    TooLong { expected: usize },
    /// The block ended before writing the expected size.
    TooShort { expected: usize, got: usize },
}

impl fmt::Display for Lz4Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Lz4Error::Truncated => write!(f, "LZ4 block ends in the middle of a sequence"),
            Lz4Error::ZeroOffset => write!(f, "LZ4 match has offset 0"),
            Lz4Error::OffsetBeyondOutput { offset, available } => write!(
                f,
                "LZ4 match offset {offset} reaches before the output's start ({available} bytes so far)"
            ),
            Lz4Error::TooLong { expected } => {
                write!(f, "LZ4 block decompresses to more than {expected} bytes")
            }
            Lz4Error::TooShort { expected, got } => {
                write!(
                    f,
                    "LZ4 block decompresses to {got} bytes, expected {expected}"
                )
            }
        }
    }
}

impl std::error::Error for Lz4Error {}

/// Decodes one block that must decompress to exactly `len` bytes.
pub fn decompress(input: &[u8], len: usize) -> Result<Vec<u8>, Lz4Error> {
    let mut out = Vec::new();
    decompress_append(input, &mut out, len)?;
    Ok(out)
}

/// Decodes one block onto the end of `out`. The block must add exactly
/// `len` bytes. Its matches may refer back into what `out` held before
/// (chained blocks). On error, `out` keeps whatever was decoded so far.
pub fn decompress_append(input: &[u8], out: &mut Vec<u8>, len: usize) -> Result<(), Lz4Error> {
    let start = out.len();
    let end = start
        .checked_add(len)
        .ok_or(Lz4Error::TooLong { expected: len })?;
    // A block expands at most about 255 times (spec), so a corrupt size
    // can't make this reserve more than the input could fill.
    out.reserve(len.min(input.len().saturating_mul(255)));
    let mut pos = 0;

    loop {
        let token = *input.get(pos).ok_or(Lz4Error::Truncated)?;
        pos += 1;

        // Literals.
        let literals = read_length(input, &mut pos, usize::from(token >> 4))?;
        let lit_end = pos.checked_add(literals).ok_or(Lz4Error::Truncated)?;
        let lit = input.get(pos..lit_end).ok_or(Lz4Error::Truncated)?;
        if literals > end - out.len() {
            return Err(Lz4Error::TooLong { expected: len });
        }
        out.extend_from_slice(lit);
        pos = lit_end;

        // The last sequence is literals only.
        if pos == input.len() {
            break;
        }

        // Match.
        let offset_bytes = input.get(pos..pos + 2).ok_or(Lz4Error::Truncated)?;
        let offset = usize::from(u16::from_le_bytes([offset_bytes[0], offset_bytes[1]]));
        pos += 2;
        if offset == 0 {
            return Err(Lz4Error::ZeroOffset);
        }
        if offset > out.len() {
            return Err(Lz4Error::OffsetBeyondOutput {
                offset,
                available: out.len(),
            });
        }
        let match_len = read_length(input, &mut pos, usize::from(token & 0x0F))?
            .checked_add(MIN_MATCH)
            .ok_or(Lz4Error::TooLong { expected: len })?;
        if match_len > end - out.len() {
            return Err(Lz4Error::TooLong { expected: len });
        }
        copy_match(out, offset, match_len);
    }

    if out.len() != end {
        return Err(Lz4Error::TooShort {
            expected: len,
            got: out.len() - start,
        });
    }
    Ok(())
}

/// Reads a length whose 4-bit field from the token is `field`: 15 means
/// more bytes follow, each added, while they are 255.
fn read_length(input: &[u8], pos: &mut usize, field: usize) -> Result<usize, Lz4Error> {
    let mut length = field;
    if field == 15 {
        loop {
            let byte = *input.get(*pos).ok_or(Lz4Error::Truncated)?;
            *pos += 1;
            // Each extra byte uses one input byte, so this can't overflow
            // before the input runs out; checked anyway.
            length = length
                .checked_add(usize::from(byte))
                .ok_or(Lz4Error::Truncated)?;
            if byte != 255 {
                break;
            }
        }
    }
    Ok(length)
}

/// Appends `len` bytes copied from `offset` bytes back, one at a time in
/// effect: when `len > offset` the copied bytes repeat. `offset` is at
/// least 1 and at most `out.len()`.
fn copy_match(out: &mut Vec<u8>, offset: usize, len: usize) {
    let src = out.len() - offset;
    let mut left = len;
    // The bytes from `src` on repeat with period `offset`, so copying the
    // whole run from `src` so far (a multiple of `offset`) is the same as
    // copying byte by byte, and the run doubles each time.
    while left > 0 {
        let n = left.min(out.len() - src);
        out.extend_from_within(src..src + n);
        left -= n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encodes a length field for tests: returns the 4-bit field and the
    /// extra bytes, per the spec.
    fn length(value: usize) -> (u8, Vec<u8>) {
        if value < 15 {
            return (value as u8, Vec::new());
        }
        let mut rest = value - 15;
        let mut extra = Vec::new();
        while rest >= 255 {
            extra.push(255);
            rest -= 255;
        }
        extra.push(rest as u8);
        (15, extra)
    }

    /// Builds a sequence: literals, then an optional (offset, match length).
    fn sequence(literals: &[u8], matched: Option<(u16, usize)>) -> Vec<u8> {
        let (lit_field, lit_extra) = length(literals.len());
        let (match_field, match_extra) = match matched {
            Some((_, m)) => length(m - MIN_MATCH),
            None => (0, Vec::new()),
        };
        let mut seq = vec![(lit_field << 4) | match_field];
        seq.extend(lit_extra);
        seq.extend_from_slice(literals);
        if let Some((offset, _)) = matched {
            seq.extend(offset.to_le_bytes());
            seq.extend(match_extra);
        }
        seq
    }

    #[test]
    fn empty_block_is_one_zero_token() {
        assert_eq!(decompress(&[0x00], 0), Ok(Vec::new()));
    }

    #[test]
    fn spec_literal_length_examples() {
        // Spec examples: 48 = 15 + 33; 280 = 15 + 255 + 10; 15 = 15 + 0.
        for (len, extra) in [(48, vec![33]), (280, vec![255, 10]), (15, vec![0])] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let mut block = vec![0xF0];
            block.extend(&extra);
            block.extend(&data);
            assert_eq!(decompress(&block, len), Ok(data), "literal length {len}");
        }
    }

    #[test]
    fn overlapping_match_repeats_bytes() {
        // "a" then a match of 9 at offset 1, then 5 final literals.
        let mut block = sequence(b"a", Some((1, 9)));
        block.extend(sequence(b"bcdef", None));
        assert_eq!(decompress(&block, 15).unwrap(), b"aaaaaaaaaabcdef");

        // Period 3, length not a multiple of the period.
        let mut block = sequence(b"xyz", Some((3, 11)));
        block.extend(sequence(b"!!!!!", None));
        assert_eq!(decompress(&block, 19).unwrap(), b"xyzxyzxyzxyzxy!!!!!");
    }

    #[test]
    fn long_match_length_uses_extra_bytes() {
        // Match length 4 + 15 + 255 + 7 = 281.
        let mut block = sequence(b"ab", Some((2, 281)));
        block.extend(sequence(b"12345", None));
        let got = decompress(&block, 2 + 281 + 5).unwrap();
        assert!(got[..283].chunks(2).all(|c| c == b"ab" || c == b"a"));
        assert_eq!(&got[283..], b"12345");
    }

    #[test]
    fn match_reaches_back_into_history() {
        let mut out = b"hello world".to_vec();
        // Copy "world" (offset 5) then a final literal.
        let mut block = sequence(b"", Some((5, 5)));
        block.extend(sequence(b"!", None));
        decompress_append(&block, &mut out, 6).unwrap();
        assert_eq!(out, b"hello worldworld!");
    }

    #[test]
    fn rejects_offset_zero() {
        let mut block = sequence(b"abcd", Some((0, 4)));
        block.extend(sequence(b"x", None));
        assert_eq!(decompress(&block, 9), Err(Lz4Error::ZeroOffset));
    }

    #[test]
    fn rejects_offset_before_start() {
        let mut block = sequence(b"abcd", Some((5, 4)));
        block.extend(sequence(b"x", None));
        assert_eq!(
            decompress(&block, 9),
            Err(Lz4Error::OffsetBeyondOutput {
                offset: 5,
                available: 4
            })
        );
    }

    #[test]
    fn rejects_wrong_sizes() {
        let block = sequence(b"abcdef", None);
        assert_eq!(decompress(&block, 6).unwrap(), b"abcdef");
        assert_eq!(
            decompress(&block, 7),
            Err(Lz4Error::TooShort {
                expected: 7,
                got: 6
            })
        );
        assert_eq!(
            decompress(&block, 5),
            Err(Lz4Error::TooLong { expected: 5 })
        );

        let mut block = sequence(b"ab", Some((2, 10)));
        block.extend(sequence(b"x", None));
        assert_eq!(
            decompress(&block, 10),
            Err(Lz4Error::TooLong { expected: 10 })
        );
    }

    #[test]
    fn rejects_truncated_blocks() {
        let mut block = sequence(b"abcd", Some((4, 20)));
        block.extend(sequence(&[7; 300], None));
        let full = decompress(&block, 324).unwrap();
        assert_eq!(full.len(), 324);
        // Every shorter prefix is an error, never a panic. (A prefix that
        // ends right after some literals is a well-formed but short block.)
        for cut in 0..block.len() {
            assert!(decompress(&block[..cut], 324).is_err(), "cut at {cut}");
        }
        // A block that ends after a match has no final literals.
        let block = sequence(b"abcd", Some((4, 4)));
        assert_eq!(decompress(&block, 8), Err(Lz4Error::Truncated));
    }

    #[test]
    fn random_input_never_panics() {
        // xorshift64; deterministic.
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut history = vec![1, 2, 3];
        for _ in 0..20_000 {
            let n = (next() % 64) as usize;
            let input: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            let len = (next() % 512) as usize;
            let _ = decompress(&input, len);
            history.truncate(3);
            let _ = decompress_append(&input, &mut history, len);
        }
    }
}
