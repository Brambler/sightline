//! What a zip says it holds, read before anything is unpacked.
//!
//! Only the [zip format](https://pkware.cachefly.net/webdocs/casestudies/APPNOTE.TXT)'s
//! plain parts are accepted: one file, no comment, no zip64, no encryption,
//! stored or deflated entries, ordinary files and folders. Every entry's own
//! header, and what follows its data, must agree with the central directory,
//! and the entries must fill the file from its start to that directory
//! without a gap or an overlap, so that whatever unpacks it sees the same
//! names and sizes. A file that reads as a tar or a disc image too is refused
//! ([`also_something_else`]). [`crate::unpack`] still compares the result on
//! disk with this list.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};

use crate::text::{check_path, clean};

/// Most files and folders in a package.
pub const MAX_ENTRIES: usize = 20_000;
/// Most bytes a package may unpack to.
pub const MAX_UNPACKED: u64 = 2 * 1024 * 1024 * 1024;
const MAX_DIRECTORY: u64 = 16 * 1024 * 1024;

/// A package's files with their sizes, and the folders it names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub files: BTreeMap<String, u64>,
    pub folders: Vec<String>,
}

fn u16_at(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
}

fn u32_at(b: &[u8], at: usize) -> u64 {
    u64::from(u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]))
}

/// Extra fields that only hold times and Unix user numbers, no longer than
/// those are. Others can rename an entry or turn it into a link (`0x7075`,
/// `0x6c78`).
fn harmless_extras(mut x: &[u8]) -> bool {
    while x.len() >= 4 {
        let (id, len) = (u16_at(x, 0), u16_at(x, 2));
        let most = match id {
            0x000a => 32,          // NTFS times
            0x5455 => 13,          // Unix times
            0x5855 | 0x7855 => 12, // Unix, the old ones
            0x7875 => 24,          // user and group, up to 8 bytes each and then some
            _ => return false,
        };
        if len > most || x.len() < 4 + len {
            return false;
        }
        x = &x[4 + len..];
    }
    x.is_empty()
}

/// Whether `tar.exe` would take the file for something other than a zip. It
/// goes by the content, and rates a tar's first header with a right checksum,
/// or a disc image's mark after 32 KiB, above a zip; both can stand in the
/// data of a zip's first entry
/// (<https://github.com/libarchive/libarchive/blob/v3.8.1/libarchive/archive_read_support_format_tar.c#L369>,
/// `archive_read_support_format_iso9660.c#L504` beside it).
fn also_something_else(start: &[u8]) -> bool {
    if start.get(0x8001..0x8006) == Some(b"CD001") {
        return true;
    }
    let Some(h) = start.get(..512) else {
        return false;
    };
    let field = &h[148..156];
    if !field.iter().all(|b| matches!(b, b' ' | 0 | b'0'..=b'7')) {
        return false;
    }
    let digits = field.iter().skip_while(|b| **b == b' ');
    let said = digits
        .take_while(|b| matches!(b, b'0'..=b'7'))
        .fold(0, |n, b| n * 8 + i32::from(b - b'0'));
    // The field itself counts as spaces. Old tars added signed bytes.
    let sum = |of: fn(u8) -> i32| {
        let rest = h[..148].iter().chain(&h[156..]);
        rest.map(|b| of(*b)).sum::<i32>() + 8 * 32
    };
    said == sum(i32::from) || said == sum(|b| i32::from(b.cast_signed()))
}

/// Read and check a zip's list of contents.
pub fn list(zip: &Path) -> Result<Listing> {
    let mut f = File::open(zip).with_context(|| format!("opening {}", zip.display()))?;
    let size = f.metadata()?.len();
    let what = "the package isn't a plain zip";
    ensure!(size >= 22, "{what}");
    let mut start = Vec::new();
    f.by_ref().take(0x8006).read_to_end(&mut start)?;
    ensure!(!also_something_else(&start), "{what}");
    let mut end = [0; 22];
    f.seek(SeekFrom::Start(size - 22))?;
    f.read_exact(&mut end)?;
    let (count, dir_size, dir_at) = (u16_at(&end, 10), u32_at(&end, 12), u32_at(&end, 16));
    ensure!(
        end[..4] == *b"PK\x05\x06"
            && end[4..8] == [0; 4]
            && u16_at(&end, 8) == count
            && end[20..] == [0; 2],
        "{what}"
    );
    // A zip64 locator just before the end record names another table of
    // contents, and `tar.exe` would go by that one
    // (`archive_read_support_format_zip.c#L3757`, as above).
    if size >= 42 {
        let mut before = [0; 4];
        f.seek(SeekFrom::Start(size - 42))?;
        f.read_exact(&mut before)?;
        ensure!(before != *b"PK\x06\x07", "{what}");
    }
    ensure!(
        (1..=MAX_ENTRIES).contains(&count),
        "the package holds too many files, or none"
    );
    ensure!(
        dir_size <= MAX_DIRECTORY && dir_at + dir_size == size - 22,
        "{what}"
    );
    let mut dir = vec![0; dir_size as usize];
    f.seek(SeekFrom::Start(dir_at))?;
    f.read_exact(&mut dir)?;

    let mut out = Listing::default();
    // Every path and the folders above it, as Windows compares them.
    let mut seen: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let (mut at, mut total) = (0, 0u64);
    // Where each entry begins and ends.
    let mut spans = Vec::with_capacity(count);
    for _ in 0..count {
        let h = dir.get(at..at + 46).context(what)?;
        ensure!(h[..4] == *b"PK\x01\x02", "{what}");
        let (flags, method) = (u16_at(h, 8), u16_at(h, 10));
        let (crc, packed, size) = (u32_at(h, 16), u32_at(h, 20), u32_at(h, 24));
        let (n, x, c) = (u16_at(h, 28), u16_at(h, 30), u16_at(h, 32));
        let (attributes, offset) = (u32_at(h, 38), u32_at(h, 42));
        let name = dir.get(at + 46..at + 46 + n).context(what)?;
        let extra = dir.get(at + 46 + n..at + 46 + n + x).context(what)?;
        let shown = clean(&String::from_utf8_lossy(name), 60);
        ensure!(u16_at(h, 34) == 0 && c == 0, "{what}");
        // Bit 3: sizes after the data. Bit 11: UTF-8. Bits 1-2: how hard it
        // was compressed.
        ensure!(
            flags & !0x080e == 0 && (method == 8 || method == 0 && packed == size),
            "{shown:?} is packed in a way Sightline doesn't take"
        );
        ensure!(
            packed != u64::from(u32::MAX) && size != u64::from(u32::MAX) && offset < dir_at,
            "{what}"
        );
        ensure!(
            harmless_extras(extra),
            "{shown:?} has extra data Sightline doesn't take"
        );
        // The high half is a Unix mode (0: not given), the low half has
        // Windows' attributes, 0x400 for a reparse point.
        let kind = (attributes >> 16) & 0o170_000;
        ensure!(
            matches!(kind, 0 | 0o040_000 | 0o100_000) && attributes & 0x400 == 0,
            "{shown:?} is a link, not a file"
        );

        let mut local = [0; 30];
        f.seek(SeekFrom::Start(offset))?;
        f.read_exact(&mut local).context(what)?;
        let mut rest = vec![0; u16_at(&local, 26) + u16_at(&local, 28)];
        f.read_exact(&mut rest).context(what)?;
        let (local_name, local_extra) = rest.split_at(u16_at(&local, 26));
        let told = [crc, packed, size];
        let here = [14, 18, 22].map(|i| u32_at(&local, i));
        let mut end = offset + 30 + rest.len() as u64 + packed;
        let mut same = here == told;
        if flags & 8 != 0 {
            // The sizes follow the data; the header has nothing (§4.4.4).
            f.seek(SeekFrom::Start(end))?;
            let mut after = [0; 16];
            f.read_exact(&mut after).context(what)?;
            same = (same || here == [0; 3])
                && after[..4] == *b"PK\x07\x08"
                && [4, 8, 12].map(|i| u32_at(&after, i)) == told;
            end += 16;
        }
        spans.push((offset, end));
        ensure!(
            local[..4] == *b"PK\x03\x04"
                && local_name == name
                && u16_at(&local, 6) == flags
                && u16_at(&local, 8) == method
                && same
                && harmless_extras(local_extra),
            "{shown:?} is described in two ways"
        );

        let name = std::str::from_utf8(name)
            .ok()
            .context("a file name isn't text")?;
        let (path, folder) = match name.strip_suffix('/') {
            Some(p) => (p, true),
            None => (name, false),
        };
        check_path(path)?;
        ensure!(
            !(folder && size > 0) && (folder || kind != 0o040_000),
            "{shown:?} is both a file and a folder"
        );
        for (i, _) in path.match_indices('/').chain([(path.len(), "")]) {
            let (part, whole) = (&path[..i], i == path.len());
            let is_folder = folder || !whole;
            match seen.get(&part.to_ascii_lowercase()) {
                None => {
                    seen.insert(part.to_ascii_lowercase(), (part.to_owned(), is_folder));
                }
                // The same folder again, written the same way.
                Some((as_before, true)) if is_folder && as_before == part => {}
                Some(_) => bail!("{shown:?} is in the package twice, or differs only by capitals"),
            }
        }
        // Also the folders that are only named in a file's path.
        ensure!(
            seen.len() <= MAX_ENTRIES,
            "the package holds too many files and folders"
        );
        total += size;
        ensure!(total <= MAX_UNPACKED, "the package unpacks to too much");
        if folder {
            out.folders.push(path.to_owned());
        } else {
            out.files.insert(path.to_owned(), size);
        }
        at += 46 + n + x;
    }
    ensure!(at == dir.len(), "{what}");
    spans.sort_unstable();
    let end = spans.iter().try_fold(0, |at, s| (s.0 == at).then_some(s.1));
    ensure!(end == Some(dir_at), "{what}");
    Ok(out)
}
