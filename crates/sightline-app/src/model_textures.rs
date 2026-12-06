//! Colour textures on player models, read from CS2's `pak01_dir.vpk` the way
//! `map_textures` reads the map's (research §19.9).
//!
//! The models folder's glbs are exported without materials. Their mesh
//! names are `<model stem>.<vmdl mesh name>` (`ctm_sas.thirdperson_body`),
//! and each mesh's primitives come in the order of that vmdl mesh's draw
//! calls, so `mesh_names::Resolver` finds each primitive's material from
//! the name alone. A background thread reads every material and its colour
//! texture (the same 1024 px cap) once; the main thread uploads them and
//! keeps one `StandardMaterial` per (mesh name, primitive).
//!
//! Keys are mesh names, not files: the name carries the model's stem, so it
//! is unique across models, and the same material serves every player who
//! wears that agent. Textures are read again only when the set of model
//! files changes, so they survive opening another demo with the same agents.
//!
//! Behind View > Map textures (`SceneView::textures`), like the map's. A
//! primitive without a texture, and every primitive while textures are off,
//! keeps its team colour ([`TeamPaint`]).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{Context as _, Result};
use bevy::asset::{Assets, Handle};
use bevy::gltf::{GltfMeshName, gltf};
use bevy::image::{CompressedImageFormatSupport, CompressedImageFormats, Image};
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::{
    App, Component, DetectChanges, IntoScheduleConfigs, Plugin, Query, Reflect, ReflectComponent,
    Res, ResMut, Resource, Update, info, warn,
};
use sightline_source2::mesh_names::{Library, Resolved, Resolver};

use crate::map_textures::{MaterialSet, gltf_json};
use crate::player_models::{AgentModels, ModelsState, PlayerModels};
use crate::scene::SceneView;

pub struct ModelTexturesPlugin;

impl Plugin for ModelTexturesPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ModelPrimitive>()
            .init_resource::<ModelTextures>()
            .add_systems(
                Update,
                (start_reading, finish_reading, apply_textures).chain(),
            );
    }
}

/// A primitive of a `models://` glb: its index in its glTF mesh. Inserted by
/// `map_mesh` on the entity bevy_gltf spawns; scene spawning copies it by
/// reflection, so it is registered as a reflected component. The mesh is
/// the entity's `GltfMeshName`.
#[derive(Component, Reflect, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[reflect(Component)]
pub struct ModelPrimitive {
    pub primitive: u32,
}

/// The team-colour material of a drawn model mesh, put back when textures
/// are off or it has none.
#[derive(Component, Clone)]
pub struct TeamPaint(pub Handle<StandardMaterial>);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ModelTextureState {
    /// Nothing asked for yet (no models, or textures off).
    #[default]
    Idle,
    Reading,
    /// `textured` of `primitives` drawn primitives got a texture.
    Ready {
        textured: usize,
        primitives: usize,
    },
    Failed(String),
}

/// The models' textured materials, by mesh name and primitive.
#[derive(Resource, Default)]
pub struct ModelTextures {
    pub state: ModelTextureState,
    /// The model files (asset paths) the state is for.
    for_files: BTreeSet<String>,
    job: Option<JoinHandle<Result<Read_>>>,
    started: Option<Instant>,
    by_part: HashMap<(String, u32), Handle<StandardMaterial>>,
    /// Model files read of those to read, for the loading panel.
    pub progress: Arc<crate::loading::Counter>,
}

impl ModelTextures {
    pub fn is_reading(&self) -> bool {
        self.state == ModelTextureState::Reading
    }

    /// The textured material of primitive `primitive` of glTF mesh `mesh`.
    pub fn material(&self, mesh: &str, primitive: u32) -> Option<&Handle<StandardMaterial>> {
        self.by_part.get(&(mesh.to_string(), primitive))
    }
}

/// What the background thread hands back.
struct Read_ {
    set: MaterialSet,
    /// (mesh name, primitive) → material index in `set`.
    parts: Vec<((String, u32), usize)>,
    /// Drawn primitives looked at.
    primitives: usize,
}

fn start_reading(
    view: Res<SceneView>,
    models: Res<PlayerModels>,
    support: Option<Res<CompressedImageFormatSupport>>,
    mut tex: ResMut<ModelTextures>,
) {
    if !view.textures || tex.job.is_some() {
        return;
    }
    let ModelsState::Ready(agents) = &models.state else {
        return;
    };
    let files = agents.files();
    if files.is_empty() || files == tex.for_files {
        return;
    }
    let tex = &mut *tex;
    tex.for_files = files.clone();
    let glbs: Vec<PathBuf> = files.iter().filter_map(|f| agents.file_of(f)).collect();
    let pak = agents.pak.clone();
    let drawn = Arc::clone(agents);
    let formats = support.map_or(CompressedImageFormats::NONE, |s| s.0);
    tex.progress = Arc::new(crate::loading::Counter::default());
    let progress = Arc::clone(&tex.progress);
    let job = std::thread::Builder::new()
        .name("sightline-model-textures".into())
        .spawn(move || read_textures(&glbs, &pak, &drawn, formats, &progress));
    match job {
        Ok(job) => {
            tex.job = Some(job);
            tex.started = Some(Instant::now());
            tex.state = ModelTextureState::Reading;
        }
        Err(e) => {
            tex.state = ModelTextureState::Failed(format!("could not start a thread: {e}"));
        }
    }
}

fn finish_reading(
    mut tex: ResMut<ModelTextures>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    if !tex.job.as_ref().is_some_and(JoinHandle::is_finished) {
        return;
    }
    let tex = &mut *tex;
    let read = match tex.job.take().expect("checked above").join() {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            warn!("model textures: {e:#}");
            tex.state = ModelTextureState::Failed(format!("{e:#}"));
            return;
        }
        Err(_) => {
            tex.state = ModelTextureState::Failed("the texture reader crashed".into());
            return;
        }
    };
    let (materials_n, textures_n, skipped, bytes) = (
        read.set.materials(),
        read.set.textures(),
        read.set.skipped(),
        read.set.bytes(),
    );
    let handles = read.set.upload(&mut images, &mut materials);
    tex.by_part = read
        .parts
        .into_iter()
        .map(|(key, m)| (key, handles[m].clone()))
        .collect();
    info!(
        "model textures: {}/{} primitives, {} materials, {} textures ({:.1} MiB), {} skipped, {:.1} s",
        tex.by_part.len(),
        read.primitives,
        materials_n,
        textures_n,
        bytes as f64 / 1048576.0,
        skipped,
        tex.started.map_or(0.0, |s| s.elapsed().as_secs_f64()),
    );
    tex.state = ModelTextureState::Ready {
        textured: tex.by_part.len(),
        primitives: read.primitives,
    };
}

/// The material a drawn model primitive should wear now.
pub fn chosen<'a>(
    textures_on: bool,
    tex: &'a ModelTextures,
    mesh: &str,
    primitive: Option<u32>,
    paint: &'a Handle<StandardMaterial>,
) -> &'a Handle<StandardMaterial> {
    textures_on
        .then(|| primitive.and_then(|p| tex.material(mesh, p)))
        .flatten()
        .unwrap_or(paint)
}

/// Puts each drawn primitive's texture on, or its team colour back, when
/// the switch or the textures change. Newly spawned models get theirs in
/// `player_models::rig_model`.
fn apply_textures(
    view: Res<SceneView>,
    tex: Res<ModelTextures>,
    mut prims: Query<(
        &GltfMeshName,
        &ModelPrimitive,
        &TeamPaint,
        &mut MeshMaterial3d<StandardMaterial>,
    )>,
) {
    if !view.is_changed() && !tex.is_changed() {
        return;
    }
    for (name, p, paint, mut mat) in &mut prims {
        let want = chosen(view.textures, &tex, &name.0, Some(p.primitive), &paint.0);
        if mat.0 != *want {
            mat.0 = want.clone();
        }
    }
}

/// The background half: each glb's drawn meshes → materials → texture mips.
fn read_textures(
    glbs: &[PathBuf],
    pak: &Path,
    agents: &AgentModels,
    formats: CompressedImageFormats,
    progress: &crate::loading::Counter,
) -> Result<Read_> {
    let lib = Library::open(&[pak]).context("opening CS2's pak01_dir.vpk")?;
    let mut r = Resolver::new(&lib);
    let mut out = Read_ {
        set: MaterialSet::default(),
        parts: Vec::new(),
        primitives: 0,
    };
    progress.set_total(glbs.len());
    for glb in glbs {
        progress.tick();
        let json = match gltf_json(glb) {
            Ok(j) => j,
            Err(e) => {
                warn!("model textures: {e:#}");
                continue;
            }
        };
        let doc = match gltf::Gltf::from_slice_without_validation(&json) {
            Ok(d) => d,
            Err(e) => {
                warn!("model textures: reading {}: {e}", glb.display());
                continue;
            }
        };
        for mesh in doc.meshes() {
            let Some(name) = mesh.name().filter(|n| agents.draws(n)) else {
                continue;
            };
            let count = mesh.primitives().len();
            out.primitives += count;
            match r.resolve(name, count) {
                Resolved::Materials(paths) => {
                    for (i, path) in paths.iter().enumerate() {
                        if let Some(at) = out.set.add(&mut r, &lib, path, formats) {
                            out.parts.push(((name.to_string(), i as u32), at));
                        }
                    }
                }
                other => warn!("model textures: {name}: {other:?}"),
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_paint_unless_textured_and_on() {
        let mut tex = ModelTextures::default();
        let paint = Handle::<StandardMaterial>::default();
        let textured = Handle::<StandardMaterial>::Uuid(
            bevy::asset::uuid::Uuid::from_u128(7),
            Default::default(),
        );
        tex.by_part
            .insert(("ctm_sas.thirdperson_body".into(), 3), textured.clone());
        let mesh = "ctm_sas.thirdperson_body";
        assert_eq!(chosen(true, &tex, mesh, Some(3), &paint), &textured);
        assert_eq!(chosen(false, &tex, mesh, Some(3), &paint), &paint);
        assert_eq!(chosen(true, &tex, mesh, Some(2), &paint), &paint);
        assert_eq!(chosen(true, &tex, mesh, None, &paint), &paint);
        assert_eq!(chosen(true, &tex, "other.body", Some(3), &paint), &paint);
    }
}
