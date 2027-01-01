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
//!
//! A game update numbers a map's merged pieces afresh, so in a glb exported
//! before it a name can mean another piece. [`Resolver::resolve_older`] tells
//! the pieces that are still the same by their number of indices.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::rc::Rc;

use crate::Error;
use crate::material::Material;
use crate::model::{self, DrawCall, MeshKind, Model};
use crate::vpk::Vpk;
use crate::world::{self, Aggregate, SceneObject, Shade};

/// How far a glb node may stand from the object it was exported from, Source
/// units: the glb's metres are 32-bit floats.
const SAME_PLACE: f32 = 0.5;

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
        self.read_start(resource, usize::MAX)
    }

    /// At least its first `most` bytes, enough for a texture's header.
    pub fn read_start(&self, resource: &str, most: usize) -> Result<Option<Vec<u8>>, Error> {
        let name = format!("{}_c", resource.to_ascii_lowercase());
        for vpk in &self.vpks {
            if let Some(bytes) = vpk.read_start(&name, most)? {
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
    /// The draw call each primitive draws, in order.
    Draws(Vec<DrawCall>),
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

/// What a mesh of a glb from before a game update is
/// ([`Resolver::resolve_older`]).
#[derive(Debug, Clone, PartialEq)]
pub enum Older {
    /// What its name says, the draw call each primitive draws in order.
    Same(Vec<DrawCall>),
    /// Its name means another piece now, or none: the likeliest draw call of
    /// each primitive, its tint with the object's own in it. Where the light
    /// map lights it isn't known.
    Like(Vec<Option<DrawCall>>),
    /// A decal, and not known which.
    Decal,
}

/// Resolves names against a [`Library`], caching what it reads.
pub struct Resolver<'a> {
    lib: &'a Library,
    models: HashMap<String, Option<Model>>,
    ref_meshes: HashMap<String, Option<Vec<DrawCall>>>,
    materials: HashMap<String, Option<Material>>,
    /// Aggregate model stem (lower case) → its aggregates in the world.
    fragments: HashMap<String, Vec<Aggregate>>,
    /// Scene object model stem (lower case) → where the world places it.
    objects: HashMap<String, Vec<SceneObject>>,
    /// Model path (lower case) → the draw calls its fragments index.
    aggregate_calls: HashMap<String, Option<Vec<DrawCall>>>,
    /// [`Self::group`] and [`Self::twins`], by what they were asked for.
    groups: HashMap<String, Rc<Vec<DrawCall>>>,
    twins: HashMap<String, Rc<Vec<Vec<DrawCall>>>>,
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
            objects: HashMap::new(),
            aggregate_calls: HashMap::new(),
            groups: HashMap::new(),
            twins: HashMap::new(),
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
            let Some((aggregates, objects)) = self.read_with(&node, world::node_file) else {
                continue;
            };
            for a in aggregates {
                self.fragments
                    .entry(model_stem(&a.model))
                    .or_default()
                    .push(a);
                count += 1;
            }
            for o in objects {
                self.place(o);
            }
        }
        Ok(count)
    }

    /// Adds a model placed outside the world nodes (a prop entity), for
    /// [`Self::shade`].
    pub fn place(&mut self, object: SceneObject) {
        self.objects
            .entry(model_stem(&object.model))
            .or_default()
            .push(object);
    }

    /// The tint and light probes of the placed glb mesh `name` whose node
    /// stands at `origin` (Source units): an aggregate fragment's from its
    /// entry, else the scene object's of that model at that place. `None`
    /// when the world places nothing like it there.
    pub fn shade(&self, name: &str, origin: [f32; 3]) -> Option<Shade> {
        let head = name.split('.').next()?;
        if let Some((stem, n)) = split_fragment(head) {
            let entry = (n as usize).checked_sub(1)?;
            let mut found = self
                .fragments
                .get(&stem.to_ascii_lowercase())?
                .iter()
                .filter_map(|a| a.shades.get(entry));
            let first = found.next()?;
            // Two aggregates of one name can't be told apart.
            return found.all(|s| s == first).then_some(*first);
        }
        let far = |o: &SceneObject| {
            (0..3)
                .map(|i| (o.origin[i] - origin[i]).powi(2))
                .sum::<f32>()
        };
        self.objects
            .get(&head.to_ascii_lowercase())?
            .iter()
            .filter(|o| far(o) < SAME_PLACE * SAME_PLACE)
            .min_by(|a, b| far(a).total_cmp(&far(b)))
            .map(|o| o.shade)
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

    fn ref_mesh(&mut self, path: &str) -> Option<Vec<DrawCall>> {
        if !self.ref_meshes.contains_key(path) {
            let m = self.read_with(path, model::mesh_file_draw_calls);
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
        let mut found = self.resolve_name(name, primitives);
        if let Resolved::Draws(draws) = &mut found {
            for d in draws.iter_mut().filter(|d| !d.unlabelled.is_empty()) {
                let semantic = self.material(&d.material).and_then(|m| m.lightmap_semantic);
                d.find_lightmap(semantic);
            }
        }
        found
    }

    fn resolve_name(&mut self, name: &str, primitives: usize) -> Resolved {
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

    /// Resolves the mesh `name` of a glb made before CS2 last changed the map.
    /// `indices` counts each primitive's.
    pub fn resolve_older(&mut self, name: &str, indices: &[u32]) -> Older {
        let head = name.split('.').next().unwrap_or(name);
        let fragment = split_fragment(head);
        if let Resolved::Draws(draws) = self.resolve(name, indices.len())
            && (fragment.is_none() && without_numbers(head).is_none()
                || draws.iter().map(|d| d.indices).eq(indices.iter().copied()))
        {
            // Models keep their names, so those are what they say.
            return Older::Same(draws);
        }
        let like = |pieces: &[DrawCall], count: u32| {
            commonest(pieces.iter().filter(|p| p.indices == count))
        };
        if let (Some((stem, _)), [count]) = (fragment, indices) {
            let group = self.group(stem);
            return Older::Like(vec![
                like(&group, *count).or_else(|| commonest(group.iter())),
            ]);
        }
        if head.contains("_mesh_overlay") {
            return Older::Decal;
        }
        let twins = self.twins(name);
        let same = |t: &&Vec<DrawCall>| t.iter().map(|d| d.indices).eq(indices.iter().copied());
        if let Some(twin) = twins.iter().find(same) {
            return Older::Like(twin.iter().cloned().map(Some).collect());
        }
        let all = twins.concat();
        // Pieces that weren't merged are named after their material, so those
        // named alike are like a group.
        let any = if head.contains(UNMERGED) {
            commonest(&all)
        } else {
            None
        };
        Older::Like(
            indices
                .iter()
                .map(|n| like(&all, *n).or(any.clone()))
                .collect(),
        )
    }

    /// What each piece of world geometry draws that is named like `name` but
    /// for its numbers, which a game update shifts.
    fn twins(&mut self, name: &str) -> Rc<Vec<Vec<DrawCall>>> {
        let (head, mesh) = name.split_once('.').unwrap_or((name, ""));
        let Some(wanted) = without_numbers(head) else {
            return Rc::default();
        };
        let key = format!("{}.{mesh}", wanted.join(" "));
        if let Some(known) = self.twins.get(&key) {
            return known.clone();
        }
        let mut paths: Vec<String> = self
            .lib
            .stems
            .iter()
            .filter(|(file, _)| {
                let stem = file.strip_suffix(".vmdl").and_then(without_numbers);
                stem.is_some_and(|s| s == wanted)
            })
            .flat_map(|(_, paths)| paths.clone())
            .collect();
        paths.sort();
        let mut out = Vec::new();
        for path in paths {
            let found = self.model(&path).and_then(|model| {
                model.exported_meshes().find_map(|m| match &m.kind {
                    MeshKind::Embedded { name, draw_calls } if name == mesh => {
                        Some(draw_calls.clone())
                    }
                    _ => None,
                })
            });
            let mut calls = found.unwrap_or_default();
            calls.retain(|c| !self.is_tools(&c.material));
            out.push(calls);
        }
        let out = Rc::new(out);
        self.twins.insert(key, out.clone());
        out
    }

    /// Everything the aggregates of model `stem` draw, one draw call an entry,
    /// each with its object's tint in its own.
    fn group(&mut self, stem: &str) -> Rc<Vec<DrawCall>> {
        let stem = stem.to_ascii_lowercase();
        if let Some(known) = self.groups.get(&stem) {
            return known.clone();
        }
        let aggregates = self.fragments.get(&stem);
        let mut out = Vec::new();
        for a in aggregates.cloned().unwrap_or_default() {
            let calls = self.aggregate_draw_calls(&a.model).unwrap_or_default();
            for (index, shade) in a.draw_calls.iter().zip(&a.shades) {
                let Some(call) = index.and_then(|i| calls.get(i)) else {
                    continue;
                };
                if !self.is_tools(&call.material) {
                    out.push(DrawCall {
                        tint: std::array::from_fn(|i| call.tint[i] * shade.tint[i]),
                        indices: call.indices,
                        ..DrawCall::of(call.material.clone())
                    });
                }
            }
        }
        let out = Rc::new(out);
        self.groups.insert(stem, out.clone());
        out
    }

    /// The draw calls an aggregate model's fragments index (VRF:
    /// the single embedded mesh, else the single referenced mesh of the
    /// lowest LOD), read once.
    fn aggregate_draw_calls(&mut self, path: &str) -> Option<Vec<DrawCall>> {
        let key = path.to_ascii_lowercase();
        if let Some(calls) = self.aggregate_calls.get(&key) {
            return calls.clone();
        }
        let calls = self.read_aggregate_draw_calls(&key);
        self.aggregate_calls.insert(key, calls.clone());
        calls
    }

    fn read_aggregate_draw_calls(&mut self, path: &str) -> Option<Vec<DrawCall>> {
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
            let mut drawn = Vec::new();
            for c in draw_calls {
                if !self.is_tools(&c.material) {
                    // Which one it is isn't known, so neither is its lighting.
                    drawn.push(DrawCall::of(c.material));
                }
            }
            return Some(one_or_ambiguous(drawn));
        }
        None
    }

    /// What the world nodes say fragment `n` of `stem` draws; `None` when
    /// they don't say (no aggregate of that name, an index missing or out of
    /// range, or no drawn material), so the caller falls back.
    fn fragment_from_world(&mut self, stem: &str, n: u32) -> Option<Resolved> {
        let aggregates = self.fragments.get(&stem.to_ascii_lowercase())?.clone();
        let entry = (n as usize).checked_sub(1)?;
        let mut drawn = Vec::new();
        for a in &aggregates {
            // Every aggregate of this model exports a `_fragment{n}` with the
            // same glb name, so all of them count.
            let Some(Some(index)) = a.draw_calls.get(entry) else {
                continue;
            };
            let calls = self.aggregate_draw_calls(&a.model)?;
            let call = calls.get(*index)?;
            // A tools draw call isn't exported (VRF `IsDrawCallSkipped`).
            if !self.is_tools(&call.material) {
                drawn.push(call.clone());
            }
        }
        (!drawn.is_empty()).then(|| one_or_ambiguous(drawn))
    }

    /// Applies the skin and override suffixes, drops tools materials and
    /// checks the primitive count.
    fn finish(
        &mut self,
        model: Option<&Model>,
        mut draw_calls: Vec<DrawCall>,
        suffix: &[&str],
        primitives: usize,
    ) -> Resolved {
        let mut rest = suffix;
        if let (Some(model), Some(first)) = (model, rest.first())
            && let Some(table) = model.skin_table(first)
        {
            for c in &mut draw_calls {
                if let Some((_, to)) = table.iter().find(|(from, _)| *from == c.material) {
                    c.material = to.to_string();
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
        for (i, c) in draw_calls.iter_mut().enumerate() {
            if let Some(w) = &whole {
                c.material = w.clone();
            } else if let Some(o) = &by_call[i] {
                c.material = o.clone();
            }
        }
        let mut drawn = Vec::with_capacity(draw_calls.len());
        for c in draw_calls {
            if !self.is_tools(&c.material) {
                drawn.push(c);
            }
        }
        if drawn.len() != primitives {
            return Resolved::Unresolved(Miss::Count {
                glb: primitives,
                drawn: drawn.len(),
            });
        }
        Resolved::Draws(drawn)
    }
}

/// The one draw call `candidates` agree on (the first, when only the material
/// is the same), or the materials it could be.
fn one_or_ambiguous(mut candidates: Vec<DrawCall>) -> Resolved {
    let set: BTreeSet<String> = candidates.iter().map(|c| c.material.clone()).collect();
    match set.len() {
        0 => Resolved::Unresolved(Miss::NotFound),
        1 => {
            candidates.truncate(1);
            Resolved::Draws(candidates)
        }
        _ => Resolved::Ambiguous(set.into_iter().collect()),
    }
}

/// The material most triangles of `pieces` have, in the tint most of those
/// have.
fn commonest<'p>(pieces: impl IntoIterator<Item = &'p DrawCall>) -> Option<DrawCall> {
    let mut materials: BTreeMap<&str, (u64, BTreeMap<[u32; 3], u64>)> = BTreeMap::new();
    for p in pieces {
        let n = u64::from(p.indices.max(1));
        let (all, tints) = materials.entry(&p.material).or_default();
        *all += n;
        *tints.entry(p.tint.map(f32::to_bits)).or_default() += n;
    }
    let (material, (_, tints)) = materials.into_iter().max_by_key(|(_, (n, _))| *n)?;
    let (tint, _) = tints.into_iter().max_by_key(|(_, n)| *n)?;
    Some(DrawCall {
        tint: tint.map(f32::from_bits),
        ..DrawCall::of(material)
    })
}

/// In the names of world geometry that wasn't merged with its like, before its
/// number and the start of its material's name.
const UNMERGED: &str = "_nomerge";

/// The name of a piece of world geometry without the numbers of its cluster
/// and of an unmerged piece: `n0_lr0_c35_s_nomerge7_x` (node, detail level,
/// cluster) is `["n0_lr0", "s", "x"]`. `None` for any other name.
fn without_numbers(stem: &str) -> Option<[&str; 3]> {
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let numbered = |part: &str, letters| part.strip_prefix(letters).is_some_and(is_number);
    let (place, rest) = stem.split_once("_c")?;
    let (node, level) = place.split_once('_')?;
    let (cluster, rest) = rest.split_once('_')?;
    if !(numbered(node, "n") && numbered(level, "lr") && is_number(cluster)) {
        return None;
    }
    let unmerged = rest.split_once(UNMERGED).and_then(|(kind, rest)| {
        let (number, material) = rest.split_once('_')?;
        is_number(number).then_some([place, kind, material])
    });
    Some(unmerged.unwrap_or([place, rest, ""]))
}

/// A model path's file stem, lower case, as VRF names its glb meshes
/// (`Path.GetFileNameWithoutExtension`).
pub fn model_stem(path: &str) -> String {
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
    fn names_of_world_pieces() {
        assert_eq!(
            without_numbers("n0_lr0_c35_s_cb_mesh"),
            Some(["n0_lr0", "s_cb_mesh", ""])
        );
        assert_eq!(without_numbers("italy_barricade"), None);
        assert_eq!(without_numbers("n0_lr0_agg_merge_c1_x"), None);
        assert_eq!(
            without_numbers("n0_lr0_c0_s_cb_b_nomerge59_lamp_02_glass"),
            Some(["n0_lr0", "s_cb_b", "lamp_02_glass"])
        );
    }

    /// A map whose one group has these entries: material, indices, tint.
    /// Nothing is read: what the resolver asks for is put in.
    fn grouped<'a>(lib: &'a Library, entries: &[(&str, u32, f32)]) -> Resolver<'a> {
        let mut r = Resolver::new(lib);
        r.fragments.insert(
            "g".into(),
            vec![Aggregate {
                model: "maps/x/g.vmdl".into(),
                draw_calls: (0..entries.len()).map(Some).collect(),
                shades: entries
                    .iter()
                    .map(|e| Shade {
                        tint: [e.2; 3],
                        probe: 0,
                    })
                    .collect(),
            }],
        );
        let calls = entries
            .iter()
            .map(|e| DrawCall {
                indices: e.1,
                ..DrawCall::of(e.0)
            })
            .collect();
        r.aggregate_calls
            .insert("maps/x/g.vmdl".into(), Some(calls));
        r
    }

    #[test]
    fn an_older_glbs_pieces_are_known_by_their_size() {
        let lib = Library {
            vpks: Vec::new(),
            stems: HashMap::new(),
        };
        let mut r = grouped(
            &lib,
            &[
                ("wood", 300, 1.0),
                ("stone", 60, 0.5),
                ("stone", 90, 0.5),
                ("stone", 600, 0.25),
            ],
        );
        let mut look = |name: &str, n: &[u32]| r.resolve_older(name, n);
        let like = |material: &str, tint: f32| {
            Older::Like(vec![Some(DrawCall {
                tint: [tint; 3],
                ..DrawCall::of(material)
            })])
        };
        // The same piece keeps its name's draw call.
        assert!(matches!(look("g_fragment1", &[300]), Older::Same(d) if d[0].material == "wood"));
        // Another number: the piece of that size.
        assert_eq!(look("g_fragment1", &[60]), like("stone", 0.5));
        // No piece of that size, and one more than the group has now: what
        // most of the group's triangles have.
        assert_eq!(look("g_fragment1", &[999]), like("stone", 0.25));
        assert_eq!(look("g_fragment9", &[999]), like("stone", 0.25));
        // Outside groups: no decal, nothing.
        assert_eq!(
            look("n0_lr0_c5_s_mesh_overlay5.meshset_0", &[6]),
            Older::Decal
        );
        assert_eq!(
            look("n0_lr0_c5_s_mesh.meshset_0", &[6]),
            Older::Like(vec![None])
        );
    }

    #[test]
    fn a_world_piece_is_found_under_its_new_number() {
        let path = |c: u32| format!("maps/x/n0_lr0_c{c}_s_mesh.vmdl");
        let piece = |calls: &[(&str, u32)]| Model {
            meshes: vec![crate::model::ModelMesh {
                index: 0,
                kind: MeshKind::Embedded {
                    name: "m".into(),
                    draw_calls: calls
                        .iter()
                        .map(|c| DrawCall {
                            indices: c.1,
                            ..DrawCall::of(c.0)
                        })
                        .collect(),
                },
            }],
            ..Default::default()
        };
        let lib = Library {
            vpks: Vec::new(),
            stems: [
                path(4),
                path(5),
                "maps/x/n0_lr0_c0_s_nomerge3_lamp.vmdl".into(),
            ]
            .map(|p| (p.replace("maps/x/", ""), vec![p]))
            .into(),
        };
        let mut r = Resolver::new(&lib);
        r.models
            .insert(path(4), Some(piece(&[("a", 30), ("b", 60)])));
        r.models
            .insert(path(5), Some(piece(&[("c", 90), ("d", 6)])));
        r.models.insert(
            "maps/x/n0_lr0_c0_s_nomerge3_lamp.vmdl".into(),
            Some(piece(&[("glass", 90), ("iron", 6)])),
        );
        let mut found = |name: &str, indices: &[u32]| match r.resolve_older(name, indices) {
            Older::Like(d) => d.into_iter().map(|d| d.map(|d| d.material)).collect(),
            Older::Same(_) => vec![Some("same".to_owned())],
            Older::Decal => Vec::new(),
        };
        let named = |m: &str| Some(m.to_owned());
        // Not merged: its number shifts too, and its like has its material.
        let lamp = found("n0_lr0_c0_s_nomerge8_lamp.m", &[6, 7]);
        assert_eq!(lamp, [named("iron"), named("glass")]);
        let mut look = |indices: &[u32]| found("n0_lr0_c5_s_mesh.m", indices);
        assert_eq!(look(&[90, 6]), [named("same")]);
        assert_eq!(look(&[30, 60]), [named("a"), named("b")]);
        // One that changed too: each part by its own size.
        assert_eq!(look(&[60, 7, 90]), [named("b"), None, named("c")]);
    }

    #[test]
    fn model_stems() {
        assert_eq!(model_stem("maps/de_x/Agg_Merge_3.vmdl"), "agg_merge_3");
        assert_eq!(model_stem("maps\\x\\a.b.vmdl"), "a.b");
        assert_eq!(model_stem("plain"), "plain");
    }
}
