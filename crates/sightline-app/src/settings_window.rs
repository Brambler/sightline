//! The Settings window (Phase 5): File > Settings, Ctrl+, or the start
//! screen. Its pages, all but Add-ons (`addons`) saved to the user's settings file
//! (`settings::UserSettingsFile`, `%APPDATA%\Sightline\settings.ron`):
//!
//! - Paths: HLAE, Steam, cs2.exe, Source2Viewer-CLI, map folder and render
//!   folder, each with Browse and Clear. The command line and
//!   the `--config` file win over them (`Config::load`).
//! - Render presets: rename, delete and drag to reorder (they are saved
//!   from the Render workspace).
//! - Keys: rebind any action by pressing the new chord; unbind; reset all.
//!   Movement keys are listed but not rebindable yet.
//! - Interface: show the start screen at launch, the recording options
//!   before each render, reduce motion, UI scale.

use bevy::prelude::{App, ButtonInput, KeyCode, Plugin, Res, ResMut, Resource};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::{Id, RichText};

use crate::bindings::{Action, Bindings, Chord, chord_label};
use crate::demo::AppConfig;
use crate::files::{AppCommand, PathSetting, PickFor};
use crate::menu::{SettingsPage, Toasts, Windows};
use crate::settings::UserSettingsFile;
use crate::ui::{PASS, WARN};

pub struct SettingsWindowPlugin;

impl Plugin for SettingsWindowPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SettingsUi>()
            .add_systems(EguiPrimaryContextPass, settings_window);
    }
}

/// UI state that isn't saved.
#[derive(Resource, Default)]
struct SettingsUi {
    search: String,
    /// The action waiting for a key press on the Keys page.
    capturing: Option<Action>,
    /// What a capture changed, shown under the list.
    note: Option<String>,
    /// Preset being renamed and its new name.
    renaming: Option<(String, String)>,
}

/// Keys that are only modifiers: a chord needs a key with them.
const MODIFIERS: [KeyCode; 6] = [
    KeyCode::ShiftLeft,
    KeyCode::ShiftRight,
    KeyCode::ControlLeft,
    KeyCode::ControlRight,
    KeyCode::AltLeft,
    KeyCode::AltRight,
];

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn settings_window(
    mut contexts: EguiContexts,
    mut windows: ResMut<Windows>,
    mut state: ResMut<SettingsUi>,
    mut user: ResMut<UserSettingsFile>,
    mut bindings: ResMut<Bindings>,
    mut toasts: ResMut<Toasts>,
    keys: Res<ButtonInput<KeyCode>>,
    cfg: Res<AppConfig>,
    mut commands: bevy::prelude::MessageWriter<AppCommand>,
    mut addons: ResMut<crate::addons::AddonPage>,
) -> bevy::prelude::Result {
    if !windows.settings {
        state.search.clear();
        state.capturing = None;
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?.clone();
    let mut save = false;

    // A key press while capturing becomes the action's chord.
    if let Some(action) = state.capturing {
        let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
        let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
        if let Some(&key) = keys.get_just_pressed().find(|k| !MODIFIERS.contains(k)) {
            state.capturing = None;
            if key == KeyCode::Escape {
                state.note = None;
            } else {
                let chord = Chord {
                    key,
                    shift,
                    ctrl,
                    alt,
                };
                let lost = bindings.rebind(action, chord);
                state.note = Some(if lost.is_empty() {
                    format!("{} is now {}.", action.label(), chord_label(chord))
                } else {
                    format!(
                        "{} is now {}; taken from {}.",
                        action.label(),
                        chord_label(chord),
                        lost.iter()
                            .map(|a| a.label())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
                user.settings.keys = bindings.overrides();
                save = true;
            }
        }
    }

    let mut open = true;
    let mut open_hlae = false;
    // Opens centred in the app window, at a size that fits it.
    let screen = ctx.content_rect();
    let size = settings_size(screen.size());
    egui::Window::new("Settings")
        .id(Id::new("settings_window"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(screen.center())
        .default_size(size)
        .min_size(MIN_SIZE.min(size))
        .constrain(true)
        .show(&ctx, |ui| {
            if let Some(e) = &user.error {
                ui.colored_label(WARN, format!("The settings file can't be saved: {e}"));
                ui.separator();
            }
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 65.).max(100.);
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut state.search)
                            .desired_width(width)
                            .hint_text("Search settings, shortcuts and presets"),
                    )
                    .has_focus()
                {
                    state.capturing = None;
                }
                if ui.button("Clear").clicked() {
                    state.search.clear();
                }
            });
            ui.separator();
            let query = state.search.trim().to_lowercase();
            let pages = [
                (
                    SettingsPage::Paths,
                    "Paths",
                    path_match(&query, "")
                        || PathSetting::ALL
                            .into_iter()
                            .any(|s| path_match(&query, s.label())),
                ),
                (
                    SettingsPage::Presets,
                    "Render presets",
                    "render presets reorder rename delete".contains(&query)
                        || user
                            .settings
                            .presets
                            .iter()
                            .any(|p| p.name.to_lowercase().contains(&query)),
                ),
                (
                    SettingsPage::Keys,
                    "Keys",
                    key_match(&query, "", "")
                        || Action::ALL
                            .into_iter()
                            .any(|a| key_match(&query, a.label(), &bindings.chords_label(a))),
                ),
                (
                    SettingsPage::Interface,
                    "Interface",
                    INTERFACE.iter().any(|field| field.matches(&query)),
                ),
                (
                    SettingsPage::Preview,
                    "Play in CS2",
                    crate::preview::settings_match(&query),
                ),
                (
                    SettingsPage::Addons,
                    "Add-ons",
                    crate::addons::settings_match(&query),
                ),
            ];
            let Some(&(first, _, _)) = pages.iter().find(|entry| entry.2) else {
                ui.weak("No settings match. Try a key, path or preset name.");
                return;
            };
            if !pages
                .iter()
                .any(|&(p, _, ok)| ok && p == windows.settings_page)
            {
                windows.settings_page = first;
            }
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(125.0);
                    for (page, label, show) in pages {
                        if show
                            && ui
                                .selectable_value(&mut windows.settings_page, page, label)
                                .changed()
                        {
                            state.capturing = None;
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| match windows.settings_page {
                            SettingsPage::Paths => {
                                paths_page(ui, &query, &user, &cfg, &mut commands);
                                ui.add_space(6.0);
                                if ui.button("Install or update HLAE...").clicked() {
                                    open_hlae = true;
                                }
                                ui.add_space(6.0);
                                open_hlae |= reshade_row(ui);
                            }
                            SettingsPage::Presets => {
                                save |= presets_page(ui, &mut user, &mut state);
                            }
                            SettingsPage::Keys => {
                                save |= keys_page(ui, &mut user, &mut bindings, &mut state);
                            }
                            SettingsPage::Interface => {
                                save |= interface_page(ui, &mut user, &query)
                            }
                            SettingsPage::Preview => {
                                save |=
                                    crate::preview::settings_page(ui, &mut user.settings.preview)
                            }
                            SettingsPage::Addons => crate::addons::page(ui, &mut addons),
                        });
                });
            });
        });
    if !open {
        windows.settings = false;
    }
    if open_hlae {
        windows.open_hlae();
    }
    if save && let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
    Ok(())
}

fn path_match(query: &str, label: &str) -> bool {
    "paths locations folders browse install reshade depth of field".contains(query)
        || label.to_lowercase().contains(query)
}

/// ReShade's line on the Paths page: where Sightline keeps it and whether
/// it is installed. Returns whether to open the HLAE window, where it is
/// installed (`reshade_setup`).
fn reshade_row(ui: &mut egui::Ui) -> bool {
    use crate::reshade_setup::{Status, shown};
    let status = shown(ui.ctx());
    let mut open = false;
    ui.horizontal(|ui| {
        ui.label("ReShade (depth of field)");
        match &status {
            Status::Working => {
                ui.weak("checking...");
            }
            Status::Installed(i) => {
                ui.label(RichText::new(i.dir.display().to_string()).monospace())
                    .on_hover_text(format!(
                        "ReShade {}, ReShade_advancedfx {}",
                        i.version, i.addon_version
                    ));
                ui.colored_label(PASS, "installed");
            }
            Status::Missing(why) => {
                let r = ui.colored_label(
                    WARN,
                    if why.is_some() {
                        "broken"
                    } else {
                        "not installed"
                    },
                );
                if let Some(why) = why {
                    r.on_hover_text(why);
                }
            }
        }
        let label = match status {
            Status::Installed(_) => "ReShade...",
            // A folder that doesn't verify.
            Status::Missing(Some(_)) => "Reinstall ReShade...",
            _ => "Install ReShade...",
        };
        open = ui.small_button(label).clicked();
    });
    ui.weak("Kept in Sightline's tools folder, never in CS2's.");
    open
}

fn key_match(query: &str, action: &str, chord: &str) -> bool {
    "keys shortcuts keyboard rebind unbind movement fly defaults".contains(query)
        || action.to_lowercase().contains(query)
        || chord.to_lowercase().contains(query)
}

fn paths_page(
    ui: &mut egui::Ui,
    query: &str,
    user: &UserSettingsFile,
    cfg: &AppConfig,
    commands: &mut bevy::prelude::MessageWriter<AppCommand>,
) {
    ui.weak("Used when the command line and its --config file don't give them.");
    ui.add_space(6.0);
    egui::Grid::new("paths")
        .num_columns(4)
        .spacing(egui::vec2(10.0, 6.0))
        .show(ui, |ui| {
            for s in PathSetting::ALL {
                if !path_match(query, s.label()) {
                    continue;
                }
                ui.label(s.label());
                match s.get(&user.settings.paths) {
                    Some(p) => {
                        let ok = crate::files::exists_cached(p);
                        ui.label(RichText::new(p.display().to_string()).monospace())
                            .on_hover_text(p.display().to_string());
                        ui.colored_label(
                            if ok { PASS } else { WARN },
                            if ok { "found" } else { "missing" },
                        );
                    }
                    None => {
                        let in_use = in_use(s, &cfg.0);
                        ui.weak(in_use.as_ref().map_or_else(
                            || "not set".to_owned(),
                            |p| format!("in use: {}", p.display()),
                        ));
                        let ok = in_use.is_some_and(|p| crate::files::exists_cached(&p));
                        ui.colored_label(
                            if ok { PASS } else { WARN },
                            if ok { "found" } else { "not found" },
                        );
                    }
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Browse...").clicked() {
                        commands.write(AppCommand::Pick(PickFor::Setting(s)));
                    }
                    if s.get(&user.settings.paths).is_some() && ui.small_button("Clear").clicked() {
                        commands.write(AppCommand::SetPath(s, None));
                    }
                });
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    ui.weak("A new map folder is used from the next start.");
}

/// What the app uses now for a path the settings leave unset.
fn in_use(s: PathSetting, cfg: &crate::config::Config) -> Option<std::path::PathBuf> {
    match s {
        PathSetting::Hlae => Some(
            cfg.installs
                .hlae_dir
                .clone()
                .unwrap_or_else(|| sightline_hlae::launch::DEFAULT_HLAE_DIR.into()),
        ),
        PathSetting::Steam => cfg.installs.steam_dir.clone(),
        PathSetting::Cs2 => cfg.installs.cs2_exe.clone(),
        PathSetting::Source2Viewer => cli_in_use(cfg.source2viewer_cli.as_deref()),
        PathSetting::Maps => cfg.map_root.clone().or_else(|| cfg.maps_dir.clone()),
        PathSetting::Render => Some(cfg.render_dir.clone()),
    }
}

/// The Source2Viewer-CLI `find_cli` picks, remembered for 2 s: it lists the
/// tools folder, and the Paths page is drawn every frame.
fn cli_in_use(set: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};
    type Memo = Option<(
        Option<std::path::PathBuf>,
        Instant,
        Option<std::path::PathBuf>,
    )>;
    static MEMO: Mutex<Memo> = Mutex::new(None);
    let mut memo = MEMO.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((key, at, found)) = memo.as_ref()
        && key.as_deref() == set
        && at.elapsed() < Duration::from_secs(2)
    {
        return found.clone();
    }
    let found =
        crate::map_import::find_cli(set, crate::map_import::default_tools_dir().as_deref()).ok();
    *memo = Some((set.map(Into::into), Instant::now(), found.clone()));
    found
}

/// Returns whether to save.
/// The Settings window's opening size: [`BEST_SIZE`], shrunk to 85% of the
/// app window when that is smaller.
const BEST_SIZE: egui::Vec2 = egui::vec2(820.0, 580.0);
/// The smallest the window can be resized to.
const MIN_SIZE: egui::Vec2 = egui::vec2(560.0, 360.0);

fn settings_size(screen: egui::Vec2) -> egui::Vec2 {
    BEST_SIZE.min(screen * 0.85)
}

/// The drag-and-drop payload while a render preset is dragged: its index.
struct PresetDrag(usize);

const GRIP_WIDTH: f32 = 14.0;
const NAME_WIDTH: f32 = 220.0;

/// The handle a preset row is dragged by: two columns of three dots
/// (painted; egui's fonts lack a grip glyph).
fn grip(ui: &mut egui::Ui, index: usize, dragged: bool) {
    let (rect, r) = ui.allocate_exact_size(egui::vec2(GRIP_WIDTH, 20.0), egui::Sense::drag());
    let r = r.on_hover_text("Drag to reorder");
    r.dnd_set_drag_payload(PresetDrag(index));
    let colour = if dragged || r.hovered() {
        crate::theme::egui_rgb(crate::theme::TEXT)
    } else {
        crate::theme::egui_rgb(crate::theme::MUTED)
    };
    if dragged {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    let c = rect.center();
    for dx in [-2.5, 2.5] {
        for dy in [-5.0, 0.0, 5.0] {
            ui.painter()
                .circle_filled(c + egui::vec2(dx, dy), 1.5, colour);
        }
    }
}

/// A fixed-width column in a row, so the rows line up.
fn column(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 20.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            add(ui);
        },
    );
}

/// The gap a dragged row drops into at pointer height `y`: 0 above the
/// first row, `rows.len()` below the last.
fn drop_gap(rows: &[egui::Rect], y: f32) -> usize {
    rows.iter().filter(|r| r.center().y < y).count()
}

fn presets_page(ui: &mut egui::Ui, user: &mut UserSettingsFile, state: &mut SettingsUi) -> bool {
    let presets = &mut user.settings.presets;
    if presets.is_empty() {
        ui.weak("No presets yet. Save one from the Render tab of the properties panel.");
        return false;
    }
    ui.weak("Drag a preset by its handle to change the order the preset lists show.");
    ui.add_space(6.0);
    let names: Vec<String> = presets.iter().map(|p| p.name.clone()).collect();
    let mut delete = None;
    let mut rename = None;
    let dragging = egui::DragAndDrop::payload::<PresetDrag>(ui.ctx()).map(|p| p.0);
    let mut rows = Vec::with_capacity(presets.len());
    for (i, p) in presets.iter().enumerate() {
        let row = ui.horizontal(|ui| {
            ui.set_min_height(24.0);
            let renaming = matches!(&state.renaming, Some((old, _)) if *old == p.name);
            if renaming {
                ui.add_space(GRIP_WIDTH + ui.spacing().item_spacing.x);
            } else {
                grip(ui, i, dragging == Some(i));
            }
            match &mut state.renaming {
                Some((old, new)) if *old == p.name => {
                    let r = ui.add(egui::TextEdit::singleline(new).desired_width(NAME_WIDTH));
                    let taken = names.iter().any(|n| n == new.trim() && *n != *old);
                    let valid = !new.trim().is_empty() && !taken;
                    if ui.add_enabled(valid, egui::Button::new("Rename")).clicked()
                        || (valid
                            && r.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        rename = Some((old.clone(), new.trim().to_owned()));
                    }
                    if ui.button("Cancel").clicked() {
                        rename = Some((old.clone(), old.clone()));
                    }
                    if taken {
                        ui.colored_label(WARN, "name in use");
                    }
                }
                _ => {
                    column(ui, NAME_WIDTH, |ui| {
                        let query = state.search.trim().to_lowercase();
                        let mut name = RichText::new(&p.name);
                        if !query.is_empty() && p.name.to_lowercase().contains(&query) {
                            name = name.color(crate::theme::egui_rgb(crate::theme::ACCENT));
                        }
                        ui.add(egui::Label::new(name).truncate());
                    });
                    let s = &p.settings;
                    column(ui, 150.0, |ui| {
                        ui.weak(format!("{}x{} at {} fps", s.width, s.height, s.fps));
                    });
                    if ui.small_button("Rename").clicked() {
                        state.renaming = Some((p.name.clone(), p.name.clone()));
                    }
                    if ui.small_button("Delete").clicked() {
                        delete = Some(p.name.clone());
                    }
                }
            }
        });
        rows.push(row.response.rect);
    }
    let mut save = false;
    // While a preset is dragged: a line where it will land; on release, move it.
    if let Some(from) = dragging
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        let gap = drop_gap(&rows, pos.y);
        let y = match gap {
            0 => rows[0].top() - 1.0,
            g => rows[g - 1].bottom() + ui.spacing().item_spacing.y / 2.0,
        };
        let x = rows[0].x_range();
        if gap != from && gap != from + 1 {
            ui.painter().hline(
                x,
                y,
                egui::Stroke::new(2.0, crate::theme::egui_rgb(crate::theme::ACCENT)),
            );
        }
        if ui.input(|i| i.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            save |= user.settings.move_preset(from, gap);
        }
    }
    let presets = &mut user.settings.presets;
    if let Some((old, new)) = rename {
        state.renaming = None;
        if old != new
            && let Some(p) = presets.iter_mut().find(|p| p.name == old)
        {
            p.name = new;
            save = true;
        }
    }
    if let Some(name) = delete {
        save |= user.settings.remove(&name);
    }
    save
}

/// Returns whether to save.
fn keys_page(
    ui: &mut egui::Ui,
    user: &mut UserSettingsFile,
    bindings: &mut Bindings,
    state: &mut SettingsUi,
) -> bool {
    let mut save = false;
    let query = state.search.trim().to_lowercase();
    let shadowed = bindings.shadowed();
    egui::Grid::new("keys")
        .num_columns(3)
        .striped(true)
        .spacing(egui::vec2(10.0, 4.0))
        .show(ui, |ui| {
            for action in Action::ALL {
                if state.capturing != Some(action)
                    && !key_match(&query, action.label(), &bindings.chords_label(action))
                {
                    continue;
                }
                ui.label(action.label());
                if state.capturing == Some(action) {
                    let r = ui.add(egui::Button::new(
                        RichText::new("Press a key (Esc cancels)").color(WARN),
                    ));
                    // Hold keyboard focus so the app's hotkeys don't fire.
                    ui.memory_mut(|m| m.request_focus(r.id));
                } else {
                    let label = bindings.chords_label(action);
                    let text = if label.is_empty() {
                        "-".to_owned()
                    } else {
                        label
                    };
                    let mut t = RichText::new(text).monospace();
                    if shadowed.contains(&action) {
                        t = t.color(WARN);
                    }
                    let r = ui.add(egui::Label::new(t));
                    if shadowed.contains(&action) {
                        r.on_hover_text("A movement key shadows this; it only works with Ctrl.");
                    }
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Rebind").clicked() {
                        state.capturing = Some(action);
                        state.note = None;
                    }
                    if ui.small_button("Unbind").clicked() {
                        bindings.unbind(action);
                        user.settings.keys = bindings.overrides();
                        save = true;
                    }
                });
                ui.end_row();
            }
        });
    ui.add_space(6.0);
    if let Some(n) = &state.note {
        ui.label(n);
    }
    let m = &bindings.movement;
    ui.weak(format!(
        "Fly: {} {} {} {}, up/down {} {}, faster {} (not rebindable yet)",
        chord_label(Chord::key(m.forward)),
        chord_label(Chord::key(m.left)),
        chord_label(Chord::key(m.back)),
        chord_label(Chord::key(m.right)),
        chord_label(Chord::key(m.up)),
        chord_label(Chord::key(m.down)),
        chord_label(Chord::key(m.fast)),
    ));
    if ui.button("Reset all keys to defaults").clicked() {
        *bindings = Bindings::default();
        user.settings.keys = None;
        state.capturing = None;
        state.note = Some("Keys reset to the defaults.".into());
        save = true;
    }
    save
}

struct Field(&'static str, &'static str);

impl Field {
    fn matches(&self, query: &str) -> bool {
        let label = self.0.to_lowercase();
        query
            .split_whitespace()
            .all(|word| "interface".contains(word) || label.contains(word) || self.1.contains(word))
    }
}

const INTERFACE: [Field; 8] = [
    Field("Show the start screen at launch", "startup library"),
    Field("Show the recording options before every render", "prompt"),
    Field("Check for Sightline updates at startup", "automatic"),
    Field(
        "Replace keys without asking when pasting onto taken ticks",
        "paste overwrite",
    ),
    Field("Play the logo animation at launch", "startup splash"),
    Field("Reduce motion", "animation"),
    Field("When a demo's map is missing", "ask import grid"),
    Field("UI scale", "zoom size"),
];

/// Returns whether to save.
fn interface_page(ui: &mut egui::Ui, user: &mut UserSettingsFile, query: &str) -> bool {
    let [start, prompt, updates, paste, logo, motion, map, scale] = INTERFACE;
    let mut save = start.matches(query)
        && ui
            .checkbox(&mut user.settings.show_start_screen, start.0)
            .changed();
    save |= prompt.matches(query)
        && ui
            .checkbox(&mut user.settings.ask_before_render, prompt.0)
            .changed();
    save |= updates.matches(query) && ui
        .checkbox(&mut user.settings.check_for_updates, updates.0)
        .on_hover_text(
            "Asks GitHub for Sightline's latest release at most once a day. Help > Check for updates... works either way.",
        )
        .changed();
    save |= paste.matches(query) && ui
        .checkbox(&mut user.settings.always_replace_paste, paste.0)
        .on_hover_text(
            "Off: pasting onto ticks that already hold keys asks first. On: they are replaced, a toast says so, and Undo puts them back.",
        )
        .changed();
    save |= logo.matches(query)
        && ui
            .add_enabled(
                !user.settings.reduce_motion,
                egui::Checkbox::new(&mut user.settings.startup_animation, logo.0),
            )
            .on_disabled_hover_text("Reduce motion is on, so it doesn't play.")
            .changed();
    save |= motion.matches(query) && ui
        .checkbox(&mut user.settings.reduce_motion, motion.0)
        .on_hover_text(
            "Turn off camera glides, slides, pulses, the startup animation and other animations. Playback and renders are never animated either way.",
        )
        .changed();
    if map.matches(query) {
        ui.horizontal(|ui| {
        ui.label(map.0);
        let before = user.settings.missing_map;
        egui::ComboBox::from_id_salt("missing_map")
            .selected_text(user.settings.missing_map.label())
            .show_ui(ui, |ui| {
                for choice in crate::settings::MissingMap::ALL {
                    ui.selectable_value(&mut user.settings.missing_map, choice, choice.label());
                }
            })
            .response
            .on_hover_text(
                "Import runs Source2Viewer-CLI on CS2's own files; it still asks if the CLI or CS2 can't be found.",
            );
        save |= user.settings.missing_map != before;
    });
    }
    if !scale.matches(query) {
        return save;
    }
    ui.horizontal(|ui| {
        ui.label(scale.0);
        let r = ui.add(
            egui::Slider::new(&mut user.settings.ui_scale, 0.75..=2.0)
                .clamping(egui::SliderClamping::Edits)
                .step_by(0.05)
                .fixed_decimals(2),
        );
        // Save once the slider is let go, not on every frame of a drag.
        save |= r.drag_stopped() || (r.changed() && !r.dragged());
        if ui.button("Reset").clicked() {
            user.settings.ui_scale = 1.0;
            save = true;
        }
    });
    save
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_uses_the_actual_shortcut_and_path_label() {
        assert!(key_match("ctrl+z", "Undo", "Ctrl+Z"));
        assert!(!key_match("ctrl+z", "Undo", "Ctrl+U"));
        assert!(key_match("undo", "Undo", "Ctrl+U"));
        assert!(path_match("viewer", "Source2Viewer"));
        assert!(!path_match("viewer", "Steam"));
    }

    #[test]
    fn interface_search_matches_words_in_one_control_not_across_the_page() {
        let matches = |q| INTERFACE.iter().filter(|field| field.matches(q)).count();
        assert_eq!(matches("interface"), INTERFACE.len());
        assert_eq!(matches("missing map"), 1);
        assert_eq!(matches("paste replace"), 1);
        assert_eq!(matches("reduce scale"), 0);
    }

    #[test]
    fn drop_gap_follows_row_middles() {
        let row =
            |top: f32| egui::Rect::from_min_size(egui::pos2(0.0, top), egui::vec2(100.0, 20.0));
        let rows = [row(0.0), row(24.0), row(48.0)];
        assert_eq!(drop_gap(&rows, -5.0), 0);
        assert_eq!(drop_gap(&rows, 9.0), 0, "top half of the first row");
        assert_eq!(drop_gap(&rows, 11.0), 1, "bottom half of the first row");
        assert_eq!(drop_gap(&rows, 40.0), 2);
        assert_eq!(drop_gap(&rows, 500.0), 3);
    }

    #[test]
    fn settings_open_at_a_size_that_fits() {
        assert_eq!(settings_size(egui::vec2(1920.0, 1080.0)), BEST_SIZE);
        let small = settings_size(egui::vec2(800.0, 500.0));
        assert!(small.x <= 680.0 && small.y <= 425.0);
    }
}
