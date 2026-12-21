//! The HLAE window: install or update HLAE from its official releases
//! (`sightline_hlae::update`, research §20).
//!
//! Opened from the start screen's HLAE line, Settings > Paths, Help >
//! Install or update HLAE, and `--hlae-check` (which the installer's
//! "Launch Sightline" checkbox passes). Nothing touches the network until
//! the user clicks Check for updates, except with `--hlae-check`, where the
//! user asked for it in the installer.
//!
//! Checking, downloading and running setup happen on a background thread.
//! The file is downloaded into `%TEMP%\Sightline\hlae-<version>\`, checked
//! (size, SHA-256, HLAE's signature) and started only when the user clicks
//! Install, Update or Repair. HLAE's own setup then asks for admin rights
//! and shows its wizard. Afterwards the window reads the installed version
//! again and checks for HLAE's FFmpeg.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use bevy::prelude::{App, Plugin, Res, ResMut, Resource};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::RichText;
use sightline_hlae::launch::DEFAULT_HLAE_DIR;
use sightline_hlae::update::{self, Offer, Release, Version};

use crate::demo::AppConfig;
use crate::map_import;
use crate::menu::Windows;
use crate::reshade_setup::{self, ReShadeSetup};
use crate::settings::UserSettingsFile;
use crate::start_screen::DemoScan;
use crate::ui::{ERROR, PASS, WARN};

/// HLAE's releases page, for the user to read for themselves.
pub const RELEASES_PAGE: &str = "https://github.com/advancedfx/advancedfx/releases";

pub struct HlaeSetupPlugin {
    /// `--hlae-check`: open the window and check at once.
    pub check_now: bool,
}

impl Plugin for HlaeSetupPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(HlaeSetup {
            check_on_open: self.check_now,
            ..Default::default()
        })
        .add_systems(EguiPrimaryContextPass, hlae_window);
    }
}

/// What the background thread is doing or last did.
#[derive(Clone, Debug, Default)]
pub enum Step {
    #[default]
    Idle,
    Checking,
    Checked(Box<Release>),
    Downloading {
        release: Box<Release>,
        got: u64,
        total: u64,
    },
    /// HLAE's setup is open.
    Installing(Box<Release>),
    /// Setup closed. `before` is the version installed before it ran.
    Finished {
        release: Box<Release>,
        before: Option<Version>,
        exit: Option<i32>,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default)]
struct Shared {
    /// The installed version and whether HLAE's FFmpeg is there, once read.
    local: Option<Local>,
    reading_local: bool,
    step: Step,
}

#[derive(Clone, Debug, PartialEq)]
struct Local {
    version: Option<Version>,
    ffmpeg: bool,
}

#[derive(Resource, Default)]
pub struct HlaeSetup {
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    /// Open the window (and check) on the first frame (`--hlae-check`).
    check_on_open: bool,
    /// The window was open last frame (to read the local state on opening).
    was_open: bool,
    /// The start screen's install scan was refreshed after setup finished.
    rescanned: bool,
}

impl HlaeSetup {
    fn snapshot(&self) -> Shared {
        map_import::lock_tolerant(&self.shared).clone()
    }

    /// Checking, downloading or running setup, or reading the installed
    /// version.
    pub fn is_working(&self) -> bool {
        let s = self.snapshot();
        s.reading_local
            || matches!(
                s.step,
                Step::Checking | Step::Downloading { .. } | Step::Installing(_)
            )
    }

    fn set_step(&self, step: Step) {
        set_step(&self.shared, step);
    }

    /// Read the installed version and FFmpeg (registry and files only).
    fn read_local(&self, hlae_dir: PathBuf) {
        self.read_local_with(move || local_state(&hlae_dir));
    }

    /// `read_local`, with the reading passed in (for tests). `reading_local`
    /// always ends false, a panic included.
    fn read_local_with(&self, read: impl FnOnce() -> Local + Send + 'static) {
        {
            let mut s = map_import::lock_tolerant(&self.shared);
            if s.reading_local {
                return;
            }
            s.reading_local = true;
        }
        let shared = self.shared.clone();
        map_import::spawn_worker("HLAE install check", read, move |out| {
            let mut s = map_import::lock_tolerant(&shared);
            match out {
                Ok(local) => s.local = Some(local),
                Err(e) => bevy::log::warn!("{e}"),
            }
            s.reading_local = false;
        });
    }

    fn check(&self, hlae_dir: PathBuf) {
        self.check_with(move || (local_state(&hlae_dir), update::fetch_latest()));
    }

    /// `check`, with the local state and the latest release's reading
    /// passed in (for tests). The step always ends `Checked` or `Failed`, a
    /// panic included.
    fn check_with(
        &self,
        fetch: impl FnOnce() -> (Local, anyhow::Result<Release>) + Send + 'static,
    ) {
        self.set_step(Step::Checking);
        let shared = self.shared.clone();
        map_import::spawn_worker("HLAE update check", fetch, move |out| {
            let mut s = map_import::lock_tolerant(&shared);
            let step = match out {
                Ok((local, latest)) => {
                    s.local = Some(local);
                    match latest {
                        Ok(r) => Step::Checked(Box::new(r)),
                        Err(e) => Step::Failed(format!("{e:#}")),
                    }
                }
                Err(e) => Step::Failed(e),
            };
            s.step = step;
        });
    }

    fn install(&mut self, release: Release, hlae_dir: PathBuf) {
        self.install_with(
            release,
            hlae_dir,
            update::download_and_verify,
            update::run_setup,
        );
    }

    /// `install`, with the download and the setup passed in (for tests).
    /// The step always ends `Finished` or `Failed`, a panic included.
    fn install_with(
        &mut self,
        release: Release,
        hlae_dir: PathBuf,
        get: impl FnOnce(
            &Release,
            &Path,
            update::Progress<'_>,
            &AtomicBool,
        ) -> anyhow::Result<update::Verified>
        + Send
        + 'static,
        setup: impl FnOnce(&update::Verified) -> anyhow::Result<Option<i32>> + Send + 'static,
    ) {
        self.cancel.store(false, Ordering::Relaxed);
        self.rescanned = false;
        let release = Box::new(release);
        self.set_step(Step::Downloading {
            release: release.clone(),
            got: 0,
            total: release.setup.size,
        });
        let shared = self.shared.clone();
        let progress_to = self.shared.clone();
        let cancel = self.cancel.clone();
        let work = move || {
            let before = update::installed_version(&hlae_dir);
            let dir = update::download_dir(&release.version);
            let mut progress = |got, total| {
                if let Step::Downloading {
                    got: g, total: t, ..
                } = &mut map_import::lock_tolerant(&progress_to).step
                {
                    *g = got;
                    *t = total;
                }
            };
            let verified = match get(&release, &dir, &mut progress, &cancel) {
                Ok(v) => v,
                Err(e) => return (None, Step::Failed(format!("{e:#}"))),
            };
            set_step(&progress_to, Step::Installing(release.clone()));
            let step = match setup(&verified) {
                Ok(exit) => Step::Finished {
                    release,
                    before,
                    exit,
                },
                Err(e) => Step::Failed(format!("{e:#}")),
            };
            (Some(local_state(&hlae_dir)), step)
        };
        map_import::spawn_worker("HLAE install", work, move |out| {
            let mut s = map_import::lock_tolerant(&shared);
            let step = match out {
                Ok((local, step)) => {
                    if let Some(local) = local {
                        s.local = Some(local);
                    }
                    step
                }
                Err(e) => Step::Failed(e),
            };
            s.step = step;
        });
    }
}

fn set_step(shared: &Mutex<Shared>, step: Step) {
    map_import::lock_tolerant(shared).step = step;
}

fn local_state(hlae_dir: &Path) -> Local {
    Local {
        version: update::installed_version(hlae_dir),
        ffmpeg: sightline_hlae::ffmpeg::find_ffmpeg(hlae_dir).is_some(),
    }
}

fn hlae_dir(cfg: &AppConfig) -> PathBuf {
    cfg.0
        .installs
        .hlae_dir
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_HLAE_DIR))
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// `2026-11-02T10:20:30Z` → `2026-11-02`.
fn date(published: &str) -> &str {
    published.split('T').next().unwrap_or(published)
}

/// What the window says about the installed version against the latest.
pub fn summary(installed: Option<&Version>, latest: &Release) -> String {
    match update::offer(installed, &latest.version) {
        Offer::Install => format!("HLAE {} is available.", latest.version),
        Offer::Update => format!(
            "HLAE {} is available (you have {}).",
            latest.version,
            installed.map(Version::to_string).unwrap_or_default()
        ),
        Offer::UpToDate => "HLAE is up to date.".into(),
    }
}

/// Asked for by an "Update HLAE" button somewhere without `Windows` (the
/// toolbar, the body card): the window opens and checks on its next pass.
static UPDATE_ASKED: AtomicBool = AtomicBool::new(false);

/// HLAE is older than `update::MIN_VERSION`: open the HLAE window and check
/// for the latest release, from which it downloads, verifies and runs HLAE's
/// setup.
pub fn ask_to_update() {
    UPDATE_ASKED.store(true, Ordering::SeqCst);
}

/// The "Update HLAE" button every too-old refusal shows (research §27.6).
pub fn update_button(ui: &mut egui::Ui) {
    if ui
        .button("Update HLAE")
        .on_hover_text(format!(
            "Sightline needs HLAE {} or later. Opens the HLAE window, which downloads, \
             verifies and installs the latest release.",
            Version(update::MIN_VERSION.to_vec())
        ))
        .clicked()
    {
        ask_to_update();
    }
}

fn hlae_window(
    mut contexts: EguiContexts,
    mut windows: ResMut<Windows>,
    mut setup: ResMut<HlaeSetup>,
    mut scan: ResMut<DemoScan>,
    reshade: Res<ReShadeSetup>,
    user: Res<UserSettingsFile>,
    cfg: Res<AppConfig>,
) -> bevy::prelude::Result {
    let dir = hlae_dir(&cfg);
    if UPDATE_ASKED.swap(false, Ordering::SeqCst) {
        setup.check_on_open = true;
    }
    if setup.check_on_open {
        setup.check_on_open = false;
        windows.open_hlae();
        setup.was_open = true;
        setup.check(dir.clone());
    }
    if !windows.hlae {
        setup.was_open = false;
        return Ok(());
    }
    if !setup.was_open {
        setup.was_open = true;
        setup.read_local(dir.clone());
    }
    let state = setup.snapshot();
    // Once setup has finished, the start screen's "HLAE: found" is stale.
    if matches!(state.step, Step::Finished { .. }) && !setup.rescanned {
        setup.rescanned = true;
        scan.start(&cfg.0, &user.settings.demo_folders, true);
    }

    let ctx = contexts.ctx_mut()?.clone();
    let mut open = true;
    egui::Window::new("HLAE")
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(&ctx, |ui| {
            ui.set_width(460.0);
            ui.label(
                "Sightline records through HLAE (Half-Life Advanced Effects). \
                 It downloads HLAE from HLAE's own GitHub releases, checks the file's \
                 size, SHA-256 and HLAE's signature, and runs HLAE's setup only when you \
                 click Install or Update.",
            );
            ui.add_space(8.0);
            local_lines(ui, &state, &dir);
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            step_ui(ui, &mut setup, &state, &dir);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.hyperlink_to("HLAE's releases page", RELEASES_PAGE);
                ui.weak("· Sightline never runs a file that fails a check.");
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            reshade_setup::section(ui, &reshade);
        });
    if !open {
        windows.hlae = false;
        if std::mem::take(&mut windows.hlae_back_to_start) {
            windows.start_screen = true;
        }
        setup.cancel.store(true, Ordering::Relaxed);
    }
    Ok(())
}

fn local_lines(ui: &mut egui::Ui, state: &Shared, dir: &Path) {
    egui::Grid::new("hlae_local")
        .num_columns(2)
        .spacing(egui::vec2(12.0, 4.0))
        .show(ui, |ui| {
            ui.weak("Installed");
            match &state.local {
                None => {
                    ui.weak("reading...");
                }
                Some(Local {
                    version: Some(v), ..
                }) => {
                    ui.colored_label(PASS, format!("HLAE {v}"));
                }
                Some(Local { version: None, .. }) => {
                    ui.colored_label(WARN, "not installed");
                }
            }
            ui.end_row();
            ui.weak("FFmpeg");
            match &state.local {
                None => {
                    ui.weak("reading...");
                }
                Some(l) if l.ffmpeg => {
                    ui.colored_label(PASS, "found (videos can be made)");
                }
                Some(_) => {
                    ui.colored_label(WARN, "not found").on_hover_text(format!(
                        "HLAE's ffmpeg\\ffmpeg.ini in {} doesn't lead to ffmpeg.exe. \
                             Image sequences still record; making a video needs \
                             HLAE's FFmpeg, which its setup can add (Repair).",
                        dir.display()
                    ));
                }
            }
            ui.end_row();
        });
}

fn step_ui(ui: &mut egui::Ui, setup: &mut HlaeSetup, state: &Shared, dir: &Path) {
    let installed = state.local.as_ref().and_then(|l| l.version.clone());
    let ffmpeg = state.local.as_ref().is_none_or(|l| l.ffmpeg);
    match &state.step {
        Step::Idle => {
            if ui.button("Check for updates").clicked() {
                setup.check(dir.to_path_buf());
            }
        }
        Step::Checking => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Asking GitHub for HLAE's latest release...");
            });
        }
        Step::Checked(release) => {
            let offer = update::offer(installed.as_ref(), &release.version);
            ui.label(RichText::new(summary(installed.as_ref(), release)).strong());
            ui.weak(format!(
                "Latest: {} released {}, {} installer, signed.",
                release.tag,
                date(&release.published),
                mb(release.setup.size)
            ));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = match offer {
                    Offer::Install => Some(format!("Install HLAE {}", release.version)),
                    Offer::Update => Some(format!("Update to {}", release.version)),
                    Offer::UpToDate if !ffmpeg => Some("Repair (add FFmpeg)".to_owned()),
                    Offer::UpToDate => None,
                };
                if let Some(label) = label
                    && ui.button(label).clicked()
                {
                    setup.install((**release).clone(), dir.to_path_buf());
                }
                if ui.button("Check again").clicked() {
                    setup.check(dir.to_path_buf());
                }
            });
            if offer != Offer::UpToDate {
                ui.weak("Windows asks for permission, then HLAE's setup opens. Close CS2 first.");
            }
        }
        Step::Downloading {
            release,
            got,
            total,
        } => {
            ui.label(format!("Downloading HLAE {}...", release.version));
            let frac = if *total > 0 {
                *got as f32 / *total as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(frac).text(format!("{} of {}", mb(*got), mb(*total))));
            if ui.button("Cancel").clicked() {
                setup.cancel.store(true, Ordering::Relaxed);
            }
        }
        Step::Installing(release) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!(
                    "HLAE {}'s setup is open. Finish it there.",
                    release.version
                ));
            });
            ui.weak("Verified: size, SHA-256 and HLAE's signature all match.");
        }
        Step::Finished {
            release,
            before,
            exit,
        } => {
            let now = installed.as_ref();
            if now.is_some_and(|v| *v >= release.version) && now != before.as_ref() {
                ui.colored_label(PASS, format!("HLAE {} is installed.", release.version));
            } else if now.is_some_and(|v| *v >= release.version) {
                ui.colored_label(
                    PASS,
                    format!("Setup closed. HLAE {} is installed.", release.version),
                );
            } else {
                ui.colored_label(
                    WARN,
                    format!(
                        "Setup closed{}, but HLAE {} isn't installed.",
                        exit.map(|c| format!(" (exit code {c})"))
                            .unwrap_or_default(),
                        release.version
                    ),
                );
            }
            if !ffmpeg {
                ui.colored_label(
                    WARN,
                    "HLAE's FFmpeg wasn't found. Run setup again and choose Repair to add it.",
                );
            }
            ui.horizontal(|ui| {
                if !ffmpeg && ui.button("Run setup again").clicked() {
                    setup.install((**release).clone(), dir.to_path_buf());
                }
                if ui.button("Check again").clicked() {
                    setup.check(dir.to_path_buf());
                }
            });
        }
        Step::Failed(e) => {
            ui.colored_label(ERROR, e);
            if ui.button("Try again").clicked() {
                setup.check(dir.to_path_buf());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_hlae::update::Asset;

    /// The state once no worker runs (waits up to 10 s).
    fn settled(setup: &HlaeSetup) -> Shared {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while setup.is_working() {
            assert!(std::time::Instant::now() < until, "still working");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        setup.snapshot()
    }

    #[test]
    fn an_hlae_worker_that_panics_ends_failed_never_working() {
        let failed = |s: &Shared| matches!(&s.step, Step::Failed(e) if e.contains("boom"));
        let setup = HlaeSetup::default();
        setup.check_with(|| panic!("boom"));
        let s = settled(&setup);
        assert!(failed(&s), "{:?}", s.step);

        let mut setup = HlaeSetup::default();
        setup.install_with(
            release("9.9.9"),
            PathBuf::from("no HLAE here"),
            |_, _, progress, _| {
                progress(1, 2);
                panic!("boom")
            },
            |_| Ok(Some(0)),
        );
        let s = settled(&setup);
        assert!(failed(&s), "{:?}", s.step);

        let mut setup = HlaeSetup::default();
        setup.install_with(
            release("9.9.9"),
            PathBuf::from("no HLAE here"),
            |_, dir, _, _| {
                Ok(update::Verified {
                    setup: dir.join("HLAE_Setup.exe"),
                    key: String::new(),
                })
            },
            |_| panic!("boom"),
        );
        let s = settled(&setup);
        assert!(failed(&s), "{:?}", s.step);

        let setup = HlaeSetup::default();
        setup.read_local_with(|| panic!("boom"));
        let s = settled(&setup);
        assert!(!s.reading_local && s.local.is_none());
    }

    #[test]
    fn a_lock_poisoned_by_a_worker_still_shows_the_real_state() {
        let setup = HlaeSetup::default();
        setup.set_step(Step::Failed("kept".into()));
        let shared = setup.shared.clone();
        let _ = std::thread::spawn(move || {
            let _held = shared.lock();
            panic!("poison");
        })
        .join();
        assert!(
            matches!(&setup.snapshot().step, Step::Failed(e) if e == "kept"),
            "{:?}",
            setup.snapshot().step
        );
    }

    fn release(v: &str) -> Release {
        let asset = |name: &str| Asset {
            name: name.into(),
            size: 8_311_282,
            sha256: None,
            url: String::new(),
        };
        Release {
            tag: format!("v{v}"),
            version: Version::parse(v).unwrap(),
            published: "2026-11-02T10:20:30Z".into(),
            setup: asset("HLAE_Setup.exe"),
            signature: asset("HLAE_Setup.exe.asc"),
        }
    }

    #[test]
    fn summaries() {
        let r = release("2.193.2");
        assert_eq!(summary(None, &r), "HLAE 2.193.2 is available.");
        assert_eq!(
            summary(Version::parse("2.180.1").as_ref(), &r),
            "HLAE 2.193.2 is available (you have 2.180.1)."
        );
        assert_eq!(
            summary(Version::parse("2.193.2.0").as_ref(), &r),
            "HLAE is up to date."
        );
        assert_eq!(date(&r.published), "2026-11-02");
        assert_eq!(mb(8_311_282), "7.9 MB");
    }
}
