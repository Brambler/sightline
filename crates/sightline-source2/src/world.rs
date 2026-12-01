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

use crate::Error;
use crate::kv3::{self, Value};
use crate::resource::Resource;

/// One `m_aggregateSceneObjects` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Aggregate {
    /// `m_renderableModel`: the model's resource path (`.vmdl`, no `_c`).
    pub model: String,
    /// `m_aggregateMeshes[].m_nDrawCallIndex`, in order (fragment `n` is
    /// entry `n - 1`). `None` where the entry has no valid index.
    pub draw_calls: Vec<Option<usize>>,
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
            Some(Aggregate { model, draw_calls })
        })
        .collect()
}

fn data(file: &[u8], what: &str) -> Result<Value, Error> {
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

/// Reads a whole `.vwnod_c` file's aggregates.
pub fn node_file_aggregates(file: &[u8]) -> Result<Vec<Aggregate>, Error> {
    Ok(aggregates(&data(file, "world node")?))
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
                },
                Aggregate {
                    model: "maps/x/empty.vmdl".into(),
                    draw_calls: vec![],
                },
            ]
        );
    }
}
