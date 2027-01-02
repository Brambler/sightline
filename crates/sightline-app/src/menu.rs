//! Phase 5 shell around the panels: the menu bar, the status bar, toasts,
//! the "Save changes?" prompt, the drop hint, the empty-viewport hint and
//! the Help windows. The toolbar and the panels themselves are in `ui`,
//! which calls these in panel order (menu bar, toolbar, status bar,
//! timeline, outliner, properties).
//!
//! Menus never act on files themselves: they send `files::AppCommand`,
//! editor actions go through `editor::Invoke` (handled like their hotkeys),
//! so a menu item, its shortcut and its toolbar button always agree.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::egui;
use egui::{Align2, Color32, Id};
use sightline_demo::Timeline;

use crate::bindings::{Action, Bindings};
use crate::camera::{FlyCam, ViewMode};
use crate::demo::AppConfig;
use crate::editor::{self, Invoke, Notice, ProjectState};
use crate::files::{Answer, AppCommand, DropHover, FileDialogs, FileKind, UnsavedGuard, file_kind};
use crate::map_import::{MapImport, gib};
use crate::playback::Playback;
use crate::record::RenderStage;
use crate::scene::{MapStatus, SceneView};
use crate::theme;
use crate::ui::{ERROR, Editor, Recording, WARN, render_gates};

pub struct MenuPlugin;

impl Plugin for MenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Windows>()
            .init_resource::<Toasts>()
            .insert_resource(MemoryUse::start());
    }
}

/// The two workspaces (UI-5): Edit places keys and shots; Render holds
/// the queue, the render settings and the checklist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Workspace {
    #[default]
    Edit,
    Render,
}

/// Which windows and panels are showing.
#[derive(Resource, Debug)]
pub struct Windows {
    pub start_screen: bool,
    pub settings: bool,
    pub settings_page: SettingsPage,
    pub controls: bool,
    pub about: bool,
    /// The HLAE window (`hlae_setup`).
    pub hlae: bool,
    /// Show the start screen again when the HLAE window closes.
    pub hlae_back_to_start: bool,
    pub outliner: bool,
    pub properties: bool,
    pub timeline: bool,
    /// Temporarily hide editing panels without losing View menu choices.
    pub focus: bool,
    /// CS2 recording scope, independent of the queue checkboxes.
    pub selected_only: bool,
    /// Edit (outliner and inspector) or Render (queue and settings).
    pub workspace: Workspace,
    /// A status chip whose popover should open on the next frame.
    pub open_chip: Option<Chip>,
    /// A LUT picked in a dialog, for the Look card with this id.
    pub picked_lut: Option<(String, std::path::PathBuf)>,
    /// A map `.glb` picked in a dialog, for the demo map with this name.
    pub picked_map: Option<(String, std::path::PathBuf)>,
    /// Start the getting-started tour on the next frame (`onboarding`).
    pub start_tour: bool,
    /// The Sightline update window (`app_update`).
    pub update: bool,
    /// Check for a Sightline update now (Help > Check for updates).
    pub check_update: bool,
    /// A newer Sightline found by a check, for the status bar's chip.
    pub update_available: Option<String>,
    /// Start the downloaded update's installer and close (set by `files`
    /// once nothing is unsaved or running).
    pub install_update: bool,
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            start_screen: false,
            settings: false,
            settings_page: SettingsPage::Paths,
            controls: false,
            about: false,
            hlae: false,
            hlae_back_to_start: false,
            outliner: true,
            properties: true,
            timeline: true,
            focus: false,
            selected_only: false,
            workspace: Workspace::Edit,
            open_chip: None,
            picked_lut: None,
            picked_map: None,
            start_tour: false,
            update: false,
            check_update: false,
            update_available: None,
            install_update: false,
        }
    }
}

impl Windows {
    pub fn open_settings(&mut self, page: SettingsPage) {
        self.settings = true;
        self.settings_page = page;
        self.start_screen = false;
    }

    /// Switch to the Render workspace.
    pub fn open_render(&mut self) {
        self.focus = false;
        self.properties = true;
        self.workspace = Workspace::Render;
    }

    /// Switch to the Edit workspace.
    pub fn open_inspector(&mut self) {
        self.focus = false;
        self.properties = true;
        self.workspace = Workspace::Edit;
    }

    pub fn rendering(&self) -> bool {
        self.workspace == Workspace::Render
    }

    /// Open the HLAE window, coming back to the start screen afterwards if
    /// it was showing.
    pub fn open_hlae(&mut self) {
        self.hlae = true;
        self.hlae_back_to_start = self.start_screen;
        self.start_screen = false;
    }

    /// Close the start screen for good, because something was opened: a
    /// demo, a project or a new project. It doesn't come back when the HLAE
    /// window closes either.
    pub fn close_start_screen(&mut self) {
        self.start_screen = false;
        self.hlae_back_to_start = false;
    }
}

/// Settings window pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Paths,
    Presets,
    Keys,
    Interface,
    /// Play in CS2's options.
    Preview,
    /// Installing and setting up add-ons (`addons`).
    Addons,
}

impl SettingsPage {
    /// The names `--settings` takes.
    pub const NAMES: [(&'static str, SettingsPage); 6] = [
        ("paths", SettingsPage::Paths),
        ("presets", SettingsPage::Presets),
        ("keys", SettingsPage::Keys),
        ("interface", SettingsPage::Interface),
        ("play", SettingsPage::Preview),
        ("add-ons", SettingsPage::Addons),
    ];
}

/// The status bar's chips, each with a popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    Demo,
    Map,
}

/// Short notices in the bottom-right corner.
#[derive(Resource, Default)]
pub struct Toasts(Vec<Toast>);

struct Toast {
    text: String,
    error: bool,
    /// egui time it was first shown.
    since: Option<f64>,
}

impl Toasts {
    const MAX: usize = 4;

    pub fn push(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        self.0.retain(|t| t.text != text);
        self.0.push(Toast {
            text,
            error,
            since: None,
        });
        let extra = self.0.len().saturating_sub(Self::MAX);
        self.0.drain(..extra);
    }

    #[cfg(test)]
    pub(crate) fn texts(&self) -> Vec<String> {
        self.0.iter().map(|t| t.text.clone()).collect()
    }
}

/// This process's working set, read with `tasklist` on a background thread
/// every [`MemoryUse::POLL`] (the same reading the map import uses).
#[derive(Resource, Clone)]
pub struct MemoryUse(Arc<AtomicU64>);

impl MemoryUse {
    const POLL: Duration = Duration::from_secs(5);

    fn start() -> Self {
        let bytes = Arc::new(AtomicU64::new(0));
        let out = bytes.clone();
        let pid = std::process::id();
        let spawned = std::thread::Builder::new()
            .name("memory-poll".into())
            .spawn(move || {
                loop {
                    if let Some(b) = crate::map_import::working_set(pid) {
                        out.store(b, Ordering::Relaxed);
                    }
                    std::thread::sleep(Self::POLL);
                }
            });
        if let Err(e) = spawned {
            warn!("memory readout off: {e}");
        }
        Self(bytes)
    }

    pub fn bytes(&self) -> Option<u64> {
        Some(self.0.load(Ordering::Relaxed)).filter(|b| *b > 0)
    }
}

/// The shell's resources for `ui::ui`, bundled to stay under Bevy's limit.
#[derive(SystemParam)]
pub struct Shell<'w> {
    pub windows: ResMut<'w, Windows>,
    pub toasts: ResMut<'w, Toasts>,
    pub commands: MessageWriter<'w, AppCommand>,
    pub invoke: MessageWriter<'w, Invoke>,
    pub dialogs: Res<'w, FileDialogs>,
    pub guard: Res<'w, UnsavedGuard>,
    pub hover: Res<'w, DropHover>,
    pub memory: Res<'w, MemoryUse>,
}

/// Everything the menus read or change.
pub struct MenuCtx<'a, 'w1, 'w2, 'w3> {
    pub shell: &'a mut Shell<'w1>,
    pub ed: &'a mut Editor<'w2>,
    pub rec: &'a mut Recording<'w3>,
    pub bindings: &'a Bindings,
    pub scene_view: &'a mut SceneView,
    pub import: &'a mut MapImport,
    pub cfg: &'a AppConfig,
    pub map: &'a MapStatus,
    pub tl: Option<&'a Timeline>,
    pub playback: &'a Playback,
    pub cam: &'a mut FlyCam,
}

fn item(ui: &mut egui::Ui, enabled: bool, text: &str, shortcut: String) -> bool {
    ui.add_enabled(enabled, egui::Button::new(text).shortcut_text(shortcut))
        .clicked()
}

pub fn menu_bar(ui: &mut egui::Ui, m: &mut MenuCtx) {
    egui::MenuBar::new().ui(ui, |ui| {
        ui.label(
            egui::RichText::new("SIGHTLINE")
                .strong()
                .color(theme::egui_rgb(theme::ACCENT)),
        );
        ui.add_space(6.0);
        ui.menu_button("File", |ui| file_menu(ui, m));
        ui.menu_button("Edit", |ui| edit_menu(ui, m));
        ui.menu_button("View", |ui| view_menu(ui, m));
        ui.menu_button("Render", |ui| render_menu(ui, m));
        ui.menu_button("Help", |ui| {
            if ui.button("Controls").clicked() {
                m.shell.windows.controls = true;
            }
            if ui.button("Getting started tour").clicked() {
                m.shell.windows.start_tour = true;
            }
            if ui.button("Check for updates...").clicked() {
                m.shell.windows.update = true;
                m.shell.windows.check_update = true;
            }
            if ui.button("Install or update HLAE...").clicked() {
                m.shell.windows.open_hlae();
            }
            if ui
                .add_enabled(docs_dir().is_some(), egui::Button::new("Open docs folder"))
                .clicked()
                && let Some(d) = docs_dir()
            {
                open_folder(&d);
            }
            if ui
                .button("Open log folder")
                .on_hover_text("Sightline's logs, one per run (the newest 10 are kept)")
                .clicked()
            {
                let dir = crate::log_file::logs_dir();
                // Normally made at startup; made here if that failed.
                let _ = std::fs::create_dir_all(&dir);
                open_folder(&dir);
            }
            ui.separator();
            if ui.button("About Sightline").clicked() {
                m.shell.windows.about = true;
            }
        });
    });
}

fn file_menu(ui: &mut egui::Ui, m: &mut MenuCtx) {
    let b = m.bindings;
    let free = !m.shell.dialogs.busy();
    let mut send = |c| {
        m.shell.commands.write(c);
    };
    if item(ui, true, "New project", b.chords_label(Action::NewProject)) {
        send(AppCommand::NewProject);
    }
    if item(
        ui,
        free,
        "Open project…",
        b.chords_label(Action::OpenProject),
    ) {
        send(AppCommand::OpenProjectDialog);
    }
    let recent = m.rec.user.settings.recent.clone();
    ui.add_enabled_ui(!recent.is_empty(), |ui| {
        ui.menu_button("Open recent", |ui| {
            for r in &recent {
                let exists = crate::files::is_file_cached(&r.path);
                let text = match &r.map {
                    Some(map) => format!("{}  ·  {map}", r.name()),
                    None => r.name(),
                };
                if ui
                    .add_enabled(exists, egui::Button::new(text))
                    .on_hover_text(r.path.display().to_string())
                    .on_disabled_hover_text("Moved or deleted: find it from the start screen")
                    .clicked()
                {
                    send(AppCommand::OpenProject(r.path.clone()));
                }
            }
        });
    });
    if item(ui, free, "Open demo…", b.chords_label(Action::OpenDemo)) {
        send(AppCommand::OpenDemoDialog);
    }
    ui.separator();
    if item(ui, free, "Save", b.chords_label(Action::Save)) {
        send(AppCommand::Save);
    }
    if item(ui, free, "Save as…", b.chords_label(Action::SaveAs)) {
        send(AppCommand::SaveAs);
    }
    ui.separator();
    let missing = match m.map {
        MapStatus::NotFound { map_name } => Some(map_name.clone()),
        _ => None,
    };
    if ui
        .add_enabled(
            missing.is_some() && !m.import.is_running(),
            egui::Button::new("Import map from CS2"),
        )
        .on_disabled_hover_text("For a demo whose map isn't in the map folder yet")
        .clicked()
        && let Some(name) = missing
    {
        m.import.start(&m.cfg.0, &name);
        m.shell.windows.open_chip = Some(Chip::Map);
    }
    ui.separator();
    if ui.button("Start screen").clicked() {
        m.shell.windows.start_screen = true;
    }
    if item(ui, true, "Settings…", b.chords_label(Action::Settings)) {
        m.shell.windows.open_settings(SettingsPage::Paths);
    }
    ui.separator();
    if ui.button("Exit").clicked() {
        m.shell.commands.write(AppCommand::Exit);
    }
}

fn edit_menu(ui: &mut egui::Ui, m: &mut MenuCtx) {
    let b = m.bindings;
    let ed = &mut *m.ed;
    let mut invoke = |a| {
        m.shell.invoke.write(Invoke(a));
    };
    if item(
        ui,
        ed.history.can_undo(&ed.doc),
        "Undo",
        b.chords_label(Action::Undo),
    ) {
        invoke(Action::Undo);
    }
    if item(
        ui,
        ed.history.can_redo(&ed.doc),
        "Redo",
        b.chords_label(Action::Redo),
    ) {
        invoke(Action::Redo);
    }
    ui.separator();
    if item(
        ui,
        m.tl.is_some(),
        "Add key at playhead",
        b.chords_label(Action::AddKeyframe),
    ) {
        invoke(Action::AddKeyframe);
    }
    let n = ed.sel.count();
    if item(
        ui,
        n > 0,
        &if n > 1 {
            format!("Delete {n} keys")
        } else {
            "Delete key".to_owned()
        },
        b.chords_label(Action::DeleteKeyframe),
    ) {
        invoke(Action::DeleteKeyframe);
    }
    if item(
        ui,
        ed.sel.active(&ed.doc).is_some_and(|p| !p.keys().is_empty()),
        "Select all keys",
        b.chords_label(Action::SelectAll),
    ) {
        invoke(Action::SelectAll);
    }
    if item(
        ui,
        n > 0,
        "Clear key selection",
        b.chords_label(Action::ClearSelection),
    ) {
        invoke(Action::ClearSelection);
    }
    ui.separator();
    if item(
        ui,
        n > 0 && ed.sel.shot.is_none(),
        &if n > 1 {
            format!("Copy {n} keys")
        } else {
            "Copy key".to_owned()
        },
        b.chords_label(Action::Copy),
    ) {
        invoke(Action::Copy);
    }
    if item(
        ui,
        m.tl.is_some() && !ed.clip.is_empty(),
        &if ed.clip.len() > 1 {
            format!("Paste {} keys at playhead", ed.clip.len())
        } else {
            "Paste key at playhead".to_owned()
        },
        b.chords_label(Action::Paste),
    ) {
        invoke(Action::Paste);
    }
    ui.separator();
    if ui.button("New camera path").clicked() {
        editor::new_path(&mut ed.doc, &mut ed.sel);
        m.shell.windows.open_inspector();
    }
    if item(
        ui,
        ed.sel.active(&ed.doc).is_some(),
        "Duplicate camera path",
        b.chords_label(Action::DuplicatePath),
    ) {
        invoke(Action::DuplicatePath);
    }
    if ui
        .add_enabled(
            ed.sel.active(&ed.doc).is_some(),
            egui::Button::new("Delete camera path"),
        )
        .clicked()
    {
        editor::delete_path(&mut ed.doc, &mut ed.sel);
    }
}

fn view_menu(ui: &mut egui::Ui, m: &mut MenuCtx) {
    let toggle = m.bindings.chords_label(Action::ToggleCamera);
    let players = format!(
        "{} / {}",
        m.bindings.chords_label(Action::PrevPlayer),
        m.bindings.chords_label(Action::NextPlayer)
    );
    let mode = m.ed.view.mode();
    if ui
        .add(
            egui::Button::new("Free camera")
                .selected(mode == ViewMode::Free)
                .shortcut_text(&toggle),
        )
        .clicked()
    {
        m.ed.view.set_path(false);
    }
    if ui
        .add(
            egui::Button::new("Path camera")
                .selected(mode == ViewMode::Path)
                .shortcut_text(&toggle),
        )
        .clicked()
    {
        m.ed.view.set_path(true);
    }
    if ui
        .add_enabled(
            m.tl.is_some(),
            egui::Button::new("Player's eyes")
                .selected(mode == ViewMode::Player)
                .shortcut_text(&players),
        )
        .on_hover_text("Look through a player's eyes, as a POV shot records them")
        .clicked()
        && let Some(tl) = m.tl
        && let Some(p) =
            editor::player_to_watch(tl, &m.ed.doc, &m.ed.sel, m.ed.view.watch, m.playback.tick)
    {
        m.ed.view.watch_player(p);
    }
    ui.separator();
    ui.checkbox(&mut m.scene_view.round_grenades, "Round grenades");
    ui.checkbox(&mut m.scene_view.dead_players, "Dead players");
    ui.checkbox(&mut m.scene_view.textures, "Map textures");
    let overlay = &mut m.rec.overlay.shown;
    if ui
        .add(
            egui::Button::new("Debug overlay")
                .selected(*overlay)
                .shortcut_text(m.bindings.chords_label(Action::DebugOverlay)),
        )
        .clicked()
    {
        *overlay = !*overlay;
    }
    ui.separator();
    let w = &mut m.shell.windows;
    if !w.rendering() {
        ui.checkbox(&mut w.focus, "Focus");
    }
    let (left, right) = if w.rendering() {
        ("Queue", "Render settings")
    } else {
        ("Shots panel", "Inspector")
    };
    ui.checkbox(&mut w.outliner, left);
    ui.checkbox(&mut w.properties, right);
    ui.checkbox(&mut w.timeline, "Timeline");
    ui.separator();
    if ui
        .add_enabled(m.tl.is_some(), egui::Button::new("Frame all players"))
        .clicked()
        && let Some(tl) = m.tl
    {
        m.ed.view.set_path(false);
        m.ed.view.next = crate::camera::CameraMove::Glide;
        crate::camera::frame_players(tl, m.playback.tick, m.cam);
    }
}

fn render_menu(ui: &mut egui::Ui, m: &mut MenuCtx) {
    let rate = m.tl.map_or_else(Default::default, Timeline::tick_rate);
    let g = render_gates(rate, m.tl.is_some(), m.ed, m.rec);
    if ui
        .add_enabled(
            g.one,
            egui::Button::new(
                if m.ed
                    .sel
                    .active_shot(&m.ed.doc)
                    .is_some_and(|s| s.is_follow())
                {
                    "Render this follow shot"
                } else if g.shot {
                    "Render this POV shot"
                } else {
                    "Render active path"
                },
            ),
        )
        .on_disabled_hover_text(g.why.clone().unwrap_or_default())
        .clicked()
    {
        m.rec.request(crate::record::RenderScope::Selected);
    }
    if ui
        .add_enabled(
            g.queue,
            egui::Button::new(format!("Render queue ({})", g.queued)),
        )
        .on_disabled_hover_text(g.queue_why.clone().unwrap_or_default())
        .clicked()
    {
        m.rec.request(crate::record::RenderScope::Queued);
        m.shell.windows.open_render();
    }
    if ui
        .add_enabled(g.export, egui::Button::new("Export campath"))
        .clicked()
    {
        m.rec.export.write(crate::record::ExportCampath);
    }
    ui.separator();
    // A look test's folder is temporary, not a render's.
    let last = (!m.rec.rec.test)
        .then(|| last_render_dir(&m.rec.rec.stage()))
        .flatten();
    if ui
        .add_enabled(last.is_some(), egui::Button::new("Open last render folder"))
        .clicked()
        && let Some(d) = last
    {
        open_folder(&d);
    }
    if ui.button("Render settings…").clicked() {
        m.shell.windows.open_render();
    }
}

fn last_render_dir(stage: &RenderStage) -> Option<std::path::PathBuf> {
    match stage {
        RenderStage::Launching { dir }
        | RenderStage::Recording { dir, .. }
        | RenderStage::MakingVideo { dir, .. }
        | RenderStage::Finished { dir, .. } => Some(dir.clone()),
        RenderStage::Failed { dir, .. } => dir.clone(),
        RenderStage::Idle | RenderStage::Preparing => None,
    }
}

/// The repository's `docs` folder, when running from a checkout.
fn docs_dir() -> Option<std::path::PathBuf> {
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors()
        .map(|a| a.join("docs"))
        .find(|d| d.join("research.md").is_file())
}

pub fn open_folder(dir: &std::path::Path) {
    if let Err(e) = std::process::Command::new("explorer").arg(dir).spawn() {
        warn!("could not open {}: {e}", dir.display());
    }
}

/// Tick, tick rate, memory, and what's running (right of the chips).
pub fn status_bar(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &Playback,
    import: &MapImport,
    (stage, test): (&RenderStage, bool),
    memory: Option<u64>,
) {
    // A look test says so before each step.
    let what = if test { "Testing look… · " } else { "" };
    ui.horizontal(|ui| {
        if let Some(tl) = tl {
            ui.separator();
            ui.monospace(format!("tick {}", playback.tick.round()));
            ui.separator();
            ui.monospace(format!("{} Hz", tl.tick_rate().hz()));
        }
        if let Some(p) = import.progress() {
            ui.separator();
            ui.spinner();
            ui.label(format!("Importing {} · {} s", p.map, p.elapsed.as_secs()));
        }
        match stage {
            RenderStage::Preparing => {
                ui.separator();
                ui.spinner();
                ui.label(if test {
                    "Testing look…"
                } else {
                    "Preparing render"
                });
            }
            RenderStage::Launching { .. } => {
                ui.separator();
                ui.spinner();
                ui.label(format!("{what}Starting CS2"));
            }
            RenderStage::Recording {
                shots,
                finished,
                left,
                ..
            } => {
                ui.separator();
                ui.spinner();
                let left = left.map_or(String::new(), |l| format!(" · {}", crate::ui::fmt_left(l)));
                ui.label(format!(
                    "{what}Recording in CS2 · shot {} of {shots}{left}",
                    (finished + 1).min(*shots)
                ));
            }
            RenderStage::MakingVideo {
                shots, done, pngs, ..
            } => {
                ui.separator();
                ui.spinner();
                ui.label(format!(
                    "{what}Making {} · shot {} of {shots}",
                    if test {
                        "previews"
                    } else if *pngs {
                        "PNGs"
                    } else {
                        "video"
                    },
                    (done + 1).min(*shots)
                ));
            }
            _ => {}
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(b) = memory {
                ui.weak(format!("RAM {}", gib(b)))
                    .on_hover_text("Sightline's working set");
            }
            crate::remote::chip(ui);
        });
    });
}

/// Move the editor's last notice into a toast.
pub fn take_notice(project: &mut ProjectState, toasts: &mut Toasts) {
    match project.message.take() {
        Some(Notice::Info(s)) => toasts.push(s, false),
        Some(Notice::Error(s)) => toasts.push(s, true),
        None => {}
    }
}

/// Toasts stack in the bottom-right corner of `area`; info fades after
/// 4 s, errors after 10 s or a click.
pub fn show_toasts(ctx: &egui::Context, toasts: &mut Toasts, area: egui::Rect) {
    let now = ctx.input(|i| i.time);
    let motion = crate::theme::motion(ctx);
    toasts
        .0
        .retain(|t| t.since.is_none_or(|s| now - s < toast_life(t)));
    let mut y = area.max.y - 12.0;
    let mut closed = None;
    let mut moving = false;
    for (i, t) in toasts.0.iter_mut().enumerate().rev() {
        let since = *t.since.get_or_insert(now);
        let (drop, opacity) = toast_look(now - since, toast_life(t), motion);
        moving |= drop > 0.0 || opacity < 1.0;
        let r = egui::Area::new(Id::new(("toast", i)))
            .order(egui::Order::Foreground)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(egui::pos2(area.max.x - 12.0, y + drop))
            .fade_in(false)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_opacity(opacity);
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(380.0);
                    if t.error {
                        ui.colored_label(ERROR, &t.text);
                    } else {
                        ui.label(&t.text);
                    }
                })
            });
        if r.response.clicked() {
            closed = Some(i);
        }
        y = r.response.rect.min.y - drop - 6.0;
    }
    if let Some(i) = closed {
        toasts.0.remove(i);
    }
    // A toast that is still is timed out by `redraw::IDLE_WAKE`'s frames.
    if moving {
        ctx.request_repaint();
    }
}

/// How long a toast stays up, seconds: time to read a long one.
fn toast_life(t: &Toast) -> f64 {
    if t.error {
        return 10.0;
    }
    (t.text.chars().count() as f64 / 15.0).clamp(4.0, 10.0)
}

/// How long a toast takes to slide up and fade in, and to fade out, seconds.
pub const TOAST_IN: f64 = 0.2;
pub const TOAST_OUT: f64 = 0.25;
/// How far below its place a toast starts, points.
const TOAST_RISE: f32 = 12.0;

/// A toast's offset below its place (points) and its opacity, `age` seconds
/// into a `life`-second stay. It rises and fades in over [`TOAST_IN`] and
/// fades out over the last [`TOAST_OUT`]. Reduce motion: still and solid.
pub fn toast_look(age: f64, life: f64, motion: bool) -> (f32, f32) {
    if !motion {
        return (0.0, 1.0);
    }
    let rise = crate::camera::progress(age, TOAST_IN).map_or(1.0, egui::emath::easing::cubic_out);
    let fade_out =
        crate::camera::progress(age - (life - TOAST_OUT), TOAST_OUT).map_or(0.0, |p| 1.0 - p);
    (TOAST_RISE * (1.0 - rise), rise.min(fade_out))
}

/// "Save changes?" before New, Open or Exit.
pub fn unsaved_prompt(ctx: &egui::Context, shell: &mut Shell, project: &ProjectState) {
    let Some(then) = shell.guard.prompt.clone() else {
        return;
    };
    let name = project
        .file
        .as_ref()
        .and_then(|f| f.file_stem())
        .map_or_else(
            || "Untitled".to_owned(),
            |s| s.to_string_lossy().into_owned(),
        );
    let mut answer = None;
    let modal = egui::Modal::new(Id::new("unsaved")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading(format!("Save changes to {name}?"));
        ui.label(format!(
            "The project has unsaved changes. Save them before {}?",
            then.describe()
        ));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, "Save").clicked() {
                answer = Some(Answer::Save);
            }
            if ui.button("Don't save").clicked() {
                answer = Some(Answer::DontSave);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(Answer::Cancel);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(Answer::Cancel);
    }
    if let Some(a) = answer {
        shell.commands.write(AppCommand::Answer(a));
    }
}

/// "Is this the same match?" when a demo opens for a project whose own demo
/// can't be read.
pub fn same_match_prompt(ctx: &egui::Context, shell: &mut Shell) {
    if shell.guard.same_match.is_none() {
        return;
    }
    let mut answer = None;
    let modal = egui::Modal::new(Id::new("same-match")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading("Is this the same match?");
        ui.label(
            "Sightline can't read this project's demo. If this is a good copy of it, keep the \
             project. For another match, start a new one.",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, "Keep the project").clicked() {
                answer = Some(Some(true));
            }
            if ui.button("New project").clicked() {
                answer = Some(Some(false));
            }
            if ui.button("Cancel").clicked() {
                answer = Some(None);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(None);
    }
    if let Some(a) = answer {
        shell.commands.write(AppCommand::SameMatch(a));
    }
}

/// "Stop it and close?" before Exit, while an add-on renders.
pub fn stop_prompt(ctx: &egui::Context, shell: &mut Shell) {
    if !shell.guard.stop {
        return;
    }
    let mut answer = None;
    let modal = egui::Modal::new(Id::new("stop-render")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading("A clip is being drawn. Stop it and close?");
        ui.label("Its finished pictures are kept, and you can go on with it later.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Stop and close").clicked() {
                answer = Some(true);
            }
            if theme::primary_button(ui, "Keep drawing").clicked() {
                answer = Some(false);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(false);
    }
    if let Some(yes) = answer {
        shell.commands.write(AppCommand::StopAndExit(yes));
    }
}

/// "Replace those keys?" after a paste onto ticks that already hold keys.
/// From the second Replace it also offers "Always replace", which sets
/// `always_replace_paste` (Settings > Interface turns it back off).
pub fn paste_prompt(
    ctx: &egui::Context,
    ed: &mut Editor,
    user: &mut crate::settings::UserSettingsFile,
    tl: Option<&Timeline>,
    bindings: &Bindings,
) {
    let Some(pending) = ed.clip.pending.clone() else {
        return;
    };
    // The document changed under the question (New, Open, a drop, a new demo,
    // an edit): don't ask about keys that are no longer there.
    if !editor::pending_valid(&pending, &ed.doc, &ed.sel) {
        ed.clip.pending = None;
        ed.project
            .info("Paste cancelled: the path changed while it was waiting.");
        return;
    }
    let always_id = Id::new("paste-always");
    let mut always = ctx.data(|d| d.get_temp::<bool>(always_id)).unwrap_or(false);
    let offer = ed.clip.replaced >= 1;
    let mut replace = false;
    let mut cancel = false;
    let modal = egui::Modal::new(Id::new("paste-conflict")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading("Replace those keys?");
        let n = pending.taken;
        ui.label(format!(
            "{n} key{} of this path already {} on the ticks you are pasting onto (from tick {}). Replacing {} can be undone.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "sits" } else { "sit" },
            pending.tick,
            if n == 1 { "it" } else { "them" },
        ));
        if offer {
            ui.add_space(4.0);
            ui.checkbox(&mut always, "Always replace, without asking")
                .on_hover_text("Settings > Interface turns the question back on.");
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            replace = theme::primary_button(ui, "Replace those keys").clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    cancel |= modal.should_close() && !replace;
    ctx.data_mut(|d| d.insert_temp(always_id, always));
    if replace {
        if always && offer {
            user.settings.always_replace_paste = true;
            if let Err(e) = user.save() {
                user.notice = Some(Notice::Error(format!("{e:#}")));
            }
        }
        ed.clip.replaced += 1;
        let range = tl.and_then(Timeline::tick_range);
        let map = tl.map(|t| t.info.map_name.as_str());
        editor::paste_clipboard(
            &mut ed.doc,
            &mut ed.sel,
            &mut ed.clip,
            &mut ed.project,
            pending.tick,
            range,
            true,
            false,
            map,
            &bindings.chords_label(Action::Undo),
        );
    } else if cancel {
        ed.clip.pending = None;
    }
    if replace || cancel {
        ctx.data_mut(|d| d.insert_temp(always_id, false));
    }
}

/// While a file is dragged over the window: what dropping it will do.
pub fn drop_hint(ctx: &egui::Context, hover: &DropHover, area: egui::Rect) {
    let Some(path) = &hover.0 else {
        return;
    };
    let (text, ok) = match file_kind(path) {
        FileKind::Demo => ("Drop to open this demo", true),
        FileKind::Project => ("Drop to open this project", true),
        FileKind::Other => ("Sightline opens .dem demos and .sightline projects", false),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("drop")));
    let accent = theme::egui_rgb(theme::ACCENT);
    painter.rect_filled(area, 0.0, Color32::from_black_alpha(150));
    painter.rect_stroke(
        area.shrink(8.0),
        8.0,
        egui::Stroke::new(2.0, if ok { accent } else { WARN }),
        egui::StrokeKind::Inside,
    );
    painter.text(
        area.center(),
        Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(22.0),
        if ok {
            theme::egui_rgb(theme::TEXT)
        } else {
            WARN
        },
    );
}

/// The empty viewport: drop hint, Open demo and Open project tiles, and
/// up to five recent projects that still exist.
pub fn empty_state(
    ctx: &egui::Context,
    area: egui::Rect,
    bindings: &Bindings,
    recent: &[crate::settings::RecentProject],
    free: bool,
    commands: &mut MessageWriter<AppCommand>,
) {
    egui::Area::new("empty-state".into())
        .pivot(Align2::CENTER_CENTER)
        .fixed_pos(area.center())
        .constrain_to(area)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::egui_rgb(theme::S1))
                .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
                .corner_radius(12)
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| empty_body(ui, bindings, recent, free, commands));
        });
}

fn empty_body(
    ui: &mut egui::Ui,
    bindings: &Bindings,
    recent: &[crate::settings::RecentProject],
    free: bool,
    commands: &mut MessageWriter<AppCommand>,
) {
    ui.set_max_width(424.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new("Drop a demo here").font(theme::semibold(22.0)));
        ui.weak("or start from one of these");
        ui.add_space(12.0);
    });
    let tile = |ui: &mut egui::Ui, title: &str, sub: String| {
        let mut text = egui::text::LayoutJob::default();
        text.append(
            title,
            0.0,
            egui::TextFormat::simple(theme::semibold(15.0), ui.visuals().text_color()),
        );
        text.append(
            &format!(
                "
{sub}"
            ),
            0.0,
            egui::TextFormat::simple(
                egui::FontId::proportional(12.5),
                ui.visuals().weak_text_color(),
            ),
        );
        ui.add_enabled(
            free,
            egui::Button::new(text)
                .corner_radius(8)
                .min_size(egui::vec2(200.0, 64.0)),
        )
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let chord = |a: Action| {
            let c = bindings.chords_label(a);
            if c.is_empty() {
                String::new()
            } else {
                format!("  ·  {c}")
            }
        };
        if tile(
            ui,
            "Open demo",
            format!("A .dem from CS2{}", chord(Action::OpenDemo)),
        )
        .clicked()
        {
            commands.write(AppCommand::OpenDemoDialog);
        }
        if tile(
            ui,
            "Open project",
            format!("A .sightline file{}", chord(Action::OpenProject)),
        )
        .clicked()
        {
            commands.write(AppCommand::OpenProjectDialog);
        }
    });
    let recent: Vec<_> = recent
        .iter()
        .filter(|r| crate::files::is_file_cached(&r.path))
        .take(5)
        .collect();
    if !recent.is_empty() {
        ui.add_space(14.0);
        ui.weak("Recent");
        for r in recent {
            let text = match &r.map {
                Some(map) => format!("{}  ·  {map}", r.name()),
                None => r.name(),
            };
            let w = ui.available_width();
            if ui
                .add_enabled(
                    free,
                    egui::Button::new(text)
                        .frame(false)
                        .min_size(egui::vec2(w, 24.0)),
                )
                .on_hover_text(r.path.display().to_string())
                .clicked()
            {
                commands.write(AppCommand::OpenProject(r.path.clone()));
            }
        }
    }
}

/// Help ▸ Controls and Help ▸ About.
pub fn help_windows(ctx: &egui::Context, windows: &mut Windows, bindings: &Bindings) {
    // Controls: a modal in the middle of the app, over a dimmed backdrop,
    // so it reads clearly over the viewport. Esc or a click outside closes it.
    if windows.controls {
        let mut close = false;
        let modal = egui::Modal::new(Id::new("controls")).show(ctx, |ui| {
            ui.set_width(640.0_f32.min(ctx.content_rect().width() * 0.9));
            ui.horizontal(|ui| {
                ui.heading("Controls");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close |= ui.button("Close").clicked();
                });
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() * 0.75)
                .show(ui, |ui| crate::ui::controls(ui, bindings));
        });
        if close || modal.should_close() {
            windows.controls = false;
        }
    }
    egui::Window::new("About Sightline")
        .open(&mut windows.about)
        .resizable(false)
        .collapsible(false)
        .show(ctx, |ui| {
            ui.heading(format!("Sightline {}", env!("CARGO_PKG_VERSION")));
            ui.label("Plan and render cinematic camera work on CS2 demos.");
            ui.add_space(6.0);
            egui::Grid::new("about").num_columns(2).show(ui, |ui| {
                for (k, v) in [
                    ("Bevy", "0.20"),
                    ("bevy_egui", "0.43"),
                    ("Demo parser", "awpy 3.3"),
                    ("HLAE interpolation", "matches commit d732556b"),
                ] {
                    ui.weak(k);
                    ui.label(v);
                    ui.end_row();
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_something_keeps_the_start_screen_closed_after_hlae() {
        let mut w = Windows {
            start_screen: true,
            ..Windows::default()
        };
        w.open_hlae();
        assert!(w.hlae && w.hlae_back_to_start && !w.start_screen);
        // A demo opened while the HLAE window is up.
        w.close_start_screen();
        assert!(!w.hlae_back_to_start && !w.start_screen);
    }

    #[test]
    fn toasts_rise_in_and_fade_out() {
        assert_eq!(toast_look(0.0, 4.0, true), (TOAST_RISE, 0.0));
        let (drop, a) = toast_look(TOAST_IN / 2.0, 4.0, true);
        assert!(drop > 0.0 && drop < TOAST_RISE && a > 0.0 && a < 1.0);
        assert_eq!(toast_look(1.0, 4.0, true), (0.0, 1.0));
        let (_, a) = toast_look(4.0 - TOAST_OUT / 2.0, 4.0, true);
        assert!((a - 0.5).abs() < 1e-3);
        assert_eq!(toast_look(4.0, 4.0, true).1, 0.0);
        // Reduce motion: still and solid throughout.
        assert_eq!(toast_look(0.0, 4.0, false), (0.0, 1.0));
    }
}
