//! Finds the materials of a map glb's meshes from their names.
//!
//! Source2Viewer-CLI exports maps geometry-only (research §3), so the glb has
//! no materials. Its mesh names say where each mesh came from, and the
//! materials are read back from CS2's VPKs. The naming is ValveResourceFormat's
//! ([`GltfModelExporter.cs`, `GltfModelExporter.Mesh.cs`, `GltfModelExporter.World.cs`](https://github.com/ValveResourceFormat/ValveResourceFormat/tree/6203e8aed537caa6cc3c9326eaf58d0163d45aac/ValveResourceFormat/IO/Gltf),
//! research §18.4):
//!
//! - Embedded mesh: `{model stem}.{mesh name}`; referenced mesh: `{vmesh
//!   stem}`. Only meshes in the model's lowest LOD level are exported.
//! - Then `.{skin}` when the entity or scene object uses a material group
//!   other than the default, then one `.{material stem}` (whole model) or
//!   `.{material stem}@{draw call}` per world-node material override.
//! - Aggregates (merged world geometry): `{model stem}_fragment{n}`, one
//!   primitive each, `n` counting every `m_aggregateMeshes` entry. Which draw
//!   call a fragment draws is in the world node (`m_nDrawCallIndex`,
//!   [`crate::world`]), read by [`Resolver::read_world`]. Without it (or when
//!   aggregates of the same model name disagree), a fragment's material is
//!   known only when the aggregate's drawn draw calls share one material
//!   ([`Resolved::Ambiguous`] otherwise).
//! - Primitives are the draw calls in order, minus tools materials.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use crate::Error;
use crate::material::Material;
use crate::model::{self, MeshKind, Model};
use crate::vpk::Vpk;
use crate::world::{self, Aggregate};

/// CS2's packages, searched in order (the map's own VPK, then `pak01`).
pub struct Library {
    vpks: Vec<Vpk>,
    /// `"stem.ext"` (lower case, `ext` without `_c`) → resource paths.
    stems: HashMap<String, Vec<String>>,
}

impl Library {
    pub fn open(paths: &[&Path]) -> Result<Self, Error> {
        let vpks = paths
            .iter()
            .map(|p| Vpk::open(p))
            .collect::<Result<Vec<_>, _>>()?;
        let mut stems: HashMap<String, Vec<String>> = HashMap::new();
        for vpk in &vpks {
            for name in vpk.names() {
                let Some(resource) = name.strip_suffix("_c") else {
                    continue;
                };
                if !(resource.ends_with(".vmdl")
                    || resource.ends_with(".vmesh")
                    || resource.ends_with(".vmat"))
                {
                    continue;
                }
                let file = resource.rsplit('/').next().unwrap_or(resource);
                let list = stems.entry(file.to_ascii_lowercase()).or_default();
                if !list.iter().any(|p| p == resource) {
                    list.push(resource.to_string());
                }
            }
        }
        Ok(Self { vpks, stems })
    }

    /// A compiled resource by its path without `_c` (`materials/x.vmat`).
    pub fn read(&self, resource: &str) -> Result<Option<Vec<u8>>, Error> {
        let name = format!("{}_c", resource.to_ascii_lowercase());
        for vpk in &self.vpks {
            if let Some(bytes) = vpk.read(&name)? {
                return Ok(Some(bytes));
            }
        }
        Ok(None)
    }

    /// Resource paths whose file is `stem.ext`.
    pub fn by_stem(&self, stem: &str, ext: &str) -> &[String] {
        self.stems
            .get(&format!("{stem}.{ext}").to_ascii_lowercase())
            .map_or(&[], Vec::as_slice)
    }
}

/// What a glb mesh's name resolved to.
#[derive(Debug, Clone, PartialEq)]
pub enum Resolved {
    /// The material (resource path) of each primitive, in order.
    Materials(Vec<String>),
    /// An aggregate fragment whose material is one of these.
    Ambiguous(Vec<String>),
    /// Not found, or the primitive count doesn't match.
    Unresolved(Miss),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Miss {
    /// No model or mesh by that name.
    NotFound,
    /// The name has parts that aren't a skin or a known material.
    BadSuffix(String),
    /// The draw calls drawn don't match the glb's primitive count.
    Count { glb: usize, drawn: usize },
    /// The model, mesh or a material couldn't be read.
    Read(String),
}

/// Resolves names against a [`Library`], caching what it reads.
pub struct Resolver<'a> {
    lib: &'a Library,
    models: HashMap<String, Option<Model>>,
    ref_meshes: HashMap<String, Option<Vec<String>>>,
    materials: HashMap<String, Option<Material>>,
    /// Aggregate model stem (lower case) → its aggregates in the world.
    fragments: HashMap<String, Vec<Aggregate>>,
    /// Model path (lower case) → the draw-call materials its fragments index.
    aggregate_calls: HashMap<String, Option<Vec<String>>>,
    /// Resource paths that failed to read, with the error.
    pub errors: Vec<(String, String)>,
}

impl<'a> Resolver<'a> {
    pub fn new(lib: &'a Library) -> Self {
        Self {
            lib,
            models: HashMap::new(),
            ref_meshes: HashMap::new(),
            materials: HashMap::new(),
            fragments: HashMap::new(),
            aggregate_calls: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// Reads which draw call each aggregate fragment draws from
    /// `maps/{map}/world.vwrld` and its world nodes. Returns the number of
    /// aggregates read; a map without a world file gives 0. A node that
    /// can't be read is recorded in [`Self::errors`] and skipped.
    pub fn read_world(&mut self, map: &str) -> Result<usize, Error> {
        let path = format!("maps/{map}/world.vwrld");
        let Some(file) = self.lib.read(&path)? else {
            return Ok(0);
        };
        let mut count = 0;
        for prefix in world::world_file_nodes(&file)? {
            let node = format!("{prefix}.vwnod");
            let Some(aggregates) = self.read_with(&node, world::node_file_aggregates) else {
                continue;
            };
            for a in aggregates {
                self.fragments
                    .entry(model_stem(&a.model))
                    .or_default()
                    .push(a);
                count += 1;
            }
        }
        Ok(count)
    }

    /// The material at `path`, read once.
    pub fn material(&mut self, path: &str) -> Option<&Material> {
        if !self.materials.contains_key(path) {
            let m = self.read_with(path, Material::parse);
            self.materials.insert(path.to_string(), m);
        }
        self.materials[path].as_ref()
    }

    fn is_tools(&mut self, path: &str) -> bool {
        self.material(path).is_some_and(Material::is_tools)
    }

    fn read_with<T>(&mut self, path: &str, parse: impl Fn(&[u8]) -> Result<T, Error>) -> Option<T> {
        match self.lib.read(path) {
            Ok(Some(bytes)) => match parse(&bytes) {
                Ok(v) => Some(v),
                Err(e) => {
                    self.errors.push((path.to_string(), e.to_string()));
                    None
                }
            },
            Ok(None) => None,
            Err(e) => {
                self.errors.push((path.to_string(), e.to_string()));
                None
            }
        }
    }

    fn model(&mut self, path: &str) -> Option<&Model> {
        if !self.models.contains_key(path) {
            let m = self.read_with(path, Model::parse);
            self.models.insert(path.to_string(), m);
        }
        self.models[path].as_ref()
    }

    fn ref_mesh(&mut self, path: &str) -> Option<Vec<String>> {
        if !self.ref_meshes.contains_key(path) {
            let m = self.read_with(path, model::mesh_file_materials);
            self.ref_meshes.insert(path.to_string(), m);
        }
        self.ref_meshes[path].clone()
    }

    /// A material by its file stem, as overrides name them. The first
    /// package's wins when the stem is in several folders.
    fn material_by_stem(&self, stem: &str) -> Option<String> {
        self.lib.by_stem(stem, "vmat").first().cloned()
    }

    /// Resolves the glb mesh `name`, which has `primitives` primitives.
    pub fn resolve(&mut self, name: &str, primitives: usize) -> Resolved {
        let parts: Vec<&str> = name.split('.').collect();
        let head = parts[0];
        if let Some((stem, n)) = split_fragment(head)
            && parts.len() == 1
            && let Some(r) = self.resolve_fragment(stem, n, primitives)
        {
            return r;
        }
        // Embedded mesh of a model.
        if parts.len() >= 2 {
            let models: Vec<String> = self.lib.by_stem(head, "vmdl").to_vec();
            for path in &models {
                let Some(model) = self.model(path) else {
                    continue;
                };
                let found = model.exported_meshes().find_map(|m| match &m.kind {
                    MeshKind::Embedded { name, draw_calls } if name == parts[1] => {
                        Some(draw_calls.clone())
                    }
                    _ => None,
                });
                if let Some(draw_calls) = found {
                    let model = model.clone();
                    return self.finish(Some(&model), draw_calls, &parts[2..], primitives);
                }
            }
        }
        // Referenced mesh.
        let meshes: Vec<String> = self.lib.by_stem(head, "vmesh").to_vec();
        for path in &meshes {
            if let Some(draw_calls) = self.ref_mesh(path) {
                // The model (for a skin) isn't in the name; overrides still are.
                return self.finish(None, draw_calls, &parts[1..], primitives);
            }
        }
        Resolved::Unresolved(Miss::NotFound)
    }

    /// The draw-call materials an aggregate model's fragments index (VRF:
    /// the single embedded mesh, else the single referenced mesh of the
    /// lowest LOD), read once.
    fn aggregate_draw_calls(&mut self, path: &str) -> Option<Vec<String>> {
        let key = path.to_ascii_lowercase();
        if let Some(calls) = self.aggregate_calls.get(&key) {
            return calls.clone();
        }
        let calls = self.read_aggregate_draw_calls(&key);
        self.aggregate_calls.insert(key, calls.clone());
        calls
    }

    fn read_aggregate_draw_calls(&mut self, path: &str) -> Option<Vec<String>> {
        let model = self.model(path)?;
        let level = model.lowest_lod();
        let embedded: Vec<_> = model
            .meshes
            .iter()
            .filter_map(|m| match &m.kind {
                MeshKind::Embedded { draw_calls, .. } => Some(draw_calls.clone()),
                _ => None,
            })
            .collect();
        match embedded.as_slice() {
            [one] => Some(one.clone()),
            [] => {
                let refs: Vec<String> = model
                    .meshes
                    .iter()
                    .filter(|m| model.is_mesh_in_lod(m.index, level))
                    .filter_map(|m| match &m.kind {
                        MeshKind::Reference(p) => Some(p.clone()),
                        _ => None,
                    })
                    .collect();
                let [one] = refs.as_slice() else { return None };
                self.ref_mesh(one)
            }
            _ => None,
        }
    }

    /// Fragment `n` of the aggregate model `stem`: its draw call from the
    /// world nodes when [`Self::read_world`] found it, else the one material
    /// all the model's drawn draw calls share.
    fn resolve_fragment(&mut self, stem: &str, n: u32, primitives: usize) -> Option<Resolved> {
        let count_miss = Resolved::Unresolved(Miss::Count {
            glb: primitives,
            drawn: 1,
        });
        if let Some(r) = self.fragment_from_world(stem, n) {
            return Some(if primitives == 1 { r } else { count_miss });
        }
        let models: Vec<String> = self.lib.by_stem(stem, "vmdl").to_vec();
        for path in &models {
            let Some(draw_calls) = self.aggregate_draw_calls(path) else {
                continue;
            };
            if primitives != 1 {
                return Some(count_miss);
            }
            let mut set = BTreeSet::new();
            for m in draw_calls {
                if !self.is_tools(&m) {
                    set.insert(m);
                }
            }
            return Some(one_or_ambiguous(set));
        }
        None
    }

    /// What the world nodes say fragment `n` of `stem` draws; `None` when
    /// they don't say (no aggregate of that name, an index missing or out of
    /// range, or no drawn material), so the caller falls back.
    fn fragment_from_world(&mut self, stem: &str, n: u32) -> Option<Resolved> {
        let aggregates = self.fragments.get(&stem.to_ascii_lowercase())?.clone();
        let entry = (n as usize).checked_sub(1)?;
        let mut set = BTreeSet::new();
        for a in &aggregates {
            // Every aggregate of this model exports a `_fragment{n}` with the
            // same glb name, so all of them count.
            let Some(Some(index)) = a.draw_calls.get(entry) else {
                continue;
            };
            let calls = self.aggregate_draw_calls(&a.model)?;
            let material = calls.get(*index)?;
            // A tools draw call isn't exported (VRF `IsDrawCallSkipped`).
            if !self.is_tools(material) {
                set.insert(material.clone());
            }
        }
        (!set.is_empty()).then(|| one_or_ambiguous(set))
    }

    /// Applies the skin and override suffixes, drops tools materials and
    /// checks the primitive count.
    fn finish(
        &mut self,
        model: Option<&Model>,
        mut draw_calls: Vec<String>,
        suffix: &[&str],
        primitives: usize,
    ) -> Resolved {
        let mut rest = suffix;
        if let (Some(model), Some(first)) = (model, rest.first())
            && let Some(table) = model.skin_table(first)
        {
            for m in &mut draw_calls {
                if let Some((_, to)) = table.iter().find(|(from, _)| from == m) {
                    *m = to.to_string();
                }
            }
            rest = &rest[1..];
        }
        // Overrides: whole-model wins; else the last for that draw call
        // (VRF's `MaterialOverride.Find`). Only this mesh's are in the name.
        let mut whole = None;
        let mut by_call: Vec<Option<String>> = vec![None; draw_calls.len()];
        for part in rest {
            let (stem, call) = match part.split_once('@') {
                Some((s, n)) => match n.parse::<usize>() {
                    Ok(n) => (s, Some(n)),
                    Err(_) => return Resolved::Unresolved(Miss::BadSuffix(part.to_string())),
                },
                None => (*part, None),
            };
            let Some(material) = self.material_by_stem(stem) else {
                return Resolved::Unresolved(Miss::BadSuffix(part.to_string()));
            };
            match call {
                None => whole = whole.or(Some(material)),
                Some(n) => {
                    if let Some(slot) = by_call.get_mut(n) {
                        *slot = Some(material);
                    }
                }
            }
        }
        for (i, m) in draw_calls.iter_mut().enumerate() {
            if let Some(w) = &whole {
                *m = w.clone();
            } else if let Some(o) = &by_call[i] {
                *m = o.clone();
            }
        }
        let mut drawn = Vec::with_capacity(draw_calls.len());
        for m in draw_calls {
            if !self.is_tools(&m) {
                drawn.push(m);
            }
        }
        if drawn.len() != primitives {
            return Resolved::Unresolved(Miss::Count {
                glb: primitives,
                drawn: drawn.len(),
            });
        }
        Resolved::Materials(drawn)
    }
}

fn one_or_ambiguous(set: BTreeSet<String>) -> Resolved {
    let set: Vec<String> = set.into_iter().collect();
    match set.len() {
        0 => Resolved::Unresolved(Miss::NotFound),
        1 => Resolved::Materials(set),
        _ => Resolved::Ambiguous(set),
    }
}

/// A model path's file stem, lower case, as VRF names its glb meshes
/// (`Path.GetFileNameWithoutExtension`).
fn model_stem(path: &str) -> String {
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.rsplit_once('.')
        .map_or(file, |(s, _)| s)
        .to_ascii_lowercase()
}

/// `"x_fragment12"` → `("x", 12)`.
pub fn split_fragment(name: &str) -> Option<(&str, u32)> {
    let (stem, n) = name.rsplit_once("_fragment")?;
    if stem.is_empty() || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((stem, n.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_names() {
        assert_eq!(
            split_fragment("agg_merge_x_3_fragment12"),
            Some(("agg_merge_x_3", 12))
        );
        assert_eq!(split_fragment("x_fragment"), None);
        assert_eq!(split_fragment("_fragment2"), None);
        assert_eq!(split_fragment("x_fragment2b"), None);
        assert_eq!(split_fragment("plain"), None);
    }

    #[test]
    fn model_stems() {
        assert_eq!(model_stem("maps/de_x/Agg_Merge_3.vmdl"), "agg_merge_3");
        assert_eq!(model_stem("maps\\x\\a.b.vmdl"), "a.b");
        assert_eq!(model_stem("plain"), "plain");
    }
}
