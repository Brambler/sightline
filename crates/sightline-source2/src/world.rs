//! A map's world (`.vwrld`) and world nodes (`.vwnod`): which draw call each
//! aggregate fragment draws (research §18.8).
//!
//! Aggregates are merged world geometry: one model whose mesh holds many
//! pieces, placed by the world node's `m_aggregateSceneObjects`. Source2Viewer
//! exports each entry of an aggregate's `m_aggregateMeshes` as the glb mesh
//! `{model stem}_fragment{n}`, `n` counting from 1, drawing
//! `drawCalls[m_aggregateMeshes[n - 1].m_nDrawCallIndex]`, where `drawCalls`
//! is every `m_sceneObjects[].m_drawCalls[]` of the model's mesh in order
//! ([`GltfModelExporter.Mesh.cs` `AggregateCreateFragments`, L569-690](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.Mesh.cs#L569-L690)).
//!
//! The world lists its nodes in `m_worldNodes[].m_worldNodePrefix`
//! ([`World.cs` L45-48](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/Resource/ResourceTypes/World.cs#L45-L48));
//! each node is `{prefix}.vwnod`
//! ([`GltfModelExporter.World.cs` L35-50, L290-310](https://github.com/ValveResourceFormat/ValveResourceFormat/blob/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf/GltfModelExporter.World.cs#L35-L50)).
//! CS2 compresses world nodes' KV3 with zstd ([`crate::zstd`]).

//!
//! Every placed object also has a tint of its own and the light probe volume
//! that lights it when it has no lightmap (research §41.4): `m_vTintColor`
//! (0-1 on scene objects, 0-255 on aggregate meshes, sRGB) and
//! `m_nLightProbeVolumePrecomputedHandshake` (0 for none).

use crate::Error;
use crate::kv3::{self, Value};
use crate::model;
use crate::resource::Resource;

/// One `m_aggregateSceneObjects` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// `m_renderableModel`: the model's resource path (`.vmdl`, no `_c`).
    pub model: String,
    /// `m_aggregateMeshes[].m_nDrawCallIndex`, in order (fragment `n` is
    /// entry `n - 1`). `None` where the entry has no valid index.
    pub draw_calls: Vec<Option<usize>>,
    /// Each entry's tint and light probe volume, in the same order.
    pub shades: Vec<Shade>,
}

/// What is particular to one placed object: its tint and its light probes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shade {
    /// sRGB, 0-1.
    pub tint: [f32; 3],
    /// The light probe volume's handshake
    /// ([`crate::environment::ProbeVolume::handshake`]); 0 for none.
    pub probe: i64,
}

impl Default for Shade {
    fn default() -> Self {
        Self {
            tint: [1.0; 3],
            probe: 0,
        }
    }
}

/// One `m_sceneObjects` entry: a model placed in the world.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneObject {
    /// `m_renderableModel`; empty for a mesh of its own (`m_renderable`).
    pub model: String,
    /// Where it stands, Source units.
    pub origin: [f32; 3],
    pub shade: Shade,
}

/// `m_nLightProbeVolumePrecomputedHandshake`.
fn probe_of(v: &Value) -> i64 {
    v.get("m_nLightProbeVolumePrecomputedHandshake")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

/// The scene objects of a world node's DATA, in order.
pub fn scene_objects(node: &Value) -> Vec<SceneObject> {
    node.items("m_sceneObjects")
        .iter()
        .map(|o| {
            // Three rows of four; the last column is the translation. Stored
            // as rows, or as one run of twelve numbers.
            let rows = o.items("m_vTransform");
            let at = |row: usize| {
                let v = match rows.get(row).and_then(Value::as_array) {
                    Some(r) => r.get(3),
                    None => rows.get(row * 4 + 3),
                };
                v.and_then(Value::as_f64).unwrap_or(0.0) as f32
            };
            SceneObject {
                model: o
                    .get("m_renderableModel")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                origin: std::array::from_fn(at),
                shade: Shade {
                    tint: o
                        .get("m_vTintColor")
                        .and_then(Value::as_array)
                        .map_or([1.0; 3], model::rgb),
                    probe: probe_of(o),
                },
            }
        })
        .collect()
}

/// The node prefixes of a world's DATA.
pub fn node_prefixes(world: &Value) -> Vec<String> {
    world
        .items("m_worldNodes")
        .iter()
        .filter_map(|n| n.get("m_worldNodePrefix")?.as_str())
        .map(str::to_string)
        .collect()
}

/// The aggregates of a world node's DATA.
///
/// An aggregate whose first entry has no `m_nDrawCallIndex` maps draw calls
/// to fragments the other way round (Aperture Desk Job); VRF exports it as a
/// plain model instead, so it is left out.
pub fn aggregates(node: &Value) -> Vec<Aggregate> {
    node.items("m_aggregateSceneObjects")
        .iter()
        .filter_map(|a| {
            let model = a.get("m_renderableModel")?.as_str()?.to_string();
            let meshes = a.items("m_aggregateMeshes");
            if meshes
                .first()
                .is_some_and(|m| m.get("m_nDrawCallIndex").is_none())
            {
                return None;
            }
            let draw_calls = meshes
                .iter()
                .map(|m| {
                    m.get("m_nDrawCallIndex")
                        .and_then(Value::as_i64)
                        .and_then(|i| usize::try_from(i).ok())
                })
                .collect();
            let shades = meshes
                .iter()
                .map(|m| Shade {
                    tint: m
                        .get("m_vTintColor")
                        .and_then(Value::as_array)
                        .map_or([1.0; 3], |c| model::rgb(c).map(|c| c / 255.0)),
                    probe: probe_of(m),
                })
                .collect();
            Some(Aggregate {
                model,
                draw_calls,
                shades,
            })
        })
        .collect()
}

pub(crate) fn data(file: &[u8], what: &str) -> Result<Value, Error> {
    let res = Resource::parse(file)?;
    let block = res
        .block(b"DATA")
        .ok_or_else(|| Error::format(format!("{what} has no DATA block")))?;
    kv3::parse(block)
}

/// Reads a whole `.vwrld_c` file's node prefixes.
pub fn world_file_nodes(file: &[u8]) -> Result<Vec<String>, Error> {
    Ok(node_prefixes(&data(file, "world")?))
}

/// Reads a whole `.vwnod_c` file's aggregates and scene objects.
pub fn node_file(file: &[u8]) -> Result<(Vec<Aggregate>, Vec<SceneObject>), Error> {
    let node = data(file, "world node")?;
    Ok((aggregates(&node), scene_objects(&node)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(members: Vec<(&str, Value)>) -> Value {
        Value::Object(members.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    fn s(v: &str) -> Value {
        Value::String(v.into())
    }

    #[test]
    fn reads_node_prefixes() {
        let world = obj(vec![(
            "m_worldNodes",
            Value::Array(vec![
                obj(vec![("m_worldNodePrefix", s("maps/x/worldnodes/n0"))]),
                obj(vec![("m_other", Value::Int(1))]),
                obj(vec![("m_worldNodePrefix", s("maps/x/worldnodes/n1"))]),
            ]),
        )]);
        assert_eq!(
            node_prefixes(&world),
            ["maps/x/worldnodes/n0", "maps/x/worldnodes/n1"]
        );
        assert!(node_prefixes(&Value::Null).is_empty());
    }

    #[test]
    fn reads_aggregates() {
        let mesh = |i: Value| {
            obj(vec![
                ("m_nDrawCallIndex", i),
                ("m_nLODGroupMask", Value::Int(1)),
            ])
        };
        let node = obj(vec![(
            "m_aggregateSceneObjects",
            Value::Array(vec![
                obj(vec![
                    ("m_renderableModel", s("maps/x/agg.vmdl")),
                    (
                        "m_aggregateMeshes",
                        Value::Array(vec![
                            mesh(Value::Int(2)),
                            mesh(Value::UInt(0)),
                            mesh(Value::Int(-1)),
                            obj(vec![]),
                        ]),
                    ),
                ]),
                // Desk Job layout: left out.
                obj(vec![
                    ("m_renderableModel", s("maps/x/desk.vmdl")),
                    ("m_aggregateMeshes", Value::Array(vec![obj(vec![])])),
                ]),
                // No model: left out.
                obj(vec![("m_aggregateMeshes", Value::Array(vec![]))]),
                obj(vec![("m_renderableModel", s("maps/x/empty.vmdl"))]),
            ]),
        )]);
        assert_eq!(
            aggregates(&node),
            [
                Aggregate {
                    model: "maps/x/agg.vmdl".into(),
                    draw_calls: vec![Some(2), Some(0), None, None],
                    shades: vec![Shade::default(); 4],
                },
                Aggregate {
                    model: "maps/x/empty.vmdl".into(),
                    draw_calls: vec![],
                    shades: vec![],
                },
            ]
        );
    }

    #[test]
    fn reads_tints_and_probe_volumes() {
        let nums = |v: &[f64]| Value::Array(v.iter().map(|f| Value::Float(*f)).collect());
        let node = obj(vec![
            (
                "m_sceneObjects",
                Value::Array(vec![
                    obj(vec![
                        ("m_renderableModel", s("models/a.vmdl")),
                        ("m_vTintColor", nums(&[0.5, 1.0, 0.25, 1.0])),
                        ("m_nLightProbeVolumePrecomputedHandshake", Value::Int(77)),
                        (
                            "m_vTransform",
                            Value::Array(vec![
                                nums(&[1.0, 0.0, 0.0, 10.0]),
                                nums(&[0.0, 1.0, 0.0, 20.0]),
                                nums(&[0.0, 0.0, 1.0, 30.0]),
                            ]),
                        ),
                    ]),
                    obj(vec![]),
                ]),
            ),
            (
                "m_aggregateSceneObjects",
                Value::Array(vec![obj(vec![
                    ("m_renderableModel", s("maps/x/agg.vmdl")),
                    (
                        "m_aggregateMeshes",
                        Value::Array(vec![obj(vec![
                            ("m_nDrawCallIndex", Value::Int(0)),
                            ("m_vTintColor", nums(&[255.0, 51.0, 0.0])),
                            ("m_nLightProbeVolumePrecomputedHandshake", Value::Int(5)),
                        ])]),
                    ),
                ])]),
            ),
        ]);
        let objects = scene_objects(&node);
        assert_eq!(objects[0].origin, [10.0, 20.0, 30.0]);
        assert_eq!(
            objects[0].shade,
            Shade {
                tint: [0.5, 1.0, 0.25],
                probe: 77
            }
        );
        assert_eq!(objects[1].shade, Shade::default());
        assert_eq!(
            aggregates(&node)[0].shades,
            [Shade {
                tint: [1.0, 0.2, 0.0],
                probe: 5
            }]
        );
    }
}
