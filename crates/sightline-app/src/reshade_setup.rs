//! ReShade for depth of field: its install state and the ReShade section of
//! the HLAE window (`sightline_hlae::reshade`, research §33).
//!
//! The installed state is read on a background thread at startup (every
//! file's size and SHA-256 against the pins) and again after an install.
//! Nothing touches the network until the user clicks Install ReShade; the
//! download, checks and unpacking run on a background thread too, following
//! `hlae_setup`. The Look tab's Depth of field card reads the state through
//! egui temp data ([`shown`]) and asks for the HLAE window with
//! [`request_install`].

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bevy::prelude::{App, Plugin, ResMut, Resource};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use sightline_hlae::reshade::{self, Installed, State};

use crate::map_import;
use crate::menu::Windows;
use crate::ui::{ERROR, PASS, WARN};

/// ReShade's own site, for the user to read for themselves.
pub const RESHADE_PAGE: &str = "https://reshade.me";
/// The add-on's releases.
pub const ADDON_PAGE: &str = "https://github.com/advancedfx/ReShade_advancedfx/releases";

pub struct ReShadeSetupPlugin;

impl Plugin for ReShadeSetupPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(ReShadeSetup::new(reshade::default_tools_dir()))
            .add_systems(EguiPrimaryContextPass, share_state);
    }
}

/// What the background thread is doing or last did.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Step {
    #[default]
    Idle,
    Installing {
        got: u64,
        total: u64,
    },
    Installed,
    Failed(String),
}

/// What the rest of the UI needs to know.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    /// Being read or installed.
    #[default]
    Working,
    Installed(Installed),
    /// Not installed, or a folder that doesn't verify (the reason).
    Missing(Option<String>),
}

#[derive(Clone, Debug, Default)]
struct Shared {
    /// `None` until the first read finishes.
    state: Option<State>,
    reading: bool,
    step: Step,
}

#[derive(Resource)]
pub struct ReShadeSetup {
    tools: PathBuf,
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    started: bool,
}

impl ReShadeSetup {
    pub fn new(tools: PathBuf) -> Self {
        Self {
            tools,
            shared: Arc::default(),
            cancel: Arc::default(),
            started: false,
        }
    }

    fn snapshot(&self) -> Shared {
        map_import::lock_tolerant(&self.shared).clone()
    }

    /// Reading the state or installing.
    pub fn is_working(&self) -> bool {
        let s = self.snapshot();
        s.reading || matches!(s.step, Step::Installing { .. })
    }

    pub fn status(&self) -> Status {
        status_of(&self.snapshot())
    }

    /// Read the installed state (files only, no network).
    pub fn read(&self) {
        let tools = self.tools.clone();
        self.read_with(move || reshade::state(&tools));
    }

    /// `read`, with the reading passed in (for tests). `reading` always ends
    /// false, a panic included.
    fn read_with(&self, read: impl FnOnce() -> State + Send + 'static) {
        {
            let mut s = map_import::lock_tolerant(&self.shared);
            if s.reading {
                return;
            }
            s.reading = true;
        }
        let shared = self.shared.clone();
        map_import::spawn_worker("ReShade check", read, move |out| {
            let mut s = map_import::lock_tolerant(&shared);
            match out {
                Ok(state) => s.state = Some(state),
                Err(e) => s.state = Some(State::Broken(e)),
            }
            s.reading = false;
        });
    }

    /// Download, verify and unpack the pinned ReShade, add-on and shaders.
    pub fn install(&self) {
        let tools = self.tools.clone();
        self.install_with(move |progress, cancel| reshade::install(&tools, progress, cancel));
    }

    /// `install`, with the work passed in (for tests). The step always ends
    /// `Installed` or `Failed`, a panic included.
    fn install_with(
        &self,
        work: impl FnOnce(reshade::Progress<'_>, &AtomicBool) -> anyhow::Result<Installed>
        + Send
        + 'static,
    ) {
        {
            let mut s = map_import::lock_tolerant(&self.shared);
            if matches!(s.step, Step::Installing { .. }) {
                return;
            }
            s.step = Step::Installing {
                got: 0,
                total: reshade::download_total(),
            };
        }
        self.cancel.store(false, Ordering::Relaxed);
        let progress_to = self.shared.clone();
        let cancel = self.cancel.clone();
        let shared = self.shared.clone();
        let job = move || {
            let mut progress = |got, total| {
                if let Step::Installing { got: g, total: t } =
                    &mut map_import::lock_tolerant(&progress_to).step
                {
                    *g = got;
                    *t = total;
                }
            };
            work(&mut progress, &cancel)
        };
        map_import::spawn_worker("ReShade install", job, move |out| {
            let mut s = map_import::lock_tolerant(&shared);
            match out {
                Ok(Ok(inst)) => {
                    s.state = Some(State::Installed(inst));
                    s.step = Step::Installed;
                }
                Ok(Err(e)) => s.step = Step::Failed(format!("{e:#}")),
                Err(e) => s.step = Step::Failed(e),
            }
        });
    }

    /// Stop a running download (the install removes its own folder).
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn status_of(s: &Shared) -> Status {
    if s.reading || matches!(s.step, Step::Installing { .. }) {
        return Status::Working;
    }
    match &s.state {
        None => Status::Working,
        Some(State::Installed(i)) => Status::Installed(i.clone()),
        Some(State::NotInstalled) => Status::Missing(None),
        Some(State::Broken(why)) => Status::Missing(Some(why.clone())),
    }
}

const STATUS_ID: &str = "sightline-reshade-status";
const REQUEST_ID: &str = "sightline-reshade-install-request";

/// ReShade's state as last shared, for egui code without the resource.
pub fn shown(ctx: &egui::Context) -> Status {
    ctx.data(|d| d.get_temp(egui::Id::new(STATUS_ID)))
        .unwrap_or_default()
}

/// Ask for the HLAE window, where ReShade is installed.
pub fn request_install(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(REQUEST_ID), true));
}

/// A card asked for the install this pass (before `share_state` opens the
/// HLAE window): a modal over it closes so the window isn't behind it.
pub fn install_requested(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::new(REQUEST_ID)))
        .unwrap_or(false)
}

/// Read the state once at startup, share it with the egui code each pass,
/// and open the HLAE window when a card asked.
fn share_state(
    mut contexts: EguiContexts,
    setup: ResMut<ReShadeSetup>,
    mut windows: ResMut<Windows>,
) -> bevy::prelude::Result {
    let setup = setup.into_inner();
    if !setup.started {
        setup.started = true;
        setup.read();
    }
    let ctx = contexts.ctx_mut()?;
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(STATUS_ID), setup.status()));
    if ctx
        .data_mut(|d| d.remove_temp::<bool>(egui::Id::new(REQUEST_ID)))
        .unwrap_or(false)
    {
        windows.open_hlae();
    }
    Ok(())
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// The ReShade section of the HLAE window.
pub fn section(ui: &mut egui::Ui, setup: &ReShadeSetup) {
    let state = setup.snapshot();
    ui.label(egui::RichText::new("ReShade (depth of field)").strong());
    ui.label(format!(
        "Depth of field is drawn in CS2 by ReShade {} with HLAE's ReShade_advancedfx \
         add-on {} and the CinematicDOF shader. Sightline keeps them in its own tools \
         folder and loads them only for shots with depth of field on; nothing goes into \
         CS2's folder.",
        reshade::VERSION,
        reshade::ADDON_VERSION
    ));
    ui.add_space(4.0);
    egui::Grid::new("reshade_local")
        .num_columns(2)
        .spacing(egui::vec2(12.0, 4.0))
        .show(ui, |ui| {
            ui.weak("Installed");
            match &state.state {
                _ if state.reading => {
                    ui.weak("checking...");
                }
                None => {
                    ui.weak("checking...");
                }
                Some(State::Installed(i)) => {
                    ui.colored_label(
                        PASS,
                        format!("ReShade {}, add-on {}", i.version, i.addon_version),
                    )
                    .on_hover_text(i.dir.display().to_string());
                }
                Some(State::NotInstalled) => {
                    ui.colored_label(WARN, "not installed");
                }
                Some(State::Broken(why)) => {
                    ui.colored_label(WARN, "needs reinstalling")
                        .on_hover_text(why);
                }
            }
            ui.end_row();
        });
    ui.add_space(4.0);
    let installed = matches!(state.state, Some(State::Installed(_)));
    match &state.step {
        Step::Installing { got, total } => {
            ui.label("Downloading and checking ReShade...");
            let frac = if *total > 0 {
                *got as f32 / *total as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(frac).text(format!("{} of {}", mb(*got), mb(*total))));
            if ui.button("Cancel").clicked() {
                setup.cancel();
            }
        }
        step => {
            if let Step::Failed(e) = step {
                ui.colored_label(ERROR, e);
            }
            if let Step::Installed = step {
                ui.colored_label(PASS, "Installed and verified.");
            }
            ui.horizontal(|ui| {
                let label = match &state.state {
                    Some(State::Broken(_)) => Some("Reinstall ReShade"),
                    Some(State::NotInstalled) => Some("Install ReShade"),
                    _ => None,
                };
                if let Some(label) = label
                    && !state.reading
                    && ui
                        .button(label)
                        .on_hover_text(format!(
                            "Downloads about {} from reshade.me and GitHub, checks every \
                             file's size and SHA-256, and unpacks ReShade without running \
                             its setup",
                            mb(reshade::download_total())
                        ))
                        .clicked()
                {
                    setup.install();
                }
                if installed && ui.button("Check again").clicked() {
                    setup.read();
                }
            });
        }
    }
    ui.horizontal(|ui| {
        ui.hyperlink_to("reshade.me", RESHADE_PAGE);
        ui.weak("·");
        ui.hyperlink_to("The add-on's releases", ADDON_PAGE);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settled(setup: &ReShadeSetup) -> Shared {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while setup.is_working() {
            assert!(std::time::Instant::now() < until, "still working");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        setup.snapshot()
    }

    #[test]
    fn a_reshade_worker_that_panics_ends_failed_never_working() {
        let setup = ReShadeSetup::new(PathBuf::from("no tools here"));
        setup.install_with(|progress, _| {
            progress(1, 2);
            panic!("boom")
        });
        let s = settled(&setup);
        assert!(
            matches!(&s.step, Step::Failed(e) if e.contains("boom")),
            "{:?}",
            s.step
        );

        let setup = ReShadeSetup::new(PathBuf::from("no tools here"));
        setup.read_with(|| panic!("boom"));
        let s = settled(&setup);
        assert!(!s.reading);
        assert!(matches!(setup.status(), Status::Missing(Some(e)) if e.contains("boom")));
    }

    #[test]
    fn status_follows_the_state() {
        let setup = ReShadeSetup::new(PathBuf::from("no tools here"));
        assert_eq!(setup.status(), Status::Working, "nothing read yet");
        setup.read_with(|| State::NotInstalled);
        settled(&setup);
        assert_eq!(setup.status(), Status::Missing(None));
        let inst = Installed {
            dir: PathBuf::from("x"),
            version: reshade::VERSION.into(),
            addon_version: reshade::ADDON_VERSION.into(),
        };
        let given = inst.clone();
        setup.install_with(move |_, _| Ok(given));
        let s = settled(&setup);
        assert_eq!(s.step, Step::Installed);
        assert_eq!(setup.status(), Status::Installed(inst));
    }
}
