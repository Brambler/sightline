//! The wall check's geometry (research §26): the triangles a camera mustn't
//! go through, read from a glb and put in a [`Bvh`].
//!
//! Two sources, best first:
//!
//! - [`Source::Collision`]: `<map>_world_physics.glb` beside the map, the
//!   map's collision mesh that Source2Viewer-CLI exports from
//!   `maps/<map>/world_physics.vmdl_c` (`collision_export`). One node per
//!   (collision attribute x surface property) with `CollisionGroup` and
//!   `InteractAs` in its `extras`; `wall::classify` keeps the walls and glass
//!   and drops clips, sky and sound blockers.
//! - [`Source::Drawn`]: the map's own glb, every triangle a wall. Less exact
//!   (props, doors and decals count; clip brushes don't exist there), used
//!   only when there is no usable sidecar.
//!
//! Entity brushes (`<map>_physics.glb`: doors, breakables, moving things) are
//! not read; the check doesn't know about them.
//!
//! The reader takes the JSON chunk, then seeks to each accessor in the BIN
//! chunk and checks every offset against the buffer view and the file, so a
//! truncated or hostile file is an `Err`, never a panic or a huge allocation.
//! Node transforms are applied once, down the scene's node tree, and the
//! result goes to Source units only through `coords::world_to_source`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, bail};
use bevy::gltf::gltf;
use sightline_core::bvh::{self, Bvh, Tri, V3};
use sightline_core::{coords, wall};

use crate::map_textures::gltf_json;

/// The sidecar's name ends with this, after the map's name.
pub const SIDECAR_SUFFIX: &str = "_world_physics.glb";
/// More triangles than this is refused outright (the working-set budget below
/// refuses a load of about 9.85 M before this does).
pub const MAX_TRIANGLES: usize = 12_000_000;
/// The deepest node tree followed.
const MAX_DEPTH: usize = 64;
/// The most nodes visited in one pass. A node listed as a child many times
/// (a DAG, not a tree) would otherwise be walked once per path to it. Maps
/// have a few thousand nodes (research §26).
const MAX_NODE_VISITS: usize = 200_000;
/// The most primitives visited per pass, whatever their mode (points and
/// lines included): a mesh with many primitives shared by many nodes would
/// otherwise multiply into billions of visits under the node cap.
const MAX_PRIMITIVE_VISITS: usize = 1_000_000;
/// The most bytes of accessors read from one file: 1.5 GiB, about twice the
/// largest need measured (research §26.4: the sidecars are 20-460 MB, read
/// once each; the drawn de_inferno re-reads about 850 MB because primitives
/// share vertex buffers, map_mesh, research §3). The drawn map is given up on
/// past this.
pub const MAX_READ: u64 = 3 << 29;
/// The most memory one load may hold at once, worked out from the JSON before
/// any buffer is read (`working_set`): the bytes the biggest position read and
/// the biggest index read really allocate (`stride x (count - 1)` plus one
/// element, checked), beside the triangle list; or the BVH build's peak over
/// all the triangles (109 bytes each), whichever is more. A few triangles can
/// point at a huge vertex accessor, which a triangle count alone doesn't see.
/// The drawn de_inferno (8.57 M triangles, about 934 MB) fits; research §26.7.
pub const MAX_WORKING_SET: u64 = 1 << 30;

/// Where the geometry came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The exported collision mesh.
    Collision,
    /// The drawn map.
    Drawn,
}

/// What a glb gave.
pub struct Geometry {
    pub bvh: Bvh,
    pub source: Source,
    /// Triangles in the BVH.
    pub triangles: usize,
    /// Nodes left out by their tags.
    pub left_out_nodes: usize,
    /// Triangles in those nodes.
    pub left_out_triangles: usize,
    /// Primitives of points or lines in the nodes that count: they have no
    /// surface, so they are left out (and the card says how many).
    pub skipped_primitives: usize,
}

/// The sidecar beside `map_glb`: `<dir>/<stem>_world_physics.glb`.
pub fn sidecar_for(map_glb: &Path) -> Option<PathBuf> {
    let stem = map_glb.file_stem()?.to_str()?;
    Some(map_glb.with_file_name(format!("{stem}{SIDECAR_SUFFIX}")))
}

/// `<sidecar>.for-map` beside the sidecar: the length and modification time
/// of the map glb it was exported for, written when it was installed
/// (`collision_export`). The wall check uses the sidecar only while the map
/// glb still matches it ([`sidecar_matches`]), so a map replaced since (Choose
/// a .glb…, a re-import whose collision export failed or was skipped, a file
/// copied in) is never checked against an old map's collision.
pub fn sidecar_record(sidecar: &Path) -> PathBuf {
    let mut s = sidecar.as_os_str().to_owned();
    s.push(".for-map");
    PathBuf::from(s)
}

/// Note that `sidecar` was just made for `map_glb` as it is now. A failure is
/// only logged: the wall check then falls back to the drawn map.
pub fn record_sidecar(sidecar: &Path, map_glb: &Path) {
    let written = crate::map_import::fingerprint(map_glb)
        .ok_or_else(|| format!("can't read {}", map_glb.display()))
        .and_then(|f| std::fs::write(sidecar_record(sidecar), f).map_err(|e| e.to_string()));
    if let Err(e) = written {
        bevy::log::warn!("collision export: no record for {}: {e}", sidecar.display());
    }
}

/// Whether `sidecar` has a record and it matches `map_glb` as it is now.
/// No record, an unreadable or oversized one, or a map glb that changed
/// since: false.
pub fn sidecar_matches(sidecar: &Path, map_glb: &Path) -> bool {
    crate::map_import::fingerprint(map_glb).is_some_and(|f| {
        crate::map_import::read_record(&sidecar_record(sidecar)).is_some_and(|r| r.trim() == f)
    })
}

/// What a superseded load returns (as the error's cause), so the caller can
/// tell "stopped on purpose" from "failed".
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the load was cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Read `path` as `source` and build the BVH. Blocks: run it on a thread.
#[cfg(test)]
pub fn load(path: &Path, source: Source) -> Result<Geometry> {
    load_cancellable(path, source, &AtomicBool::new(false))
}

/// [`load`], stopping with [`Cancelled`] soon after `cancel` is set (checked
/// between nodes and primitives and through the BVH build), so at most one
/// load at a time holds the memory.
///
/// Two passes over the nodes: the first only counts triangles from the JSON
/// and refuses past [`MAX_TRIANGLES`] before any vertex is read or any
/// buffer for the BVH is made; the second reads them.
pub fn load_cancellable(path: &Path, source: Source, cancel: &AtomicBool) -> Result<Geometry> {
    let reading = || format!("reading {}", path.display());
    let json = gltf_json(path)?;
    // What decoding the JSON will hold, from a count of its values that
    // builds none of them: refused before the decode, and counted beside the
    // reads below.
    let decoded = json_bytes(json_values(&json).with_context(reading)?, json.len());
    if decoded > MAX_WORKING_SET {
        bail!(
            "{}: its JSON needs about {} MiB to read, more than the {} MiB allowed",
            path.display(),
            decoded >> 20,
            MAX_WORKING_SET >> 20
        );
    }
    let json_len = json.len();
    let mut build = Build::new(source, cancel);
    build.json = decoded;
    {
        let doc = gltf::Gltf::from_slice_without_validation(&json).with_context(reading)?;
        drop(json);
        validate(doc.as_json()).with_context(reading)?;
        let mut bin = Bin::open(path, json_len)?;
        let roots = || -> Vec<gltf::Node> {
            match doc.default_scene().or_else(|| doc.scenes().next()) {
                Some(scene) => scene.nodes().collect(),
                None => doc.nodes().collect(),
            }
        };
        build.counting = true;
        for node in roots() {
            build.node(&mut bin, &node, IDENTITY, 0)?;
        }
        build.counting = false;
        build.visits = 0;
        build.prim_visits = 0;
        // Every counted triangle is pushed (a bad vertex fails the load
        // rather than skipping a face), so reserve exactly: no doubling, and
        // the peak the preflight worked out is the peak held.
        let counted = build.counted;
        build
            .tris
            .try_reserve_exact(counted)
            .and_then(|()| build.kinds.try_reserve_exact(counted))
            .map_err(|_| anyhow::anyhow!("no memory for {counted} triangles"))?;
        for node in roots() {
            build.node(&mut bin, &node, IDENTITY, 0)?;
        }
        // The second pass makes exactly what the first counted, or the file
        // isn't what it was budgeted as.
        if build.tris.len() != counted {
            bail!(
                "{}: read {} triangles but counted {counted}",
                path.display(),
                build.tris.len()
            );
        }
        // The decoded JSON goes here, before the BVH is built.
    }
    let triangles = build.tris.len();
    if triangles == 0 {
        bail!("{} has no triangles the wall check counts", path.display());
    }
    // The read buffers are done with; free them before the BVH is built.
    build.scratch = Vec::new();
    build.indices = Vec::new();
    let (left_out_nodes, left_out_triangles, skipped_primitives) = (
        build.left_out_nodes,
        build.left_out_triangles,
        build.skipped_primitives,
    );
    let bvh = Bvh::build_cancellable(build.tris, build.kinds, cancel).ok_or(Cancelled)?;
    Ok(Geometry {
        bvh,
        source,
        triangles,
        left_out_nodes,
        left_out_triangles,
        skipped_primitives,
    })
}

/// How many triangles `count` corners (indices, or vertices when there are
/// none) make in `mode`, glTF 2.0 §3.7.2.1: a list takes three each, a strip
/// or fan one for each corner after the second. `None` for points and lines,
/// which have no surface a camera can hit: they are left out and counted
/// ([`Geometry::skipped_primitives`]), not refused, because the drawn map has
/// no fallback after it. A count that isn't whole triangles is a bad file.
fn triangle_count(mode: gltf::mesh::Mode, count: usize) -> Result<Option<usize>> {
    use gltf::mesh::Mode;
    match mode {
        Mode::Triangles if count.is_multiple_of(3) => Ok(Some(count / 3)),
        Mode::Triangles => {
            bail!("a triangle list of {count} corners, not a whole number of triangles")
        }
        Mode::TriangleStrip | Mode::TriangleFan => match count {
            0 => Ok(Some(0)),
            1 | 2 => bail!("a triangle strip or fan of {count} corners, short of a triangle"),
            n => Ok(Some(n - 2)),
        },
        Mode::Points | Mode::Lines | Mode::LineLoop | Mode::LineStrip => Ok(None),
    }
}

/// The corners (positions in the index list, or vertices) of triangle `t` in
/// `mode`, glTF 2.0 §3.7.2.1: a strip's odd triangles swap two corners so
/// every triangle winds the same way; a fan turns about the first corner.
fn corners(mode: gltf::mesh::Mode, t: usize) -> [usize; 3] {
    use gltf::mesh::Mode;
    match mode {
        Mode::TriangleStrip if t % 2 == 1 => [t, t + 2, t + 1],
        Mode::TriangleStrip => [t, t + 1, t + 2],
        Mode::TriangleFan => [t + 1, t + 2, 0],
        _ => [3 * t, 3 * t + 1, 3 * t + 2],
    }
}

/// The most one JSON object can cost decoded, in bytes: the largest glTF
/// object `gltf-json` builds from one, or a map's first B-tree leaf (11
/// entries, allocated whole for the first entry). Strings and raw `extras`
/// are counted by their JSON bytes instead.
const LARGEST_JSON_OBJECT: u64 = {
    use gltf::json as j;
    use std::mem::size_of;
    let sizes = [
        size_of::<j::Accessor>(),
        size_of::<j::Animation>(),
        size_of::<j::animation::Channel>(),
        size_of::<j::animation::Sampler>(),
        size_of::<j::Buffer>(),
        size_of::<j::buffer::View>(),
        size_of::<j::Camera>(),
        size_of::<j::Image>(),
        size_of::<j::Material>(),
        size_of::<j::Mesh>(),
        size_of::<j::mesh::Primitive>(),
        size_of::<j::mesh::MorphTarget>(),
        size_of::<j::Node>(),
        size_of::<j::Scene>(),
        size_of::<j::Skin>(),
        size_of::<j::Texture>(),
        size_of::<j::texture::Sampler>(),
        size_of::<j::Value>(),
        B_TREE_NODE,
    ];
    let mut max = 0;
    let mut i = 0;
    while i < sizes.len() {
        if sizes[i] > max {
            max = sizes[i];
        }
        i += 1;
    }
    max as u64
};

/// An internal B-tree node of a map from strings to JSON values, the largest
/// map `gltf-json` keeps (11 entries, 12 child pointers, 64 bytes of header,
/// over).
const B_TREE_NODE: usize = 11 * std::mem::size_of::<(String, gltf::json::Value)>() + 12 * 8 + 64;

/// The most any other JSON value (a key, an array, a number, a string, a
/// bool or a null) can cost decoded, in bytes: one entry of a map whose
/// B-tree nodes are only half full (5 of 11), more than one element of any
/// `Vec` (a `Value` is 32 bytes).
const LARGEST_JSON_ENTRY: u64 = B_TREE_NODE.div_ceil(5) as u64;

/// What a JSON chunk holds, counted without decoding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct JsonCount {
    /// Objects (each decodes to a glTF struct or a map).
    objects: u64,
    /// Everything else: keys, arrays, numbers, strings, bools and nulls.
    others: u64,
}

/// How many JSON objects and other values `json` holds, read without building
/// any of them (memory only as deep as the nesting, which serde_json stops at
/// 128). An `Err` when it isn't JSON.
fn json_values(json: &[u8]) -> Result<JsonCount> {
    use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

    /// The values in one JSON value, itself included: (objects, others).
    struct Tally(u64, u64);

    impl Tally {
        fn add(self, other: Tally) -> Tally {
            Tally(
                self.0.saturating_add(other.0),
                self.1.saturating_add(other.1),
            )
        }
    }

    impl<'de> Deserialize<'de> for Tally {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Count)
        }
    }

    struct Count;

    impl<'de> Visitor<'de> for Count {
        type Value = Tally;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("JSON")
        }
        fn visit_bool<E>(self, _: bool) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_i64<E>(self, _: i64) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_u64<E>(self, _: u64) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_f64<E>(self, _: f64) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_str<E>(self, _: &str) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_unit<E>(self) -> Result<Tally, E> {
            Ok(Tally(0, 1))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Tally, A::Error> {
            let mut n = Tally(0, 1);
            while let Some(k) = seq.next_element::<Tally>()? {
                n = n.add(k);
            }
            Ok(n)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Tally, A::Error> {
            let mut n = Tally(1, 0);
            while let Some(k) = map.next_key::<Tally>()? {
                let v = map.next_value::<Tally>()?;
                n = n.add(k).add(v);
            }
            Ok(n)
        }
    }

    let Tally(objects, others) =
        gltf::json::deserialize::from_slice(json).context("the JSON doesn't parse")?;
    Ok(JsonCount { objects, others })
}

/// About what decoding `count` from `json_len` bytes holds: each object at
/// most [`LARGEST_JSON_OBJECT`] and every other value at most
/// [`LARGEST_JSON_ENTRY`], both doubled for a `Vec` growing past its length
/// while it is filled; the JSON bytes themselves and every string copied out
/// of them (`json_len` each); and the root. An estimate meant to be over,
/// never a wrap.
fn json_bytes(count: JsonCount, json_len: usize) -> u64 {
    count
        .objects
        .saturating_mul(2 * LARGEST_JSON_OBJECT)
        .saturating_add(count.others.saturating_mul(2 * LARGEST_JSON_ENTRY))
        .saturating_add((json_len as u64).saturating_mul(2))
        .saturating_add(std::mem::size_of::<gltf::json::Root>() as u64)
}

/// Every index and enum in the JSON is in range, so the `gltf` wrappers (which
/// `unwrap` a missing target) can't panic on a hostile file. The file is read
/// without `gltf`'s own validation, which is slow and rejects Source2Viewer's
/// exports for unrelated reasons.
fn validate(root: &gltf::json::Root) -> Result<()> {
    use gltf::json::validation::Checked;
    let within = |what: &str, i: usize, len: usize| -> Result<()> {
        if i < len {
            Ok(())
        } else {
            bail!("a {what} {i}, but the file has {len}")
        }
    };
    if let Some(s) = &root.scene {
        within("scene", s.value(), root.scenes.len())?;
    }
    for scene in &root.scenes {
        for n in &scene.nodes {
            within("node", n.value(), root.nodes.len())?;
        }
    }
    for node in &root.nodes {
        if let Some(m) = &node.mesh {
            within("mesh", m.value(), root.meshes.len())?;
        }
        for c in node.children.iter().flatten() {
            within("node", c.value(), root.nodes.len())?;
        }
    }
    for mesh in &root.meshes {
        for prim in &mesh.primitives {
            if !matches!(prim.mode, Checked::Valid(_)) {
                bail!("a primitive with a mode that doesn't exist");
            }
            for acc in prim.attributes.values().chain(prim.indices.iter()) {
                within("accessor", acc.value(), root.accessors.len())?;
            }
        }
    }
    for acc in &root.accessors {
        if !matches!(acc.component_type, Checked::Valid(_))
            || !matches!(acc.type_, Checked::Valid(_))
        {
            bail!("an accessor with a type that doesn't exist");
        }
        if let Some(v) = &acc.buffer_view {
            within("buffer view", v.value(), root.buffer_views.len())?;
        }
    }
    for view in &root.buffer_views {
        within("buffer", view.buffer.value(), root.buffers.len())?;
    }
    Ok(())
}

type Mat = [[f64; 4]; 4];

const IDENTITY: Mat = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// `a * b`, glTF's column-major layout (`m[column][row]`).
fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut out = [[0.0; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

fn apply(m: &Mat, p: [f64; 3]) -> [f64; 3] {
    let row = |r: usize| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    [row(0), row(1), row(2)]
}

/// The bytes `count` elements of `elem` bytes take at `stride`: the last one
/// needs only its own `elem`, so `stride x (count - 1) + elem`. Checked, not
/// wrapping: an overflow is an `Err`, and so is a stride shorter than its
/// element. The one place this is worked out, for the preflight and the read.
fn span_of(count: usize, stride: usize, elem: usize) -> Result<usize> {
    if stride < elem {
        bail!("a stride shorter than its element");
    }
    match count {
        0 => Ok(0),
        n => (n - 1)
            .checked_mul(stride)
            .and_then(|b| b.checked_add(elem))
            .context("an accessor too large"),
    }
}

/// An accessor's `(stride, bytes)`: what [`Bin::read`] will put in its buffer.
fn accessor_span(acc: &gltf::Accessor) -> Result<(usize, usize)> {
    let view = acc.view().context("an accessor with no buffer view")?;
    if acc.sparse().is_some() {
        bail!("a sparse accessor");
    }
    let elem = acc.size();
    let stride = view.stride().unwrap_or(elem);
    Ok((stride, span_of(acc.count(), stride, elem)?))
}

/// The most memory one load holds at once, in bytes: reading holds the
/// decoded JSON (`json`, from [`json_bytes`]) and the triangle list and kinds
/// (`Tri` + 1 byte each, reserved whole) beside the two read buffers; the BVH
/// build holds its own peak ([`sightline_core::bvh::build_peak_bytes`]) after
/// the buffers and the JSON are freed. Saturating, so no input wraps it small.
fn working_set(triangles: usize, max_positions: usize, max_indices: usize, json: u64) -> u64 {
    let listed = std::mem::size_of::<Tri>() as u64 + 1;
    let reading = (triangles as u64)
        .saturating_mul(listed)
        .saturating_add(max_positions as u64)
        .saturating_add(max_indices as u64)
        .saturating_add(json);
    reading.max(bvh::build_peak_bytes(triangles))
}

/// The glb's BIN chunk: where it starts in the file and how long it is.
struct Bin {
    file: File,
    start: u64,
    len: u64,
    /// Bytes read so far, against [`MAX_READ`].
    read: u64,
}

impl Bin {
    /// The chunk after the JSON chunk (`json_len` bytes, the chunk's padded
    /// length): 12 byte header, 8 byte chunk header, the JSON, then the BIN
    /// chunk's own 8 byte header (glTF 2.0 §4.4).
    fn open(path: &Path, json_len: usize) -> Result<Self> {
        let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let at = 20u64.saturating_add(json_len as u64);
        let mut head = [0u8; 8];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head)
            .with_context(|| format!("{} has no binary chunk", path.display()))?;
        if &head[4..8] != b"BIN\0" {
            bail!("{} has no binary chunk", path.display());
        }
        let len = u64::from(u32::from_le_bytes(head[..4].try_into().expect("4 bytes")));
        let file_len = file.metadata()?.len();
        let start = at.saturating_add(8);
        if start.saturating_add(len) > file_len {
            bail!("{} is cut short", path.display());
        }
        Ok(Self {
            file,
            start,
            len,
            read: 0,
        })
    }

    /// The bytes of `acc` into `out` and its stride. Everything is checked:
    /// the buffer is the BIN chunk, the accessor lies inside its view, the
    /// view inside the chunk.
    fn read(&mut self, acc: &gltf::Accessor, out: &mut Vec<u8>) -> Result<usize> {
        let view = acc.view().context("an accessor with no buffer view")?;
        if acc.sparse().is_some() {
            bail!("a sparse accessor");
        }
        if view.buffer().index() != 0
            || !matches!(view.buffer().source(), gltf::buffer::Source::Bin)
        {
            bail!("a buffer that isn't the binary chunk");
        }
        // The same checked size the preflight budgeted.
        let (stride, need) = accessor_span(acc)?;
        let from = view
            .offset()
            .checked_add(acc.offset())
            .context("an offset too large")?;
        let end = from.checked_add(need).context("an accessor too large")?;
        if acc.offset().saturating_add(need) > view.length() || end as u64 > self.len {
            bail!("an accessor past the end of its buffer");
        }
        self.read = self.read.saturating_add(need as u64);
        if self.read > MAX_READ {
            bail!("more than {} MiB of vertex data to read", MAX_READ >> 20);
        }
        // Exactly `need` bytes, and never the old buffer beside the new one
        // (`resize` would double, and `reserve` copies): what the preflight
        // counted is what is held.
        out.clear();
        if out.capacity() < need {
            *out = Vec::new();
        }
        out.try_reserve_exact(need)
            .map_err(|_| anyhow::anyhow!("no memory for {} MiB of vertex data", need >> 20))?;
        out.resize(need, 0);
        self.file.seek(SeekFrom::Start(self.start + from as u64))?;
        self.file.read_exact(out)?;
        Ok(stride)
    }
}

struct Build<'a> {
    source: Source,
    cancel: &'a AtomicBool,
    /// First pass: only count triangles (`counted`), read nothing.
    counting: bool,
    counted: usize,
    /// First pass: the biggest position and index read (`accessor_span`). The
    /// two read buffers are reused, so each holds its biggest read at most.
    max_positions: usize,
    max_indices: usize,
    /// The decoded JSON's estimate ([`json_bytes`]), held while reading.
    json: u64,
    visits: usize,
    /// Primitives visited this pass ([`MAX_PRIMITIVE_VISITS`]).
    prim_visits: usize,
    tris: Vec<Tri>,
    kinds: Vec<u8>,
    left_out_nodes: usize,
    left_out_triangles: usize,
    skipped_primitives: usize,
    /// Reused read buffers; `scratch_of` is the accessor now in `scratch`.
    scratch: Vec<u8>,
    scratch_of: Option<(usize, usize)>,
    indices: Vec<u8>,
}

impl<'a> Build<'a> {
    fn new(source: Source, cancel: &'a AtomicBool) -> Self {
        Self {
            source,
            cancel,
            counting: false,
            counted: 0,
            max_positions: 0,
            max_indices: 0,
            json: 0,
            visits: 0,
            prim_visits: 0,
            tris: Vec::new(),
            kinds: Vec::new(),
            left_out_nodes: 0,
            left_out_triangles: 0,
            skipped_primitives: 0,
            scratch: Vec::new(),
            scratch_of: None,
            indices: Vec::new(),
        }
    }

    fn node(&mut self, bin: &mut Bin, node: &gltf::Node, parent: Mat, depth: usize) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        if depth > MAX_DEPTH {
            bail!("a node tree deeper than {MAX_DEPTH}");
        }
        self.visits += 1;
        if self.visits > MAX_NODE_VISITS {
            bail!("more than {MAX_NODE_VISITS} nodes (a node listed under many parents?)");
        }
        let local = node.transform().matrix().map(|c| c.map(f64::from));
        let world = mul(&parent, &local);
        if let Some(mesh) = node.mesh() {
            let kind = match self.source {
                Source::Drawn => Some(wall::WALL),
                Source::Collision => node_kind(node),
            };
            self.prim_visits = self.prim_visits.saturating_add(mesh.primitives().len());
            if self.prim_visits > MAX_PRIMITIVE_VISITS {
                bail!(
                    "more than {MAX_PRIMITIVE_VISITS} primitive visits (a mesh with many primitives under many nodes?)"
                );
            }
            for prim in mesh.primitives() {
                self.primitive(bin, &prim, &world, kind)?;
            }
            if kind.is_none() && !self.counting {
                self.left_out_nodes = self.left_out_nodes.saturating_add(1);
            }
        }
        for child in node.children() {
            self.node(bin, &child, world, depth + 1)?;
        }
        Ok(())
    }

    fn primitive(
        &mut self,
        bin: &mut Bin,
        prim: &gltf::Primitive,
        world: &Mat,
        kind: Option<u8>,
    ) -> Result<()> {
        // A malformed primitive is a bad file wherever it is, even in a node
        // the tags leave out: checked before anything else.
        let Some(pos) = prim.get(&gltf::Semantic::Positions) else {
            bail!("a primitive with no POSITION");
        };
        if pos.data_type() != gltf::accessor::DataType::F32
            || pos.dimensions() != gltf::accessor::Dimensions::Vec3
        {
            bail!("positions that aren't three floats");
        }
        let indices = prim.indices();
        let mode = prim.mode();
        // Cheap size checks first, before anything is read.
        let corners_listed = indices.as_ref().map_or(pos.count(), |i| i.count());
        let Some(n) = triangle_count(mode, corners_listed)? else {
            // Points and lines: no surface a camera can hit.
            if kind.is_some() && !self.counting {
                self.skipped_primitives = self.skipped_primitives.saturating_add(1);
            }
            return Ok(());
        };
        if kind.is_none() {
            if !self.counting {
                self.left_out_triangles = self.left_out_triangles.saturating_add(n);
            }
            return Ok(());
        }
        if self.counting {
            self.counted = self.counted.saturating_add(n);
            if self.counted > MAX_TRIANGLES {
                bail!("more than {MAX_TRIANGLES} triangles");
            }
            // What this primitive will read, before anything is read: the
            // bytes `Bin::read` will really allocate (stride included), and
            // with the triangle count, the whole load's peak.
            self.max_positions = self.max_positions.max(accessor_span(&pos)?.1);
            if let Some(acc) = &indices {
                self.max_indices = self.max_indices.max(accessor_span(acc)?.1);
            }
            let peak = working_set(
                self.counted,
                self.max_positions,
                self.max_indices,
                self.json,
            );
            if peak > MAX_WORKING_SET {
                bail!(
                    "needs about {} MiB to read and index, more than the {} MiB allowed",
                    peak >> 20,
                    MAX_WORKING_SET >> 20
                );
            }
            return Ok(());
        }
        if self.tris.len().saturating_add(n) > MAX_TRIANGLES {
            bail!("more than {MAX_TRIANGLES} triangles");
        }
        // Primitives often share one vertex accessor: read it once.
        let stride = match self.scratch_of {
            Some((i, stride)) if i == pos.index() => stride,
            _ => {
                self.scratch_of = None;
                let stride = bin.read(&pos, &mut self.scratch)?;
                self.scratch_of = Some((pos.index(), stride));
                stride
            }
        };
        // A vertex that isn't there or isn't a finite position is a bad file,
        // not a face to skip: the load fails and the drawn map is used, with
        // the reason in the basis line.
        let vertex_count = pos.count();
        let vertex = |i: usize| -> Result<V3> {
            if i >= vertex_count {
                bail!("a vertex index {i}, but the file has {vertex_count} vertices");
            }
            let b = i
                .checked_mul(stride)
                .and_then(|at| self.scratch.get(at..))
                .and_then(|rest| rest.get(..12))
                .context("a vertex past the end of its data")?;
            let f = |k: usize| f32::from_le_bytes(b[k * 4..k * 4 + 4].try_into().expect("4 bytes"));
            let p = apply(world, [f64::from(f(0)), f64::from(f(1)), f64::from(f(2))]);
            let s = coords::world_to_source(p);
            let v = [s[0] as f32, s[1] as f32, s[2] as f32];
            if !v.iter().all(|c| c.is_finite()) {
                bail!("a vertex that isn't a finite position");
            }
            Ok(v)
        };
        let kind = kind.expect("checked above");
        match indices {
            None => {
                for t in 0..n {
                    let [a, b, c] = corners(mode, t);
                    let tri = [vertex(a)?, vertex(b)?, vertex(c)?];
                    self.tris.push(tri);
                    self.kinds.push(kind);
                }
            }
            Some(acc) => {
                use gltf::accessor::{DataType, Dimensions};
                if acc.dimensions() != Dimensions::Scalar {
                    bail!("indices that aren't scalars");
                }
                let width = match acc.data_type() {
                    DataType::U8 => 1,
                    DataType::U16 => 2,
                    DataType::U32 => 4,
                    _ => bail!("indices that aren't unsigned integers"),
                };
                let istride = bin.read(&acc, &mut self.indices)?;
                let index = |i: usize| -> Result<usize> {
                    let b = i
                        .checked_mul(istride)
                        .and_then(|at| self.indices.get(at..))
                        .and_then(|rest| rest.get(..width))
                        .context("an index past the end of its data")?;
                    Ok(match width {
                        1 => usize::from(b[0]),
                        2 => usize::from(u16::from_le_bytes([b[0], b[1]])),
                        _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize,
                    })
                };
                for t in 0..n {
                    let [a, b, c] = corners(mode, t);
                    let tri = [vertex(index(a)?)?, vertex(index(b)?)?, vertex(index(c)?)?];
                    self.tris.push(tri);
                    self.kinds.push(kind);
                }
            }
        }
        Ok(())
    }
}

/// A collision node's kind from its `extras`: `CollisionGroup` and
/// `InteractAs` (keys and values in any case). No extras counts as a wall.
fn node_kind(node: &gltf::Node) -> Option<u8> {
    let (group, tags) = node
        .extras()
        .as_ref()
        .map_or_else(Default::default, |raw| tags_of(raw.get()));
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    wall::classify(&group, &tags)
}

/// `(CollisionGroup, InteractAs)` from a node's extras JSON; empty when it
/// doesn't parse.
fn tags_of(json: &str) -> (String, Vec<String>) {
    use gltf::json::Value;
    let Ok(Value::Object(map)) = gltf::json::deserialize::from_str::<Value>(json) else {
        return Default::default();
    };
    let field = |name: &str| {
        map.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    };
    let group = field("CollisionGroup")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let tags = match field("InteractAs") {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    };
    (group, tags)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// CS2's node matrix: world = (y, z, x) * 0.0254 (research §26).
    pub const CS2_MATRIX: [f32; 16] = [
        0.0, 0.0, 0.0254, 0.0, 0.0254, 0.0, 0.0, 0.0, 0.0, 0.0254, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];

    pub struct TestNode {
        pub extras: Option<&'static str>,
        pub matrix: [f32; 16],
        /// Triangles, three corners each.
        pub tris: Vec<[[f32; 3]; 3]>,
        /// Indexed (u16) rather than three vertices per triangle.
        pub indexed: bool,
    }

    /// A glb with one mesh and node per entry.
    pub fn glb(nodes: &[TestNode]) -> Vec<u8> {
        let prims: Vec<TestPrim> = nodes
            .iter()
            .map(|n| {
                let verts: Vec<[f32; 3]> = n.tris.iter().flatten().copied().collect();
                TestPrim {
                    extras: n.extras,
                    matrix: n.matrix,
                    mode: 4,
                    indices: n.indexed.then(|| (0..verts.len() as u16).collect()),
                    verts,
                    position: true,
                }
            })
            .collect();
        glb_of(&prims)
    }

    /// One node with one primitive of any mode.
    pub struct TestPrim {
        pub extras: Option<&'static str>,
        pub matrix: [f32; 16],
        /// glTF's primitive mode (4 triangles, 5 strip, 6 fan, 0 points, ...).
        pub mode: u32,
        pub verts: Vec<[f32; 3]>,
        /// u16 indices, or the vertices in order.
        pub indices: Option<Vec<u16>>,
        /// Whether the primitive lists its POSITION accessor.
        pub position: bool,
    }

    /// A glb with one mesh and node per entry.
    pub fn glb_of(nodes: &[TestPrim]) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        let (mut views, mut accessors, mut meshes, mut jnodes) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (i, n) in nodes.iter().enumerate() {
            let at = bin.len();
            for v in &n.verts {
                for c in v {
                    bin.extend_from_slice(&c.to_le_bytes());
                }
            }
            views.push(format!(
                r#"{{"buffer":0,"byteOffset":{at},"byteLength":{}}}"#,
                n.verts.len() * 12
            ));
            let pos = accessors.len();
            accessors.push(format!(
                r#"{{"bufferView":{},"componentType":5126,"count":{},"type":"VEC3"}}"#,
                views.len() - 1,
                n.verts.len()
            ));
            let mut prim = if n.position {
                format!(r#""attributes":{{"POSITION":{pos}}},"mode":{}"#, n.mode)
            } else {
                format!(r#""attributes":{{}},"mode":{}"#, n.mode)
            };
            if let Some(indices) = &n.indices {
                let at = bin.len();
                for k in indices {
                    bin.extend_from_slice(&k.to_le_bytes());
                }
                views.push(format!(
                    r#"{{"buffer":0,"byteOffset":{at},"byteLength":{}}}"#,
                    indices.len() * 2
                ));
                accessors.push(format!(
                    r#"{{"bufferView":{},"componentType":5123,"count":{},"type":"SCALAR"}}"#,
                    views.len() - 1,
                    indices.len()
                ));
                prim.push_str(&format!(r#","indices":{}"#, accessors.len() - 1));
            }
            while !bin.len().is_multiple_of(4) {
                bin.push(0);
            }
            meshes.push(format!(r#"{{"primitives":[{{{prim}}}]}}"#));
            let matrix: Vec<String> = n.matrix.iter().map(f32::to_string).collect();
            let extras = n
                .extras
                .map_or_else(String::new, |e| format!(r#","extras":{e}"#));
            jnodes.push(format!(
                r#"{{"mesh":{i},"matrix":[{}]{extras}}}"#,
                matrix.join(",")
            ));
        }
        let roots: Vec<String> = (0..nodes.len()).map(|i| i.to_string()).collect();
        let mut json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[{}]}}],"nodes":[{}],"meshes":[{}],"accessors":[{}],"bufferViews":[{}],"buffers":[{{"byteLength":{}}}]}}"#,
            roots.join(","),
            jnodes.join(","),
            meshes.join(","),
            accessors.join(","),
            views.join(","),
            bin.len()
        )
        .into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        out
    }

    pub fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        // One folder per file name: tests run in parallel and clean up.
        let dir = std::env::temp_dir().join(format!(
            "sightline-collision-{}-{}",
            std::process::id(),
            name.trim_end_matches(".glb")
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    pub fn clean(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    fn tri(z: f32) -> [[f32; 3]; 3] {
        [[0.0, 0.0, z], [100.0, 0.0, z], [0.0, 100.0, z]]
    }

    fn node(extras: Option<&'static str>, tris: Vec<[[f32; 3]; 3]>, indexed: bool) -> TestNode {
        TestNode {
            extras,
            matrix: CS2_MATRIX,
            tris,
            indexed,
        }
    }

    #[test]
    fn node_matrices_come_back_to_source_units() {
        let p = temp_file("units.glb", &glb(&[node(None, vec![tri(300.0)], false)]));
        let g = load(&p, Source::Collision).unwrap();
        clean(&p);
        assert_eq!(g.triangles, 1);
        // A point above the triangle's plane, in Source units.
        let near = g
            .bvh
            .nearest([20.0, 20.0, 310.0], 50.0, wall::SOLID)
            .unwrap();
        assert!((near.dist - 10.0).abs() < 0.01, "{}", near.dist);
        assert!((near.point[2] - 300.0).abs() < 0.01);
        assert!((near.point[0] - 20.0).abs() < 0.01);
    }

    #[test]
    fn tags_decide_what_counts() {
        let nodes = [
            node(
                Some(r#"{"CollisionGroup":"Default","InteractAs":[]}"#),
                vec![tri(0.0)],
                false,
            ),
            node(
                Some(r#"{"collisiongroup":"Solid","InteractAs":["PlayerClip"]}"#),
                vec![tri(100.0)],
                true,
            ),
            node(
                Some(r#"{"CollisionGroup":"Default","InteractAs":["window","PassBullets"]}"#),
                vec![tri(200.0)],
                false,
            ),
            node(
                Some(r#"{"CollisionGroup":"Default","InteractAs":["BlockSound"]}"#),
                vec![tri(300.0)],
                false,
            ),
            node(
                Some(r#"{"CollisionGroup":"Sky","InteractAs":[]}"#),
                vec![tri(400.0)],
                false,
            ),
            node(None, vec![tri(500.0), tri(510.0)], true),
        ];
        let p = temp_file("tags.glb", &glb(&nodes));
        let g = load(&p, Source::Collision).unwrap();
        assert_eq!(g.triangles, 4, "default, glass and the untagged pair");
        assert_eq!(g.left_out_nodes, 3);
        assert_eq!(g.left_out_triangles, 3);
        let kind_at = |z: f32| g.bvh.nearest([10.0, 10.0, z], 1.0, 255).map(|n| n.kind);
        assert_eq!(kind_at(0.0), Some(wall::WALL));
        assert_eq!(kind_at(100.0), None, "a player clip is no wall");
        assert_eq!(kind_at(200.0), Some(wall::GLASS));
        assert_eq!(kind_at(300.0), None, "sound only");
        assert_eq!(kind_at(400.0), None, "sky");
        assert_eq!(kind_at(500.0), Some(wall::WALL));
        // The drawn map counts everything.
        let all = load(&p, Source::Drawn).unwrap();
        clean(&p);
        assert_eq!(all.triangles, 7);
        assert_eq!(all.left_out_nodes, 0);
    }

    #[test]
    fn extras_that_do_not_parse_are_a_wall() {
        assert_eq!(tags_of("nonsense"), Default::default());
        assert_eq!(tags_of("[1]"), Default::default());
        let (g, t) = tags_of(r#"{"CollisionGroup":"Solid","InteractAs":"BlockLOS"}"#);
        assert_eq!((g.as_str(), t), ("Solid", vec!["BlockLOS".to_owned()]));
    }

    #[test]
    fn bad_files_are_errors_not_panics() {
        let good = glb(&[node(None, vec![tri(0.0), tri(5.0)], true)]);
        let missing = std::env::temp_dir().join("sightline-no-such-file.glb");
        assert!(load(&missing, Source::Collision).is_err());
        let p = temp_file("junk.glb", b"this is not a glb");
        assert!(load(&p, Source::Collision).is_err());
        // Cut anywhere short of whole: an error each time.
        for cut in [12, 20, 60, good.len() - 40, good.len() - 1] {
            let p = temp_file("cut.glb", &good[..cut]);
            assert!(load(&p, Source::Collision).is_err(), "cut at {cut}");
        }
        // A corrupted index past the vertices is a bad file, not a face
        // quietly left out (the drawn map is used instead, and says why).
        let mut bad = good.clone();
        let n = bad.len();
        bad[n - 2..].copy_from_slice(&u16::MAX.to_le_bytes());
        let p = temp_file("index.glb", &bad);
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(err.contains("vertex index 65535"), "{err}");
    }

    #[test]
    fn an_index_past_the_vertices_is_an_error_whatever_its_width() {
        // 3 vertices, so index 3 is the first bad one; and the last triangle
        // of several is checked as well as the first.
        let good = glb(&[node(None, vec![tri(0.0), tri(5.0)], true)]);
        let n = good.len();
        for bad_index in [6u16, 7, 1000] {
            let mut bad = good.clone();
            bad[n - 2..].copy_from_slice(&bad_index.to_le_bytes());
            let p = temp_file("index-at-end.glb", &bad);
            let r = load(&p, Source::Collision);
            clean(&p);
            assert!(r.is_err(), "index {bad_index} loaded");
        }
        // The last vertex is fine.
        let mut ok = good.clone();
        ok[n - 2..].copy_from_slice(&5u16.to_le_bytes());
        let p = temp_file("index-last.glb", &ok);
        let g = load(&p, Source::Collision).unwrap();
        clean(&p);
        assert_eq!(g.triangles, 2);
    }

    #[test]
    fn a_vertex_that_is_not_finite_is_an_error_not_a_dropped_face() {
        for (name, bad) in [
            ("nan", f32::NAN),
            ("inf", f32::INFINITY),
            ("neg-inf", f32::NEG_INFINITY),
        ] {
            for indexed in [false, true] {
                let mut t = tri(0.0);
                t[1][2] = bad;
                let p = temp_file(
                    &format!("{name}-{indexed}.glb"),
                    &glb(&[node(None, vec![tri(1.0), t], indexed)]),
                );
                let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
                clean(&p);
                assert!(err.contains("finite"), "{name} {indexed}: {err}");
            }
        }
    }

    /// `glb` with the first `from` in its JSON replaced by `to` (any length;
    /// the chunk is padded and the headers rewritten).
    fn patch(glb: &[u8], from: &str, to: &str) -> Vec<u8> {
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let json = std::str::from_utf8(&glb[20..20 + json_len])
            .unwrap()
            .trim_end();
        assert!(json.contains(from), "{from} is not in the JSON");
        let mut json = json.replacen(from, to, 1).into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let bin = &glb[20 + json_len..];
        let total = 20 + json.len() + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&glb[..8]);
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(bin);
        out
    }

    #[test]
    fn a_bad_index_or_type_is_an_error_not_a_panic() {
        let good = glb(&[node(None, vec![tri(0.0)], true)]);
        let cases = [
            (r#""scene":0"#, r#""scene":7"#),
            (r#""scenes":[{"nodes":[0]}]"#, r#""scenes":[{"nodes":[5]}]"#),
            (r#"{"mesh":0,"#, r#"{"mesh":6,"#),
            (r#""POSITION":0"#, r#""POSITION":9"#),
            (r#""indices":1"#, r#""indices":9"#),
            (r#""bufferView":0,"#, r#""bufferView":9,"#),
            (r#""buffer":0,"#, r#""buffer":4,"#),
            (r#""componentType":5126"#, r#""componentType":5127"#),
            (r#""type":"VEC3""#, r#""type":"VEC9""#),
            (r#""mode":4"#, r#""mode":9"#),
            (r#"{"mesh":0,"#, r#"{"mesh":0,"children":[8],"#),
        ];
        for (from, to) in cases {
            let p = temp_file("badindex.glb", &patch(&good, from, to));
            let err = load(&p, Source::Collision).err();
            clean(&p);
            assert!(err.is_some(), "{from} -> {to} loaded");
        }
        let p = temp_file("goodindex.glb", &good);
        assert!(load(&p, Source::Collision).is_ok());
        clean(&p);
    }

    #[test]
    fn too_many_triangles_are_refused_from_the_json_alone() {
        let good = glb(&[node(None, vec![tri(0.0)], false)]);
        // 99,999,999 vertices claimed, 3 present: refused on the count, not
        // by trying to read them.
        let p = temp_file(
            "huge.glb",
            &patch(&good, r#""count":3,"#, r#""count":99999999,"#),
        );
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(err.contains("triangles"), "{err}");
    }

    #[test]
    fn a_few_triangles_pointing_at_a_huge_accessor_are_refused_before_reading() {
        let good = glb(&[node(None, vec![tri(0.0)], true)]);
        // One triangle by its indices, but the POSITION accessor claims
        // 100 M vertices (1.2 GB). The triangle count is fine; the bytes aren't.
        // The file has nowhere near that much, so a read would say "past the
        // end of its buffer": the working-set message proves nothing was read.
        let p = temp_file(
            "wide.glb",
            &patch(&good, r#""count":3,"#, r#""count":100000000,"#),
        );
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(
            err.contains(&format!(
                "more than the {} MiB allowed",
                MAX_WORKING_SET >> 20
            )),
            "{err}"
        );
        // Under the budget it gets as far as reading, and fails there instead.
        let p = temp_file(
            "wide-ok.glb",
            &patch(&good, r#""count":3,"#, r#""count":80000000,"#),
        );
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(err.contains("past the end"), "{err}");
    }

    #[test]
    fn an_accessors_size_is_checked_and_shared_by_the_preflight_and_the_read() {
        assert_eq!(span_of(0, 12, 12).unwrap(), 0);
        assert_eq!(span_of(1, 12, 12).unwrap(), 12);
        assert_eq!(span_of(3, 20, 12).unwrap(), 52);
        assert!(span_of(3, 8, 12).is_err(), "a stride under its element");
        assert!(span_of(usize::MAX, 12, 12).is_err());
        assert!(span_of(3, usize::MAX, 12).is_err());
        assert!(
            span_of(2, usize::MAX, 12).is_err(),
            "the last element's add"
        );
        // The peak never wraps small, and the drawn de_inferno (8.57 M
        // triangles) fits where 12 M does not.
        assert_eq!(working_set(usize::MAX, usize::MAX, usize::MAX, 0), u64::MAX);
        assert!(working_set(8_570_000, 40_000_000, 20_000_000, 0) < MAX_WORKING_SET);
        assert!(working_set(12_000_000, 0, 0, 0) > MAX_WORKING_SET);
        // A big stride counts: three vertices a billion bytes apart.
        assert!(working_set(1, span_of(3, 1 << 30, 12).unwrap(), 0, 0) > MAX_WORKING_SET);
    }

    #[test]
    fn a_large_stride_with_a_small_count_is_refused_before_any_read() {
        let good = glb(&[node(None, vec![tri(0.0)], true)]);
        // Three vertices, but 2,000,000,000 bytes apart: 4 GB to read, in a
        // file of a few hundred bytes. The budget message (not "past the
        // end") proves nothing was read.
        let p = temp_file(
            "stride.glb",
            &patch(
                &good,
                r#""byteLength":36}"#,
                r#""byteLength":36,"byteStride":2000000000}"#,
            ),
        );
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(
            err.contains(&format!(
                "more than the {} MiB allowed",
                MAX_WORKING_SET >> 20
            )),
            "{err}"
        );
        // A stride under the element is refused too.
        let p = temp_file(
            "stride-short.glb",
            &patch(
                &good,
                r#""byteLength":36}"#,
                r#""byteLength":36,"byteStride":4}"#,
            ),
        );
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(err.contains("stride shorter"), "{err}");
    }

    #[test]
    fn a_stride_or_count_that_overflows_is_an_error_not_a_wrap_or_a_panic() {
        let good = glb(&[node(None, vec![tri(0.0)], true)]);
        let cases = [
            // stride x (count - 1) overflows.
            (
                r#""byteLength":36}"#,
                r#""byteLength":36,"byteStride":18446744073709551615}"#,
            ),
            // count x 12 overflows.
            (
                r#""count":3,"type":"VEC3""#,
                r#""count":4611686018427387904,"type":"VEC3""#,
            ),
            // Indices: the same, on the index accessor.
            (
                r#""count":3,"type":"SCALAR""#,
                r#""count":18446744073709551615,"type":"SCALAR""#,
            ),
        ];
        for (from, to) in cases {
            let p = temp_file("overflow.glb", &patch(&good, from, to));
            let err = load(&p, Source::Collision).err();
            clean(&p);
            assert!(err.is_some(), "{to} loaded");
        }
    }

    #[test]
    fn a_node_listed_under_many_parents_is_refused() {
        let nodes: Vec<TestNode> = (0..6).map(|_| node(None, vec![tri(0.0)], false)).collect();
        let mut g = glb(&nodes);
        for i in 0..5 {
            let kids = vec![(i + 1).to_string(); 30].join(",");
            g = patch(
                &g,
                &format!(r#"{{"mesh":{i},"#),
                &format!(r#"{{"mesh":{i},"children":[{kids}],"#),
            );
        }
        g = patch(&g, r#""nodes":[0,1,2,3,4,5]}]"#, r#""nodes":[0]}]"#);
        let p = temp_file("dag.glb", &g);
        let err = format!("{:#}", load(&p, Source::Collision).err().unwrap());
        clean(&p);
        assert!(err.contains("nodes"), "{err}");
    }

    /// `nodes` root nodes, each an instance of one mesh of `prims` point
    /// primitives over a single vertex.
    fn instanced_points(nodes: usize, prims: usize) -> Vec<u8> {
        let roots: Vec<String> = (0..nodes).map(|i| i.to_string()).collect();
        let jnodes = vec![r#"{"mesh":0}"#; nodes].join(",");
        let jprims = vec![r#"{"attributes":{"POSITION":0},"mode":0}"#; prims].join(",");
        let mut json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[{}]}}],"nodes":[{jnodes}],"meshes":[{{"primitives":[{jprims}]}}],"accessors":[{{"bufferView":0,"componentType":5126,"count":1,"type":"VEC3"}}],"bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":12}}],"buffers":[{{"byteLength":12}}]}}"#,
            roots.join(",")
        )
        .into_bytes();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let bin = [0u8; 12];
        let total = 12 + 8 + json.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
        out
    }

    /// Every (node instance × primitive) visit counts, whatever the
    /// primitive's mode or tags: a mesh of points, which carry no triangles,
    /// instanced many times is refused before any buffer is read.
    #[test]
    fn primitive_visits_are_capped_whatever_their_mode() {
        for (nodes, prims) in [(2_000, 1_000), (20_000, 50_000)] {
            let p = temp_file(
                &format!("points-{nodes}.glb"),
                &instanced_points(nodes, prims),
            );
            let started = std::time::Instant::now();
            let r = load(&p, Source::Collision);
            let took = started.elapsed();
            clean(&p);
            let err = format!("{:#}", r.err().expect("loaded"));
            assert!(err.contains("primitive"), "{err}");
            assert!(took < std::time::Duration::from_secs(10), "{took:?}");
        }
    }

    #[test]
    fn a_cancelled_load_stops_with_cancelled() {
        let p = temp_file(
            "cancel.glb",
            &glb(&[node(None, vec![tri(0.0), tri(5.0)], true)]),
        );
        let stop = AtomicBool::new(true);
        let err = load_cancellable(&p, Source::Collision, &stop)
            .err()
            .unwrap();
        clean(&p);
        assert!(err.downcast_ref::<Cancelled>().is_some(), "{err:#}");
    }

    #[test]
    fn a_map_with_nothing_to_check_is_an_error() {
        let p = temp_file(
            "empty.glb",
            &glb(&[node(
                Some(r#"{"CollisionGroup":"Default","InteractAs":["PlayerClip"]}"#),
                vec![tri(0.0)],
                false,
            )]),
        );
        assert!(load(&p, Source::Collision).is_err());
        clean(&p);
    }

    #[test]
    fn the_sidecar_sits_beside_the_map() {
        assert_eq!(
            sidecar_for(Path::new("maps/de_x.glb")),
            Some(PathBuf::from("maps/de_x_world_physics.glb"))
        );
        assert_eq!(
            sidecar_for(Path::new("de_x/de_x.glb")),
            Some(PathBuf::from("de_x/de_x_world_physics.glb"))
        );
    }

    #[test]
    fn matrices_multiply_down_the_tree() {
        let t = |x: f64, y: f64, z: f64| {
            let mut m = IDENTITY;
            m[3] = [x, y, z, 1.0];
            m
        };
        let m = mul(&t(1.0, 2.0, 3.0), &t(10.0, 0.0, 0.0));
        assert_eq!(apply(&m, [0.0, 0.0, 0.0]), [11.0, 2.0, 3.0]);
        assert_eq!(apply(&IDENTITY, [4.0, 5.0, 6.0]), [4.0, 5.0, 6.0]);
    }

    /// One primitive in a node of `extras`, at CS2's matrix.
    fn prim(
        extras: Option<&'static str>,
        mode: u32,
        verts: Vec<[f32; 3]>,
        indices: Option<Vec<u16>>,
    ) -> TestPrim {
        TestPrim {
            extras,
            matrix: CS2_MATRIX,
            mode,
            verts,
            indices,
            position: true,
        }
    }

    /// A plain triangle at height 1000, beside whatever a test checks, so a
    /// primitive skipped by mistake shows up as a load that worked.
    fn beside() -> TestPrim {
        prim(None, 4, tri(1000.0).to_vec(), None)
    }

    /// The square 0..100 at height `z` as four corners, in strip order
    /// (0,0), (100,0), (0,100), (100,100).
    fn strip_square(z: f32) -> Vec<[f32; 3]> {
        vec![
            [0.0, 0.0, z],
            [100.0, 0.0, z],
            [0.0, 100.0, z],
            [100.0, 100.0, z],
        ]
    }

    #[test]
    fn triangle_corners_follow_the_gltf_order_for_every_mode() {
        use gltf::mesh::Mode;
        // glTF 2.0 §3.7.2.1: lists, strips (odd ones swapped, so every
        // triangle winds the same way) and fans (around the first vertex).
        assert_eq!(corners(Mode::Triangles, 0), [0, 1, 2]);
        assert_eq!(corners(Mode::Triangles, 2), [6, 7, 8]);
        assert_eq!(corners(Mode::TriangleStrip, 0), [0, 1, 2]);
        assert_eq!(corners(Mode::TriangleStrip, 1), [1, 3, 2]);
        assert_eq!(corners(Mode::TriangleStrip, 2), [2, 3, 4]);
        assert_eq!(corners(Mode::TriangleFan, 0), [1, 2, 0]);
        assert_eq!(corners(Mode::TriangleFan, 1), [2, 3, 0]);
        // How many triangles each count makes, and which counts are bad.
        let n = |m, c| triangle_count(m, c).map_err(|e| e.to_string());
        assert_eq!(n(Mode::Triangles, 9), Ok(Some(3)));
        assert_eq!(n(Mode::Triangles, 0), Ok(Some(0)));
        assert!(n(Mode::Triangles, 10).is_err());
        assert!(n(Mode::Triangles, 11).is_err());
        assert_eq!(n(Mode::TriangleStrip, 0), Ok(Some(0)));
        assert_eq!(n(Mode::TriangleStrip, 3), Ok(Some(1)));
        assert_eq!(n(Mode::TriangleFan, 6), Ok(Some(4)));
        for m in [Mode::TriangleStrip, Mode::TriangleFan] {
            assert!(n(m, 1).is_err() && n(m, 2).is_err(), "{m:?}");
        }
        for m in [Mode::Points, Mode::Lines, Mode::LineLoop, Mode::LineStrip] {
            assert_eq!(n(m, 7), Ok(None), "{m:?} has no surface");
        }
    }

    #[test]
    fn every_triangle_of_a_strip_or_fan_is_a_wall() {
        // A strip square: the second triangle, (100,0) (100,100) (0,100), is
        // the half a wrong decode loses. Same for the fan's.
        let fan = vec![
            [0.0, 0.0, 0.0],
            [100.0, 0.0, 0.0],
            [100.0, 100.0, 0.0],
            [0.0, 100.0, 0.0],
        ];
        for (name, p) in [
            ("strip", prim(None, 5, strip_square(0.0), None)),
            (
                "strip-indexed",
                prim(None, 5, strip_square(0.0), Some(vec![0, 1, 2, 3])),
            ),
            ("fan", prim(None, 6, fan.clone(), None)),
            (
                "fan-indexed",
                prim(None, 6, fan.clone(), Some(vec![0, 1, 2, 3])),
            ),
        ] {
            let path = temp_file(&format!("{name}.glb"), &glb_of(&[p, beside()]));
            let g = load(&path, Source::Collision);
            clean(&path);
            let g = g.unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(g.triangles, 3, "{name}: both halves and the one beside");
            let under = |x: f32, y: f32| g.bvh.nearest([x, y, 10.0], 20.0, wall::SOLID);
            for (x, y) in [(20.0, 20.0), (80.0, 80.0), (80.0, 20.0), (20.0, 80.0)] {
                let n = under(x, y).unwrap_or_else(|| panic!("{name}: no wall under {x},{y}"));
                assert!((n.dist - 10.0).abs() < 0.01, "{name} {x},{y}: {}", n.dist);
            }
            // Both halves wind the same way.
            let (a, b) = (under(20.0, 20.0).unwrap(), under(80.0, 80.0).unwrap());
            assert!(
                a.normal[2] * b.normal[2] > 0.0,
                "{name}: {:?} {:?}",
                a.normal,
                b.normal
            );
        }
        // A stitched strip repeats a vertex: its flat triangles load and do
        // no harm.
        let p = prim(None, 5, strip_square(0.0), Some(vec![0, 1, 2, 2, 3]));
        let path = temp_file("strip-stitched.glb", &glb_of(&[p, beside()]));
        let g = load(&path, Source::Collision).unwrap();
        clean(&path);
        assert_eq!(g.triangles, 4);
        assert!(
            g.bvh
                .nearest([20.0, 20.0, 10.0], 20.0, wall::SOLID)
                .is_some()
        );
    }

    #[test]
    fn a_primitive_without_positions_is_an_error_even_where_it_is_left_out() {
        for extras in [
            None,
            Some(r#"{"CollisionGroup":"Default","InteractAs":["playerclip"]}"#),
        ] {
            let mut p = prim(extras, 4, tri(0.0).to_vec(), Some(vec![0, 1, 2]));
            p.position = false;
            let path = temp_file("no-position.glb", &glb_of(&[p, beside()]));
            let r = load(&path, Source::Collision);
            clean(&path);
            let err = format!(
                "{:#}",
                r.err().expect("a primitive with no POSITION loaded")
            );
            assert!(err.contains("POSITION"), "{extras:?}: {err}");
        }
    }

    #[test]
    fn a_count_that_is_not_whole_triangles_is_an_error() {
        let four = || strip_square(0.0);
        for (name, p) in [
            ("list-4", prim(None, 4, four(), None)),
            (
                "list-4-indexed",
                prim(None, 4, four(), Some(vec![0, 1, 2, 3])),
            ),
            (
                "list-5-indexed",
                prim(None, 4, four(), Some(vec![0, 1, 2, 3, 0])),
            ),
            ("strip-2", prim(None, 5, four(), Some(vec![0, 1]))),
            ("fan-1", prim(None, 6, four(), Some(vec![0]))),
            (
                "left-out-list-4",
                prim(
                    Some(r#"{"CollisionGroup":"Default","InteractAs":["playerclip"]}"#),
                    4,
                    four(),
                    None,
                ),
            ),
        ] {
            let path = temp_file(&format!("{name}.glb"), &glb_of(&[p, beside()]));
            let r = load(&path, Source::Collision);
            clean(&path);
            let err = format!("{:#}", r.err().unwrap_or_else(|| panic!("{name} loaded")));
            assert!(err.contains("triangle"), "{name}: {err}");
        }
    }

    #[test]
    fn points_and_lines_are_left_out_and_said_so() {
        let line = vec![[0.0, 0.0, 0.0], [100.0, 0.0, 0.0], [0.0, 100.0, 0.0]];
        let skipped = || {
            vec![
                prim(None, 0, line.clone(), None),
                prim(None, 1, line[..2].to_vec(), None),
                prim(None, 3, line.clone(), Some(vec![0, 1, 2])),
                beside(),
            ]
        };
        let path = temp_file("lines.glb", &glb_of(&skipped()));
        let g = load(&path, Source::Collision).unwrap();
        clean(&path);
        assert_eq!((g.triangles, g.skipped_primitives), (1, 3));
        // The card says so, with the sidecar and with the drawn map.
        let map = temp_file("lines-de_y.glb", &glb_of(&skipped()));
        let (g, note) = crate::wall_check::load_best(&map).unwrap();
        assert_eq!(g.source, Source::Drawn);
        assert!(
            note.as_deref()
                .is_some_and(|n| n.contains("3") && n.contains("points or lines")),
            "{note:?}"
        );
        let side = sidecar_for(&map).unwrap();
        std::fs::write(&side, glb_of(&skipped())).unwrap();
        record_sidecar(&side, &map);
        let (g, note) = crate::wall_check::load_best(&map).unwrap();
        clean(&map);
        assert_eq!(g.source, Source::Collision);
        assert!(
            note.as_deref()
                .is_some_and(|n| n.contains("points or lines")),
            "{note:?}"
        );
    }

    #[test]
    fn json_values_are_counted_without_decoding() {
        let count = |j: &[u8]| json_values(j).map(|c| (c.objects, c.others));
        assert_eq!(count(b"[1,2,3]").unwrap(), (0, 4));
        // Two objects; the key and the array.
        assert_eq!(count(br#"{"a":[{}]}"#).unwrap(), (2, 2));
        assert_eq!(count(br#"[true,null,"x",1.5,-1]"#).unwrap(), (0, 6));
        assert!(json_values(b"[1,2,").is_err(), "not JSON");
        // Deep nesting is an error, not a stack overflow.
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(json_values(deep.as_bytes()).is_err());
        // A long flat array is counted, not built.
        let flat = format!("[{}0]", "0,".repeat(1_000_000));
        assert_eq!(count(flat.as_bytes()).unwrap(), (0, 1_000_002));
    }

    #[test]
    fn the_decoded_json_counts_in_the_working_set() {
        let c = |objects, others| JsonCount { objects, others };
        // The decoded JSON sits beside the reads, and never wraps.
        assert!(json_bytes(c(1000, 0), 0) >= 1000 * LARGEST_JSON_OBJECT);
        assert!(json_bytes(c(0, 1000), 0) >= 1000 * LARGEST_JSON_ENTRY);
        assert!(json_bytes(c(0, 0), 5000) >= 5000);
        assert_eq!(json_bytes(c(u64::MAX, u64::MAX), usize::MAX), u64::MAX);
        assert_eq!(working_set(0, 0, 0, 12345), 12345);
        assert_eq!(
            working_set(1, 100, 100, 1 << 20),
            working_set(1, 100, 100, 0) + (1 << 20)
        );
        assert_eq!(working_set(1, 1, 1, u64::MAX), u64::MAX);
        // Real exports still load. Measured 2026-12-05 on Source2Viewer-CLI
        // exports (JSON chunk bytes; objects; keys, arrays and scalars):
        //   de_cache.glb             3,670,328 B  46,937  357,428
        //   de_inferno.glb           4,266,716 B  58,121  415,093 (8.57 M triangles)
        //   de_nuke.glb              4,671,680 B  67,224  493,394
        //   de_cache_physics.glb        84,724 B   1,058   10,964
        //   de_inferno_physics.glb     713,520 B   7,688   79,875
        //   de_nuke_physics.glb        150,040 B   1,812   18,819
        // and de_nuke_world_physics.glb has 32 nodes, 32 meshes and 128
        // accessors (research §26.1). Each leaves two thirds of the budget,
        // and fits at the drawn de_inferno's triangle count, the largest load
        // measured.
        for (bytes, objects, others) in [
            (3_670_328usize, 46_937u64, 357_428u64),
            (4_266_716, 58_121, 415_093),
            (4_671_680, 67_224, 493_394),
            (84_724, 1_058, 10_964),
            (713_520, 7_688, 79_875),
            (150_040, 1_812, 18_819),
        ] {
            let json = json_bytes(c(objects, others), bytes);
            assert!(json * 3 <= MAX_WORKING_SET, "{bytes} B of JSON: {json}");
            let peak = working_set(8_570_000, 40_000_000, 20_000_000, json);
            assert!(peak <= MAX_WORKING_SET, "{bytes} B of JSON: {peak}");
        }
    }

    #[test]
    fn a_file_of_too_many_json_values_is_refused_before_it_is_decoded() {
        // Empty nodes cost a few bytes of JSON each but a whole `Node`
        // decoded: more than the budget can hold is refused before any is
        // made.
        let good = glb(&[node(None, vec![tri(0.0)], false)]);
        let objects = MAX_WORKING_SET / (2 * LARGEST_JSON_OBJECT) + 1;
        let extra = ",{}".repeat(objects as usize);
        let p = temp_file(
            "many-nodes.glb",
            &patch(
                &good,
                r#"}],"meshes":"#,
                &format!(r#"}}{extra}],"meshes":"#),
            ),
        );
        let r = load(&p, Source::Collision);
        clean(&p);
        let err = format!("{:#}", r.err().expect("loaded"));
        assert!(err.contains("its JSON needs about"), "{err}");
    }
}
