//! `--screenshot`: save one frame of the window once the demo and map are
//! on screen, then quit. For checking the UI without a person at the screen.

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured, save_to_disk};
use bevy::render::{MainWorld, RenderApp};

use crate::demo::DemoStatus;
use crate::hlae_setup::HlaeSetup;
use crate::map_import::MapImport;
use crate::map_textures::{MapTextures, TextureState};
use crate::player_models::PlayerModels;
use crate::scene::MapStatus;

/// Frames to wait after everything has loaded and every render pipeline has
/// compiled, so the UI has laid out. Pipelines compile in the background, so
/// meshes and egui are missing from the first frames (seconds, in a debug
/// build); without the pipeline check the shot shows only gizmos.
const SETTLE_FRAMES: u32 = 30;

pub struct CapturePlugin(pub PathBuf);

impl Plugin for CapturePlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Capture {
            path: self.0.clone(),
            frames: 0,
            taken: false,
        })
        .init_resource::<PipelinesReady>()
        .add_systems(Last, capture);
        // The pipeline cache lives in the render world; copy its status out
        // during extraction (the pattern from Bevy's loading_screen example).
        app.sub_app_mut(RenderApp)
            .add_systems(ExtractSchedule, update_pipelines_ready);
    }
}

#[derive(Resource, Default)]
struct PipelinesReady(bool);

fn update_pipelines_ready(mut main_world: ResMut<MainWorld>, pipelines: Res<PipelineCache>) {
    if let Some(mut ready) = main_world.get_resource_mut::<PipelinesReady>() {
        ready.0 = pipelines.waiting_pipelines().count() == 0;
    }
}

#[derive(Resource)]
struct Capture {
    path: PathBuf,
    frames: u32,
    taken: bool,
}

fn capture(
    mut commands: Commands,
    mut cap: ResMut<Capture>,
    status: Res<DemoStatus>,
    map: Res<MapStatus>,
    (import, models): (Res<MapImport>, Res<PlayerModels>),
    (textures, hlae): (Res<MapTextures>, Res<HlaeSetup>),
    pipelines: Res<PipelinesReady>,
) {
    if cap.taken {
        return;
    }
    let settled = pipelines.0
        && !status.is_loading()
        && !import.is_running()
        && !models.is_working()
        && !matches!(*map, MapStatus::Loading { .. })
        && textures.state != TextureState::Reading
        && !hlae.is_working();
    if !settled {
        cap.frames = 0;
        return;
    }
    cap.frames += 1;
    if cap.frames < SETTLE_FRAMES {
        return;
    }
    cap.taken = true;
    let path = cap.path.clone();
    info!("saving screenshot to {}", path.display());
    commands
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(path))
        .observe(
            |_: On<ScreenshotCaptured>, mut exit: MessageWriter<AppExit>| {
                exit.write(AppExit::Success);
            },
        );
}
