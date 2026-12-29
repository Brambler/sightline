//! Loading a demo off the main thread. Parsing takes seconds; the disk cache
//! (sightline-demo) makes the second open near-instant.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::Result;
use bevy::prelude::*;
use sightline_demo::cache::Stamp;
use sightline_demo::{LoadSource, Loaded, Timeline, default_cache_dir, load_or_parse};
use sightline_hlae::patch::{PatchCheck, installed_game_patch};

use crate::config::Config;

pub struct DemoPlugin;

impl Plugin for DemoPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DemoStatus>()
            .add_message::<OpenDemo>()
            .add_systems(Startup, open_configured_demo)
            .add_systems(Update, (start_loading, finish_loading).chain());
    }
}

/// The open demo. Replaced (never mutated) when another demo loads, so
/// `resource_exists_and_changed::<DemoTimeline>` means "a demo just loaded".
#[derive(Resource, Clone)]
pub struct DemoTimeline(pub Arc<Timeline>);

/// Ask to open a demo.
#[derive(Message, Clone, Debug)]
pub struct OpenDemo(pub PathBuf);

/// The app's settings, as loaded at startup.
#[derive(Resource, Clone, Debug)]
pub struct AppConfig(pub Config);

/// [`DemoStatus::recording_refusal`]'s reason.
pub const DEMO_UNREADABLE: &str = "Sightline can't read the demo file (it is missing, moved or \
     damaged), so it opened its saved copy of the match for editing. Recording in CS2 needs the \
     demo itself: open a good copy of it with File > Open demo.";

#[derive(Resource, Default)]
pub enum DemoStatus {
    #[default]
    NoDemo,
    Loading {
        path: PathBuf,
        started: Instant,
        job: Option<JoinHandle<Result<(Loaded, PatchCheck)>>>,
    },
    Ready {
        path: PathBuf,
        source: LoadSource,
        /// The file the match is of, `None` when there is only the saved copy.
        of: Option<Stamp>,
        seconds: f64,
        warning: Option<String>,
        /// The demo's patch against the installed game's. Warn only.
        patch: PatchCheck,
    },
    Failed {
        path: PathBuf,
        error: String,
    },
}

impl DemoStatus {
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }

    /// Why CS2 can't record from the open demo: its file can't be read and
    /// Sightline opened its saved copy of the match
    /// (`LoadSource::Salvaged`). Render, Test look, Play in CS2 and body
    /// capture refuse with this.
    pub fn recording_refusal(&self) -> Option<&'static str> {
        matches!(
            self,
            Self::Ready {
                source: LoadSource::Salvaged,
                ..
            }
        )
        .then_some(DEMO_UNREADABLE)
    }

    /// The old/new patch warning for the open demo, if any.
    pub fn patch_warning(&self) -> Option<String> {
        match self {
            Self::Ready { patch, .. } => patch.warning(),
            _ => None,
        }
    }
}

fn open_configured_demo(cfg: Res<AppConfig>, mut open: MessageWriter<OpenDemo>) {
    if let Some(demo) = &cfg.0.demo {
        open.write(OpenDemo(demo.clone()));
    }
}

/// Starts the requested demo loading. `look_test`'s `--test-look` runs
/// after it, so a configured demo is already `Loading` on the first frame.
pub(crate) fn start_loading(
    mut requests: MessageReader<OpenDemo>,
    cfg: Res<AppConfig>,
    mut status: ResMut<DemoStatus>,
) {
    let Some(OpenDemo(path)) = requests.read().last().cloned() else {
        return;
    };
    if status.is_loading() {
        warn!("already loading a demo; ignoring {}", path.display());
        return;
    }
    let cache_dir = cfg.0.cache_dir.clone().or_else(default_cache_dir);
    let demo = path.clone();
    let installs = cfg.0.installs.clone();
    let job = std::thread::Builder::new()
        .name("sightline-demo-load".into())
        .spawn(move || {
            let loaded = load_or_parse(&demo, cache_dir.as_deref())?;
            let patch = PatchCheck::compare(
                loaded.timeline.info.patch_version,
                installed_game_patch(&installs),
            );
            Ok((loaded, patch))
        });
    *status = match job {
        Ok(job) => DemoStatus::Loading {
            path,
            started: Instant::now(),
            job: Some(job),
        },
        Err(e) => DemoStatus::Failed {
            path,
            error: format!("could not start the loader thread: {e}"),
        },
    };
}

fn finish_loading(mut commands: Commands, mut status: ResMut<DemoStatus>) {
    let DemoStatus::Loading { path, started, job } = &mut *status else {
        return;
    };
    if !job.as_ref().is_some_and(JoinHandle::is_finished) {
        return;
    }
    let path = path.clone();
    let seconds = started.elapsed().as_secs_f64();
    let result = job.take().expect("checked above").join();
    *status = match result {
        Ok(Ok((loaded, patch))) => {
            let tl = &loaded.timeline;
            info!(
                "demo loaded ({:?}, {seconds:.2}s): map {}, {} Hz, {} frames, {} players",
                loaded.source,
                tl.info.map_name,
                tl.tick_rate().hz(),
                tl.frame_count(),
                tl.players.len()
            );
            if let Some(w) = &loaded.warning {
                warn!("{w}");
            }
            match patch.warning() {
                Some(w) => warn!("{w}"),
                None => info!("demo patch: {patch}"),
            }
            commands.insert_resource(DemoTimeline(Arc::new(loaded.timeline)));
            DemoStatus::Ready {
                path,
                source: loaded.source,
                of: loaded.of,
                seconds,
                warning: loaded.warning,
                patch,
            }
        }
        Ok(Err(e)) => DemoStatus::Failed {
            path,
            error: format!("{e:#}"),
        },
        Err(_) => DemoStatus::Failed {
            path,
            error: "the demo loader panicked".into(),
        },
    };
}
