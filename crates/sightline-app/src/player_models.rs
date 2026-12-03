//! Player models (Phase 8): each agent the demo's players wear, exported
//! from the user's CS2 install with Source2Viewer-CLI into the models
//! folder, once per agent and game build. Nothing is downloaded; the files
//! are Valve assets and stay in the user's folder (research §19).
//!
//! When a demo loads, a background thread:
//!
//! 1. reads `scripts/items/items_game.txt` from CS2's `pak01_dir.vpk` and
//!    finds the agents in it ([`sightline_source2::items`], research §19.6);
//! 2. resolves every agent item number the timeline holds, plus each team's
//!    default agent (the fallback for a player whose agent isn't known);
//! 3. exports each model the models folder doesn't have yet:
//!
//! ```text
//! Source2Viewer-CLI.exe -i <CS2>\game\csgo\pak01_dir.vpk -f <model>.vmdl_c
//!     -o <models>\.export\<stem>.glb --gltf_export_format glb
//!     --gltf_animation_list idle_rifle,idle_crouch_rifle,run_n_rifle,…
//! ```
//!
//!   The clips are the rifle idles and the run, walk and crouch-walk clips
//!   in eight directions ([`locomotion::clip_list`]); [`locomotion`] picks
//!   one per player per frame from the demo.
//!
//! - **Layout.** `<models>\<build>-<CLIP_SET>\<model path>.glb`, where
//!   `<build>` is the game's patch number from `steam.inf` and the model
//!   path is the item list's (`agents/models/…/x.vmdl` → `…/x.glb`). A
//!   new game build, or a new [`CLIP_SET`], exports again; old folders are
//!   left alone. The folder is the `models://` asset source.
//! - **Scratch folder** `.export` inside the build folder, the CLI's working
//!   directory (it appends to `exceptions.txt` there), removed afterwards.
//!   Only `<stem>.glb` is kept; the `_physics.glb` it also writes is not.
//! - **Limits** as map import: [`map_import::MEMORY_CAP`],
//!   [`map_import::TIMEOUT`] per model, cancel. One model failing doesn't
//!   stop the others; its players fall back to their team's default.
//! - The CLI is only needed when something is missing, so a models folder
//!   that already has every agent works without it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use bevy::asset::LoadState;
use bevy::gltf::{Gltf, GltfMeshName};
use bevy::prelude::{
    AnimationClip, AnimationGraph, AnimationGraphHandle, AnimationNodeIndex, AnimationPlayer, App,
    AssetServer, Assets, Children, Commands, Component, Entity, Handle, IntoScheduleConfigs, Local,
    Mesh3d, MeshMaterial3d, On, Plugin, Quat, Query, Res, ResMut, Resource, StandardMaterial,
    Transform, Update, Visibility, With, Without, WorldAssetRoot, info, resource_exists,
    resource_exists_and_changed, warn,
};
use bevy::world_serialization::WorldInstanceReady;
use sightline_core::coords;
use sightline_core::quat::{QEulerAngles, Quaternion};
use sightline_demo::{PlayerPose, Team};
use sightline_hlae::launch::Installs;
use sightline_source2::items::{Agents, Side};
use sightline_source2::vpk::Vpk;

use crate::demo::{AppConfig, DemoTimeline};
use crate::locomotion::{self, Motion};
use crate::map_import::{self, Shared};
use crate::playback::Playback;
use crate::scene::{Assets3d, PlayerBody, team_material, world_pos};

/// Names the clip list ([`locomotion::clip_list`], research §19) in the
/// build folder's name: changing the list means a new one.
pub const CLIP_SET: &str = "move1";

/// Where the item list is inside `pak01_dir.vpk`.
pub const ITEMS_GAME: &str = "scripts/items/items_game.txt";

/// The asset source the models folder is registered as.
pub const ASSET_SOURCE: &str = "models";

pub struct PlayerModelsPlugin;

impl Plugin for PlayerModelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerModels>()
            .init_resource::<ModelCache>()
            .add_observer(rig_model)
            .add_systems(
                Update,
                (
                    start_for_demo.run_if(resource_exists_and_changed::<DemoTimeline>),
                    poll_export,
                    (sync_models, pose_models.after(crate::scene::update_players))
                        .chain()
                        .run_if(resource_exists::<DemoTimeline>),
                )
                    .chain()
                    .run_if(resource_exists::<AppConfig>),
            );
    }
}

/// Which model each agent and team uses, as `models://` asset paths.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentModels {
    pub by_agent: BTreeMap<u16, String>,
    pub team_default: BTreeMap<Side, String>,
    /// Models that couldn't be exported, with why.
    pub failed: Vec<(String, String)>,
    /// How many were exported this time (the rest were already there).
    pub exported: usize,
}

impl AgentModels {
    /// The model for a player wearing `agent` on `team`: their own agent,
    /// else the team's default, else none (capsule).
    pub fn for_player(&self, agent: u16, team: Team) -> Option<&str> {
        self.by_agent
            .get(&agent)
            .or_else(|| side_of(team).and_then(|s| self.team_default.get(&s)))
            .map(String::as_str)
    }
}

pub fn side_of(team: Team) -> Option<Side> {
    match team {
        Team::T => Some(Side::Terrorist),
        Team::Ct => Some(Side::CounterTerrorist),
        Team::None => None,
    }
}

/// A model path from the item list as a relative path, or `None` unless
/// it's `a/b/c.vmdl` with plain parts (letters, digits, `_`, `-`, `.`).
pub fn model_rel_path(model: &str) -> Option<PathBuf> {
    let stem = model.strip_suffix(".vmdl")?;
    let parts: Vec<&str> = stem.split('/').collect();
    let plain = |p: &&str| {
        !p.is_empty()
            && *p != "."
            && *p != ".."
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    };
    if !parts.iter().all(plain) {
        return None;
    }
    let mut rel: PathBuf = parts.iter().collect();
    rel.set_extension("glb");
    Some(rel)
}

/// `models://` asset path for a file relative to the models folder.
pub fn asset_path(rel: &Path) -> String {
    format!(
        "{ASSET_SOURCE}://{}",
        rel.to_string_lossy().replace('\\', "/")
    )
}

/// One run: everything the thread needs, found before it starts.
#[derive(Clone, Debug)]
pub struct ExportJob {
    pub models_dir: PathBuf,
    /// `<CS2>\game\csgo`.
    pub game: PathBuf,
    /// The game's patch number.
    pub build: i32,
    /// Configured Source2Viewer-CLI, if any (looked for only when needed).
    pub cli: Option<PathBuf>,
    /// Agent item numbers worn in the demo.
    pub agents: BTreeSet<u16>,
}

impl ExportJob {
    pub fn pak(&self) -> PathBuf {
        self.game.join("pak01_dir.vpk")
    }

    /// `<build>-<CLIP_SET>`, relative to the models folder.
    pub fn build_dir(&self) -> PathBuf {
        PathBuf::from(format!("{}-{CLIP_SET}", self.build))
    }

    pub fn work_dir(&self) -> PathBuf {
        self.models_dir.join(self.build_dir()).join(".export")
    }

    /// The CLI's arguments for one model (module docs).
    pub fn args(&self, model: &str, out: &Path) -> Vec<OsString> {
        vec![
            "-i".into(),
            self.pak().into(),
            "-f".into(),
            format!("{model}_c").into(),
            "-o".into(),
            out.into(),
            "--gltf_export_format".into(),
            "glb".into(),
            "--gltf_animation_list".into(),
            locomotion::clip_list().into(),
        ]
    }

    /// Resolve the agents and export what's missing. Blocks.
    pub fn run(&self, shared: &Arc<Shared>) -> Result<AgentModels> {
        let vpk =
            Vpk::open(&self.pak()).with_context(|| format!("opening {}", self.pak().display()))?;
        let bytes = vpk
            .read(ITEMS_GAME)
            .with_context(|| format!("reading {ITEMS_GAME}"))?
            .with_context(|| format!("{ITEMS_GAME} is not in pak01_dir.vpk"))?;
        let text = String::from_utf8(bytes).context("the item list is not UTF-8")?;
        let list = Agents::from_items_game(&text).context("reading the item list")?;

        // Model path -> where its glb goes, relative to the models folder.
        let mut wanted: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
        let mut rel_of = |model: &str| -> Option<PathBuf> {
            wanted
                .entry(model.to_string())
                .or_insert_with(|| model_rel_path(model).map(|r| self.build_dir().join(r)))
                .clone()
        };
        let mut out = AgentModels::default();
        for &index in &self.agents {
            match list.get(index) {
                Some(agent) => match rel_of(&agent.model) {
                    Some(rel) => {
                        out.by_agent.insert(index, asset_path(&rel));
                    }
                    None => warn!("player models: odd model path {:?}", agent.model),
                },
                None => info!("player models: item {index} is not an agent; team default"),
            }
        }
        for side in [Side::Terrorist, Side::CounterTerrorist] {
            if let Some(agent) = list.default_for(side)
                && let Some(rel) = rel_of(&agent.model)
            {
                out.team_default.insert(side, asset_path(&rel));
            }
        }

        let missing: Vec<(String, PathBuf)> = wanted
            .into_iter()
            .filter_map(|(m, rel)| Some((m, rel?)))
            .filter(|(_, rel)| !self.models_dir.join(rel).is_file())
            .collect();
        let mut failed = BTreeSet::new();
        let cli = if missing.is_empty() {
            None
        } else {
            match map_import::find_cli(
                self.cli.as_deref(),
                map_import::default_tools_dir().as_deref(),
            ) {
                Ok(cli) => Some(cli),
                // Models already exported are still used.
                Err(e) => {
                    warn!("player models: can't export {}: {e:#}", missing.len());
                    for (model, rel) in &missing {
                        out.failed.push((model.clone(), format!("{e:#}")));
                        failed.insert(asset_path(rel));
                    }
                    None
                }
            }
        };
        if let Some(cli) = cli {
            let work = self.work_dir();
            for (model, rel) in &missing {
                if shared.cancel.load(Ordering::Relaxed) {
                    bail!("cancelled");
                }
                match self.export_one(&cli, model, rel, &work, shared) {
                    Ok(()) => out.exported += 1,
                    Err(e) => {
                        warn!("player models: {model}: {e:#}");
                        out.failed.push((model.clone(), format!("{e:#}")));
                        failed.insert(asset_path(rel));
                    }
                }
            }
            if let Err(e) = std::fs::remove_dir_all(&work) {
                warn!("player models: could not remove {}: {e}", work.display());
            }
        }
        out.by_agent.retain(|_, p| !failed.contains(p));
        out.team_default.retain(|_, p| !failed.contains(p));
        Ok(out)
    }

    fn export_one(
        &self,
        cli: &Path,
        model: &str,
        rel: &Path,
        work: &Path,
        shared: &Arc<Shared>,
    ) -> Result<()> {
        if work.exists() {
            std::fs::remove_dir_all(work)
                .with_context(|| format!("removing an old {}", work.display()))?;
        }
        std::fs::create_dir_all(work).with_context(|| format!("creating {}", work.display()))?;
        let name = rel.file_name().context("a model has a file name")?;
        let made = work.join(name);
        map_import::run_cli(cli, self.args(model, &made), work, shared)?;
        if !made.is_file() {
            bail!(
                "Source2Viewer-CLI finished but wrote no {}",
                name.to_string_lossy()
            );
        }
        let target = self.models_dir.join(rel);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::rename(&made, &target)
            .with_context(|| format!("moving {} to {}", made.display(), target.display()))
    }
}

/// Where the models are for the loaded demo.
#[derive(Debug, Default)]
pub enum ModelsState {
    /// No demo, or no models folder.
    #[default]
    Idle,
    Working,
    Ready(Arc<AgentModels>),
    /// Couldn't start or the whole run failed: players stay capsules.
    Failed(String),
}

#[derive(Resource, Default)]
pub struct PlayerModels {
    pub state: ModelsState,
    running: Option<Running>,
    /// Models still loading or spawning (drawn as capsules meanwhile).
    pending: usize,
}

struct Running {
    started: Instant,
    shared: Arc<Shared>,
    outcome: Arc<Mutex<Option<Result<AgentModels, String>>>>,
}

impl PlayerModels {
    /// Exporting, or a model is still loading or spawning.
    pub fn is_working(&self) -> bool {
        self.running.is_some() || self.pending > 0
    }

    /// Models still loading or spawning.
    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Last line the CLI printed, for the UI.
    pub fn last_line(&self) -> Option<String> {
        self.running.as_ref().and_then(|r| r.shared.last_line())
    }

    pub fn cancel(&self) {
        if let Some(r) = &self.running {
            r.shared.cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn prepare(cfg: &crate::config::Config, agents: BTreeSet<u16>) -> Result<ExportJob> {
    let models_dir = cfg
        .models_dir
        .clone()
        .context("no models folder: set models_dir in sightline.local.ron")?;
    let cs2 = Installs::locate_cs2(&cfg.installs)?;
    let game = map_import::game_dir(&cs2)
        .with_context(|| format!("{} is not inside a CS2 install", cs2.display()))?;
    let build = sightline_hlae::patch::read_game_patch(&cs2)?.number;
    let job = ExportJob {
        models_dir,
        game,
        build,
        cli: cfg.source2viewer_cli.clone(),
        agents,
    };
    if !job.pak().is_file() {
        bail!("{} not found", job.pak().display());
    }
    Ok(job)
}

/// A demo just loaded: find its agents' models on a background thread. A
/// run still going for the previous demo is cancelled and dropped.
fn start_for_demo(
    cfg: Res<AppConfig>,
    timeline: Res<DemoTimeline>,
    mut models: ResMut<PlayerModels>,
) {
    models.cancel();
    models.running = None;
    let agents = timeline.0.agents();
    let job = match prepare(&cfg.0, agents) {
        Ok(job) => job,
        Err(e) => {
            info!("player models: none ({e:#})");
            models.state = ModelsState::Failed(format!("{e:#}"));
            return;
        }
    };
    let shared = Arc::new(Shared::default());
    let outcome = Arc::new(Mutex::new(None));
    let (thread_shared, thread_outcome) = (Arc::clone(&shared), Arc::clone(&outcome));
    let spawned = std::thread::Builder::new()
        .name("player-models".into())
        .spawn(move || {
            let out = job.run(&thread_shared).map_err(|e| format!("{e:#}"));
            *thread_outcome.lock().expect("player models outcome") = Some(out);
        });
    match spawned {
        Ok(_) => {
            models.state = ModelsState::Working;
            models.running = Some(Running {
                started: Instant::now(),
                shared,
                outcome,
            });
        }
        Err(e) => models.state = ModelsState::Failed(format!("starting a thread: {e}")),
    }
}

fn poll_export(mut models: ResMut<PlayerModels>) {
    let Some(r) = &models.running else {
        return;
    };
    let Some(outcome) = r.outcome.lock().expect("player models outcome").take() else {
        return;
    };
    let secs = r.started.elapsed().as_secs_f64();
    let peak = r.shared.peak.load(Ordering::Relaxed);
    models.running = None;
    models.state = match outcome {
        Ok(m) => {
            info!(
                "player models: {} agents, {} exported, {} failed, {secs:.1} s (CLI peak {})",
                m.by_agent.len(),
                m.exported,
                m.failed.len(),
                map_import::gib(peak)
            );
            ModelsState::Ready(Arc::new(m))
        }
        Err(e) => {
            warn!("player models: {e}");
            ModelsState::Failed(e)
        }
    };
}

// Drawing. Each living player whose model is ready gets one model entity:
// the glb's scene, placed at the feet and turned by body yaw through
// `coords`, posed with the clip `locomotion` picks, held at the time it
// gives (playback never advances the animation itself). Until it has
// spawned, or if it can't load, the capsule stays.

/// A mesh from an agent model that is drawn: the third-person body and
/// gloves. The first-person arms and sleeves, the weapon placeholder and the
/// defuse kit are hidden. Mesh names are `<model>.<part>` (research §19).
pub fn keep_mesh(name: &str) -> bool {
    let part = name.rsplit('.').next().unwrap_or(name);
    matches!(part, "thirdperson_body" | "thirdperson_default_gloves")
}

/// The animation named `clip` among a model's: Source2Viewer names them by
/// their path (`animation/anims/world/rifle/_default_rifle/idle_rifle`), and
/// a model can hold a first-person (`viewmodel`) clip of the same name, so
/// the third-person (`world`) one is preferred.
pub fn clip_name<'a>(names: impl IntoIterator<Item = &'a str>, clip: &str) -> Option<&'a str> {
    let suffix = format!("/{clip}");
    names
        .into_iter()
        .filter(|n| *n == clip || n.ends_with(&suffix))
        .min_by_key(|n| (!n.contains("/world/"), *n))
}

/// Loaded model files, shared by every player wearing the same agent.
#[derive(Resource, Default)]
struct ModelCache {
    gltf: HashMap<String, Handle<Gltf>>,
    clips: HashMap<String, Clips>,
    /// Models that failed to load: their players stay capsules.
    broken: HashSet<String>,
}

#[derive(Clone)]
struct Clips {
    graph: Handle<AnimationGraph>,
    /// Per [`Motion::slot`]: the clip's node and asset, if the model has it.
    nodes: Vec<Option<(AnimationNodeIndex, Handle<AnimationClip>)>>,
}

impl Clips {
    fn new(gltf: &Gltf, graphs: &mut Assets<AnimationGraph>) -> Self {
        let mut graph = AnimationGraph::new();
        let root = graph.root;
        let nodes: Vec<_> = Motion::all()
            .map(|m| {
                let name = clip_name(gltf.named_animations.keys().map(|k| &**k), &m.clip())?;
                let handle = gltf.named_animations.get(name)?.clone();
                Some((graph.add_clip(handle.clone(), 1.0, root), handle))
            })
            .collect();
        let missing = nodes.iter().filter(|n| n.is_none()).count();
        if missing > 0 {
            warn!("player models: a model lacks {missing} of its clips; those fall back to idle");
        }
        Self {
            graph: graphs.add(graph),
            nodes,
        }
    }

    /// The clip for `motion`, else the idle (standing or crouched), else
    /// none (unposed).
    fn get(&self, motion: Motion) -> Option<(usize, &(AnimationNodeIndex, Handle<AnimationClip>))> {
        let crouched = matches!(
            motion,
            Motion::Idle { crouched: true }
                | Motion::Move {
                    gait: locomotion::Gait::Crouch,
                    ..
                }
        );
        [
            motion,
            Motion::Idle { crouched },
            Motion::Idle { crouched: false },
        ]
        .into_iter()
        .find_map(|m| Some((m.slot(), self.nodes.get(m.slot())?.as_ref()?)))
    }
}

#[derive(Component)]
struct PlayerModel {
    player: u16,
    path: String,
    team: Team,
    gltf: Handle<Gltf>,
    rig: Rig,
    /// Which clip ([`Motion::slot`]) is playing, once one is.
    playing: Option<usize>,
}

enum Rig {
    /// The glb is loading.
    Loading,
    /// The scene is spawning.
    Spawning(Clips),
    /// Spawned: the entities with an `AnimationPlayer`.
    Ready { clips: Clips, players: Vec<Entity> },
}

/// Spawn, swap and drop model entities to match who is alive at the
/// playhead and what they wear; start each scene once its glb has loaded.
#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn sync_models(
    mut commands: Commands,
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    mut models: ResMut<PlayerModels>,
    mut cache: ResMut<ModelCache>,
    asset_server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut poses: Local<Vec<PlayerPose>>,
    mut spawned: Query<(Entity, &mut PlayerModel)>,
) {
    let ModelsState::Ready(agents) = &models.state else {
        for (e, _) in &spawned {
            commands.entity(e).despawn();
        }
        cache.broken.clear();
        models.pending = 0;
        return;
    };
    let agents = Arc::clone(agents);
    let mut pending = 0;

    demo.0.players_at(playback.tick, &mut poses);
    for pose in poses.iter().filter(|p| p.alive) {
        let want = agents
            .for_player(pose.agent, pose.team)
            .filter(|p| !cache.broken.contains(*p));
        let have = spawned.iter().find(|(_, m)| m.player == pose.player);
        if let Some((e, m)) = have {
            if want == Some(m.path.as_str()) && m.team == pose.team {
                continue;
            }
            commands.entity(e).despawn();
        }
        let Some(path) = want else {
            continue;
        };
        let gltf = cache
            .gltf
            .entry(path.to_string())
            .or_insert_with(|| asset_server.load::<Gltf>(path.to_string()))
            .clone();
        commands.spawn((
            PlayerModel {
                player: pose.player,
                path: path.to_string(),
                team: pose.team,
                gltf,
                rig: Rig::Loading,
                playing: None,
            },
            Transform::default(),
            Visibility::Hidden,
        ));
        pending += 1;
    }

    for (e, mut m) in &mut spawned {
        match m.rig {
            Rig::Loading => {}
            Rig::Spawning(_) => {
                pending += 1;
                continue;
            }
            Rig::Ready { .. } => continue,
        }
        let Some(gltf) = gltfs.get(&m.gltf) else {
            if let LoadState::Failed(err) = asset_server.load_state(&m.gltf) {
                warn!("player models: {} did not load: {err}", m.path);
                cache.broken.insert(m.path.clone());
                commands.entity(e).despawn();
            } else {
                pending += 1;
            }
            continue;
        };
        let Some(scene) = gltf
            .default_scene
            .clone()
            .or_else(|| gltf.scenes.first().cloned())
        else {
            warn!("player models: {} has no scene", m.path);
            cache.broken.insert(m.path.clone());
            commands.entity(e).despawn();
            continue;
        };
        let clips = match cache.clips.get(&m.path) {
            Some(c) => c.clone(),
            None => {
                let c = Clips::new(gltf, &mut graphs);
                cache.clips.insert(m.path.clone(), c.clone());
                c
            }
        };
        m.rig = Rig::Spawning(clips);
        commands.entity(e).insert(WorldAssetRoot(scene));
        pending += 1;
    }
    models.pending = pending;
}

/// What `rig_model` changes on each mesh of a spawned model.
type MeshParts = (
    Option<&'static GltfMeshName>,
    &'static mut Visibility,
    &'static mut MeshMaterial3d<StandardMaterial>,
);

/// A model's scene has spawned: hide all but the body and gloves, paint
/// them in team colours and hand the clips to its animation players.
fn rig_model(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    assets: Res<Assets3d>,
    mut models: Query<&mut PlayerModel>,
    children: Query<&Children>,
    mut meshes: Query<MeshParts, With<Mesh3d>>,
    animated: Query<(), With<AnimationPlayer>>,
) {
    let root = ready.entity;
    let Ok(mut model) = models.get_mut(root) else {
        return;
    };
    let Rig::Spawning(clips) = &model.rig else {
        return;
    };
    let clips = clips.clone();
    let paint = team_material(&assets, model.team);
    let mut players = Vec::new();
    for e in children.iter_descendants(root) {
        if let Ok((name, mut vis, mut mat)) = meshes.get_mut(e) {
            if name.is_some_and(|n| keep_mesh(&n.0)) {
                mat.0 = paint.clone();
            } else {
                *vis = Visibility::Hidden;
            }
        }
        if animated.contains(e) {
            commands
                .entity(e)
                .insert(AnimationGraphHandle(clips.graph.clone()));
            players.push(e);
        }
    }
    model.rig = Rig::Ready { clips, players };
}

/// Place, turn and pose each ready model at the playhead, and hide the
/// capsule of every player it stands in for.
#[allow(clippy::too_many_arguments)]
fn pose_models(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    mut poses: Local<Vec<PlayerPose>>,
    mut models: Query<(&mut PlayerModel, &mut Transform, &mut Visibility)>,
    mut animation: Query<&mut AnimationPlayer>,
    anim_clips: Res<Assets<AnimationClip>>,
    mut bodies: Query<(&PlayerBody, &mut Visibility), Without<PlayerModel>>,
    view: Res<crate::camera::PathView>,
    preview: Option<Res<crate::key_preview::KeyPreview>>,
) {
    demo.0.players_at(playback.tick, &mut poses);
    let hidden = view.hidden_player(preview.map(|p| p.eyes).unwrap_or_default());
    let seconds = demo.0.tick_rate().seconds(playback.tick);
    for (mut model, mut transform, mut vis) in &mut models {
        let PlayerModel {
            player: who,
            rig,
            playing,
            ..
        } = &mut *model;
        let pose = poses
            .iter()
            .find(|p| p.player == *who && p.alive && Some(p.player) != hidden);
        let (Some(pose), Rig::Ready { clips, players }) = (pose, &*rig) else {
            *vis = Visibility::Hidden;
            continue;
        };
        *vis = Visibility::Visible;
        transform.translation = world_pos(pose.pos);
        let r = coords::source_rot_to_world(Quaternion::from_euler(QEulerAngles::new(
            0.0,
            pose.body_yaw,
            0.0,
        )));
        transform.rotation =
            Quat::from_xyzw(r.x as f32, r.y as f32, r.z as f32, r.w as f32).normalize();
        let motion = locomotion::choose(pose.velocity, pose.body_yaw, pose.crouched);
        let clip = clips.get(motion).map(|(slot, (node, handle))| {
            let duration = anim_clips
                .get(handle)
                .map_or(0.0, |c| f64::from(c.duration()));
            let time = locomotion::clip_time(motion, pose.travelled, seconds, duration);
            (slot, *node, time as f32)
        });
        for &e in players {
            let Ok(mut player) = animation.get_mut(e) else {
                continue;
            };
            if *playing != clip.map(|c| c.0) {
                player.stop_all();
            }
            if let Some((_, node, time)) = clip {
                player.play(node).pause().set_seek_time(time);
            }
        }
        *playing = clip.map(|c| c.0);
        for (body, mut body_vis) in &mut bodies {
            if body.0 == *who {
                *body_vis = Visibility::Hidden;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_paths_must_be_plain() {
        assert_eq!(
            model_rel_path("agents/models/tm_phoenix/tm_phoenix.vmdl"),
            Some(
                ["agents", "models", "tm_phoenix", "tm_phoenix.glb"]
                    .iter()
                    .collect()
            )
        );
        for bad in [
            "agents/models/x/x.vmdl_c",
            "agents/models/x/x",
            "agents/../x.vmdl",
            "/agents/x.vmdl",
            "agents//x.vmdl",
            "C:/x.vmdl",
            "agents\\x.vmdl",
            "agents/x y.vmdl",
            ".vmdl",
        ] {
            assert_eq!(model_rel_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn asset_paths_use_the_models_source() {
        let rel: PathBuf = ["1", "agents", "a.glb"].iter().collect();
        assert_eq!(asset_path(&rel), "models://1/agents/a.glb");
    }

    #[test]
    fn players_fall_back_to_their_teams_default() {
        let mut m = AgentModels::default();
        m.by_agent.insert(5108, "models://own.glb".into());
        m.team_default
            .insert(Side::Terrorist, "models://t.glb".into());
        assert_eq!(m.for_player(5108, Team::Ct), Some("models://own.glb"));
        assert_eq!(m.for_player(4000, Team::T), Some("models://t.glb"));
        assert_eq!(m.for_player(4000, Team::Ct), None);
        assert_eq!(m.for_player(4000, Team::None), None);
    }

    #[test]
    fn the_job_exports_from_pak01_with_the_clips() {
        let job = ExportJob {
            models_dir: PathBuf::from("M"),
            game: PathBuf::from("G"),
            build: 14_123,
            cli: None,
            agents: BTreeSet::new(),
        };
        assert_eq!(job.build_dir(), PathBuf::from(format!("14123-{CLIP_SET}")));
        assert_eq!(
            job.work_dir(),
            Path::new("M")
                .join(format!("14123-{CLIP_SET}"))
                .join(".export")
        );
        let out = Path::new("W").join("x.glb");
        let args: Vec<String> = job
            .args("agents/models/x/x.vmdl", &out)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-i",
                &Path::new("G").join("pak01_dir.vpk").to_string_lossy(),
                "-f",
                "agents/models/x/x.vmdl_c",
                "-o",
                &out.to_string_lossy(),
                "--gltf_export_format",
                "glb",
                "--gltf_animation_list",
                &locomotion::clip_list(),
            ]
        );
    }

    #[test]
    fn only_the_third_person_body_and_gloves_are_drawn() {
        assert!(keep_mesh("agent.thirdperson_body"));
        assert!(keep_mesh("a.b.thirdperson_default_gloves"));
        assert!(!keep_mesh("agent.firstperson_default_gloves_arms"));
        assert!(!keep_mesh("agent.firstperson_sleeves"));
        assert!(!keep_mesh("agent.defusekit"));
        assert!(!keep_mesh("m4a1_silencer.empty_mesh_reference"));
        assert!(!keep_mesh(""));
    }

    #[test]
    fn clips_prefer_the_third_person_one() {
        // The names Source2Viewer gives an agent's clips.
        let names = [
            "animation/anims/world/rifle/_default_rifle/idle_crouch_rifle",
            "animation/anims/viewmodel/rifle/_default_rifle/idle_rifle",
            "animation/anims/world/rifle/_default_rifle/idle_rifle",
        ];
        assert_eq!(
            clip_name(names, "idle_rifle"),
            Some("animation/anims/world/rifle/_default_rifle/idle_rifle")
        );
        assert_eq!(clip_name(names, "idle_crouch_rifle"), Some(names[0]));
        // A suffix match must be a whole path segment.
        assert_eq!(clip_name(names, "rifle"), None);
        assert_eq!(clip_name(["idle_rifle"], "idle_rifle"), Some("idle_rifle"));
        assert_eq!(clip_name(names, "walk_n"), None);
    }
}
