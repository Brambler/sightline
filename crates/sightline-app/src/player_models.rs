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
//!    default agent (the fallback for a player whose agent isn't known),
//!    and every weapon the players hold (`weapon_<name>`'s `model_player`;
//!    every knife is its team's default knife, research §19.10);
//! 3. exports each model the models folder doesn't have yet:
//!
//! ```text
//! Source2Viewer-CLI.exe -i <CS2>\game\csgo\pak01_dir.vpk -f <model>.vmdl_c
//!     -o <models>\.export\<stem>.glb --gltf_export_format glb
//!     --gltf_animation_list idle_rifle,idle_crouch_rifle,run_n_rifle,…
//! ```
//!
//!   The clips are, for each way of holding a weapon (rifle, pistol,
//!   knife), the idles and the run, walk and crouch-walk clips in eight
//!   directions ([`locomotion::clip_list`]); [`locomotion`] picks one per
//!   player per frame from the demo and the weapon held. Weapons are
//!   exported without `--gltf_animation_list`.
//!
//! - **Weapons.** Only the meshes in the weapon model's default mesh groups
//!   are drawn (the AK's `body_hd`, not `body_legacy`; read from the
//!   `.vmdl_c`, research §19.10). The weapon glb's `weapon` node is put on
//!   the player model's `wpn` bone: the weapon's root is a child of that
//!   bone, offset by the inverse of the `weapon` node's transform, so it
//!   follows the clip with no lag. No aim, shots, reloads, throws or skins.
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
use bevy::mesh::VertexAttributeValues;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::{
    AnimationClip, AnimationGraph, AnimationGraphHandle, AnimationNodeIndex, AnimationPlayer, App,
    AssetServer, Assets, ChildOf, Children, Commands, Component, DetectChanges, Entity, Handle,
    Has, IntoScheduleConfigs, Local, Mesh, Mesh3d, Name, On, Plugin, Quat, Query, Res, ResMut,
    Resource, Transform, Update, Vec3, Visibility, With, Without, WorldAssetRoot, info,
    resource_exists, resource_exists_and_changed, warn,
};
use bevy::world_serialization::WorldInstanceReady;
use sightline_core::coords;
use sightline_core::quat::{QEulerAngles, Quaternion};
use sightline_demo::{PlayerPose, Team};
use sightline_hlae::launch::Installs;
use sightline_source2::items::{self, Agents, KNIFE_CT, KNIFE_T, Side, Weapons};
use sightline_source2::model::{Hitbox, MeshKind, Model};
use sightline_source2::vpk::Vpk;

use crate::demo::{AppConfig, DemoTimeline};
use crate::locomotion::{self, Clip, Motion};
use crate::map_import::{self, Shared};
use crate::map_look::{Rod, Throws, rods_of};
use crate::playback::Playback;
use crate::scene::{Assets3d, HULL_HEIGHT, HULL_RADIUS, PlayerBody, team_material, world_pos};

/// Names the clip list ([`locomotion::clip_list`], research §19) in the
/// build folder's name: changing the list means a new one.
pub const CLIP_SET: &str = "move2";

/// Where the item list is inside `pak01_dir.vpk`.
pub const ITEMS_GAME: &str = "scripts/items/items_game.txt";

/// The asset source the models folder is registered as.
pub const ASSET_SOURCE: &str = "models";

pub struct PlayerModelsPlugin;

impl Plugin for PlayerModelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PlayerModels>()
            .init_resource::<ModelCache>()
            .add_systems(
                bevy::prelude::PostUpdate,
                separate_subjects
                    .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility)
                    .run_if(resource_exists::<crate::ui::angles::Angles>),
            )
            .add_observer(rig_model)
            .add_observer(rig_weapon)
            .add_systems(
                Update,
                (
                    start_for_demo.run_if(resource_exists_and_changed::<DemoTimeline>),
                    poll_export,
                    (
                        sync_models,
                        pose_models.after(crate::scene::update_players),
                        sync_weapons,
                        log_capsules,
                    )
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
    /// The models folder the asset paths are in.
    pub models_dir: PathBuf,
    /// The `pak01_dir.vpk` they came from (their materials and textures).
    pub pak: PathBuf,
    /// Weapon item (`weapon_ak47`, [`KNIFE_T`], [`KNIFE_CT`]) → model.
    pub weapons: BTreeMap<String, String>,
    /// Weapon glb mesh names in their model's default mesh groups
    /// (`weapon_rif_ak47.body_hd`): the only weapon meshes drawn.
    pub drawn: BTreeSet<String>,
    /// Weapon model stems whose mesh groups couldn't be read: every mesh
    /// of theirs is drawn.
    pub draw_all: BTreeSet<String>,
    /// What each agent's model is made of, for its shadow.
    pub hitboxes: BTreeMap<String, Vec<Hitbox>>,
}

impl AgentModels {
    /// Every model in use, as `models://` asset paths.
    pub fn files(&self) -> BTreeSet<String> {
        self.by_agent
            .values()
            .chain(self.team_default.values())
            .chain(self.weapons.values())
            .cloned()
            .collect()
    }

    /// The weapon model for a player on `team` holding weapon number
    /// `code` ([`sightline_demo::weapon`]): every knife is the team's
    /// default knife.
    pub fn weapon_for(&self, code: u8, team: Team) -> Option<&str> {
        let item = weapon_item(code, team)?;
        self.weapons.get(&item).map(String::as_str)
    }

    /// Whether a model glb mesh is drawn: an agent's body or gloves, or a
    /// weapon mesh in its default mesh groups.
    pub fn draws(&self, mesh: &str) -> bool {
        keep_mesh(mesh)
            || self.drawn.contains(mesh)
            || mesh
                .split_once('.')
                .is_some_and(|(stem, _)| self.draw_all.contains(stem))
    }

    /// The file behind a `models://` asset path.
    pub fn file_of(&self, asset: &str) -> Option<PathBuf> {
        let rel = asset.strip_prefix(&format!("{ASSET_SOURCE}://"))?;
        Some(self.models_dir.join(rel))
    }

    /// The model for a player wearing `agent` on `team`: their own agent,
    /// else the team's default, else none (capsule).
    #[cfg(test)]
    pub fn for_player(&self, agent: u16, team: Team) -> Option<&str> {
        self.usable_for(agent, team, |_| false)
    }

    /// [`Self::for_player`], passing over models that failed to load
    /// (`broken`): an agent whose model is broken still gets the team's
    /// default before falling back to a capsule.
    pub fn usable_for(
        &self,
        agent: u16,
        team: Team,
        broken: impl Fn(&str) -> bool,
    ) -> Option<&str> {
        let own = self.by_agent.get(&agent).map(String::as_str);
        let default = side_of(team)
            .and_then(|s| self.team_default.get(&s))
            .map(String::as_str);
        own.filter(|p| !broken(p))
            .or_else(|| default.filter(|p| !broken(p)))
    }
}

/// The item of weapon number `code` held on `team` (`weapon_ak47`); a
/// knife is [`KNIFE_T`] for T and [`KNIFE_CT`] otherwise. awpy names the
/// incendiary grenade by its class (`incendiary`); its item is
/// `weapon_incgrenade`.
pub fn weapon_item(code: u8, team: Team) -> Option<String> {
    let name = sightline_demo::weapon::weapon_name(code)?;
    if name == sightline_demo::weapon::KNIFE {
        return Some(if team == Team::T { KNIFE_T } else { KNIFE_CT }.to_string());
    }
    let name = if name == "incendiary" {
        "incgrenade"
    } else {
        name
    };
    Some(format!("weapon_{name}"))
}

/// The file stem of a model path (`weapons/models/ak47/weapon_rif_ak47.vmdl`
/// → `weapon_rif_ak47`), which Source2Viewer puts before each mesh name.
fn model_stem(model: &str) -> &str {
    let file = model.rsplit('/').next().unwrap_or(model);
    file.strip_suffix(".vmdl").unwrap_or(file)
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
    /// Weapon numbers held in the demo ([`sightline_demo::weapon`]).
    pub weapons: BTreeSet<u8>,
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

    /// The CLI's arguments for one model (module docs); `clips` for an
    /// agent, not for a weapon.
    pub fn args(&self, model: &str, out: &Path, clips: bool) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            "-i".into(),
            self.pak().into(),
            "-f".into(),
            format!("{model}_c").into(),
            "-o".into(),
            out.into(),
            "--gltf_export_format".into(),
            "glb".into(),
        ];
        if clips {
            args.push("--gltf_animation_list".into());
            args.push(locomotion::clip_list().into());
        }
        args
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
        let roots = items::parse(&text).context("reading the item list")?;
        let list = Agents::from_roots(&roots).context("reading the item list")?;
        let weapon_list = Weapons::from_roots(&roots);

        // Model path -> where its glb goes, relative to the models folder.
        let mut wanted: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
        let mut rel_of = |model: &str| -> Option<PathBuf> {
            wanted
                .entry(model.to_string())
                .or_insert_with(|| model_rel_path(model).map(|r| self.build_dir().join(r)))
                .clone()
        };
        let mut out = AgentModels {
            models_dir: self.models_dir.clone(),
            pak: self.pak(),
            ..AgentModels::default()
        };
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
        let mut weapon_models = BTreeSet::new();
        for &code in &self.weapons {
            let items: Vec<String> = [Team::T, Team::Ct]
                .into_iter()
                .filter_map(|team| weapon_item(code, team))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            for item in items {
                let Some(model) = weapon_list.model(&item) else {
                    info!("player models: no model for {item}");
                    continue;
                };
                let Some(rel) = rel_of(model) else {
                    warn!("player models: odd model path {model:?}");
                    continue;
                };
                out.weapons.insert(item, asset_path(&rel));
                weapon_models.insert(model.to_string());
            }
        }
        for model in &weapon_models {
            match weapon_meshes(&vpk, model) {
                Ok(names) if !names.is_empty() => out.drawn.extend(names),
                Ok(_) => {
                    warn!("player models: {model}: no embedded default meshes; drawing all");
                    out.draw_all.insert(model_stem(model).to_string());
                }
                Err(e) => {
                    warn!("player models: {model}: {e:#}; drawing all its meshes");
                    out.draw_all.insert(model_stem(model).to_string());
                }
            }
        }

        for (model, rel) in &wanted {
            let Some(rel) = rel.as_ref().filter(|_| !weapon_models.contains(model)) else {
                continue;
            };
            match read_model(&vpk, model) {
                Ok(m) => {
                    out.hitboxes.insert(asset_path(rel), m.hitboxes);
                }
                Err(e) => warn!("player models: {model}: {e:#}; a plain shadow"),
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
            shared.progress.set_total(missing.len());
            export_each(&missing, &work, &shared.cancel, |(model, rel)| {
                let clips = !weapon_models.contains(model);
                match self.export_one(&cli, model, rel, &work, shared, clips) {
                    Ok(()) => out.exported += 1,
                    Err(e) => {
                        warn!("player models: {model}: {e:#}");
                        out.failed.push((model.clone(), format!("{e:#}")));
                        failed.insert(asset_path(rel));
                    }
                }
                shared.progress.tick();
            })?;
        }
        out.by_agent.retain(|_, p| !failed.contains(p));
        out.team_default.retain(|_, p| !failed.contains(p));
        out.weapons.retain(|_, p| !failed.contains(p));
        Ok(out)
    }

    fn export_one(
        &self,
        cli: &Path,
        model: &str,
        rel: &Path,
        work: &Path,
        shared: &Arc<Shared>,
        clips: bool,
    ) -> Result<()> {
        if work.exists() {
            std::fs::remove_dir_all(work)
                .with_context(|| format!("removing an old {}", work.display()))?;
        }
        // Same disk rule as the map import: the reserve free to start, the
        // floor kept while the CLI runs (stopped like Cancel under it).
        crate::collision_export::check_start_on(&self.models_dir, None)
            .map_err(|why| anyhow::anyhow!(why))?;
        std::fs::create_dir_all(work).with_context(|| format!("creating {}", work.display()))?;
        let name = rel.file_name().context("a model has a file name")?;
        let made = work.join(name);
        map_import::run_cli_watching(
            cli,
            self.args(model, &made, clips),
            work,
            shared,
            Some((&self.models_dir, crate::collision_export::FLOOR)),
        )?;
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
    /// Cancelled runs whose thread hasn't finished yet: it is still removing
    /// its scratch folder or reaping its CLI. Kept so closing waits for them
    /// and a new run doesn't start in the same folder.
    retiring: Vec<Running>,
    /// A run waiting for `retiring` to empty.
    queued: Option<ExportJob>,
    /// Models still loading or spawning (drawn as capsules meanwhile).
    pending: usize,
}

type Outcome = Mutex<Option<Result<AgentModels, String>>>;

fn outcome_slot(m: &Outcome) -> &Outcome {
    m
}

struct Running {
    started: Instant,
    shared: Arc<Shared>,
    outcome: Arc<Outcome>,
}

impl PlayerModels {
    /// Exporting (or waiting to, or a cancelled run still cleaning up), or a
    /// model is still loading or spawning.
    pub fn is_working(&self) -> bool {
        self.exporting() || self.queued.is_some() || self.pending > 0
    }

    /// Models still loading or spawning.
    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Last line the CLI printed, for the UI.
    pub fn last_line(&self) -> Option<String> {
        self.running.as_ref().and_then(|r| r.shared.last_line())
    }

    /// Models exported of those missing, while a run is going. Both 0 until
    /// the run has worked out what's missing.
    pub fn progress(&self) -> (usize, usize) {
        self.running
            .as_ref()
            .map_or((0, 0), |r| r.shared.progress.get())
    }

    /// How long the run has been going.
    pub fn elapsed(&self) -> Option<std::time::Duration> {
        self.running.as_ref().map(|r| r.started.elapsed())
    }

    pub fn cancelling(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.shared.cancel.load(Ordering::Relaxed))
    }

    pub fn cancel(&self) {
        if let Some(r) = &self.running {
            r.shared.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Cancels the current run (a new demo opened) and keeps it in
    /// `retiring` until its thread has published, which it does only after
    /// removing its scratch folder and reaping its CLI. A run still waiting
    /// to start is dropped.
    fn retire(&mut self) {
        self.cancel();
        if let Some(r) = self.running.take() {
            self.retiring.push(r);
        }
        self.queued = None;
    }

    /// Forgets the retired runs that have finished; true when none is left.
    fn reap(&mut self) -> bool {
        self.retiring
            .retain(|r| map_import::lock_tolerant(&r.outcome).is_none());
        self.retiring.is_empty()
    }

    /// A model export or its cleanup is going: its CLI may still be running,
    /// so closing now would orphan it and leave its scratch folder behind.
    pub fn exporting(&self) -> bool {
        self.running.is_some()
            || self
                .retiring
                .iter()
                .any(|r| map_import::lock_tolerant(&r.outcome).is_none())
    }

    /// `job` back when it may start now, or `None` when it waits for a
    /// cancelled run to finish ([`Self::next_queued`] starts it then).
    fn start_or_queue(&mut self, job: ExportJob) -> Option<ExportJob> {
        if self.reap() {
            Some(job)
        } else {
            self.queued = Some(job);
            self.state = ModelsState::Working;
            None
        }
    }

    /// The waiting job, once every cancelled run has finished.
    fn next_queued(&mut self) -> Option<ExportJob> {
        if self.reap() {
            self.queued.take()
        } else {
            None
        }
    }
}

/// Removes a run's scratch folder when dropped, so it goes on every way out
/// of the run: done, cancelled, an error or a panic.
struct Scratch<'a>(&'a Path);

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        if self.0.exists()
            && let Err(e) = std::fs::remove_dir_all(self.0)
        {
            warn!("player models: could not remove {}: {e}", self.0.display());
        }
    }
}

/// Runs `one` on each item until `cancel` is set (then `Err("cancelled")`),
/// and removes `work`, the run's scratch folder, however it ends.
fn export_each<T>(
    items: impl IntoIterator<Item = T>,
    work: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    mut one: impl FnMut(T),
) -> Result<()> {
    let _scratch = Scratch(work);
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        one(item);
    }
    Ok(())
}

fn read_model(vpk: &Vpk, model: &str) -> Result<Model> {
    let bytes = vpk
        .read(&format!("{model}_c"))
        .with_context(|| format!("reading {model}_c"))?
        .with_context(|| format!("{model}_c is not in pak01_dir.vpk"))?;
    Model::parse(&bytes).with_context(|| format!("reading {model}_c"))
}

/// The glb mesh names (`<stem>.<mesh>`) of a weapon model's embedded
/// meshes that Source2Viewer exports and that are in the default mesh
/// groups.
fn weapon_meshes(vpk: &Vpk, model: &str) -> Result<Vec<String>> {
    let parsed = read_model(vpk, model)?;
    let stem = model_stem(model);
    Ok(parsed
        .exported_meshes()
        .filter(|m| parsed.is_mesh_in_default_groups(m.index))
        .filter_map(|m| match &m.kind {
            MeshKind::Embedded { name, .. } => Some(format!("{stem}.{name}")),
            MeshKind::Reference(_) => None,
        })
        .collect())
}

fn prepare(
    cfg: &crate::config::Config,
    agents: BTreeSet<u16>,
    weapons: BTreeSet<u8>,
) -> Result<ExportJob> {
    let models_dir = cfg
        .models_dir
        .clone()
        .context("no models folder: set models_dir in a --config file")?;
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
        weapons,
    };
    if !job.pak().is_file() {
        bail!("{} not found", job.pak().display());
    }
    Ok(job)
}

/// A demo just loaded: find its agents' models on a background thread. A
/// run still going for the previous demo is cancelled and kept until it has
/// cleaned up; the new run waits for it ([`PlayerModels::start_or_queue`]).
fn start_for_demo(
    cfg: Res<AppConfig>,
    timeline: Res<DemoTimeline>,
    mut models: ResMut<PlayerModels>,
) {
    models.retire();
    let job = match prepare(&cfg.0, timeline.0.agents(), timeline.0.weapons()) {
        Ok(job) => job,
        Err(e) => {
            info!("player models: none ({e:#})");
            models.state = ModelsState::Failed(format!("{e:#}"));
            return;
        }
    };
    if let Some(job) = models.start_or_queue(job) {
        spawn_run(&mut models, job);
    }
}

/// Starts `job` on its own thread.
fn spawn_run(models: &mut PlayerModels, job: ExportJob) {
    let shared = Arc::new(Shared::default());
    let outcome = Arc::new(Mutex::new(None));
    let thread_shared = Arc::clone(&shared);
    // A result is published on every way out, a panic included, so the run
    // never stays "working" for good.
    let done = map_import::Completion::new(Arc::clone(&outcome), outcome_slot, "the player models");
    let spawned = std::thread::Builder::new()
        .name("player-models".into())
        .spawn(move || {
            let out = job.run(&thread_shared).map_err(|e| format!("{e:#}"));
            done.finish(out);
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
    // Read first, so a quiet frame doesn't mark the resource changed.
    if (!models.retiring.is_empty() || models.queued.is_some())
        && let Some(job) = models.next_queued()
    {
        spawn_run(&mut models, job);
    }
    let Some(r) = &models.running else {
        return;
    };
    let Some(outcome) = map_import::lock_tolerant(&r.outcome).take() else {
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
// spawned, or if it can't load, the capsule stays. The weapon held is a
// second scene, a child of the model's `wpn` bone ([`WeaponModel`]).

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
    /// Per [`Clip::slot`]: the clip's node and asset, if the model has it.
    nodes: Vec<Option<(AnimationNodeIndex, Handle<AnimationClip>)>>,
}

impl Clips {
    fn new(gltf: &Gltf, graphs: &mut Assets<AnimationGraph>) -> Self {
        let mut graph = AnimationGraph::new();
        let root = graph.root;
        let nodes: Vec<_> = Clip::all()
            .map(|c| {
                let name = clip_name(gltf.named_animations.keys().map(|k| &**k), &c.name())?;
                let handle = gltf.named_animations.get(name)?.clone();
                Some((graph.add_clip(handle.clone(), 1.0, root), handle))
            })
            .collect();
        let missing = nodes.iter().filter(|n| n.is_none()).count();
        if missing > 0 {
            warn!(
                "player models: a model lacks {missing} of its clips; those fall back to idle or rifle"
            );
        }
        Self {
            graph: graphs.add(graph),
            nodes,
        }
    }

    /// The clip, else its hold's idle (standing or crouched), else the
    /// same with the rifle clips, else none (unposed).
    fn get(&self, clip: Clip) -> Option<(usize, &(AnimationNodeIndex, Handle<AnimationClip>))> {
        fallbacks(clip)
            .into_iter()
            .find_map(|c| Some((c.slot(), self.nodes.get(c.slot())?.as_ref()?)))
    }
}

/// The clips tried, in order, for `clip` ([`Clips::get`]).
fn fallbacks(clip: Clip) -> [Clip; 5] {
    let idle = Motion::Idle {
        crouched: clip.motion.crouched(),
    };
    let rifle = locomotion::Hold::Rifle;
    [
        clip,
        Clip {
            motion: idle,
            ..clip
        },
        Clip {
            hold: rifle,
            ..clip
        },
        Clip {
            hold: rifle,
            motion: idle,
        },
        Clip {
            hold: rifle,
            motion: Motion::Idle { crouched: false },
        },
    ]
}

#[derive(Component)]
struct PlayerModel {
    player: u16,
    path: String,
    team: Team,
    gltf: Handle<Gltf>,
    rig: Rig,
    /// Which clip ([`Clip::slot`]) is playing, once one is.
    playing: Option<usize>,
    /// The weapon's model path and its [`WeaponModel`] entity.
    weapon: Option<(String, Entity)>,
}

enum Rig {
    /// The glb is loading.
    Loading,
    /// The scene is spawning.
    Spawning(Clips),
    /// Spawned: the entities with an `AnimationPlayer`, and the `wpn`
    /// bone the weapon hangs from.
    Ready {
        clips: Clips,
        players: Vec<Entity>,
        wpn: Option<Entity>,
    },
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
            commands.entity(e).try_despawn();
        }
        cache.broken.clear();
        models.pending = 0;
        return;
    };
    let agents = Arc::clone(agents);
    let mut pending = 0;
    // Models despawned this frame: the query below still lists them (the
    // commands apply after the system), and a scene queued onto one would
    // be an insert into a despawned entity, which panics.
    let mut dropped = Vec::new();

    demo.0.players_at(playback.tick, &mut poses);
    for pose in poses.iter().filter(|p| p.alive) {
        let want = agents.usable_for(pose.agent, pose.team, |p| cache.broken.contains(p));
        let have = spawned.iter().find(|(_, m)| m.player == pose.player);
        if let Some((e, m)) = have {
            if want == Some(m.path.as_str()) && m.team == pose.team {
                continue;
            }
            commands.entity(e).try_despawn();
            dropped.push(e);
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
                weapon: None,
            },
            Transform::default(),
            Visibility::Hidden,
        ));
        pending += 1;
    }

    for (e, mut m) in &mut spawned {
        if dropped.contains(&e) {
            continue;
        }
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
                commands.entity(e).try_despawn();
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
            commands.entity(e).try_despawn();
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
        // `try_insert`: never a panic if the entity went some other way.
        commands.entity(e).try_insert(WorldAssetRoot(scene));
        pending += 1;
    }
    models.pending = pending;
}

/// What `rig_model` changes on each mesh of a spawned model.
type MeshParts = (
    Option<&'static GltfMeshName>,
    Option<&'static crate::model_textures::ModelPrimitive>,
    &'static mut Visibility,
);

/// A model's scene has spawned: hide all but the body and gloves, paint
/// them (their textures, else team colours) and hand the clips to its
/// animation players.
#[allow(clippy::too_many_arguments)]
fn rig_model(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    assets: Res<Assets3d>,
    textures: Res<crate::model_textures::ModelTextures>,
    view: Res<crate::scene::SceneView>,
    player_models: Res<PlayerModels>,
    mut models: Query<&mut PlayerModel>,
    children: Query<&Children>,
    mut meshes: Query<MeshParts, With<Mesh3d>>,
    animated: Query<(), With<AnimationPlayer>>,
    names: Query<&Name>,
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
    let mut wpn = None;
    let mut bones = HashMap::new();
    for e in children.iter_descendants(root) {
        if let Ok(name) = names.get(e) {
            // The agent's own skeleton comes before those of what it can hold.
            bones.entry(name.to_ascii_lowercase()).or_insert(e);
        }
        if wpn.is_none() && names.get(e).is_ok_and(|n| n.as_str() == WPN_BONE) {
            wpn = Some(e);
        }
        if let Ok((name, prim, mut vis)) = meshes.get_mut(e) {
            if let Some(name) = name.filter(|n| keep_mesh(&n.0)) {
                crate::model_textures::chosen(
                    view.textures,
                    &textures,
                    &name.0,
                    prim.map(|p| p.primitive),
                    &paint,
                )
                .put_on(&mut commands, e);
                commands.entity(e).try_insert((
                    crate::model_textures::TeamPaint(paint.clone()),
                    crate::model_textures::LitWith(root),
                ));
            } else {
                *vis = Visibility::Hidden;
            }
        }
        if animated.contains(e) {
            commands
                .entity(e)
                .try_insert(AnimationGraphHandle(clips.graph.clone()));
            players.push(e);
        }
    }
    if wpn.is_none() {
        warn!(
            "player models: {} has no {WPN_BONE} bone; no weapon",
            model.path
        );
    }
    let hitboxes = match &player_models.state {
        ModelsState::Ready(agents) => agents.hitboxes.get(&model.path),
        _ => None,
    };
    let thrown = body_rods(hitboxes.map_or(&[], Vec::as_slice), root, &bones);
    commands.entity(root).try_insert(thrown);
    model.rig = Rig::Ready {
        clips,
        players,
        wpn,
    };
}

/// What of a player throws a shadow: the hitboxes on the model's bones, or
/// the hull where the model has none. `bones` are by their names in small
/// letters, as a hitbox writes `arm_upper_l` for the bone `arm_upper_L`.
/// Source2Viewer writes a bone's space as it is in the game, in metres.
fn body_rods(hitboxes: &[Hitbox], root: Entity, bones: &HashMap<String, Entity>) -> Throws {
    let len = |units: f64| coords::source_len_to_world(units) as f32;
    let rods: Vec<_> = hitboxes
        .iter()
        .filter_map(|h| {
            let rod = Rod {
                ends: h.ends.map(|e| Vec3::from_array(e.map(|c| len(c.into())))),
                radius: len(h.radius.into()),
            };
            Some((*bones.get(&h.bone.to_ascii_lowercase())?, rod))
        })
        .collect();
    if !rods.is_empty() {
        return Throws(rods);
    }
    let radius = len(HULL_RADIUS);
    let ends = [radius, len(HULL_HEIGHT) - radius].map(|y| Vec3::Y * y);
    Throws(vec![(root, Rod { ends, radius })])
}

/// The player model's bone the weapon is held by, and the weapon model's
/// node that goes on it (research §19.10).
const WPN_BONE: &str = "wpn";
const WEAPON_NODE: &str = "weapon";

/// A weapon in a player's hand: a child of the player model's `wpn` bone.
/// Hidden until [`rig_weapon`] has placed it.
#[derive(Component)]
struct WeaponModel {
    path: String,
    team: Team,
    /// The player model holding it.
    held_by: Entity,
    gltf: Handle<Gltf>,
    /// The scene has been asked for.
    spawning: bool,
}

/// Give each ready model the weapon its player holds at the playhead:
/// swap it when the weapon changes, start its scene once the glb loads.
#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn sync_weapons(
    mut commands: Commands,
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    mut models: ResMut<PlayerModels>,
    mut cache: ResMut<ModelCache>,
    asset_server: Res<AssetServer>,
    gltfs: Res<Assets<Gltf>>,
    mut poses: Local<Vec<PlayerPose>>,
    mut players: Query<(Entity, &mut PlayerModel)>,
    mut weapons: Query<(Entity, &mut WeaponModel)>,
) {
    let ModelsState::Ready(agents) = &models.state else {
        return;
    };
    let agents = Arc::clone(agents);
    // Weapons dropped this frame (the player switched): the query below
    // still lists them until the commands apply, and starting a scene on
    // one queued an insert after its despawn, a panic (owner, 2026-12-05:
    // scrubbing the timeline crashed when a weapon changed as its glb
    // finished loading).
    let mut dropped = Vec::new();
    demo.0.players_at(playback.tick, &mut poses);
    for (held_by, mut model) in &mut players {
        let Rig::Ready {
            wpn: Some(bone), ..
        } = model.rig
        else {
            continue;
        };
        let Some(pose) = poses.iter().find(|p| p.player == model.player && p.alive) else {
            continue;
        };
        let want = agents
            .weapon_for(pose.weapon, model.team)
            .filter(|p| !cache.broken.contains(*p));
        if want == model.weapon.as_ref().map(|(p, _)| p.as_str()) {
            continue;
        }
        if let Some((_, e)) = model.weapon.take() {
            commands.entity(e).try_despawn();
            dropped.push(e);
        }
        let Some(path) = want else {
            continue;
        };
        let gltf = cache
            .gltf
            .entry(path.to_string())
            .or_insert_with(|| asset_server.load::<Gltf>(path.to_string()))
            .clone();
        let e = commands
            .spawn((
                WeaponModel {
                    path: path.to_string(),
                    team: model.team,
                    held_by,
                    gltf,
                    spawning: false,
                },
                Transform::default(),
                Visibility::Hidden,
                ChildOf(bone),
            ))
            .id();
        model.weapon = Some((path.to_string(), e));
    }

    let mut pending = 0;
    for (e, mut w) in &mut weapons {
        if w.spawning || dropped.contains(&e) {
            continue;
        }
        let Some(gltf) = gltfs.get(&w.gltf) else {
            if let LoadState::Failed(err) = asset_server.load_state(&w.gltf) {
                // Its player drops it next frame (`want` is then none).
                warn!("player models: {} did not load: {err}", w.path);
                cache.broken.insert(w.path.clone());
                w.spawning = true;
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
            warn!("player models: {} has no scene", w.path);
            cache.broken.insert(w.path.clone());
            w.spawning = true;
            continue;
        };
        w.spawning = true;
        // `try_insert`: never a panic if the entity went some other way.
        commands.entity(e).try_insert(WorldAssetRoot(scene));
        pending += 1;
    }
    models.pending += pending;
}

/// What `rig_weapon` reads and changes on each mesh of a spawned weapon.
type WeaponParts = (
    &'static Mesh3d,
    Has<SkinnedMesh>,
    Option<&'static GltfMeshName>,
    Option<&'static crate::model_textures::ModelPrimitive>,
    &'static mut Visibility,
);

/// A weapon's scene has spawned: hide the meshes outside its default mesh
/// groups, paint the rest, and offset its root so that its `weapon` node
/// sits on the bone: root = inverse(`weapon` node relative to the root).
#[allow(clippy::too_many_arguments)]
fn rig_weapon(
    ready: On<WorldInstanceReady>,
    mut commands: Commands,
    assets: Res<Assets3d>,
    models: Res<PlayerModels>,
    textures: Res<crate::model_textures::ModelTextures>,
    view: Res<crate::scene::SceneView>,
    mut weapons: Query<(&WeaponModel, &mut Transform, &mut Visibility)>,
    children: Query<&Children>,
    mut meshes: Query<WeaponParts, (With<Mesh3d>, Without<WeaponModel>)>,
    nodes: Query<(&Transform, &ChildOf, Option<&Name>), Without<WeaponModel>>,
    shapes: Res<Assets<Mesh>>,
) {
    let root = ready.entity;
    let Ok((weapon, mut root_transform, mut root_vis)) = weapons.get_mut(root) else {
        return;
    };
    let ModelsState::Ready(agents) = &models.state else {
        return;
    };
    let paint = team_material(&assets, weapon.team);
    // A node relative to the root: its transform and its parents', up to (not
    // including) the root.
    let relative = |mut at: Entity| {
        let mut relative = Transform::IDENTITY;
        while at != root {
            let (t, parent, _) = nodes.get(at).ok()?;
            relative = t.mul_transform(relative);
            at = parent.parent();
        }
        Some(relative.to_matrix())
    };
    let mut corners = Vec::new();
    let mut node = None;
    for e in children.iter_descendants(root) {
        if node.is_none()
            && nodes
                .get(e)
                .is_ok_and(|(_, _, n)| n.is_some_and(|n| n.as_str() == WEAPON_NODE))
        {
            node = Some(e);
        }
        let Ok((shape, skinned, name, prim, mut vis)) = meshes.get_mut(e) else {
            continue;
        };
        match name.filter(|n| agents.draws(&n.0)) {
            Some(name) => {
                // A mesh with bones is in the root's space, wherever its node is.
                let at = if skinned { None } else { relative(e) }.unwrap_or_default();
                if let Some(VertexAttributeValues::Float32x3(all)) = shapes
                    .get(&shape.0)
                    .and_then(|m| m.attribute(Mesh::ATTRIBUTE_POSITION))
                {
                    corners.extend(all.iter().map(|p| at.transform_point3((*p).into())));
                }
                crate::model_textures::chosen(
                    view.textures,
                    &textures,
                    &name.0,
                    prim.map(|p| p.primitive),
                    &paint,
                )
                .put_on(&mut commands, e);
                commands.entity(e).try_insert((
                    crate::model_textures::TeamPaint(paint.clone()),
                    crate::model_textures::LitWith(weapon.held_by),
                ));
            }
            None => *vis = Visibility::Hidden,
        }
    }
    let Some(node) = node else {
        warn!(
            "player models: {} has no {WEAPON_NODE} node; not drawn",
            weapon.path
        );
        return;
    };
    let Some(relative) = relative(node) else {
        warn!("player models: {} has an odd node tree", weapon.path);
        return;
    };
    let rods = rods_of(&corners).into_iter().map(|r| (root, r));
    commands.entity(root).try_insert(Throws(rods.collect()));
    *root_transform = Transform::from_matrix(relative.inverse());
    *root_vis = Visibility::Inherited;
}

/// RenderLayers belong on individual mesh entities, including children added
/// after a model was first rigged. Only touch meshes whose layer changed.
#[allow(clippy::too_many_arguments)]
fn separate_subjects(
    mut commands: Commands,
    view: Res<crate::camera::PathView>,
    preview: Res<crate::key_preview::KeyPreview>,
    angles: Res<crate::ui::angles::Angles>,
    remote: Option<Res<crate::remote::RemoteHide>>,
    models: Query<(Entity, &PlayerModel)>,
    bodies: Query<(Entity, &PlayerBody)>,
    children: Query<&Children>,
    meshes: Query<Option<&bevy::camera::visibility::RenderLayers>, With<Mesh3d>>,
) {
    use bevy::camera::visibility::RenderLayers;
    let subjects = [
        view.inside_player(),
        preview.eyes,
        angles.eyes,
        remote.and_then(|r| r.0),
    ];
    let mut set = |entity, player| {
        let Ok(layers) = meshes.get(entity) else {
            return;
        };
        let layer = subjects
            .iter()
            .position(|p| *p == Some(player))
            .map_or(0, |n| n + 2);
        let desired = RenderLayers::layer(layer);
        if layers.map_or(layer != 0, |l| l != &desired) {
            commands.entity(entity).try_insert(desired);
        }
    };
    for (entity, body) in &bodies {
        set(entity, body.0);
    }
    for (root, model) in &models {
        for entity in children.iter_descendants(root) {
            set(entity, model.player);
        }
    }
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
) {
    demo.0.players_at(playback.tick, &mut poses);
    let seconds = demo.0.tick_rate().seconds(playback.tick);
    for (mut model, mut transform, mut vis) in &mut models {
        let PlayerModel {
            player: who,
            rig,
            playing,
            ..
        } = &mut *model;
        let pose = poses.iter().find(|p| p.player == *who && p.alive);
        let (Some(pose), Rig::Ready { clips, players, .. }) = (pose, &*rig) else {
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
        let wanted = Clip {
            hold: sightline_demo::weapon::hold(pose.weapon),
            motion: locomotion::choose(pose.velocity, pose.body_yaw, pose.crouched),
        };
        let clip = clips.get(wanted).map(|(slot, (node, handle))| {
            let duration = anim_clips
                .get(handle)
                .map_or(0.0, |c| f64::from(c.duration()));
            let shown = Clip::all().nth(slot).unwrap_or(wanted);
            let time = locomotion::clip_time(shown, pose.travelled, seconds, duration);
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

/// Why a living player is drawn as a capsule rather than a model, so a
/// user's log can say (owner, 2026-12-21: "the blue capsule bug").
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum CapsuleCause {
    /// No demo or no models folder.
    NoModels,
    /// The models are still being exported.
    Exporting,
    /// The whole export failed.
    ExportFailed(String),
    /// Not on T or CT, so there's no team default.
    NoTeam,
    /// Neither the player's agent item nor their team has a model.
    NoModel,
    /// The agent's model, and the team default if any, failed to load or
    /// to export (with why, when the export said).
    Broken(String),
    /// A model was asked for but its entity isn't there yet.
    NotSpawned,
    /// The model's glb is still loading.
    Loading,
    /// The model's scene is still spawning.
    Spawning,
}

impl CapsuleCause {
    /// Causes that normally pass within moments: logged only once they last.
    fn passing(&self) -> bool {
        matches!(
            self,
            Self::Exporting | Self::NotSpawned | Self::Loading | Self::Spawning
        )
    }

    fn describe(&self) -> String {
        match self {
            Self::NoModels => "player models are off (no demo or no models folder)".into(),
            Self::Exporting => "the models are still being exported".into(),
            Self::ExportFailed(why) => format!("the model export failed: {why}"),
            Self::NoTeam => "not on T or CT, so no team default".into(),
            Self::NoModel => "no model for the agent item and none for the team".into(),
            Self::Broken(why) => format!("the model didn't load: {why}"),
            Self::NotSpawned => "the model hasn't been placed yet".into(),
            Self::Loading => "the model is still loading".into(),
            Self::Spawning => "the model's scene is still spawning".into(),
        }
    }
}

/// Where a player's model entity stands, for [`capsule_cause`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RigStage {
    Loading,
    Spawning,
    Ready,
}

/// Why the living player wearing `agent` on `team` is a capsule, or `None`
/// when their model is drawn. `rig` is their model entity's stage, if any.
fn capsule_cause(
    state: &ModelsState,
    agent: u16,
    team: Team,
    broken: impl Fn(&str) -> bool,
    rig: Option<RigStage>,
) -> Option<CapsuleCause> {
    let agents = match state {
        ModelsState::Idle => return Some(CapsuleCause::NoModels),
        ModelsState::Working => return Some(CapsuleCause::Exporting),
        ModelsState::Failed(why) => return Some(CapsuleCause::ExportFailed(why.clone())),
        ModelsState::Ready(a) => a,
    };
    if agents.usable_for(agent, team, &broken).is_none() {
        let own = agents.by_agent.get(&agent);
        let default = side_of(team).and_then(|s| agents.team_default.get(&s));
        let tried: Vec<&String> = own.into_iter().chain(default).collect();
        if tried.is_empty() {
            return Some(if side_of(team).is_none() {
                CapsuleCause::NoTeam
            } else {
                CapsuleCause::NoModel
            });
        }
        let why = tried
            .iter()
            .map(|path| {
                let export = agents
                    .failed
                    .iter()
                    .find(|(m, _)| path.contains(m.strip_suffix(".vmdl").unwrap_or(m)))
                    .map_or(String::new(), |(_, e)| format!(" (export: {e})"));
                format!("{path}{export}")
            })
            .collect::<Vec<_>>()
            .join("; ");
        return Some(CapsuleCause::Broken(why));
    }
    match rig {
        None => Some(CapsuleCause::NotSpawned),
        Some(RigStage::Loading) => Some(CapsuleCause::Loading),
        Some(RigStage::Spawning) => Some(CapsuleCause::Spawning),
        Some(RigStage::Ready) => None,
    }
}

/// How long a passing cause must last before it is logged.
const CAPSULE_LOG_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// Log, once per player and cause at `info`, why a living player at the
/// playhead is drawn as a capsule: the player's index (never the name), the
/// agent item, and the reason.
fn log_capsules(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    models: Res<PlayerModels>,
    cache: Res<ModelCache>,
    spawned: Query<&PlayerModel>,
    mut poses: Local<Vec<PlayerPose>>,
    mut log: Local<CapsuleLog>,
) {
    let CapsuleLog { seen, logged } = &mut *log;
    if demo.is_changed() {
        seen.clear();
        logged.clear();
    }
    demo.0.players_at(playback.tick, &mut poses);
    let mut now_seen = HashMap::new();
    for pose in poses.iter().filter(|p| p.alive) {
        let rig = spawned
            .iter()
            .find(|m| m.player == pose.player)
            .map(|m| match m.rig {
                Rig::Loading => RigStage::Loading,
                Rig::Spawning(_) => RigStage::Spawning,
                Rig::Ready { .. } => RigStage::Ready,
            });
        let Some(cause) = capsule_cause(
            &models.state,
            pose.agent,
            pose.team,
            |p| cache.broken.contains(p),
            rig,
        ) else {
            continue;
        };
        let key = (pose.player, cause);
        let since = seen.get(&key).copied().unwrap_or_else(Instant::now);
        now_seen.insert(key.clone(), since);
        if logged.contains(&key) || (key.1.passing() && since.elapsed() < CAPSULE_LOG_AFTER) {
            continue;
        }
        info!(
            "player models: player {} (agent item {}, {:?}) is drawn as a capsule: {}",
            pose.player,
            pose.agent,
            pose.team,
            key.1.describe()
        );
        logged.insert(key);
    }
    *seen = now_seen;
}

/// [`log_capsules`]' memory: when each (player, cause) was first seen in a
/// row, and which were logged since the demo loaded.
#[derive(Default)]
struct CapsuleLog {
    seen: HashMap<(u16, CapsuleCause), Instant>,
    logged: HashSet<(u16, CapsuleCause)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_players_shadow_is_their_hitboxes_or_their_hull() {
        let mut world = bevy::prelude::World::new();
        let [root, leg] = [(); 2].map(|_| world.spawn_empty().id());
        let on = |bone: &str| Hitbox {
            bone: bone.into(),
            ends: [[0.0; 3], [100.0, 0.0, 0.0]],
            radius: 10.0,
        };
        let bones = HashMap::from([("leg_l".to_string(), leg)]);
        let Throws(rods) = body_rods(&[on("leg_L"), on("tail")], root, &bones);
        assert_eq!(rods.len(), 1);
        let (space, rod) = rods[0];
        assert_eq!(space, leg);
        assert!((rod.ends[1].x - 2.54).abs() < 1e-5 && (rod.radius - 0.254).abs() < 1e-5);
        // Feet on the floor, as tall as a player.
        let Throws(hull) = body_rods(&[on("tail")], root, &bones);
        let (space, rod) = hull[0];
        assert_eq!((hull.len(), space), (1, root));
        assert!((rod.ends[0].y - rod.radius).abs() < 1e-5);
        assert!((rod.ends[1].y + rod.radius - 72.0 * 0.0254).abs() < 1e-4);
    }
    use crate::test_dir::TestDir;

    #[test]
    fn each_capsule_has_a_cause() {
        let mut m = AgentModels::default();
        m.by_agent
            .insert(5108, "models://1-move2/characters/ct_agent.glb".into());
        m.team_default
            .insert(Side::Terrorist, "models://t_default.glb".into());
        m.failed
            .push(("characters/ct_agent.vmdl".into(), "the CLI stopped".into()));
        let ready = ModelsState::Ready(Arc::new(m));
        let none = |_: &str| false;
        let cause = |state: &ModelsState, agent, team, broken: &dyn Fn(&str) -> bool, rig| {
            capsule_cause(state, agent, team, broken, rig)
        };
        assert_eq!(
            cause(&ModelsState::Idle, 1, Team::T, &none, None),
            Some(CapsuleCause::NoModels)
        );
        assert_eq!(
            cause(&ModelsState::Working, 1, Team::T, &none, None),
            Some(CapsuleCause::Exporting)
        );
        assert_eq!(
            cause(&ModelsState::Failed("x".into()), 1, Team::T, &none, None),
            Some(CapsuleCause::ExportFailed("x".into()))
        );
        // Drawn: no cause.
        assert_eq!(
            cause(&ready, 5108, Team::Ct, &none, Some(RigStage::Ready)),
            None
        );
        // A CT with an unknown agent: no own model and no CT default.
        assert_eq!(
            cause(&ready, 1, Team::Ct, &none, None),
            Some(CapsuleCause::NoModel)
        );
        assert_eq!(
            cause(&ready, 1, Team::None, &none, None),
            Some(CapsuleCause::NoTeam)
        );
        // The agent's model is broken and the CT side has no default: the
        // path and the export's reason are named.
        let broken = |p: &str| p.contains("ct_agent");
        let Some(CapsuleCause::Broken(why)) = cause(&ready, 5108, Team::Ct, &broken, None) else {
            panic!("broken")
        };
        assert!(
            why.contains("ct_agent.glb") && why.contains("the CLI stopped"),
            "{why}"
        );
        // A model on its way.
        assert_eq!(
            cause(&ready, 5108, Team::Ct, &none, None),
            Some(CapsuleCause::NotSpawned)
        );
        assert_eq!(
            cause(&ready, 5108, Team::Ct, &none, Some(RigStage::Loading)),
            Some(CapsuleCause::Loading)
        );
        assert_eq!(
            cause(&ready, 1, Team::T, &none, Some(RigStage::Spawning)),
            Some(CapsuleCause::Spawning)
        );
        assert!(CapsuleCause::Loading.passing() && !CapsuleCause::NoModel.passing());
    }

    fn fake_job() -> ExportJob {
        ExportJob {
            models_dir: PathBuf::from("M"),
            game: PathBuf::from("G"),
            build: 1,
            cli: None,
            agents: BTreeSet::new(),
            weapons: BTreeSet::new(),
        }
    }

    fn fake_running() -> Running {
        Running {
            started: Instant::now(),
            shared: Arc::new(Shared::default()),
            outcome: Arc::new(Mutex::new(None)),
        }
    }

    #[test]
    fn a_cancelled_run_stays_tracked_until_it_has_cleaned_up() {
        let mut m = PlayerModels::default();
        // Nothing running: a new demo's run starts at once.
        assert!(m.start_or_queue(fake_job()).is_some());
        m.running = Some(fake_running());
        let old = m
            .running
            .as_ref()
            .map(|r| (Arc::clone(&r.shared), Arc::clone(&r.outcome)));
        let (shared, outcome) = old.unwrap();
        // A second demo opens: the first run is cancelled but still tracked,
        // so closing waits for it and its CLI isn't orphaned.
        m.retire();
        assert!(shared.cancel.load(Ordering::Relaxed));
        assert!(m.exporting(), "a cancelled run still cleaning up");
        // Its run waits: two runs never share the scratch folder.
        assert!(m.start_or_queue(fake_job()).is_none());
        assert!(m.is_working());
        assert!(m.next_queued().is_none());
        // A third demo replaces the waiting job, and still waits.
        m.retire();
        assert!(m.start_or_queue(fake_job()).is_none());
        assert!(m.next_queued().is_none());
        // The old thread publishes once its scratch folder is gone and its CLI
        // reaped: only then does the new run start.
        *map_import::lock_tolerant(&outcome) = Some(Err("cancelled".into()));
        assert!(m.next_queued().is_some());
        assert!(!m.exporting());
        assert!(m.next_queued().is_none(), "started once");

        // A cancelled run with nothing waiting after it (the next demo's
        // models couldn't be prepared) stops blocking once it has finished,
        // and a screenshot waits for it until then.
        let mut m = PlayerModels {
            running: Some(fake_running()),
            ..Default::default()
        };
        let outcome = Arc::clone(&m.running.as_ref().unwrap().outcome);
        m.retire();
        assert!(m.exporting() && m.is_working());
        *map_import::lock_tolerant(&outcome) = Some(Err("cancelled".into()));
        assert!(!m.exporting() && !m.is_working());
    }

    #[test]
    fn the_scratch_folder_is_removed_on_every_way_out() {
        use std::sync::atomic::AtomicBool;
        let root = TestDir::new("models-scratch");
        let work = root.join(".export");
        let make = |w: &Path| std::fs::create_dir_all(w.join("x")).unwrap();
        // Done.
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        export_each([1, 2], &work, &cancel, |_| {
            make(&work);
            seen += 1;
        })
        .unwrap();
        assert_eq!(seen, 2);
        assert!(!work.exists(), "after a whole run");
        // Cancelled part way.
        let mut seen = 0;
        let r = export_each([1, 2, 3], &work, &cancel, |_| {
            make(&work);
            seen += 1;
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(seen, 1);
        assert!(format!("{:#}", r.unwrap_err()).contains("cancelled"));
        assert!(!work.exists(), "after a cancel");
        // A panic.
        let cancel = AtomicBool::new(false);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            export_each([1], &work, &cancel, |_| {
                make(&work);
                panic!("boom");
            })
        }));
        assert!(r.is_err());
        assert!(!work.exists(), "after a panic");
        let _ = std::fs::remove_dir_all(&root);
    }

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
        // A broken agent model falls back to the team's default, not
        // straight to a capsule.
        let broken = |p: &str| p == "models://own.glb";
        assert_eq!(m.usable_for(5108, Team::T, broken), Some("models://t.glb"));
        assert_eq!(m.usable_for(5108, Team::Ct, broken), None);
        let all = |_: &str| true;
        assert_eq!(m.usable_for(4000, Team::T, all), None);
    }

    #[test]
    fn the_job_exports_from_pak01_with_the_clips() {
        let job = ExportJob {
            models_dir: PathBuf::from("M"),
            game: PathBuf::from("G"),
            build: 14_123,
            cli: None,
            agents: BTreeSet::new(),
            weapons: BTreeSet::new(),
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
            .args("agents/models/x/x.vmdl", &out, true)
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
        // Weapons have no clips of their own.
        let args: Vec<String> = job
            .args("weapons/models/ak47/weapon_rif_ak47.vmdl", &out, false)
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!args.iter().any(|a| a == "--gltf_animation_list"));
        assert_eq!(args[3], "weapons/models/ak47/weapon_rif_ak47.vmdl_c");
    }

    #[test]
    fn knives_are_the_teams_default() {
        use sightline_demo::weapon::{NO_WEAPON, weapon_code};
        let knife = weapon_code(Some("knife_karambit"));
        assert_eq!(weapon_item(knife, Team::T).as_deref(), Some(KNIFE_T));
        assert_eq!(weapon_item(knife, Team::Ct).as_deref(), Some(KNIFE_CT));
        assert_eq!(
            weapon_item(weapon_code(Some("ak47")), Team::Ct).as_deref(),
            Some("weapon_ak47")
        );
        assert_eq!(
            weapon_item(weapon_code(Some("incendiary")), Team::Ct).as_deref(),
            Some("weapon_incgrenade")
        );
        assert_eq!(weapon_item(NO_WEAPON, Team::T), None);

        let mut agents = AgentModels::default();
        agents
            .weapons
            .insert(KNIFE_T.into(), "models://t_knife.glb".into());
        assert_eq!(
            agents.weapon_for(knife, Team::T),
            Some("models://t_knife.glb")
        );
        assert_eq!(agents.weapon_for(knife, Team::Ct), None);
    }

    #[test]
    fn weapons_draw_their_default_mesh_groups() {
        let mut agents = AgentModels::default();
        agents.drawn.insert("weapon_rif_ak47.body_hd".into());
        agents.draw_all.insert("weapon_pist_glock18".into());
        assert!(agents.draws("weapon_rif_ak47.body_hd"));
        assert!(!agents.draws("weapon_rif_ak47.body_legacy"));
        assert!(agents.draws("weapon_pist_glock18.anything"));
        assert!(agents.draws("ctm_sas.thirdperson_body"));
        assert!(!agents.draws("ctm_sas.firstperson_sleeves"));
        assert_eq!(
            model_stem("weapons/models/ak47/weapon_rif_ak47.vmdl"),
            "weapon_rif_ak47"
        );
    }

    #[test]
    fn clips_fall_back_to_idle_then_rifle() {
        let walk = Motion::all()
            .find(|m| !matches!(m, Motion::Idle { .. }) && !m.crouched())
            .expect("a standing move");
        let clip = Clip {
            hold: locomotion::Hold::Pistol,
            motion: walk,
        };
        let f = fallbacks(clip);
        assert_eq!(f[0], clip);
        assert_eq!(f[1].hold, locomotion::Hold::Pistol);
        assert_eq!(f[1].motion, Motion::Idle { crouched: false });
        assert_eq!(f[2].hold, locomotion::Hold::Rifle);
        assert_eq!(f[2].motion, walk);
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
