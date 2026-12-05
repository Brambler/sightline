//! Builds map meshes during the glTF load so they fit in memory.
//!
//! Source2Viewer writes a few large vertex buffers per map and points many
//! primitives at each one, every primitive with its own index list. For
//! example, de_inferno has 6757 primitives over 912 POSITION accessors, and
//! one accessor serves up to 451 primitives.
//!
//! bevy_gltf 0.20 turns each primitive into its own `Mesh`. It copies the
//! primitive's *whole* accessors into that mesh (`loader/mod.rs`, the
//! `convert_attribute` loop). For de_inferno that comes to about 53 GiB of
//! vertex data, against 0.5 GiB of unique data in the file. That is what ran
//! the machine out of memory.
//!
//! [`CompactPrimitives`] hooks bevy_gltf's own extension point,
//! `GltfExtensionHandler::on_gltf_primitive`. If a hook hands back a mesh,
//! the loader uses it in place of its own copy. The hook builds a mesh from:
//!
//! - only the vertices that primitive's indices reference, with the indices
//!   rewritten to match;
//! - only POSITION, NORMAL and TEXCOORD_0. Maps are exported without
//!   materials (no `--gltf_export_materials`); `map_textures` puts the colour
//!   textures back from CS2's VPKs, which needs the first UV set. Tangents,
//!   the other UV sets and vertex colours would only cost memory.
//!
//! The same handler tags each spawned map primitive with [`MapPrimitive`]
//! (`on_spawn_mesh_and_material`), so `map_textures` can find it, and each
//! player or weapon model primitive (`models://`) with
//! `model_textures::ModelPrimitive`.
//!
//! It applies only to assets from the `map://` source. It leaves a
//! primitive to bevy_gltf in these cases: skinned, morph targets, not a
//! triangle list, no indices, or an index out of range.
//!
//! Vertex positions are copied as stored. Source2Viewer has already
//! converted them to metres with Y up (research §3), and the loader's
//! `convert_coordinates` option is off, so the default path would not
//! change them either.

use bevy::asset::{LoadContext, RenderAssetUsages};
use bevy::gltf::extensions::{
    ErasedGltfExtensionHandler, GltfExtensionHandler, GltfExtensionHandlers,
};
use bevy::gltf::gltf::{self, Semantic, mesh::Mode};
use bevy::mesh::{Indices, MeshVertexAttribute, PrimitiveTopology};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::ConditionalSendFuture;

/// Asset source the map is loaded from (`map://`, see `config`).
pub const MAP_SOURCE: &str = "map";

/// Registers [`CompactPrimitives`] with bevy_gltf.
///
/// Call this after `DefaultPlugins`, which adds the `GltfExtensionHandlers`
/// resource. The loader reads the handler list when the app finishes building.
pub fn register(app: &mut App) {
    let handlers = app.world().resource::<GltfExtensionHandlers>();
    handlers
        .0
        .try_write()
        .expect("no glTF load runs while plugins build")
        .push(Box::new(CompactPrimitives::default()));
}

/// glTF hook that gives each map primitive only the vertices it uses.
///
/// bevy_gltf clones the registered handler for each load, so the decoded
/// accessors cached here last for one file and are dropped with it.
#[derive(Default, Clone)]
pub struct CompactPrimitives {
    /// Decoded POSITION accessors, by accessor index.
    positions: HashMap<usize, Vec<[f32; 3]>>,
    /// Decoded NORMAL accessors, by accessor index.
    normals: HashMap<usize, Vec<[f32; 3]>>,
    /// Decoded TEXCOORD_0 accessors, by accessor index.
    uvs: HashMap<usize, Vec<[f32; 2]>>,
    /// `compact`'s old-to-new vertex table, reused for every primitive of
    /// the file. All `u32::MAX` between calls.
    scratch: Vec<u32>,
}

/// A map primitive: glTF mesh `mesh`, primitive `primitive`. Inserted on the
/// entity bevy_gltf spawns for it; scene spawning copies it by reflection,
/// so it is registered as a reflected component.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[reflect(Component)]
pub struct MapPrimitive {
    pub mesh: u32,
    pub primitive: u32,
}

impl GltfExtensionHandler for CompactPrimitives {
    fn dyn_clone(&self) -> Box<dyn ErasedGltfExtensionHandler> {
        Box::new(Self::default())
    }

    fn on_gltf_primitive(
        &mut self,
        load_context: &mut LoadContext<'_>,
        _gltf_document: &gltf::Gltf,
        _gltf_mesh: &gltf::Mesh,
        gltf_primitive: &gltf::Primitive,
        buffer_data: &[Vec<u8>],
        _custom_vertex_attributes: &HashMap<Box<str>, MeshVertexAttribute>,
        gltf_mesh_on_skinned_nodes: bool,
        _gltf_mesh_on_non_skinned_nodes: bool,
        user_mesh: &mut Option<Mesh>,
    ) -> impl ConditionalSendFuture<Output = ()> {
        let is_map = load_context.path().source().as_str() == Some(MAP_SOURCE);
        if is_map && user_mesh.is_none() && !gltf_mesh_on_skinned_nodes {
            *user_mesh = self.build(gltf_primitive, buffer_data);
        }
        async {}
    }

    fn on_spawn_mesh_and_material(
        &mut self,
        load_context: &mut LoadContext<'_>,
        primitive: &gltf::Primitive,
        mesh: &gltf::Mesh,
        _material: &gltf::Material,
        entity: &mut EntityWorldMut,
        _material_label: &str,
    ) {
        let source = load_context.path().source().as_str();
        if source == Some(MAP_SOURCE) {
            entity.insert(MapPrimitive {
                mesh: mesh.index() as u32,
                primitive: primitive.index() as u32,
            });
        } else if source == Some(crate::player_models::ASSET_SOURCE) {
            entity.insert(crate::model_textures::ModelPrimitive {
                primitive: primitive.index() as u32,
            });
        }
    }
}

impl CompactPrimitives {
    /// The compact mesh for `primitive`, or `None` to leave it to bevy_gltf.
    fn build(&mut self, primitive: &gltf::Primitive, buffer_data: &[Vec<u8>]) -> Option<Mesh> {
        if primitive.mode() != Mode::Triangles || primitive.morph_targets().len() != 0 {
            return None;
        }
        let reader = primitive.reader(|b| buffer_data.get(b.index()).map(Vec::as_slice));
        let indices: Vec<u32> = reader.read_indices()?.into_u32().collect();

        let pos_accessor = primitive.get(&Semantic::Positions)?;
        let positions = self
            .positions
            .entry(pos_accessor.index())
            .or_insert_with(|| {
                reader
                    .read_positions()
                    .map(Iterator::collect)
                    .unwrap_or_default()
            });
        let vertex_count = positions.len();
        let (used, new_indices) = compact(&indices, vertex_count, &mut self.scratch)?;

        // Render world only: nothing in the app reads map geometry on the CPU
        // (picking is screen space, bounds come from bevy_gltf), so the main
        // world's copy is dropped once it is on the GPU.
        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD,
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pick(positions, &used));

        if let Some(acc) = primitive.get(&Semantic::Normals) {
            let normals = self.normals.entry(acc.index()).or_insert_with(|| {
                reader
                    .read_normals()
                    .map(Iterator::collect)
                    .unwrap_or_default()
            });
            // A NORMAL accessor must have POSITION's count (glTF 2.0 §3.7.2.1).
            // If it doesn't, leave normals out and let bevy_gltf compute them.
            if normals.len() == vertex_count {
                mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, pick(normals, &used));
            }
        }

        if let Some(acc) = primitive.get(&Semantic::TexCoords(0)) {
            let uvs = self.uvs.entry(acc.index()).or_insert_with(|| {
                reader
                    .read_tex_coords(0)
                    .map(|t| t.into_f32().collect())
                    .unwrap_or_default()
            });
            if uvs.len() == vertex_count {
                mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, pick(uvs, &used));
            }
        }

        mesh.insert_indices(if used.len() <= usize::from(u16::MAX) + 1 {
            Indices::U16(new_indices.iter().map(|&i| i as u16).collect())
        } else {
            Indices::U32(new_indices)
        });
        Some(mesh)
    }
}

/// Keeps the vertices `indices` reference, in order of first use.
///
/// Returns `(used, remapped)`: `used[n]` is the original index of new vertex
/// `n`, and `remapped` is `indices` rewritten to the new numbering. Returns
/// `None` if an index is not below `vertex_count`.
///
/// `scratch` is the old-to-new table. It must hold only `u32::MAX` on entry
/// and does again on return: only the entries this call set are reset, so a
/// primitive using a few vertices of a large shared accessor costs its own
/// size, not the accessor's. Allocating and filling a fresh table per
/// primitive wrote 850 million entries on de_inferno (research §3).
fn compact(
    indices: &[u32],
    vertex_count: usize,
    scratch: &mut Vec<u32>,
) -> Option<(Vec<u32>, Vec<u32>)> {
    if scratch.len() < vertex_count {
        scratch.resize(vertex_count, u32::MAX);
    }
    let table = &mut scratch[..vertex_count];
    let mut used = Vec::new();
    let mut remapped = Vec::with_capacity(indices.len());
    let mut in_range = true;
    for &old in indices {
        let Some(slot) = table.get_mut(old as usize) else {
            in_range = false;
            break;
        };
        if *slot == u32::MAX {
            *slot = used.len() as u32;
            used.push(old);
        }
        remapped.push(*slot);
    }
    for &old in &used {
        table[old as usize] = u32::MAX;
    }
    in_range.then_some((used, remapped))
}

/// `values[i]` for each `i` in `used`.
fn pick<T: Copy>(values: &[T], used: &[u32]) -> Vec<T> {
    used.iter().map(|&i| values[i as usize]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::VertexAttributeValues;

    #[test]
    fn compact_keeps_used_vertices_in_first_use_order() {
        let mut scratch = Vec::new();
        let (used, remapped) = compact(&[5, 2, 5, 7], 8, &mut scratch).unwrap();
        assert_eq!(used, [5, 2, 7]);
        assert_eq!(remapped, [0, 1, 0, 2]);
        assert!(compact(&[0, 8], 8, &mut scratch).is_none());
        assert_eq!(compact(&[], 3, &mut scratch), Some((vec![], vec![])));
    }

    #[test]
    fn compact_leaves_scratch_clear_for_the_next_primitive() {
        let mut scratch = Vec::new();
        compact(&[3, 1, 3], 6, &mut scratch).unwrap();
        assert!(scratch.iter().all(|&s| s == u32::MAX));
        // An out-of-range index part way through still clears what was set.
        assert!(compact(&[4, 0, 9], 6, &mut scratch).is_none());
        assert!(scratch.iter().all(|&s| s == u32::MAX));
        // A smaller accessor after a larger one sees only its own range.
        assert!(compact(&[5], 4, &mut scratch).is_none());
        let (used, remapped) = compact(&[1, 0, 1], 2, &mut scratch).unwrap();
        assert_eq!(used, [1, 0]);
        assert_eq!(remapped, [0, 1, 0]);
    }

    /// Little-endian bytes of `f32`s then `u16`s, as one glTF buffer.
    fn buffer(floats: &[f32], shorts: &[u16]) -> Vec<u8> {
        let mut out: Vec<u8> = floats.iter().flat_map(|f| f.to_le_bytes()).collect();
        out.extend(shorts.iter().flat_map(|s| s.to_le_bytes()));
        out
    }

    /// Two primitives over one shared 4-vertex POSITION/NORMAL/UV buffer, as
    /// Source2Viewer writes them.
    fn shared_accessor_gltf() -> (gltf::Gltf, Vec<Vec<u8>>) {
        let positions = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0f32,
        ];
        let normals = [0.0, 0.0, 1.0f32].repeat(4);
        let uvs = [0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0f32];
        let indices = [0, 1, 2, 2, 3, 0u16];
        let floats = [positions.as_slice(), &normals, &uvs].concat();
        let data = buffer(&floats, &indices);
        let json = format!(
            r#"{{
              "asset": {{ "version": "2.0" }},
              "buffers": [{{ "byteLength": {len} }}],
              "bufferViews": [
                {{ "buffer": 0, "byteOffset": 0,  "byteLength": 48 }},
                {{ "buffer": 0, "byteOffset": 48, "byteLength": 48 }},
                {{ "buffer": 0, "byteOffset": 96, "byteLength": 32 }},
                {{ "buffer": 0, "byteOffset": 128, "byteLength": 12 }}
              ],
              "accessors": [
                {{ "bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3",
                   "min": [0, 0, 0], "max": [1, 1, 0] }},
                {{ "bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3" }},
                {{ "bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2" }},
                {{ "bufferView": 3, "byteOffset": 0, "componentType": 5123, "count": 3, "type": "SCALAR" }},
                {{ "bufferView": 3, "byteOffset": 6, "componentType": 5123, "count": 3, "type": "SCALAR" }}
              ],
              "meshes": [{{ "primitives": [
                {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 3 }},
                {{ "attributes": {{ "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 }}, "indices": 4 }}
              ] }}]
            }}"#,
            len = data.len()
        );
        let doc = gltf::Gltf::from_slice_without_validation(json.as_bytes()).unwrap();
        (doc, vec![data])
    }

    fn positions(mesh: &Mesh) -> Vec<[f32; 3]> {
        match mesh.attribute(Mesh::ATTRIBUTE_POSITION) {
            Some(VertexAttributeValues::Float32x3(v)) => v.clone(),
            other => panic!("unexpected positions {other:?}"),
        }
    }

    fn indices(mesh: &Mesh) -> Vec<usize> {
        mesh.indices().unwrap().iter().collect()
    }

    #[test]
    fn shared_accessor_is_split_per_primitive() {
        let (doc, buffers) = shared_accessor_gltf();
        let mut hook = CompactPrimitives::default();
        let gltf_mesh = doc.meshes().next().unwrap();
        let built: Vec<Mesh> = gltf_mesh
            .primitives()
            .map(|p| hook.build(&p, &buffers).unwrap())
            .collect();

        assert_eq!(
            positions(&built[0]),
            [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]]
        );
        assert_eq!(indices(&built[0]), [0, 1, 2]);
        assert_eq!(
            positions(&built[1]),
            [[1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]]
        );
        assert_eq!(indices(&built[1]), [0, 1, 2]);
        match built[1].attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(v)) => {
                assert_eq!(v, &[[1.0, 1.0], [0.0, 1.0], [0.0, 0.0]]);
            }
            other => panic!("unexpected UVs {other:?}"),
        }
        for mesh in &built {
            assert_eq!(mesh.count_vertices(), 3);
            assert!(mesh.attribute(Mesh::ATTRIBUTE_NORMAL).is_some());
            assert!(matches!(mesh.indices(), Some(Indices::U16(_))));
        }
        // The shared accessor is decoded once for both primitives.
        assert_eq!(hook.positions.len(), 1);
        assert_eq!(hook.normals.len(), 1);
        assert_eq!(hook.uvs.len(), 1);
    }
}
