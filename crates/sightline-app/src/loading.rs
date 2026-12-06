//! What Sightline is doing after a demo opens, and the prompt for a missing
//! map.
//!
//! **The loading panel.** A demo goes through five steps: read the demo, find
//! and load the map, read the map's textures, export and load the player
//! models, read the models' textures. [`steps`] turns plain snapshots of the
//! loaders' state ([`Inputs`]) into one [`Step`] each (waiting, running with a
//! detail and maybe a fraction, done, skipped or failed with a reason and a
//! [`Fix`]), so the rules are unit tested without Bevy. While the demo parses
//! (awpy reports no percentage) a centred card shows a spinner and the elapsed
//! time. After
//! it, a small card in the viewport's top-right corner ticks the steps off. It
//! stays while a step runs or has failed, holds [`HOLD`] seconds once every
//! step is done or skipped, then fades over [`FADE`] (gone at once with
//! Reduce motion). A status-bar chip, `Loading k of n`, opens it again.
//!
//! The bars are real where the loader knows its total: models exported of
//! those missing (`player_models`), model files read (`model_textures`), and
//! for the map's textures meshes resolved of the glb's meshes (the number of
//! textures isn't known until they are resolved). The map import shows its
//! stage, time and memory against `map_import::MEMORY_CAP` as text.
//!
//! **The missing-map prompt.** A loaded demo whose map isn't in the map folder
//! (`MapStatus::NotFound` or `NotConfigured`) gets a centred card: Import from
//! CS2, Choose a .glb… (copied into the map folder, because `map://` is fixed
//! at startup, then `ReloadMap`), Open map folder, Use grid for now (remembered
//! for the session, per map name). "Remember my choice" saves
//! `UserSettings::missing_map`. [`missing_map_action`] decides, as a pure
//! function, whether to ask, start the import by itself (`missing_map =
//! Import`, once per map name, and only when the CLI and CS2 are there) or do
//! nothing: never for `--screenshot`, headless renders (`quiet`), `--import-map`
//! (which `map_import` runs), while the tour's Get map step shows, while an
//! import, a copy or a reload is going, or after the grid was chosen.
//! Sightline never downloads Source2Viewer-CLI.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::egui;
use sightline_demo::Timeline;
use sightline_hlae::launch::Installs;
use sightline_hlae::patch::PatchCheck;

use crate::config::Config;
use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::files::{AppCommand, PickFor};
use crate::map_import::{self, MEMORY_CAP, MapImport, gib, valid_map_name};
use crate::map_textures::{MapTextures, TextureState};
use crate::menu::{Chip, SettingsPage, Shell, Toasts, Windows};
use crate::model_textures::{ModelTextureState, ModelTextures};
use crate::onboarding::Tour;
use crate::player_models::{ModelsState, PlayerModels};
use crate::scene::{MapStatus, ReloadMap};
use crate::settings::{MissingMap, UserSettingsFile};
use crate::theme;
use crate::widgets;

/// Seconds the corner card stays once everything is done.
pub const HOLD: f64 = 2.0;
/// Seconds it takes to fade out after that.
pub const FADE: f64 = 0.6;
/// How long "loading the map" shows after an import or a copy finished, while
/// the scene picks the new file up, seconds.
const RELOAD_WINDOW: Duration = Duration::from_secs(3);
/// How often the "can the import run?" check is repeated while it is asked.
const CHECK_EVERY: Duration = Duration::from_secs(3);

pub struct LoadingPlugin {
    /// No loading UI and no prompts: `--screenshot` and headless renders.
    pub quiet: bool,
}

impl Plugin for LoadingPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(LoadingUi {
            quiet: self.quiet,
            ..default()
        })
        .add_systems(Update, update);
    }
}

/// Whether a run is unattended: a screenshot or a headless render never
/// shows the loading UI and never asks or starts anything by itself.
pub fn quiet(screenshot: bool, render: bool, render_all: bool) -> bool {
    screenshot || render || render_all
}

// Progress counters, shared with the loader threads.

/// Items done of items to do, written by a loader thread and read by the UI.
#[derive(Debug, Default)]
pub struct Counter {
    done: AtomicUsize,
    total: AtomicUsize,
}

impl Counter {
    pub fn set_total(&self, total: usize) {
        self.total.store(total, Ordering::Relaxed);
    }

    pub fn tick(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    /// (done, total). Both 0 until the loader knows what it has to do.
    pub fn get(&self) -> (usize, usize) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
}

// The steps.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Demo,
    Map,
    MapTextures,
    Models,
    ModelTextures,
}

impl Part {
    pub fn label(self) -> &'static str {
        match self {
            Self::Demo => "Read demo",
            Self::Map => "Map",
            Self::MapTextures => "Map textures",
            Self::Models => "Player models",
            Self::ModelTextures => "Model textures",
        }
    }
}

/// Where the Fix button of a failed step goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    Chip(Chip),
    Settings(SettingsPage),
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chip(Chip::Map) => "Map options",
            Self::Chip(Chip::Demo) => "Details",
            Self::Settings(_) => "Set paths",
        }
    }
}

/// What a running step can be stopped with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancel {
    Import,
    Models,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    Waiting,
    Running {
        /// 0..=1 when the loader knows its total.
        fraction: Option<f32>,
        detail: String,
        /// The last line the export tool printed.
        line: Option<String>,
        cancel: Option<Cancel>,
    },
    Done(String),
    Skipped(&'static str),
    Failed {
        reason: String,
        fix: Option<Fix>,
    },
}

impl Progress {
    /// Nothing more to wait for: done or deliberately skipped.
    pub fn complete(&self) -> bool {
        matches!(self, Self::Done(_) | Self::Skipped(_))
    }

    /// Still to happen.
    pub fn active(&self) -> bool {
        matches!(self, Self::Waiting | Self::Running { .. })
    }

    fn running(detail: impl Into<String>) -> Self {
        Self::Running {
            fraction: None,
            detail: detail.into(),
            line: None,
            cancel: None,
        }
    }

    fn counted(done: usize, total: usize, what: &str) -> Self {
        Self::Running {
            fraction: (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0)),
            detail: if total > 0 {
                format!("{done} of {total} {what}")
            } else {
                "starting".to_owned()
            },
            line: None,
            cancel: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub part: Part,
    pub progress: Progress,
}

// Snapshots of the loaders' states, so `steps` needs no Bevy.

#[derive(Clone, Debug, Default, PartialEq)]
pub enum DemoSnap {
    #[default]
    None,
    Parsing {
        secs: u64,
    },
    Failed(String),
    Ready,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum MapSnap {
    /// No map looked up yet (or a status left over from another demo).
    #[default]
    None,
    NotConfigured,
    NotFound,
    Loading,
    Loaded,
    Failed(String),
}

/// What is being done about a missing map.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum MapWork {
    #[default]
    None,
    Import {
        secs: u64,
        peak: u64,
        line: Option<String>,
        cancelling: bool,
    },
    Copy,
    /// An import or copy just finished; the scene is picking the file up.
    Reload,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TexSnap {
    #[default]
    Idle,
    Reading {
        done: usize,
        total: usize,
    },
    Ready {
        textured: usize,
        primitives: usize,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ModelsSnap {
    #[default]
    Idle,
    Working {
        done: usize,
        total: usize,
        secs: u64,
        line: Option<String>,
        cancelling: bool,
    },
    Ready {
        exported: usize,
        failed: usize,
        pending: usize,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    pub demo: DemoSnap,
    pub map: MapSnap,
    pub work: MapWork,
    /// The grid was chosen (for now, or by the `missing_map` setting).
    pub grid: bool,
    pub textures_on: bool,
    pub tex: TexSnap,
    pub models: ModelsSnap,
    pub model_tex: TexSnap,
}

fn secs_text(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} s")
    } else {
        format!("{} min {} s", secs / 60, secs % 60)
    }
}

/// The five steps, in order.
pub fn steps(i: &Inputs) -> Vec<Step> {
    let demo = match &i.demo {
        DemoSnap::None => Progress::Waiting,
        DemoSnap::Parsing { secs } => Progress::running(secs_text(*secs)),
        DemoSnap::Failed(e) => Progress::Failed {
            reason: e.clone(),
            fix: None,
        },
        DemoSnap::Ready => Progress::Done(String::new()),
    };
    // Everything after the demo waits for it.
    if i.demo != DemoSnap::Ready {
        return [
            (Part::Demo, demo),
            (Part::Map, Progress::Waiting),
            (Part::MapTextures, Progress::Waiting),
            (Part::Models, Progress::Waiting),
            (Part::ModelTextures, Progress::Waiting),
        ]
        .into_iter()
        .map(|(part, progress)| Step { part, progress })
        .collect();
    }
    let map = map_step(i);
    let map_textures = textures_step(i, &map);
    let models = models_step(i);
    let model_textures = model_textures_step(i, &models);
    [
        (Part::Demo, demo),
        (Part::Map, map),
        (Part::MapTextures, map_textures),
        (Part::Models, models),
        (Part::ModelTextures, model_textures),
    ]
    .into_iter()
    .map(|(part, progress)| Step { part, progress })
    .collect()
}

fn map_step(i: &Inputs) -> Progress {
    let fix = Some(Fix::Chip(Chip::Map));
    match (&i.map, &i.work) {
        (_, MapWork::Import { .. }) => {
            let MapWork::Import {
                secs,
                peak,
                line,
                cancelling,
            } = &i.work
            else {
                unreachable!("matched above")
            };
            let mut detail = format!("exporting from CS2, {}", secs_text(*secs));
            if *peak > 0 {
                detail.push_str(&format!(", memory {} of {}", gib(*peak), gib(MEMORY_CAP)));
            }
            if *cancelling {
                detail = "cancelling".to_owned();
            }
            Progress::Running {
                fraction: None,
                detail,
                line: line.clone(),
                cancel: (!*cancelling).then_some(Cancel::Import),
            }
        }
        (_, MapWork::Copy) => Progress::running("copying the file into the map folder"),
        (_, MapWork::Reload) => Progress::running("loading the map"),
        (MapSnap::Loaded, _) => Progress::Done("loaded".to_owned()),
        (MapSnap::Loading, _) => Progress::running("loading the map file"),
        (MapSnap::Failed(e), _) => Progress::Failed {
            reason: e.clone(),
            fix,
        },
        (MapSnap::NotFound | MapSnap::NotConfigured, work) => {
            if i.grid {
                Progress::Skipped("using the grid")
            } else if let MapWork::Failed(e) = work {
                Progress::Failed {
                    reason: e.clone(),
                    fix,
                }
            } else {
                Progress::Failed {
                    reason: "no map file".to_owned(),
                    fix,
                }
            }
        }
        (MapSnap::None, _) => Progress::Waiting,
    }
}

fn textures_step(i: &Inputs, map: &Progress) -> Progress {
    if !i.textures_on {
        return Progress::Skipped("textures are off");
    }
    match map {
        Progress::Skipped(_) | Progress::Failed { .. } => return Progress::Skipped("no map"),
        Progress::Waiting => return Progress::Waiting,
        _ => {}
    }
    match &i.tex {
        // Meshes of the glb resolved, not textures: the number of textures
        // isn't known until the meshes are resolved.
        TexSnap::Reading { done, total } => Progress::counted(*done, *total, "map meshes"),
        TexSnap::Ready {
            textured,
            primitives,
        } => Progress::Done(format!("{textured} of {primitives} surfaces")),
        TexSnap::Failed(e) => Progress::Failed {
            reason: e.clone(),
            fix: Some(Fix::Chip(Chip::Map)),
        },
        // Reading starts as soon as the map is loading. If it hasn't by the
        // time the map is loaded, it isn't going to.
        TexSnap::Idle if matches!(map, Progress::Running { .. }) => Progress::Waiting,
        TexSnap::Idle => Progress::Skipped("not started"),
    }
}

fn models_step(i: &Inputs) -> Progress {
    match &i.models {
        ModelsSnap::Idle => Progress::Skipped("no models folder"),
        ModelsSnap::Working {
            done,
            total,
            secs,
            line,
            cancelling,
        } => {
            let mut p = Progress::counted(*done, *total, "models exported");
            if let Progress::Running {
                detail,
                line: l,
                cancel,
                ..
            } = &mut p
            {
                if *total == 0 {
                    *detail = "checking what is missing".to_owned();
                }
                detail.push_str(&format!(", {}", secs_text(*secs)));
                *l = line.clone();
                if *cancelling {
                    *detail = "cancelling".to_owned();
                } else {
                    *cancel = Some(Cancel::Models);
                }
            }
            p
        }
        ModelsSnap::Ready {
            exported,
            failed,
            pending,
        } => {
            if *pending > 0 {
                Progress::running(format!("loading {pending} models"))
            } else {
                let mut detail = if *exported > 0 {
                    format!("{exported} exported")
                } else {
                    "ready".to_owned()
                };
                if *failed > 0 {
                    detail.push_str(&format!(", {failed} failed"));
                }
                Progress::Done(detail)
            }
        }
        ModelsSnap::Failed(e) => Progress::Failed {
            reason: e.clone(),
            fix: Some(Fix::Settings(SettingsPage::Paths)),
        },
    }
}

fn model_textures_step(i: &Inputs, models: &Progress) -> Progress {
    if !i.textures_on {
        return Progress::Skipped("textures are off");
    }
    match models {
        Progress::Skipped(_) | Progress::Failed { .. } => return Progress::Skipped("no models"),
        Progress::Waiting | Progress::Running { .. } => return Progress::Waiting,
        Progress::Done(_) => {}
    }
    match &i.model_tex {
        TexSnap::Reading { done, total } => Progress::counted(*done, *total, "model files"),
        TexSnap::Ready {
            textured,
            primitives,
        } => Progress::Done(format!("{textured} of {primitives} surfaces")),
        TexSnap::Failed(e) => Progress::Failed {
            reason: e.clone(),
            fix: Some(Fix::Chip(Chip::Map)),
        },
        TexSnap::Idle => Progress::Skipped("not started"),
    }
}

/// Steps done or skipped.
pub fn finished(steps: &[Step]) -> usize {
    steps.iter().filter(|s| s.progress.complete()).count()
}

/// Something is still waiting or running.
pub fn active(steps: &[Step]) -> bool {
    steps.iter().any(|s| s.progress.active())
}

/// The corner card's opacity: solid while a step is active or failed, and
/// for [`HOLD`] seconds after the last one settled, then fading over
/// [`FADE`]. With `motion` off it is gone at once after the hold.
pub fn card_opacity(steps: &[Step], settled_for: Option<f64>, motion: bool) -> f32 {
    if steps
        .iter()
        .any(|s| s.progress.active() || matches!(s.progress, Progress::Failed { .. }))
    {
        return 1.0;
    }
    let Some(t) = settled_for else {
        return 1.0;
    };
    if t < HOLD {
        1.0
    } else if !motion {
        0.0
    } else {
        (1.0 - (t - HOLD) / FADE).clamp(0.0, 1.0) as f32
    }
}

// The missing-map prompt's trigger.

/// What to do about a loaded demo whose map is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingMapAction {
    Nothing,
    /// Show the prompt.
    Prompt,
    /// `missing_map = Import`: start the import now.
    StartImport,
}

#[derive(Clone, Debug, Default)]
pub struct Trigger {
    /// `--screenshot` or a headless render.
    pub quiet: bool,
    /// `--import-map`, which `map_import` handles.
    pub import_map_flag: bool,
    /// The tour's Get map step is showing (it has its own Import button).
    pub tour_get_map: bool,
    /// The grid was chosen for this map name this session.
    pub grid_for_now: bool,
    pub setting: MissingMap,
    /// An import, a copy or a reload is going.
    pub busy: bool,
    /// Sightline already started an import for this map by itself.
    pub auto_tried: bool,
    /// The last import or copy for this map failed.
    pub failed: bool,
    /// The map's file is there but failed to load.
    pub load_failed: bool,
}

/// `can_import` is asked only when it decides (`missing_map = Import`).
pub fn missing_map_action(t: &Trigger, can_import: impl FnOnce() -> bool) -> MissingMapAction {
    if t.quiet || t.import_map_flag || t.tour_get_map || t.busy || t.grid_for_now {
        return MissingMapAction::Nothing;
    }
    // A file that is there but didn't load: always asked, whatever the
    // setting, and never imported again by itself (no loop).
    if t.load_failed {
        return MissingMapAction::Prompt;
    }
    match t.setting {
        MissingMap::Ask => MissingMapAction::Prompt,
        MissingMap::Grid => MissingMapAction::Nothing,
        MissingMap::Import => {
            if t.auto_tried || t.failed || !can_import() {
                MissingMapAction::Prompt
            } else {
                MissingMapAction::StartImport
            }
        }
    }
}

/// The demo's map name when the demo is loaded and its map is missing, or
/// its file failed to load and Sightline may replace it (`failed_ours`, from
/// [`failed_install`]). A `NotFound` left over from another demo doesn't
/// count.
pub fn missing_name<'a>(
    demo_ready: bool,
    map: &MapStatus,
    demo_map: Option<&'a str>,
    failed_ours: Option<&str>,
) -> Option<&'a str> {
    let name = demo_map?;
    if !demo_ready || name.is_empty() {
        return None;
    }
    match map {
        MapStatus::NotConfigured => Some(name),
        MapStatus::NotFound { map_name } if map_name == name => Some(name),
        MapStatus::Failed { .. } if failed_ours == Some(name) => Some(name),
        _ => None,
    }
}

/// Whether an import could start: the CLI and CS2 are found and a map folder
/// is set. The error says what is missing.
pub fn check_import(cfg: &Config) -> Result<(), String> {
    if cfg.map.is_some() {
        return Err("A map file is set (--map or map), so maps aren't looked up by name.".into());
    }
    if cfg.map_root.is_none() {
        return Err(
            "No map folder is set. Set one in Settings > Paths, then restart Sightline.".into(),
        );
    }
    map_import::find_cli(
        cfg.source2viewer_cli.as_deref(),
        map_import::default_tools_dir().as_deref(),
    )
    .map_err(|e| format!("{e:#}"))?;
    Installs::locate_cs2(&cfg.installs).map_err(|e| format!("{e:#}"))?;
    Ok(())
}

/// Copy a picked `.glb` into the map folder as `<name>.glb`, never over an
/// existing file, but for a map file Sightline installed that failed to load
/// when `replace_failed` (`map_import::remove_failed_install`, just before
/// the new one goes in). The source must be a whole glb
/// (`map_import::check_glb`), and so must the staged copy. Written to a
/// temporary name first, then renamed and recorded as Sightline's. Refused
/// when the map folder's drive wouldn't keep the disk rule's reserve free
/// after the copy (`collision_export::check_start`), or its free space can't
/// be read, and taken back when the drive is under the floor once copied.
pub fn copy_map(src: &Path, root: &Path, name: &str, replace_failed: bool) -> Result<(), String> {
    copy_map_checked(src, root, name, replace_failed, map_import::free_on)
}

/// The `<map>.glb.copying` files a copy is writing now. A map import that
/// starts meanwhile leaves these alone (`map_import::remove_stale_copy`),
/// and closing Sightline waits while there is one ([`copy_running`]).
static LIVE_COPIES: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Whether a map copy is writing into the map folder now.
pub fn copy_running() -> bool {
    LIVE_COPIES.lock().is_ok_and(|l| !l.is_empty())
}

/// Whether a copy is writing `tmp` now.
pub fn copy_live(tmp: &Path) -> bool {
    LIVE_COPIES.lock().is_ok_and(|l| l.iter().any(|p| p == tmp))
}

/// Marks `tmp` as written by a running copy until dropped (every way out of
/// [`copy_map_checked`]).
struct LiveCopy(PathBuf);

impl LiveCopy {
    fn new(tmp: PathBuf) -> Self {
        if let Ok(mut l) = LIVE_COPIES.lock() {
            l.push(tmp.clone());
        }
        Self(tmp)
    }
}

impl Drop for LiveCopy {
    fn drop(&mut self) {
        if let Ok(mut l) = LIVE_COPIES.lock()
            && let Some(i) = l.iter().position(|p| *p == self.0)
        {
            l.swap_remove(i);
        }
    }
}

/// [`copy_map`] with the free-space reading injected, for tests.
fn copy_map_checked(
    src: &Path,
    root: &Path,
    name: &str,
    replace_failed: bool,
    free_on: impl Fn(&Path) -> Option<u64>,
) -> Result<(), String> {
    if !valid_map_name(name) {
        return Err(format!("{name:?} is not a usable map name"));
    }
    // A `.copying` left by a copy that never finished (Sightline closed or
    // crashed mid-copy) goes first, whatever happens to this one.
    let tmp = root.join(format!("{name}.glb.copying"));
    let _live = LiveCopy::new(tmp.clone());
    let _ = std::fs::remove_file(&tmp);
    map_import::check_glb_file(src)?;
    std::fs::create_dir_all(root).map_err(|e| format!("creating {}: {e}", root.display()))?;
    let target = root.join(format!("{name}.glb"));
    let replacing = replace_failed && map_import::installed_by_us(&target);
    if target.exists() && !replacing {
        return Err(format!(
            "{} already exists; Sightline won't overwrite it",
            target.display()
        ));
    }
    let size = std::fs::metadata(src).map(|m| m.len()).ok();
    crate::collision_export::check_start(free_on(root), size)
        .map_err(|why| format!("not copying {}: {why}", src.display()))?;
    if let Err(e) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("copying to {}: {e}", target.display()));
    }
    // Something else may have filled the drive while it copied: the floor is
    // kept after the copy too, or the copy is taken back.
    if let Some(why) = map_import::disk_short(
        free_on(root),
        crate::collision_export::FLOOR,
        crate::collision_export::VOLUME,
    ) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("not copying {}: {why}", src.display()));
    }
    // The source may have changed after it was checked: what goes in is
    // checked too.
    if let Err(why) = map_import::check_glb_file(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "not copying {}: it changed while it was copied ({why})",
            src.display()
        ));
    }
    if replacing && let Err(e) = map_import::remove_failed_install(&target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("copying to {}: {e}", target.display()));
    }
    map_import::record_install(&target);
    Ok(())
}

/// The demo's map name when its map file failed to load and Sightline
/// installed that file (an import or a copy, `map_import::installed_by_us`):
/// then the prompt offers to import or copy it again, replacing it. Never a
/// file set with `--map`, one the lookup found elsewhere than `<name>.glb`,
/// or one the user put there or changed.
pub fn failed_install(cfg: &Config, map: &MapStatus, demo_map: Option<&str>) -> Option<String> {
    let MapStatus::Failed { path, .. } = map else {
        return None;
    };
    let name = demo_map?;
    if cfg.map.is_some()
        || !valid_map_name(name)
        || path.as_path() != Path::new(&format!("{name}.glb"))
    {
        return None;
    }
    let root = cfg.map_root.as_ref()?;
    map_import::installed_by_us(&root.join(path)).then(|| name.to_owned())
}

/// Before importing again over a map that failed to load: take its file
/// away, only when it is Sightline's ([`failed_install`]). The import itself
/// never writes over a file.
fn clear_failed(
    cfg: &Config,
    map: &MapStatus,
    failed_ours: Option<&str>,
    name: &str,
) -> Result<(), String> {
    if !matches!(map, MapStatus::Failed { .. }) || failed_ours != Some(name) {
        return Ok(());
    }
    let Some(root) = &cfg.map_root else {
        return Ok(());
    };
    map_import::remove_failed_install(&root.join(format!("{name}.glb"))).map(|_| ())
}

// State and systems.

struct Copying {
    map: String,
    job: JoinHandle<Result<(), String>>,
}

#[derive(Resource, Default)]
pub struct LoadingUi {
    pub quiet: bool,
    /// The corner card is folded to its title.
    collapsed: bool,
    /// Closed with ×; the status-bar chip opens it again.
    dismissed: bool,
    /// Since when every step has been done or skipped.
    settled_since: Option<Instant>,
    /// Map names the user chose the grid for, this session.
    pub grid_for_now: HashSet<String>,
    /// The prompt's "Remember my choice".
    always: bool,
    /// Map names `missing_map = Import` already started an import for.
    auto_tried: HashSet<String>,
    /// Failures already toasted, this load.
    toasted: HashSet<(Part, String)>,
    /// The latest "can the import run?" answer, for this map name.
    import_check: Option<(String, Instant, Result<(), String>)>,
    copying: Option<Copying>,
    copy_error: Option<(String, String)>,
    /// A successful import or copy of this map, and when.
    reload_seen: Option<(String, Instant)>,
    /// The demo's map, when its file failed to load and Sightline installed
    /// it ([`failed_install`]); kept until the map status changes, so the
    /// prompt stays after the file is taken away for another try.
    failed_ours: Option<String>,
}

/// Everything about the loaders `steps` and the prompt read, but the import.
pub struct Sources<'a> {
    pub status: &'a DemoStatus,
    pub map: &'a MapStatus,
    pub cfg: &'a Config,
    pub tl: Option<&'a Timeline>,
    pub textures: &'a MapTextures,
    pub models: &'a PlayerModels,
    pub model_tex: &'a ModelTextures,
    pub tour_step: Option<crate::onboarding::Step>,
    pub textures_on: bool,
    pub missing_map: MissingMap,
}

impl Sources<'_> {
    fn demo_map(&self) -> Option<&str> {
        self.tl.map(|t| t.info.map_name.as_str())
    }

    fn missing_name(&self, failed_ours: Option<&str>) -> Option<&str> {
        missing_name(
            matches!(self.status, DemoStatus::Ready { .. }),
            self.map,
            self.demo_map(),
            failed_ours,
        )
    }
}

impl LoadingUi {
    /// The "can the import run?" answer for `map`, checked again every
    /// [`CHECK_EVERY`] so a CLI the user just unpacked is noticed.
    fn import_ready(&mut self, cfg: &Config, map: &str) -> &Result<(), String> {
        let stale = self
            .import_check
            .as_ref()
            .is_none_or(|(m, at, _)| m != map || at.elapsed() > CHECK_EVERY);
        if stale {
            self.import_check = Some((map.to_owned(), Instant::now(), check_import(cfg)));
        }
        &self.import_check.as_ref().expect("set above").2
    }

    fn reload_active(&self, map: &str) -> bool {
        self.reload_seen
            .as_ref()
            .is_some_and(|(m, at)| m == map && at.elapsed() < RELOAD_WINDOW)
    }

    /// What is being done about `map`'s missing file.
    fn work(&self, import: &MapImport, map: &str) -> MapWork {
        if let Some(p) = import.progress() {
            return MapWork::Import {
                secs: p.elapsed.as_secs(),
                peak: p.peak,
                line: p.last_line.map(|l| l.chars().take(90).collect()),
                cancelling: p.cancelling,
            };
        }
        if self.copying.is_some() {
            return MapWork::Copy;
        }
        if self.reload_active(map) {
            return MapWork::Reload;
        }
        if let Some((m, Err(e))) = &import.last
            && m == map
        {
            return MapWork::Failed(e.clone());
        }
        if let Some((m, e)) = &self.copy_error
            && m == map
        {
            return MapWork::Failed(e.clone());
        }
        MapWork::None
    }

    fn failure_for(&self, import: &MapImport, map: &str) -> Option<String> {
        match self.work(import, map) {
            MapWork::Failed(e) => Some(e),
            _ => None,
        }
    }

    /// Ask or start an import for the demo's missing map, if it is missing.
    fn action(&mut self, src: &Sources, import: &MapImport) -> Option<(String, MissingMapAction)> {
        let name = src.missing_name(self.failed_ours.as_deref())?.to_owned();
        let busy = import.is_running() || self.copying.is_some() || self.reload_active(&name);
        let t = Trigger {
            quiet: self.quiet,
            import_map_flag: src.cfg.import_map,
            tour_get_map: src.tour_step == Some(crate::onboarding::Step::GetMap),
            grid_for_now: self.grid_for_now.contains(&name),
            setting: src.missing_map,
            busy,
            auto_tried: self.auto_tried.contains(&name),
            failed: self.failure_for(import, &name).is_some(),
            load_failed: matches!(src.map, MapStatus::Failed { .. }),
        };
        let action = missing_map_action(&t, || self.import_ready(src.cfg, &name).is_ok());
        Some((name, action))
    }

    fn start_copy(
        &mut self,
        cfg: &Config,
        map: String,
        src: PathBuf,
        replace_failed: bool,
        toasts: &mut Toasts,
    ) {
        if self.copying.is_some() {
            return;
        }
        let Some(root) = cfg.map_root.clone() else {
            toasts.push("There is no map folder to copy the map into.", true);
            return;
        };
        self.copy_error = None;
        let name = map.clone();
        let job = std::thread::Builder::new()
            .name("sightline-map-copy".into())
            .spawn(move || copy_map(&src, &root, &name, replace_failed));
        match job {
            Ok(job) => self.copying = Some(Copying { map, job }),
            Err(e) => self.copy_error = Some((map, format!("starting a thread: {e}"))),
        }
    }

    fn poll_copy(&mut self, reload: &mut MessageWriter<ReloadMap>, toasts: &mut Toasts) {
        if !self.copying.as_ref().is_some_and(|c| c.job.is_finished()) {
            return;
        }
        let c = self.copying.take().expect("checked above");
        let outcome = c
            .job
            .join()
            .unwrap_or_else(|_| Err("the copy crashed".to_owned()));
        match outcome {
            Ok(()) => {
                toasts.push(format!("Copied the map. Loading {}.", c.map), false);
                self.reload_seen = Some((c.map, Instant::now()));
                reload.write(ReloadMap);
            }
            Err(e) => {
                toasts.push(e.clone(), true);
                self.copy_error = Some((c.map, e));
            }
        }
    }

    /// A new demo is being read: forget what belonged to the last one.
    fn new_load(&mut self) {
        self.collapsed = false;
        self.dismissed = false;
        self.settled_since = None;
        self.toasted.clear();
        self.copy_error = None;
    }

    fn inputs(&self, src: &Sources, import: &MapImport) -> Inputs {
        let demo_map = src.demo_map();
        let demo = match src.status {
            DemoStatus::NoDemo => DemoSnap::None,
            DemoStatus::Loading { started, .. } => DemoSnap::Parsing {
                secs: started.elapsed().as_secs(),
            },
            DemoStatus::Failed { error, .. } => DemoSnap::Failed(error.clone()),
            DemoStatus::Ready { .. } => DemoSnap::Ready,
        };
        let map = match src.map {
            MapStatus::NoDemo => MapSnap::None,
            MapStatus::NotConfigured => MapSnap::NotConfigured,
            MapStatus::NotFound { map_name } if Some(map_name.as_str()) == demo_map => {
                MapSnap::NotFound
            }
            MapStatus::NotFound { .. } => MapSnap::None,
            MapStatus::Loading { .. } => MapSnap::Loading,
            MapStatus::Loaded { .. } => MapSnap::Loaded,
            MapStatus::Failed { error, .. } => MapSnap::Failed(error.clone()),
        };
        let name = demo_map.unwrap_or_default();
        let tex = |s: &TextureState, c: &crate::loading::Counter| match s {
            TextureState::Idle => TexSnap::Idle,
            TextureState::Reading => {
                let (done, total) = c.get();
                TexSnap::Reading { done, total }
            }
            TextureState::Ready(c) => TexSnap::Ready {
                textured: c.textured,
                primitives: c.primitives,
            },
            TextureState::Failed(e) => TexSnap::Failed(e.clone()),
        };
        let model_tex = match &src.model_tex.state {
            ModelTextureState::Idle => TexSnap::Idle,
            ModelTextureState::Reading => {
                let (done, total) = src.model_tex.progress.get();
                TexSnap::Reading { done, total }
            }
            ModelTextureState::Ready {
                textured,
                primitives,
            } => TexSnap::Ready {
                textured: *textured,
                primitives: *primitives,
            },
            ModelTextureState::Failed(e) => TexSnap::Failed(e.clone()),
        };
        let models = match &src.models.state {
            ModelsState::Idle => ModelsSnap::Idle,
            ModelsState::Working => {
                let (done, total) = src.models.progress();
                ModelsSnap::Working {
                    done,
                    total,
                    secs: src.models.elapsed().map_or(0, |d| d.as_secs()),
                    line: src.models.last_line().map(|l| l.chars().take(90).collect()),
                    cancelling: src.models.cancelling(),
                }
            }
            ModelsState::Ready(m) => ModelsSnap::Ready {
                exported: m.exported,
                failed: m.failed.len(),
                pending: src.models.pending(),
            },
            ModelsState::Failed(e) => ModelsSnap::Failed(e.clone()),
        };
        Inputs {
            demo,
            map,
            work: self.work(import, name),
            grid: self.grid_for_now.contains(name) || src.missing_map == MissingMap::Grid,
            textures_on: src.textures_on,
            tex: tex(&src.textures.state, &src.textures.progress),
            models,
            model_tex,
        }
    }
}

/// The five steps for this frame, with the card's bookkeeping (a new load
/// resets it; the settle timer). Called once per frame, before the status
/// bar, whose chip reads the result.
pub fn compute(src: &Sources, import: &MapImport, st: &mut LoadingUi) -> Vec<Step> {
    if src.status.is_loading() {
        st.new_load();
    }
    let steps = steps(&st.inputs(src, import));
    let settled = steps.iter().all(|s| s.progress.complete());
    if !settled {
        st.settled_since = None;
    } else if st.settled_since.is_none() {
        st.settled_since = Some(Instant::now());
    }
    steps
}

/// Bevy side of the prompt: a picked `.glb`, a finished copy, a finished
/// import to reload from, and `missing_map = Import`.
#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn update(
    cfg: Res<AppConfig>,
    status: Res<DemoStatus>,
    map: Res<MapStatus>,
    timeline: Option<Res<DemoTimeline>>,
    tour: Res<Tour>,
    user: Res<UserSettingsFile>,
    textures: Res<MapTextures>,
    models: Res<PlayerModels>,
    model_tex: Res<ModelTextures>,
    mut import: ResMut<MapImport>,
    mut windows: ResMut<Windows>,
    mut toasts: ResMut<Toasts>,
    mut reload: MessageWriter<ReloadMap>,
    mut st: ResMut<LoadingUi>,
) {
    let demo_map = timeline.as_deref().map(|t| t.0.info.map_name.as_str());
    if map.is_changed() || timeline.as_ref().is_some_and(|t| t.is_changed()) {
        st.failed_ours = failed_install(&cfg.0, &map, demo_map);
    }
    if let Some((name, src)) = windows.picked_map.take() {
        // Over a file of Sightline's that failed to load, only.
        let replace = matches!(*map, MapStatus::Failed { .. })
            && st.failed_ours.as_deref() == Some(name.as_str());
        st.start_copy(&cfg.0, name, src, replace, &mut toasts);
    }
    st.poll_copy(&mut reload, &mut toasts);
    let waiting_for = match &*map {
        MapStatus::Loaded { .. } => {
            st.auto_tried.clear();
            st.reload_seen = None;
            None
        }
        MapStatus::NotFound { map_name } => Some(map_name.clone()),
        MapStatus::Failed { .. } => st.failed_ours.clone(),
        _ => None,
    };
    // A finished import: the scene is about to find the file.
    if let Some(name) = waiting_for
        && let Some((m, Ok(()))) = &import.last
        && *m == name
        && st.reload_seen.as_ref().map(|(r, _)| r) != Some(m)
    {
        st.reload_seen = Some((m.clone(), Instant::now()));
    }
    let src = Sources {
        status: &status,
        map: &map,
        cfg: &cfg.0,
        tl: timeline.as_deref().map(|t| t.0.as_ref()),
        textures: &textures,
        models: &models,
        model_tex: &model_tex,
        tour_step: tour.step,
        textures_on: true,
        missing_map: user.settings.missing_map,
    };
    if let Some((name, MissingMapAction::StartImport)) = st.action(&src, &import) {
        st.auto_tried.insert(name.clone());
        info!("loading: importing {name} from CS2 (missing_map = Import)");
        import.start(&cfg.0, &name);
    }
}

/// The loading panel's resources, nested into `ui::Recording` to keep `ui`
/// within Bevy's limit of 16 system parameters.
#[derive(SystemParam)]
pub struct LoadingParams<'w> {
    pub state: ResMut<'w, LoadingUi>,
    pub model_textures: Res<'w, ModelTextures>,
    pub tour: Res<'w, Tour>,
}

// Drawing.

fn muted() -> egui::Color32 {
    theme::egui_rgb(theme::MUTED)
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::egui_rgb(theme::S1))
        .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
        .corner_radius(12)
        .inner_margin(egui::Margin::same(16))
}

/// The status-bar chip `Loading k of n`, while something is still going.
/// Clicking it opens the corner card again.
pub fn chip(ui: &mut egui::Ui, steps: &[Step], st: &mut LoadingUi) {
    if st.quiet
        || !active(steps)
        || !matches!(
            steps.first(),
            Some(Step {
                progress: Progress::Done(_),
                ..
            })
        )
    {
        return;
    }
    let text = format!("Loading {} of {}", finished(steps), steps.len());
    if widgets::chip(ui, &text, widgets::Dot::Busy)
        .on_hover_text("Show what Sightline is loading")
        .clicked()
    {
        st.dismissed = false;
        st.collapsed = false;
    }
}

/// The centred card while the demo parses, the corner card after, the toasts
/// for failures and the missing-map prompt.
#[allow(clippy::too_many_arguments)] // the pieces of the frame
pub fn show(
    ctx: &egui::Context,
    rest: egui::Rect,
    steps: &[Step],
    src: &Sources,
    st: &mut LoadingUi,
    import: &mut MapImport,
    user: &mut UserSettingsFile,
    shell: &mut Shell,
) {
    if st.quiet {
        return;
    }
    if src.status.is_loading() {
        parsing_card(ctx, rest, src);
        return;
    }
    if !matches!(src.status, DemoStatus::Ready { .. }) {
        return;
    }
    toast_failures(steps, st, &mut shell.toasts);
    let motion = theme::motion(ctx);
    let settled = st.settled_since.map(|t| t.elapsed().as_secs_f64());
    let opacity = card_opacity(steps, settled, motion);
    if !st.dismissed && opacity > 0.0 {
        let acts = corner_card(ctx, rest, steps, st.collapsed, opacity);
        if acts.toggle {
            st.collapsed = !st.collapsed;
        }
        if acts.dismiss {
            st.dismissed = true;
        }
        match acts.fix {
            Some(Fix::Chip(c)) => shell.windows.open_chip = Some(c),
            Some(Fix::Settings(p)) => shell.windows.open_settings(p),
            None => {}
        }
        match acts.cancel {
            Some(Cancel::Import) => import.cancel(),
            Some(Cancel::Models) => src.models.cancel(),
            None => {}
        }
        if settled.is_some() && opacity < 1.0 {
            ctx.request_repaint();
        } else if settled.is_some() {
            crate::redraw::animate_slowly(ctx);
        }
    }
    let window_open = shell.windows.hlae
        || shell.windows.settings
        || shell.windows.about
        || shell.windows.start_screen;
    if window_open {
        return;
    }
    if let Some((name, MissingMapAction::Prompt)) = st.action(src, import) {
        prompt(ctx, rest, &name, src, st, import, user, shell);
    }
}

/// Toast a failed step once per load. Not the demo itself, which already
/// says so, and not a plain missing map file, which the prompt covers.
/// Each (step, reason) is toasted once until the next load.
fn toast_failures(steps: &[Step], st: &mut LoadingUi, toasts: &mut Toasts) {
    for s in steps {
        if s.part == Part::Demo {
            continue;
        }
        if s.part == Part::Map
            && matches!(&s.progress, Progress::Failed { reason, .. } if reason == "no map file")
        {
            continue;
        }
        if let Progress::Failed { reason, .. } = &s.progress
            && st.settled_since.is_none()
            && st.toasted.insert((s.part, reason.clone()))
        {
            toasts.push(format!("{}: {reason}", s.part.label()), true);
        }
    }
}

fn parsing_card(ctx: &egui::Context, rest: egui::Rect, src: &Sources) {
    let DemoStatus::Loading { started, .. } = src.status else {
        return;
    };
    let secs = started.elapsed().as_secs();
    egui::Area::new("loading-parse".into())
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(rest.center())
        .constrain_to(rest)
        .show(ctx, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_max_width(360.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(egui::RichText::new("Reading the demo").font(theme::semibold(18.0)));
                });
                ui.add_space(4.0);
                ui.label(secs_text(secs));
            });
        });
}

#[derive(Default)]
struct CardActs {
    toggle: bool,
    dismiss: bool,
    fix: Option<Fix>,
    cancel: Option<Cancel>,
}

fn mark(ui: &mut egui::Ui, progress: &Progress) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    match progress {
        Progress::Done(_) => {
            p.circle_filled(c, 5.0, theme::OK);
        }
        Progress::Failed { .. } => {
            p.circle_filled(c, 5.0, theme::ERROR);
        }
        Progress::Skipped(_) => {
            p.line_segment(
                [c - egui::vec2(4.0, 0.0), c + egui::vec2(4.0, 0.0)],
                egui::Stroke::new(1.5, muted()),
            );
        }
        Progress::Waiting => {
            p.circle_stroke(c, 4.5, egui::Stroke::new(1.5, muted()));
        }
        Progress::Running { .. } => {
            egui::Spinner::new().size(12.0).paint_at(ui, rect);
        }
    }
}

fn corner_card(
    ctx: &egui::Context,
    rest: egui::Rect,
    steps: &[Step],
    collapsed: bool,
    opacity: f32,
) -> CardActs {
    let mut acts = CardActs::default();
    egui::Area::new("loading-card".into())
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(egui::pos2(rest.max.x - 12.0, rest.min.y + 52.0))
        .constrain_to(rest)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(opacity);
            card_frame()
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(300.0);
                    ui.horizontal(|ui| {
                        let title = format!("Loading · {} of {}", finished(steps), steps.len());
                        let head = ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(title).font(theme::semibold(14.0)),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .on_hover_text(if collapsed { "Show the steps" } else { "Fold" });
                        if head.clicked() {
                            acts.toggle = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").on_hover_text("Close").clicked() {
                                acts.dismiss = true;
                            }
                        });
                    });
                    if collapsed {
                        return;
                    }
                    ui.add_space(4.0);
                    for s in steps {
                        step_row(ui, s, &mut acts);
                    }
                });
        });
    acts
}

fn step_row(ui: &mut egui::Ui, s: &Step, acts: &mut CardActs) {
    ui.horizontal(|ui| {
        mark(ui, &s.progress);
        let label = egui::RichText::new(s.part.label());
        match &s.progress {
            Progress::Waiting | Progress::Skipped(_) => ui.label(label.color(muted())),
            _ => ui.label(label),
        };
        let detail = match &s.progress {
            Progress::Running { detail, .. } | Progress::Done(detail) => detail.as_str(),
            Progress::Skipped(why) => why,
            _ => "",
        };
        if !detail.is_empty() {
            ui.weak(detail);
        }
    });
    match &s.progress {
        Progress::Running {
            fraction,
            line,
            cancel,
            ..
        } => {
            ui.indent(("loading-detail", s.part), |ui| {
                if let Some(f) = fraction {
                    ui.add(
                        egui::ProgressBar::new(*f)
                            .desired_width(ui.available_width())
                            .desired_height(5.0),
                    );
                }
                if let Some(line) = line {
                    ui.weak(line);
                }
                if let Some(c) = cancel
                    && ui.small_button("Cancel").clicked()
                {
                    acts.cancel = Some(*c);
                }
            });
        }
        Progress::Failed { reason, fix } => {
            ui.indent(("loading-detail", s.part), |ui| {
                ui.colored_label(theme::ERROR, reason);
                if let Some(f) = fix
                    && ui.small_button(f.label()).clicked()
                {
                    acts.fix = Some(*f);
                }
            });
        }
        _ => {}
    }
}

/// Remember `choice` as the `missing_map` setting.
fn remember(user: &mut UserSettingsFile, choice: MissingMap, toasts: &mut Toasts) {
    if user.settings.missing_map == choice {
        return;
    }
    user.settings.missing_map = choice;
    if let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
}

#[allow(clippy::too_many_arguments)] // the pieces of the frame
fn prompt(
    ctx: &egui::Context,
    rest: egui::Rect,
    name: &str,
    src: &Sources,
    st: &mut LoadingUi,
    import: &mut MapImport,
    user: &mut UserSettingsFile,
    shell: &mut Shell,
) {
    let no_folder = src.cfg.map_root.is_none();
    let ready = st.import_ready(src.cfg, name).clone();
    let failure = st.failure_for(import, name);
    let load_error = match src.map {
        MapStatus::Failed { error, .. } => Some(error.clone()),
        _ => None,
    };
    let older = matches!(
        src.status,
        DemoStatus::Ready {
            patch: PatchCheck::DemoOlder { .. },
            ..
        }
    );
    let dialogs_free = !shell.dialogs.busy();
    enum Choice {
        Import,
        Choose,
        OpenFolder,
        Grid,
        Paths,
    }
    let mut choice = None;
    egui::Area::new("missing-map".into())
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(rest.center())
        .constrain_to(rest)
        .show(ctx, |ui| {
            card_frame()
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    let title = if load_error.is_some() {
                        format!("The map file for {name} didn't load")
                    } else {
                        format!("No map file for {name}")
                    };
                    ui.label(egui::RichText::new(title).font(theme::semibold(18.0)));
                    ui.add_space(2.0);
                    if let Some(e) = &load_error {
                        ui.weak(
                            "Sightline put this file there, so it can replace it: import \
                         the map again, or choose another .glb.",
                        );
                        ui.colored_label(theme::ERROR, e);
                        ui.add_space(4.0);
                    }
                    ui.weak(
                        "Until Sightline has the map, the players stand on a ground grid. \
                     Importing takes a minute or two and Sightline stops it if it uses more than 6 GiB of memory. \
                     The wall check's collision mesh is exported after the map, with the same limit.",
                    );
                    if older {
                        ui.add_space(4.0);
                        ui.colored_label(
                            theme::WARN,
                            "This demo is from an older patch. The map comes from your current \
                         CS2 install, so it may differ a little from the one in the demo.",
                        );
                    }
                    if let Some(e) = &failure {
                        ui.add_space(4.0);
                        ui.colored_label(theme::ERROR, e);
                    }
                    if let Err(e) = &ready {
                        ui.add_space(4.0);
                        ui.colored_label(theme::WARN, format!("Import isn't possible yet: {e}"));
                        if ui.small_button("Open Settings > Paths").clicked() {
                            choice = Some(Choice::Paths);
                        }
                    }
                    ui.add_space(10.0);
                    let label = if failure.is_some() {
                        "Try again"
                    } else {
                        "Import from CS2"
                    };
                    let w = ui.available_width();
                    let clicked = ui
                        .add_enabled_ui(ready.is_ok(), |ui| {
                            theme::primary_button_sized(
                                ui,
                                label,
                                egui::vec2(w, theme::BUTTON_HEIGHT),
                            )
                        })
                        .inner
                        .clicked();
                    if clicked {
                        choice = Some(Choice::Import);
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                !no_folder && dialogs_free,
                                egui::Button::new("Choose a .glb…"),
                            )
                            .on_hover_text(
                                "Copy a Source2Viewer glTF export of this map into the map folder",
                            )
                            .clicked()
                        {
                            choice = Some(Choice::Choose);
                        }
                        if ui
                            .add_enabled(!no_folder, egui::Button::new("Open map folder"))
                            .clicked()
                        {
                            choice = Some(Choice::OpenFolder);
                        }
                        if ui.button("Use grid for now").clicked() {
                            choice = Some(Choice::Grid);
                        }
                    });
                    ui.add_space(6.0);
                    ui.checkbox(&mut st.always, "Remember my choice")
                        .on_hover_text(
                            "Import from CS2 or Use grid is then done without asking. \
                         Change it in Settings > Interface.",
                        );
                });
        });
    match choice {
        Some(Choice::Import) => {
            if st.always {
                remember(user, MissingMap::Import, &mut shell.toasts);
            }
            st.auto_tried.insert(name.to_owned());
            // A file of Sightline's that didn't load goes first; the import
            // never writes over one.
            match clear_failed(src.cfg, src.map, st.failed_ours.as_deref(), name) {
                Ok(()) => {
                    st.reload_seen = None;
                    import.start(src.cfg, name);
                }
                Err(e) => shell.toasts.push(e, true),
            }
        }
        Some(Choice::Choose) => {
            shell
                .commands
                .write(AppCommand::Pick(PickFor::MapGlb(name.to_owned())));
        }
        Some(Choice::OpenFolder) => {
            if let Some(dir) = &src.cfg.map_root {
                if let Err(e) = std::fs::create_dir_all(dir) {
                    shell
                        .toasts
                        .push(format!("Could not create {}: {e}", dir.display()), true);
                } else {
                    crate::menu::open_folder(dir);
                }
            }
        }
        Some(Choice::Grid) => {
            st.grid_for_now.insert(name.to_owned());
            if st.always {
                remember(user, MissingMap::Grid, &mut shell.toasts);
            }
        }
        Some(Choice::Paths) => shell.windows.open_settings(SettingsPage::Paths),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded() -> Inputs {
        Inputs {
            demo: DemoSnap::Ready,
            map: MapSnap::Loaded,
            textures_on: true,
            tex: TexSnap::Ready {
                textured: 90,
                primitives: 100,
            },
            models: ModelsSnap::Ready {
                exported: 0,
                failed: 0,
                pending: 0,
            },
            model_tex: TexSnap::Ready {
                textured: 20,
                primitives: 24,
            },
            ..Inputs::default()
        }
    }

    fn of(steps: &[Step], part: Part) -> &Progress {
        &steps.iter().find(|s| s.part == part).unwrap().progress
    }

    #[test]
    fn nothing_open_waits_for_everything() {
        let s = steps(&Inputs::default());
        assert_eq!(s.len(), 5);
        assert!(s.iter().all(|s| s.progress == Progress::Waiting));
    }

    #[test]
    fn parsing_shows_time_and_holds_the_rest() {
        let s = steps(&Inputs {
            demo: DemoSnap::Parsing { secs: 75 },
            ..Inputs::default()
        });
        match of(&s, Part::Demo) {
            Progress::Running {
                detail, fraction, ..
            } => {
                assert_eq!(detail, "1 min 15 s");
                assert_eq!(*fraction, None);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(of(&s, Part::Map), &Progress::Waiting);
        assert!(active(&s));
    }

    #[test]
    fn everything_loaded_is_all_done() {
        let s = steps(&loaded());
        assert!(s.iter().all(|s| s.progress.complete()), "{s:?}");
        assert!(!active(&s));
        assert_eq!(finished(&s), 5);
    }

    #[test]
    fn a_missing_map_with_no_choice_fails_and_skips_the_textures() {
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(
            of(&s, Part::Map),
            &Progress::Failed {
                reason: "no map file".into(),
                fix: Some(Fix::Chip(Chip::Map)),
            }
        );
        assert_eq!(of(&s, Part::MapTextures), &Progress::Skipped("no map"));
        // The models don't need the map.
        assert!(of(&s, Part::Models).complete());
        // A failed step keeps the card up.
        assert_eq!(card_opacity(&s, Some(30.0), true), 1.0);
    }

    #[test]
    fn choosing_the_grid_skips_the_map_so_the_card_can_fade() {
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            grid: true,
            tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(of(&s, Part::Map), &Progress::Skipped("using the grid"));
        assert!(s.iter().all(|s| s.progress.complete()), "{s:?}");
        let s = steps(&Inputs {
            map: MapSnap::NotConfigured,
            grid: true,
            tex: TexSnap::Idle,
            ..loaded()
        });
        assert!(s.iter().all(|s| s.progress.complete()));
    }

    #[test]
    fn a_failed_import_is_the_maps_reason() {
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            work: MapWork::Failed("the CLI died".into()),
            ..loaded()
        });
        match of(&s, Part::Map) {
            Progress::Failed { reason, .. } => assert_eq!(reason, "the CLI died"),
            other => panic!("{other:?}"),
        }
        // Choosing the grid afterwards wins over the failure.
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            work: MapWork::Failed("the CLI died".into()),
            grid: true,
            ..loaded()
        });
        assert!(of(&s, Part::Map).complete());
    }

    #[test]
    fn an_import_shows_stage_time_memory_and_cancel() {
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            work: MapWork::Import {
                secs: 42,
                peak: 3 << 30,
                line: Some("exporting".into()),
                cancelling: false,
            },
            tex: TexSnap::Idle,
            ..loaded()
        });
        match of(&s, Part::Map) {
            Progress::Running {
                detail,
                line,
                cancel,
                ..
            } => {
                assert_eq!(
                    detail,
                    "exporting from CS2, 42 s, memory 3.0 GiB of 6.0 GiB"
                );
                assert_eq!(line.as_deref(), Some("exporting"));
                assert_eq!(*cancel, Some(Cancel::Import));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(of(&s, Part::MapTextures), &Progress::Waiting);
        // Cancelling can't be cancelled again.
        let s = steps(&Inputs {
            map: MapSnap::NotFound,
            work: MapWork::Import {
                secs: 1,
                peak: 0,
                line: None,
                cancelling: true,
            },
            ..loaded()
        });
        match of(&s, Part::Map) {
            Progress::Running { detail, cancel, .. } => {
                assert_eq!(detail, "cancelling");
                assert_eq!(*cancel, None);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn copying_and_reloading_are_running() {
        for work in [MapWork::Copy, MapWork::Reload] {
            let s = steps(&Inputs {
                map: MapSnap::NotFound,
                work,
                ..loaded()
            });
            assert!(matches!(of(&s, Part::Map), Progress::Running { .. }));
        }
    }

    #[test]
    fn textures_off_skips_both_texture_steps() {
        let s = steps(&Inputs {
            textures_on: false,
            tex: TexSnap::Idle,
            model_tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(
            of(&s, Part::MapTextures),
            &Progress::Skipped("textures are off")
        );
        assert_eq!(
            of(&s, Part::ModelTextures),
            &Progress::Skipped("textures are off")
        );
        assert!(s.iter().all(|s| s.progress.complete()));
    }

    #[test]
    fn map_textures_count_meshes_and_wait_for_the_map() {
        let s = steps(&Inputs {
            tex: TexSnap::Reading {
                done: 30,
                total: 120,
            },
            ..loaded()
        });
        match of(&s, Part::MapTextures) {
            Progress::Running {
                fraction, detail, ..
            } => {
                assert_eq!(*fraction, Some(0.25));
                assert_eq!(detail, "30 of 120 map meshes");
            }
            other => panic!("{other:?}"),
        }
        // Reading starts while the map loads; the step is still waiting.
        let s = steps(&Inputs {
            map: MapSnap::Loading,
            tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(of(&s, Part::MapTextures), &Progress::Waiting);
        assert!(matches!(of(&s, Part::Map), Progress::Running { .. }));
        // Loaded and never started: skipped, not stuck.
        let s = steps(&Inputs {
            tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(of(&s, Part::MapTextures), &Progress::Skipped("not started"));
        // A failure has its reason and a Fix.
        let s = steps(&Inputs {
            tex: TexSnap::Failed("no pak01".into()),
            ..loaded()
        });
        assert!(matches!(
            of(&s, Part::MapTextures),
            Progress::Failed {
                fix: Some(Fix::Chip(Chip::Map)),
                ..
            }
        ));
    }

    #[test]
    fn player_models_show_a_real_bar_the_last_line_and_cancel() {
        let s = steps(&Inputs {
            models: ModelsSnap::Working {
                done: 3,
                total: 12,
                secs: 20,
                line: Some("ctm_sas.vmdl".into()),
                cancelling: false,
            },
            model_tex: TexSnap::Idle,
            ..loaded()
        });
        match of(&s, Part::Models) {
            Progress::Running {
                fraction,
                detail,
                line,
                cancel,
            } => {
                assert_eq!(*fraction, Some(0.25));
                assert_eq!(detail, "3 of 12 models exported, 20 s");
                assert_eq!(line.as_deref(), Some("ctm_sas.vmdl"));
                assert_eq!(*cancel, Some(Cancel::Models));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(of(&s, Part::ModelTextures), &Progress::Waiting);
        // Not yet counted: no bar.
        let s = steps(&Inputs {
            models: ModelsSnap::Working {
                done: 0,
                total: 0,
                secs: 2,
                line: None,
                cancelling: false,
            },
            ..loaded()
        });
        match of(&s, Part::Models) {
            Progress::Running {
                fraction, detail, ..
            } => {
                assert_eq!(*fraction, None);
                assert_eq!(detail, "checking what is missing, 2 s");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn models_finish_idle_and_failed_states_do_not_hang() {
        let ready = |pending| ModelsSnap::Ready {
            exported: 4,
            failed: 1,
            pending,
        };
        let s = steps(&Inputs {
            models: ready(2),
            ..loaded()
        });
        assert!(matches!(of(&s, Part::Models), Progress::Running { .. }));
        let s = steps(&Inputs {
            models: ready(0),
            ..loaded()
        });
        assert_eq!(
            of(&s, Part::Models),
            &Progress::Done("4 exported, 1 failed".into())
        );
        let s = steps(&Inputs {
            models: ModelsSnap::Idle,
            model_tex: TexSnap::Idle,
            ..loaded()
        });
        assert!(s.iter().all(|s| s.progress.complete()));
        let s = steps(&Inputs {
            models: ModelsSnap::Failed("no CS2".into()),
            model_tex: TexSnap::Idle,
            ..loaded()
        });
        assert_eq!(
            of(&s, Part::Models),
            &Progress::Failed {
                reason: "no CS2".into(),
                fix: Some(Fix::Settings(SettingsPage::Paths)),
            }
        );
        assert_eq!(of(&s, Part::ModelTextures), &Progress::Skipped("no models"));
    }

    #[test]
    fn model_textures_count_files() {
        let s = steps(&Inputs {
            model_tex: TexSnap::Reading { done: 1, total: 4 },
            ..loaded()
        });
        match of(&s, Part::ModelTextures) {
            Progress::Running { fraction, .. } => assert_eq!(*fraction, Some(0.25)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_failed_demo_holds_everything_else() {
        let s = steps(&Inputs {
            demo: DemoSnap::Failed("bad file".into()),
            ..loaded()
        });
        assert!(matches!(
            of(&s, Part::Demo),
            Progress::Failed { fix: None, .. }
        ));
        assert_eq!(of(&s, Part::Map), &Progress::Waiting);
    }

    #[test]
    fn the_card_holds_then_fades_and_reduce_motion_skips_the_fade() {
        let done = steps(&loaded());
        assert_eq!(card_opacity(&done, None, true), 1.0);
        assert_eq!(card_opacity(&done, Some(HOLD - 0.1), true), 1.0);
        let mid = card_opacity(&done, Some(HOLD + FADE / 2.0), true);
        assert!((mid - 0.5).abs() < 1e-3, "{mid}");
        assert_eq!(card_opacity(&done, Some(HOLD + FADE), true), 0.0);
        assert_eq!(card_opacity(&done, Some(HOLD - 0.1), false), 1.0);
        assert_eq!(card_opacity(&done, Some(HOLD), false), 0.0);
        // Something still going: solid, whatever the timer says.
        let running = steps(&Inputs {
            tex: TexSnap::Reading { done: 1, total: 2 },
            ..loaded()
        });
        assert_eq!(card_opacity(&running, Some(99.0), true), 1.0);
    }

    fn ask() -> Trigger {
        Trigger::default()
    }

    #[test]
    fn ask_prompts_and_never_starts_anything() {
        assert_eq!(
            missing_map_action(&ask(), || true),
            MissingMapAction::Prompt
        );
    }

    #[test]
    fn nothing_is_asked_for_screenshots_headless_renders_or_import_map() {
        for quiet_run in [
            quiet(true, false, false),
            quiet(false, true, false),
            quiet(false, false, true),
        ] {
            assert!(quiet_run);
            for setting in MissingMap::ALL {
                let t = Trigger {
                    quiet: quiet_run,
                    setting,
                    ..ask()
                };
                assert_eq!(missing_map_action(&t, || true), MissingMapAction::Nothing);
            }
        }
        assert!(!quiet(false, false, false));
        for setting in MissingMap::ALL {
            let t = Trigger {
                import_map_flag: true,
                setting,
                ..ask()
            };
            assert_eq!(missing_map_action(&t, || true), MissingMapAction::Nothing);
        }
    }

    #[test]
    fn the_tour_s_get_map_step_suppresses_the_prompt_and_the_auto_import() {
        for setting in MissingMap::ALL {
            let t = Trigger {
                tour_get_map: true,
                setting,
                ..ask()
            };
            assert_eq!(missing_map_action(&t, || true), MissingMapAction::Nothing);
        }
    }

    #[test]
    fn grid_for_now_and_the_grid_setting_ask_nothing() {
        for setting in MissingMap::ALL {
            let t = Trigger {
                grid_for_now: true,
                setting,
                ..ask()
            };
            assert_eq!(missing_map_action(&t, || true), MissingMapAction::Nothing);
        }
        let t = Trigger {
            setting: MissingMap::Grid,
            ..ask()
        };
        assert_eq!(missing_map_action(&t, || true), MissingMapAction::Nothing);
    }

    #[test]
    fn import_starts_once_when_it_can_else_it_asks() {
        let t = Trigger {
            setting: MissingMap::Import,
            ..ask()
        };
        assert_eq!(
            missing_map_action(&t, || true),
            MissingMapAction::StartImport
        );
        // The CLI or CS2 is missing: back to the prompt.
        assert_eq!(missing_map_action(&t, || false), MissingMapAction::Prompt);
        // Already tried, or the last try failed: the prompt, not a loop.
        let tried = Trigger {
            auto_tried: true,
            ..t.clone()
        };
        assert_eq!(
            missing_map_action(&tried, || true),
            MissingMapAction::Prompt
        );
        let failed = Trigger {
            failed: true,
            ..t.clone()
        };
        assert_eq!(
            missing_map_action(&failed, || true),
            MissingMapAction::Prompt
        );
        // While it runs, nothing.
        let busy = Trigger { busy: true, ..t };
        assert_eq!(
            missing_map_action(&busy, || true),
            MissingMapAction::Nothing
        );
    }

    #[test]
    fn can_import_is_only_asked_when_it_decides() {
        for setting in [MissingMap::Ask, MissingMap::Grid] {
            let t = Trigger { setting, ..ask() };
            missing_map_action(&t, || panic!("asked"));
        }
    }

    #[test]
    fn a_broken_glb_is_never_installed_and_leaves_no_temp_file() {
        let dir = temp_dir("copy-broken");
        let root = dir.join("maps");
        let good = map_import::tiny_glb();
        let mut long = good.clone();
        long.extend_from_slice(&[0; 8]);
        for (i, bytes) in [b"glTF".to_vec(), good[..20].to_vec(), long]
            .into_iter()
            .enumerate()
        {
            let src = dir.join(format!("bad{i}.glb"));
            std::fs::write(&src, &bytes).unwrap();
            let e = copy_map(&src, &root, "de_nuke", false).unwrap_err();
            assert!(e.contains("not a usable map"), "{e}");
            assert!(!root.join("de_nuke.glb").exists());
            assert!(!root.join("de_nuke.glb.copying").exists());
        }
        // A file that changes after it was checked: the staged copy is
        // checked again before it goes in.
        let src = dir.join("shrinks.glb");
        std::fs::write(&src, &good).unwrap();
        let e = copy_map_checked(&src, &root, "de_nuke", false, |_| {
            let _ = std::fs::write(&src, b"glTF");
            Some(u64::MAX)
        })
        .unwrap_err();
        assert!(e.contains("not a usable map"), "{e}");
        assert!(!root.join("de_nuke.glb").exists());
        assert!(!root.join("de_nuke.glb.copying").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_replaces_only_a_failed_map_sightline_installed() {
        let dir = temp_dir("copy-replace");
        let root = dir.join("maps");
        let target = root.join("de_nuke.glb");
        let src = dir.join("export.glb");
        std::fs::write(&src, map_import::tiny_glb()).unwrap();
        copy_map(&src, &root, "de_nuke", false).unwrap();
        assert!(
            map_import::installed_by_us(&target),
            "a copy records what it installed"
        );
        // Not asked to replace: never over it.
        let e = copy_map(&src, &root, "de_nuke", false).unwrap_err();
        assert!(e.contains("won't overwrite"), "{e}");
        // Sightline's own file, which failed to load: replaced.
        let mut other = map_import::tiny_glb();
        other[20..24].copy_from_slice(b"{ } ");
        std::fs::write(&src, &other).unwrap();
        copy_map(&src, &root, "de_nuke", true).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), other);
        assert!(map_import::installed_by_us(&target));
        // A file the user put there: kept, even when asked to replace.
        std::fs::write(&target, b"the user's own").unwrap();
        let e = copy_map(&src, &root, "de_nuke", true).unwrap_err();
        assert!(e.contains("won't overwrite"), "{e}");
        assert_eq!(std::fs::read(&target).unwrap(), b"the user's own");
        assert!(!root.join("de_nuke.glb.copying").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_map_that_failed_to_load_is_offered_again_only_when_sightline_installed_it() {
        let dir = temp_dir("failed-ours");
        let root = dir.join("maps");
        std::fs::create_dir_all(&root).unwrap();
        let cfg = Config {
            map_root: Some(root.clone()),
            ..Config::default()
        };
        let failed = MapStatus::Failed {
            path: PathBuf::from("de_nuke.glb"),
            error: "bad".into(),
        };
        let target = root.join("de_nuke.glb");
        std::fs::write(&target, b"glTF").unwrap();
        // The user's own file: not offered.
        assert_eq!(failed_install(&cfg, &failed, Some("de_nuke")), None);
        assert_eq!(missing_name(true, &failed, Some("de_nuke"), None), None);
        map_import::record_install(&target);
        let ours = failed_install(&cfg, &failed, Some("de_nuke"));
        assert_eq!(ours.as_deref(), Some("de_nuke"));
        assert_eq!(
            missing_name(true, &failed, Some("de_nuke"), ours.as_deref()),
            Some("de_nuke")
        );
        // Another demo's map, a file set with --map, one found in a
        // subfolder, or a map that didn't fail.
        assert_eq!(failed_install(&cfg, &failed, Some("de_dust2")), None);
        assert_eq!(
            missing_name(true, &failed, Some("de_dust2"), ours.as_deref()),
            None
        );
        let set = Config {
            map: Some(target.clone()),
            ..cfg.clone()
        };
        assert_eq!(failed_install(&set, &failed, Some("de_nuke")), None);
        let nested = MapStatus::Failed {
            path: PathBuf::from("de_nuke").join("de_nuke.glb"),
            error: "bad".into(),
        };
        assert_eq!(failed_install(&cfg, &nested, Some("de_nuke")), None);
        let loaded = MapStatus::Loaded {
            path: PathBuf::from("de_nuke.glb"),
        };
        assert_eq!(failed_install(&cfg, &loaded, Some("de_nuke")), None);
        assert_eq!(
            missing_name(true, &loaded, Some("de_nuke"), Some("de_nuke")),
            None
        );
        // Asked to import again: the file goes, so the import can put a new
        // one there; anyone else's stays.
        clear_failed(&cfg, &failed, ours.as_deref(), "de_nuke").unwrap();
        assert!(!target.exists());
        std::fs::write(&target, b"the user's own").unwrap();
        assert!(clear_failed(&cfg, &failed, ours.as_deref(), "de_nuke").is_err());
        assert!(target.exists());
        clear_failed(&cfg, &failed, None, "de_nuke").unwrap();
        assert!(target.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_load_always_asks_and_never_imports_by_itself() {
        for setting in [MissingMap::Ask, MissingMap::Import, MissingMap::Grid] {
            let t = Trigger {
                setting,
                load_failed: true,
                ..ask()
            };
            assert_eq!(
                missing_map_action(&t, || true),
                MissingMapAction::Prompt,
                "{setting:?}"
            );
            let busy = Trigger {
                busy: true,
                ..t.clone()
            };
            assert_eq!(
                missing_map_action(&busy, || true),
                MissingMapAction::Nothing
            );
        }
    }

    #[test]
    fn the_missing_map_is_the_demos_and_only_once_loaded() {
        let found = MapStatus::NotFound {
            map_name: "de_nuke".into(),
        };
        assert_eq!(
            missing_name(true, &found, Some("de_nuke"), None),
            Some("de_nuke")
        );
        assert_eq!(
            missing_name(true, &MapStatus::NotConfigured, Some("de_nuke"), None),
            Some("de_nuke")
        );
        // Still parsing, or no demo.
        assert_eq!(missing_name(false, &found, Some("de_nuke"), None), None);
        assert_eq!(missing_name(true, &found, None, None), None);
        // A NotFound left over from another demo.
        assert_eq!(missing_name(true, &found, Some("de_dust2"), None), None);
        assert_eq!(
            missing_name(true, &MapStatus::NoDemo, Some("de_nuke"), None),
            None
        );
        let loaded = MapStatus::Loaded {
            path: PathBuf::from("de_nuke.glb"),
        };
        assert_eq!(missing_name(true, &loaded, Some("de_nuke"), None), None);
    }

    #[test]
    fn the_counter_counts() {
        let c = Counter::default();
        assert_eq!(c.get(), (0, 0));
        c.set_total(3);
        c.tick();
        c.tick();
        assert_eq!(c.get(), (2, 3));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sightline-loading-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_picked_glb_is_copied_in_under_the_maps_name_and_never_over_a_file() {
        let dir = temp_dir("copy");
        let src = dir.join("export.glb");
        let glb = map_import::tiny_glb();
        std::fs::write(&src, &glb).unwrap();
        let root = dir.join("maps");
        copy_map(&src, &root, "de_nuke", false).unwrap();
        assert_eq!(std::fs::read(root.join("de_nuke.glb")).unwrap(), glb);
        assert!(!root.join("de_nuke.glb.copying").exists());
        // Never over an existing file.
        let e = copy_map(&src, &root, "de_nuke", false).unwrap_err();
        assert!(e.contains("won't overwrite"), "{e}");
        // Not a glb, and not a usable name.
        let text = dir.join("notes.glb");
        std::fs::write(&text, b"hello").unwrap();
        assert!(
            copy_map(&text, &root, "de_dust2", false)
                .unwrap_err()
                .contains("not a binary glTF")
        );
        assert!(!root.join("de_dust2.glb").exists());
        assert!(copy_map(&src, &root, "../evil", false).is_err());
        assert!(copy_map(&dir.join("missing.glb"), &root, "de_x", false).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_that_would_eat_the_reserve_is_refused_before_writing() {
        use crate::collision_export::RESERVE;
        let dir = temp_dir("copy-disk");
        let src = dir.join("export.glb");
        let glb = map_import::tiny_glb();
        let len = glb.len() as u64;
        std::fs::write(&src, &glb).unwrap();
        let root = dir.join("maps");
        // Free space short of reserve + the file: refused, nothing written.
        let e = copy_map_checked(&src, &root, "de_nuke", false, |_| Some(RESERVE + len - 1))
            .unwrap_err();
        assert!(e.contains("free"), "{e}");
        assert!(e.contains("not copying"), "{e}");
        assert!(!root.join("de_nuke.glb").exists());
        assert!(!root.join("de_nuke.glb.copying").exists());
        // Exactly enough copies.
        copy_map_checked(&src, &root, "de_nuke", false, |_| Some(RESERVE + len)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copy_that_leaves_the_drive_under_the_floor_is_taken_back() {
        use crate::collision_export::{FLOOR, RESERVE};
        use std::cell::Cell;
        let dir = temp_dir("copy-floor");
        let src = dir.join("export.glb");
        let glb = map_import::tiny_glb();
        std::fs::write(&src, &glb).unwrap();
        let root = dir.join("maps");
        // Room to start, then something else fills the drive while it copies.
        let reads = Cell::new(0);
        let e = copy_map_checked(&src, &root, "de_nuke", false, |_| {
            reads.set(reads.get() + 1);
            Some(if reads.get() == 1 {
                RESERVE + glb.len() as u64
            } else {
                FLOOR - 1
            })
        })
        .unwrap_err();
        assert!(e.contains("free on"), "{e}");
        assert_eq!(reads.get(), 2, "read again after the copy");
        assert!(!root.join("de_nuke.glb").exists());
        assert!(!root.join("de_nuke.glb.copying").exists());
        // Free space that can't be read refuses, before writing.
        let e = copy_map_checked(&src, &root, "de_dust2", false, |_| None).unwrap_err();
        assert!(e.contains("can't read the free space"), "{e}");
        assert!(!root.join("de_dust2.glb.copying").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `<map>.glb.copying` left by a copy that never finished (Sightline
    /// closed mid-copy) is removed when the next copy of that map starts,
    /// even one that is then refused; another map's is left alone.
    #[test]
    fn a_stale_copy_is_removed_when_the_next_copy_starts() {
        let dir = temp_dir("copy-stale");
        let src = dir.join("export.glb");
        std::fs::write(&src, map_import::tiny_glb()).unwrap();
        let root = dir.join("maps");
        std::fs::create_dir_all(&root).unwrap();
        let stale = root.join("de_nuke.glb.copying");
        let other = root.join("de_dust2.glb.copying");
        std::fs::write(&stale, b"half a map").unwrap();
        std::fs::write(&other, b"half a map").unwrap();
        // Refused before it copies (no free space): the stale file still goes.
        assert!(copy_map_checked(&src, &root, "de_nuke", false, |_| Some(0)).is_err());
        assert!(!stale.exists());
        assert!(other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
