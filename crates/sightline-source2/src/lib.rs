//! Sightline's readers for Valve's Source 2 files, for Phase 7 (map
//! textures read straight from CS2's VPKs, research §18). No dependencies.
//!
//! - [`lz4`]: the LZ4 block decoder that compiled materials (KV3) and
//!   texture mips use.
//! - [`zstd`]: the zstd decoder that world nodes' KV3 uses.
//! - [`vpk`]: VPK packages (the directory tree, reading a file).
//! - [`resource`]: compiled resources' header and block table.
//! - [`environment`]: how a map is lit and shown: sun, light probes, sky, fog,
//!   exposure, tone curve and colour lookup table.
//! - [`items`]: CS2's item list (KeyValues 1 text) and its agents (Phase 8).
//! - [`kv3`]: binary KeyValues3, the format of materials, models, meshes and
//!   world nodes.
//! - [`material`]: a material's shader, textures and tools flag.
//! - [`model`]: a model's meshes, LODs, skins and draw-call materials.
//! - [`mesh_names`]: a map glb's mesh names back to their materials.
//! - [`texture`]: a texture's header and one mip level's (BC) bytes.
//! - [`world`]: a map's world nodes: which draw call each aggregate fragment
//!   draws, and every placed object's tint and light probe volume.

use std::fmt;

pub mod environment;
pub mod items;
pub mod kv3;
pub mod look;
pub mod lz4;
pub mod material;
pub mod mesh_names;
pub mod model;
pub mod resource;
pub mod texture;
pub mod vpk;
pub mod world;
pub mod zstd;

/// Why a Source 2 file couldn't be read.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The bytes don't follow the format.
    Format(String),
    /// A valid file using something Sightline doesn't read.
    Unsupported(String),
    Lz4(lz4::Lz4Error),
    Zstd(zstd::ZstdError),
}

impl Error {
    pub fn format(msg: impl Into<String>) -> Self {
        Error::Format(msg.into())
    }

    pub fn unsupported(msg: impl Into<String>) -> Self {
        Error::Unsupported(msg.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Format(m) => write!(f, "bad file: {m}"),
            Error::Unsupported(m) => write!(f, "not supported: {m}"),
            Error::Lz4(e) => write!(f, "LZ4: {e}"),
            Error::Zstd(e) => write!(f, "zstd: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Lz4(e) => Some(e),
            Error::Zstd(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<lz4::Lz4Error> for Error {
    fn from(e: lz4::Lz4Error) -> Self {
        Error::Lz4(e)
    }
}

impl From<zstd::ZstdError> for Error {
    fn from(e: zstd::ZstdError) -> Self {
        Error::Zstd(e)
    }
}
