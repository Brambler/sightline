//! Compiled models (`.vmdl_c`) and meshes (`.vmesh_c`): which meshes a model
//! has, their LOD masks, material groups (skins) and the material of every
//! draw call.
//!
//! Field names from ValveResourceFormat at
//! [`8e8d5d9`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/8e8d5d966d79da430c93f6f293162dfce01ef7a0),
//! research §18.3:
//!
//! - `Model.cs` `GetEmbeddedMeshes`: the `CTRL` block's `embedded_meshes`,
//!   each `{name, mesh_index, data_block, …}`, or `{m_Name, m_nMeshIndex,
//!   m_nDataBlock, …}` when there is no `vbib_block`. `data_block` is a block
//!   index whose KV3 is the mesh.
//! - `Model.cs` `GetReferenceMeshNamesAndLoD`: `DATA.m_refMeshes`, a mesh
//!   path per mesh index (empty where an embedded mesh fills the slot).
//! - `ModelLodInfo.cs`: `DATA.m_refLODGroupMasks`, bit `n` set means the mesh
//!   is in LOD level `n`; a mesh with no entry is in every level. The lowest
//!   level is the lowest set bit of all masks together (0 when none).
//! - `Model.cs` `GetMaterialGroups`: `DATA.m_materialGroups`, each
//!   `{m_name, m_materials[]}`.
//! - `Mesh.cs`: a mesh's draw calls are `m_sceneObjects[].m_drawCalls[]` in
//!   that order; each names its material in `m_material`, or `m_pMaterial`.

use crate::Error;
use crate::kv3::{self, Value};
use crate::resource::Resource;

/// One mesh of a model: embedded, or a reference to a `.vmesh_c`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelMesh {
    /// Index into the model's mesh tables (LOD masks).
    pub index: usize,
    pub kind: MeshKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum MeshKind {
    /// Embedded in the model, with its name and draw-call materials.
    Embedded {
        name: String,
        draw_calls: Vec<String>,
    },
    /// In its own file (`models/…/x.vmesh`).
    Reference(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// Embedded meshes first, then references, as VRF lists them.
    pub meshes: Vec<ModelMesh>,
    pub lod_masks: Vec<i64>,
    /// `(name, materials)`; group 0 is the default skin.
    pub material_groups: Vec<(String, Vec<String>)>,
}

impl Model {
    /// Reads a whole `.vmdl_c` file.
    pub fn parse(file: &[u8]) -> Result<Self, Error> {
        let res = Resource::parse(file)?;
        let data = kv3::parse(
            res.block(b"DATA")
                .ok_or_else(|| Error::format("model has no DATA block"))?,
        )?;
        let mut meshes = Vec::new();
        if let Some(ctrl) = res.block(b"CTRL") {
            let ctrl = kv3::parse(ctrl)?;
            for m in ctrl.items("embedded_meshes") {
                let (name, index, block) = if m.get("vbib_block").is_some() {
                    ("name", "mesh_index", "data_block")
                } else {
                    ("m_Name", "m_nMeshIndex", "m_nDataBlock")
                };
                let name = m.get(name).and_then(Value::as_str).unwrap_or_default();
                let index = index_of(m.get(index))?;
                let block = res
                    .block_at(index_of(m.get(block))?)
                    .ok_or_else(|| Error::format("embedded mesh block is missing"))?;
                meshes.push(ModelMesh {
                    index,
                    kind: MeshKind::Embedded {
                        name: name.to_string(),
                        draw_calls: draw_call_materials(&kv3::parse(block)?),
                    },
                });
            }
        }
        for (index, path) in data.items("m_refMeshes").iter().enumerate() {
            if let Some(path) = path.as_str().filter(|p| !p.is_empty()) {
                meshes.push(ModelMesh {
                    index,
                    kind: MeshKind::Reference(path.to_string()),
                });
            }
        }
        let lod_masks = data
            .items("m_refLODGroupMasks")
            .iter()
            .map(|m| m.as_i64().unwrap_or(0))
            .collect();
        let material_groups = data
            .items("m_materialGroups")
            .iter()
            .map(|g| {
                let name = g.get("m_name").and_then(Value::as_str).unwrap_or_default();
                let materials = g
                    .items("m_materials")
                    .iter()
                    .map(|m| m.as_str().unwrap_or_default().to_string())
                    .collect();
                (name.to_string(), materials)
            })
            .collect();
        Ok(Self {
            meshes,
            lod_masks,
            material_groups,
        })
    }

    /// The lowest LOD level that has meshes (VRF exports only this one).
    pub fn lowest_lod(&self) -> u32 {
        let combined = self.lod_masks.iter().fold(0i64, |a, m| a | m);
        if combined == 0 {
            0
        } else {
            combined.trailing_zeros()
        }
    }

    pub fn is_mesh_in_lod(&self, index: usize, level: u32) -> bool {
        self.lod_masks
            .get(index)
            .is_none_or(|m| level < 64 && m & (1 << level) != 0)
    }

    /// The meshes VRF exports: those in the lowest LOD level.
    pub fn exported_meshes(&self) -> impl Iterator<Item = &ModelMesh> {
        let level = self.lowest_lod();
        self.meshes
            .iter()
            .filter(move |m| self.is_mesh_in_lod(m.index, level))
    }

    /// Default material → the skin's, for skin (material group) `name`.
    /// `None` when there's no such group, or it is the default (group 0),
    /// as in VRF's `GetSkinMaterialTable`.
    pub fn skin_table(&self, name: &str) -> Option<Vec<(&str, &str)>> {
        let at = self.material_groups.iter().position(|(n, _)| n == name)?;
        if at == 0 {
            return None;
        }
        let default = &self.material_groups[0].1;
        Some(
            default
                .iter()
                .zip(&self.material_groups[at].1)
                .map(|(a, b)| (a.as_str(), b.as_str()))
                .collect(),
        )
    }
}

/// The materials of a mesh's draw calls in order, from the mesh's KV3
/// (`DATA` of a `.vmesh_c`, or an embedded mesh's data block).
pub fn draw_call_materials(mesh: &Value) -> Vec<String> {
    mesh.items("m_sceneObjects")
        .iter()
        .flat_map(|o| o.items("m_drawCalls"))
        .map(|d| {
            d.get("m_material")
                .or_else(|| d.get("m_pMaterial"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

/// Reads a whole `.vmesh_c` file's draw-call materials.
pub fn mesh_file_materials(file: &[u8]) -> Result<Vec<String>, Error> {
    let res = Resource::parse(file)?;
    let data = res
        .block(b"DATA")
        .ok_or_else(|| Error::format("mesh has no DATA block"))?;
    Ok(draw_call_materials(&kv3::parse(data)?))
}

fn index_of(v: Option<&Value>) -> Result<usize, Error> {
    v.and_then(Value::as_i64)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| Error::format("bad index in model"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lowest_lod_and_membership() {
        let m = Model {
            lod_masks: vec![0b110, 0b100],
            ..Default::default()
        };
        assert_eq!(m.lowest_lod(), 1);
        assert!(m.is_mesh_in_lod(0, 1));
        assert!(!m.is_mesh_in_lod(1, 1));
        // No mask entry: in every level.
        assert!(m.is_mesh_in_lod(5, 0));
        assert_eq!(Model::default().lowest_lod(), 0);
    }

    #[test]
    fn skin_table_maps_default_group() {
        let g = |n: &str, ms: &[&str]| (n.to_string(), ms.iter().map(|s| s.to_string()).collect());
        let m = Model {
            material_groups: vec![g("default", &["a", "b"]), g("red", &["a_red", "b_red"])],
            ..Default::default()
        };
        assert_eq!(
            m.skin_table("red"),
            Some(vec![("a", "a_red"), ("b", "b_red")])
        );
        assert_eq!(m.skin_table("default"), None);
        assert_eq!(m.skin_table("blue"), None);
    }

    #[test]
    fn draw_calls_in_order() {
        let s = |v: &str| Value::String(v.into());
        let dc = |k: &str, v: &str| Value::Object(vec![(k.into(), s(v))]);
        let mesh = Value::Object(vec![(
            "m_sceneObjects".into(),
            Value::Array(vec![
                Value::Object(vec![(
                    "m_drawCalls".into(),
                    Value::Array(vec![dc("m_material", "a"), dc("m_pMaterial", "b")]),
                )]),
                Value::Object(vec![(
                    "m_drawCalls".into(),
                    Value::Array(vec![dc("m_material", "c")]),
                )]),
            ]),
        )]);
        assert_eq!(draw_call_materials(&mesh), ["a", "b", "c"]);
    }
}
