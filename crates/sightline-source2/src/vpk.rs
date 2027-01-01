//! VPK packages: the directory tree and reading a file out of it.
//!
//! Layout from ValvePak
//! ([`Package.Read.cs`](https://github.com/ValveResourceFormat/ValvePak/blob/c3add494825b3f9076ebf44550eb1e9b16b3c534/ValvePak/ValvePak/Package.Read.cs)
//! at commit `c3add49`), research §18.2:
//!
//! - Header: `magic u32 = 0x55AA1234`, `version u32` (1 or 2), `tree_size
//!   u32`. Version 2 adds four more `u32` section sizes (16 bytes).
//! - The tree follows: for each extension, for each directory, for each file
//!   name (all null-terminated strings, each list ended by an empty string):
//!   `crc32 u32, preload_len u16, archive u16, offset u32, length u32,
//!   terminator u16 = 0xFFFF`, then `preload_len` bytes of the file's start.
//! - A directory or extension of `" "` means none.
//! - `archive = 0x7FFF`: the data is in this file, at `header + tree_size +
//!   offset`. Otherwise it is in `<name>_NNN.vpk` (the `_dir` replaced by
//!   the three-digit archive number) at `offset`.
//! - A file is its preload bytes followed by `length` bytes of data.
//!
//! Names are looked up in lower case with `/` separators, as stored.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::Error;

const MAGIC: u32 = 0x55AA_1234;
const IN_DIR_FILE: u16 = 0x7FFF;
const TERMINATOR: u16 = 0xFFFF;

/// One file in the package.
#[derive(Debug, Clone, Copy)]
struct Entry {
    archive: u16,
    offset: u32,
    length: u32,
    /// Range of the preload bytes inside `Vpk::tree`.
    preload_start: u32,
    preload_len: u16,
}

/// An open VPK's directory. Reading a file opens the archive it lives in.
#[derive(Debug)]
pub struct Vpk {
    path: PathBuf,
    /// `header + tree_size`: where data of `archive = 0x7FFF` entries starts.
    data_start: u64,
    tree: Vec<u8>,
    entries: HashMap<String, Entry>,
}

impl Vpk {
    /// Reads the directory of `path` (a `*_dir.vpk` or a single-file `.vpk`).
    pub fn open(path: &Path) -> Result<Self, Error> {
        let mut file = File::open(path)?;
        let mut header = [0u8; 12];
        file.read_exact(&mut header)?;
        let magic = u32_at(&header, 0);
        if magic != MAGIC {
            return Err(Error::format(format!("not a VPK (magic {magic:#010x})")));
        }
        let version = u32_at(&header, 4);
        let tree_size = u32_at(&header, 8) as usize;
        let header_len: u64 = match version {
            1 => 12,
            2 => 28,
            v => return Err(Error::unsupported(format!("VPK version {v}"))),
        };
        file.seek(SeekFrom::Start(header_len))?;
        let mut tree = vec![0u8; tree_size];
        file.read_exact(&mut tree)?;
        let entries = parse_tree(&tree)?;
        Ok(Self {
            path: path.to_owned(),
            data_start: header_len + tree_size as u64,
            tree,
            entries,
        })
    }

    /// Number of files.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the package has no files.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every file name (lower case, `/` separators, with extension).
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Whether the package has `name` (matched in lower case).
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(&normalise(name))
    }

    /// The stored size of `name`: preload plus data.
    pub fn size(&self, name: &str) -> Option<u64> {
        self.entries
            .get(&normalise(name))
            .map(|e| u64::from(e.preload_len) + u64::from(e.length))
    }

    /// Reads `name` whole. `Ok(None)` if the package doesn't have it.
    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, Error> {
        self.read_start(name, usize::MAX)
    }

    /// Reads at least the first `most` bytes of `name`, all if it has fewer.
    pub fn read_start(&self, name: &str, most: usize) -> Result<Option<Vec<u8>>, Error> {
        let Some(entry) = self.entries.get(&normalise(name)) else {
            return Ok(None);
        };
        let start = entry.preload_start as usize;
        let length = (entry.length as usize).min(most);
        let mut out = Vec::with_capacity(usize::from(entry.preload_len) + length);
        out.extend_from_slice(&self.tree[start..start + usize::from(entry.preload_len)]);
        if entry.length > 0 {
            let (mut file, offset) = if entry.archive == IN_DIR_FILE {
                (
                    File::open(&self.path)?,
                    self.data_start + u64::from(entry.offset),
                )
            } else {
                (
                    File::open(self.archive_path(entry.archive)?)?,
                    u64::from(entry.offset),
                )
            };
            file.seek(SeekFrom::Start(offset))?;
            let have = out.len();
            out.resize(have + length, 0);
            file.read_exact(&mut out[have..])?;
        }
        Ok(Some(out))
    }

    fn archive_path(&self, archive: u16) -> Result<PathBuf, Error> {
        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let Some(stem) = name.strip_suffix("_dir.vpk") else {
            return Err(Error::format(format!(
                "{name} refers to archive {archive} but isn't a _dir.vpk"
            )));
        };
        Ok(self.path.with_file_name(format!("{stem}_{archive:03}.vpk")))
    }
}

fn normalise(name: &str) -> String {
    name.replace('\\', "/").to_lowercase()
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn parse_tree(tree: &[u8]) -> Result<HashMap<String, Entry>, Error> {
    let truncated = || Error::format("VPK directory tree is truncated");
    let mut pos = 0usize;
    let string = |pos: &mut usize| -> Result<String, Error> {
        let rest = tree.get(*pos..).ok_or_else(truncated)?;
        let end = rest.iter().position(|&b| b == 0).ok_or_else(truncated)?;
        let s = String::from_utf8_lossy(&rest[..end]).into_owned();
        *pos += end + 1;
        Ok(s)
    };
    let mut entries = HashMap::new();
    loop {
        let ext = string(&mut pos)?;
        if ext.is_empty() {
            break;
        }
        loop {
            let dir = string(&mut pos)?;
            if dir.is_empty() {
                break;
            }
            loop {
                let file = string(&mut pos)?;
                if file.is_empty() {
                    break;
                }
                let fixed = tree.get(pos..pos + 18).ok_or_else(truncated)?;
                let preload_len = u16::from_le_bytes([fixed[4], fixed[5]]);
                let archive = u16::from_le_bytes([fixed[6], fixed[7]]);
                let offset = u32_at(fixed, 8);
                let length = u32_at(fixed, 12);
                let terminator = u16::from_le_bytes([fixed[16], fixed[17]]);
                if terminator != TERMINATOR {
                    return Err(Error::format(format!(
                        "VPK entry {file} has terminator {terminator:#06x}"
                    )));
                }
                pos += 18;
                let preload_start = pos;
                pos += usize::from(preload_len);
                if pos > tree.len() {
                    return Err(truncated());
                }
                let mut full = String::new();
                if dir != " " {
                    full.push_str(&dir);
                    full.push('/');
                }
                full.push_str(&file);
                if ext != " " {
                    full.push('.');
                    full.push_str(&ext);
                }
                entries.insert(
                    normalise(&full),
                    Entry {
                        archive,
                        offset,
                        length,
                        preload_start: preload_start as u32,
                        preload_len,
                    },
                );
            }
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Entry<'a> = (&'a str, &'a str, &'a str, &'a [u8], &'a [u8]);

    /// Builds a version 1 VPK holding `files` (path, preload, data); data is
    /// stored in the dir file after the tree.
    fn build(files: &[Entry]) -> Vec<u8> {
        let mut tree = Vec::new();
        let mut data = Vec::new();
        // One extension/directory group per file keeps the builder simple.
        for (ext, dir, name, preload, body) in files {
            for s in [ext, dir, name] {
                tree.extend_from_slice(s.as_bytes());
                tree.push(0);
            }
            tree.extend_from_slice(&0u32.to_le_bytes());
            tree.extend_from_slice(&(preload.len() as u16).to_le_bytes());
            tree.extend_from_slice(&IN_DIR_FILE.to_le_bytes());
            tree.extend_from_slice(&(data.len() as u32).to_le_bytes());
            tree.extend_from_slice(&(body.len() as u32).to_le_bytes());
            tree.extend_from_slice(&TERMINATOR.to_le_bytes());
            tree.extend_from_slice(preload);
            data.extend_from_slice(body);
            tree.extend_from_slice(&[0, 0]); // end of names, end of dirs
        }
        tree.push(0); // end of extensions
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(tree.len() as u32).to_le_bytes());
        out.extend_from_slice(&tree);
        out.extend_from_slice(&data);
        out
    }

    /// A file alone in `%TEMP%\sightline-vpk-test-<name>-<pid>` (tests run in
    /// parallel), removed with its folder when the test ends, passed or failed.
    struct TempFile(PathBuf);

    impl std::ops::Deref for TempFile {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for TempFile {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            if let Some(dir) = self.0.parent() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    fn write_temp(bytes: &[u8], name: &str) -> TempFile {
        let dir = std::env::temp_dir().join(format!(
            "sightline-vpk-test-{}-{}",
            name.trim_end_matches(".vpk"),
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = TempFile(dir.join(name));
        std::fs::write(&*file, bytes).unwrap();
        file
    }

    #[test]
    fn reads_preload_and_data() {
        let bytes = build(&[
            ("vmat_c", "materials/a", "Wall", b"pre", b"body"),
            ("txt", " ", "readme", b"", b"hi"),
            (" ", "bin", "noext", b"x", b""),
        ]);
        let path = write_temp(&bytes, "reads_preload_and_data.vpk");
        let vpk = Vpk::open(&path).unwrap();
        assert_eq!(vpk.len(), 3);
        assert_eq!(
            vpk.read("Materials\\A/wall.vmat_c").unwrap().unwrap(),
            b"prebody"
        );
        assert_eq!(vpk.read("readme.txt").unwrap().unwrap(), b"hi");
        assert_eq!(vpk.read("bin/noext").unwrap().unwrap(), b"x");
        assert_eq!(vpk.size("readme.txt"), Some(2));
        assert!(vpk.read("missing.txt").unwrap().is_none());
    }

    #[test]
    fn rejects_bad_magic_and_truncated_tree() {
        let mut bytes = build(&[("txt", " ", "a", b"", b"1")]);
        let path = write_temp(&bytes, "truncated.vpk");
        bytes.truncate(20);
        std::fs::write(&path, &bytes).unwrap();
        assert!(Vpk::open(&path).is_err());
        bytes[0] = 0;
        std::fs::write(&path, &bytes).unwrap();
        assert!(Vpk::open(&path).is_err());
    }

    #[test]
    fn archive_names_follow_the_dir_file() {
        let bytes = build(&[("txt", " ", "a", b"", b"1")]);
        let path = write_temp(&bytes, "pak01_dir.vpk");
        let vpk = Vpk::open(&path).unwrap();
        assert_eq!(
            vpk.archive_path(7).unwrap().file_name().unwrap(),
            "pak01_007.vpk"
        );
        let path = write_temp(&bytes, "de_test.vpk");
        let vpk = Vpk::open(&path).unwrap();
        assert!(vpk.archive_path(0).is_err());
    }

    #[test]
    fn the_start_of_a_file_is_enough_for_its_header() {
        let bytes = build(&[("vtex_c", "a", "b", b"pre", b"body and more")]);
        let path = write_temp(&bytes, "start_of_a_file.vpk");
        let vpk = Vpk::open(&path).unwrap();
        assert_eq!(
            vpk.read_start("a/b.vtex_c", 4).unwrap().unwrap(),
            b"prebody"
        );
        // What lies in the list of files always comes along; never past the end.
        assert_eq!(vpk.read_start("a/b.vtex_c", 1).unwrap().unwrap(), b"preb");
        let all = vpk.read_start("a/b.vtex_c", 1000).unwrap().unwrap();
        assert_eq!(all, b"prebody and more");
        assert!(vpk.read_start("a/c.vtex_c", 7).unwrap().is_none());
    }
}
