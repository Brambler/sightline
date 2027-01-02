//! Sightline desktop app.
//!
//! Load a CS2 demo, show players and grenades in a 3D viewport over an
//! optional map glTF, fly a free camera and scrub the demo timeline
//! (Phase 1). Place camera keyframes, preview the path through the path
//! camera, undo/redo, and save and open `.sightline` projects (Phase 2).
//! Export the path as an HLAE campath, record it in CS2 through HLAE and
//! check the recording against the preview, with a debug overlay of tick and
//! pose (Phase 3). Render presets, batch renders and the map importer
//! (Phase 4). The start screen, menus, file dialogs, drag-and-drop and the
//! Settings window (Phase 5). Map textures read from CS2 (Phase 7). Player
//! models in each player's agent, moving with the demo (Phase 8).

// The installer's build has no console window (feature `windowed`).
#![cfg_attr(feature = "windowed", windows_subsystem = "windows")]

mod addons;
mod app_update;
mod asks;
mod bindings;
mod bodies;
mod camera;
mod capture;
mod collision;
mod collision_export;
mod config;
mod cs2;
mod demo;
mod editor;
mod files;
mod folder;
mod follow_aim;
mod guides;
mod hlae_setup;
mod hud_preview;
mod impact;
mod key_gizmo;
mod key_preview;
mod loading;
mod locomotion;
mod log_file;
mod look_test;
mod map_import;
mod map_look;
mod map_mesh;
mod map_textures;
mod markdown;
mod menu;
mod model_textures;
mod names;
mod onboarding;
mod overlay;
mod path_view;
mod playback;
mod player_models;
mod player_pick;
mod preview;
mod project;
mod record;
mod redraw;
mod remote;
mod renderer;
mod reshade_setup;
mod scene;
mod settings;
mod settings_window;
mod skies;
mod splash;
mod start_screen;
#[cfg(test)]
mod test_dir;
mod theme;
mod timeline;
mod ui;
mod wall_check;
mod widgets;
mod window_icon;

use std::process::ExitCode;

use bevy::asset::io::AssetSourceBuilder;
use bevy::prelude::*;
use bevy_egui::EguiPlugin;

use crate::bindings::Bindings;
use crate::config::{Config, USAGE};
use crate::demo::AppConfig;
use crate::project::ProjectFile;

fn main() -> ExitCode {
    let mut args = match folder::begin(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e:#}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let screenshot = args.screenshot.clone();
    let start_args = args.clone();
    let render = args.render;
    let hlae_check = args.hlae_check;
    if args.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut project = match &args.project {
        Some(file) => match ProjectFile::read(file) {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("error: {e:#}");
                return ExitCode::from(2);
            }
        },
        None => None,
    };
    let user = settings::UserSettingsFile::load(settings::default_file());
    // A project that asks for more than its cameras waits for the player's
    // word (`asks`), so nothing it names is used below. A command line that
    // names the work to do is that word.
    let mut question = args
        .project
        .as_deref()
        .zip(project.as_ref())
        .and_then(|(file, p)| asks::Question::about(file, p, &user.settings));
    let unasked = question.take_if(|_| args.names_the_work());
    if question.is_some() {
        args.project = None;
        project = None;
    }
    let cfg = match Config::load(&args, project.as_ref(), &user.settings.paths) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e:#}");
            return ExitCode::from(2);
        }
    };

    if cfg.render && cfg.demo.is_none() {
        eprintln!("error: --render needs a demo (--demo, or a --project that names one)");
        return ExitCode::from(2);
    }
    if (args.test_look || args.test_all_looks) && cfg.demo.is_none() {
        eprintln!("error: --test-look needs a demo (--demo, or a --project that names one)");
        return ExitCode::from(2);
    }

    if args.render_with.is_some() && cfg.demo.is_none() {
        eprintln!("error: --render-with needs a demo (--demo, or a --project that names one)");
        return ExitCode::from(2);
    }

    // The start screen opens when nothing was asked for on the command line.
    let start_screen = args.start_screen
        || (user.settings.show_start_screen
            && cfg.demo.is_none()
            && project.is_none()
            && question.is_none()
            && screenshot.is_none()
            && !cfg.render);

    // The logo animation plays unless the run is unattended or it's turned off.
    let unattended = screenshot.is_some() || render || args.render_with.is_some();
    let splash = !unattended && user.settings.startup_animation && !user.settings.reduce_motion;

    // No loading panel and no missing-map prompt in a screenshot or a headless render.
    let quiet = loading::quiet(unattended, cfg.render, cfg.render_all);

    // `--tour` holds the getting-started tour on one step (never in a render).
    let tour = args.tour.filter(|_| !cfg.render);

    let addons = addons::AddonsPlugin {
        catalog: cfg.addons_catalog.clone(),
        local: cfg.addons_dir.clone(),
        quiet,
    };

    let mut app = App::new();
    // Map glTFs live outside the repo, in a folder the user configures. The
    // "map" asset source must exist before AssetPlugin starts.
    if let Some(dir) = &cfg.map_root {
        let dir = dir.to_string_lossy().into_owned();
        app.register_asset_source("map", AssetSourceBuilder::platform_default(&dir, None));
    }
    // Player models exported from CS2 (Phase 8), the same way.
    if let Some(dir) = &cfg.models_dir {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("can't create the models folder {}: {e}", dir.display());
        }
        let dir = dir.to_string_lossy().into_owned();
        app.register_asset_source(
            player_models::ASSET_SOURCE,
            AssetSourceBuilder::platform_default(&dir, None),
        );
    }
    app.insert_resource(ClearColor(theme::bevy_rgb(theme::VIEWPORT)))
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Sightline".into(),
                        resolution: (1600, 900).into(),
                        ..default()
                    }),
                    // Exit goes through File > Exit, which asks about unsaved changes.
                    close_when_requested: false,
                    ..default()
                })
                // The log also goes to a file, one per run (`log_file`).
                .set(bevy::log::LogPlugin {
                    custom_layer: log_file::layer,
                    ..default()
                }),
        )
        .add_systems(Startup, log_file::report)
        .add_systems(Startup, move || {
            if let Some(q) = &unasked {
                info!("{}", q.not_asked());
            }
        })
        .add_plugins(EguiPlugin::default())
        .insert_resource(AppConfig(cfg))
        .insert_resource(
            user.settings
                .keys
                .as_ref()
                .map_or_else(Bindings::default, Bindings::from_overrides),
        )
        .insert_resource(user)
        .insert_resource(files::StartArgs(start_args))
        .insert_resource(menu::Windows {
            start_screen: start_screen && args.settings.is_none(),
            settings: args.settings.is_some(),
            settings_page: args.settings.unwrap_or(menu::SettingsPage::Paths),
            workspace: if args.render_workspace || args.render_with.is_some() {
                menu::Workspace::Render
            } else {
                menu::Workspace::Edit
            },
            ..default()
        })
        .insert_resource(editor::StartupProject { project, question })
        .add_plugins((
            demo::DemoPlugin,
            playback::PlaybackPlugin,
            camera::CameraPlugin,
            scene::ScenePlugin,
            ui::UiPlugin {
                camera_grid: args.camera_grid,
            },
            editor::EditorPlugin,
            overlay::OverlayPlugin,
            record::RecordPlugin,
            map_import::MapImportPlugin,
            files::FilesPlugin,
            menu::MenuPlugin,
            start_screen::StartScreenPlugin,
            settings_window::SettingsWindowPlugin,
        ))
        .add_plugins((
            loading::LoadingPlugin { quiet },
            map_textures::MapTexturesPlugin,
            model_textures::ModelTexturesPlugin,
            player_models::PlayerModelsPlugin,
            hlae_setup::HlaeSetupPlugin {
                check_now: hlae_check,
            },
            window_icon::WindowIconPlugin,
            bodies::BodiesPlugin,
            skies::SkiesPlugin,
            key_preview::KeyPreviewPlugin,
            splash::SplashPlugin { show: splash },
            onboarding::OnboardingPlugin { start: tour },
            redraw::RedrawPlugin {
                enabled: screenshot.is_none() && !render,
            },
            app_update::AppUpdatePlugin {
                enabled: !unattended,
            },
            collision_export::CollisionExportPlugin,
            wall_check::WallCheckPlugin {
                quiet: screenshot.is_some() || render,
            },
        ));
    app.add_plugins((
        guides::GuidesPlugin,
        names::NamesPlugin,
        player_pick::PlayerPickPlugin,
        reshade_setup::ReShadeSetupPlugin,
        addons,
    ));
    let programs = app.world().resource::<addons::LiveAddons>().0.clone();
    app.add_plugins(remote::RemotePlugin {
        enabled: !unattended,
        programs: remote::RemotePrograms(programs),
    });
    app.add_plugins(look_test::LookTestPlugin {
        at_start: if args.test_all_looks {
            Some(record::RenderScope::Queued)
        } else if args.test_look {
            Some(record::RenderScope::Selected)
        } else {
            None
        },
    });
    app.add_plugins(preview::PreviewPlugin {
        quiet: screenshot.is_some() || render,
        play_at_start: args.play_in_cs2,
    });
    app.add_plugins(renderer::RendererPlugin {
        at_start: args.render_with.clone(),
        quiet: screenshot.is_some() || render,
    });
    if let Some(path) = screenshot {
        app.add_plugins(capture::CapturePlugin(path));
    }
    if render {
        app.add_plugins(record::HeadlessRenderPlugin);
    }
    match app.run() {
        AppExit::Success => ExitCode::SUCCESS,
        AppExit::Error(code) => ExitCode::from(code.get()),
    }
}
