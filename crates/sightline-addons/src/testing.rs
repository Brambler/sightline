//! What the tests share: a folder of their own and a zip writer that can
//! write zips no real tool would.

use std::ops::Deref;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// `%TEMP%\sightline-addons-<name>-<pid>`, emptied when made and removed on
/// drop. Never Sightline's own folders.
pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new(name: &str) -> Self {
        let d =
            std::env::temp_dir().join(format!("sightline-addons-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn manifest(id: &str, version: &str) -> Value {
    json!({"format": "sightline-addon", "manifest": 1, "id": id, "name": format!("Name of {id}"),
        "publisher": "Someone", "version": version, "about": "For tests.", "program": "tool.exe",
        "uses": {"setup": 1}})
}

#[derive(Clone, Default)]
pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
    pub flags: u16,
    pub method: u16,
    pub mode: u32,
    pub attributes: u32,
    pub extra: Vec<u8>,
    pub local_extra: Vec<u8>,
    pub local_name: Option<String>,
    pub claimed: Option<u32>,
    pub crc: Option<u32>,
    pub local_size: Option<u32>,
    pub local_packed: Option<u32>,
    pub local_crc: Option<u32>,
    /// Bytes behind the data.
    pub after: Vec<u8>,
}

impl Entry {
    pub fn file(name: &str, data: &[u8]) -> Self {
        Self {
            name: name.into(),
            data: data.into(),
            mode: 0o100_644,
            ..Self::default()
        }
    }
    pub fn folder(name: &str) -> Self {
        Self {
            name: name.into(),
            mode: 0o040_755,
            ..Self::default()
        }
    }
}

/// The zip format's CRC-32 (reflected, polynomial 0xEDB88320).
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| {
        (0..8).fold(c ^ u32::from(b), |c, _| {
            if c & 1 == 1 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            }
        })
    })
}

/// A zip of stored entries, exactly as told.
pub fn zip(entries: &[Entry]) -> Vec<u8> {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for e in entries {
        let at = out.len() as u32;
        let size = e.claimed.unwrap_or(e.data.len() as u32);
        let crc = e.crc.unwrap_or_else(|| crc32(&e.data));
        let packed = e.data.len() as u32;
        let common = |[crc, packed, size]: [u32; 3], extra: &[u8], name: &str| {
            let mut h = Vec::new();
            h.extend(20u16.to_le_bytes());
            h.extend(e.flags.to_le_bytes());
            h.extend(e.method.to_le_bytes());
            h.extend([0, 0, 0x21, 0]);
            h.extend(crc.to_le_bytes());
            h.extend(packed.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend((extra.len() as u16).to_le_bytes());
            h
        };
        let local = e.local_name.as_deref().unwrap_or(&e.name);
        out.extend(b"PK\x03\x04");
        let here = [
            e.local_crc.unwrap_or(crc),
            e.local_packed.unwrap_or(packed),
            e.local_size.unwrap_or(size),
        ];
        out.extend(common(here, &e.local_extra, local));
        out.extend(local.as_bytes());
        out.extend(&e.local_extra);
        out.extend(&e.data);
        out.extend(&e.after);
        dir.extend(b"PK\x01\x02");
        dir.extend(0x0314u16.to_le_bytes());
        dir.extend(common([crc, packed, size], &e.extra, &e.name));
        dir.extend([0; 6]);
        dir.extend(((e.mode << 16) | e.attributes).to_le_bytes());
        dir.extend(at.to_le_bytes());
        dir.extend(e.name.as_bytes());
        dir.extend(&e.extra);
    }
    let at = out.len() as u32;
    let n = (entries.len() as u16).to_le_bytes();
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(n);
    out.extend(n);
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0; 2]);
    out
}
