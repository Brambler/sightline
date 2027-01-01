//! Colour textures on player models, read from CS2's `pak01_dir.vpk` the way
//! `map_textures` reads the map's (research §19.9).
//!
//! The models folder's glbs are exported without materials. Their mesh
//! names are `<model stem>.<vmdl mesh name>` (`ctm_sas.thirdperson_body`),
//! and each mesh's primitives come in the order of that vmdl mesh's draw
//! calls, so `mesh_names::Resolver` finds each primitive's material from
//! the name alone. A background thread reads every material and its colour
//! textures (the same 1024 px cap) once; the main thread uploads them and
//! keeps one material per (mesh name, primitive): the game's look under the
//! map's light (`map_look`), made again when the map's light changes, or a
//! `StandardMaterial` while there is none. [`light_models`] says every frame
//! which light probes a model stands in.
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
use bevy::math::Vec3;
use bevy::mesh::MeshTag;
use bevy::pbr::{MeshMaterial3d, StandardMaterial};
use bevy::prelude::{
    App, Commands, Component, DetectChanges, DetectChangesMut, Entity, GlobalTransform,
    IntoScheduleConfigs, Plugin, PostUpdate, Query, Reflect, ReflectComponent, Res, ResMut,
    Resource, TransformSystems, Update, With, info, warn,
};
use sightline_source2::mesh_names::{Library, Resolved, Resolver};

use crate::map_look::{MapLook, On, SceneLight, Tag};
use crate::map_textures::{Found, MaterialSet, Materials, Wear, gltf_json};
use crate::player_models::{AgentModels, ModelsState, PlayerModels};
use crate::scene::SceneView;

pub struct ModelTexturesPlugin;

impl Plugin for ModelTexturesPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<ModelPrimitive>()
            .init_resource::<ModelTextures>()
            .add_systems(
                Update,
                (start_reading, finish_reading, dress, apply_textures).chain(),
            )
            .add_systems(PostUpdate, light_models.after(TransformSystems::Propagate));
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

/// The player model a mesh belongs to: all of a player's parts, and what they
/// hold, are lit where the player stands.
#[derive(Component, Clone, Copy)]
pub struct LitWith(pub Entity);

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
    materials: Materials,
    /// Which of `materials` each part has.
    parts: Vec<((String, u32), usize)>,
    by_part: HashMap<(String, u32), Wear>,
    /// Model files read of those to read, for the loading panel.
    pub progress: Arc<crate::loading::Counter>,
}

impl ModelTextures {
    pub fn is_reading(&self) -> bool {
        self.state == ModelTextureState::Reading
    }

    /// The textured material of primitive `primitive` of glTF mesh `mesh`.
    pub fn material(&self, mesh: &str, primitive: u32) -> Option<&Wear> {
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

fn finish_reading(mut tex: ResMut<ModelTextures>, mut images: ResMut<Assets<Image>>) {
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
    tex.materials = read.set.upload(&mut images);
    tex.parts = read.parts;
    // `dress` fills it in.
    tex.by_part.clear();
    info!(
        "model textures: {}/{} primitives, {} materials, {} textures ({:.1} MiB), {} skipped, {:.1} s",
        tex.parts.len(),
        read.primitives,
        materials_n,
        textures_n,
        bytes as f64 / 1048576.0,
        skipped,
        tex.started.map_or(0.0, |s| s.elapsed().as_secs_f64()),
    );
    tex.state = ModelTextureState::Ready {
        textured: tex.parts.len(),
        primitives: read.primitives,
    };
}

/// Makes the materials when the textures were read, and again under another
/// light.
fn dress(
    light: Res<SceneLight>,
    mut tex: ResMut<ModelTextures>,
    mut looks: ResMut<Assets<MapLook>>,
    mut plain: ResMut<Assets<StandardMaterial>>,
) {
    let missing = tex.by_part.is_empty();
    if tex.parts.is_empty() || !(missing || light.is_changed()) {
        return;
    }
    let tex = &mut *tex;
    let wear = tex
        .materials
        .wear(&light, On::Model, &mut looks, &mut plain);
    tex.by_part = tex
        .parts
        .iter()
        .map(|(key, m)| (key.clone(), wear[*m].clone()))
        .collect();
}

/// The material a drawn model primitive should wear now.
pub fn chosen(
    textures_on: bool,
    tex: &ModelTextures,
    mesh: &str,
    primitive: Option<u32>,
    paint: &Handle<StandardMaterial>,
) -> Wear {
    textures_on
        .then(|| primitive.and_then(|p| tex.material(mesh, p)))
        .flatten()
        .cloned()
        .unwrap_or_else(|| Wear::Plain(paint.clone()))
}

/// A model's meshes that wear the game's look.
type Lit = (With<ModelPrimitive>, With<MeshMaterial3d<MapLook>>);

/// Tells each part of a player in the game's look which light probes light it:
/// those at the middle of the player, half their height above their feet. A
/// part's own place won't do: a gun hangs on a hand, and could be lit by the
/// floor above.
fn light_models(
    light: Res<SceneLight>,
    mut parts: Query<(&LitWith, &mut MeshTag), Lit>,
    places: Query<&GlobalTransform>,
) {
    for (with, mut tag) in &mut parts {
        let Ok(feet) = places.get(with.0) else {
            continue;
        };
        let light = light.lit_by(feet.translation() + Vec3::Y);
        let tint = [1.0; 3];
        tag.set_if_neq(Tag { tint, light }.pack());
    }
}

/// Puts each drawn primitive's texture on, or its team colour back, when
/// the switch or the textures change. Newly spawned models get theirs in
/// `player_models::rig_model`.
#[allow(clippy::type_complexity)] // Bevy system parameters
fn apply_textures(
    mut commands: Commands,
    view: Res<SceneView>,
    tex: Res<ModelTextures>,
    prims: Query<(
        Entity,
        &GltfMeshName,
        &ModelPrimitive,
        &TeamPaint,
        Option<&MeshMaterial3d<StandardMaterial>>,
        Option<&MeshMaterial3d<MapLook>>,
    )>,
) {
    if !view.is_changed() && !tex.is_changed() {
        return;
    }
    for (e, name, p, paint, plain, look) in &prims {
        let want = chosen(view.textures, &tex, &name.0, Some(p.primitive), &paint.0);
        if !want.is_on(plain, look) {
            want.put_on(&mut commands, e);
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
        let drawn: Vec<_> = doc
            .meshes()
            .filter_map(|m| Some((m.name().filter(|n| agents.draws(n))?, m.primitives().len())))
            .map(|(name, count)| (name, count, r.resolve(name, count)))
            .collect();
        let draws = drawn.iter().filter_map(|(_, _, found)| match found {
            Resolved::Draws(d) => Some(d),
            _ => None,
        });
        let materials = draws.flatten().map(|d| d.material.as_str());
        out.set.fetch(&mut r, &lib, materials, formats);
        for (name, count, found) in &drawn {
            out.primitives += count;
            match found {
                Resolved::Draws(draws) => {
                    for (i, draw) in draws.iter().enumerate() {
                        let found = out.set.add(&mut r, &lib, &draw.material, formats);
                        if let Found::Material(at) = found {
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

    /// A gun held up into another probe volume is lit like the one who holds
    /// it.
    #[test]
    fn a_players_parts_are_lit_where_the_player_stands() {
        use bevy::prelude::Transform;
        use sightline_source2::environment::ProbeVolume;

        let room = |z: f64| ProbeVolume {
            handshake: 0,
            origin: [0.0, 0.0, z],
            yaw: 0.0,
            mins: [-100.0, -100.0, 0.0],
            maxs: [100.0, 100.0, 100.0],
            size: [4; 3],
            atlas: [0; 3],
        };
        let mut app = App::new();
        app.insert_resource(SceneLight::with_volumes(vec![room(0.0), room(100.0)]))
            .add_systems(Update, light_models);
        let world = app.world_mut();
        let place = |z: f64| {
            let at = crate::scene::world_pos([0.0, 0.0, z]);
            GlobalTransform::from(Transform::from_translation(at))
        };
        let (feet, hand) = (place(10.0), place(130.0));
        let player = world.spawn(feet).id();
        let mut part = |at| {
            let look = MeshMaterial3d(Handle::<MapLook>::default());
            let p = ModelPrimitive { primitive: 0 };
            let tag = Tag::default().pack();
            world.spawn((at, look, p, tag, LitWith(player))).id()
        };
        let parts = [part(feet), part(hand)];
        app.update();
        let want = Tag {
            tint: [1.0; 3],
            light: crate::map_look::LitBy::Volume(0),
        };
        for p in parts {
            assert_eq!(app.world().get::<MeshTag>(p), Some(&want.pack()));
        }
    }

    #[test]
    fn models_turn_plain_when_the_maps_light_goes() {
        let mut app = App::new();
        app.init_resource::<Assets<MapLook>>()
            .init_resource::<Assets<StandardMaterial>>()
            .insert_resource(SceneLight::for_tests())
            .insert_resource(ModelTextures {
                materials: Materials::one_for_tests(),
                parts: vec![(("body".into(), 0), 0)],
                ..Default::default()
            })
            .add_systems(Update, dress);
        app.update();
        let worn = |app: &App| {
            let tex = app.world().resource::<ModelTextures>();
            tex.material("body", 0).cloned()
        };
        assert!(matches!(worn(&app), Some(Wear::Look(_))));
        app.insert_resource(SceneLight::default());
        app.update();
        assert!(matches!(worn(&app), Some(Wear::Plain(_))));
    }

    #[test]
    fn team_paint_unless_textured_and_on() {
        let mut tex = ModelTextures::default();
        let paint = Handle::<StandardMaterial>::default();
        let textured = Wear::Look(Handle::<MapLook>::Uuid(
            bevy::asset::uuid::Uuid::from_u128(7),
            Default::default(),
        ));
        let team = Wear::Plain(paint.clone());
        tex.by_part
            .insert(("ctm_sas.thirdperson_body".into(), 3), textured.clone());
        let mesh = "ctm_sas.thirdperson_body";
        assert_eq!(chosen(true, &tex, mesh, Some(3), &paint), textured);
        assert_eq!(chosen(false, &tex, mesh, Some(3), &paint), team);
        assert_eq!(chosen(true, &tex, mesh, Some(2), &paint), team);
        assert_eq!(chosen(true, &tex, mesh, None, &paint), team);
        assert_eq!(chosen(true, &tex, "other.body", Some(3), &paint), team);
    }
}
