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
//! - `ModelData/ModelMeshGroups.cs`: `DATA.m_meshGroups` (names),
//!   `m_refMeshGroupMasks` (per mesh index, bit `g` set means the mesh is in
//!   group `g`; a mesh with no entry is in none) and
//!   `m_nDefaultMeshGroupMask` (the groups shown by default).
//!   `IsMeshInAnyGroup`: with one group or none, or no masks, every mesh
//!   shows. VRF's glTF export (`GltfModelExporter.cs`) writes every mesh of
//!   the lowest LOD whatever its group, so a weapon's glb holds both
//!   `body_legacy` and `body_hd` (research §19.10).
//! - `Mesh.cs`: a mesh's draw calls are `m_sceneObjects[].m_drawCalls[]` in
//!   that order; each names its material in `m_material`, or `m_pMaterial`,
//!   has its own `m_vTintColor`, and says how it is lit
//!   (`m_bHasBakedLightingFromLightMap`, `HasBakedLightingFromLightMap`).
//! - `CTRL.embedded_meshes[].m_vertexBuffers[].m_inputLayoutFields`: the
//!   vertex layouts a draw call's `m_vertexBuffers[].m_hBuffer` index. The
//!   lightmap UV is the field whose `m_szShaderSemantic` is `LightmapUV`, or,
//!   in maps compiled without labels (de_nuke), the one with the semantic
//!   index the material's input signature gives it (research §41.3).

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
    /// Embedded in the model, with its name and draw calls.
    Embedded {
        name: String,
        draw_calls: Vec<DrawCall>,
    },
    /// In its own file (`models/…/x.vmesh`).
    Reference(String),
}

/// One draw call of a mesh: what it draws with and how it is lit.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawCall {
    /// The material's resource path.
    pub material: String,
    /// `m_vTintColor`, sRGB 0-1.
    pub tint: [f32; 3],
    /// Lit by the map's lightmaps: which `TEXCOORD_n` of Source2Viewer's glb
    /// holds the lightmap UV. `None`: lit by light probes.
    pub lightmap_uv: Option<u32>,
    /// Lit by lightmaps, but the vertex layout doesn't say with which
    /// coordinate: the semantic index (`TEXCOORD3`) of each `TEXCOORD_n`. The
    /// material's input signature names the right one ([`Self::find_lightmap`]).
    pub unlabelled: Vec<i64>,
    /// `m_nIndexCount`: three for each triangle; 0 when not known.
    pub indices: u32,
}

impl DrawCall {
    /// A draw call of `material` with nothing else known.
    pub fn of(material: impl Into<String>) -> Self {
        Self {
            material: material.into(),
            tint: [1.0; 3],
            lightmap_uv: None,
            unlabelled: Vec::new(),
            indices: 0,
        }
    }

    /// Finds the lightmap UV by the semantic index the material reads it
    /// from, when the vertex layout left it open.
    pub fn find_lightmap(&mut self, semantic: Option<i64>) {
        let open = std::mem::take(&mut self.unlabelled);
        if self.lightmap_uv.is_none() {
            self.lightmap_uv = open
                .iter()
                .position(|i| Some(*i) == semantic)
                .map(|n| n as u32);
        }
    }
}

/// A rounded rod on a bone, one of those the game takes hits with. Players
/// are made of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Hitbox {
    pub bone: String,
    /// Its ends' middles, in the bone's space (units).
    pub ends: [[f32; 3]; 2],
    pub radius: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// Embedded meshes first, then references, as VRF lists them.
    pub meshes: Vec<ModelMesh>,
    pub lod_masks: Vec<i64>,
    /// `(name, materials)`; group 0 is the default skin.
    pub material_groups: Vec<(String, Vec<String>)>,
    /// `m_meshGroups`: the mesh groups' names.
    pub mesh_groups: Vec<String>,
    /// `m_refMeshGroupMasks`, per mesh index.
    pub mesh_group_masks: Vec<u64>,
    /// `m_nDefaultMeshGroupMask`.
    pub default_mesh_groups: u64,
    /// The first mesh's hitboxes, boxes left out.
    pub hitboxes: Vec<Hitbox>,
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
        let mut hitboxes = Vec::new();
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
                let mesh = kv3::parse(block)?;
                if hitboxes.is_empty() {
                    hitboxes = read_hitboxes(&mesh);
                }
                meshes.push(ModelMesh {
                    index,
                    kind: MeshKind::Embedded {
                        name: name.to_string(),
                        draw_calls: draw_calls(&mesh, &vertex_layouts(m)),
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
        let mesh_groups = data
            .items("m_meshGroups")
            .iter()
            .map(|g| g.as_str().unwrap_or_default().to_string())
            .collect();
        let mesh_group_masks = data
            .items("m_refMeshGroupMasks")
            .iter()
            .map(mask_of)
            .collect();
        let default_mesh_groups = data.get("m_nDefaultMeshGroupMask").map_or(0, mask_of);
        Ok(Self {
            meshes,
            lod_masks,
            material_groups,
            mesh_groups,
            mesh_group_masks,
            default_mesh_groups,
            hitboxes,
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

    /// Whether mesh `index` shows with the default mesh groups, as VRF's
    /// `IsMeshInAnyGroup(Defaults)`.
    pub fn is_mesh_in_default_groups(&self, index: usize) -> bool {
        if self.mesh_groups.len() <= 1 || self.mesh_group_masks.is_empty() {
            return true;
        }
        let groups = self.mesh_groups.len().min(64);
        let named = if groups == 64 {
            u64::MAX
        } else {
            (1u64 << groups) - 1
        };
        let mask = self.mesh_group_masks.get(index).copied().unwrap_or(0);
        mask & self.default_mesh_groups & named != 0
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

/// One vertex buffer's texture coordinates with two components, in order:
/// each one's semantic index, and whether it is labelled the lightmap UV. Source2Viewer numbers exactly these
/// `TEXCOORD_0`, `TEXCOORD_1`, … across a draw call's buffers and gives the
/// others names of their own
/// ([`GltfModelExporter.Mesh.cs` at 21.2](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/IO/Gltf/GltfModelExporter.Mesh.cs#L396-L426)).
type Layout = Vec<(i64, bool)>;

/// The vertex layouts of an entry of `CTRL.embedded_meshes`.
fn vertex_layouts(mesh: &Value) -> Vec<Layout> {
    mesh.items("m_vertexBuffers")
        .iter()
        .map(|b| {
            b.items("m_inputLayoutFields")
                .iter()
                .filter(|f| {
                    let text = |k: &str| f.get(k).and_then(Value::as_str).unwrap_or_default();
                    text("m_pSemanticName").eq_ignore_ascii_case("TEXCOORD")
                        && f.get("m_Format")
                            .and_then(Value::as_i64)
                            .is_some_and(has_two_components)
                })
                .map(|f| {
                    let index = f.get("m_nSemanticIndex").and_then(Value::as_i64);
                    let labelled =
                        f.get("m_szShaderSemantic").and_then(Value::as_str) == Some("LightmapUV");
                    (index.unwrap_or(0), labelled)
                })
                .collect()
        })
        .collect()
}

/// Whether a `DXGI_FORMAT` has two components: `R32G32` (15-18), `R16G16`
/// (33-38) and `R8G8` (48-52)
/// ([dxgiformat.h](https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format)).
fn has_two_components(dxgi: i64) -> bool {
    matches!(dxgi, 15..=18 | 33..=38 | 48..=52)
}

/// The rods of a mesh's first hitbox set
/// ([`Hitbox.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/b995fe6e71df4738b40a9b4e908f98195601400e/ValveResourceFormat/Resource/ResourceTypes/ModelData/Hitbox.cs):
/// shape 0 a box, 1 a ball about the first corner, 2 a capsule).
fn read_hitboxes(mesh: &Value) -> Vec<Hitbox> {
    let Some(set) = mesh.items("m_hitboxsets").first() else {
        return Vec::new();
    };
    // The sets are a list of keys and values, or are listed themselves.
    let boxes = set.get("value").unwrap_or(set).items("m_HitBoxes");
    let read = |b: &Value| {
        let shape = b.get("m_nShapeType").and_then(Value::as_i64)?;
        let corner = |k: &str| b.get(k).and_then(Value::as_array).map(rgb);
        let from = corner("m_vMinBounds")?;
        let to = match shape {
            1 => from,
            2 => corner("m_vMaxBounds")?,
            _ => return None,
        };
        let radius = b.get("m_flShapeRadius").and_then(Value::as_f64)? as f32;
        let bone = b.get("m_sBoneName").and_then(Value::as_str)?;
        let sound = from.iter().chain(&to).all(|c| c.is_finite());
        (sound && radius.is_finite() && radius > 0.0).then(|| Hitbox {
            bone: bone.to_string(),
            ends: [from, to],
            radius,
        })
    };
    boxes.iter().filter_map(read).collect()
}

/// A mesh's draw calls in order, from the mesh's KV3 (`DATA` of a
/// `.vmesh_c`, or an embedded mesh's data block). `layouts` are its vertex
/// buffers', where known.
fn draw_calls(mesh: &Value, layouts: &[Layout]) -> Vec<DrawCall> {
    mesh.items("m_sceneObjects")
        .iter()
        .flat_map(|o| o.items("m_drawCalls"))
        .map(|d| {
            let baked = d
                .get("m_bHasBakedLightingFromLightMap")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let coordinates: Vec<(i64, bool)> = d
                .items("m_vertexBuffers")
                .iter()
                .filter_map(|b| layouts.get(index_of(b.get("m_hBuffer")).ok()?))
                .flatten()
                .copied()
                .filter(|_| baked)
                .collect();
            let lightmap_uv = coordinates
                .iter()
                .position(|(_, labelled)| *labelled)
                .map(|n| n as u32);
            DrawCall {
                material: d
                    .get("m_material")
                    .or_else(|| d.get("m_pMaterial"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                tint: d
                    .get("m_vTintColor")
                    .and_then(Value::as_array)
                    .map_or([1.0; 3], rgb),
                lightmap_uv,
                unlabelled: if lightmap_uv.is_none() {
                    coordinates.iter().map(|(index, _)| *index).collect()
                } else {
                    Vec::new()
                },
                indices: d
                    .get("m_nIndexCount")
                    .and_then(Value::as_i64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0),
            }
        })
        .collect()
}

/// The first three numbers of a KV3 colour; a missing one is 1.
pub(crate) fn rgb(v: &[Value]) -> [f32; 3] {
    std::array::from_fn(|i| v.get(i).and_then(Value::as_f64).unwrap_or(1.0) as f32)
}

/// Reads a whole `.vmesh_c` file's draw calls. Their vertex layouts aren't
/// read, so none has a lightmap UV.
pub fn mesh_file_draw_calls(file: &[u8]) -> Result<Vec<DrawCall>, Error> {
    let res = Resource::parse(file)?;
    let data = res
        .block(b"DATA")
        .ok_or_else(|| Error::format("mesh has no DATA block"))?;
    Ok(draw_calls(&kv3::parse(data)?, &[]))
}

/// A 64-bit mask, stored signed or unsigned (all 64 bits kept).
fn mask_of(v: &Value) -> u64 {
    match *v {
        Value::UInt(u) => u,
        _ => v.as_i64().unwrap_or(0) as u64,
    }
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
    fn hitboxes_are_rods_on_bones() {
        let float = |v: f64| Value::Float(v);
        let object = |fields: &[(&str, Value)]| {
            let own = |(k, v): &(&str, Value)| (k.to_string(), v.clone());
            Value::Object(fields.iter().map(own).collect())
        };
        let corner = |v: [f64; 3]| Value::Array(v.map(float).to_vec());
        let hitbox = |bone: &str, shape: i64, radius: f64| {
            object(&[
                ("m_sBoneName", Value::String(bone.into())),
                ("m_vMinBounds", corner([1.0, 2.0, 3.0])),
                ("m_vMaxBounds", corner([4.0, 5.0, 6.0])),
                ("m_flShapeRadius", float(radius)),
                ("m_nShapeType", Value::Int(shape)),
            ])
        };
        let boxes = [
            hitbox("leg", 2, 4.0),
            hitbox("head", 1, 5.0),
            hitbox("crate", 0, 0.0),
            hitbox("odd", 2, f64::NAN),
        ];
        let set = object(&[("m_HitBoxes", Value::Array(boxes.to_vec()))]);
        let keyed = object(&[("key", Value::String("cstrike".into())), ("value", set)]);
        let mesh = object(&[("m_hitboxsets", Value::Array(vec![keyed]))]);
        let rod = |bone: &str, to, radius| Hitbox {
            bone: bone.into(),
            ends: [[1.0, 2.0, 3.0], to],
            radius,
        };
        let want = [
            rod("leg", [4.0, 5.0, 6.0], 4.0),
            rod("head", [1.0, 2.0, 3.0], 5.0),
        ];
        assert_eq!(read_hitboxes(&mesh), want);
        assert_eq!(read_hitboxes(&object(&[])), []);
    }

    #[test]
    fn default_mesh_groups() {
        // A weapon: body_legacy in group 1, body_hd in group 0, default
        // group 0 (CS2's AK-47 has these numbers).
        let m = Model {
            mesh_groups: vec!["body_hd".into(), "body_legacy".into(), "x".into()],
            mesh_group_masks: vec![2, 1],
            default_mesh_groups: 1,
            ..Default::default()
        };
        assert!(!m.is_mesh_in_default_groups(0));
        assert!(m.is_mesh_in_default_groups(1));
        // No entry: in no group.
        assert!(!m.is_mesh_in_default_groups(5));
        // A default bit past the named groups doesn't count.
        let past = Model {
            default_mesh_groups: 1 << 3 | 1,
            mesh_group_masks: vec![1 << 3, 1],
            ..m.clone()
        };
        assert!(!past.is_mesh_in_default_groups(0));
        // One group, or no masks: everything shows.
        let one = Model {
            mesh_groups: vec!["a".into()],
            mesh_group_masks: vec![0],
            ..Default::default()
        };
        assert!(one.is_mesh_in_default_groups(0));
        assert!(Model::default().is_mesh_in_default_groups(3));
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
        let materials: Vec<_> = draw_calls(&mesh, &[])
            .into_iter()
            .map(|d| d.material)
            .collect();
        assert_eq!(materials, ["a", "b", "c"]);
    }

    #[test]
    fn lightmap_uv_is_numbered_across_the_draw_calls_buffers() {
        let o = |m: Vec<(&str, Value)>| {
            Value::Object(m.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
        };
        let s = |v: &str| Value::String(v.into());
        let field = |name: &str, format: i64, shader: &str| {
            o(vec![
                ("m_pSemanticName", s(name)),
                ("m_Format", Value::Int(format)),
                ("m_szShaderSemantic", s(shader)),
            ])
        };
        let buffer = |fields| o(vec![("m_inputLayoutFields", Value::Array(fields))]);
        // As de_inferno's: positions apart, a four-component coordinate that
        // doesn't count, and a lower-case semantic that does.
        let layouts = vertex_layouts(&o(vec![(
            "m_vertexBuffers",
            Value::Array(vec![
                buffer(vec![
                    field("POSITION", 6, "PosXyz"),
                    field("TEXCOORD", 37, "LowPrecisionUv"),
                    field("TEXCOORD", 28, "BlendValues"),
                ]),
                buffer(vec![
                    field("TEXCOORD", 37, "LowPrecisionUv1"),
                    field("texcoord", 35, "LightmapUV"),
                ]),
            ]),
        )]));
        assert_eq!(layouts, [vec![(0, false)], vec![(0, false), (0, true)]]);
        let call = |buffers: &[i64], baked: bool| {
            o(vec![
                ("m_material", s("m")),
                ("m_bHasBakedLightingFromLightMap", Value::Bool(baked)),
                (
                    "m_vTintColor",
                    Value::Array(vec![Value::Float(0.5), Value::Float(0.25), Value::Int(1)]),
                ),
                (
                    "m_vertexBuffers",
                    Value::Array(
                        buffers
                            .iter()
                            .map(|b| o(vec![("m_hBuffer", Value::Int(*b))]))
                            .collect(),
                    ),
                ),
            ])
        };
        let mesh = o(vec![(
            "m_sceneObjects",
            Value::Array(vec![o(vec![(
                "m_drawCalls",
                Value::Array(vec![
                    call(&[0, 1], true),
                    call(&[1], true),
                    call(&[0], true),
                    call(&[0, 1], false),
                    call(&[9], true),
                ]),
            )])]),
        )]);
        let calls = draw_calls(&mesh, &layouts);
        let uvs: Vec<_> = calls.iter().map(|c| c.lightmap_uv).collect();
        assert_eq!(uvs, [Some(2), Some(1), None, None, None]);
        assert_eq!(calls[0].tint, [0.5, 0.25, 1.0]);
    }

    #[test]
    fn an_unlabelled_lightmap_uv_is_found_by_the_materials_semantic() {
        let open = || DrawCall {
            unlabelled: vec![0, 3],
            ..DrawCall::of("m")
        };
        let found = |mut d: DrawCall, semantic| {
            d.find_lightmap(semantic);
            assert!(d.unlabelled.is_empty());
            d.lightmap_uv
        };
        assert_eq!(found(open(), Some(3)), Some(1));
        assert_eq!(found(open(), Some(2)), None);
        assert_eq!(found(open(), None), None);
        let labelled = DrawCall {
            lightmap_uv: Some(2),
            ..DrawCall::of("m")
        };
        assert_eq!(found(labelled, Some(0)), Some(2));
    }
}
