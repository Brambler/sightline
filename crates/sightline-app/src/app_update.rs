//! Sightline's own updates (`sightline_hlae::self_update`, research §20.7).
//!
//! At startup, at most once a day and only if Settings > Interface > Check
//! for updates at startup is on (`check_for_updates`, default on), a
//! background thread asks GitHub for Sightline's latest release. If it is
//! newer than this build, a toast says so and a status-bar chip opens the
//! update window; a version the user skipped stays quiet until a newer one
//! comes out. Help > Check for updates... checks at any time and always
//! shows the result.
//!
//! The update window shows the release notes (Markdown, drawn by
//! `markdown`) and a link to the release.
//! Download and install fetches the MSI and its `.sha256` file into
//! `%TEMP%\Sightline\sightline-<version>\` and checks both against GitHub's
//! size and SHA-256. "Close Sightline and install" goes through the Save
//! changes? prompt (`files::Then::InstallUpdate`), refuses while a render or
//! a map import runs, then starts a hidden helper that waits for Sightline
//! to close, runs the MSI (Windows asks for permission) and opens Sightline
//! again. The next start compares the running version with the one being
//! installed (`installing_update`) and says whether it worked.
//!
//! Only the installed (windowed) build updates itself; a development build
//! shows the release and its link only. Not with `--screenshot` or a
//! headless render.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::app::AppExit;
use bevy::prelude::{App, MessageWriter, Plugin, Res, ResMut, Resource, Update};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::RichText;
use sightline_hlae::self_update::{self, RELEASES_PAGE, Release};
use sightline_hlae::update::Version;

use crate::files::AppCommand;
use crate::map_import;
use crate::markdown;
use crate::menu::{Toasts, Windows};
use crate::settings::UserSettingsFile;
use crate::ui::{ERROR, PASS};

/// The startup check runs at most this often.
pub const CHECK_EVERY_SECS: u64 = 24 * 60 * 60;

/// This build's version (the app crate's, which the installer also uses).
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Whether this build can install an update: only the installed build is
/// replaced by the MSI.
const CAN_INSTALL: bool = cfg!(feature = "windowed");

pub struct AppUpdatePlugin {
    /// Check at startup and report a finished install (off for
    /// `--screenshot` and headless renders).
    pub enabled: bool,
}

impl Plugin for AppUpdatePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(AppUpdate {
            starting: self.enabled,
            ..Default::default()
        })
        .add_systems(Update, (on_startup, install_when_asked))
        .add_systems(EguiPrimaryContextPass, update_window);
    }
}

/// What the background thread is doing or last did.
#[derive(Clone, Debug, Default)]
enum Step {
    #[default]
    Idle,
    Checking,
    Checked(Box<Release>),
    Downloading {
        release: Box<Release>,
        got: u64,
        total: u64,
    },
    /// Downloaded and checked, waiting for the user to install.
    Ready {
        release: Box<Release>,
        msi: PathBuf,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default)]
struct Shared {
    step: Step,
    /// A check finished and the app hasn't looked at its result yet.
    fresh: bool,
    /// The check was asked for by the user (it reports failures and skipped
    /// versions too).
    manual: bool,
}

#[derive(Resource, Default)]
pub struct AppUpdate {
    shared: Arc<Mutex<Shared>>,
    cancel: Arc<AtomicBool>,
    /// The startup work hasn't run yet.
    starting: bool,
}

impl AppUpdate {
    fn snapshot(&self) -> Shared {
        map_import::lock_tolerant(&self.shared).clone()
    }

    fn set_step(&self, step: Step) {
        set_step(&self.shared, step);
    }

    /// Checking or downloading.
    pub fn is_working(&self) -> bool {
        matches!(
            self.snapshot().step,
            Step::Checking | Step::Downloading { .. }
        )
    }

    fn check(&self, manual: bool) {
        self.check_with(manual, self_update::fetch_latest);
    }

    /// `check`, with what fetches the latest release passed in (for tests).
    /// The step always ends `Checked` or `Failed`, a panic included.
    fn check_with(
        &self,
        manual: bool,
        fetch: impl FnOnce() -> anyhow::Result<Release> + Send + 'static,
    ) {
        {
            let mut s = map_import::lock_tolerant(&self.shared);
            if matches!(s.step, Step::Checking | Step::Downloading { .. }) {
                return;
            }
            s.step = Step::Checking;
            s.manual = manual;
            s.fresh = false;
        }
        let shared = self.shared.clone();
        map_import::spawn_worker("update check", fetch, move |out| {
            let step = match out {
                Ok(Ok(r)) => Step::Checked(Box::new(r)),
                Ok(Err(e)) => Step::Failed(format!("{e:#}")),
                Err(e) => Step::Failed(e),
            };
            let mut s = map_import::lock_tolerant(&shared);
            s.step = step;
            s.fresh = true;
        });
    }

    fn download(&self, release: Release) {
        self.download_with(release, self_update::download_and_verify);
    }

    /// `download`, with what downloads and checks the installer passed in
    /// (for tests). The step always ends `Ready` or `Failed`, a panic
    /// included.
    fn download_with(
        &self,
        release: Release,
        get: impl FnOnce(
            &Release,
            &Path,
            self_update::Progress<'_>,
            &AtomicBool,
        ) -> anyhow::Result<PathBuf>
        + Send
        + 'static,
    ) {
        self.cancel.store(false, Ordering::Relaxed);
        let release = Box::new(release);
        self.set_step(Step::Downloading {
            release: release.clone(),
            got: 0,
            total: release.msi.size,
        });
        let shared = self.shared.clone();
        let progress_to = self.shared.clone();
        let cancel = self.cancel.clone();
        let work = move || {
            let dir = self_update::download_dir(&release.version);
            let mut progress = |got, total| {
                if let Step::Downloading {
                    got: g, total: t, ..
                } = &mut map_import::lock_tolerant(&progress_to).step
                {
                    *g = got;
                    *t = total;
                }
            };
            match get(&release, &dir, &mut progress, &cancel) {
                Ok(msi) => Step::Ready { release, msi },
                Err(e) => Step::Failed(format!("{e:#}")),
            }
        };
        map_import::spawn_worker("installer download", work, move |out| {
            set_step(&shared, out.unwrap_or_else(Step::Failed));
        });
    }
}

fn set_step(shared: &Mutex<Shared>, step: Step) {
    map_import::lock_tolerant(shared).step = step;
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The startup check is due: a day since the last one, or the clock went
/// back.
pub fn check_due(now: u64, last: u64) -> bool {
    now < last || now - last >= CHECK_EVERY_SECS
}

// The release API supplies stable versions only. Version::parse deliberately
// drops suffixes for HLAE, but a final Sightline build supersedes its RC.
fn stable_is_newer(running: &str, latest: &Version) -> bool {
    let Some(current) = Version::parse(running) else {
        return true;
    };
    self_update::is_newer(&current, latest) || (current == *latest && running.contains("-rc."))
}

/// Whether to tell the user about `latest`: it is newer than this build,
/// and the user didn't skip it (a check they asked for always tells).
pub fn worth_telling(current: &str, latest: &Version, skipped: Option<&str>, manual: bool) -> bool {
    stable_is_newer(current, latest)
        && (manual || skipped.and_then(Version::parse).as_ref() != Some(latest))
}

/// What to say on the first start after an install of `expected`: `Ok`
/// with a note if this build is that version (or newer), else `Err`.
pub fn install_outcome(expected: &str, running: &str) -> Result<String, String> {
    match Version::parse(expected) {
        Some(e) if !stable_is_newer(running, &e) => Ok(format!("Updated to Sightline {running}.")),
        _ => Err(format!(
            "The update to Sightline {expected} didn't install (this is {running}). Its log: {}",
            Version::parse(expected)
                .map(|v| self_update::install_log(&v).display().to_string())
                .unwrap_or_default()
        )),
    }
}

/// The first frame: report a finished install, then start the daily check.
fn on_startup(
    mut upd: ResMut<AppUpdate>,
    mut user: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
) {
    if !std::mem::take(&mut upd.starting) {
        return;
    }
    let mut save = false;
    if let Some(expected) = user.settings.installing_update.take() {
        match install_outcome(&expected, CURRENT) {
            Ok(note) => toasts.push(note, false),
            Err(note) => toasts.push(note, true),
        }
        save = true;
    }
    let now = unix_now();
    if user.settings.check_for_updates && check_due(now, user.settings.last_update_check) {
        user.settings.last_update_check = now;
        save = true;
        upd.check(false);
    }
    if save && let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
}

/// After the Save changes? prompt (`files::Then::InstallUpdate`): start the
/// installer's helper and close.
fn install_when_asked(
    mut windows: ResMut<Windows>,
    upd: Res<AppUpdate>,
    mut user: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
    mut exit: MessageWriter<AppExit>,
) {
    if !std::mem::take(&mut windows.install_update) {
        return;
    }
    let Step::Ready { release, msi } = upd.snapshot().step else {
        toasts.push("The update isn't downloaded yet.", true);
        return;
    };
    let started = std::env::current_exe()
        .map_err(anyhow::Error::from)
        .and_then(|exe| {
            self_update::start_install(&msi, &self_update::install_log(&release.version), &exe)
        });
    match started {
        Ok(()) => {
            user.settings.installing_update = Some(release.version.to_string());
            // The installer runs either way; a failed save only loses the
            // note on the next start.
            let _ = user.save();
            exit.write(AppExit::Success);
        }
        Err(e) => toasts.push(format!("Couldn't start the installer: {e:#}"), true),
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// `2026-11-02T10:20:30Z` → `2026-11-02`.
fn date(published: &str) -> &str {
    published.split('T').next().unwrap_or(published)
}

fn update_window(
    mut contexts: EguiContexts,
    mut windows: ResMut<Windows>,
    upd: Res<AppUpdate>,
    mut user: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
    mut commands: MessageWriter<AppCommand>,
) -> bevy::prelude::Result {
    if std::mem::take(&mut windows.check_update) {
        upd.check(true);
    }
    let state = upd.snapshot();
    // A check just finished: tell the user (or not), once.
    if state.fresh {
        map_import::lock_tolerant(&upd.shared).fresh = false;
        if let Step::Checked(release) = &state.step {
            let tell = worth_telling(
                CURRENT,
                &release.version,
                user.settings.skipped_version.as_deref(),
                state.manual,
            );
            if tell {
                windows.update_available = Some(release.version.to_string());
                if !state.manual {
                    toasts.push(
                        format!(
                            "Sightline {} is out. Click its chip in the status bar to update.",
                            release.version
                        ),
                        false,
                    );
                }
            }
        }
    }
    if !windows.update {
        return Ok(());
    }

    let ctx = contexts.ctx_mut()?.clone();
    let mut open = true;
    let mut save = false;
    egui::Window::new("Sightline updates")
        .open(&mut open)
        .resizable(false)
        .collapsible(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(&ctx, |ui| {
            ui.set_width(460.0);
            ui.label(format!("You have Sightline {CURRENT}."));
            ui.add_space(6.0);
            save |= step_ui(ui, &upd, &state, &mut windows, &mut user, &mut commands);
            ui.add_space(8.0);
            ui.separator();
            save |= ui
                .checkbox(
                    &mut user.settings.check_for_updates,
                    "Check for updates at startup",
                )
                .on_hover_text("Asks GitHub for Sightline's latest release at most once a day.")
                .changed();
            ui.horizontal(|ui| {
                ui.hyperlink_to("Sightline's releases page", RELEASES_PAGE);
                ui.weak("· Nothing is installed until you click Install.");
            });
        });
    if !open {
        windows.update = false;
        upd.cancel.store(true, Ordering::Relaxed);
    }
    if save && let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
    Ok(())
}

/// Returns whether to save the settings.
fn step_ui(
    ui: &mut egui::Ui,
    upd: &AppUpdate,
    state: &Shared,
    windows: &mut Windows,
    user: &mut UserSettingsFile,
    commands: &mut MessageWriter<AppCommand>,
) -> bool {
    let mut save = false;
    match &state.step {
        Step::Idle => {
            if ui.button("Check for updates").clicked() {
                upd.check(true);
            }
        }
        Step::Checking => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Asking GitHub for Sightline's latest release...");
            });
        }
        Step::Checked(release) if !stable_is_newer(CURRENT, &release.version) => {
            ui.colored_label(PASS, "Sightline is up to date.");
            if ui.button("Check again").clicked() {
                upd.check(true);
            }
        }
        Step::Checked(release) => {
            ui.label(
                RichText::new(format!("Sightline {} is available.", release.version)).strong(),
            );
            ui.weak(format!(
                "Released {}, {} installer.",
                date(&release.published),
                mb(release.msi.size)
            ));
            if !release.notes.is_empty() {
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // Room for the scroll bar, so it doesn't cover the text.
                        ui.set_max_width(ui.available_width() - 12.0);
                        markdown::show(ui, release.notes.as_str());
                    });
            }
            ui.hyperlink_to("What's new (the release on GitHub)", &release.page);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if CAN_INSTALL {
                    if ui.button("Download and install").clicked() {
                        upd.download((**release).clone());
                    }
                } else {
                    ui.weak("This is a development build: update it from source.");
                }
                if ui.button("Skip this version").clicked() {
                    user.settings.skipped_version = Some(release.version.to_string());
                    windows.update_available = None;
                    windows.update = false;
                    save = true;
                }
            });
        }
        Step::Downloading {
            release,
            got,
            total,
        } => {
            ui.label(format!("Downloading Sightline {}...", release.version));
            let frac = if *total > 0 {
                *got as f32 / *total as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(frac).text(format!("{} of {}", mb(*got), mb(*total))));
            if ui.button("Cancel").clicked() {
                upd.cancel.store(true, Ordering::Relaxed);
            }
        }
        Step::Ready { release, .. } => {
            ui.colored_label(
                PASS,
                format!(
                    "Sightline {} is downloaded. Its size and SHA-256 match GitHub's.",
                    release.version
                ),
            );
            ui.add_space(4.0);
            if ui.button("Close Sightline and install").clicked() {
                commands.write(AppCommand::InstallUpdate);
            }
            ui.weak(
                "Windows asks for permission, the installer shows its progress, then \
                 Sightline opens again.",
            );
        }
        Step::Failed(e) => {
            ui.colored_label(ERROR, e);
            if ui.button("Try again").clicked() {
                upd.check(true);
            }
        }
    }
    save
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sightline_release() -> Release {
        let asset = |name: &str| sightline_hlae::update::Asset {
            name: name.into(),
            size: 1,
            sha256: None,
            url: String::new(),
        };
        Release {
            tag: "v9.9.9".into(),
            version: v("9.9.9"),
            published: String::new(),
            page: String::new(),
            notes: String::new(),
            msi: asset("Sightline-9.9.9-x64.msi"),
            sha_file: asset("Sightline-9.9.9-x64.msi.sha256"),
        }
    }

    /// The state once no worker runs (waits up to 10 s).
    fn settled(upd: &AppUpdate) -> Shared {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while upd.is_working() {
            assert!(std::time::Instant::now() < until, "still working");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        upd.snapshot()
    }

    #[test]
    fn an_update_worker_that_panics_ends_failed_never_working() {
        let upd = AppUpdate::default();
        upd.check_with(true, || panic!("boom"));
        let s = settled(&upd);
        assert!(
            matches!(&s.step, Step::Failed(e) if e.contains("boom")),
            "{:?}",
            s.step
        );
        assert!(s.fresh, "the check's result is reported");

        let upd = AppUpdate::default();
        upd.download_with(sightline_release(), |_, _, progress, _| {
            progress(1, 2);
            panic!("boom")
        });
        let s = settled(&upd);
        assert!(
            matches!(&s.step, Step::Failed(e) if e.contains("boom")),
            "{:?}",
            s.step
        );
    }

    #[test]
    fn a_lock_poisoned_by_a_worker_still_shows_the_real_state() {
        let upd = AppUpdate::default();
        upd.set_step(Step::Failed("kept".into()));
        let shared = upd.shared.clone();
        let _ = std::thread::spawn(move || {
            let _held = shared.lock();
            panic!("poison");
        })
        .join();
        assert!(
            matches!(&upd.snapshot().step, Step::Failed(e) if e == "kept"),
            "{:?}",
            upd.snapshot().step
        );
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn once_a_day() {
        let day = CHECK_EVERY_SECS;
        assert!(check_due(1_000_000, 0));
        assert!(!check_due(1_000_000, 1_000_000));
        assert!(!check_due(1_000_000 + day - 1, 1_000_000));
        assert!(check_due(1_000_000 + day, 1_000_000));
        // The clock went back: check rather than wait.
        assert!(check_due(999_999, 1_000_000));
    }

    #[test]
    fn rc_gets_the_final_build_but_not_the_previous_stable() {
        let rc = "0.1.6-rc.1";
        assert!(!worth_telling(rc, &v("0.1.5"), None, true));
        assert!(worth_telling(rc, &v("0.1.6"), None, false));
        assert!(!worth_telling(rc, &v("0.1.6"), Some("0.1.6"), false));
        assert!(install_outcome("0.1.6", rc).is_err());
        assert!(install_outcome("0.1.6", "0.1.6").is_ok());
    }

    #[test]
    fn skipped_versions_stay_quiet() {
        let cur = "0.1.2";
        assert!(worth_telling(cur, &v("0.1.3"), None, false));
        assert!(!worth_telling(cur, &v("0.1.2"), None, false));
        assert!(!worth_telling(cur, &v("0.1.1"), None, true));
        // Skipped: quiet at startup, shown when asked.
        assert!(!worth_telling(cur, &v("0.1.3"), Some("0.1.3"), false));
        assert!(worth_telling(cur, &v("0.1.3"), Some("0.1.3"), true));
        // A newer one than the skipped one is told again.
        assert!(worth_telling(cur, &v("0.1.4"), Some("0.1.3"), false));
    }

    #[test]
    fn install_outcomes() {
        assert_eq!(
            install_outcome("0.1.3", "0.1.3"),
            Ok("Updated to Sightline 0.1.3.".into())
        );
        assert!(install_outcome("0.1.3", "0.1.4").is_ok());
        let e = install_outcome("0.1.3", "0.1.2").unwrap_err();
        assert!(e.contains("didn't install"), "{e}");
        assert!(e.contains("install.log"), "{e}");
        assert!(install_outcome("nonsense", "0.1.2").is_err());
    }

    #[test]
    fn current_parses() {
        assert!(Version::parse(CURRENT).is_some());
        assert_eq!(date("2026-11-02T10:20:30Z"), "2026-11-02");
    }
}
