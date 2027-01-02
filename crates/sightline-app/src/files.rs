//! File actions (Phase 5): New, Open, Open demo, Save, Save as, Exit, the
//! system file dialogs, drag and drop, the recent list and the window title.
//!
//! Every way of asking for one of these (menu, toolbar, start screen,
//! hotkeys, dropping a file, closing the window) sends an [`AppCommand`];
//! [`run_commands`] is the only place that acts on them. Actions that would
//! drop unsaved changes (New, Open, another demo, Exit) go through [`UnsavedGuard`]: the UI
//! shows "Save changes?" and answers with [`AppCommand::Answer`]. Choosing
//! Save writes the project and goes on only once the editor reports
//! [`ProjectEvent::Saved`]; a failed or cancelled save drops the action.
//!
//! A project belongs to one match: opening another demo starts a new project
//! ([`demo_for`]). Only when the project's own demo can't be read does
//! Sightline ask whether the demo is a good copy of the same match.
//!
//! Dialogs are rfd's synchronous `FileDialog` (research §14), each run on
//! its own thread so Bevy keeps drawing; the result comes back over a
//! channel polled every frame. One dialog at a time: a request while one is
//! open is ignored. While a dialog is open Sightline stops drawing every
//! frame ([`idle_while_dialog`]) and wakes only on window events or every
//! [`DIALOG_WAKE`], so it doesn't keep the GPU and the compositor busy behind
//! the dialog.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::window::{FileDragAndDrop, PrimaryWindow, WindowCloseRequested};
use bevy::winit::{UpdateMode, WinitSettings};
use bevy_egui::input::egui_wants_any_keyboard_input;
use sightline_hlae::output::existing_ancestor;

use crate::bindings::{Action, Bindings};
use crate::collision_export::CollisionImport;
use crate::config::{Args, Config};
use crate::demo::{AppConfig, DemoStatus, OpenDemo};
use crate::editor::{NewProject, OpenProject, ProjectEvent, ProjectState, SaveProject};
use crate::map_import::MapImport;
use crate::player_models::PlayerModels;
use crate::project::{Document, with_extension};
use crate::record::Recorder;
use crate::settings::{UserSettingsFile, same_file};

pub struct FilesPlugin;

impl Plugin for FilesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FileDialogs>()
            .init_resource::<UnsavedGuard>()
            .init_resource::<DropHover>()
            .add_message::<AppCommand>()
            .add_systems(
                Update,
                (
                    file_hotkeys.run_if(not(egui_wants_any_keyboard_input)),
                    drag_and_drop,
                    close_requested,
                    run_commands,
                    exit_when_stopped,
                    poll_dialog,
                    idle_while_dialog,
                    project_events,
                    window_title,
                )
                    .chain(),
            );
    }
}

/// The command line, kept so Settings > Paths can work out again which
/// paths the user's settings may fill (see `Config::load`).
#[derive(Resource, Clone, Debug)]
pub struct StartArgs(pub Args);

/// A file action, from anywhere in the UI.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum AppCommand {
    NewProject,
    OpenProjectDialog,
    OpenProject(PathBuf),
    OpenDemoDialog,
    OpenDemo(PathBuf),
    Save,
    SaveAs,
    Exit,
    /// Play in CS2's CS2 has closed after an Exit (`preview::status`): exit
    /// now, after the same checks as Exit, asking about unsaved changes
    /// again only if the project changed since the first answer.
    FinishExit,
    /// That CS2 never opened: Sightline stays open, and the Exit is
    /// forgotten (`preview::status`).
    CancelExit,
    /// Close Sightline and install the downloaded update (`app_update`).
    InstallUpdate,
    /// Open a dialog for something else (a setting, a moved project, a
    /// demo folder).
    Pick(PickFor),
    /// Set or clear a Settings > Paths entry.
    SetPath(PathSetting, Option<PathBuf>),
    /// The answer to "Save changes?".
    Answer(Answer),
    /// The answer to "Stop it and close?".
    StopAndExit(bool),
    /// The answer to "Is this the same match?": keep the project for the
    /// demo, start a new one, or `None` to leave it all.
    SameMatch(Option<bool>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Save,
    DontSave,
    Cancel,
}

/// What a file dialog is for.
#[derive(Clone, Debug, PartialEq)]
pub enum PickFor {
    OpenProject,
    OpenDemo,
    SaveAs,
    /// A recent project that has moved: find it again.
    Locate(PathBuf),
    Setting(PathSetting),
    AddDemoFolder,
    /// The open project's render folder (Render tab, Browse).
    RenderFolder,
    /// A colour grade's LUT file; the id is the Look card's, so the path
    /// goes back to the card that asked (`ui::visual_options`).
    Lut(String),
    /// A map's `.glb`, for the demo's map with this name (`loading`).
    MapGlb(String),
}

/// A path set in Settings > Paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathSetting {
    Hlae,
    Steam,
    Cs2,
    Source2Viewer,
    Maps,
    Render,
}

impl PathSetting {
    pub const ALL: [PathSetting; 6] = [
        Self::Hlae,
        Self::Steam,
        Self::Cs2,
        Self::Source2Viewer,
        Self::Maps,
        Self::Render,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hlae => "HLAE folder",
            Self::Steam => "Steam folder",
            Self::Cs2 => "cs2.exe",
            Self::Source2Viewer => "Source2Viewer-CLI.exe",
            Self::Maps => "Map folder",
            Self::Render => "Render folder",
        }
    }

    fn is_file(self) -> bool {
        matches!(self, Self::Cs2 | Self::Source2Viewer)
    }

    pub fn get(self, p: &crate::settings::UserPaths) -> Option<&PathBuf> {
        match self {
            Self::Hlae => p.hlae_dir.as_ref(),
            Self::Steam => p.steam_dir.as_ref(),
            Self::Cs2 => p.cs2_exe.as_ref(),
            Self::Source2Viewer => p.source2viewer_cli.as_ref(),
            Self::Maps => p.maps_dir.as_ref(),
            Self::Render => p.render_dir.as_ref(),
        }
    }

    pub fn set(self, p: &mut crate::settings::UserPaths, v: Option<PathBuf>) {
        let slot = match self {
            Self::Hlae => &mut p.hlae_dir,
            Self::Steam => &mut p.steam_dir,
            Self::Cs2 => &mut p.cs2_exe,
            Self::Source2Viewer => &mut p.source2viewer_cli,
            Self::Maps => &mut p.maps_dir,
            Self::Render => &mut p.render_dir,
        };
        *slot = v;
    }
}

enum DialogKind {
    File,
    Folder,
    Save,
}

impl PickFor {
    fn title(&self) -> String {
        match self {
            Self::OpenProject => "Open project".into(),
            Self::OpenDemo => "Open demo".into(),
            Self::SaveAs => "Save project as".into(),
            Self::Locate(p) => format!(
                "Locate {}",
                p.file_name()
                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
            ),
            Self::Setting(s) => format!("Choose the {}", s.label()),
            Self::AddDemoFolder => "Add a folder to search for demos".into(),
            Self::RenderFolder => "Choose where this project's renders go".into(),
            Self::Lut(_) => "Choose a LUT".into(),
            Self::MapGlb(name) => format!("Choose the .glb for {name}"),
        }
    }

    fn kind(&self) -> DialogKind {
        match self {
            Self::SaveAs => DialogKind::Save,
            Self::Setting(s) if !s.is_file() => DialogKind::Folder,
            Self::AddDemoFolder | Self::RenderFolder => DialogKind::Folder,
            _ => DialogKind::File,
        }
    }

    fn filters(&self) -> Vec<(&'static str, &'static [&'static str])> {
        match self {
            Self::OpenProject | Self::SaveAs | Self::Locate(_) => {
                vec![("Sightline project", &["sightline"])]
            }
            Self::OpenDemo => vec![("CS2 demo", &["dem"])],
            Self::Setting(s) if s.is_file() => vec![("Program", &["exe"])],
            Self::Lut(_) => vec![("LUT", &sightline_core::grade::LUT_EXTENSIONS)],
            Self::MapGlb(_) => vec![("Map (glTF binary)", &["glb"])],
            _ => Vec::new(),
        }
    }
}

/// A file picked in a dialog.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub what: PickFor,
    pub path: PathBuf,
}

/// The open dialog, if any.
#[derive(Resource, Default)]
pub struct FileDialogs {
    /// A `Mutex` only because resources must be `Sync`; one system reads it.
    pending: Option<(PickFor, Mutex<Receiver<Option<PathBuf>>>)>,
}

impl FileDialogs {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Show a dialog on its own thread. Ignored while one is open.
    fn open(&mut self, what: PickFor, dir: Option<PathBuf>, file_name: Option<String>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        let job = what.clone();
        std::thread::spawn(move || {
            let mut d = rfd::FileDialog::new().set_title(job.title());
            if let Some(dir) = dir.filter(|d| d.is_dir()) {
                d = d.set_directory(dir);
            }
            for (name, exts) in job.filters() {
                d = d.add_filter(name, exts);
            }
            let picked = match job.kind() {
                DialogKind::File => d.pick_file(),
                DialogKind::Folder => d.pick_folder(),
                DialogKind::Save => {
                    if let Some(n) = file_name {
                        d = d.set_file_name(n);
                    }
                    d.save_file()
                }
            };
            // A folder dialog can leave the program in the picked folder.
            if let Err(e) = crate::folder::leave() {
                warn!("after a file dialog: {e:#}");
            }
            // The receiver is gone only if the app is closing.
            let _ = tx.send(picked);
        });
        self.pending = Some((what, Mutex::new(rx)));
    }
}

/// An action waiting on unsaved changes.
#[derive(Clone, Debug, PartialEq)]
pub enum Then {
    New,
    Open(PathBuf),
    OpenDialog,
    /// Open a demo of another match, in a new project.
    OpenDemo(PathBuf),
    Exit,
    /// Close Sightline and run the downloaded update's installer.
    InstallUpdate,
}

impl Then {
    /// "Start a new project", for the prompt.
    pub fn describe(&self) -> String {
        match self {
            Self::New => "starting a new project".into(),
            Self::Open(p) | Self::OpenDemo(p) => format!(
                "opening {}",
                p.file_stem()
                    .map_or_else(String::new, |s| s.to_string_lossy().into_owned())
            ),
            Self::OpenDialog => "opening another project".into(),
            Self::Exit => "closing Sightline".into(),
            Self::InstallUpdate => "installing the update".into(),
        }
    }
}

/// "Save changes?" state.
#[derive(Resource, Default, Debug)]
pub struct UnsavedGuard {
    /// Shown as a prompt while set.
    pub prompt: Option<Then>,
    /// Saving; run this once the save succeeds.
    waiting: Option<Then>,
    /// The document as it was when Exit was confirmed while Play in CS2's
    /// CS2 closes first.
    exit_as: Option<Document>,
    /// "A clip is being drawn. Stop it and close?" is open.
    pub stop: bool,
    /// "Is this the same match?" is open, about this demo.
    pub same_match: Option<PathBuf>,
    /// It was stopped, and Sightline closes once it has ended. The document
    /// as it was at that answer.
    stopping: Option<Document>,
}

impl UnsavedGuard {
    /// A question about closing or saving is open.
    pub fn asks(&self) -> bool {
        self.prompt.is_some() || self.stop || self.same_match.is_some()
    }
}

/// A file being dragged over the window (for the drop hint).
#[derive(Resource, Default, Debug)]
pub struct DropHover(pub Option<PathBuf>);

/// How long `is_file_cached` and `exists_cached` reuse an answer.
const FS_CACHE_TTL: Duration = Duration::from_secs(2);

type FsCache = HashMap<(PathBuf, bool), (Instant, bool)>;
static FS_CACHE: LazyLock<Mutex<FsCache>> = LazyLock::new(Default::default);

/// `Path::is_file`, remembered for `FS_CACHE_TTL`. The recent-project lists
/// and Settings > Paths are drawn every frame; asking the file system each
/// time is wasted work, and on a slow or disconnected network drive it
/// stalls the frame.
pub fn is_file_cached(path: &Path) -> bool {
    fs_cached(path, true)
}

/// `Path::exists`, remembered like `is_file_cached`.
pub fn exists_cached(path: &Path) -> bool {
    fs_cached(path, false)
}

fn fs_cached(path: &Path, file: bool) -> bool {
    let now = Instant::now();
    let key = (path.to_path_buf(), file);
    let mut cache = FS_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(&(at, v)) = cache.get(&key)
        && now.duration_since(at) < FS_CACHE_TTL
    {
        return v;
    }
    let v = if file { path.is_file() } else { path.exists() };
    if cache.len() > 256 {
        cache.retain(|_, (at, _)| now.duration_since(*at) < FS_CACHE_TTL);
    }
    cache.insert(key, (now, v));
    v
}

/// What a dropped or opened file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Demo,
    Project,
    Other,
}

pub fn file_kind(path: &Path) -> FileKind {
    match path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .as_deref()
    {
        Some("dem") => FileKind::Demo,
        Some("sightline") => FileKind::Project,
        _ => FileKind::Other,
    }
}

/// The window title: project name, a dot when unsaved, then the app.
pub fn title(file: Option<&Path>, dirty: bool) -> String {
    let name = file.and_then(Path::file_stem).map_or_else(
        || "Untitled".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    );
    let dot = if dirty { " \u{25CF}" } else { "" };
    format!("{name}{dot} \u{2014} Sightline")
}

// ---------------------------------------------------------------------------
// Systems.

fn file_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Res<Bindings>,
    mut commands: MessageWriter<AppCommand>,
    mut ui: ResMut<crate::menu::Windows>,
) {
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    for action in bindings.fired(|k| keys.just_pressed(k), shift, ctrl, alt) {
        let cmd = match action {
            Action::NewProject => AppCommand::NewProject,
            Action::OpenProject => AppCommand::OpenProjectDialog,
            Action::OpenDemo => AppCommand::OpenDemoDialog,
            Action::Save => AppCommand::Save,
            Action::SaveAs => AppCommand::SaveAs,
            Action::Settings => {
                ui.settings = true;
                continue;
            }
            _ => continue,
        };
        commands.write(cmd);
    }
}

/// What opening a demo does to the open project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemoFor {
    /// The project is for this demo, or had none yet: it stays.
    Project,
    /// The project's own demo can't be read, so this may be a good copy.
    Ask,
    /// Another match: a new project.
    New,
}

/// What opening `demo` does to the project, which `holds` something (it has
/// a file, or a camera), with `status` the demo that is open now.
fn demo_for(status: &DemoStatus, holds: bool, demo: &Path) -> DemoFor {
    let absolute = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let (now, readable) = match status {
        DemoStatus::NoDemo => return DemoFor::Project,
        DemoStatus::Loading { path, .. } => (path, true),
        DemoStatus::Ready { path, .. } => (path, status.recording_refusal().is_none()),
        DemoStatus::Failed { path, .. } => (path, false),
    };
    if same_file(&absolute(now), &absolute(demo)) {
        DemoFor::Project
    } else if holds && !readable {
        DemoFor::Ask
    } else {
        DemoFor::New
    }
}

fn drag_and_drop(
    mut drops: MessageReader<FileDragAndDrop>,
    mut hover: ResMut<DropHover>,
    mut commands: MessageWriter<AppCommand>,
    mut state: ResMut<ProjectState>,
) {
    for d in drops.read() {
        match d {
            FileDragAndDrop::HoveredFile { path_buf, .. } => hover.0 = Some(path_buf.clone()),
            FileDragAndDrop::HoveredFileCanceled { .. } => hover.0 = None,
            FileDragAndDrop::DroppedFile { path_buf, .. } => {
                hover.0 = None;
                match file_kind(path_buf) {
                    FileKind::Demo => {
                        commands.write(AppCommand::OpenDemo(path_buf.clone()));
                    }
                    FileKind::Project => {
                        commands.write(AppCommand::OpenProject(path_buf.clone()));
                    }
                    FileKind::Other => {
                        state.error("Drop a .dem demo or a .sightline project.");
                    }
                }
            }
        }
    }
}

fn close_requested(
    mut requests: MessageReader<WindowCloseRequested>,
    primary: Query<(), With<PrimaryWindow>>,
    mut commands: MessageWriter<AppCommand>,
) {
    if requests
        .read()
        .any(|request| primary.contains(request.window))
    {
        commands.write(AppCommand::Exit);
    }
}

/// The two things that run Source2Viewer-CLI and write into the map folder.
/// Nested in [`Doers`] for Bevy's 16-parameter limit.
#[derive(SystemParam)]
struct Exports<'w> {
    map: Res<'w, MapImport>,
    collision: Res<'w, CollisionImport>,
    models: Res<'w, PlayerModels>,
    /// Play in CS2: closing Sightline closes CS2 first.
    preview: ResMut<'w, crate::preview::Preview>,
    capture: Res<'w, crate::bodies::CaptureJob>,
    addons: Res<'w, crate::addons::AddonPage>,
    renderers: Res<'w, crate::renderer::Renderers>,
}

impl Exports<'_> {
    /// What stops Sightline closing, in words, if anything: closing mid-export
    /// would leave the CLI and its scratch folder behind, and closing during
    /// a body capture would leave CS2's settings unrestored.
    fn blocking(&self) -> Option<Cow<'static, str>> {
        if self.capture.running() {
            return Some(
                "A body capture is running in CS2; wait for it to finish, or close CS2 to \
                 stop it; Sightline puts its settings back."
                    .into(),
            );
        }
        if self.addons.blocks_closing() {
            return Some(
                "Sightline is working on an add-on; cancel it in Settings > Add-ons, or wait \
                 until it is done."
                    .into(),
            );
        }
        if let Some(why) = self.renderers.blocks_closing() {
            return Some(why.into());
        }
        close_blocker(
            self.map.is_running(),
            self.collision.is_running(),
            self.models.exporting(),
            crate::loading::copy_running(),
        )
        .map(Cow::from)
    }
}

/// While a render is stopped to close Sightline.
const STOPPING: &str = "Stopping the render. Sightline closes once its pictures are safe.";

/// After CS2 closed for an Exit: ask about unsaved changes again only if
/// the project changed since that Exit was confirmed.
fn finish_needs_prompt(dirty: bool, unchanged_since: bool) -> bool {
    dirty && !unchanged_since
}

/// Why closing is refused while a map import, a collision export, a
/// player model export (or a cancelled one still cleaning up) or a map copy
/// (Choose a .glb…, which can't be cancelled) runs.
fn close_blocker(
    map_import: bool,
    collision_export: bool,
    model_export: bool,
    map_copy: bool,
) -> Option<&'static str> {
    if map_import {
        Some("A map import is running; cancel it in the Map tab first.")
    } else if collision_export {
        Some(
            "A collision export is running; cancel it in the Path card first \
             (Sightline then removes its scratch files).",
        )
    } else if model_export {
        Some(
            "Sightline is exporting player models; cancel them in the loading \
             card, then close once they have stopped.",
        )
    } else if map_copy {
        Some("Sightline is copying a map into the map folder; close once it has finished.")
    } else {
        None
    }
}

/// Everything `run_commands` can do.
#[derive(SystemParam)]
pub(crate) struct Doers<'w> {
    dialogs: ResMut<'w, FileDialogs>,
    guard: ResMut<'w, UnsavedGuard>,
    state: ResMut<'w, ProjectState>,
    doc: ResMut<'w, Document>,
    cfg: ResMut<'w, AppConfig>,
    demo_status: Res<'w, DemoStatus>,
    recorder: Res<'w, Recorder>,
    exports: Exports<'w>,
    user: ResMut<'w, UserSettingsFile>,
    args: Option<Res<'w, StartArgs>>,
    windows: ResMut<'w, crate::menu::Windows>,
    open: MessageWriter<'w, OpenProject>,
    new: MessageWriter<'w, NewProject>,
    save: MessageWriter<'w, SaveProject>,
    demo: MessageWriter<'w, OpenDemo>,
    exit: MessageWriter<'w, AppExit>,
}

impl Doers<'_> {
    fn guarded(&mut self, then: Then) {
        if self.state.is_dirty(&self.doc) {
            self.guard.prompt = Some(then);
        } else {
            self.run(then);
        }
    }

    fn run(&mut self, then: Then) {
        match then {
            Then::New => {
                self.new.write(NewProject);
                self.windows.close_start_screen();
            }
            Then::Open(p) => {
                if self.demo_status.is_loading() {
                    self.state
                        .error("Wait for the demo to finish loading, then open the project.");
                    return;
                }
                self.open.write(OpenProject(p));
                self.windows.close_start_screen();
            }
            Then::OpenDialog => self.pick(PickFor::OpenProject),
            Then::OpenDemo(p) => {
                if self.demo_status.is_loading() {
                    self.state.error("A demo is already loading.");
                    return;
                }
                // An untouched new project already is one.
                if self.state.file.is_some() || self.state.is_dirty(&self.doc) {
                    self.new.write(NewProject);
                }
                // The last project's map; this demo's is found by its name.
                self.cfg.0.map = None;
                self.load_demo(p);
            }
            Then::Exit => {
                if self.guard.stopping.is_some() && self.exports.renderers.running() {
                    self.state.info(STOPPING);
                } else if self.exports.renderers.running() && !self.recorder.busy() {
                    self.guard.stop = true;
                } else if !self.can_close() {
                    // `can_close` said why.
                } else if self.exports.preview.alive() {
                    // CS2's settings go back once it has exited; then
                    // `preview::status` asks again (`FinishExit`).
                    self.guard.exit_as = Some(self.doc.clone());
                    self.exports.preview.exit_after = true;
                    self.exports.preview.want = Some(crate::preview::Want::Close);
                    self.state
                        .info("Closing CS2 first; Sightline closes once CS2's settings are back.");
                } else {
                    self.exit.write(AppExit::Success);
                }
            }
            // `app_update` starts the installer and closes Sightline.
            Then::InstallUpdate => {
                if self.exports.preview.alive() {
                    self.state
                        .error("Close the preview CS2 first (Close CS2 at the top of the window).");
                } else if self.can_close() {
                    self.windows.install_update = true;
                }
            }
        }
    }

    /// Nothing is running that closing Sightline would break; says why if
    /// something is.
    fn can_close(&mut self) -> bool {
        if self.recorder.busy() {
            self.state.error(
                "A render is running; wait for it to finish (Sightline puts \
                 CS2's settings back afterwards).",
            );
            false
        } else if let Some(why) = self.exports.blocking() {
            self.state.error(why);
            false
        } else {
            true
        }
    }

    fn save(&mut self) {
        match self.state.file.clone() {
            Some(f) => {
                self.save.write(SaveProject(f));
            }
            None => self.pick(PickFor::SaveAs),
        }
    }

    fn pick(&mut self, what: PickFor) {
        let recent_dir = || {
            self.user
                .settings
                .recent
                .first()
                .and_then(|r| r.path.parent().map(Path::to_path_buf))
        };
        let project_dir = self
            .state
            .file
            .as_ref()
            .and_then(|f| f.parent().map(Path::to_path_buf));
        let demo_dir = self
            .cfg
            .0
            .demo
            .as_ref()
            .and_then(|d| d.parent().map(Path::to_path_buf));
        let (dir, name) = match &what {
            PickFor::OpenProject => (project_dir.or_else(recent_dir), None),
            PickFor::SaveAs => {
                let name = self
                    .state
                    .file
                    .as_ref()
                    .and_then(|f| f.file_name())
                    .map_or_else(
                        || "Untitled.sightline".to_owned(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                (project_dir.or_else(recent_dir), Some(name))
            }
            PickFor::OpenDemo => (
                demo_dir.or_else(|| crate::start_screen::replays_dir(&self.cfg.0)),
                None,
            ),
            PickFor::Locate(old) => (
                old.parent()
                    .filter(|d| d.is_dir())
                    .map(Path::to_path_buf)
                    .or_else(recent_dir),
                None,
            ),
            PickFor::Setting(s) => (
                s.get(&self.user.settings.paths)
                    .and_then(|p| if s.is_file() { p.parent() } else { Some(p) })
                    .map(Path::to_path_buf),
                None,
            ),
            PickFor::AddDemoFolder | PickFor::Lut(_) | PickFor::MapGlb(_) => (None, None),
            PickFor::RenderFolder => (
                existing_ancestor(
                    &self
                        .cfg
                        .0
                        .render_root(self.doc.render.output_dir.as_deref()),
                ),
                None,
            ),
        };
        self.dialogs.open(what, dir, name);
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.user.save() {
            self.state.error(format!("Settings not saved: {e:#}"));
        }
    }

    /// A path picked in a dialog.
    fn picked(&mut self, p: Picked) {
        match p.what {
            // The unsaved prompt (if any) came before the dialog.
            PickFor::OpenProject => self.run(Then::Open(p.path)),
            PickFor::OpenDemo => self.open_demo(p.path),
            PickFor::SaveAs => {
                self.save.write(SaveProject(with_extension(&p.path)));
            }
            PickFor::Locate(old) => {
                self.user.settings.remove_recent(&old);
                self.save_settings();
                self.guarded(Then::Open(p.path));
            }
            PickFor::Setting(s) => self.set_path(s, Some(p.path)),
            PickFor::AddDemoFolder => {
                if self.user.settings.add_demo_folder(p.path) {
                    self.save_settings();
                }
            }
            // An edit like any other: one undo step, saved with the project.
            PickFor::RenderFolder => self.doc.render.output_dir = Some(p.path),
            // Handed to the Look card that asked, which makes the edit.
            PickFor::Lut(id) => self.windows.picked_lut = Some((id, p.path)),
            // Copied into the map folder by `loading`, which then reloads.
            PickFor::MapGlb(name) => self.windows.picked_map = Some((name, p.path)),
        }
    }

    fn open_demo(&mut self, path: PathBuf) {
        if self.demo_status.is_loading() {
            self.state.error("A demo is already loading.");
            return;
        }
        let holds =
            self.state.file.is_some() || !self.doc.paths.is_empty() || !self.doc.shots.is_empty();
        match demo_for(&self.demo_status, holds, &path) {
            DemoFor::Project => self.load_demo(path),
            DemoFor::Ask => self.guard.same_match = Some(path),
            DemoFor::New => self.guarded(Then::OpenDemo(path)),
        }
    }

    fn load_demo(&mut self, path: PathBuf) {
        self.demo.write(OpenDemo(path));
        self.windows.close_start_screen();
    }

    /// Change a Settings > Paths entry, save it, and use it now where the
    /// command line and the `--config` file leave it to the settings. The
    /// map folder is fixed at startup, so it waits for a restart.
    fn set_path(&mut self, s: PathSetting, v: Option<PathBuf>) {
        s.set(&mut self.user.settings.paths, v);
        self.save_settings();
        if s == PathSetting::Maps {
            self.state
                .info("Map folder saved; it is used from the next start.");
            return;
        }
        let Some(args) = &self.args else {
            return;
        };
        match Config::load(&args.0, None, &self.user.settings.paths) {
            Ok(c) => {
                let cfg = &mut self.cfg.0;
                cfg.installs = c.installs;
                cfg.source2viewer_cli = c.source2viewer_cli;
                cfg.render_dir = c.render_dir;
                self.state.info(format!("{} saved.", s.label()));
            }
            Err(e) => self.state.error(format!("{e:#}")),
        }
    }
}

fn run_commands(mut commands: MessageReader<AppCommand>, mut d: Doers) {
    for cmd in commands.read().cloned().collect::<Vec<_>>() {
        match cmd {
            AppCommand::NewProject => d.guarded(Then::New),
            AppCommand::OpenProjectDialog => d.guarded(Then::OpenDialog),
            AppCommand::OpenProject(p) => d.guarded(Then::Open(p)),
            AppCommand::OpenDemoDialog => d.pick(PickFor::OpenDemo),
            AppCommand::OpenDemo(p) => d.open_demo(p),
            AppCommand::Save => d.save(),
            AppCommand::SaveAs => d.pick(PickFor::SaveAs),
            AppCommand::Exit => d.guarded(Then::Exit),
            AppCommand::FinishExit => {
                let Some(confirmed) = d.guard.exit_as.take() else {
                    continue;
                };
                if !d.can_close() {
                    // `can_close` said why; Sightline stays open.
                } else if finish_needs_prompt(d.state.is_dirty(&d.doc), *d.doc == confirmed) {
                    d.guard.prompt = Some(Then::Exit);
                } else {
                    d.exit.write(AppExit::Success);
                }
            }
            AppCommand::CancelExit => d.guard.exit_as = None,
            AppCommand::StopAndExit(yes) => {
                d.guard.stop = false;
                if yes {
                    d.exports.renderers.stop();
                    d.guard.stopping = Some(d.doc.clone());
                    d.state.info(STOPPING);
                }
            }
            AppCommand::SameMatch(keep) => {
                let Some(demo) = d.guard.same_match.take() else {
                    continue;
                };
                match keep {
                    Some(true) => d.load_demo(demo),
                    Some(false) => d.guarded(Then::OpenDemo(demo)),
                    None => {}
                }
            }
            AppCommand::InstallUpdate => d.guarded(Then::InstallUpdate),
            AppCommand::Pick(what) => d.pick(what),
            AppCommand::SetPath(s, v) => d.set_path(s, v),
            AppCommand::Answer(a) => {
                let Some(then) = d.guard.prompt.take() else {
                    continue;
                };
                match a {
                    Answer::Save => {
                        d.guard.waiting = Some(then);
                        d.save();
                    }
                    Answer::DontSave => d.run(then),
                    Answer::Cancel => {}
                }
            }
        }
    }
}

/// Close once the render that was stopped for it has ended.
fn exit_when_stopped(mut d: Doers) {
    // Also while it saves something.
    if d.guard.stopping.is_none() || d.exports.renderers.blocks_closing().is_some() {
        return;
    }
    let Some(confirmed) = d.guard.stopping.take() else {
        return;
    };
    if finish_needs_prompt(d.state.is_dirty(&d.doc), *d.doc == confirmed) {
        d.guard.prompt = Some(Then::Exit);
    } else {
        d.run(Then::Exit);
    }
}

pub(crate) fn poll_dialog(mut d: Doers) {
    let Some((what, rx)) = &mut d.dialogs.pending else {
        return;
    };
    let rx = rx.get_mut().unwrap_or_else(|e| e.into_inner());
    let picked = match rx.try_recv() {
        Ok(p) => p,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
    };
    let what = what.clone();
    d.dialogs.pending = None;
    match picked {
        Some(path) => d.picked(Picked { what, path }),
        None => {
            // A cancelled Save as drops whatever was waiting on it.
            if what == PickFor::SaveAs {
                d.guard.waiting = None;
            }
        }
    }
}

/// How often Sightline wakes while a file dialog is open, to see whether it
/// has closed. Window events (the dialog closing hands focus back) wake it
/// sooner.
pub const DIALOG_WAKE: Duration = Duration::from_millis(250);

/// Update modes while a file dialog is open: no continuous drawing, focused
/// or not (the dialog has focus, so Bevy's own unfocused mode would still
/// draw at 60 Hz).
fn dialog_settings() -> WinitSettings {
    WinitSettings {
        focused_mode: UpdateMode::reactive_low_power(DIALOG_WAKE),
        unfocused_mode: UpdateMode::reactive_low_power(DIALOG_WAKE),
    }
}

/// Swap in [`dialog_settings`] while a dialog is open and put the previous
/// settings back once it closes.
fn idle_while_dialog(
    dialogs: Res<FileDialogs>,
    winit: Option<ResMut<WinitSettings>>,
    mut saved: Local<Option<WinitSettings>>,
) {
    let Some(mut winit) = winit else {
        return;
    };
    match (dialogs.busy(), saved.take()) {
        (true, None) => *saved = Some(std::mem::replace(&mut *winit, dialog_settings())),
        (true, Some(s)) => *saved = Some(s),
        (false, Some(s)) => *winit = s,
        (false, None) => {}
    }
}

/// Keep the recent list current, and go on with an action that waited for
/// a save.
fn project_events(mut events: MessageReader<ProjectEvent>, mut d: Doers) {
    for e in events.read().cloned().collect::<Vec<_>>() {
        let saved = matches!(e, ProjectEvent::Saved(_));
        match e {
            ProjectEvent::Opened(entry) | ProjectEvent::Saved(entry) => {
                d.user.settings.touch_recent(entry);
                d.save_settings();
                if saved && let Some(then) = d.guard.waiting.take() {
                    d.run(then);
                }
            }
            ProjectEvent::SaveFailed => d.guard.waiting = None,
        }
    }
}

fn window_title(
    state: Res<ProjectState>,
    doc: Res<Document>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    let t = title(state.file.as_deref(), state.is_dirty(&doc));
    if window.title != t {
        window.title = t;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::CameraPath;
    use sightline_demo::LoadSource;
    use sightline_hlae::patch::PatchCheck;

    fn ready(path: &str, source: LoadSource) -> DemoStatus {
        DemoStatus::Ready {
            path: path.into(),
            source,
            of: None,
            seconds: 0.,
            warning: None,
            patch: PatchCheck::Current { patch: 1 },
        }
    }

    fn failed(path: &str) -> DemoStatus {
        DemoStatus::Failed {
            path: path.into(),
            error: "gone".into(),
        }
    }

    /// The real file commands and New project; nothing reads a demo.
    fn app(status: DemoStatus) -> App {
        let nowhere = std::env::temp_dir().join("sightline-no-such-folder");
        let engine = crate::addons::Engine::new(nowhere, None, None);
        let mut app = App::new();
        app.insert_resource(AppConfig(Config::default()))
            .insert_resource(UserSettingsFile::load(None))
            .insert_resource(crate::addons::AddonPage::new(engine))
            .insert_resource(crate::renderer::tests::idle())
            .insert_resource(status)
            .init_resource::<FileDialogs>()
            .init_resource::<UnsavedGuard>()
            .init_resource::<ProjectState>()
            .init_resource::<Document>()
            .init_resource::<crate::project::History>()
            .init_resource::<crate::editor::Selection>()
            .init_resource::<crate::editor::Clipboard>()
            .init_resource::<crate::camera::PathView>()
            .init_resource::<Recorder>()
            .init_resource::<MapImport>()
            .init_resource::<CollisionImport>()
            .init_resource::<PlayerModels>()
            .init_resource::<crate::preview::Preview>()
            .init_resource::<crate::bodies::CaptureJob>()
            .init_resource::<crate::menu::Windows>()
            .add_message::<AppCommand>()
            .add_message::<ProjectEvent>()
            .add_message::<OpenProject>()
            .add_message::<NewProject>()
            .add_message::<SaveProject>()
            .add_message::<OpenDemo>()
            .add_message::<AppExit>()
            .add_systems(
                Update,
                (project_events, run_commands, crate::editor::new_project).chain(),
            );
        app.world_mut().write_message(NewProject);
        app.update();
        app.world_mut().resource_mut::<AppConfig>().0.map = Some("de_a.glb".into());
        app
    }

    /// One camera path, saved as `file` or not saved at all.
    fn with_path(app: &mut App, file: Option<&str>) {
        let mut doc = app.world_mut().resource_mut::<Document>();
        doc.paths.push(CameraPath::new("Path 1"));
        let doc = doc.clone();
        if let Some(f) = file {
            let mut state = app.world_mut().resource_mut::<ProjectState>();
            state.saved_to(Some(f.into()), &doc);
        }
    }

    fn send(app: &mut App, c: AppCommand) {
        app.world_mut().write_message(c);
        app.update();
    }

    /// The demos asked for since the last look.
    fn demos(app: &mut App) -> Vec<PathBuf> {
        let mut m = app.world_mut().resource_mut::<Messages<OpenDemo>>();
        m.drain().map(|d| d.0).collect()
    }

    /// Paths in the project, its file, and the map it asks for.
    fn project(app: &App) -> (usize, Option<PathBuf>, bool) {
        let w = app.world();
        (
            w.resource::<Document>().paths.len(),
            w.resource::<ProjectState>().file.clone(),
            w.resource::<AppConfig>().0.map.is_some(),
        )
    }

    const A: &str = "C:/demos/a.dem";
    const B: &str = "C:/demos/b.dem";

    #[test]
    fn a_demo_belongs_to_the_project_unless_it_is_another_match() {
        let b = Path::new(B);
        let ok = || ready(A, LoadSource::Cache);
        for holds in [false, true] {
            assert_eq!(demo_for(&DemoStatus::NoDemo, holds, b), DemoFor::Project);
            assert_eq!(demo_for(&ok(), holds, b), DemoFor::New);
            for same in [A, "C:/DEMOS/A.dem", "C:/demos/./a.dem"] {
                if cfg!(windows) || same == A {
                    let same = Path::new(same);
                    assert_eq!(demo_for(&ok(), holds, same), DemoFor::Project);
                    assert_eq!(demo_for(&failed(A), holds, same), DemoFor::Project);
                }
            }
        }
        for lost in [failed(A), ready(A, LoadSource::Salvaged)] {
            assert_eq!(demo_for(&lost, true, b), DemoFor::Ask);
            assert_eq!(demo_for(&lost, false, b), DemoFor::New);
        }
    }

    #[test]
    fn another_demo_starts_a_new_project() {
        // Saved: at once, and the old project's map goes with it.
        let mut a = app(ready(A, LoadSource::Cache));
        with_path(&mut a, Some("a.sightline"));
        send(&mut a, AppCommand::OpenDemo(B.into()));
        assert_eq!(demos(&mut a), [PathBuf::from(B)]);
        assert_eq!(project(&a), (0, None, false));

        // The same demo again: the project stays.
        let mut a = app(ready(A, LoadSource::Cache));
        with_path(&mut a, Some("a.sightline"));
        send(&mut a, AppCommand::OpenDemo(A.into()));
        assert_eq!(demos(&mut a), [PathBuf::from(A)]);
        assert_eq!(project(&a), (1, Some("a.sightline".into()), true));
    }

    #[test]
    fn unsaved_changes_are_asked_about_before_another_demo() {
        let open = |file| {
            let mut a = app(ready(A, LoadSource::Cache));
            with_path(&mut a, file);
            a.world_mut().resource_mut::<Document>().paths[0].name = "Changed".into();
            send(&mut a, AppCommand::OpenDemo(B.into()));
            let asks = a.world().resource::<UnsavedGuard>().prompt.clone();
            assert_eq!(asks, Some(Then::OpenDemo(B.into())));
            assert!(demos(&mut a).is_empty(), "loaded before the answer");
            assert_eq!(project(&a).0, 1);
            a
        };
        let mut a = open(None);
        send(&mut a, AppCommand::Answer(Answer::Cancel));
        assert!(demos(&mut a).is_empty());
        assert_eq!(project(&a), (1, None, true));

        let mut a = open(None);
        send(&mut a, AppCommand::Answer(Answer::DontSave));
        assert_eq!(demos(&mut a), [PathBuf::from(B)]);
        assert_eq!(project(&a), (0, None, false));

        // Save: the project is written first, and only then gives way.
        let saved = |a: &mut App, e: ProjectEvent| {
            send(a, AppCommand::Answer(Answer::Save));
            let n = a.world_mut().resource_mut::<Messages<SaveProject>>();
            assert_eq!(n.len(), 1);
            assert!(demos(a).is_empty());
            assert_eq!(project(a).0, 1, "gone before it was saved");
            a.world_mut().write_message(e);
            a.update();
        };
        let mut a = open(Some("a.sightline"));
        let entry = crate::settings::RecentProject {
            path: "a.sightline".into(),
            map: None,
            paths: 1,
            opened: 0,
        };
        saved(&mut a, ProjectEvent::Saved(entry));
        assert_eq!(demos(&mut a), [PathBuf::from(B)]);
        assert_eq!(project(&a), (0, None, false));

        let mut a = open(Some("a.sightline"));
        saved(&mut a, ProjectEvent::SaveFailed);
        assert!(demos(&mut a).is_empty());
        assert_eq!(project(&a).0, 1);
    }

    #[test]
    fn a_good_copy_of_a_lost_demo_keeps_the_project() {
        for lost in [|| failed(A), || ready(A, LoadSource::Salvaged)] {
            let open = || {
                let mut a = app(lost());
                with_path(&mut a, Some("a.sightline"));
                send(&mut a, AppCommand::OpenDemo(B.into()));
                assert!(a.world().resource::<UnsavedGuard>().asks());
                assert!(demos(&mut a).is_empty());
                a
            };
            let mut a = open();
            send(&mut a, AppCommand::SameMatch(Some(true)));
            assert_eq!(demos(&mut a), [PathBuf::from(B)]);
            assert_eq!(project(&a), (1, Some("a.sightline".into()), true));

            let mut a = open();
            send(&mut a, AppCommand::SameMatch(Some(false)));
            assert_eq!(demos(&mut a), [PathBuf::from(B)]);
            assert_eq!(project(&a), (0, None, false));

            let mut a = open();
            send(&mut a, AppCommand::SameMatch(None));
            assert!(demos(&mut a).is_empty());
            assert!(!a.world().resource::<UnsavedGuard>().asks());
            assert_eq!(project(&a).0, 1);
        }
    }

    #[test]
    fn an_exit_after_cs2_closed_asks_again_only_about_new_changes() {
        assert!(!finish_needs_prompt(false, false), "saved since");
        assert!(
            !finish_needs_prompt(true, true),
            "Don't save was the answer"
        );
        assert!(finish_needs_prompt(true, false), "edited while CS2 closed");
    }

    #[test]
    fn only_primary_close_requests_exit() {
        let mut app = App::new();
        app.add_message::<WindowCloseRequested>()
            .add_message::<AppCommand>()
            .add_systems(Update, close_requested);
        let main = app.world_mut().spawn(PrimaryWindow).id();
        let preview = app.world_mut().spawn_empty().id();
        for (window, expected) in [(preview, 0), (main, 1)] {
            app.world_mut()
                .write_message(WindowCloseRequested { window });
            app.update();
            assert_eq!(
                app.world().resource::<Messages<AppCommand>>().len(),
                expected
            );
        }
    }

    #[test]
    fn closing_waits_for_either_export_to_stop() {
        assert_eq!(close_blocker(false, false, false, false), None);
        assert!(
            close_blocker(true, false, false, false)
                .unwrap()
                .contains("map import")
        );
        let why = close_blocker(false, true, false, false).unwrap();
        assert!(why.contains("collision export"), "{why}");
        // A map import also runs the collision step: it names the import.
        assert!(
            close_blocker(true, true, false, false)
                .unwrap()
                .contains("map import")
        );
    }

    #[test]
    fn closing_waits_for_every_export_that_runs_the_cli() {
        assert_eq!(close_blocker(false, false, false, false), None);
        let why = close_blocker(false, false, true, false).unwrap();
        assert!(why.contains("player models"), "{why}");
        // A map import is named first: it is the one to cancel.
        assert!(
            close_blocker(true, false, true, false)
                .unwrap()
                .contains("map import")
        );
        let why = close_blocker(false, true, true, false).unwrap();
        assert!(why.contains("collision export"), "{why}");
    }

    /// A copy from Choose a .glb… can't be cancelled: closing waits for it,
    /// or `<map>.glb.copying` is left behind.
    #[test]
    fn closing_waits_for_a_map_copy() {
        let why = close_blocker(false, false, false, true).unwrap();
        assert!(why.contains("copying a map"), "{why}");
        assert!(why.contains("finished"), "{why}");
        // An import is named first, as before.
        assert!(
            close_blocker(true, false, false, true)
                .unwrap()
                .contains("map import")
        );
    }

    #[test]
    fn files_are_told_apart_by_extension() {
        assert_eq!(file_kind(Path::new("a/b.DEM")), FileKind::Demo);
        assert_eq!(file_kind(Path::new("x.sightline")), FileKind::Project);
        assert_eq!(file_kind(Path::new("x.glb")), FileKind::Other);
        assert_eq!(file_kind(Path::new("noext")), FileKind::Other);
    }

    #[test]
    fn title_marks_unsaved_changes() {
        assert_eq!(title(None, false), "Untitled \u{2014} Sightline");
        assert_eq!(
            title(Some(Path::new("C:\\p\\ace.sightline")), true),
            "ace \u{25CF} \u{2014} Sightline"
        );
    }

    #[test]
    fn path_settings_round_trip() {
        let mut p = crate::settings::UserPaths::default();
        for (i, s) in PathSetting::ALL.into_iter().enumerate() {
            s.set(&mut p, Some(PathBuf::from(format!("x{i}"))));
        }
        for (i, s) in PathSetting::ALL.into_iter().enumerate() {
            assert_eq!(s.get(&p), Some(&PathBuf::from(format!("x{i}"))));
        }
    }

    #[test]
    fn idles_while_a_dialog_is_open() {
        let mut app = App::new();
        app.init_resource::<FileDialogs>()
            .insert_resource(WinitSettings::game())
            .add_systems(Update, idle_while_dialog);
        let mode = |app: &App| {
            let w = app.world().resource::<WinitSettings>();
            (w.focused_mode, w.unfocused_mode)
        };
        let game = mode(&app);
        app.update();
        assert_eq!(mode(&app), game);

        let (_tx, rx) = channel();
        app.world_mut().resource_mut::<FileDialogs>().pending =
            Some((PickFor::OpenDemo, Mutex::new(rx)));
        app.update();
        let idle = UpdateMode::reactive_low_power(DIALOG_WAKE);
        assert_eq!(mode(&app), (idle, idle));
        app.update();
        assert_eq!(mode(&app), (idle, idle));

        app.world_mut().resource_mut::<FileDialogs>().pending = None;
        app.update();
        assert_eq!(mode(&app), game);
    }
}
