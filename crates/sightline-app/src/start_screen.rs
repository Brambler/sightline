//! The start screen (Phase 5): a modal shown at launch when no demo, project,
//! screenshot or render was asked for on the command line, and from
//! File > Start screen.
//!
//! - Sidebar: New project, Open project, Open demo, Settings, Help.
//! - Whether HLAE, CS2 and Source2Viewer-CLI were found; each line opens
//!   Settings > Paths.
//! - Recent projects (from the user's settings), a moved one greyed out with
//!   Locate and Remove.
//! - Demos found: CS2's replays folder, the user's Downloads folder and any
//!   folders the user added, newest first, each with its map and a warning
//!   when it is from an older patch than the installed game.
//!
//! Finding installs runs `reg query` and reading demo headers touches every
//! demo, so both happen on a background thread ([`DemoScan`]) whenever the
//! start screen opens.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use bevy::prelude::{App, Plugin, Res, ResMut, Resource};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::{Color32, Id, RichText};
use sightline_hlae::launch::{DEFAULT_HLAE_DIR, InstallPaths, Installs, quiet};
use sightline_hlae::patch::{GamePatch, PatchCheck, installed_game_patch};

use crate::config::Config;
use crate::demo::AppConfig;
use crate::files::{AppCommand, PickFor};
use crate::menu::{SettingsPage, Toasts, Windows};
use crate::onboarding;
use crate::settings::{UserSettingsFile, ago, unix_now};
use crate::theme;
use crate::ui::{ERROR, PASS, WARN};

pub struct StartScreenPlugin;

impl Plugin for StartScreenPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DemoScan>()
            .add_systems(EguiPrimaryContextPass, start_screen);
    }
}

/// Width of the demo name column, in points.
const NAME_WIDTH: f32 = 210.0;

/// At most this many demos are listed (newest first).
pub const MAX_DEMOS: usize = 30;

/// `game\csgo\replays` next to CS2's `game\bin\win64\cs2.exe`. Matches
/// demos are downloaded there (client.dll formats `replays/%s.dem` under the
/// game folder; docs/research.md §14).
pub fn replays_dir(cfg: &Config) -> Option<PathBuf> {
    let exe = Installs::locate_cs2(&cfg.installs).ok()?;
    replays_dir_for(&exe).filter(|d| d.is_dir())
}

fn replays_dir_for(cs2_exe: &Path) -> Option<PathBuf> {
    // cs2.exe -> win64 -> bin -> game
    let game = cs2_exe.parent()?.parent()?.parent()?;
    Some(game.join("csgo").join("replays"))
}

/// The Downloads known folder (FOLDERID_Downloads), read from the user's
/// shell folders in the registry, else `%USERPROFILE%\Downloads`
/// (docs/research.md §14).
pub fn downloads_dir() -> Option<PathBuf> {
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders";
    const VALUE: &str = "{374DE290-123F-4565-9164-39C4925E467B}";
    let from_registry = quiet("reg")
        .args(["query", KEY, "/v", VALUE])
        .output()
        .ok()
        .and_then(|o| parse_reg_path(&String::from_utf8_lossy(&o.stdout), VALUE))
        .map(|v| PathBuf::from(expand_env(&v, |n| std::env::var(n).ok())));
    from_registry
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")))
        .filter(|d| d.is_dir())
}

/// The value of `name` in `reg query` output, REG_SZ or REG_EXPAND_SZ.
fn parse_reg_path(out: &str, name: &str) -> Option<String> {
    out.lines().find_map(|line| {
        let rest = line.trim().strip_prefix(name)?;
        let rest = rest.trim_start();
        let value = rest
            .strip_prefix("REG_EXPAND_SZ")
            .or_else(|| rest.strip_prefix("REG_SZ"))?
            .trim();
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// Replace `%NAME%` with the variable's value (left as is when unset).
fn expand_env(s: &str, var: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match var(name) {
                    Some(v) if !name.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// A demo on the start screen.
#[derive(Clone, Debug)]
pub struct FoundDemo {
    pub path: PathBuf,
    /// "Replays", "Downloads" or the added folder's name.
    pub source: String,
    /// Seconds since 1970.
    pub modified: u64,
    pub size: u64,
    /// From the demo's header; `None` if it couldn't be read.
    pub map: Option<String>,
    pub warning: Option<String>,
}

/// One search of the installs and demo folders.
#[derive(Clone, Debug, Default)]
pub struct ScanResult {
    pub hlae: Option<PathBuf>,
    /// Why the HLAE found is too old (`update::MIN_VERSION`, research §27.6).
    pub hlae_old: Option<String>,
    pub cs2: Option<PathBuf>,
    pub s2v: Option<PathBuf>,
    pub demos: Vec<FoundDemo>,
    /// Folders searched, with their labels (missing ones are skipped).
    pub folders: Vec<(String, PathBuf)>,
}

/// The start screen's background search.
#[derive(Resource, Default)]
pub struct DemoScan {
    slot: Arc<Mutex<Option<ScanResult>>>,
    running: bool,
    pub result: Option<ScanResult>,
    /// The inputs of the last search, so a change starts a new one.
    key: Option<(InstallPaths, Option<PathBuf>, Vec<PathBuf>)>,
}

impl DemoScan {
    /// Start a search unless one is running or the last one had the same
    /// inputs (`force` searches anyway).
    pub fn start(&mut self, cfg: &Config, added: &[PathBuf], force: bool) {
        let key = (
            cfg.installs.clone(),
            cfg.source2viewer_cli.clone(),
            added.to_vec(),
        );
        if self.running || (!force && self.key.as_ref() == Some(&key)) {
            return;
        }
        self.key = Some(key);
        self.running = true;
        let slot = self.slot.clone();
        let cfg = cfg.clone();
        let added = added.to_vec();
        std::thread::spawn(move || {
            let r = scan(&cfg, &added);
            if let Ok(mut s) = slot.lock() {
                *s = Some(r);
            }
        });
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    fn poll(&mut self) {
        if !self.running {
            return;
        }
        let done = self.slot.lock().ok().and_then(|mut s| s.take());
        if let Some(r) = done {
            self.result = Some(r);
            self.running = false;
        }
    }
}

fn scan(cfg: &Config, added: &[PathBuf]) -> ScanResult {
    let hlae = cfg
        .installs
        .hlae_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_HLAE_DIR))
        .join("HLAE.exe");
    let cs2 = Installs::locate_cs2(&cfg.installs).ok();
    let game: Result<GamePatch, String> =
        installed_game_patch(&cfg.installs).map_err(|e| format!("{e:#}"));

    let mut folders = Vec::new();
    if let Some(d) = cs2
        .as_deref()
        .and_then(replays_dir_for)
        .filter(|d| d.is_dir())
    {
        folders.push(("Replays".to_owned(), d));
    }
    if let Some(d) = downloads_dir() {
        folders.push(("Downloads".to_owned(), d));
    }
    for d in added {
        if folders
            .iter()
            .any(|(_, f)| crate::settings::same_file(f, d))
        {
            continue;
        }
        let label = d.file_name().map_or_else(
            || d.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        folders.push((label, d.clone()));
    }

    let mut demos = Vec::new();
    for (label, dir) in &folders {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if !path
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("dem"))
            {
                continue;
            }
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            demos.push(FoundDemo {
                path,
                source: label.clone(),
                modified,
                size: meta.len(),
                map: None,
                warning: None,
            });
        }
    }
    demos.sort_by_key(|d| std::cmp::Reverse(d.modified));
    demos.truncate(MAX_DEMOS);
    for d in &mut demos {
        if let Ok(h) = sightline_demo::read_header(&d.path) {
            d.map = Some(h.map_name).filter(|m| !m.is_empty());
            d.warning =
                PatchCheck::compare(h.patch_version, game.clone().map_err(anyhow::Error::msg))
                    .warning();
        }
    }

    ScanResult {
        hlae_old: hlae
            .parent()
            .filter(|_| hlae.is_file())
            .and_then(|d| sightline_hlae::update::check_min_version(d).err())
            .map(|e| format!("{e:#}")),
        hlae: Some(hlae).filter(|p| p.is_file()),
        cs2,
        s2v: crate::map_import::find_cli(
            cfg.source2viewer_cli.as_deref(),
            crate::map_import::default_tools_dir().as_deref(),
        )
        .ok(),
        demos,
        folders,
    }
}

/// Short size: "212 MB".
fn size_label(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

#[derive(Default)]
struct Library {
    demos: Option<bool>,
    search: String,
}

fn matches_entry(query: &str, name: &str, map: Option<&str>) -> bool {
    let text = format!("{name} {}", map.unwrap_or_default()).to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|part| text.contains(part))
}

#[allow(clippy::too_many_arguments)]
fn start_screen(
    mut library: bevy::prelude::Local<Library>,
    guard: bevy::prelude::Res<crate::files::UnsavedGuard>,
    mut contexts: EguiContexts,
    mut windows: ResMut<Windows>,
    mut scan: ResMut<DemoScan>,
    mut user: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
    cfg: Res<AppConfig>,
    mut commands: bevy::prelude::MessageWriter<AppCommand>,
) -> bevy::prelude::Result {
    scan.poll();
    if !windows.start_screen {
        *library = Library::default();
        return Ok(());
    }
    // Don't stack a second modal over Save changes while switching projects.
    if guard.prompt.is_some() {
        return Ok(());
    }
    let mut demos = library.demos.unwrap_or(user.settings.recent.is_empty());
    scan.start(&cfg.0, &user.settings.demo_folders, false);
    let ctx = contexts.ctx_mut()?.clone();
    let mut close = false;
    let mut save = false;
    let now = unix_now();

    let modal = egui::Modal::new(Id::new("start_screen")).show(&ctx, |ui| {
        ui.set_width(820.0);
        ui.set_max_height(ctx.content_rect().height() * 0.85);
        ui.horizontal_top(|ui| {
            // Sidebar
            ui.vertical(|ui| {
                ui.set_width(190.0);
                ui.label(
                    RichText::new("Sightline")
                        .size(22.0)
                        .strong()
                        .color(theme::egui_rgb(theme::ACCENT)),
                );
                ui.add_space(10.0);
                let wide = |t: &str| egui::Button::new(t).min_size(egui::vec2(180.0, 28.0));
                let open_demo =
                    theme::primary_button_sized(ui, "Open demo…", egui::vec2(180., 34.));
                if ui.add(wide("Open project…")).clicked() {
                    commands.write(AppCommand::OpenProjectDialog);
                }
                if ui.add(wide("New blank project")).clicked() {
                    commands.write(AppCommand::NewProject);
                }
                onboarding::anchor(ui.ctx(), onboarding::Anchor::StartOpenDemo, open_demo.rect);
                if open_demo.clicked() {
                    commands.write(AppCommand::OpenDemoDialog);
                }
                ui.add_space(6.0);
                if ui.add(wide("Settings")).clicked() {
                    windows.open_settings(SettingsPage::Paths);
                }
                if ui.add(wide("Help and controls")).clicked() {
                    windows.controls = true;
                    close = true;
                }
                ui.add_space(14.0);
                let installs = ui.scope(|ui| {
                    install_lines(ui, scan.result.as_ref(), scan.is_running(), &mut windows);
                });
                onboarding::anchor(
                    ui.ctx(),
                    onboarding::Anchor::StartInstalls,
                    installs.response.rect,
                );
                ui.add_space(4.0);
                let hlae_label = if scan.result.as_ref().is_some_and(|r| r.hlae.is_none()) {
                    "Install HLAE..."
                } else {
                    "Update HLAE..."
                };
                if ui
                    .add(egui::Button::new(hlae_label).min_size(egui::vec2(180.0, 24.0)))
                    .on_hover_text(
                        "Download HLAE from its GitHub releases, check it and run its setup",
                    )
                    .clicked()
                {
                    windows.open_hlae();
                }
            });
            ui.separator();
            // Lists
            ui.vertical(|ui| {
                ui.set_width(600.0);
                ui.horizontal(|ui| {
                    ui.heading("Library");
                    ui.separator();
                    ui.selectable_value(
                        &mut demos,
                        false,
                        format!("Projects · {}", user.settings.recent.len()),
                    );
                    ui.selectable_value(&mut demos, true, "Demos");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Clear").clicked() {
                            library.search.clear();
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut library.search)
                                .hint_text("Filter by name or map")
                                .desired_width(200.),
                        );
                    });
                });
                library.demos = Some(demos);
                ui.separator();
                if !user.settings.onboarding_done && theme::fonts_ready(ui.ctx()) {
                    if let Some(take) = tour_offer(ui) {
                        user.settings.onboarding_done = true;
                        save = true;
                        windows.start_tour = take;
                    }
                    ui.add_space(10.0);
                }
                egui::ScrollArea::vertical()
                    .id_salt(demos)
                    .max_height(
                        (ctx.content_rect().height() * 0.8
                            - if user.settings.onboarding_done {
                                100.
                            } else {
                                230.
                            })
                        .clamp(110., 430.),
                    )
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !demos {
                            recent_list(
                                ui,
                                &mut user,
                                &mut commands,
                                &mut save,
                                now,
                                &library.search,
                            );
                            return;
                        }
                        demo_list(
                            &library.search,
                            ui,
                            &mut scan,
                            &cfg.0,
                            &user.settings.demo_folders,
                            &mut commands,
                            now,
                        );
                    });
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut user.settings.show_start_screen, "Show at startup")
                .changed()
            {
                save = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
                ui.weak("Drop a .dem or .sightline anywhere to open it");
            });
        });
    });
    if modal.should_close() || close {
        windows.start_screen = false;
    }
    if save && let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
    Ok(())
}

/// The first-run offer of the getting started tour. `Some(true)` takes it,
/// `Some(false)` declines; either way it isn't offered again (Help >
/// Getting started tour still starts it).
fn tour_offer(ui: &mut egui::Ui) -> Option<bool> {
    let mut answer = None;
    egui::Frame::new()
        .fill(theme::egui_rgb(theme::S2))
        .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::ACCENT)))
        .corner_radius(8)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("New here?").font(theme::semibold(15.0)));
            ui.label(
                RichText::new(
                    "A short tour walks through one shot: open a demo, find a moment, fly \
                     the camera, place keys, preview and record. It waits for you to do \
                     each step, and you can leave it at any point.",
                )
                .color(theme::egui_rgb(theme::MUTED)),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if theme::primary_button(ui, "Take the tour").clicked() {
                    answer = Some(true);
                }
                if ui
                    .add(
                        egui::Button::new("No thanks")
                            .min_size(egui::vec2(0.0, theme::BUTTON_HEIGHT)),
                    )
                    .on_hover_text("Help > Getting started tour starts it later")
                    .clicked()
                {
                    answer = Some(false);
                }
            });
        });
    answer
}

fn install_lines(
    ui: &mut egui::Ui,
    scan: Option<&ScanResult>,
    running: bool,
    windows: &mut Windows,
) {
    let Some(r) = scan else {
        ui.weak(if running {
            "Looking for installs..."
        } else {
            ""
        });
        return;
    };
    for (name, found) in [
        ("HLAE", r.hlae.is_some()),
        ("CS2", r.cs2.is_some()),
        ("S2V CLI", r.s2v.is_some()),
    ] {
        let old = name == "HLAE" && r.hlae_old.is_some();
        let (mark, color) = if old {
            (
                format!(
                    "too old, needs {} or later",
                    sightline_hlae::update::Version(sightline_hlae::update::MIN_VERSION.to_vec())
                ),
                WARN,
            )
        } else if found {
            ("found".to_string(), PASS)
        } else {
            ("not found".to_string(), WARN)
        };
        if old {
            // Too old: the fix is the update, not the paths.
            ui.horizontal(|ui| {
                let tip = r.hlae_old.as_deref().unwrap_or_default();
                ui.label(RichText::new(format!("{name}: {mark}")).color(color))
                    .on_hover_text(tip);
                crate::hlae_setup::update_button(ui);
            });
            continue;
        }
        let resp = ui
            .add(
                egui::Label::new(RichText::new(format!("{name}: {mark}")).color(color))
                    .sense(egui::Sense::click()),
            )
            .on_hover_text("Set paths in Settings > Paths");
        if resp.clicked() {
            windows.open_settings(SettingsPage::Paths);
        }
    }
}

fn recent_list(
    ui: &mut egui::Ui,
    user: &mut UserSettingsFile,
    commands: &mut bevy::prelude::MessageWriter<AppCommand>,
    save: &mut bool,
    now: u64,
    search: &str,
) {
    ui.label(RichText::new("Continue editing").strong().size(16.0));
    if user.settings.recent.is_empty() {
        ui.weak("Projects you open or save appear here.");
        return;
    }
    let mut remove = None;
    let mut entries = user
        .settings
        .recent
        .iter()
        .filter(|r| matches_entry(search, &r.name(), r.map.as_deref()))
        .peekable();
    if entries.peek().is_none() {
        ui.weak("No matching projects.");
        return;
    }
    egui::Grid::new("recent")
        .num_columns(4)
        .striped(true)
        .spacing(egui::vec2(14.0, 4.0))
        .show(ui, |ui| {
            for r in entries {
                let exists = crate::files::is_file_cached(&r.path);
                let name = RichText::new(r.name()).strong();
                if exists {
                    let resp = ui
                        .add(egui::Button::new(name).frame(false))
                        .on_hover_text(r.path.display().to_string());
                    if resp.clicked() {
                        commands.write(AppCommand::OpenProject(r.path.clone()));
                    }
                } else {
                    ui.add_enabled(false, egui::Label::new(name))
                        .on_disabled_hover_text(format!("Not found: {}", r.path.display()));
                }
                ui.weak(r.map.as_deref().unwrap_or("no map"));
                ui.weak(match r.paths {
                    1 => "1 path".to_owned(),
                    n => format!("{n} paths"),
                });
                ui.horizontal(|ui| {
                    if exists {
                        ui.weak(ago(now, r.opened));
                    } else {
                        if ui.small_button("Locate...").clicked() {
                            commands.write(AppCommand::Pick(PickFor::Locate(r.path.clone())));
                        }
                        if ui.small_button("Remove from list").clicked() {
                            remove = Some(r.path.clone());
                        }
                    }
                });
                ui.end_row();
            }
        });
    if let Some(p) = remove
        && user.settings.remove_recent(&p)
    {
        *save = true;
    }
}

fn demo_list(
    search: &str,
    ui: &mut egui::Ui,
    scan: &mut DemoScan,
    cfg: &Config,
    added: &[PathBuf],
    commands: &mut bevy::prelude::MessageWriter<AppCommand>,
    now: u64,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Demos found").strong().size(16.0));
        if scan.is_running() {
            ui.spinner();
        } else if ui.small_button("Refresh").clicked() {
            scan.start(cfg, added, true);
        }
        if ui.small_button("Add folder...").clicked() {
            commands.write(AppCommand::Pick(PickFor::AddDemoFolder));
        }
    });
    let Some(r) = &scan.result else {
        ui.weak("Searching...");
        return;
    };
    if r.folders.is_empty() {
        ui.weak("No demo folders found. Add one, or open a demo directly.");
        return;
    }
    ui.weak(format!(
        "Searched: {}",
        r.folders
            .iter()
            .map(|(l, _)| l.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    if r.demos.is_empty() {
        ui.weak("No .dem files in these folders.");
        return;
    }
    let mut entries = r
        .demos
        .iter()
        .filter(|d| {
            matches_entry(
                search,
                &d.path.file_stem().unwrap_or_default().to_string_lossy(),
                d.map.as_deref(),
            )
        })
        .peekable();
    if entries.peek().is_none() {
        ui.weak("No matching demos.");
        return;
    }
    egui::Grid::new("demos")
        .num_columns(5)
        .striped(true)
        .spacing(egui::vec2(14.0, 4.0))
        .show(ui, |ui| {
            for d in entries {
                let name = d
                    .path
                    .file_stem()
                    .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
                // A fixed width: a truncated label in a grid shrinks to nothing.
                let resp = ui
                    .horizontal(|ui| {
                        ui.set_width(NAME_WIDTH);
                        ui.add(
                            egui::Button::new(RichText::new(name))
                                .frame(false)
                                .truncate(),
                        )
                    })
                    .inner
                    .on_hover_text(d.path.display().to_string());
                if resp.clicked() {
                    commands.write(AppCommand::OpenDemo(d.path.clone()));
                }
                ui.label(d.map.as_deref().unwrap_or("?"));
                ui.weak(&d.source);
                ui.weak(format!("{} · {}", ago(now, d.modified), size_label(d.size)));
                match &d.warning {
                    Some(w) => {
                        ui.label(RichText::new("older patch").color(WARN))
                            .on_hover_text(w);
                    }
                    None if d.map.is_none() => {
                        ui.label(RichText::new("unreadable").color(ERROR));
                    }
                    None => {
                        ui.label(RichText::new("").color(Color32::TRANSPARENT));
                    }
                }
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_filters_by_both_map_and_name() {
        assert!(matches_entry("Cache  intro", "Intro cut", Some("de_cache")));
        assert!(!matches_entry("cache outro", "Intro cut", Some("de_cache")));
        assert!(matches_entry("  ", "Untitled", None));
    }

    #[test]
    fn replays_folder_is_next_to_the_game_binaries() {
        let exe = Path::new(
            r"C:\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
        );
        assert_eq!(
            replays_dir_for(exe).unwrap(),
            Path::new(
                r"C:\Steam\steamapps\common\Counter-Strike Global Offensive\game\csgo\replays"
            )
        );
    }

    #[test]
    fn reads_expand_sz_and_expands_variables() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\...\\User Shell Folders\r\n    \
            {374DE290-123F-4565-9164-39C4925E467B}    REG_EXPAND_SZ    %USERPROFILE%\\Downloads\r\n";
        let v = parse_reg_path(out, "{374DE290-123F-4565-9164-39C4925E467B}").unwrap();
        assert_eq!(v, r"%USERPROFILE%\Downloads");
        let var = |n: &str| (n == "USERPROFILE").then(|| r"C:\Users\me".to_owned());
        assert_eq!(expand_env(&v, var), r"C:\Users\me\Downloads");
        assert_eq!(expand_env("%NOPE%\\x", var), "%NOPE%\\x");
        assert_eq!(expand_env("50% off", var), "50% off");
        assert!(parse_reg_path(out, "Other").is_none());
    }

    #[test]
    fn sizes_read_naturally() {
        assert_eq!(size_label(212 * 1024 * 1024), "212 MB");
        assert_eq!(size_label(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }
}
