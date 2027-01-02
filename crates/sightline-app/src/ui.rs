//! egui panels, top to bottom: the menu bar and status bar (`menu`), the
//! toolbar (play controls, readout, Free/Path switch, export and render),
//! the timeline, the outliner (left) and the tabbed properties panel
//! (right). The viewport is whatever space is left in the middle. Files are
//! opened and saved through `files::AppCommand` (menus, shortcuts, the start
//! screen and drag-and-drop), never by typed paths.

pub(crate) mod angles;
mod highlights;
pub(crate) mod schedule;
mod shot_tools;

use std::borrow::Cow;
use std::path::PathBuf;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::{Color32, LayerId, Rect, Sense, Stroke, UiBuilder, vec2};
use sightline_core::crosshair::{GAP_RANGE, MAX_THICKNESS, Outline, Style};
use sightline_core::grade::{
    BRIGHTNESS_RANGE, CONTRAST_RANGE, ColourGrade, LUT_EXTENSIONS, SATURATION_RANGE, lut_extension,
};
use sightline_core::interp::{DoubleInterp, QuatInterp};
use sightline_core::pov::FRAMINGS;
use sightline_core::preset_link::{Link, Place, Waiting, waiting};
use sightline_core::visuals::{
    BLACK_SKY, DEFAULT_FIXED_EXPOSURE, DOF_FOCUS_RANGE, DepthOfField, EXPOSURE_RANGE, Exposure,
    Hand, MAX_VIEWMODEL_FOV, Radar, Sky, TakeKind, VisualPreset, VisualSettings, Visuals, sky_name,
};
use sightline_core::{
    CameraKey, CameraPath, Crosshair, CrosshairChoice, FollowCamera, FollowLook, PovShot, Tick,
    TickRate,
};
use sightline_demo::{LoadSource, PlayerPose, RoundSpan, Team, Timeline};
use sightline_hlae::cmdline::{MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH};
use sightline_hlae::output::{
    FramesVideo, MP4_CRF_RANGE, MP4_QUALITY_LEVELS, RenderFormat, batch_frames, estimate_bytes,
    mp4_quality_label,
};
use sightline_hlae::render::{
    BatchReport, Commands, HudMode, RenderSettings, RenderState, ShotResult, look,
};

use crate::bindings::{Action, Bindings};
use crate::camera::{FlyCam, MAX_SPEED, MIN_SPEED, PathView, ViewMode, ViewportRect};
use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::{self, Invoke, Notice, PathPreview, ProjectState, Selection, Smoothing};
use crate::files::{AppCommand, PickFor};
use crate::key_gizmo::{GizmoMode, KeyGizmo};
use crate::map_import::{MEMORY_CAP, MapImport, gib};
use crate::map_textures::{MapTextures, TextureState};
use crate::menu::{Chip, MenuCtx, SettingsPage, Shell, Windows, Workspace};
use crate::onboarding;
use crate::overlay::DebugOverlay;
use crate::playback::{Playback, SPEEDS, round_live_start};
use crate::player_models::{ModelsState, PlayerModels};
use crate::project::preset_update::{Ask, Source};
use crate::project::{Document, History, Item};
use crate::record::{
    ExportCampath, GuardStage, PastRender, Recorder, RenderAsk, RenderEnv, RenderScope,
    RenderStage, StartRender, guard_line, report_lines, shot_verdict,
};
use crate::scene::{MapStatus, SceneView};
use crate::settings::UserSettingsFile;
use crate::skies::{self, SkyList, SkyState};
use crate::start_screen::DemoScan;
use crate::theme;
use crate::widgets;

pub struct UiPlugin {
    pub camera_grid: bool,
}

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(angles::AnglesPlugin(self.camera_grid))
            .init_resource::<UiState>()
            .init_resource::<schedule::Sequence>()
            .add_systems(
                Update,
                (
                    schedule::check_input
                        .after(crate::playback::hotkeys)
                        .before(crate::playback::advance_clock),
                    schedule::advance
                        .after(crate::playback::advance_clock)
                        .after(editor::settle_history)
                        .before(editor::watch_selected_shot),
                ),
            )
            .add_systems(EguiPrimaryContextPass, ui.in_set(UiPass));
    }
}

/// The main UI system's set: overlays that paint after the panels (names
/// over players, the player menu) run `.after(UiPass)`.
#[derive(bevy::ecs::schedule::SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct UiPass;

#[derive(Resource, Default)]
struct UiState {
    themed: bool,
    poses: Vec<PlayerPose>,
    timeline: crate::timeline::TimelineView,
    /// The timeline's height while its top edge is dragged.
    timeline_drag: Option<f32>,
    left: LeftTab,
    /// The Highlights tab's moments and filters.
    highlights: highlights::HighlightsTab,
    /// The past render whose report window is open (by when it ended).
    report: Option<std::time::Instant>,
    /// The newest past render already seen, so a new one opens its report.
    seen_past: Option<std::time::Instant>,
    /// The Edit workspace's view (Free/Path and the watched player), kept
    /// while the Render workspace looks through the queue.
    edit_view: Option<(bool, Option<u16>)>,
    /// The queue item (selected shot, active path) the Render workspace
    /// last moved the playhead into.
    render_item: Option<(Option<usize>, usize)>,
}

/// The editor's resources, bundled to stay under Bevy's parameter limit.
#[derive(SystemParam)]
pub struct Editor<'w> {
    pub doc: ResMut<'w, Document>,
    pub history: ResMut<'w, History>,
    pub sel: ResMut<'w, Selection>,
    pub project: ResMut<'w, ProjectState>,
    pub view: ResMut<'w, PathView>,
    pub preview: Res<'w, PathPreview>,
    pub hover: Res<'w, crate::editor::CurveHover>,
    pub key_preview: ResMut<'w, crate::key_preview::KeyPreview>,
    angles: ResMut<'w, angles::Angles>,
    sequence: ResMut<'w, schedule::Sequence>,
    pub clip: ResMut<'w, crate::editor::Clipboard>,
    pub wall: ResMut<'w, crate::wall_check::WallCheck>,
    pub impacts: ResMut<'w, crate::impact::Impacts>,
}

/// The Render tab's resources.
#[derive(SystemParam)]
pub struct Recording<'w> {
    pub rec: Res<'w, Recorder>,
    pub user: ResMut<'w, UserSettingsFile>,
    pub overlay: ResMut<'w, DebugOverlay>,
    pub export: MessageWriter<'w, ExportCampath>,
    pub start: MessageWriter<'w, StartRender>,
    pub env: ResMut<'w, RenderEnv>,
    pub ask: ResMut<'w, RenderAsk>,
    /// The game's skies, for the World card.
    pub skies: Res<'w, SkyList>,
    /// The loading panel and the missing-map prompt.
    pub loading: crate::loading::LoadingParams<'w>,
    /// Play in CS2.
    pub preview: ResMut<'w, crate::preview::Preview>,
    /// Captured bodies, for a follow shot's card.
    pub bodies: Res<'w, crate::bodies::DemoBodies>,
    /// Test look's tests and viewer (research §34).
    pub tests: ResMut<'w, crate::look_test::LookTests>,
    /// Rendering with an add-on instead (research §38).
    pub renderers: ResMut<'w, crate::renderer::Renderers>,
}

impl Recording<'_> {
    /// Start a render of `scope`, first showing the recording options
    /// unless the user turned that off.
    pub fn request(&mut self, scope: RenderScope) {
        if self.user.settings.ask_before_render {
            self.ask.0 = Some(scope);
        } else {
            self.start.write(StartRender { scope, test: false });
        }
    }
}

pub const PASS: Color32 = theme::OK;
pub const ERROR: Color32 = theme::ERROR;
pub const WARN: Color32 = theme::WARN;

/// Which render actions are possible now, shared by the Render tab, the
/// Render menu and the toolbar.
pub struct RenderGates {
    /// Export campath (an active path exists).
    pub export: bool,
    /// Render the selected POV shot, else the active path.
    pub one: bool,
    /// `one` is a POV shot.
    pub shot: bool,
    /// Render the queue (at least one ticked, every ticked path renderable).
    pub queue: bool,
    /// How many shots the queue renders.
    pub queued: usize,
    /// Why rendering the selected shot is off, if it is.
    pub why: Option<String>,
    /// Why rendering the queue is off, if it is.
    pub queue_why: Option<String>,
}

pub fn render_gates(rate: TickRate, demo_ready: bool, ed: &Editor, rec: &Recording) -> RenderGates {
    let busy = rec.rec.busy();
    let valid = ed.doc.render.validate();
    let path = ed.sel.active(&ed.doc);
    let shot = ed.sel.active_shot(&ed.doc).is_some();
    let can_eval = shot || path.is_some_and(|p| p.evaluator(rate).is_some());
    let paths: Vec<_> = ed.doc.paths.iter().filter(|p| !p.left_out).collect();
    let queued = paths.len() + ed.doc.shots.iter().filter(|s| !s.left_out).count();
    let queue_eval = paths.iter().all(|p| p.evaluator(rate).is_some());
    let at_work = rec.renderers.at_work();
    let can_start = demo_ready && !busy && at_work.is_none() && valid.is_ok();
    let blocked = if !demo_ready {
        Some("Open a demo to render.".to_owned())
    } else if busy {
        Some("A render is running.".to_owned())
    } else if let Some(label) = at_work {
        Some(format!("{label} is rendering."))
    } else if let Err(e) = &valid {
        Some(format!("{e:#}"))
    } else {
        None
    };
    let why = blocked.clone().or_else(|| {
        (!can_eval).then(|| match path {
            Some(p) => format!(
                "The active path needs {} keys with this smoothing.",
                editor::keys_needed(p)
            ),
            None => "Select a path or shot first.".to_owned(),
        })
    });
    let queue_why = blocked.or_else(|| {
        if queued == 0 {
            Some("Check a path or shot in the queue.".to_owned())
        } else if !queue_eval {
            Some("Every ticked path needs enough keys to render.".to_owned())
        } else {
            None
        }
    });
    RenderGates {
        export: path.is_some(),
        one: can_start && can_eval,
        shot,
        queue: can_start && queued > 0 && queue_eval,
        queued,
        why,
        queue_why,
    }
}

/// `m:ss.ss` for a duration in seconds (negative shows a minus sign).
pub fn fmt_time(seconds: f64) -> String {
    let sign = if seconds < 0.0 { "-" } else { "" };
    let s = seconds.abs();
    let m = (s / 60.0).floor();
    format!("{sign}{m}:{:05.2}", s - m * 60.0)
}

/// Match the transport clock even when the first demo tick isn't zero.
fn shot_time(tl: Option<&Timeline>, rate: TickRate, tick: Tick) -> String {
    let origin = tl.and_then(Timeline::tick_range).map_or(0.0, |(t, _)| t.0);
    fmt_time(rate.seconds(tick - origin))
}

/// A rough time left, rounded up: "about 40 s left", "about 3 min left",
/// "about 1 h 5 min left".
pub fn fmt_left(seconds: f64) -> String {
    let s = seconds.max(0.0).ceil() as u64;
    if s < 60 {
        // To 5 s, so it doesn't tick like a clock.
        return format!("about {} s left", s.div_ceil(5).max(1) * 5);
    }
    let m = s.div_ceil(60);
    if m < 60 {
        format!("about {m} min left")
    } else {
        format!("about {} h {} min left", m / 60, m % 60)
    }
}

/// What the path camera toggle says, and whether it's good news.
pub fn preview_text(p: &PathPreview, add_key: &str) -> Option<(String, bool)> {
    Some(match p {
        PathPreview::Off => return None,
        PathPreview::NoDemo => ("Load a demo to preview a path.".to_owned(), false),
        PathPreview::NoPath => (
            format!("No camera path yet. Press {add_key} to add a keyframe."),
            false,
        ),
        PathPreview::NeedsKeys { have, need } => (
            format!("The path needs {need} keyframes ({have} so far)."),
            false,
        ),
        PathPreview::OutsideRange => (
            "The playhead is outside the path (turn on Hold to clamp).".to_owned(),
            false,
        ),
        PathPreview::Showing => ("Looking through the path camera.".to_owned(), true),
        PathPreview::Watching => ("Looking through a player's eyes.".to_owned(), true),
        PathPreview::NotAlive => ("That player isn't alive at the playhead.".to_owned(), false),
    })
}

pub(crate) fn round_at(rounds: &[RoundSpan], tick: f64) -> Option<&RoundSpan> {
    rounds.iter().rev().find(|r| {
        let start = r.start_tick.unwrap_or(r.end_tick);
        f64::from(start) <= tick
    })
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn ui(
    mut contexts: EguiContexts,
    mut state: ResMut<UiState>,
    cfg: Res<AppConfig>,
    status: Res<DemoStatus>,
    demo: Option<Res<DemoTimeline>>,
    map: Res<MapStatus>,
    bindings: Res<Bindings>,
    mut playback: ResMut<Playback>,
    mut viewport: ResMut<ViewportRect>,
    mut shell: Shell,
    mut cam: Single<&mut FlyCam>,
    mut scene_view: ResMut<SceneView>,
    (textures, models, scan, mut gizmo): (
        Res<MapTextures>,
        Res<PlayerModels>,
        Res<DemoScan>,
        ResMut<KeyGizmo>,
    ),
    mut import: ResMut<MapImport>,
    mut ed: Editor,
    mut rec: Recording,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    skies::share(&ctx, &rec.skies);
    crate::bodies::share(&ctx, &rec.bodies);
    if let Some((id, path)) = shell.windows.picked_lut.take() {
        ctx.data_mut(|d| d.insert_temp(lut_picked_id(&id), path));
    }
    if !state.themed {
        // New fonts take effect from the next pass, and the SemiBold family
        // panics until then, so this pass draws nothing.
        theme::apply(&ctx);
        state.themed = true;
        return Ok(());
    }
    theme::set_motion(&ctx, !rec.user.settings.reduce_motion);
    let scale = rec.user.settings.ui_scale.clamp(0.5, 3.0);
    if (ctx.zoom_factor() - scale).abs() > f32::EPSILON {
        ctx.set_zoom_factor(scale);
    }
    let state = &mut *state;
    let tl = demo.as_ref().map(|d| d.0.as_ref());
    if demo.as_ref().is_some_and(|d| d.is_changed()) {
        shell.windows.focus = false;
        shell.windows.selected_only = false;
        state.highlights.clear();
        state.left = LeftTab::Shots;
        ed.project.trial = None;
    }
    if let Some(tl) = tl {
        tl.players_at(playback.tick, &mut state.poses);
    } else {
        state.poses.clear();
    }
    let ed = &mut ed;
    crate::menu::take_notice(&mut ed.project, &mut shell.toasts);
    let loading_steps = {
        let src = crate::loading::Sources {
            status: &status,
            map: &map,
            cfg: &cfg.0,
            tl,
            textures: &textures,
            models: &models,
            model_tex: &rec.loading.model_textures,
            tour_step: rec.loading.tour.step,
            textures_on: scene_view.textures,
            missing_map: rec.user.settings.missing_map,
        };
        crate::loading::compute(&src, &import, &mut rec.loading.state)
    };

    let mut root = egui::Ui::new(
        ctx.clone(),
        "sightline-root".into(),
        UiBuilder::new()
            .layer_id(LayerId::background())
            .max_rect(ctx.viewport_rect()),
    );

    egui::Panel::top("menu").show(&mut root, |ui| {
        let mut m = MenuCtx {
            shell: &mut shell,
            ed,
            rec: &mut rec,
            bindings: &bindings,
            scene_view: &mut scene_view,
            import: &mut import,
            cfg: &cfg,
            map: &map,
            tl,
            playback: &playback,
            cam: &mut cam,
        };
        crate::menu::menu_bar(ui, &mut m);
    });
    egui::Panel::top("toolbar").show(&mut root, |ui| {
        let free = !shell.dialogs.busy();
        toolbar(
            ui,
            tl,
            &bindings,
            free,
            ed,
            &mut rec,
            &mut shell.windows,
            &mut shell.commands,
            &mut shell.invoke,
        );
        if !shell.windows.rendering() {
            let ready =
                matches!(*status, DemoStatus::Ready { .. }) && ed.project.pending_view.is_none();
            shot_tools::tools(
                ui,
                ed,
                tl.filter(|_| ready),
                &mut playback,
                &mut shell.windows.focus,
                &mut state.left,
            );
        }
    });
    crate::preview::panel(&mut root, &mut rec.preview);
    egui::Panel::bottom("status").show(&mut root, |ui| {
        ui.horizontal(|ui| {
            status_chips(
                ui,
                tl,
                (&status, &models),
                (&map, &mut scene_view, &textures),
                &cfg,
                &mut import,
                &scan,
                &mut shell.windows,
            );
            crate::loading::chip(ui, &loading_steps, &mut rec.loading.state);
            crate::menu::status_bar(
                ui,
                tl,
                &playback,
                &import,
                (&rec.rec.stage(), rec.rec.test),
                shell.memory.bytes(),
            );
        });
    });
    ed.sequence
        .workspace(shell.windows.rendering(), &mut playback);
    let focused = shell.windows.focus && !shell.windows.rendering();
    if !shell.windows.rendering() && !focused && tl.is_some() {
        egui::Panel::bottom("destination")
            .resizable(false)
            .show(&mut root, |ui| {
                shot_tools::destination(ui, &cfg, &ed.doc, &mut shell.commands);
            });
    }
    // When a short exact-size bottom panel overflows, egui can move its
    // reported top down past the actual transport. Don't paint the camera
    // strip or inset on top of the playback buttons in that space.
    let mut transport_top = f32::INFINITY;
    if shell.windows.timeline && !focused {
        // The height the top edge was dragged to (this drag, else the saved
        // one), clamped to the window; none = fit the content.
        let window = ctx.content_rect().height();
        let height = timeline_height(
            state.timeline_drag.or(rec.user.settings.timeline_height),
            window,
            root.available_height(),
            shell.windows.rendering(),
        );
        let mut panel = egui::Panel::bottom("timeline").resizable(false);
        if let Some(h) = height.filter(|_| tl.is_some()) {
            panel = panel.exact_size(h);
        }
        let shown = panel.show(&mut root, |ui| {
            transport_top = ui.cursor().min.y;
            crate::timeline::timeline_panel(
                ui,
                tl,
                &mut playback,
                &bindings,
                &mut shell.invoke,
                ed,
                &cam,
                &mut state.timeline,
                height.is_some(),
            )
        });
        if tl.is_some() {
            timeline_edge(&ctx, &root, shown.response.rect, window, state, &mut rec);
        }
    }
    let rendering = shell.windows.rendering();
    render_view(
        &mut state.edit_view,
        &mut state.render_item,
        rendering,
        tl,
        &mut playback,
        ed,
    );
    if let Some(newest) = rec.rec.past.first().map(|p| p.ended)
        && state.seen_past != Some(newest)
    {
        // A render just ended: open its report.
        state.report = Some(newest);
        state.seen_past = Some(newest);
    }
    if rendering && shell.windows.outliner {
        egui::Panel::left("render-queue")
            .resizable(true)
            .default_size(240.0)
            .min_size(220.0)
            .show(&mut root, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    render_queue(ui, tl, &mut playback, ed, &rec.rec.past, &mut state.report);
                    section(ui, "LOOK TESTS", &rec.tests.tests.len().to_string());
                    crate::look_test::list(ui, &mut rec.tests, rec.rec.busy());
                    if rec.renderers.on() {
                        let title =
                            format!("RENDERS WITH {}", rec.renderers.label().to_uppercase());
                        let n = crate::renderer::panel::count(&rec.renderers);
                        section(ui, &title, &n.to_string());
                        crate::renderer::panel::list(ui, &mut rec.renderers);
                    }
                });
            });
    } else if !focused && shell.windows.outliner {
        egui::Panel::left("outliner")
            .resizable(true)
            .default_size(240.0)
            .min_size(220.0)
            .show(&mut root, |ui| {
                outliner(
                    ui,
                    tl,
                    &state.poses,
                    (&mut state.left, &mut state.highlights),
                    &mut playback,
                    &mut cam,
                    &bindings,
                    rec.preview.view(),
                    ed,
                )
            });
    }
    if let Some(trial) = &ed.project.trial {
        let player = trial
            .current(&ed.sel, &ed.doc)
            .and_then(|shot| editor::player_index(tl?, shot.player));
        if rendering || player.is_none() || ed.view.watch != player {
            ed.project.trial = None;
        }
    }
    if !focused && shell.windows.properties {
        egui::Panel::right("properties")
            .resizable(true)
            .default_size(300.0)
            .min_size(280.0)
            .show(&mut root, |ui| {
                properties(
                    ui,
                    tl,
                    &status,
                    &cfg,
                    &mut cam,
                    &mut playback,
                    &bindings,
                    &mut shell.windows,
                    &mut shell.commands,
                    &mut shell.invoke,
                    ed,
                    &mut rec,
                );
            });
    }

    let mut rest = root.available_rect_before_wrap();
    rest.max.y = rest.max.y.min(transport_top).max(rest.min.y);
    let grid = angles::panel(
        &mut root,
        &mut rest,
        tl.filter(|_| !rendering && !focused),
        playback.tick,
        ed,
        &scene_view.guides,
    );
    if let Some(tl) = tl
        && !grid
        && scene_view.hud
        && let Some(shown) = crate::hud_preview::shown(&ed.doc, &ed.sel, &ed.view, tl)
    {
        let (min, size) = crate::camera::letterbox(
            Vec2::new(rest.min.x, rest.min.y),
            Vec2::new(rest.width(), rest.height()),
            ed.view.frame_aspect(),
        );
        let frame = egui::Rect::from_min_size(egui::pos2(min.x, min.y), egui::vec2(size.x, size.y));
        crate::hud_preview::paint_named(
            &ctx.layer_painter(egui::LayerId::background()),
            frame,
            shown,
            tl,
            playback.tick.0,
            true,
            &ed.doc.names,
        );
    }
    if tl.is_some()
        && !grid
        && let Some(pose) = ed.view.pose
    {
        let (min, size) = crate::camera::letterbox(
            Vec2::new(rest.min.x, rest.min.y),
            Vec2::new(rest.width(), rest.height()),
            ed.view.frame_aspect(),
        );
        let frame = egui::Rect::from_min_size(egui::pos2(min.x, min.y), egui::vec2(size.x, size.y));
        crate::guides::paint(
            &ctx.layer_painter(egui::LayerId::background()),
            frame,
            &scene_view.guides,
            Some(pose),
            false,
        );
    }
    if let Some(_tl) = tl
        && rendering
    {
        render_view_label(&ctx, rest, ed);
    } else if let Some(tl) = tl
        && !grid
        && !focused
    {
        viewport_toolbar(
            &ctx,
            rest,
            tl,
            &playback,
            &bindings,
            &mut gizmo,
            &mut shell.windows,
            &mut shell.invoke,
            (&mut scene_view, &mut cam),
            ed,
        );
        crate::key_preview::panel(
            &ctx,
            rest,
            tl,
            &mut playback,
            &ed.doc,
            &ed.sel,
            &ed.view,
            &mut ed.key_preview,
            scene_view.hud,
            &scene_view.guides,
        );
    }
    // The empty-viewport card is an area like the windows, so it could sit
    // over one of them; it waits until they are closed.
    let window_open = shell.windows.hlae || shell.windows.settings || shell.windows.about;
    if tl.is_none() && !status.is_loading() && shell.hover.0.is_none() && !window_open {
        crate::menu::empty_state(
            &ctx,
            rest,
            &bindings,
            &rec.user.settings.recent,
            !shell.dialogs.busy(),
            &mut shell.commands,
        );
    }
    {
        let src = crate::loading::Sources {
            status: &status,
            map: &map,
            cfg: &cfg.0,
            tl,
            textures: &textures,
            models: &models,
            model_tex: &rec.loading.model_textures,
            tour_step: rec.loading.tour.step,
            textures_on: scene_view.textures,
            missing_map: rec.user.settings.missing_map,
        };
        crate::loading::show(
            &ctx,
            rest,
            &loading_steps,
            &src,
            &mut rec.loading.state,
            &mut import,
            &mut rec.user,
            &mut shell,
        );
    }
    crate::menu::drop_hint(&ctx, &shell.hover, ctx.viewport_rect());
    crate::menu::show_toasts(&ctx, &mut shell.toasts, rest);
    crate::menu::unsaved_prompt(&ctx, &mut shell, &ed.project);
    crate::menu::same_match_prompt(&ctx, &mut shell);
    crate::menu::stop_prompt(&ctx, &mut shell);
    crate::asks::prompt(&ctx, &mut ed.project);
    crate::menu::paste_prompt(&ctx, ed, &mut rec.user, tl, &bindings);
    crate::preview::settings_prompt(&ctx, &mut rec.preview, &mut shell.toasts);
    render_prompt(&ctx, ed, &mut rec);
    report_window(
        &ctx,
        (tl, &status),
        &mut shell.windows,
        &mut playback,
        ed,
        &rec,
        &mut state.report,
    );
    crate::menu::help_windows(&ctx, &mut shell.windows, &bindings);
    // A Look card's Browse… for a LUT (one dialog at a time).
    if let Some(id) = ctx.data_mut(|d| d.remove_temp::<String>(lut_request_id()))
        && !shell.dialogs.busy()
    {
        shell.commands.write(AppCommand::Pick(PickFor::Lut(id)));
    }

    // After every panel: an inspector writes its shot back when it is drawn.
    if let Some(ask) = ctx
        .data_mut(|d| d.remove_temp::<Option<Ask>>(preset_ask_id()))
        .flatten()
        && let Some(notice) =
            crate::project::preset_update::run(&ask, &mut ed.doc, &mut ed.history, &mut rec.user)
    {
        ed.project.message = Some(notice);
    }

    // egui works in points; the viewport is in logical pixels.
    let zoom = ctx.zoom_factor();
    *viewport = ViewportRect {
        covered: grid,
        min: Vec2::new(rest.min.x, rest.min.y) * zoom,
        max: Vec2::new(rest.max.x, rest.max.y) * zoom,
    };
    Ok(())
}

/// An accent ring that grows out of `rect` and fades, once a second, while
/// a render runs (the toolbar's Render button).
fn pulse(ui: &egui::Ui, rect: Rect) {
    // Reduce motion: a still outline at the ring's starting size.
    let t = if theme::motion(ui.ctx()) {
        (ui.input(|i| i.time) / theme::BREATHE_PERIOD).fract() as f32
    } else {
        0.0
    };
    let grow = 1.0 + 6.0 * t;
    let alpha = (160.0 * (1.0 - t)) as u8;
    ui.painter().rect_stroke(
        rect.expand(grow),
        6.0 + grow,
        Stroke::new(1.5, theme::tint(theme::ACCENT, alpha)),
        egui::StrokeKind::Outside,
    );
    if theme::motion(ui.ctx()) {
        crate::redraw::animate_slowly(ui.ctx());
    }
}

/// File and edit actions with their shortcuts in the tooltips, then
/// Record… (pulsing while a render runs) on the right.
#[allow(clippy::too_many_arguments)]
fn toolbar(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    bindings: &Bindings,
    free: bool,
    ed: &mut Editor,
    rec: &mut Recording,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    invoke: &mut MessageWriter<Invoke>,
) {
    let tip = |what: &str, a: Action| with_chord(what, &bindings.chords_label(a));
    let button = |text: &str| egui::Button::new(text).min_size(vec2(0.0, theme::BUTTON_HEIGHT));
    ui.add_space(3.0);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(free, button("Library"))
            .on_hover_text("Switch projects or browse demos")
            .clicked()
        {
            windows.start_screen = true;
        }
        for (text, what, action, command) in [
            (
                "Open demo",
                "Open a demo",
                Action::OpenDemo,
                AppCommand::OpenDemoDialog,
            ),
            (
                "Open",
                "Open a project",
                Action::OpenProject,
                AppCommand::OpenProjectDialog,
            ),
            ("Save", "Save the project", Action::Save, AppCommand::Save),
        ] {
            let r = ui
                .add_enabled(free, button(text))
                .on_hover_text(tip(what, action));
            if action == Action::OpenDemo {
                onboarding::anchor(ui.ctx(), onboarding::Anchor::OpenDemo, r.rect);
            }
            if r.clicked() {
                commands.write(command);
            }
        }
        ui.separator();
        let undo = ed.history.can_undo(&ed.doc);
        let redo = ed.history.can_redo(&ed.doc);
        for (text, what, action, enabled) in [
            ("Undo", "Undo", Action::Undo, undo),
            ("Redo", "Redo", Action::Redo, redo),
        ] {
            if ui
                .add_enabled(enabled, button(text))
                .on_hover_text(tip(what, action))
                .on_disabled_hover_text(format!("Nothing to {}", what.to_lowercase()))
                .clicked()
            {
                invoke.write(Invoke(action));
            }
        }
        ui.separator();
        let mut space = windows.workspace;
        if windows.rendering()
            && widgets::segmented(
                ui,
                &mut space,
                &[
                    (
                        Workspace::Edit,
                        "Edit",
                        "Edit paths and shots, and preview the camera",
                    ),
                    (
                        Workspace::Render,
                        "Render",
                        "Choose shots, output settings and a renderer",
                    ),
                ],
            )
        {
            match space {
                Workspace::Edit => windows.open_inspector(),
                Workspace::Render => windows.open_render(),
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
            let g = render_gates(rate, tl.is_some(), ed, rec);
            let busy = rec.rec.busy();
            // In Render the panel has Start; the toolbar only shows progress.
            if busy || !windows.rendering() {
                let caption = if busy {
                    "Rendering…".to_owned()
                } else {
                    format!("Record…  ·  {} queued", g.queued)
                };
                let r = theme::primary_button(ui, caption).on_hover_text(if busy {
                    "A render is running: open the Render workspace to follow it"
                } else {
                    "Choose what to record and where to save it. This does not start recording."
                });
                if busy {
                    pulse(ui, r.rect);
                }
                onboarding::anchor(ui.ctx(), onboarding::Anchor::RenderButton, r.rect);
                if r.clicked() {
                    windows.open_render();
                }
            }
            let others = if busy {
                Some("A render is running")
            } else if rec.bodies.lock().capturing.is_some() {
                Some("Capturing a body in CS2")
            } else {
                None
            };
            let blocker =
                crate::preview::play_blocker(tl.is_some(), &ed.doc, &ed.sel, rate, others);
            crate::preview::toolbar_buttons(ui, &mut rec.preview, blocker);
        });
    });
    ui.add_space(3.0);
}

/// A saved height from a larger window must not cover the inspector or viewport.
/// Limit automatic sizing only on short windows, without changing the saved value.
/// The Render workspace keeps more above it: its column's buttons never scroll.
fn timeline_height(
    saved: Option<f32>,
    window: f32,
    available: f32,
    rendering: bool,
) -> Option<f32> {
    let above = if rendering { 420. } else { 220. };
    let limit = (available - above).max(crate::timeline::MIN_HEIGHT);
    match crate::timeline::clamp_height(saved, window) {
        Some(h) => Some(h.min(limit)),
        None if limit < 290. => Some(limit),
        None => None,
    }
}

fn key_action(ed: &Editor, tick: Tick) -> (&'static str, &'static str) {
    if ed.sel.active(&ed.doc).is_some_and(|p| {
        p.keys()
            .binary_search_by_key(&tick.round(), |k| k.tick.round())
            .is_ok()
    }) {
        (
            "Update key",
            "Replace the key at the playhead with the current view",
        )
    } else {
        ("Add key", "Add a key at the playhead from the current view")
    }
}

/// The centred transport: round and tick steps, play, the keyframe
/// navigator, the readout and the speed.
pub(crate) fn transport(
    ui: &mut egui::Ui,
    tl: &Timeline,
    (lo, hi): (Tick, Tick),
    playback: &mut Playback,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
) {
    use widgets::Icon;
    let tip = |what: &str, a: Action| with_chord(what, &bindings.chords_label(a));
    // Centred on last frame's width (egui lays out in one pass).
    let id = ui.id().with("transport-width");
    let width = ui.data(|d| d.get_temp::<f32>(id)).unwrap_or(0.0);
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
        let r = ui.scope(|ui| {
            let rate = tl.tick_rate();
            let neighbours = schedule::neighbours(&ed.doc, &ed.sel);
            let skip = |ui: &mut egui::Ui,
                        forward: bool,
                        playback: &mut Playback,
                        ed: &mut Editor| {
                let (icon, direction, action) = if forward {
                    (Icon::SkipForward, "Next", Action::NextRound)
                } else {
                    (Icon::SkipBack, "Previous", Action::PrevRound)
                };
                if let Some((prev, next)) = neighbours {
                    let item = if forward { next } else { prev };
                    if widgets::icon_button(ui, icon, item.is_some(), &format!("{direction} shot"))
                        .clicked()
                        && let Some(item) = item
                    {
                        item.open(Some(tl), playback, ed);
                    }
                } else {
                    let tick =
                        crate::playback::round_jump(&tl.rounds, playback.tick, forward, (lo, hi));
                    if widgets::icon_button(
                        ui,
                        icon,
                        tick.is_some(),
                        &tip(&format!("{direction} round (end of freeze time)"), action),
                    )
                    .clicked()
                        && let Some(tick) = tick
                    {
                        playback.tick = tick;
                    }
                }
            };
            skip(ui, false, playback, ed);
            if widgets::icon_button(
                ui,
                Icon::StepBack,
                true,
                &tip("Back 1 tick", Action::TickBack),
            )
            .clicked()
            {
                playback.playing = false;
                playback.tick = crate::playback::step_ticks(playback.tick, -1, (lo, hi));
            }
            let (icon, what) = if playback.playing {
                (Icon::Pause, "Pause")
            } else {
                (Icon::Play, "Play")
            };
            if widgets::icon_button(ui, icon, true, &tip(what, Action::PlayPause)).clicked() {
                if !playback.playing && playback.tick.0 >= hi.0 {
                    playback.tick = lo;
                }
                playback.playing = !playback.playing;
            }
            if widgets::icon_button(
                ui,
                Icon::StepForward,
                true,
                &tip("Forward 1 tick", Action::TickForward),
            )
            .clicked()
            {
                playback.playing = false;
                playback.tick = crate::playback::step_ticks(playback.tick, 1, (lo, hi));
            }
            skip(ui, true, playback, ed);
            if neighbours.is_some() {
                schedule::button(ui, tl, playback, ed);
            }
            ui.separator();
            // Keyframe navigator: previous key, add at the playhead, next key.
            let neighbour = |forward: bool| {
                let p = ed.sel.active(&ed.doc)?;
                let i = editor::neighbour_key(p, playback.tick, forward)?;
                Some((i, p.keys()[i].tick))
            };
            let (prev_key, next_key) = (neighbour(false), neighbour(true));
            let mut go = None;
            if widgets::icon_button(ui, Icon::KeyBack, prev_key.is_some(), "Previous keyframe")
                .clicked()
            {
                go = prev_key;
            }
            let (label, help) = key_action(ed, playback.tick);
            if ui
                .add(egui::Button::new(label).min_size(vec2(0.0, theme::BUTTON_HEIGHT)))
                .on_hover_text(tip(help, Action::AddKeyframe))
                .clicked()
            {
                invoke.write(Invoke(Action::AddKeyframe));
            }
            if widgets::icon_button(ui, Icon::KeyForward, next_key.is_some(), "Next keyframe")
                .clicked()
            {
                go = next_key;
            }
            if let Some((i, t)) = go {
                playback.playing = false;
                playback.tick = Tick::new(t.0.clamp(lo.0, hi.0));
                let path = ed.sel.path;
                ed.sel.select_only(path, i);
            }
            ui.separator();
            let round = round_at(&tl.rounds, playback.tick.0)
                .map_or_else(|| "round –".to_owned(), |r| format!("round {}", r.num));
            ui.monospace(format!(
                "{round} · {} / {} · tick {:.2}",
                fmt_time(rate.seconds(playback.tick - lo.0)),
                fmt_time(rate.seconds(hi - lo.0)),
                playback.tick.0
            ))
            .on_hover_text(format!("Last tick {}", hi.0));
            egui::ComboBox::from_id_salt("speed")
                .selected_text(format!("{}×", playback.speed))
                .width(64.0)
                .show_ui(ui, |ui| {
                    for s in SPEEDS {
                        ui.selectable_value(&mut playback.speed, s, format!("{s}×"));
                    }
                })
                .response
                .on_hover_text("Playback speed");
        });
        let w = r.response.rect.width();
        ui.data_mut(|d| d.insert_temp(id, w));
    });
}

/// The toolbar floating over the top-left of the viewport (Free/Path, Add
/// key, gizmo mode, Controls) and the hint under it.
#[allow(clippy::too_many_arguments)]
fn viewport_toolbar(
    ctx: &egui::Context,
    rest: Rect,
    tl: &Timeline,
    playback: &Playback,
    bindings: &Bindings,
    gizmo: &mut KeyGizmo,
    windows: &mut Windows,
    invoke: &mut MessageWriter<Invoke>,
    (scene_view, cam): (&mut SceneView, &mut FlyCam),
    ed: &mut Editor,
) {
    onboarding::anchor(ctx, onboarding::Anchor::Viewport, rest);
    let chord = |a: Action| bindings.chords_label(a);
    let toggle = chord(Action::ToggleCamera);
    let add_key = chord(Action::AddKeyframe);
    let free_tip = with_chord("Fly freely", &toggle);
    let path_tip = with_chord("Look through the active path", &toggle);
    let players = format!(
        "{} / {}",
        chord(Action::PrevPlayer),
        chord(Action::NextPlayer)
    );
    let player_tip = with_chord(
        "Look through a player's eyes, as a POV shot records them. No weapon or HUD in the preview",
        &players,
    );
    let watched = ed.view.watch.map(|p| {
        let name = crate::names::editor_name(&tl.players, Some(p), &ed.doc.names);
        let steamid = tl.players.get(usize::from(p)).and_then(|pl| pl.steamid);
        (p, name, steamid)
    });
    egui::Area::new("viewport-toolbar".into())
        .order(egui::Order::Middle)
        .fixed_pos(rest.min + vec2(10.0, 10.0))
        .show(ctx, |ui| {
            ui.set_max_width((rest.width() - 20.0).max(200.0));
            egui::Frame::new()
                .fill(theme::tint(theme::S1, 235))
                .stroke(Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
                .corner_radius(8)
                .inner_margin(egui::Margin::same(5))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let mut mode = ed.view.mode();
                        let picked = ui.scope(|ui| {
                            widgets::segmented(
                                ui,
                                &mut mode,
                                &[
                                    (ViewMode::Free, "Free", &free_tip),
                                    (ViewMode::Path, "Path", &path_tip),
                                    (ViewMode::Player, "Player", &player_tip),
                                ],
                            )
                        });
                        onboarding::anchor(ui.ctx(), onboarding::Anchor::ViewMode, picked.response.rect);
                        if picked.inner {
                            match mode {
                                ViewMode::Free => ed.view.set_path(false),
                                ViewMode::Path => ed.view.set_path(true),
                                ViewMode::Player => {
                                    match editor::player_to_watch(
                                        tl,
                                        &ed.doc,
                                        &ed.sel,
                                        None,
                                        playback.tick,
                                    ) {
                                        Some(p) => ed.view.watch_player(p),
                                        None => ed.project.info("Nobody is alive at the playhead."),
                                    }
                                }
                            }
                        }
                        ui.separator();
                        let compact = rest.width() < 760.;
                        if let Some((player, name, steamid)) = &watched {
                            if compact {
                                ui.menu_button("Player…", |ui| {
                                    player_controls(ui, tl, playback, *player, name, *steamid, &players, invoke, ed);
                                });
                            } else {
                                player_controls(ui, tl, playback, *player, name, *steamid, &players, invoke, ed);
                            }
                            ui.separator();
                        }
                        let (label, help) = key_action(ed, playback.tick);
                        let add = theme::primary_button(ui, label).on_hover_text(with_chord(help, &add_key));
                        onboarding::anchor(ui.ctx(), onboarding::Anchor::AddKey, add.rect);
                        if add.clicked() {
                            invoke.write(Invoke(Action::AddKeyframe));
                        }
                        if watched.is_none() {
                            ui.separator();
                            let modes = [
                                (GizmoMode::Move, "Move", "Move the key along X, Y, Z"),
                                (GizmoMode::Turn, "Turn", "Yaw, pitch, roll. Ctrl snaps to 5°"),
                                (GizmoMode::Both, "Both", "Arrows and rings"),
                            ];
                            if compact {
                                ui.menu_button("Gizmo", |ui| {
                                    for (mode, name, tip) in modes {
                                        if ui.selectable_value(&mut gizmo.mode, mode, name).on_hover_text(tip).clicked() {
                                            ui.close();
                                        }
                                    }
                                });
                            } else {
                                widgets::segmented(ui, &mut gizmo.mode, &modes);
                            }
                        }
                        ui.separator();
                        show_menu(ui, scene_view, cam, &chord(Action::ToggleGuides));
                        if theme::big_button(ui, if compact { "?" } else { "? Controls" })
                            .on_hover_text("Mouse and keyboard controls")
                            .clicked()
                        {
                            windows.controls = true;
                        }
                    });
                });
            if (rest.height() < 260. || rest.width() < 680.) && ed.hover.0.is_none()
                && preview_text(&ed.preview, &add_key).is_none_or(|(_, ok)| ok) {
                return;
            }
            let (text, colour) = match preview_text(&ed.preview, &add_key) {
                Some((_, true)) if let Some(trial) = ed.project.trial.as_ref().and_then(|t| t.current(&ed.sel, &ed.doc)) => (
                    format!("Preview only · {}", camera_name(trial.follow)),
                    WARN,
                ),
                Some((_, ok)) if let Some((_, name, _)) = &watched => {
                    if ok && ed.view.follow {
                        (
                            format!(
                                "Following {name}: {}. Try angles in the inspector. {players} change player.",
                                follow_framing(ed)
                            ),
                            theme::egui_rgb(theme::ACCENT),
                        )
                    } else if ok {
                        (
                            format!(
                                "Looking through {name}'s eyes. {players} change player; \
                                 the preview has no weapon or HUD."
                            ),
                            theme::egui_rgb(theme::ACCENT),
                        )
                    } else {
                        (
                            format!("{name} isn't alive at the playhead. {players} change player."),
                            WARN,
                        )
                    }
                }
                _ if let Some(h) = ed.hover.0 => (
                    format!(
                        "Click to add a key at tick {} on this curve; drag to move it.",
                        h.key.tick.0
                    ),
                    theme::egui_rgb(theme::ACCENT),
                ),
                Some((t, true)) => (t, theme::egui_rgb(theme::ACCENT)),
                Some((t, false)) if matches!(*ed.preview, PathPreview::NeedsKeys { .. }) => {
                    (t, WARN.gamma_multiply(theme::breathe(ui)))
                }
                Some((t, false)) => (t, WARN),
                None if ed.sel.key.is_some() => (
                    "Drag an arrow to move the key, a ring to turn it. Ctrl snaps turns to 5°. Ctrl+click a curve to add a key."
                        .to_owned(),
                    theme::egui_rgb(theme::MUTED),
                ),
                None => {
                    let mut t = with_chord(
                        "Right-drag to look, WASD QE to fly, Shift for speed. Add a key",
                        &add_key,
                    );
                    if ed.doc.paths.iter().any(CameraPath::can_eval) {
                        t.push_str("; Ctrl+click a curve to add one on it.");
                    }
                    (t, theme::egui_rgb(theme::MUTED))
                }
            };
            ui.add_space(4.0);
            egui::Frame::new()
                // Nearly solid: over a bright map more shows through than the number says.
                .fill(theme::tint(theme::S0, 250))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.colored_label(colour, text);
                });
        });
}

/// Player view's part of the viewport toolbar: previous / name / next,
/// and Make POV shot from here.
#[allow(clippy::too_many_arguments)]
fn player_controls(
    ui: &mut egui::Ui,
    tl: &Timeline,
    playback: &Playback,
    player: u16,
    name: &str,
    steamid: Option<u64>,
    players: &str,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
) {
    if theme::big_button(ui, "<")
        .on_hover_text(with_chord("Previous living player", players))
        .clicked()
    {
        invoke.write(Invoke(Action::PrevPlayer));
    }
    let life = tl.life_at(player, playback.tick);
    let colour = life.map_or(theme::egui_rgb(theme::MUTED), |l| theme::team_egui(l.team));
    ui.label(egui::RichText::new(name).strong().color(colour));
    if theme::big_button(ui, ">")
        .on_hover_text(with_chord("Next living player", players))
        .clicked()
    {
        invoke.write(Invoke(Action::NextPlayer));
    }
    let alive = life.is_some();
    let why_not = match steamid {
        None => Some("Bots can't be a POV shot: CS2 locks the view by SteamID."),
        Some(_) if !alive => Some("Not alive at the playhead."),
        Some(_) => None,
    };
    let r = ui.add_enabled_ui(why_not.is_none(), |ui| {
        theme::primary_button(ui, "Make POV shot from here")
    });
    let r = match why_not {
        Some(w) => r.inner.on_disabled_hover_text(w),
        None => r.inner.on_hover_text(format!(
            "A shot through these eyes from the playhead, {} s or until they die.",
            editor::SHOT_SECONDS
        )),
    };
    if r.clicked()
        && let Some(id) = steamid
        && let Err(e) = editor::shot_from_here(&mut ed.doc, &mut ed.sel, tl, id, playback.tick)
    {
        ed.project.error(e);
    }
    let r = ui.add_enabled(why_not.is_none(), egui::Button::new("Follow shot"));
    let r = match why_not {
        Some(w) => r.on_disabled_hover_text(w),
        None => r.on_hover_text(format!(
            "A third-person camera that follows this player from the playhead, {} s or until they die. It starts over the shoulder; pick another framing in the shot's Camera card.",
            editor::SHOT_SECONDS
        )),
    };
    if r.clicked()
        && let Some(id) = steamid
        && let Err(e) = editor::follow_from_here(&mut ed.doc, &mut ed.sel, tl, id, playback.tick)
    {
        ed.project.error(e);
    }
}

/// The left panel's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LeftTab {
    /// Camera paths and POV shots: what will be recorded.
    #[default]
    Shots,
    /// The demo: rounds, the round's kills, players.
    Match,
    /// Moments worth filming, found from the kills.
    Highlights,
}

#[allow(clippy::too_many_arguments)]
fn outliner(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    poses: &[PlayerPose],
    (tab, found): (&mut LeftTab, &mut highlights::HighlightsTab),
    playback: &mut Playback,
    cam: &mut FlyCam,
    bindings: &Bindings,
    cs2: &crate::preview::Cs2View,
    ed: &mut Editor,
) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.;
        ui.selectable_value(tab, LeftTab::Shots, "Shots");
        ui.selectable_value(tab, LeftTab::Highlights, "Highlights");
        ui.selectable_value(tab, LeftTab::Match, "Match");
    });
    ui.add_space(2.0);
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt(*tab as u8)
        .auto_shrink([false, false])
        .show(ui, |ui| match (*tab, tl) {
            (LeftTab::Shots, _) => schedule::show(ui, tl, playback, bindings, cs2, ed),
            (LeftTab::Match, Some(tl)) => match_tab(ui, tl, poses, playback, cam, ed),
            (LeftTab::Match, None) => {
                ui.weak("Open a demo to see its rounds, kills and players.");
            }
            (LeftTab::Highlights, Some(tl)) => highlights::tab(ui, tl, playback, ed, found),
            (LeftTab::Highlights, None) => {
                ui.weak("Open a demo to find its highlights.");
            }
        });
}

/// A small muted heading over a group of rows, with an optional note on
/// the right.
fn section(ui: &mut egui::Ui, title: &str, note: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .small()
                .strong()
                .color(theme::egui_rgb(theme::MUTED)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(note)
                    .small()
                    .color(theme::egui_rgb(theme::MUTED)),
            );
        });
    });
}

/// Text in coloured runs, for a list row's main text.
fn runs(ui: &egui::Ui, parts: &[(&str, Color32)]) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    for &(text, color) in parts {
        job.append(text, 0.0, egui::TextFormat::simple(font.clone(), color));
    }
    job
}

/// One clickable list row the panel's width: an optional dot, the main
/// text (cut short with "…" when it doesn't fit) and muted detail on the
/// right. Selected rows get the accent tint.
fn list_row(
    ui: &mut egui::Ui,
    selected: bool,
    dot: Option<Color32>,
    mut main: egui::text::LayoutJob,
    detail: &str,
) -> egui::Response {
    const PAD: f32 = 6.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 4.0, theme::tint(theme::ACCENT, 46));
    } else if resp.hovered() {
        painter.rect_filled(rect, 4.0, theme::egui_rgb(theme::S3));
    }
    let y = rect.center().y;
    let mut x = rect.left() + PAD;
    if let Some(c) = dot {
        painter.circle_filled(egui::pos2(x + 4.0, y), 4.0, c);
        x += 14.0;
    }
    let small = egui::TextStyle::Small.resolve(ui.style());
    let detail = painter.layout_no_wrap(detail.to_owned(), small, theme::egui_rgb(theme::MUTED));
    let right = rect.right() - PAD - detail.size().x;
    painter.galley(
        egui::pos2(right, y - detail.size().y / 2.0),
        detail,
        Color32::PLACEHOLDER,
    );
    main.wrap = egui::text::TextWrapping::truncate_at_width((right - 8.0 - x).max(0.0));
    let main = painter.layout_job(main);
    painter.galley(
        egui::pos2(x, y - main.size().y / 2.0),
        main,
        Color32::PLACEHOLDER,
    );
    resp
}

/// A length in seconds for a list row, e.g. `4.2 s`.
fn seconds_label(s: f64) -> String {
    format!("{s:.1} s")
}

/// A path row's detail: key count and length, e.g. `6 keys · 4.2 s`.
fn path_detail(keys: usize, seconds: f64) -> String {
    let unit = if keys == 1 { "key" } else { "keys" };
    format!("{keys} {unit} · {}", seconds_label(seconds))
}

fn add_shot_menu(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    ed: &mut Editor,
) {
    if ui
        .button("Camera path")
        .on_hover_text("Start an empty path in Free view")
        .clicked()
    {
        editor::new_path(&mut ed.doc, &mut ed.sel);
        ed.view.set_path(false);
        playback.playing = false;
        ui.close();
    }
    let Some(tl) = tl else {
        return;
    };
    let mut picked = None;
    let mut poses = Vec::new();
    tl.players_at(playback.tick, &mut poses);
    for (follow, label, hover) in [
        (false, "+ POV shot of…", "A shot through this player's eyes"),
        (
            true,
            "+ Follow shot of…",
            "A third-person camera that follows this player (over the shoulder, behind, in front, overhead…), from the playhead",
        ),
    ] {
        ui.menu_button(label, |ui| {
            let mut any = false;
            for p in poses.iter().filter(|p| p.alive) {
                let Some(pl) = tl.players.get(usize::from(p.player)) else {
                    continue;
                };
                let Some(id) = pl.steamid else {
                    continue;
                };
                any = true;
                let label = crate::names::editor_name(&tl.players, Some(p.player), &ed.doc.names);
                if ui
                    .button(egui::RichText::new(label).color(theme::team_egui(p.team)))
                    .on_hover_text(format!(
                        "{hover} from the playhead, {} s or until they die.",
                        editor::SHOT_SECONDS
                    ))
                    .clicked()
                {
                    picked = Some((id, follow));
                    ui.close();
                }
            }
            if !any {
                ui.weak("No player with a SteamID is alive at the playhead.");
            }
        });
    }
    if let Some((id, follow)) = picked {
        let add = if follow {
            editor::follow_from_here
        } else {
            editor::shot_from_here
        };
        match add(&mut ed.doc, &mut ed.sel, tl, id, playback.tick) {
            Ok(_) => playback.playing = false,
            Err(e) => ed.project.error(e),
        }
    }
}

/// Rounds won by each side before `tick`: (T, CT).
fn score_at(rounds: &[RoundSpan], tick: f64) -> (usize, usize) {
    let done = rounds.iter().filter(|r| f64::from(r.end_tick) <= tick);
    done.fold((0, 0), |(t, ct), r| match r.winner {
        Team::T => (t + 1, ct),
        Team::Ct => (t, ct + 1),
        Team::None => (t, ct),
    })
}

/// The kills from a round's freeze time to the next round's, with their
/// indices into `kills`.
fn kills_in<'a>(
    kills: &'a [sightline_demo::KillEvent],
    r: &RoundSpan,
) -> impl Iterator<Item = (usize, &'a sightline_demo::KillEvent)> {
    let lo = r.start_tick.unwrap_or(i32::MIN);
    let hi = r.official_end_tick.unwrap_or(i32::MAX);
    kills
        .iter()
        .enumerate()
        .filter(move |(_, k)| (lo..hi).contains(&k.tick))
}

/// The Match and Highlights tabs, for a demo none of whose kills were read
/// (research §36).
const NO_KILLS: &str = "No kills could be read from this demo.";

/// The Match tab: rounds, the playhead round's kills, players by team.
fn match_tab(
    ui: &mut egui::Ui,
    tl: &Timeline,
    poses: &[PlayerPose],
    playback: &mut Playback,
    cam: &mut FlyCam,
    ed: &mut Editor,
) {
    let now = round_at(&tl.rounds, playback.tick.0);
    let (t, ct) = score_at(&tl.rounds, playback.tick.0);
    section(ui, "ROUNDS", &format!("T {t} – {ct} CT"));
    rounds_grid(ui, &tl.rounds, now.map(|r| r.num), playback);

    if let Some(r) = now {
        let kills: Vec<_> = kills_in(&tl.kills, r).collect();
        section(
            ui,
            &format!("ROUND {} KILLS", r.num),
            &kills.len().to_string(),
        );
        if tl.kills.is_empty() {
            ui.weak(NO_KILLS);
        } else if kills.is_empty() {
            ui.weak("No kills this round.");
        }
        let rate = tl.tick_rate();
        let live = round_live_start(r);
        let muted = theme::egui_rgb(theme::MUTED);
        let names = ed.doc.names.clone();
        let name = |i: Option<u16>, none: &'static str| {
            if i.is_some_and(|i| tl.players.get(usize::from(i)).is_some()) {
                crate::names::editor_name(&tl.players, i, &names)
            } else {
                none.to_owned()
            }
        };
        let mut pov = None;
        for (k, kill) in kills {
            let ahead = f64::from(kill.tick) > playback.tick.0;
            let fade = |c: Color32| if ahead { c.gamma_multiply(0.5) } else { c };
            let time = fmt_time(rate.seconds(Tick::from_int(kill.tick) - live.0).max(0.0));
            let job = runs(
                ui,
                &[
                    (&format!("{time}  "), fade(muted)),
                    (
                        &name(kill.attacker, "World"),
                        fade(theme::team_egui(kill.attacker_team)),
                    ),
                    ("  ›  ", fade(muted)),
                    (
                        &name(kill.victim, "?"),
                        fade(theme::team_egui(kill.victim_team)),
                    ),
                ],
            );
            let detail = if kill.headshot { "HS" } else { "" };
            let r = list_row(ui, false, None, job, detail).on_hover_text(format!(
                "{}. Click to jump there; right-click for a POV shot.",
                crate::timeline::kill_line(kill, &tl.players, &ed.doc.names)
            ));
            if r.clicked() {
                playback.playing = false;
                playback.tick = Tick::from_int(kill.tick);
            }
            r.context_menu(|ui| {
                let killer = kill.attacker.and_then(|a| tl.players.get(usize::from(a)));
                let why_not = match killer {
                    None => Some("No player made this kill."),
                    Some(p) if p.steamid.is_none() => {
                        Some("Bots can't be a POV shot: CS2 locks the view by SteamID.")
                    }
                    Some(_) => None,
                };
                let b = ui.add_enabled(why_not.is_none(), egui::Button::new("POV of this kill"));
                let b = match why_not {
                    Some(w) => b.on_disabled_hover_text(w),
                    None => b.on_hover_text(format!(
                        "{} s up to the kill, through the killer's eyes",
                        editor::SHOT_SECONDS
                    )),
                };
                if b.clicked() {
                    pov = Some((k, false));
                    ui.close();
                }
                let b = ui.add_enabled(why_not.is_none(), egui::Button::new("Follow this kill"));
                let b = match why_not {
                    Some(w) => b.on_disabled_hover_text(w),
                    None => b.on_hover_text(format!(
                        "{} s up to the kill, over the killer's shoulder",
                        editor::SHOT_SECONDS
                    )),
                };
                if b.clicked() {
                    pov = Some((k, true));
                    ui.close();
                }
                if crate::impact::menu_button(ui, kill) {
                    ed.impacts.ask(k);
                }
            });
        }
        if let Some((k, follow)) = pov {
            let add = if follow {
                editor::follow_of_kill
            } else {
                editor::shot_of_kill
            };
            match add(&mut ed.doc, &mut ed.sel, tl, k) {
                Ok(i) => {
                    playback.playing = false;
                    playback.tick = ed.doc.shots[i].start;
                }
                Err(e) => ed.project.error(e),
            }
        }
    }

    for (team, label) in [(Team::T, "T"), (Team::Ct, "CT"), (Team::None, "OTHER")] {
        let members: Vec<&PlayerPose> = poses.iter().filter(|p| p.team == team).collect();
        if members.is_empty() {
            continue;
        }
        let alive = members.iter().filter(|p| p.alive).count();
        section(ui, label, &format!("{alive} alive"));
        for p in members {
            player_row(ui, tl, p, playback, cam, ed);
        }
    }
}

/// Round cells, eight to a row, in the winner's colour; the playhead's
/// round is outlined. Click jumps to the end of freeze time.
fn rounds_grid(ui: &mut egui::Ui, rounds: &[RoundSpan], now: Option<i32>, playback: &mut Playback) {
    const PER_ROW: usize = 8;
    const GAP: f32 = 3.0;
    let w = ((ui.available_width() - GAP * (PER_ROW as f32 - 1.0)) / PER_ROW as f32).max(14.0);
    let small = egui::TextStyle::Small.resolve(ui.style());
    for row in rounds.chunks(PER_ROW) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for r in row {
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::click());
                let (fill, text) = match r.winner {
                    Team::None => (theme::egui_rgb(theme::S3), theme::egui_rgb(theme::MUTED)),
                    team => (
                        theme::team_egui(team).gamma_multiply(if resp.hovered() {
                            0.55
                        } else {
                            0.35
                        }),
                        theme::egui_rgb(theme::TEXT),
                    ),
                };
                let painter = ui.painter();
                painter.rect_filled(rect, 3.0, fill);
                if now == Some(r.num) {
                    painter.rect_stroke(
                        rect,
                        3.0,
                        Stroke::new(1.5, theme::egui_rgb(theme::ACCENT)),
                        egui::StrokeKind::Inside,
                    );
                }
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    r.num.to_string(),
                    small.clone(),
                    text,
                );
                let winner = match r.winner {
                    Team::T => "T won",
                    Team::Ct => "CT won",
                    Team::None => "No winner",
                };
                if resp
                    .on_hover_text(format!("Round {}: {winner}. Click to jump there.", r.num))
                    .clicked()
                {
                    playback.playing = false;
                    playback.tick = round_live_start(r);
                }
            }
        });
    }
}

/// One player in the Match tab. Click flies the free camera to them (in
/// player view, looks through their eyes); right-click to watch their POV
/// or make a POV shot.
fn player_row(
    ui: &mut egui::Ui,
    tl: &Timeline,
    p: &PlayerPose,
    playback: &mut Playback,
    cam: &mut FlyCam,
    ed: &mut Editor,
) {
    let name = crate::names::editor_name(&tl.players, Some(p.player), &ed.doc.names);
    let colour = theme::team_egui(p.team);
    let text = if p.alive {
        ui.visuals().text_color()
    } else {
        theme::egui_rgb(theme::MUTED)
    };
    let watching = ed.view.watch == Some(p.player);
    let r = list_row(
        ui,
        watching,
        Some(if p.alive {
            colour
        } else {
            colour.gamma_multiply(0.35)
        }),
        runs(ui, &[(&name, text)]),
        if p.alive { "" } else { "dead" },
    )
    .on_hover_text(
        "Fly the free camera to this player (in player view, look through their eyes). \
         Right-click to watch their POV or make a POV shot.",
    );
    if r.clicked() {
        if ed.view.watch.is_some() && p.alive {
            ed.view.watch_player(p.player);
        } else {
            crate::camera::frame_point(p.pos, cam);
            ed.view.set_path(false);
            ed.view.next = crate::camera::CameraMove::Glide;
        }
    }
    r.context_menu(|ui| {
        let watch = ui.add_enabled(p.alive, egui::Button::new("Watch POV"));
        let watch = if p.alive {
            watch.on_hover_text("Look through this player's eyes")
        } else {
            watch.on_disabled_hover_text("Dead at the playhead.")
        };
        if watch.clicked() {
            ed.view.watch_player(p.player);
            ui.close();
        }
        pov_from_here_button(ui, tl, p, playback, ed, false);
        pov_from_here_button(ui, tl, p, playback, ed, true);
        ui.separator();
        let pl = tl.players.get(usize::from(p.player));
        match pl.and_then(|pl| pl.steamid.map(|id| (id, pl))) {
            Some((id, pl)) => {
                ui.menu_button("Rename…", |ui| {
                    ui.label("Shown in Sightline and in recordings");
                    name_field(ui, id, &pl.name, &mut ed.doc.names, &mut ed.project);
                });
                if ui
                    .add_enabled(
                        ed.doc.names.get(id).is_some(),
                        egui::Button::new("Reset name"),
                    )
                    .on_hover_text(format!("Back to {}", pl.name))
                    .clicked()
                {
                    ed.doc.names.reset(id);
                    ui.close();
                }
            }
            None => {
                ui.add_enabled(false, egui::Button::new("Rename…"))
                    .on_disabled_hover_text(
                        "Bots can't be renamed: HLAE replaces names by SteamID.",
                    );
            }
        }
        crate::remote::me_button(ui, pl.and_then(|pl| pl.steamid));
    });
}

/// One player's custom name (project v5, `sightline_core::names`): a text
/// field, saved as it is typed. A cleared field puts the
/// player's own name back; a name with nothing left once quotes,
/// semicolons, control and bidi characters are dropped is refused.
pub(crate) fn name_field(
    ui: &mut egui::Ui,
    steamid: u64,
    own: &str,
    names: &mut sightline_core::names::PlayerNames,
    project: &mut ProjectState,
) {
    let id = egui::Id::new(("player-name", steamid));
    let current = names.get(steamid).unwrap_or_default().to_owned();
    let mut text = ui
        .data(|d| d.get_temp::<String>(id))
        .unwrap_or(current.clone());
    let field = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(id.with("field"))
            .hint_text(own)
            .char_limit(sightline_core::names::MAX_CHARS * 2)
            .desired_width(150.0),
    );
    // Saved as it is typed (one undo step once the field lets go), so a
    // menu closed by a click elsewhere never loses it.
    if field.changed() {
        if text.trim().is_empty() {
            names.reset(steamid);
        } else {
            let _ = names.set(steamid, &text);
        }
    }
    if field.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
        return;
    }
    ui.data_mut(|d| d.remove::<String>(id));
    if field.lost_focus() && !text.trim().is_empty() && !names.set(steamid, &text) {
        project.info("That name has nothing left once quotes, semicolons and control characters are dropped.");
    }
}

/// The Look tab's Player names card: every player in the demo with a
/// SteamID and the name the project gives them. Custom names show
/// everywhere Sightline names the player and in recordings' kill feed,
/// whether or not Replace names is on (it covers the rest).
fn player_names_card(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    names: &mut sightline_core::names::PlayerNames,
    project: &mut ProjectState,
) {
    let note = match names.len() {
        0 => "Players' own names".to_owned(),
        1 => "1 custom name".to_owned(),
        n => format!("{n} custom names"),
    };
    widgets::card(
        ui,
        "look-names",
        "Player names",
        Some(&note),
        false,
        false,
        |ui| {
            ui.weak(
                "Your names for players, in this project's lists, the HUD mock-up and the \
             recorded kill feed. Replace names covers the others.",
            );
            let Some(tl) = tl else {
                ui.weak("Open a demo to name its players.");
                return;
            };
            egui::Grid::new("player-names")
                .num_columns(3)
                .spacing([6.0, 4.0])
                .show(ui, |ui| {
                    for p in tl.players.iter() {
                        let Some(id) = p.steamid else {
                            continue;
                        };
                        let own: String = p.name.chars().take(24).collect();
                        ui.label(egui::RichText::new(own).color(theme::egui_rgb(theme::MUTED)));
                        name_field(ui, id, &p.name, names, project);
                        if ui
                            .add_enabled(
                                names.get(id).is_some(),
                                egui::Button::new("Reset").small(),
                            )
                            .clicked()
                        {
                            names.reset(id);
                        }
                        ui.end_row();
                    }
                });
            if tl.players.iter().any(|p| p.steamid.is_none()) {
                ui.weak("Bots keep their names: HLAE replaces names by SteamID.");
            }
        },
    );
}

/// "POV from here" for a player: a shot through their eyes from the
/// playhead, [`editor::SHOT_SECONDS`] long or until they die; with `follow`,
/// "Follow from here", the same shot over their shoulder. Greyed out, with
/// the reason, for bots and dead players.
fn pov_from_here_button(
    ui: &mut egui::Ui,
    tl: &Timeline,
    p: &PlayerPose,
    playback: &mut Playback,
    ed: &mut Editor,
    follow: bool,
) {
    let steamid = tl
        .players
        .get(usize::from(p.player))
        .and_then(|pl| pl.steamid);
    let why_not = match steamid {
        None => Some("Bots can't be a POV shot: CS2 locks the view by SteamID."),
        Some(_) if !p.alive => Some("Dead at the playhead."),
        Some(_) => None,
    };
    let (label, how) = if follow {
        (
            "Follow from here",
            "A third-person camera that follows this player",
        )
    } else {
        ("POV from here", "A shot through this player's eyes")
    };
    let r = ui.add_enabled(why_not.is_none(), egui::Button::new(label));
    let r = match why_not {
        Some(w) => r.on_disabled_hover_text(w),
        None => r.on_hover_text(format!(
            "{how} from the playhead, {} s or until they die.",
            editor::SHOT_SECONDS
        )),
    };
    if r.clicked() {
        if let Some(id) = steamid {
            let add = if follow {
                editor::follow_from_here
            } else {
                editor::shot_from_here
            };
            match add(&mut ed.doc, &mut ed.sel, tl, id, playback.tick) {
                Ok(_) => playback.playing = false,
                Err(e) => ed.project.error(e),
            }
        }
        ui.close();
    }
}

/// A shot's player name (the project's custom name first, through
/// `names::editor_name`), or a stand-in while no demo names them.
pub(crate) fn shot_player_name(
    tl: Option<&Timeline>,
    shot: &PovShot,
    names: &sightline_core::names::PlayerNames,
) -> String {
    if let Some(name) = names.get(shot.player) {
        return name.to_owned();
    }
    tl.and_then(|tl| {
        let i = tl
            .players
            .iter()
            .position(|p| p.steamid == Some(shot.player))?;
        let i = u16::try_from(i).ok()?;
        Some(crate::names::editor_name(&tl.players, Some(i), names))
    })
    .unwrap_or_else(|| "(player not in this demo)".to_owned())
}

/// `text`, with its shortcut in brackets if it has one.
pub(crate) fn with_chord(text: &str, chord: &str) -> String {
    if chord.is_empty() {
        text.to_owned()
    } else {
        format!("{text} ({chord})")
    }
}

/// The right column: the Render workspace's settings, or the inspector: a breadcrumb,
/// then the Key and Path cards, or the POV shot card.
#[allow(clippy::too_many_arguments)]
fn properties(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    status: &DemoStatus,
    cfg: &AppConfig,
    cam: &mut FlyCam,
    playback: &mut Playback,
    bindings: &Bindings,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
    rec: &mut Recording,
) {
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    ui.add_space(6.0);
    if windows.rendering() {
        let patch_warning = status.patch_warning();
        render_panel(
            ui,
            rate,
            tl,
            (patch_warning.as_deref(), status.recording_refusal()),
            cfg,
            playback,
            windows,
            commands,
            ed,
            rec,
        );
        return;
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        let presets = rec.user.settings.all_visual_presets();
        if ed.doc.paths.is_empty() && ed.doc.shots.is_empty() {
            nothing_selected(ui, tl.is_some(), bindings);
            return;
        }
        if let Some(crumb) = breadcrumb(&ed.doc, &ed.sel) {
            ui.label(
                egui::RichText::new(crumb)
                    .small()
                    .color(theme::egui_rgb(theme::MUTED)),
            );
            ui.add_space(4.0);
        }
        // While another project's demo loads, the timeline is still the old
        // demo's: the shot and impact cards don't check or edit against it.
        let matching =
            matches!(status, DemoStatus::Ready { .. }) && ed.project.pending_view.is_none();
        if ed.sel.active_shot(&ed.doc).is_some() {
            shot_card(ui, rate, tl.filter(|_| matching), playback, ed, &presets);
        } else {
            key_card(ui, rate, tl.is_some(), cam, playback, bindings, invoke, ed);
            let range = tl.and_then(Timeline::tick_range);
            path_card(ui, rate, range, bindings, invoke, ed, &presets);
            crate::impact::card(ui, tl.filter(|_| matching), ed);
        }
    });
}

/// Where the inspector is: `Path › Key 3 of 6`, `POV shots › POV 2`, or
/// the path's name with no key selected.
fn breadcrumb(doc: &Document, sel: &Selection) -> Option<String> {
    if let Some(shot) = sel.active_shot(doc) {
        let kind = if shot.is_follow() { "Follow" } else { "POV" };
        return Some(format!("{kind} shots › {}", shot.name));
    }
    let path = sel.active(doc)?;
    let n = path.keys().len();
    Some(match sel.key.filter(|&k| k < n) {
        Some(_) if sel.count() > 1 => format!("{} › {} keys", path.name, sel.count()),
        Some(k) => format!("{} › Key {} of {n}", path.name, k + 1),
        None => path.name.clone(),
    })
}

/// The inspector before there is anything to inspect.
fn nothing_selected(ui: &mut egui::Ui, loaded: bool, bindings: &Bindings) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new("Nothing selected").strong());
        ui.add_space(4.0);
        ui.weak(if loaded {
            format!(
                "Frame a shot and press {} to add a key, or pick a player from + Shot for a POV shot.",
                bindings.chords_label(Action::AddKeyframe)
            )
        } else {
            "Open a demo, then frame a shot and add a key.".to_owned()
        });
    });
}

/// The selected keyframe, or a way to add the first one.
#[allow(clippy::too_many_arguments)]
fn key_card(
    ui: &mut egui::Ui,
    rate: TickRate,
    loaded: bool,
    cam: &mut FlyCam,
    playback: &mut Playback,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
) {
    let n = ed.sel.active(&ed.doc).map_or(0, |p| p.keys().len());
    let selected = ed.sel.key.filter(|&k| k < n);
    let title = match selected {
        Some(k) => format!("Keyframe {} of {n}", k + 1),
        None => "Keyframe".to_owned(),
    };
    let add = with_chord(
        "Add key at playhead",
        &bindings.chords_label(Action::AddKeyframe),
    );
    widgets::card(ui, "key", &title, None, selected.is_some(), true, |ui| {
        if selected.is_some() {
            let more = ed.sel.more();
            if more > 0 {
                ui.weak(format!("+{more} more selected"))
                    .on_hover_text("These fields change the active key only.");
            }
            key_inspector(ui, rate, cam, playback, bindings, ed);
            return;
        }
        ui.weak(if !loaded {
            "Open a demo first, then frame the shot and add a key at the playhead."
        } else if n == 0 {
            "No keyframes yet. Frame the shot, then add a key at the playhead."
        } else {
            "No key selected. Click one in the viewport, the outliner or the timeline."
        });
        ui.add_space(4.0);
        let clicked = if loaded {
            widgets::wide_primary(ui, &add).clicked()
        } else {
            widgets::wide(ui, false, &add).clicked()
        };
        if clicked {
            invoke.write(Invoke(Action::AddKeyframe));
        }
    });
}

/// The selected POV shot: player, ticks, frame rate, FOV and audio. It
/// takes the Key and Path cards' place while a shot is selected.
fn shot_card(
    ui: &mut egui::Ui,
    rate: TickRate,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    ed: &mut Editor,
    presets: &[VisualPreset],
) {
    let Some((i, shot)) = ed
        .sel
        .shot
        .and_then(|i| Some((i, ed.doc.shots.get(i)?.clone())))
    else {
        return;
    };
    if let Some(player) = tl.and_then(|tl| editor::player_index(tl, shot.player))
        && camera_choices(ui, ed, tl, i, &shot, player)
    {
        return;
    }
    let kind = if shot.is_follow() {
        "Follow shot"
    } else {
        "POV shot"
    };
    let title = format!("{kind} · {}", shot.name);
    widgets::card(ui, "shot", &title, None, true, true, |ui| {
        shot_inspector(ui, rate, tl, playback, ed, presets, i, shot);
    });
}

fn camera_name(f: Option<FollowCamera>) -> &'static str {
    f.map_or("Player POV", |f| f.framing().unwrap_or("Custom follow"))
}

/// Audition at the current demo tick. While trying a camera the inspector
/// edits its draft instead of interleaving saved and unsaved shot fields.
fn camera_choices(
    ui: &mut egui::Ui,
    ed: &mut Editor,
    tl: Option<&Timeline>,
    i: usize,
    shot: &PovShot,
    player: u16,
) -> bool {
    let shown = ed
        .project
        .trial
        .as_ref()
        .and_then(|t| t.current(&ed.sel, &ed.doc))
        .unwrap_or(shot);
    let camera = shown.follow;
    let fov = shown.fov;
    section(ui, "CAMERA", camera_name(shot.follow));
    let mut choice = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        if ui
            .selectable_label(camera.is_none(), "Player POV")
            .on_hover_text("Preview through the player's eyes")
            .clicked()
        {
            choice = Some(None);
        }
        for (name, about, framing) in FRAMINGS {
            let active = camera.is_some_and(|f| f.is_framed_as(&framing));
            if ui
                .selectable_label(active, name)
                .on_hover_text(about)
                .clicked()
            {
                choice = Some(Some(
                    camera
                        .or(shot.follow)
                        .unwrap_or_default()
                        .framed_as(&framing),
                ));
            }
        }
    });
    if let Some(next) = choice {
        angles::audition(ed, i, shot, player, next, fov);
    }
    ui.add_space(4.0);
    let Some(trial) = &mut ed.project.trial else {
        return false;
    };
    let (follow, lens) = trial.camera();
    ui.colored_label(
        theme::WARN,
        format!("Preview only · {}", camera_name(*follow)),
    );
    let mut assign = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        assign = theme::primary_button(ui, "Assign camera").clicked();
        cancel = ui.button("Keep original").clicked();
    });
    ui.horizontal(|ui| {
        ui.label("FOV");
        shot_lens(ui, lens, follow.is_some());
    });
    if let Some(f) = follow {
        follow_card(ui, i, f);
    }
    if assign && let Some(trial) = ed.project.trial.take() {
        let changes = trial.changes_camera();
        if !trial.assign(&ed.sel, &mut ed.doc, tl) && changes {
            ed.project.error(
                "That camera doesn't stay on the body, and the take would be too short \
                 before the death.",
            );
        }
    } else if cancel {
        ed.project.trial = None;
    }
    true
}

fn shot_lens(ui: &mut egui::Ui, lens: &mut Option<f64>, follow: bool) {
    let mut own = lens.is_some();
    if ui
        .checkbox(&mut own, "")
        .on_hover_text(if follow {
            "Unticked: 90°."
        } else {
            "Unticked: the player's own field of view."
        })
        .changed()
    {
        *lens = own.then_some(90.0);
    }
    match lens {
        Some(fov) => {
            ui.add(
                egui::DragValue::new(fov)
                    .range(1.0..=179.0)
                    .clamp_existing_to_range(false)
                    .suffix("°"),
            );
        }
        None => {
            ui.weak(if follow { "90°" } else { "Player's" });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn shot_inspector(
    ui: &mut egui::Ui,
    rate: TickRate,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    ed: &mut Editor,
    presets: &[VisualPreset],
    i: usize,
    shot: PovShot,
) {
    let life = tl.and_then(|tl| editor::shot_life(tl, &shot));
    let shot_bounds = tl.and_then(|tl| editor::shot_bounds(tl, &shot));
    let mut new = shot.clone();
    let mut how = editor::ShotDrag::Trim;
    let mut player = shot.player;
    let names = ed.doc.names.clone();
    egui::Grid::new("shot-grid")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut new.name);
            ui.end_row();

            ui.label("Player");
            match tl {
                Some(tl) => {
                    egui::ComboBox::from_id_salt("shot-player")
                        .selected_text(shot_player_name(Some(tl), &shot, &names))
                        .show_ui(ui, |ui| {
                            for (i, p) in tl.players.iter().enumerate() {
                                if let Some(id) = p.steamid {
                                    let i = u16::try_from(i).ok();
                                    let label = crate::names::editor_name(&tl.players, i, &names);
                                    ui.selectable_value(&mut player, id, label);
                                }
                            }
                        })
                        .response
                        .on_hover_text("Bots aren't listed: CS2 locks the view by SteamID.");
                }
                None => {
                    ui.weak("Open the demo to see the player.");
                }
            }
            ui.end_row();

            for (label, t, out) in [("In", &mut new.start, false), ("Out", &mut new.end, true)] {
                ui.label(label);
                ui.horizontal(|ui| {
                    let mut v = t.round();
                    if ui
                        .add(egui::DragValue::new(&mut v).speed(0.5).suffix(" tick"))
                        .changed()
                    {
                        *t = Tick::from_int(v);
                    }
                    if let Some(tick) = shot_tools::mark(ui, &shot, playback, shot_bounds, out) {
                        *t = tick;
                    }
                    ui.weak(shot_time(tl, rate, *t));
                });
                ui.end_row();
            }
            ui.label("Length");
            ui.horizontal(|ui| {
                ui.weak(format!("{:.2} s", rate.seconds(Tick::new(shot.ticks()))))
                    .on_hover_text(format!("{} ticks", shot.ticks()));
                let bounds = shot_bounds;
                let cut = bounds.and_then(|range| editor::split_tick(&shot, playback.tick, range));
                if ui
                    .add_enabled(cut.is_some(), egui::Button::new("Split here"))
                    .on_hover_text(format!(
                        "Start a second take at tick {} with the same camera and settings",
                        playback.tick.round()
                    ))
                    .on_disabled_hover_text(
                        "Leave at least two recorded ticks on each side, inside the player's life.",
                    )
                    .clicked()
                    && let Some(range) = bounds
                    && let Some(tick) =
                        editor::split_shot(&mut ed.doc, &mut ed.sel, playback.tick, range)
                {
                    playback.playing = false;
                    playback.tick = tick;
                }
            });
            ui.end_row();

            ui.label("Frame rate");
            ui.horizontal(|ui| {
                let mut own = new.fps.is_some();
                if ui
                    .checkbox(&mut own, "")
                    .on_hover_text("Unticked: the project's frame rate.")
                    .changed()
                {
                    new.fps = own.then_some(ed.doc.render.fps);
                }
                match &mut new.fps {
                    Some(fps) => {
                        ui.add(
                            egui::DragValue::new(fps)
                                .range(1.0..=1000.0)
                                .clamp_existing_to_range(false)
                                .suffix(" fps"),
                        );
                    }
                    None => {
                        ui.weak(format!("Project ({} fps)", ed.doc.render.fps));
                    }
                }
            });
            ui.end_row();

            ui.label("FOV");
            ui.horizontal(|ui| shot_lens(ui, &mut new.fov, shot.is_follow()));
            ui.end_row();

            ui.label("Audio");
            let mut audio = new.audio();
            if ui
                .checkbox(&mut audio, "Record the game's sound")
                .on_hover_text("Demo voice chat is never recorded.")
                .changed()
            {
                new.audio = (!audio).then_some(false);
            }
            ui.end_row();
        });
    if let Some(f) = &mut new.follow {
        follow_card(ui, i, f);
    }
    if new.follow.is_some()
        && let Some(tl) = tl
    {
        body_card(ui, i, tl, &mut new);
    }
    // The body turned off in this edit (its checkbox, or the Camera card's
    // Reset): the shot ends at the death at the latest, in the same edit
    // (one undo step). Never because a card is shown.
    let on_body = |s: &PovShot| s.follow.is_some_and(|f| f.body.is_some());
    new.end = body_off_end(
        new.end,
        tl.and_then(|tl| editor::life_range(tl, new.player, new.start))
            .map(|l| l.end),
        on_body(&shot) && !on_body(&new),
    );
    // The Player view card offers the shot's player's own crosshair code.
    let player_code = tl
        .and_then(|tl| tl.players.iter().find(|p| p.steamid == Some(shot.player)))
        .and_then(|p| p.crosshair.clone());
    let id = format!("shot-{i}");
    ui.data_mut(|d| d.insert_temp(player_code_id(&id), player_code));
    own_visuals(
        ui,
        &mut new.visuals,
        &ed.doc.render.visuals,
        (presets, &waiting(ed.doc.looks(), presets)),
        &id,
        shot.take_kind(),
        Item::Shot(i),
    );

    match life {
        Some(l) => match l.death {
            Some(d) => ui.weak(format!(
                "Dies at tick {d}: the shot can run to tick {} at most.",
                l.end
            )),
            None => ui.weak(format!("Alive until tick {}.", l.end)),
        },
        None if tl.is_some() => ui.colored_label(
            theme::WARN,
            "This player isn't alive at the shot's start. Move the shot or pick another player.",
        ),
        None => ui.weak("Open the demo to check the shot against the player's life."),
    };

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if ui.button("Go to start").clicked() {
            playback.playing = false;
            playback.tick = shot.start;
        }
        if ui.button("Go to end").clicked() {
            playback.playing = false;
            playback.tick = shot.end;
        }
        if ui.button("Delete shot").clicked() {
            editor::delete_shot(&mut ed.doc, &mut ed.sel);
        }
    });

    if player != shot.player {
        // A new player: their life at the shot's start bounds it.
        let Some(tl) = tl else { return };
        new.player = player;
        let bounds = editor::shot_bounds(
            tl,
            &PovShot {
                start: shot.start,
                ..new.clone()
            },
        );
        match bounds {
            Some(b) => {
                if !editor::edit_shot(&mut ed.doc, i, new, Some(b), how) {
                    ed.project
                        .error("That player isn't alive long enough at the shot's start.");
                }
            }
            None => ed
                .project
                .error("That player isn't alive at the shot's start."),
        }
        return;
    }
    if new != shot && ed.doc.shots.get(i) == Some(&shot) {
        if new.start != shot.start && new.end != shot.end {
            how = editor::ShotDrag::Move;
        }
        // Bounds from the shot's start as it was, with the camera as edited
        // (turning "Stay on the body" off cuts the end back to the death).
        let bounds = tl.and_then(|tl| {
            editor::shot_bounds(
                tl,
                &PovShot {
                    start: shot.start,
                    ..new.clone()
                },
            )
        });
        editor::edit_shot(&mut ed.doc, i, new, bounds, how);
    }
}

/// The selected follow shot's framing name, or "custom framing".
fn follow_framing(ed: &Editor) -> String {
    ed.sel
        .shot
        .and_then(|i| ed.doc.shots.get(i))
        .and_then(|s| s.follow.as_ref())
        .and_then(FollowCamera::framing)
        .unwrap_or("custom framing")
        .to_lowercase()
}

/// A follow shot's camera card: framing chips, then where the camera hangs
/// off the player's eyes (back, right, up, in units, turned with their
/// smoothed yaw), what it points at, how it is turned, tilted and rolled,
/// and how much the aim is smoothed (`sightline_core::FollowCamera::view`).
fn follow_card(ui: &mut egui::Ui, i: usize, f: &mut FollowCamera) {
    let note = f.framing().unwrap_or("Custom");
    widgets::card(
        ui,
        &format!("follow-{i}"),
        "Fine-tune camera",
        Some(note),
        false,
        true,
        |ui| {
            egui::Grid::new(("follow-grid", i))
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| follow_rows(ui, f));
            if *f != FollowCamera::default() {
                ui.add_space(2.0);
                if ui
                    .small_button("Reset to over the shoulder")
                    .on_hover_text("45 back, 22 right, 4 up, along the aim, 0.1 s smoothing")
                    .clicked()
                {
                    *f = FollowCamera::default();
                }
            }
        },
    );
}

/// A follow shot's "After the death" card (research §30): stay on the
/// body, which point of it, and the body's capture in CS2.
fn body_card(ui: &mut egui::Ui, i: usize, tl: &Timeline, new: &mut PovShot) {
    let Some(player) = tl
        .players
        .iter()
        .position(|p| p.steamid == Some(new.player))
        .and_then(|p| u16::try_from(p).ok())
    else {
        return;
    };
    let plain = editor::life_range(tl, new.player, new.start);
    let death = plain.and_then(|l| l.death);
    let Some(mut mount) = new.follow.map(|f| f.body) else {
        return;
    };
    let bodies = crate::bodies::shown(ui.ctx());
    let (track_end, capturing, busy, notice, too_old) = {
        let s = bodies.lock();
        let end = death.and_then(|d| s.bodies.find(player, d)?.end_tick());
        (
            end,
            death.is_some() && s.capturing == death.map(|d| (player, d)),
            s.capturing.is_some(),
            s.notice.clone(),
            s.hlae_too_old,
        )
    };
    let rate = tl.tick_rate().hz();
    let note = match (mount, track_end) {
        (None, _) => "Ends at the death",
        (Some(_), Some(_)) => "On the body · captured",
        (Some(_), None) => "On the body · not captured",
    };
    let mut capture = false;
    let mut run_on = None;
    widgets::card(
        ui,
        &format!("body-{i}"),
        "After the death",
        Some(note),
        false,
        mount.is_some(),
        |ui| {
            let Some(death) = death else {
                ui.weak("The player doesn't die in this life, so there is no body to stay on.");
                return;
            };
            let mut on = mount.is_some();
            if ui
                .checkbox(&mut on, "Stay on the body after death")
                .on_hover_text(
                    "After the kill the camera rides the ragdoll, keeping its place relative to \
                     the head or back, with the aim held. The shot can then run on to 10 s after \
                     the death, within the round.",
                )
                .changed()
            {
                mount = on.then_some(sightline_core::BodyMount::default());
            }
            let Some(m) = &mut mount else {
                return;
            };
            ui.horizontal(|ui| {
                ui.label("Ride");
                let options: Vec<_> = sightline_core::BodyMount::ALL
                    .iter()
                    .map(|b| {
                        (
                            *b,
                            b.label(),
                            match b {
                                sightline_core::BodyMount::Head => "The head: follows every bounce",
                                sightline_core::BodyMount::Back => {
                                    "The upper back: steadier than the head"
                                }
                            },
                        )
                    })
                    .collect();
                widgets::segmented(ui, m, &options);
            });
            match track_end {
                Some(end) => {
                    ui.weak(format!(
                        "Body captured: {:.1} s after the death.",
                        (end - f64::from(death)) / rate
                    ));
                    if new.end.0 > end {
                        ui.colored_label(
                            theme::WARN,
                            format!(
                                "The capture ends at tick {end:.0}; after that the preview \
                                 holds the camera."
                            ),
                        );
                    }
                }
                None => {
                    ui.weak(
                        "Not captured: the preview holds the camera where they died. \
                         The render follows the real body either way.",
                    );
                }
            }
            ui.horizontal(|ui| {
                if capturing {
                    ui.spinner();
                    ui.weak("Capturing in CS2…");
                } else if ui
                    .add_enabled(!busy, egui::Button::new("Capture body in CS2"))
                    .on_hover_text(
                        "Launches CS2 through HLAE (windowed, -insecure), plays this death from \
                         3 s before and logs the body, then closes CS2 and puts its settings \
                         back. It gives up after 20 minutes; close CS2 to stop it sooner. CS2 makes the \
                         fall up anew each time, so in a recording the body can end up \
                         elsewhere than in the preview.",
                    )
                    .clicked()
                {
                    capture = true;
                }
                let end = editor::body_end(tl, death);
                if new.end.0 < f64::from(end)
                    && ui
                        .button("Run on to the body's end")
                        .on_hover_text(format!("Ends the shot at tick {end}"))
                        .clicked()
                {
                    run_on = Some(end);
                }
            });
            if capturing {
                ui.weak(CAPTURING);
            }
            if let Some(n) = notice.filter(|_| !capturing) {
                ui.weak(n);
                if too_old {
                    crate::hlae_setup::update_button(ui);
                }
            }
        },
    );
    if let Some(f) = &mut new.follow {
        f.body = mount;
    }
    if let (Some(end), Some(_)) = (run_on, mount) {
        new.end = Tick::from_int(end);
    }
    if capture && let Some(d) = death {
        bodies.request(player, d);
    }
}

/// The body card's line while its capture runs, saying how to end it.
pub(crate) const CAPTURING: &str = "Close CS2 to stop it; Sightline puts its settings back.";

/// A shot's end once its follow camera stopped staying on the body in this
/// edit (`turned_off`): cut to the last alive tick (`alive_end`) if it ran
/// past it; otherwise unchanged.
fn body_off_end(end: Tick, alive_end: Option<i32>, turned_off: bool) -> Tick {
    match alive_end {
        Some(l) if turned_off && end.0 > f64::from(l) => Tick::from_int(l),
        _ => end,
    }
}

/// The rows of a follow camera's grid.
fn follow_rows(ui: &mut egui::Ui, f: &mut FollowCamera) {
    let max = sightline_core::pov::MAX_OFFSET;
    ui.weak("Position");
    ui.end_row();
    for (label, v, help) in [
        (
            "Back",
            &mut f.back,
            "Units behind the eyes, along where they face. Negative puts the camera in front of them.",
        ),
        (
            "Right",
            &mut f.right,
            "Units to their right. Negative is to the left; 0 is straight behind the head.",
        ),
        (
            "Up",
            &mut f.up,
            "Units above the eyes. About 15 clears the arms and gun; negative is below the eyes.",
        ),
    ] {
        ui.label(label);
        ui.add(
            egui::DragValue::new(v)
                .range(-max..=max)
                .clamp_existing_to_range(false)
                .speed(0.5)
                .suffix(" u"),
        )
        .on_hover_text(help);
        ui.end_row();
    }

    ui.weak("Aim");
    ui.end_row();
    ui.label("Points at");
    widgets::segmented(
        ui,
        &mut f.look,
        &[
            (
                FollowLook::Aim,
                "Their aim",
                "The camera looks where the player looks",
            ),
            (
                FollowLook::Player,
                "The player",
                "The camera looks at the player's head from wherever it sits",
            ),
        ],
    );
    ui.end_row();
    for (label, v, help) in [
        (
            "Turn",
            &mut f.turn,
            "Degrees the camera turns right; negative turns left. 180 looks back the other way.",
        ),
        (
            "Tilt",
            &mut f.tilt,
            "Degrees the camera tilts down; negative tilts up.",
        ),
        (
            "Roll",
            &mut f.roll,
            "Degrees the picture leans (a Dutch angle), as a campath key's roll.",
        ),
    ] {
        ui.label(label);
        ui.add(
            egui::DragValue::new(v)
                .range(-180.0..=180.0)
                .clamp_existing_to_range(false)
                .speed(0.5)
                .suffix("°"),
        )
        .on_hover_text(help);
        ui.end_row();
    }
    if f.look == FollowLook::Aim {
        ui.label("Up and down");
        let mut pct = f.follow_pitch * 100.0;
        if ui
            .add(
                egui::Slider::new(&mut pct, 0.0..=100.0)
                    .clamping(egui::SliderClamping::Edits)
                    .suffix("%"),
            )
            .on_hover_text(
                "How much the camera looks up and down with the player. \
                 100% follows their aim; 0% keeps the horizon level.",
            )
            .changed()
        {
            f.follow_pitch = pct / 100.0;
        }
        ui.end_row();
    }

    ui.label("Smoothing");
    ui.add(
        egui::DragValue::new(&mut f.smoothing)
            .range(0.0..=sightline_core::pov::MAX_SMOOTHING)
            .clamp_existing_to_range(false)
            .speed(0.01)
            .suffix(" s"),
    )
    .on_hover_text(
        "How slowly the camera turns after the aim (a time constant); 0 follows it exactly",
    );
    ui.end_row();
}

/// The active path: name, smoothing, hold and what it still needs.
fn path_card(
    ui: &mut egui::Ui,
    rate: TickRate,
    range: Option<(Tick, Tick)>,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
    presets: &[VisualPreset],
) {
    let title = ed.sel.active(&ed.doc).map_or_else(
        || "Camera path".to_owned(),
        |p| format!("Path · {}", p.name),
    );
    widgets::card(ui, "path", &title, None, false, true, |ui| {
        if ed.doc.paths.get(ed.sel.path).is_none() {
            ui.weak("No camera path yet. Adding a key starts one.");
            ui.add_space(4.0);
            if widgets::wide(ui, true, "New path").clicked() {
                editor::new_path(&mut ed.doc, &mut ed.sel);
            }
            return;
        }
        path_inspector(ui, rate, bindings, invoke, ed);
        length_row(ui, rate, range, ed);
        let i = ed.sel.path;
        if let Some(path) = ed.doc.paths.get(i) {
            crate::wall_check::path_section(ui, &mut ed.wall, i, path, rate);
        }
        let waiting = waiting(ed.doc.looks(), presets);
        let doc = &mut *ed.doc;
        if let Some(path) = doc.paths.get_mut(i) {
            ui.add_space(4.0);
            own_visuals(
                ui,
                &mut path.visuals,
                &doc.render.visuals,
                (presets, &waiting),
                &format!("path-{i}"),
                TakeKind::Path,
                Item::Path(i),
            );
        }
    });
}

/// The Demo chip's popover.
fn demo_info(ui: &mut egui::Ui, tl: Option<&Timeline>, status: &DemoStatus, models: &PlayerModels) {
    let Some(tl) = tl else {
        match status {
            DemoStatus::Loading { started, .. } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "Parsing demo… {:.0} s",
                        started.elapsed().as_secs_f64()
                    ));
                });
            }
            DemoStatus::Failed { error, .. } => {
                ui.colored_label(ERROR, format!("Demo failed: {error}"));
            }
            _ => {
                ui.weak("No demo loaded. File > Open demo, or drop one on the window.");
            }
        }
        return;
    };
    egui::Grid::new("demo-info")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            ui.weak("Map");
            ui.label(&tl.info.map_name);
            ui.end_row();
            ui.weak("Tick rate");
            ui.label(format!("{} Hz", tl.tick_rate().hz()));
            ui.end_row();
            if let Some((lo, hi)) = tl.tick_range() {
                ui.weak("Ticks");
                ui.label(format!("{}–{}", lo.0, hi.0));
                ui.end_row();
            }
            ui.weak("Players");
            ui.label(tl.players.len().to_string());
            ui.end_row();
            ui.weak("Kills");
            ui.label(tl.kills.len().to_string());
            ui.end_row();
            if let DemoStatus::Ready { patch, .. } = status {
                ui.weak("Patch");
                ui.label(patch.to_string())
                    .on_hover_text("The demo header's patch against CS2's steam.inf");
                ui.end_row();
            }
        });
    if let DemoStatus::Ready {
        warning,
        patch,
        source,
        seconds,
        ..
    } = status
    {
        ui.weak(match source {
            LoadSource::Cache => format!("Loaded from the cache in {seconds:.2} s"),
            LoadSource::Parsed => format!("Parsed in {seconds:.1} s"),
            LoadSource::Salvaged => "Opened from Sightline's saved copy".to_owned(),
        });
        if let Some(w) = patch.warning() {
            ui.colored_label(WARN, w);
        }
        if let Some(w) = warning {
            ui.colored_label(WARN, w);
        }
    }
    ui.separator();
    player_models(ui, models);
}

/// The demo's map, for its chip and popover.
#[derive(Clone, Copy)]
struct ShownMap<'a> {
    /// The demo's name for it; `None` without a demo.
    name: Option<&'a str>,
    status: &'a MapStatus,
    textures: &'a MapTextures,
}

/// The Map chip's popover.
fn map_info(
    ui: &mut egui::Ui,
    shown: ShownMap,
    cfg: &AppConfig,
    import: &mut MapImport,
    windows: &mut Windows,
    scene_view: &mut SceneView,
) {
    let ShownMap {
        name,
        status: map,
        textures,
    } = shown;
    match map {
        MapStatus::NoDemo => {
            ui.weak("Waiting for a demo.");
        }
        MapStatus::NotConfigured => {
            ui.label("No map folder set. Showing a ground grid.");
            ui.weak("The map folder holds Source2Viewer glTF exports.");
            if ui.button("Set map folder…").clicked() {
                windows.open_settings(SettingsPage::Paths);
            }
        }
        MapStatus::NotFound { map_name } => {
            ui.label(format!("No glTF for {map_name} in the map folder."));
            if let Some(dir) = &cfg.0.map_root {
                ui.weak(format!(
                    "Looked for {map_name}.glb / .gltf in {}",
                    dir.display()
                ));
            }
            import_row(ui, import, cfg, map_name, false);
        }
        MapStatus::Loading { path, .. } => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Loading {}", path.display()));
            });
        }
        MapStatus::Loaded { path } => {
            ui.label(format!("Loaded {}", path.display()));
            ui.separator();
            map_textures(ui, scene_view, textures);
            if let Some(name) = name {
                ui.separator();
                import_row(ui, import, cfg, name, true);
            }
        }
        MapStatus::Failed { path, error } => {
            ui.colored_label(ERROR, format!("{} failed: {error}", path.display()));
            if let Some(name) = name {
                import_row(ui, import, cfg, name, true);
            }
        }
    }
}

/// The status bar's chips: demo, map, HLAE and, when it differs, the
/// demo's patch. Each opens a popover with the details the old Demo and
/// Map tabs held.
#[allow(clippy::too_many_arguments)]
fn status_chips(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    (status, models): (&DemoStatus, &PlayerModels),
    (map, scene_view, textures): (&MapStatus, &mut SceneView, &MapTextures),
    cfg: &AppConfig,
    import: &mut MapImport,
    scan: &DemoScan,
    windows: &mut Windows,
) {
    let open = windows.open_chip.take();
    let (text, dot) = demo_chip(status, tl);
    widgets::chip_popover(ui, "demo", &text, dot, open == Some(Chip::Demo), |ui| {
        demo_info(ui, tl, status, models)
    });
    if tl.is_some() || !matches!(map, MapStatus::NoDemo) {
        let shown = ShownMap {
            name: tl.map(|t| t.info.map_name.as_str()),
            status: map,
            textures,
        };
        let (text, dot) = map_chip(shown);
        let chip = widgets::chip_popover(ui, "map", &text, dot, open == Some(Chip::Map), |ui| {
            map_info(ui, shown, cfg, import, windows, scene_view)
        });
        onboarding::anchor(ui.ctx(), onboarding::Anchor::MapChip, chip);
    }
    let hlae = scan.result.as_ref().map(|r| r.hlae.is_some());
    let dot = match hlae {
        Some(true) => widgets::Dot::Ok,
        Some(false) => widgets::Dot::Warn,
        None => widgets::Dot::Off,
    };
    if widgets::chip(ui, "HLAE", dot)
        .on_hover_text(match hlae {
            Some(true) => "HLAE is installed. Click to check for updates.",
            Some(false) => "HLAE isn't installed. Click to install it.",
            None => "Check HLAE and FFmpeg",
        })
        .clicked()
    {
        windows.open_hlae();
    }
    if let DemoStatus::Ready { patch, .. } = status
        && let Some(w) = patch.warning()
    {
        widgets::chip(ui, "Older patch", widgets::Dot::Warn).on_hover_text(w);
    }
    if let Some(v) = windows.update_available.clone()
        && widgets::chip(ui, &format!("Sightline {v}"), widgets::Dot::Ok)
            .on_hover_text("A newer Sightline is out. Click to see what's new and update.")
            .clicked()
    {
        windows.update = true;
    }
}

/// The Demo chip's text and dot.
fn demo_chip(status: &DemoStatus, tl: Option<&Timeline>) -> (String, widgets::Dot) {
    use widgets::Dot;
    match status {
        DemoStatus::NoDemo => ("No demo".to_owned(), Dot::Off),
        DemoStatus::Loading { started, .. } => (
            format!("Parsing… {:.0} s", started.elapsed().as_secs_f64()),
            Dot::Busy,
        ),
        DemoStatus::Failed { .. } => ("Demo failed".to_owned(), Dot::Error),
        DemoStatus::Ready {
            source: LoadSource::Salvaged,
            ..
        } => ("Demo unreadable · saved copy".to_owned(), Dot::Warn),
        DemoStatus::Ready { warning, .. } => {
            let hz = tl.map_or(0.0, |t| t.tick_rate().hz());
            let dot = if warning.is_some() {
                Dot::Warn
            } else {
                Dot::Ok
            };
            (format!("Demo · {hz} Hz"), dot)
        }
    }
}

/// The Map chip's text and dot.
fn map_chip(map: ShownMap) -> (String, widgets::Dot) {
    use widgets::Dot;
    let name = map.name.unwrap_or("Map");
    match map.status {
        MapStatus::NoDemo => ("Map".to_owned(), Dot::Off),
        MapStatus::Loading { .. } => (format!("{name} · loading"), Dot::Busy),
        MapStatus::Loaded { .. } if map.textures.is_outdated() => {
            (format!("{name} · outdated"), Dot::Warn)
        }
        MapStatus::Loaded { .. } => (name.to_owned(), Dot::Ok),
        MapStatus::NotFound { .. } | MapStatus::NotConfigured => {
            (format!("{name} · no map"), Dot::Warn)
        }
        MapStatus::Failed { .. } => (format!("{name} · failed"), Dot::Error),
    }
}

/// The Demo chip's player model status.
fn player_models(ui: &mut egui::Ui, models: &PlayerModels) {
    ui.strong("Player models");
    match &models.state {
        ModelsState::Idle => {
            ui.weak("Capsules: no models folder (models_dir).");
        }
        ModelsState::Working => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Exporting agent models from CS2");
            });
            if let Some(line) = models.last_line() {
                ui.weak(line);
            }
            if ui.button("Cancel").clicked() {
                models.cancel();
            }
        }
        ModelsState::Ready(m) => {
            ui.label(format!(
                "{} agents, {} team defaults",
                m.by_agent.len(),
                m.team_default.len()
            ))
            .on_hover_text("Players without a model are drawn as capsules");
            if m.exported > 0 {
                ui.weak(format!("{} exported this time", m.exported));
            }
            if models.pending() > 0 {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("Loading {} models", models.pending()));
                });
            }
            for (model, why) in &m.failed {
                ui.colored_label(WARN, format!("{model}: {why}"));
            }
        }
        ModelsState::Failed(e) => {
            ui.colored_label(WARN, format!("Capsules: {e}"));
        }
    }
}

/// The Map chip's texture switch and what the last read covered.
fn map_textures(ui: &mut egui::Ui, scene_view: &mut SceneView, textures: &MapTextures) {
    ui.checkbox(&mut scene_view.textures, "Map textures")
        .on_hover_text("Colour textures read from CS2's game files (up to 1024 px)");
    if !scene_view.textures {
        return;
    }
    match &textures.state {
        TextureState::Idle => {}
        TextureState::Reading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading textures from CS2");
            });
        }
        TextureState::Ready(c) => {
            ui.label(format!(
                "{} of {} surfaces textured",
                c.textured, c.primitives
            ));
            ui.weak(format!(
                "{} textures, {:.0} MiB, read in {:.1} s",
                c.textures,
                c.bytes as f64 / 1048576.0,
                c.seconds
            ));
            if c.outdated {
                ui.colored_label(WARN, "CS2 changed this map after it was imported")
                    .on_hover_text(
                        "Its light and some of its colours are less exact until you import it \
                         again.",
                    );
            }
            if c.unresolved > 0 {
                ui.weak(format!(
                    "{} surfaces whose material isn't known yet",
                    c.unresolved
                ));
            }
            if c.no_texture + c.skipped > 0 {
                ui.weak(format!(
                    "{} surfaces without a colour texture, {} textures skipped",
                    c.no_texture, c.skipped
                ));
            }
        }
        TextureState::Failed(e) => {
            ui.colored_label(ERROR, format!("No textures: {e}"));
        }
    }
}

/// The viewport bar's Show menu: what the scene draws, and the free
/// camera's numbers and fly speed (they were inspector cards before).
fn show_menu(ui: &mut egui::Ui, scene_view: &mut SceneView, cam: &mut FlyCam, guides_key: &str) {
    let r =
        theme::big_button(ui, "Show ▾").on_hover_text("What the viewport shows; the free camera");
    egui::Popup::from_toggle_button_response(&r)
        .id(egui::Id::new("viewport-show"))
        .align(egui::RectAlign::BOTTOM_START)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .width(240.0)
        .show(|ui| {
            section(ui, "SCENE", "");
            ui.checkbox(&mut scene_view.round_grenades, "This round's grenades")
                .on_hover_text("Every grenade of the playhead's round: whole flight and landing");
            ui.checkbox(&mut scene_view.dead_players, "Dead players")
                .on_hover_text("A dimmed cross where each player killed this round died");
            ui.checkbox(&mut scene_view.textures, "Map textures")
                .on_hover_text("Colour textures read from CS2's game files (up to 1024 px)");
            ui.checkbox(&mut scene_view.hud, "HUD mock-up")
                .on_hover_text(
                    "Over a shot's camera: the kill feed from the demo, the crosshair and                      where CS2's HUD sits. Approximate; the render is the real thing",
                );
            ui.checkbox(&mut scene_view.names, "Player names")
                .on_hover_text("Each living player's name over their head, in the viewport only");
            ui.add_space(6.0);
            section(ui, "GUIDES", "");
            crate::guides::menu(ui, &mut scene_view.guides, guides_key);
            ui.add_space(6.0);
            section(ui, "FREE CAMERA", "");
            free_camera(ui, cam);
        });
}

fn free_camera(ui: &mut egui::Ui, cam: &mut FlyCam) {
    ui.monospace(format!(
        "pos   {:>6.0} {:>6.0} {:>6.0}",
        cam.pos[0], cam.pos[1], cam.pos[2]
    ));
    ui.monospace(format!("pitch {:>6.1}  yaw {:>6.1}", cam.pitch, cam.yaw));
    ui.horizontal(|ui| {
        ui.label("FOV");
        ui.add(
            egui::DragValue::new(&mut cam.fov)
                .range(10.0..=150.0)
                .clamp_existing_to_range(false),
        );
    });
    ui.horizontal(|ui| {
        ui.label("Speed");
        ui.add(
            egui::DragValue::new(&mut cam.speed)
                .range(MIN_SPEED..=MAX_SPEED)
                .clamp_existing_to_range(false)
                .suffix(" u/s"),
        );
    });
    ui.weak("Source units. FOV mapping is provisional (research §9.3).");
}

/// A fix the Render workspace's checklist offers for one of its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Open a demo.
    OpenDemo,
    /// The HLAE window (installs, FFmpeg).
    SetUpHlae,
    /// HLAE is too old: the HLAE window, checking for the latest release
    /// (`hlae_setup::ask_to_update`).
    UpdateHlae,
    /// Settings > Paths.
    Paths,
    /// Browse for another render folder.
    ChooseFolder,
    /// Select this path and put the playhead on its first key; the drawer
    /// stays open.
    ShowPath(usize),
    /// Select this path and put the playhead on where the wall check found it
    /// goes through a wall.
    ShowWall(usize),
    /// The HLAE window's ReShade section.
    InstallReShade,
    /// Render only the selected path or shot.
    RenderSelected,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShowPath(_) | Self::ShowWall(_) => "Show me",
            Self::OpenDemo => "Open demo",
            Self::ChooseFolder => "Choose",
            Self::SetUpHlae | Self::Paths => "Fix",
            Self::UpdateHlae => "Update HLAE",
            Self::InstallReShade => "Install",
            Self::RenderSelected => "Render selected",
        }
    }
}

/// One line of the Render workspace's checklist.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckItem {
    pub dot: widgets::Dot,
    pub text: String,
    /// More detail on hover.
    pub tip: Option<String>,
    pub fix: Option<Fix>,
}

impl CheckItem {
    fn ok(text: impl Into<String>) -> Self {
        Self {
            dot: widgets::Dot::Ok,
            text: text.into(),
            tip: None,
            fix: None,
        }
    }

    fn problem(dot: widgets::Dot, text: impl Into<String>, fix: Option<Fix>) -> Self {
        Self {
            dot,
            text: text.into(),
            tip: None,
            fix,
        }
    }

    /// Stops a render from starting (a problem, or a check still running).
    pub fn blocks(&self) -> bool {
        matches!(self.dot, widgets::Dot::Error | widgets::Dot::Busy)
    }
}

/// What the Render workspace's checklist is built from (all plain values, so
/// it can be tested without the ECS).
pub struct CheckInput<'a> {
    pub rate: TickRate,
    pub demo_ready: bool,
    /// The demo file can't be read: the match is Sightline's saved copy
    /// (`DemoStatus::recording_refusal`), so CS2 can't record it.
    pub demo_unreadable: Option<&'a str>,
    pub patch_warning: Option<&'a str>,
    /// The machine check (`RenderEnv`) for this folder isn't back yet, so
    /// the installs, game-folder, space and FFmpeg lines aren't known.
    pub checking: bool,
    /// Why HLAE, Steam or CS2 weren't found.
    pub installs_error: Option<&'a str>,
    /// HLAE is older than `update::MIN_VERSION`: why.
    pub hlae_too_old: Option<&'a str>,
    pub in_game_folder: bool,
    /// The render settings don't validate.
    pub settings_error: Option<String>,
    /// This format needs HLAE's FFmpeg and it wasn't found.
    pub ffmpeg_missing: bool,
    /// HLAE's FFmpeg was found (a chosen crosshair needs it whatever the
    /// format).
    pub ffmpeg_found: bool,
    /// The render uses a custom HLAE preset, which Sightline can't
    /// re-encode to draw a crosshair.
    pub custom_preset: bool,
    /// The frames estimate is more than the free space.
    pub short_of_space: bool,
    pub paths: &'a [CameraPath],
    /// Indices into `paths` that would be rendered.
    pub scope: &'a [usize],
    /// POV shots that would be rendered.
    pub shots: &'a [PovShot],
    /// The project's visuals, for paths and shots without their own.
    pub visuals: &'a Visuals,
    /// Whether a colour grade's LUT file is there (`files::is_file_cached`
    /// in the app, so a slow drive can't stall each frame).
    pub lut_exists: fn(&std::path::Path) -> bool,
    /// ReShade is installed and verified; `None` while that is being
    /// checked (`reshade_setup`).
    pub reshade: Option<bool>,
    /// A `ReShade.ini` beside `cs2.exe`, which refuses depth of field
    /// (`reshade::game_ini`).
    pub game_reshade_ini: Option<&'a std::path::Path>,
}

/// The Render workspace's checklist: what is ready (green) and what isn't
/// (orange warns, red blocks the render), each problem with its fix.
pub fn render_checklist<'a>(c: &CheckInput<'a>) -> Vec<CheckItem> {
    use widgets::Dot;
    let mut items = Vec::new();
    items.push(
        if let (true, Some(why)) = (c.demo_ready, c.demo_unreadable) {
            CheckItem {
                tip: Some(why.to_owned()),
                ..CheckItem::problem(
                    Dot::Error,
                    "Sightline can't read the demo file",
                    Some(Fix::OpenDemo),
                )
            }
        } else if c.demo_ready {
            CheckItem::ok("Demo loaded")
        } else {
            CheckItem::problem(Dot::Error, "Open a demo to render", Some(Fix::OpenDemo))
        },
    );
    if let Some(w) = c.patch_warning {
        items.push(CheckItem::problem(Dot::Warn, w, None));
    }
    if c.checking {
        items.push(CheckItem::problem(
            widgets::Dot::Busy,
            "Checking HLAE, CS2 and the render folder",
            None,
        ));
    }
    items.extend(match (c.installs_error, c.hlae_too_old) {
        _ if c.checking => None,
        (Some(e), _) => Some(CheckItem {
            tip: Some(e.to_owned()),
            ..CheckItem::problem(
                Dot::Error,
                "HLAE, Steam or CS2 wasn't found",
                Some(Fix::Paths),
            )
        }),
        // The HLAE window downloads, verifies and installs the update.
        (None, Some(e)) => Some(CheckItem {
            tip: Some(e.to_owned()),
            ..CheckItem::problem(
                Dot::Error,
                format!(
                    "HLAE is too old: Sightline needs {} or later",
                    sightline_hlae::update::Version(sightline_hlae::update::MIN_VERSION.to_vec())
                ),
                Some(Fix::UpdateHlae),
            )
        }),
        (None, None) => Some(CheckItem::ok("HLAE and CS2 found")),
    });
    if let Some(e) = &c.settings_error {
        items.push(CheckItem::problem(Dot::Error, e.clone(), None));
    }
    if c.in_game_folder && !c.checking {
        items.push(CheckItem::problem(
            Dot::Error,
            "The render folder is inside CS2's game folder",
            Some(Fix::ChooseFolder),
        ));
    }
    if c.short_of_space && !c.checking {
        items.push(CheckItem::problem(
            Dot::Warn,
            "Not enough free space for the frames",
            Some(Fix::ChooseFolder),
        ));
    }
    // What each path and shot records with.
    let looks: Vec<(TakeKind, Cow<VisualSettings>)> = c
        .scope
        .iter()
        .filter_map(|&i| c.paths.get(i))
        .map(|p| (&p.visuals, TakeKind::Path))
        .chain(c.shots.iter().map(|s| (&s.visuals, s.take_kind())))
        .map(|(own, kind)| (kind, c.visuals.resolve(own.as_ref(), kind)))
        .collect();
    // POV shots whose crosshair Sightline draws after CS2 closes (research
    // §23.12); camera paths and follow shots have no crosshair.
    let crosshairs: Vec<&Crosshair> = looks
        .iter()
        .filter_map(|(kind, v)| v.drawn_crosshair(*kind == TakeKind::Pov))
        .collect();
    // Colour grades FFmpeg puts on after CS2 closes (research §23.13).
    let grades: Vec<&ColourGrade> = looks
        .iter()
        .map(|(_, v)| &v.grade)
        .filter(|g| g.is_set())
        .collect();
    let retouch_needs_ffmpeg = !(crosshairs.is_empty() && grades.is_empty()) && !c.ffmpeg_found;
    if (c.ffmpeg_missing || retouch_needs_ffmpeg) && !c.checking {
        let why = if c.ffmpeg_missing {
            "HLAE's FFmpeg wasn't found (this format needs it)"
        } else if crosshairs.is_empty() {
            "HLAE's FFmpeg wasn't found (the colour grade needs it)"
        } else {
            "HLAE's FFmpeg wasn't found (the chosen crosshair needs it)"
        };
        items.push(CheckItem {
            tip: Some(
                "HLAE\\ffmpeg\\ffmpeg.ini or ffmpeg\\bin\\ffmpeg.exe. Install the HLAE FFMPEG \
                 package; Sightline never downloads it."
                    .to_owned(),
            ),
            ..CheckItem::problem(Dot::Warn, why, Some(Fix::SetUpHlae))
        });
    }
    if !crosshairs.is_empty() && c.custom_preset {
        items.push(CheckItem::problem(
            Dot::Warn,
            "A custom HLAE preset can't get the chosen crosshair (pick another format)",
            None,
        ));
    }
    if let Some(style) = crosshairs
        .iter()
        .find(|x| !x.drawable())
        .map(|x| x.style().map_or("this", |s| s.label()))
    {
        items.push(CheckItem::problem(
            Dot::Warn,
            format!("Sightline doesn't draw the {style} crosshair style yet"),
            None,
        ));
    }
    if !grades.is_empty() && c.custom_preset {
        items.push(CheckItem::problem(
            Dot::Warn,
            "A custom HLAE preset can't get the colour grade (pick another format)",
            None,
        ));
    }
    let mut bad_luts: Vec<&std::path::Path> = Vec::new();
    for lut in grades.iter().filter_map(|g| g.lut.as_deref()) {
        if (lut_extension(lut).is_none() || !(c.lut_exists)(lut)) && !bad_luts.contains(&lut) {
            bad_luts.push(lut);
        }
    }
    for lut in bad_luts {
        let name = lut
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let why = if lut_extension(lut).is_none() {
            "isn't a LUT FFmpeg reads"
        } else {
            "wasn't found"
        };
        items.push(CheckItem {
            tip: Some(lut.display().to_string()),
            ..CheckItem::problem(
                Dot::Warn,
                format!("The colour grade's LUT {name} {why} (the take is left ungraded)"),
                None,
            )
        });
    }
    if c.scope.is_empty() && c.shots.is_empty() {
        items.push(CheckItem::problem(
            Dot::Error,
            "Add a camera path (put a key at the playhead) or a POV shot",
            None,
        ));
        return items;
    }
    let mut ready = 0;
    for &i in c.scope {
        let Some(p) = c.paths.get(i) else { continue };
        let have = p.keys().len();
        let need = editor::keys_needed(p);
        let text = if have < need {
            let more = need - have;
            let s = if more == 1 { "" } else { "s" };
            format!("{} needs {more} more key{s}", p.name)
        } else if p.evaluator(c.rate).is_none() {
            format!("{} can't be previewed", p.name)
        } else {
            ready += 1;
            continue;
        };
        items.push(CheckItem::problem(Dot::Error, text, Some(Fix::ShowPath(i))));
    }
    if ready > 0 {
        let s = if ready == 1 { "" } else { "s" };
        items.push(CheckItem::ok(format!("{ready} path{s} ready")));
    }
    // Bots have no SteamID and can't be a shot, so every POV shot in a
    // project is one the script can find (research §22).
    let pov = c.shots.len();
    if pov > 0 {
        let s = if pov == 1 { "" } else { "s" };
        items.push(CheckItem::ok(format!("{pov} POV shot{s} ready")));
    }
    // Depth of field: one ReShade preset per CS2 launch (research §33.9).
    match sightline_hlae::render::batch_dof(looks.iter().map(|(_, v)| &**v)) {
        Ok(None) => {}
        Ok(Some(_)) => {
            items.push(match c.reshade {
                Some(true) => CheckItem::ok("ReShade ready for depth of field"),
                Some(false) => CheckItem::problem(
                    Dot::Error,
                    "Depth of field needs ReShade",
                    Some(Fix::InstallReShade),
                ),
                None => CheckItem::problem(Dot::Busy, "Checking ReShade", None),
            });
            // Refused at launch too (`launch::launch_with`); Sightline
            // never touches CS2's folder, so the user moves it.
            if let Some(ini) = c.game_reshade_ini {
                items.push(CheckItem {
                    tip: Some(
                        "ReShade would read its settings from there instead of Sightline's"
                            .to_owned(),
                    ),
                    ..CheckItem::problem(
                        Dot::Error,
                        format!("Rename or move {} to use depth of field", ini.display()),
                        None,
                    )
                });
            }
        }
        Err(_) => items.push(CheckItem {
            tip: Some(
                "ReShade's settings are fixed for each CS2 launch, so every shot with depth \
                 of field in one render needs the same focus and blur. Untick the others, \
                 give them the same values, or render the selected shot alone."
                    .to_owned(),
            ),
            ..CheckItem::problem(
                Dot::Error,
                "Shots with different depth of field need separate renders",
                Some(Fix::RenderSelected),
            )
        }),
    }
    let mut untested: Vec<&str> = Vec::new();
    for what in looks
        .iter()
        .flat_map(|(kind, v)| v.untested(*kind == TakeKind::Pov))
    {
        if !untested.contains(&what) {
            untested.push(what);
        }
    }
    if !untested.is_empty() {
        items.push(CheckItem {
            tip: Some(
                "These visual settings haven't been checked in CS2 yet. The take still \
                 records; check the frames."
                    .to_owned(),
            ),
            ..CheckItem::problem(
                widgets::Dot::Warn,
                format!("Not checked in CS2 yet: {}", untested.join(", ")),
                None,
            )
        });
    }
    items
}

/// "2 paths and 1 POV shot": what a batch renders.
pub fn scope_words(paths: usize, shots: usize) -> String {
    let count = |n: usize, one: &str, many: &str| match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    [
        count(paths, "path", "paths"),
        count(shots, "POV shot", "POV shots"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" and ")
}

/// The green lines as one sentence, e.g. "Demo loaded, HLAE and CS2 found".
pub fn ok_summary(items: &[CheckItem]) -> Option<String> {
    let ok: Vec<&str> = items
        .iter()
        .filter(|i| i.dot == widgets::Dot::Ok)
        .map(|i| i.text.as_str())
        .collect();
    (!ok.is_empty()).then(|| ok.join(", "))
}

/// Where a step of the progress view stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Done,
    Now,
    Todo,
}

/// The progress view's steps for a running render: prepare, launch,
/// record, wait for CS2 to close and put its settings back, then (`after`:
/// PNGs or a video to make) FFmpeg. Each with where it stands.
pub fn progress_steps(
    stage: &RenderStage,
    guard_waiting: bool,
    after: bool,
) -> Vec<(String, StepState)> {
    let shots_of = |k: usize, n: usize| {
        if n > 1 {
            format!(", shot {} of {n}", (k + 1).min(n))
        } else {
            String::new()
        }
    };
    let (now, record, make) = match stage {
        RenderStage::Preparing => (0, String::new(), None),
        RenderStage::Launching { .. } => (1, String::new(), None),
        RenderStage::Recording {
            shots, finished, ..
        } => (2, shots_of(*finished, *shots), None),
        RenderStage::MakingVideo {
            shots, done, pngs, ..
        } => (
            if guard_waiting { 3 } else { 4 },
            String::new(),
            Some((*pngs, shots_of(*done, *shots))),
        ),
        // Finished or failed, with CS2 still to close.
        _ if guard_waiting => (3, String::new(), None),
        _ => (5, String::new(), None),
    };
    let what = match &make {
        Some((true, _)) => "PNGs",
        _ => "the video",
    };
    let mut steps = vec![
        "Prepare the render folder".to_owned(),
        "Start CS2 through HLAE".to_owned(),
        format!("Record{record}"),
        "Wait for CS2 to close".to_owned(),
    ];
    if after || make.is_some() {
        let of = make.map(|(_, of)| of).unwrap_or_default();
        steps.push(format!("Make {what} with FFmpeg{of}"));
    }
    steps
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let state = match i.cmp(&now) {
                std::cmp::Ordering::Less => StepState::Done,
                std::cmp::Ordering::Equal => StepState::Now,
                std::cmp::Ordering::Greater => StepState::Todo,
            };
            (s, state)
        })
        .collect()
}

/// How far through the whole render it is, 0 to 1: each step an equal
/// share, recording filled frame by frame (shot by shot until the script
/// reports frames) and FFmpeg shot by shot.
pub fn render_progress_fraction(steps: &[(String, StepState)], stage: &RenderStage) -> f32 {
    if steps.is_empty() {
        return 0.0;
    }
    let done = steps.iter().filter(|s| s.1 == StepState::Done).count();
    let within = match stage {
        RenderStage::Recording { frames, .. } if frames.total > 0 => {
            (frames.done as f32 / frames.total as f32).min(1.0)
        }
        RenderStage::Recording {
            shots, finished, ..
        } if *shots > 0 => *finished as f32 / *shots as f32,
        RenderStage::MakingVideo { shots, done, .. }
            if *shots > 0 && steps.iter().any(|s| s.1 == StepState::Now) =>
        {
            *done as f32 / *shots as f32
        }
        _ => 0.0,
    };
    ((done as f32 + within) / steps.len() as f32).clamp(0.0, 1.0)
}

/// The format needs HLAE's FFmpeg (to record, or for PNGs or a video).
fn needs_ffmpeg(s: &RenderSettings) -> bool {
    match RenderFormat::of(s) {
        RenderFormat::Custom => false,
        RenderFormat::Png => true,
        f if f.is_sequence() => s.frames_video.is_some(),
        _ => true,
    }
}

/// The frames estimate for the paths in scope: (bytes, frames), only for
/// image sequences.
fn scope_estimate(
    s: &RenderSettings,
    rate: TickRate,
    paths: &[CameraPath],
    shots: &[PovShot],
) -> Option<(u64, usize)> {
    if !RenderFormat::of(s).is_sequence() || (paths.is_empty() && shots.is_empty()) {
        return None;
    }
    let shot_frames = |p: &PovShot| {
        // Lead-in included, as `RenderJob::expected_frames` counts it.
        let fps = p.fps.unwrap_or(s.fps);
        let first = rate.seconds(p.start) - sightline_hlae::script::LEAD_IN_FRAMES / fps;
        sightline_hlae::render::expected_frames(first, rate.seconds(p.end), fps)
    };
    let pov: usize = shots.iter().map(shot_frames).sum();
    let n = batch_frames(paths, rate, s.fps) + pov;
    (n > 0).then_some(())?;
    // A take with a colour grade or a drawn crosshair is retouched through
    // a scratch copy of its frames, one take at a time after CS2 closes
    // (`ffmpeg::Retouch`): the largest such take is counted once more.
    let scratch = paths
        .iter()
        .filter(|p| {
            s.visuals_of(p.visuals.as_ref(), TakeKind::Path)
                .grade
                .is_set()
        })
        .map(|p| batch_frames(std::slice::from_ref(p), rate, s.fps))
        .chain(
            shots
                .iter()
                .filter(|p| {
                    let kind = p.take_kind();
                    let v = s.visuals_of(p.visuals.as_ref(), kind);
                    v.grade.is_set() || v.drawn_crosshair(kind == TakeKind::Pov).is_some()
                })
                .map(shot_frames),
        )
        .max()
        .unwrap_or(0);
    estimate_bytes(s, n + scratch).map(|b| (b, n))
}

/// The Render workspace's settings tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RenderTab {
    #[default]
    Output,
    Look,
    Advanced,
}

/// What recording the queue uses: the checked paths (indices) and player shots.
/// The selected path or shot as a checklist's scope: what Test look and
/// Render selected record (the selected shot, else the active path; ticked
/// or not, `record::render_scope`).
pub fn selected_scope(doc: &Document, sel: &Selection) -> (Vec<usize>, Vec<PovShot>) {
    match sel.active_shot(doc) {
        Some(s) => (Vec::new(), vec![s.clone()]),
        None => (
            sel.active(doc).map(|_| sel.path).into_iter().collect(),
            Vec::new(),
        ),
    }
}

pub fn queued(doc: &Document) -> (Vec<usize>, Vec<PovShot>) {
    let paths = doc
        .paths
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.left_out)
        .map(|(i, _)| i)
        .collect();
    let shots = doc.shots.iter().filter(|s| !s.left_out).cloned().collect();
    (paths, shots)
}

/// A path's length in seconds, first key to last.
fn path_seconds(rate: TickRate, p: &CameraPath) -> f64 {
    let keys = p.keys();
    match (keys.first(), keys.last()) {
        (Some(a), Some(b)) => rate.seconds(b.tick - a.tick.0),
        _ => 0.0,
    }
}

/// How long the queue's shots run together, in seconds.
fn queue_seconds(rate: TickRate, paths: &[CameraPath], shots: &[PovShot]) -> f64 {
    paths.iter().map(|p| path_seconds(rate, p)).sum::<f64>()
        + shots
            .iter()
            .map(|s| rate.seconds(s.end - s.start.0))
            .sum::<f64>()
}

/// "just now", "4 min ago", "2 h ago".
pub fn ago(d: std::time::Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        "just now".to_owned()
    } else if s < 3600 {
        format!("{} min ago", s / 60)
    } else {
        format!("{} h ago", s / 3600)
    }
}

/// The Render workspace's left panel: the queue (tick what a render
/// includes; click a row to look through it) and the past renders, each
/// opening its report.
fn render_queue(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    ed: &mut Editor,
    past: &[PastRender],
    report: &mut Option<std::time::Instant>,
) {
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    let text = ui.visuals().text_color();
    let muted = theme::egui_rgb(theme::MUTED);
    let total = ed.doc.paths.len() + ed.doc.shots.len();
    let ticked = ed.doc.paths.iter().filter(|p| !p.left_out).count()
        + ed.doc.shots.iter().filter(|s| !s.left_out).count();
    section(ui, "QUEUE", &format!("{ticked} of {total}"));
    if total == 0 {
        ui.weak("Nothing to render yet. Add a camera path or a POV shot in Edit.");
    }
    let mut pick = None;
    for row in ed.doc.rows() {
        let item = match row {
            crate::project::Row::Folder { id, .. } => {
                queue_folder(ui, ed, id);
                continue;
            }
            crate::project::Row::Item {
                folder: Some(f), ..
            } if ed.project.collapsed.contains(&f) => continue,
            crate::project::Row::Item { item, folder } => (item, folder.is_some()),
        };
        let (item, in_folder) = item;
        let active = item == schedule::Item::selected(&ed.sel);
        let (name, left_out, dot, kind, seconds) = match item {
            schedule::Item::Path(i) => {
                let path = &mut ed.doc.paths[i];
                let seconds = path_seconds(rate, path);
                (&path.name, &mut path.left_out, None, "Path", seconds)
            }
            schedule::Item::Shot(i) => {
                let shot = &mut ed.doc.shots[i];
                let dot = tl
                    .and_then(|tl| editor::shot_life(tl, shot))
                    .map_or(muted, |l| theme::team_egui(l.team));
                let kind = if shot.is_follow() { "Follow" } else { "POV" };
                (
                    &shot.name,
                    &mut shot.left_out,
                    Some(dot),
                    kind,
                    rate.seconds(shot.end - shot.start.0),
                )
            }
        };
        ui.push_id(item, |ui| {
            ui.horizontal(|ui| {
                if in_folder {
                    ui.add_space(14.0);
                }
                let mut on = !*left_out;
                if ui
                    .checkbox(&mut on, "")
                    .on_hover_text("Include this shot in the render")
                    .changed()
                {
                    *left_out = !on;
                }
                let colour = if on { text } else { muted };
                let detail = format!("{kind} · {}", seconds_label(seconds));
                let row = list_row(ui, active, dot, runs(ui, &[(name, colour)]), &detail);
                if row.on_hover_text(format!("Preview {name}")).clicked() {
                    pick = Some(item);
                }
            })
        });
    }
    if let Some(item) = pick {
        item.open(tl, playback, ed);
    }
    if total > 1 {
        ui.horizontal(|ui| {
            let mut all = None;
            if ui.small_button("All").clicked() {
                all = Some(false);
            }
            ui.weak("·");
            if ui.small_button("None").clicked() {
                all = Some(true);
            }
            if let Some(out) = all {
                ed.doc.paths.iter_mut().for_each(|p| p.left_out = out);
                ed.doc.shots.iter_mut().for_each(|s| s.left_out = out);
            }
        });
    }

    section(ui, "PAST RENDERS", &past.len().to_string());
    if past.is_empty() {
        ui.weak("Renders from this session show here, each with its report.");
    }
    for p in past {
        let (dot, what) = match &p.stage {
            RenderStage::Failed { .. } => (ERROR, "failed"),
            RenderStage::Finished { report, .. } if report.passed() => (PASS, ""),
            _ => (WARN, "check"),
        };
        let when = ago(p.ended.elapsed());
        let detail = if what.is_empty() {
            when
        } else {
            format!("{what} · {when}")
        };
        let r = list_row(
            ui,
            *report == Some(p.ended),
            Some(dot),
            runs(ui, &[(&p.label, text)]),
            &detail,
        );
        if r.on_hover_text("Open its report").clicked() {
            *report = Some(p.ended);
        }
    }
    // "N min ago" moves on by itself: `redraw::IDLE_WAKE` redraws it.
}

/// The timeline's top edge: drag it to set the timeline's height (saved in
/// `settings.ron` when the drag ends), double-click to fit the content
/// again.
fn timeline_edge(
    ctx: &egui::Context,
    root: &egui::Ui,
    panel: Rect,
    window: f32,
    state: &mut UiState,
    rec: &mut Recording,
) {
    let edge = Rect::from_x_y_ranges(panel.x_range(), panel.top() - 3.0..=panel.top() + 3.0);
    let resp = root
        .interact(
            edge,
            egui::Id::new("timeline-top-edge"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text("Drag to resize the timeline · double-click to fit its tracks");
    if resp.hovered() || resp.dragged() {
        root.painter().hline(
            panel.x_range(),
            panel.top(),
            Stroke::new(2.0, theme::egui_rgb(theme::ACCENT)),
        );
    }
    if resp.dragged()
        && let Some(p) = ctx.pointer_latest_pos()
    {
        state.timeline_drag = crate::timeline::clamp_height(Some(panel.bottom() - p.y), window);
    }
    let save = if resp.double_clicked() {
        state.timeline_drag = None;
        Some(None)
    } else if resp.drag_stopped() {
        state.timeline_drag.take().map(Some)
    } else {
        None
    };
    if let Some(h) = save
        && rec.user.settings.timeline_height != h
    {
        rec.user.settings.timeline_height = h;
        if let Err(e) = rec.user.save() {
            rec.user.notice = Some(editor::Notice::Error(format!("{e:#}")));
        }
    }
}

/// A shot-list folder in the Render queue: its tick sets every item in it
/// (shown part-ticked when only some are queued), its chevron hides them.
fn queue_folder(ui: &mut egui::Ui, ed: &mut Editor, id: u32) {
    let items = ed.doc.folder_items(id);
    let left_out = |doc: &Document, item: schedule::Item| match item {
        schedule::Item::Path(i) => doc.paths[i].left_out,
        schedule::Item::Shot(i) => doc.shots[i].left_out,
    };
    let ticked = items.iter().filter(|&&i| !left_out(&ed.doc, i)).count();
    let name = ed
        .doc
        .folder(id)
        .map_or_else(String::new, |f| f.name.clone());
    let open = !ed.project.collapsed.contains(&id);
    ui.push_id(("queue-folder", id), |ui| {
        ui.horizontal(|ui| {
            let mut all = !items.is_empty() && ticked == items.len();
            if ui
                .add_enabled(
                    !items.is_empty(),
                    egui::Checkbox::without_text(&mut all)
                        .indeterminate(ticked > 0 && ticked < items.len()),
                )
                .on_hover_text("Include everything in this folder in the render")
                .changed()
            {
                for &item in &items {
                    match item {
                        schedule::Item::Path(i) => ed.doc.paths[i].left_out = !all,
                        schedule::Item::Shot(i) => ed.doc.shots[i].left_out = !all,
                    }
                }
            }
            let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
            crate::timeline::expander(
                ui.painter(),
                r.center(),
                open,
                theme::egui_rgb(theme::MUTED),
            );
            let label = ui.add(
                egui::Label::new(egui::RichText::new(&name).font(theme::semibold(13.0)))
                    .sense(Sense::click())
                    .truncate(),
            );
            ui.weak(format!("{ticked} of {}", items.len()));
            if (resp.clicked() || label.clicked()) && !ed.project.collapsed.remove(&id) {
                ed.project.collapsed.insert(id);
            }
        });
    });
}

/// A past render's report in its own window: the results, or why it
/// failed, and (for the newest) what happened to CS2's settings.
fn report_window(
    ctx: &egui::Context,
    (tl, status): (Option<&Timeline>, &DemoStatus),
    windows: &mut Windows,
    playback: &mut Playback,
    ed: &mut Editor,
    rec: &Recording,
    open: &mut Option<std::time::Instant>,
) {
    let Some(at) = *open else {
        return;
    };
    let Some((i, past)) = rec.rec.past.iter().enumerate().find(|(_, p)| p.ended == at) else {
        *open = None;
        return;
    };
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    let mut retry = None;
    let failed = matches!(past.stage, RenderStage::Failed { .. });
    let title = if failed {
        format!("{} failed", past.label)
    } else {
        format!("Render report: {}", past.label)
    };
    let mut keep = true;
    egui::Window::new(title)
        .id(egui::Id::new("render-report"))
        .open(&mut keep)
        .collapsible(false)
        .resizable(true)
        .default_width(440.0)
        .show(ctx, |ui| {
            ui.weak(format!("Ended {}", ago(past.ended.elapsed())));
            if !past.retry.is_empty() {
                let same_demo = matches!(status,DemoStatus::Ready{path,..} if *path == past.demo);
                let items = if same_demo {schedule::retry_items(&ed.doc,&past.retry)} else {None};
                let label = if failed {"Requeue interrupted batch".to_owned()} else {format!("Queue only failed shots ({})",past.retry.len())};
                if ui.add_enabled(items.is_some() && !rec.rec.busy(),egui::Button::new(label)).on_disabled_hover_text("Open the original demo and unchanged shots. Each take must match exactly once and recording must be idle.").clicked() {retry = items;}
                ui.weak("Replaces queue ticks for review. Uses current output settings and does not start CS2.");
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(ctx.content_rect().height() * 0.6)
                .show(ui, |ui| {
                    match &past.stage {
                        RenderStage::Failed { dir, error } => {
                            ui.colored_label(ERROR, error);
                            if let Some(d) = dir {
                                folder_button(ui, d);
                            }
                        }
                        RenderStage::Finished { dir, report } => {
                            batch_results(ui, rate, playback, ed, dir, report);
                        }
                        _ => {}
                    }
                    if i == 0 {
                        let guard = rec.rec.guard();
                        if let Some(line) = guard_line(&guard) {
                            if matches!(guard, GuardStage::Failed(_) | GuardStage::Left) {
                                ui.colored_label(ERROR, line);
                            } else {
                                ui.weak(line);
                            }
                        }
                    }
                });
        });
    if let Some(items) = retry {
        for (i, path) in ed.doc.paths.iter_mut().enumerate() {
            path.left_out = !items.contains(&schedule::Item::Path(i));
        }
        for (i, shot) in ed.doc.shots.iter_mut().enumerate() {
            shot.left_out = !items.contains(&schedule::Item::Shot(i));
        }
        items[0].open(tl, playback, ed);
        windows.open_render();
        keep = false;
    }
    if !keep {
        *open = None;
    }
}

/// In the Render workspace the viewport looks through the selected queue
/// item: the selected POV shot's player's eyes, else the active path's
/// camera. `saved` holds the Edit view (Free/Path and the watched player),
/// put back on leaving.
fn render_view(
    saved: &mut Option<(bool, Option<u16>)>,
    item: &mut Option<(Option<usize>, usize)>,
    rendering: bool,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    ed: &mut Editor,
) {
    if !rendering {
        *item = None;
        if let Some((wanted, watch)) = saved.take() {
            match watch {
                Some(p) => ed.view.watch_player(p),
                None => ed.view.set_path(wanted),
            }
        }
        return;
    }
    if saved.is_none() {
        *saved = Some((ed.view.wanted, ed.view.watch));
    }
    // On entering, and when another item is selected, put the playhead
    // inside what the viewport looks through, so it shows from the first
    // frame. Not before the demo is in and a project's saved view is back.
    let now = (ed.sel.shot, ed.sel.path);
    if tl.is_some() && ed.project.pending_view.is_none() && *item != Some(now) {
        *item = Some(now);
        let range = match ed.sel.active_shot(&ed.doc) {
            Some(s) => Some((s.start, s.end)),
            None => ed
                .sel
                .active(&ed.doc)
                .and_then(|p| Some((p.keys().first()?.tick, p.keys().last()?.tick))),
        };
        if let Some((a, b)) = range
            && !(a.0..=b.0).contains(&playback.tick.0)
        {
            playback.playing = false;
            playback.tick = a;
        }
    }
    if let Some(shot) = ed.sel.active_shot(&ed.doc) {
        if let Some(p) = tl.and_then(|tl| editor::player_index(tl, shot.player))
            && ed.view.watch != Some(p)
        {
            ed.view.watch_player(p);
        }
    } else if !ed.doc.paths.is_empty() && ed.view.mode() != ViewMode::Path {
        ed.view.set_path(true);
    }
}

/// The Render workspace's line over the viewport: what it looks through.
fn render_view_label(ctx: &egui::Context, rest: Rect, ed: &Editor) {
    let (text, good) = if let Some(s) = ed.sel.active_shot(&ed.doc) {
        if ed.view.pose.is_some() {
            let how = match &s.follow {
                Some(f) => format!(
                    "follow camera, {}",
                    f.framing().unwrap_or("custom framing").to_lowercase()
                ),
                None => "through the player's eyes".to_owned(),
            };
            (format!("{} · {how}", s.name), true)
        } else {
            (format!("{} · not alive at the playhead", s.name), false)
        }
    } else if let Some(p) = ed.sel.active(&ed.doc) {
        match preview_text(&ed.preview, "K") {
            Some((_, true)) => (format!("{} · through the path camera", p.name), true),
            Some((t, false)) => (format!("{} · {t}", p.name), false),
            None => (p.name.clone(), false),
        }
    } else {
        ("Nothing to render yet".to_owned(), false)
    };
    view_label(ctx, rest, text, good);
}

fn view_label(ctx: &egui::Context, rest: Rect, text: String, good: bool) {
    egui::Area::new("render-view-label".into())
        .order(egui::Order::Middle)
        .fixed_pos(rest.left_top() + vec2(10.0, 10.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::tint(theme::S1, 220))
                .inner_margin(egui::Margin::symmetric(8, 4))
                .corner_radius(4.0)
                .show(ui, |ui| {
                    // An area offers the width it had: after a short text, a
                    // longer one would be broken into a narrow column.
                    ui.set_max_width((rest.width() - 36.0).max(0.0));
                    let t = egui::RichText::new(text);
                    ui.label(if good { t } else { t.color(WARN) });
                });
        });
}

/// The Render workspace's right panel: the preset, Output / Look /
/// Advanced tabs, and a sticky footer with the checklist, Start and
/// Export. While a render runs it is a progress view instead.
#[allow(clippy::too_many_arguments)]
fn render_panel(
    ui: &mut egui::Ui,
    rate: TickRate,
    tl: Option<&Timeline>,
    (patch_warning, demo_unreadable): (Option<&str>, Option<&str>),
    cfg: &AppConfig,
    playback: &mut Playback,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    ed: &mut Editor,
    rec: &mut Recording,
) {
    let demo_ready = tl.is_some();
    let busy = rec.rec.busy();
    crate::look_test::set_column(ui.ctx(), ui.max_rect());
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Render").font(theme::semibold(17.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !busy && !rec.renderers.on() {
                preset_combo(ui, &rec.user, &mut ed.doc.render);
            }
        });
    });
    ui.separator();
    // A CS2 render always shows its own progress.
    if !busy {
        crate::renderer::panel::switch(ui, &mut rec.renderers);
        if rec.renderers.on() {
            renderer_column(ui, rate, cfg, windows, commands, ed, rec);
            return;
        }
    }
    let root = cfg.0.render_root(ed.doc.render.output_dir.as_deref());
    rec.env.refresh(&root, &cfg.0.installs);
    if busy {
        egui::ScrollArea::vertical().show(ui, |ui| render_progress(ui, rec));
        return;
    }

    let (scope, shots) = queued(&ed.doc);
    let count = scope.len() + shots.len();
    widgets::segmented(
        ui,
        &mut windows.selected_only,
        &[
            (
                true,
                "Selected shot",
                "Record just the current take, without changing the queue",
            ),
            (
                false,
                &format!("Queue ({count})"),
                "Record checked takes in shot-list order",
            ),
        ],
    );
    let single = windows.selected_only;
    let (test_scope, test_shots) = selected_scope(&ed.doc, &ed.sel);
    let in_scope: Vec<CameraPath> = scope.iter().map(|&i| ed.doc.paths[i].clone()).collect();
    let one_path = test_scope
        .first()
        .map_or(&[][..], |&i| std::slice::from_ref(&ed.doc.paths[i]));
    let queued_estimate = scope_estimate(&ed.doc.render, rate, &in_scope, &shots);
    let one_estimate = scope_estimate(&ed.doc.render, rate, one_path, &test_shots);
    let (estimate, seconds, counts) = if single {
        (
            one_estimate,
            queue_seconds(rate, one_path, &test_shots),
            (one_path.len(), test_shots.len()),
        )
    } else {
        (
            queued_estimate,
            queue_seconds(rate, &in_scope, &shots),
            (scope.len(), shots.len()),
        )
    };
    let reshade = match crate::reshade_setup::shown(ui.ctx()) {
        crate::reshade_setup::Status::Working => None,
        crate::reshade_setup::Status::Installed(_) => Some(true),
        crate::reshade_setup::Status::Missing(_) => Some(false),
    };
    let check = |scope: &[usize], shots: &[PovShot], estimate: Option<(u64, usize)>| {
        render_checklist(&CheckInput {
            rate,
            demo_ready,
            demo_unreadable,
            patch_warning,
            checking: !rec.env.ready,
            installs_error: rec.env.installs_error.as_deref(),
            hlae_too_old: rec.env.hlae_too_old.as_deref(),
            in_game_folder: rec.env.in_game_folder,
            settings_error: ed.doc.render.validate().err().map(|e| format!("{e:#}")),
            ffmpeg_missing: needs_ffmpeg(&ed.doc.render) && rec.env.ffmpeg.is_none(),
            ffmpeg_found: rec.env.ffmpeg.is_some(),
            custom_preset: RenderFormat::of(&ed.doc.render) == RenderFormat::Custom,
            short_of_space: estimate.is_some_and(|(b, _)| rec.env.free.is_some_and(|f| b > f)),
            paths: &ed.doc.paths,
            scope,
            shots,
            visuals: &ed.doc.render.visuals,
            lut_exists: crate::files::is_file_cached,
            reshade,
            game_reshade_ini: rec.env.game_reshade_ini.as_deref(),
        })
    };
    let mut items = check(&scope, &shots, queued_estimate);
    // Keep the two checklists separate: Test all looks always uses the queue.
    let mut test_items = check(&test_scope, &test_shots, one_estimate);
    if single {
        test_items.extend(crate::wall_check::checklist(
            &ed.wall,
            &ed.doc.paths,
            &test_scope,
            rate,
        ));
    }
    items.extend(crate::wall_check::checklist(
        &ed.wall,
        &ed.doc.paths,
        &scope,
        rate,
    ));
    // One CS2 at a time: a body capture owns the game and its settings.
    if rec.bodies.lock().capturing.is_some() {
        let line = CheckItem::problem(widgets::Dot::Error, "Capturing a body in CS2", None);
        items.push(line.clone());
        test_items.push(line);
    }
    // Both want the graphics card and most of the memory.
    if let Some(label) = rec.renderers.at_work() {
        let words = format!("{label} is rendering");
        let line = CheckItem::problem(widgets::Dot::Error, words, None);
        items.push(line.clone());
        test_items.push(line);
    }

    // The buttons never scroll. A long list of problems does, so the tabs and
    // settings keep some room.
    let list = checks_height(ui.available_height());
    egui::Panel::bottom("render-footer")
        .resizable(false)
        .show(ui, |ui| {
            render_footer(
                ui,
                list,
                (&items, &test_items),
                counts,
                seconds,
                playback,
                windows,
                commands,
                ed,
                rec,
            )
        });
    let id = egui::Id::new("render-tab");
    let mut tab =
        ui.data(|d| d.get_temp::<RenderTab>(id))
            .unwrap_or(match cfg.0.render_tab.as_deref() {
                Some("look") => RenderTab::Look,
                Some("advanced") => RenderTab::Advanced,
                _ => RenderTab::Output,
            });
    ui.add_space(4.0);
    widgets::segmented(
        ui,
        &mut tab,
        &[
            (
                RenderTab::Output,
                "Output",
                "Format, size, frame rate and the render folder",
            ),
            (
                RenderTab::Look,
                "Look",
                "What shows while recording: HUD, kill feed, names over players…",
            ),
            (
                RenderTab::Advanced,
                "Advanced",
                "Pre-roll, configs, console commands and presets",
            ),
        ],
    );
    ui.data_mut(|d| d.insert_temp(id, tab));
    ui.add_space(6.0);
    // Never over the footer: egui's least height is 64, more than a small
    // window leaves here.
    let rest = egui::ScrollArea::vertical().min_scrolled_height(0.);
    rest.show(ui, |ui| {
        let r = &mut ed.doc.render;
        match tab {
            RenderTab::Output => {
                output_options(ui, &root, estimate, rec.env.free, commands, r);
            }
            RenderTab::Look => {
                let presets = rec.user.settings.all_visual_presets();
                let waiting = waiting(ed.doc.looks(), &presets);
                let v = &mut ed.doc.render.visuals;
                look_tab(ui, &rec.user, v, &presets, &waiting);
                ui.add_space(6.0);
                player_names_card(ui, tl, &mut ed.doc.names, &mut ed.project);
            }
            RenderTab::Advanced => advanced_settings(ui, &mut rec.user, r),
        }
    });
}

/// The Render column while an add-on is picked.
fn renderer_column(
    ui: &mut egui::Ui,
    rate: TickRate,
    cfg: &AppConfig,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    ed: &Editor,
    rec: &mut Recording,
) {
    use crate::renderer::panel::{Do, Shot, column};
    let doc = &ed.doc;
    let selected = match ed.sel.active_shot(doc) {
        Some(s) => Some((s.name.as_str(), rate.seconds(s.end - s.start.0))),
        None => ed
            .sel
            .active(doc)
            .map(|p| (p.name.as_str(), path_seconds(rate, p))),
    };
    let shot = Shot {
        selected,
        size: (doc.render.width, doc.render.height),
        fps: doc.render.fps,
        chosen: cfg.0.render_root(doc.render.output_dir.as_deref()),
    };
    match column(ui, &mut rec.renderers, &shot) {
        Some(Do::Browse) => drop(commands.write(AppCommand::Pick(PickFor::RenderFolder))),
        Some(Do::Settings) => windows.open_settings(SettingsPage::Addons),
        None => {}
    }
}

/// The most height the Record column's list of checks takes, of the `column`'s
/// height below its switches: what the footer's buttons (about 160) and the
/// tabs with a little of the settings (110) leave, but at least two lines. In a
/// column too short for that the settings go first, then the second line.
fn checks_height(column: f32) -> f32 {
    (column - 270.).max((column - 170.).clamp(24., 48.))
}

/// `rows` as high as they are, scrolling only above `limit`. In a panel that
/// is as high as what it holds, a plain `ScrollArea` takes the panel's last
/// height as its limit, so neither would ever grow.
fn checks_list(ui: &mut egui::Ui, limit: f32, rows: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt("record-checks")
        .max_height(limit)
        .min_scrolled_height(limit)
        .show(ui, rows);
}

/// The sticky footer: one line that says whether the queue is ready (the
/// checks open on demand), every problem with its Fix (at most `list` high,
/// then they scroll), Start and Export.
#[allow(clippy::too_many_arguments)]
fn render_footer(
    ui: &mut egui::Ui,
    list: f32,
    (queue_items, test_items): (&[CheckItem], &[CheckItem]),
    (paths, shots): (usize, usize),
    seconds: f64,
    playback: &mut Playback,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    ed: &mut Editor,
    rec: &mut Recording,
) {
    ui.add_space(6.0);
    let mut fix = None;
    let dot_row = |ui: &mut egui::Ui, dot: widgets::Dot| {
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 16.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, dot.color());
    };
    let single = windows.selected_only;
    let items = if single { test_items } else { queue_items };
    let caption = if single {
        "Record selected in CS2".to_string()
    } else {
        let n = paths + shots;
        format!("Record {n} shot{} in CS2", if n == 1 { "" } else { "s" })
    };
    let blocked = items.iter().any(CheckItem::blocks);
    let warned = items.iter().any(|i| i.dot != widgets::Dot::Ok);
    let open_id = egui::Id::new("render-checks-open");
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
    egui::Sides::new().shrink_left().show(
        ui,
        |ui| {
            let (dot, state) = if blocked {
                (widgets::Dot::Error, "Not ready")
            } else if warned {
                (widgets::Dot::Warn, "Ready")
            } else {
                (widgets::Dot::Ok, "Ready")
            };
            dot_row(ui, dot);
            let n = paths + shots;
            let line = match n {
                0 => state.to_owned(),
                1 => format!("{state} · 1 shot · {seconds:.1} s"),
                n => format!("{state} · {n} shots · {seconds:.1} s"),
            };
            let r =
                ui.add(egui::Label::new(egui::RichText::new(line).color(dot.color())).truncate());
            if n > 0 {
                r.on_hover_text(scope_words(paths, shots));
            }
        },
        |ui| {
            let arrow = if open { "▾" } else { "▸" };
            let n = items.len();
            if ui
                .add(egui::Button::new(format!("{arrow} {n} checks")).frame(false))
                .on_hover_text("Every check, passed or not")
                .clicked()
            {
                open = !open;
            }
        },
    );
    ui.data_mut(|d| d.insert_temp(open_id, open));
    let summary = if open { ok_summary(items) } else { None };
    // Nothing to list: no empty line between the status and the button.
    if warned || summary.is_some() {
        checks_list(ui, list, |ui| {
            if let Some(ok) = summary {
                ui.horizontal(|ui| {
                    dot_row(ui, widgets::Dot::Ok);
                    ui.add(egui::Label::new(egui::RichText::new(ok).weak()).wrap());
                });
            }
            // Problems always show, each with its Fix.
            for item in items.iter().filter(|i| i.dot != widgets::Dot::Ok) {
                egui::Sides::new().shrink_left().wrap().show(
                    ui,
                    |ui| {
                        // A path short of keys breathes until it has enough.
                        if matches!(item.fix, Some(Fix::ShowPath(_))) {
                            let a = theme::breathe(ui);
                            ui.scope(|ui| {
                                ui.set_opacity(a);
                                dot_row(ui, item.dot);
                            });
                        } else {
                            dot_row(ui, item.dot);
                        }
                        let r = ui.label(&item.text);
                        if let Some(t) = &item.tip {
                            r.on_hover_text(t);
                        }
                    },
                    |ui| {
                        if let Some(f) = item.fix
                            && ui.button(f.label()).clicked()
                        {
                            fix = Some(f);
                        }
                    },
                );
            }
        });
    }
    match fix {
        Some(Fix::OpenDemo) => {
            commands.write(AppCommand::OpenDemoDialog);
        }
        Some(Fix::SetUpHlae | Fix::InstallReShade) => windows.open_hlae(),
        Some(Fix::UpdateHlae) => crate::hlae_setup::ask_to_update(),
        Some(Fix::RenderSelected) => rec.request(RenderScope::Selected),
        Some(Fix::Paths) => windows.open_settings(SettingsPage::Paths),
        Some(Fix::ChooseFolder) => {
            commands.write(AppCommand::Pick(PickFor::RenderFolder));
        }
        Some(Fix::ShowPath(i)) => {
            *ed.sel = Selection::path_key(i, None);
            if let Some(k) = ed.doc.paths.get(i).and_then(|p| p.keys().first()) {
                playback.playing = false;
                playback.tick = k.tick;
            }
        }
        Some(Fix::ShowWall(i)) => {
            *ed.sel = Selection::path_key(i, None);
            let at = ed.doc.paths.get(i).and_then(|p| {
                ed.wall
                    .show_tick(i, p)
                    .or_else(|| p.keys().first().map(|k| k.tick))
            });
            if let Some(t) = at {
                playback.playing = false;
                playback.tick = t;
            }
        }
        None => {}
    }
    ui.add_space(6.0);
    let size = format!("{}x{}", ed.doc.render.width, ed.doc.render.height);
    let start = ui
        .add_enabled_ui(!blocked, |ui| {
            let w = ui.available_width();
            theme::primary_button_sized(
                ui,
                egui::RichText::new(caption).font(theme::semibold(15.0)),
                vec2(w, theme::BUTTON_HEIGHT + 8.0),
            )
        })
        .inner
        .on_hover_text(if single {
            format!("Record only the selection through HLAE (windowed {size}, -insecure). Queue ticks stay as they are.")
        }else{
            format!("One CS2 launch through HLAE (windowed {size}, -insecure) records the checked shots in shot-list order, each into its own folder, and checks each one")
        })
        .on_disabled_hover_text("Fix the red lines above first");
    onboarding::anchor(ui.ctx(), onboarding::Anchor::RenderFooter, start.rect);
    if start.clicked() {
        rec.request(if single {
            RenderScope::Selected
        } else {
            RenderScope::Queued
        });
    }
    if let Some(scope) = crate::look_test::buttons(
        ui,
        (queue_items, test_items),
        rec.env.ffmpeg.is_some(),
        ed.sel.active_shot(&ed.doc).is_some() || ed.sel.active(&ed.doc).is_some(),
        ed.doc.paths.iter().any(|p| !p.left_out) || ed.doc.shots.iter().any(|s| !s.left_out),
    ) {
        rec.tests.start(scope, &mut rec.start);
    }
    let w = ui.available_width();
    if ui
        .add_enabled(
            ed.sel.active(&ed.doc).is_some(),
            egui::Button::new("Export campath only")
                .frame(false)
                .min_size(vec2(w, theme::BUTTON_HEIGHT)),
        )
        .on_hover_text("Write the active path as an HLAE campath file, without starting CS2")
        .on_disabled_hover_text("Add a camera path first")
        .clicked()
    {
        rec.export.write(ExportCampath);
    }
    match &rec.rec.export {
        Some(Notice::Info(m)) => {
            ui.weak(m);
        }
        Some(Notice::Error(m)) => {
            ui.colored_label(ERROR, m);
        }
        None => {}
    }
    // A render refused before it had a folder (it never reaches the past
    // renders).
    if let RenderStage::Failed { dir: None, error } = rec.rec.stage() {
        ui.colored_label(ERROR, error);
    }
    ui.add_space(4.0);
}

/// The drawer while a render runs: the steps, a progress bar, the time
/// and the folder.
fn render_progress(ui: &mut egui::Ui, rec: &Recording) {
    let stage = rec.rec.stage();
    let guard = rec.rec.guard();
    // Editing the next queue must not rewrite the running job's details.
    let s = &rec.rec.settings;
    let format = RenderFormat::of(s);
    // A drawn crosshair or the sound also need the FFmpeg step; it shows
    // once the render gets there.
    let after = format == RenderFormat::Png
        || (format.is_sequence() && s.frames_video.is_some())
        || matches!(stage, RenderStage::MakingVideo { .. });
    let steps = progress_steps(&stage, matches!(guard, GuardStage::Waiting(_)), after);
    let fraction = render_progress_fraction(&steps, &stage);
    ui.add_space(6.0);
    let title = if rec.rec.test {
        format!("Testing the look of {}", rec.rec.label)
    } else {
        format!("Rendering {}", rec.rec.label)
    };
    ui.label(egui::RichText::new(title).font(theme::semibold(15.0)));
    crate::look_test::cancel_button(ui, &rec.rec);
    ui.add_space(4.0);
    ui.weak(rec.rec.output.display().to_string());
    let current = match &stage {
        RenderStage::Recording {
            finished, frames, ..
        } => {
            if frames.total > 0 {
                ui.label(format!(
                    "{} / {} frames captured",
                    frames.done, frames.total
                ));
            }
            Some(*finished)
        }
        RenderStage::MakingVideo { done, .. } => Some(*done),
        _ => None,
    };
    if let Some(n) = current
        && let Some(take) = rec.rec.takes.get(n)
    {
        ui.strong(format!("{:02} · {}", n + 1, take.name()));
    }
    let elapsed = rec.rec.elapsed().map_or(String::new(), fmt_time);
    ui.add(
        egui::ProgressBar::new(fraction)
            .fill(theme::egui_rgb(theme::ACCENT))
            .desired_height(8.0)
            .corner_radius(4)
            .animate(false),
    );
    if !elapsed.is_empty() {
        ui.weak(match &stage {
            RenderStage::Recording { left: Some(l), .. } => {
                format!("{elapsed} so far · {}", fmt_left(*l))
            }
            RenderStage::Recording { frames, .. } if frames.total > 0 => {
                format!("{elapsed} so far · estimating time left")
            }
            _ => format!("{elapsed} so far"),
        });
    }
    ui.add_space(8.0);
    for (text, state) in &steps {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::hover());
            match state {
                StepState::Now => {
                    egui::Spinner::new().size(12.0).paint_at(ui, r.shrink(2.0));
                }
                StepState::Done => {
                    ui.painter().circle_filled(r.center(), 4.0, theme::OK);
                }
                StepState::Todo => {
                    ui.painter().circle_stroke(
                        r.center(),
                        4.0,
                        Stroke::new(1.0, theme::egui_rgb(theme::MUTED)),
                    );
                }
            }
            let t = egui::RichText::new(text);
            ui.label(match state {
                StepState::Now => t.color(theme::egui_rgb(theme::TEXT)),
                StepState::Done => t,
                StepState::Todo => t.weak(),
            });
        });
    }
    ui.add_space(8.0);
    match &stage {
        RenderStage::Recording { dir, .. } => {
            ui.weak(
                "CS2 loads the demo, seeks to each pre-roll and records the paths. Leave the \
                 game window alone until it finishes.",
            );
            folder_button(ui, dir);
        }
        RenderStage::MakingVideo { dir, pngs, .. } => {
            ui.weak(if *pngs {
                "The TGAs are kept until every PNG exists."
            } else {
                "The frames are kept until the video exists."
            });
            folder_button(ui, dir);
        }
        RenderStage::Launching { dir } => folder_button(ui, dir),
        RenderStage::Finished { dir, .. } | RenderStage::Failed { dir: Some(dir), .. } => {
            ui.weak("The recording is over; waiting for CS2 to close.");
            folder_button(ui, dir);
        }
        _ => {}
    }
    // The progress comes from a background thread: `redraw::IDLE_WAKE`
    // picks it up.
}

/// The Output tab: format, size and frame rate, the folder, frames to
/// video, and the disk estimate.
fn output_options(
    ui: &mut egui::Ui,
    root: &std::path::Path,
    estimate: Option<(u64, usize)>,
    free: Option<u64>,
    commands: &mut MessageWriter<AppCommand>,
    r: &mut RenderSettings,
) {
    section(ui, "SHARED OUTPUT", "");
    ui.horizontal(|ui| {
        ui.strong("Destination");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Browse…").clicked() {
                commands.write(AppCommand::Pick(PickFor::RenderFolder));
            }
        });
    });
    let mut out = r
        .output_dir
        .as_ref()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    if ui.add(egui::TextEdit::singleline(&mut out).hint_text(root.display().to_string()).desired_width(f32::INFINITY))
        .on_hover_text("Clear to use the default folder. --render-dir overrides this project setting. Never use CS2's game folder.")
        .changed() {
        let t = out.trim().trim_matches('"');
        r.output_dir = (!t.is_empty()).then(|| PathBuf::from(t));
    }
    ui.add(
        egui::Label::new(
            egui::RichText::new(format!("Writing to {}", root.display()))
                .small()
                .weak(),
        )
        .wrap(),
    );
    ui.separator();
    egui::Grid::new("render-video-grid")
        .num_columns(2)
        .spacing(vec2(8.0, 6.0))
        .show(ui, |ui| {
            ui.label("Format");
            let mut format = RenderFormat::of(r);
            egui::ComboBox::from_id_salt("render-format")
                .selected_text(format.label())
                .show_ui(ui, |ui| {
                    for f in RenderFormat::ALL {
                        ui.selectable_value(&mut format, f, f.label());
                    }
                })
                .response
                .on_hover_text(
                    "One of HLAE's recording presets (mirv_streams record screen settings). \
                 Image sequences write one file per frame.",
                );
            if format != RenderFormat::of(r) {
                if format == RenderFormat::Custom {
                    // No preset: the box below fills it in.
                    r.preset = None;
                } else {
                    format.apply(r);
                }
            }
            ui.end_row();
            if format == RenderFormat::Custom {
                ui.label("HLAE preset");
                let mut preset = r.preset.clone().unwrap_or_default();
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut preset)
                            .hint_text("keep HLAE's")
                            .desired_width(140.0),
                    )
                    .on_hover_text(
                        "mirv_streams record screen settings <preset>. Empty keeps whatever \
                     HLAE is set to.",
                    )
                    .changed()
                {
                    let p = preset.trim();
                    r.preset = (!p.is_empty()).then(|| p.to_string());
                }
                ui.end_row();
            }
            if format == RenderFormat::Mp4 {
                ui.label("Quality");
                mp4_quality(ui, "render-mp4-quality", &mut r.mp4_crf);
                ui.end_row();
            }
            ui.label("Size");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut r.width)
                        .range(MIN_WIDTH..=MAX_WIDTH)
                        .clamp_existing_to_range(false),
                );
                ui.label("x");
                ui.add(
                    egui::DragValue::new(&mut r.height)
                        .range(MIN_HEIGHT..=MAX_HEIGHT)
                        .clamp_existing_to_range(false),
                );
            })
            .response
            .on_hover_text(
                "CS2 always runs windowed, at this size. The path camera's letterbox \
             follows it.",
            );
            ui.end_row();
            ui.label("Frame rate");
            ui.add(
                egui::DragValue::new(&mut r.fps)
                    .range(1.0..=1000.0)
                    .clamp_existing_to_range(false)
                    .suffix(" fps"),
            );
            ui.end_row();
        });
    if RenderFormat::of(r).is_sequence() {
        frames_video_row(ui, r);
    }
    ui.checkbox(&mut r.path_audio, "Sound for camera paths")
        .on_hover_text(
            "Record the game's sound for camera paths and add it to the video. POV shots have their own Audio setting (on by default).",
        );
    let free_text = free.map_or_else(
        || "free space unknown".to_owned(),
        |b| format!("{} free", gib(b)),
    );
    let format = RenderFormat::of(r);
    match estimate {
        Some((bytes, frames)) => {
            let room = match free {
                Some(f) if bytes > f => "not enough space".to_owned(),
                Some(f) if bytes.saturating_mul(4) < f => "plenty of space".to_owned(),
                _ => free_text,
            };
            ui.weak(format!("About {} ({frames} frames), {room}", gib(bytes)));
            if format == RenderFormat::Png {
                ui.weak("That counts each frame's TGA and its PNG; a shot's TGAs go once it is converted, unless kept.");
            }
        }
        None if format.is_sequence() => {
            ui.weak(format!("Frames: {free_text}"));
        }
        None if format != RenderFormat::Custom => {
            ui.weak(format!("No size estimate for video · {free_text}"));
        }
        None => {}
    }
}

/// Pre-roll, configs, commands, what runs before recording, quitting CS2,
/// and saving presets.
fn advanced_settings(ui: &mut egui::Ui, user: &mut UserSettingsFile, r: &mut RenderSettings) {
    ui.horizontal(|ui| {
        ui.label("Pre-roll");
        ui.add(
            egui::DragValue::new(&mut r.preroll_ticks)
                .range(0..=6400)
                .clamp_existing_to_range(false)
                .suffix(" ticks"),
        )
        .on_hover_text("Demo ticks played before the first key, so the game has settled");
    });
    config_list(ui, r);
    ui.label("Console commands, one per line (run after the configs):");
    let mut text = r.commands.join("\n");
    if ui
        .add(
            egui::TextEdit::multiline(&mut text)
                .desired_rows(2)
                .hint_text("cl_drawhud 0")
                .code_editor(),
        )
        .changed()
    {
        r.commands = text
            .split('\n')
            .map(|c| c.trim_end_matches('\r').to_string())
            .collect();
    }
    egui::CollapsingHeader::new("What runs before recording")
        .default_open(false)
        .show(ui, |ui| commands_preview(ui, r));
    ui.checkbox(&mut r.quit_after, "Quit CS2 when the last take is written");
    ui.add_space(4.0);
    preset_save_row(ui, user, r);
}

/// The name typed in the Advanced card's preset row (egui temp data).
const PRESET_NAME: &str = "sightline-preset-name";

/// Whether two render settings do the same. What their looks' presets were
/// when copied doesn't count: a render preset saved before that was kept has
/// none.
fn same_render(a: &RenderSettings, b: &RenderSettings) -> bool {
    let bare = |r: &RenderSettings| {
        let mut r = r.clone();
        r.visuals.from = None;
        r
    };
    bare(a) == bare(b)
}

/// The Render panel header's preset picker.
fn preset_combo(ui: &mut egui::Ui, user: &UserSettingsFile, r: &mut RenderSettings) {
    let presets = &user.settings.presets;
    let current = presets
        .iter()
        .find(|p| same_render(&p.settings, r))
        .map(|p| &p.name);
    let shown = match current {
        Some(n) => n.as_str(),
        None if presets.is_empty() => "No presets",
        None => "Custom",
    };
    egui::ComboBox::from_id_salt("render-preset")
        .selected_text(shown)
        .width(130.0)
        .show_ui(ui, |ui| {
            for p in presets {
                if ui
                    .selectable_label(current == Some(&p.name), &p.name)
                    .clicked()
                {
                    *r = p.settings.clone();
                    r.visuals
                        .note_origin(&user.settings.all_visual_presets(), Place::Project);
                    let name = p.name.clone();
                    ui.data_mut(|d| d.insert_temp(egui::Id::new(PRESET_NAME), name));
                }
            }
            if presets.is_empty() {
                ui.weak("Save one under Advanced");
            }
        })
        .response
        .on_hover_text("Copy a saved preset into this project's render settings");
}

/// Save, update or delete a preset (Advanced card), with its notices.
fn preset_save_row(ui: &mut egui::Ui, user: &mut UserSettingsFile, r: &RenderSettings) {
    let id = egui::Id::new(PRESET_NAME);
    let mut name = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label("Preset");
        ui.add(
            egui::TextEdit::singleline(&mut name)
                .hint_text("name")
                .desired_width(110.0),
        );
        let n = name.trim().to_string();
        let exists = user.settings.find(&n).is_some();
        let writable = user.error.is_none();
        let label = if exists { "Update" } else { "Save" };
        if ui
            .add_enabled(writable && !n.is_empty(), egui::Button::new(label))
            .on_hover_text(
                "Keep these render settings as a preset for every project, in \
                 %APPDATA%\\Sightline\\settings.ron",
            )
            .clicked()
        {
            let saved = user
                .settings
                .upsert(&n, r.clone())
                .and_then(|_| user.save());
            user.notice = Some(match saved {
                Ok(()) => Notice::Info(format!("Saved preset \"{n}\"")),
                Err(e) => Notice::Error(format!("{e:#}")),
            });
        }
        if ui
            .add_enabled(writable && exists, egui::Button::new("Delete"))
            .clicked()
        {
            user.settings.remove(&n);
            user.notice = Some(match user.save() {
                Ok(()) => Notice::Info(format!("Deleted preset \"{n}\"")),
                Err(e) => Notice::Error(format!("{e:#}")),
            });
            name.clear();
        }
    });
    if let Some(e) = &user.error {
        ui.colored_label(WARN, format!("Presets can't be saved: {e}"));
    }
    match &user.notice {
        Some(Notice::Info(m)) => {
            ui.weak(m);
        }
        Some(Notice::Error(m)) => {
            ui.colored_label(ERROR, m);
        }
        None => {}
    }
    ui.data_mut(|d| d.insert_temp(id, name));
}

/// Export the demo's map from CS2 with Source2Viewer-CLI (`map_import`),
/// with progress, Cancel and the last failure. `again`: the map folder has the
/// map, and the new one takes its place.
fn import_row(
    ui: &mut egui::Ui,
    import: &mut MapImport,
    cfg: &AppConfig,
    map_name: &str,
    again: bool,
) {
    if let Some(p) = import.progress() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!(
                "Exporting {} with Source2Viewer-CLI, {} s",
                p.map,
                p.elapsed.as_secs()
            ));
        });
        if p.peak > 0 {
            ui.weak(format!(
                "Memory {} (stopped above {})",
                gib(p.peak),
                gib(MEMORY_CAP)
            ));
        }
        if let Some(line) = &p.last_line {
            ui.weak(line.chars().take(90).collect::<String>());
        }
        let label = if p.cancelling { "Cancelling" } else { "Cancel" };
        if ui
            .add_enabled(!p.cancelling, egui::Button::new(label))
            .clicked()
        {
            import.cancel();
        }
        return;
    }
    let failed = match &import.last {
        Some((m, Err(e))) if m == map_name => Some(e.clone()),
        _ => None,
    };
    if let Some(e) = &failed {
        ui.colored_label(ERROR, format!("Import failed: {e}"));
    }
    let label = if failed.is_some() {
        "Try again"
    } else if again {
        "Import again"
    } else {
        "Import from CS2"
    };
    let then = if again {
        "then show it instead of this one, which stays in use until then"
    } else {
        "then load it"
    };
    if ui
        .button(label)
        .on_hover_text(format!(
            "Export {map_name}'s geometry from your CS2 install with Source2Viewer-CLI into \
             the map folder, {then}. It takes a minute or two and is stopped above {} of \
             memory.",
            gib(MEMORY_CAP)
        ))
        .clicked()
    {
        if again {
            import.start_again(&cfg.0, map_name);
        } else {
            import.start(&cfg.0, map_name);
        }
    }
    if let Some((_, kept)) = import.kept.as_ref().filter(|(m, _)| m == map_name) {
        ui.weak(format!(
            "Sightline can't tell where your earlier map file came from, so it is still in the \
             map folder as {} ({:.0} MB)",
            kept.file,
            kept.bytes as f64 / 1e6
        ));
    }
}

/// The project's config files, in run order, and a field to add one.
fn config_list(ui: &mut egui::Ui, r: &mut RenderSettings) {
    ui.label("Config files, run in order before the commands:");
    let mut remove = None;
    for (i, p) in r.configs.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui.small_button("Remove").clicked() {
                remove = Some(i);
            }
            let name = p.file_name().map_or_else(
                || p.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            ui.label(name).on_hover_text(p.display().to_string());
        });
    }
    if let Some(i) = remove {
        r.configs.remove(i);
    }
    let id = egui::Id::new("sightline-add-config");
    let mut text = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut text)
                .hint_text("path to a .cfg")
                .desired_width(170.0),
        );
        let entered = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = text.trim().trim_matches('"').to_string();
        let added = ui
            .add_enabled(!typed.is_empty(), egui::Button::new("Add"))
            .clicked();
        if (added || entered) && !typed.is_empty() {
            let p = PathBuf::from(typed);
            if !r.configs.contains(&p) {
                r.configs.push(p);
            }
            text.clear();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, text));
}

/// What the configs and the Commands box add up to, as the render will run
/// them. Cached, and re-read every couple of seconds while shown.
#[derive(Clone)]
struct CommandsPreview {
    key: u64,
    at: f64,
    result: Result<Commands, String>,
}

fn hud_help(m: HudMode) -> &'static str {
    match m {
        HudMode::Hidden => {
            "No HUD and no kill feed (cl_drawhud 0, cl_drawhud_force_deathnotices -1)"
        }
        HudMode::KillFeed => {
            "No HUD, but the kill feed stays (cl_drawhud 0, cl_drawhud_force_deathnotices 1)"
        }
        HudMode::CrosshairKillFeed => {
            "The crosshair and the kill feed only (cl_drawhud 1, cl_draw_only_deathnotices 1)"
        }
        HudMode::Game => "Leave the HUD as CS2 has it (your configs and commands still run)",
    }
}

/// What a visual settings editor is for: the options that only act in a
/// POV shot are left out for a camera path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LookFor {
    /// The project's render settings (paths and POV shots).
    Project,
    Path,
    Pov,
    /// A follow shot: the player's kill feed options, but no eyes, so no
    /// gun or crosshair.
    Follow,
}

impl From<TakeKind> for LookFor {
    fn from(kind: TakeKind) -> Self {
        match kind {
            TakeKind::Pov => Self::Pov,
            TakeKind::Follow => Self::Follow,
            TakeKind::Path => Self::Path,
        }
    }
}

/// The visual presets as a row of chips (the Look tab and the prompt
/// before a render): a click copies that preset's settings. The chip of the
/// preset the settings came from is lit while they still match it.
fn preset_chips(ui: &mut egui::Ui, v: &mut Visuals, presets: &[VisualPreset]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        for p in presets {
            let on = v.preset.as_deref() == Some(p.name.as_str()) && v.is_preset(p);
            if ui
                .selectable_label(on, &p.name)
                .on_hover_text(
                    "Copy this preset's settings; changing any of them afterwards \
                     shows \"(customised)\"",
                )
                .clicked()
            {
                *v = Visuals::from_preset(p);
            }
        }
    });
    let label = v.project_label(presets);
    if !presets.iter().any(|p| p.name == label) {
        ui.weak(label);
    }
}

/// Where a preset button leaves its [`Ask`] for the end of the frame.
fn preset_ask_id() -> egui::Id {
    egui::Id::new("sightline-preset-ask")
}

fn ask_preset(ui: &egui::Ui, ask: Ask) {
    ui.data_mut(|d| d.insert_temp(preset_ask_id(), Some(ask)));
}

/// The looks of one preset that wait for the user, with their buttons.
fn waiting_rows(ui: &mut egui::Ui, w: &Waiting) {
    if let Some(line) = w.older_line() {
        ui.label(line);
        if ui.button("Update shots").clicked() {
            ask_preset(ui, Ask::UpdateOlder(w.name.clone()));
        }
    }
    for (line, link) in [
        (w.unsure_line(), Link::Unsure),
        (w.another_line(), Link::Another),
    ] {
        let Some(line) = line else { continue };
        ui.label(line);
        ui.horizontal_wrapped(|ui| {
            if ui.button(format!("Use \"{}\"", w.name)).clicked() {
                ask_preset(ui, Ask::Use(w.name.clone(), link));
            }
            if ui.button("Keep as customised").clicked() {
                ask_preset(ui, Ask::Keep(w.name.clone(), link));
            }
        });
    }
}

/// The HUD and kill feed group's one-line summary.
fn hud_summary(s: &VisualSettings) -> String {
    let mut out = s.hud.label().to_owned();
    match s.radar {
        Radar::Game => {}
        Radar::Shown => out.push_str(" · radar always"),
        Radar::Hidden => out.push_str(" · no radar"),
    }
    out
}

/// The Player view group's one-line summary.
fn player_view_summary(s: &VisualSettings) -> String {
    let vm = &s.viewmodel;
    let gun = if !vm.shown {
        "Gun hidden"
    } else if vm.custom {
        "Gun moved"
    } else {
        "Gun shown"
    };
    let crosshair = match &s.crosshair {
        CrosshairChoice::Own => "own crosshair",
        CrosshairChoice::None => "no crosshair",
        CrosshairChoice::Drawn(_) => "chosen crosshair",
    };
    format!("{gun} · {crosshair}")
}

/// The World group's one-line summary: "Default", up to two changes by
/// name, else how many.
fn world_summary(s: &VisualSettings) -> String {
    let sky = match &s.sky {
        Sky::Map => None,
        Sky::Off => Some("no sky".to_owned()),
        Sky::Swap(m) => Some(format!("sky: {}", sky_name(m))),
    };
    let sky_look = s.sky != Sky::Off && (s.sky_tint.is_some() || s.sky_brightness < 1.0);
    let on: Vec<String> = sky
        .into_iter()
        .chain(
            [
                (s.no_flash, "no flash"),
                (sky_look, "sky tinted"),
                (s.sky != Sky::Off && !s.sky_clouds, "clouds off"),
                (s.no_fog, "no fog"),
                (matches!(s.exposure, Exposure::Fixed(_)), "fixed exposure"),
                (s.no_post_processing, "no post-processing"),
            ]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, name)| name.to_owned()),
        )
        .collect();
    match on.len() {
        0 => "Default".into(),
        1 | 2 => {
            let text = on.join(" · ");
            let mut c = text.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
        n => format!("{n} changes"),
    }
}

/// The World card's sky rows (F2, research §23.9): which sky, then its
/// tint, brightness and cloud layers. The map view can't preview any of it
/// (the exported map has no sky), so the card names what was chosen.
fn sky_options(ui: &mut egui::Ui, s: &mut VisualSettings, id: &str) {
    let skies = skies::shown(ui.ctx());
    ui.horizontal(|ui| {
        ui.label("Sky");
        egui::ComboBox::from_id_salt(("sightline-sky", id))
            .selected_text(s.sky.label())
            .height(320.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut s.sky, Sky::Map, Sky::Map.label());
                ui.selectable_value(&mut s.sky, Sky::Off, Sky::Off.label())
                    .on_hover_text("CS2's own black sky material");
                if let SkyState::Ready(list) = &skies {
                    ui.separator();
                    for m in list.iter().filter(|m| m.as_str() != BLACK_SKY) {
                        let swap = Sky::Swap(m.clone());
                        let on = s.sky == swap;
                        if ui
                            .selectable_label(on, sky_name(m))
                            .on_hover_text(m.as_str())
                            .clicked()
                        {
                            s.sky = swap;
                        }
                    }
                }
            })
            .response
            .on_hover_text("mirv_sky material, set after each seek and put back after the take");
    });
    match &skies {
        SkyState::Idle | SkyState::Reading => {
            ui.weak("Reading the game's skies…");
        }
        SkyState::Failed(e) => {
            ui.weak("Other skies need CS2's files")
                .on_hover_text(e.as_ref());
        }
        SkyState::Ready(_) => {}
    }
    if s.sky == Sky::Off {
        return;
    }
    ui.indent(("sightline-sky-look", id), |ui| {
        ui.horizontal(|ui| {
            let mut tint = s.sky_tint.is_some();
            if ui
                .checkbox(&mut tint, "Tint")
                .on_hover_text("mirv_sky color: multiplies the sky, clouds too")
                .changed()
            {
                s.sky_tint = tint.then_some([255, 200, 160]);
            }
            if let Some(c) = &mut s.sky_tint {
                ui.color_edit_button_srgb(c);
            }
        });
        ui.horizontal(|ui| {
            ui.label("Brightness");
            ui.add(
                egui::Slider::new(&mut s.sky_brightness, 0.0..=1.0)
                    .clamping(egui::SliderClamping::Edits)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                    .custom_parser(|t| {
                        t.trim()
                            .trim_end_matches('%')
                            .parse::<f64>()
                            .ok()
                            .map(|v| v / 100.0)
                    }),
            )
            .on_hover_text("mirv_sky color's alpha; 100% is the map's own");
        });
        ui.checkbox(&mut s.sky_clouds, "Cloud layers")
            .on_hover_text(
                "mirv_sky clouds draw. Only maps with separate cloud layers; on most \
                 the clouds are part of the sky. Not checked in CS2 yet",
            );
    });
    if s.sky != Sky::Map || s.sky_tint.is_some() || s.sky_brightness < 1.0 {
        ui.weak(format!(
            "Recorded with {}; the map view can't show the sky",
            match &s.sky {
                Sky::Swap(m) => format!("the {} sky", sky_name(m)),
                _ => "the map's sky changed".to_owned(),
            }
        ));
    }
}

/// The World card's exposure row (F2, research §23.8): CS2's auto exposure,
/// or one brightness held for the whole take so it doesn't pump.
fn exposure_options(ui: &mut egui::Ui, s: &mut VisualSettings, id: &str, note: &str) {
    ui.horizontal(|ui| {
        ui.label("Exposure");
        let mut fixed = matches!(s.exposure, Exposure::Fixed(_));
        if widgets::segmented(
            ui,
            &mut fixed,
            &[
                (false, "Auto", "CS2 adjusts brightness as the view changes"),
                (true, "Fixed", "One brightness for the whole take"),
            ],
        ) {
            s.exposure = if fixed {
                Exposure::Fixed(DEFAULT_FIXED_EXPOSURE)
            } else {
                Exposure::Auto
            };
        }
        if let Exposure::Fixed(e) = &mut s.exposure {
            ui.push_id(("sightline-exposure", id), |ui| {
                ui.add(
                    egui::Slider::new(e, EXPOSURE_RANGE)
                        .clamping(egui::SliderClamping::Edits)
                        .logarithmic(true)
                        .max_decimals(2),
                )
                .on_hover_text(format!(
                    "mat_tonemap_force_min and _max; higher is brighter. {note}"
                ));
            });
        }
    });
}

/// The Hidden while recording group's one-line summary.
fn hidden_summary(s: &VisualSettings) -> String {
    let hidden = [
        s.hide_overhead,
        s.hide_target_id,
        s.hide_xray,
        s.hide_demo_panels,
        s.hide_build_info,
        s.hide_telemetry,
    ];
    let n = hidden.iter().filter(|h| **h).count();
    let mut out = match n {
        0 => "Nothing hidden".to_owned(),
        6 => "All 6 hidden".to_owned(),
        n => format!("{n} of 6 hidden"),
    };
    if s.replace_names {
        out.push_str(" · names replaced");
    }
    out
}

/// The visual settings editor, shared by the Render workspace's Look tab,
/// the prompt before a render and the path and POV shot cards: four
/// groups, each closed with a one-line summary in its header (UI-5c). `id`
/// keeps their widgets apart. The preset row is the caller's
/// (`preset_chips`).
fn visual_options(ui: &mut egui::Ui, v: &mut Visuals, id: &str, kind: LookFor) {
    let pov_too = kind != LookFor::Path;
    let eyes = matches!(kind, LookFor::Project | LookFor::Pov);
    let show_on = &mut v.show_on;
    let s = &mut v.settings;
    let note = "Set after your configs and commands, so it wins, and put back after the take";
    let summary = hud_summary(s);
    widgets::card(
        ui,
        &format!("look-hud-{id}"),
        "HUD and kill feed",
        Some(&summary),
        false,
        false,
        |ui| {
            ui.horizontal(|ui| {
                ui.label("HUD");
                egui::ComboBox::from_id_salt(("sightline-hud", id))
                    .selected_text(s.hud.label())
                    .show_ui(ui, |ui| {
                        for m in HudMode::ALL {
                            ui.selectable_value(&mut s.hud, m, m.label())
                                .on_hover_text(hud_help(m));
                        }
                    })
                    .response
                    .on_hover_text(hud_help(s.hud));
            });
            if s.hud.shows_kill_feed() {
                ui.indent(("sightline-kill-feed", id), |ui| {
                    if pov_too {
                        ui.checkbox(
                            &mut s.kill_feed.highlight_pov,
                            "Highlight the player's kills",
                        )
                        .on_hover_text(
                            "POV shots: their notices get the local player's frame \
                             (mirv_deathmsg localPlayer)",
                        );
                        ui.checkbox(&mut s.kill_feed.only_pov_kills, "Only the player's kills")
                            .on_hover_text(
                                "POV shots: hide every notice they aren't the killer of \
                                 (mirv_deathmsg filter). Clears your own mirv_deathmsg \
                                 filters after the take",
                            );
                    }
                    ui.checkbox(&mut s.kill_feed.hide_assists, "Hide assists")
                        .on_hover_text(
                            "Hide the assister's name, the \"+\" and the flash icon \
                             (mirv_deathmsg filter). Clears your own mirv_deathmsg \
                             filters after the take",
                        );
                    ui.horizontal(|ui| {
                        let mut keep = s.kill_feed.lifetime.is_some();
                        if ui
                            .checkbox(&mut keep, "Keep kills on screen for")
                            .on_hover_text("mirv_deathmsg lifetime; off leaves CS2's time")
                            .changed()
                        {
                            s.kill_feed.lifetime = keep.then_some(5.0);
                        }
                        if let Some(t) = &mut s.kill_feed.lifetime {
                            ui.add(
                                egui::DragValue::new(t)
                                    .range(0.5..=60.0)
                                    .clamp_existing_to_range(false)
                                    .speed(0.1)
                                    .suffix(" s"),
                            );
                        }
                    });
                });
            }
            ui.horizontal(|ui| {
                ui.label("Radar");
                egui::ComboBox::from_id_salt(("sightline-radar", id))
                    .selected_text(s.radar.label())
                    .show_ui(ui, |ui| {
                        for r in Radar::ALL {
                            ui.selectable_value(&mut s.radar, r, r.label());
                        }
                    })
                    .response
                    .on_hover_text("cl_drawhud_force_radar");
            });
            // A path's or shot's own look has no "Show on".
            if kind == LookFor::Project {
                ui.label("Show on");
                ui.indent(("sightline-show-on", id), |ui| {
                    for k in TakeKind::ALL {
                        ui.checkbox(show_on.on_mut(k), k.label());
                    }
                });
            }
        },
    );
    if eyes {
        let summary = player_view_summary(s);
        widgets::card(
            ui,
            &format!("look-player-{id}"),
            "Player view",
            Some(&summary),
            false,
            false,
            |ui| {
                let vm = &mut s.viewmodel;
                ui.checkbox(&mut vm.shown, "Show the gun")
                    .on_hover_text(format!("POV shots; off sets r_drawviewmodel 0. {note}"));
                if vm.shown {
                    ui.checkbox(&mut vm.custom, "Move the gun")
                        .on_hover_text("POV shots: mirv_viewmodel set x y z fov hand");
                    if vm.custom {
                        ui.indent(("sightline-viewmodel", id), |ui| {
                            ui.horizontal(|ui| {
                                for (axis, value) in
                                    ["X", "Y", "Z"].iter().zip(vm.offset.iter_mut())
                                {
                                    ui.label(*axis);
                                    ui.add(
                                        egui::DragValue::new(value)
                                            .range(-10.0..=10.0)
                                            .clamp_existing_to_range(false)
                                            .speed(0.05),
                                    );
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("FOV");
                                ui.add(
                                    egui::DragValue::new(&mut vm.fov)
                                        .range(1.0..=MAX_VIEWMODEL_FOV)
                                        .clamp_existing_to_range(false)
                                        .suffix("°"),
                                );
                                ui.label("Hand");
                                egui::ComboBox::from_id_salt(("sightline-hand", id))
                                    .selected_text(vm.hand.label())
                                    .show_ui(ui, |ui| {
                                        for h in Hand::ALL {
                                            ui.selectable_value(&mut vm.hand, h, h.label());
                                        }
                                    });
                            });
                        });
                    }
                }
                ui.add_space(4.0);
                crosshair_options(ui, &mut s.crosshair, id);
            },
        );
    }
    let summary = world_summary(s);
    widgets::card(
        ui,
        &format!("look-world-{id}"),
        "World",
        Some(&summary),
        false,
        false,
        |ui| {
            ui.checkbox(&mut s.no_flash, "No flashbang white-out")
                .on_hover_text(
                    "mirv_noflash 1 before the shot's seek (HLAE dims a flash only as the \
                     demo sends it), put back with mirv_noflash 0 after the take",
                );
            sky_options(ui, s, id);
            ui.checkbox(&mut s.no_fog, "No fog")
                .on_hover_text(format!("fog_override 1, fog_enable 0. {note}"));
            exposure_options(ui, s, id, note);
            ui.checkbox(&mut s.no_post_processing, "No post-processing")
                .on_hover_text(format!(
                    "cl_disable_postprocessing 1. Normal frames look the same; a flash or \
                     smoke haze turns dark brown instead of white. {note}"
                ));
        },
    );
    dof_options(ui, &mut s.dof, id);
    let summary = hidden_summary(s);
    widgets::card(
        ui,
        &format!("look-hidden-{id}"),
        "Hidden while recording",
        Some(&summary),
        false,
        false,
        |ui| {
            ui.checkbox(&mut s.hide_overhead, "Names over players")
                .on_hover_text(format!("cl_drawhud_force_teamid_overhead -1. {note}"));
            ui.checkbox(&mut s.hide_target_id, "The name under the crosshair")
                .on_hover_text(format!("hud_showtargetid 0, when the HUD draws it. {note}"));
            ui.checkbox(&mut s.hide_xray, "X-ray outlines")
                .on_hover_text(format!("spec_show_xray 0. {note}"));
            ui.checkbox(&mut s.hide_demo_panels, "The demo playback bar")
                .on_hover_text(
                    "CS2's demo controls, which show a player name, hidden while recording",
                );
            ui.checkbox(&mut s.hide_build_info, "The build number")
                .on_hover_text(format!("r_show_build_info 0 (bottom-left corner). {note}"));
            ui.checkbox(&mut s.hide_telemetry, "FPS and ping readouts")
                .on_hover_text(format!(
                    "cl_hud_telemetry_frametime_show 0, cl_hud_telemetry_ping_show 0. {note}"
                ));
            ui.add_space(2.0);
            ui.checkbox(
                &mut s.replace_names,
                "Replace names with Player 1, Player 2, …",
            )
            .on_hover_text(
                "In the recording (and the HUD mock-up that previews it): mirv_replace_name \
                 for every player, removed after the take. Sightline's own lists keep real \
                 or custom names.",
            );
        },
    );
    grade_options(ui, &mut s.grade, id);
    let untested = s.untested(eyes);
    if !untested.is_empty() {
        ui.colored_label(
            WARN,
            format!("Not checked in CS2 yet: {}", untested.join(", ")),
        );
    }
}

/// The Depth of field card's one-line summary.
fn dof_summary(d: &DepthOfField) -> String {
    if !d.on {
        return "Off".into();
    }
    let d = d.sanitized();
    format!(
        "Focus {:.0} u ({:.1} m) · blur {:.0}%",
        d.focus,
        d.focus * sightline_hlae::reshade::METRES_PER_UNIT,
        d.blur * 100.0
    )
}

/// The Depth of field card (research §33): drawn in CS2 by ReShade, greyed
/// with Install ReShade while ReShade isn't installed.
fn dof_options(ui: &mut egui::Ui, d: &mut DepthOfField, id: &str) {
    use crate::reshade_setup::{self, Status};
    let status = reshade_setup::shown(ui.ctx());
    let ready = matches!(status, Status::Installed(_));
    let summary = dof_summary(d);
    widgets::card(
        ui,
        &format!("look-dof-{id}"),
        "Depth of field",
        Some(&summary),
        false,
        false,
        |ui| {
            match &status {
                Status::Installed(_) => {}
                Status::Working => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.weak("Checking ReShade...");
                    });
                }
                Status::Missing(why) => {
                    // A folder that doesn't verify is reinstalled.
                    let label = if why.is_some() {
                        "Reinstall ReShade..."
                    } else {
                        "Install ReShade..."
                    };
                    ui.horizontal(|ui| {
                        ui.colored_label(WARN, "Depth of field needs ReShade.");
                        if ui.button(label).clicked() {
                            reshade_setup::request_install(ui.ctx());
                        }
                    });
                }
            }
            // Kept enabled while on, so a project with depth of field can turn
            // it off without installing ReShade.
            ui.add_enabled_ui(ready || d.on, |ui| {
                ui.checkbox(&mut d.on, "Blur what's out of focus")
                    .on_hover_text(
                        "ReShade's CinematicDOF on HLAE's depth, in the recorded frames. \
                     ReShade is loaded only for shots with this on.",
                    );
                ui.add_enabled_ui(d.on, |ui| {
                    egui::Grid::new(("sightline-dof", id))
                        .num_columns(2)
                        .spacing(vec2(8.0, 4.0))
                        .show(ui, |ui| {
                            ui.label("Focus at");
                            ui.add(
                                egui::Slider::new(&mut d.focus, DOF_FOCUS_RANGE)
                                    .logarithmic(true)
                                    .clamping(egui::SliderClamping::Edits)
                                    .suffix(" u")
                                    .max_decimals(0),
                            )
                            .on_hover_text(
                                "Distance from the camera that stays sharp, in game units \
                                 (a player is 72 u tall). Only what's farther away blurs: \
                                 the gun and anything nearer stay sharp. Fixed for the \
                                 whole shot.",
                            );
                            ui.end_row();
                            ui.label("Blur");
                            ui.add(
                                egui::Slider::new(&mut d.blur, 0.0..=1.0)
                                    .clamping(egui::SliderClamping::Edits)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
                                    .custom_parser(|t| {
                                        t.trim()
                                            .trim_end_matches('%')
                                            .parse::<f64>()
                                            .ok()
                                            .map(|v| v / 100.0)
                                    }),
                            )
                            .on_hover_text("A 100 mm lens from f/8 (0%) to f/1.4 (100%)");
                            ui.end_row();
                        });
                });
            });
            ui.weak("Shown in CS2 and in the render, not in Sightline's own view.");
        },
    );
}

/// Where the `ui` system leaves a LUT picked for the Look card `id`
/// (egui temp data, `PathBuf`).
fn lut_picked_id(id: &str) -> egui::Id {
    egui::Id::new("sightline-lut-picked").with(id)
}

/// Where a Look card asks the `ui` system for a LUT dialog (egui temp data,
/// the card's id as a `String`).
fn lut_request_id() -> egui::Id {
    egui::Id::new("sightline-lut-request")
}

/// The Colour grade card: sliders and a LUT, put on by FFmpeg after CS2
/// closes (research §23.13), so nothing changes in game.
fn grade_options(ui: &mut egui::Ui, g: &mut ColourGrade, id: &str) {
    if let Some(p) = ui.data_mut(|d| d.remove_temp::<PathBuf>(lut_picked_id(id))) {
        g.lut = Some(p);
    }
    let summary = g.summary();
    widgets::card(
        ui,
        &format!("look-grade-{id}"),
        "Colour grade",
        Some(&summary),
        false,
        false,
        |ui| {
            egui::Grid::new(("sightline-grade", id))
                .num_columns(2)
                .spacing(vec2(8.0, 4.0))
                .show(ui, |ui| {
                    ui.label("Brightness");
                    ui.add(
                        egui::Slider::new(&mut g.brightness, BRIGHTNESS_RANGE)
                            .clamping(egui::SliderClamping::Edits)
                            .step_by(0.01)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("Added to every channel; 0 leaves it");
                    ui.end_row();
                    ui.label("Contrast");
                    ui.add(
                        egui::Slider::new(&mut g.contrast, CONTRAST_RANGE)
                            .clamping(egui::SliderClamping::Edits)
                            .step_by(0.01)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("Distance from mid grey scaled by this; 1 leaves it");
                    ui.end_row();
                    ui.label("Saturation");
                    ui.add(
                        egui::Slider::new(&mut g.saturation, SATURATION_RANGE)
                            .clamping(egui::SliderClamping::Edits)
                            .step_by(0.01)
                            .fixed_decimals(2),
                    )
                    .on_hover_text("0 is grey, 1 leaves it");
                    ui.end_row();
                });
            ui.horizontal(|ui| {
                ui.label("LUT");
                match g.lut.as_deref() {
                    Some(p) => {
                        let name = p
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        ui.label(name).on_hover_text(p.display().to_string());
                    }
                    None => {
                        ui.weak("None");
                    }
                }
                if ui
                    .button("Browse…")
                    .on_hover_text(format!(
                        "A 3D LUT FFmpeg reads ({}), applied before the sliders",
                        LUT_EXTENSIONS.map(|e| format!(".{e}")).join(", ")
                    ))
                    .clicked()
                {
                    ui.data_mut(|d| d.insert_temp(lut_request_id(), id.to_owned()));
                }
                if g.lut.is_some() && ui.button("Clear").clicked() {
                    g.lut = None;
                }
            });
            if let Some(p) = g.lut.as_deref() {
                if lut_extension(p).is_none() {
                    ui.colored_label(WARN, "FFmpeg doesn't read this file as a LUT");
                } else if !crate::files::is_file_cached(p) {
                    ui.colored_label(WARN, "The LUT file isn't there");
                }
            }
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(g.is_set(), egui::Button::new("Reset"))
                    .clicked()
                {
                    *g = ColourGrade::default();
                }
                ui.weak("Put on by FFmpeg after CS2 closes; nothing changes in game");
            });
        },
    );
}

/// Where the POV shot card leaves its player's crosshair code for the
/// Player view card (egui temp data, `Option<String>`).
fn player_code_id(id: &str) -> egui::Id {
    egui::Id::new("sightline-player-crosshair").with(id)
}

/// The frame height the crosshair preview is drawn for.
const CROSSHAIR_PREVIEW_HEIGHT: u32 = 1080;

/// The Player view card's crosshair (POV shots, research §23): the
/// player's own (CS2 draws it), none, or one Sightline draws on the frames
/// after CS2 closes, from a share code or built here.
fn crosshair_options(ui: &mut egui::Ui, choice: &mut CrosshairChoice, id: &str) {
    let player = ui
        .data(|d| d.get_temp::<Option<String>>(player_code_id(id)))
        .flatten()
        .and_then(|code| Crosshair::from_code(&code).ok());
    ui.horizontal(|ui| {
        ui.label("Crosshair");
        let drawn = matches!(choice, CrosshairChoice::Drawn(_));
        egui::ComboBox::from_id_salt(("sightline-crosshair", id))
            .selected_text(choice.label())
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(
                        *choice == CrosshairChoice::Own,
                        CrosshairChoice::Own.label(),
                    )
                    .on_hover_text("CS2 draws the player's own when the HUD shows a crosshair")
                    .clicked()
                {
                    *choice = CrosshairChoice::Own;
                }
                if ui
                    .selectable_label(*choice == CrosshairChoice::None, "None")
                    .on_hover_text("CS2's crosshair is hidden while recording")
                    .clicked()
                {
                    *choice = CrosshairChoice::None;
                }
                if ui
                    .selectable_label(drawn, "Drawn by Sightline")
                    .on_hover_text(
                        "CS2's is hidden and Sightline draws this one on every frame after \
                         CS2 closes, with HLAE's FFmpeg",
                    )
                    .clicked()
                    && !drawn
                {
                    *choice = CrosshairChoice::Drawn(player.clone().unwrap_or_default());
                }
            })
            .response
            .on_hover_text("POV shots only; camera paths have no crosshair");
    });
    let CrosshairChoice::Drawn(c) = choice else {
        return;
    };
    ui.indent(("sightline-crosshair-edit", id), |ui| {
        let code_id = egui::Id::new("sightline-crosshair-code").with(id);
        let (mut text, mut error) = ui
            .data(|d| d.get_temp::<(String, Option<String>)>(code_id))
            .unwrap_or_default();
        ui.horizontal(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("Paste a CS… share code")
                    .desired_width(200.0),
            );
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Use").clicked() || enter) && !text.trim().is_empty() {
                match Crosshair::from_code(&text) {
                    Ok(x) => {
                        *c = x;
                        text.clear();
                        error = None;
                    }
                    Err(e) => error = Some(e.to_string()),
                }
            }
        });
        if let Some(e) = &error {
            ui.colored_label(theme::ERROR, e);
        }
        ui.data_mut(|d| d.insert_temp(code_id, (text, error)));
        if let Some(p) = &player
            && p != c
            && ui
                .button("Use the player's crosshair")
                .on_hover_text("The share code the demo has for this shot's player")
                .clicked()
        {
            *c = p.clone();
        }
        crosshair_builder(ui, c, id);
        let code = c.code();
        ui.horizontal(|ui| {
            ui.monospace(&code);
            if ui
                .small_button("Copy")
                .on_hover_text("Paste it into CS2: Settings > Crosshair > Share or import")
                .clicked()
            {
                ui.ctx().copy_text(code.clone());
            }
        });
        crosshair_preview(ui, c);
        if !c.drawable() {
            let style = c.style().map_or("this", Style::label);
            ui.colored_label(
                theme::WARN,
                format!("Sightline doesn't draw the {style} style yet; pick another."),
            );
        }
        ui.weak(
            "Drawn after CS2 closes, with HLAE's FFmpeg. It doesn't spread when firing \
             and stays on screen while scoped.",
        );
    });
}

/// The crosshair's settings, in pixels at its screen height (research
/// §23.2).
fn crosshair_builder(ui: &mut egui::Ui, c: &mut Crosshair, id: &str) {
    egui::Grid::new(("sightline-crosshair-grid", id))
        .num_columns(2)
        .spacing(vec2(8.0, 4.0))
        .show(ui, |ui| {
            ui.label("Style");
            let shown = c.style().map_or("Unknown", Style::label);
            egui::ComboBox::from_id_salt(("sightline-crosshair-style", id))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for s in Style::ALL {
                        let label = if s.drawn() {
                            s.label().to_owned()
                        } else {
                            format!("{} (not drawn yet)", s.label())
                        };
                        if ui
                            .add_enabled(
                                s.drawn(),
                                egui::Button::selectable(c.style() == Some(s), label),
                            )
                            .clicked()
                        {
                            c.style = s.raw();
                        }
                    }
                });
            ui.end_row();
            ui.label("Colour");
            ui.color_edit_button_srgba_unmultiplied(&mut c.color);
            ui.end_row();
            let bars = c.style().is_none_or(Style::has_bars);
            if bars {
                ui.label("Length");
                ui.add(
                    egui::DragValue::new(&mut c.length)
                        .range(0..=255)
                        .clamp_existing_to_range(false)
                        .speed(0.2),
                );
                ui.end_row();
                ui.label("Gap");
                ui.add(
                    egui::DragValue::new(&mut c.gap)
                        .range(*GAP_RANGE.start()..=*GAP_RANGE.end())
                        .clamp_existing_to_range(false)
                        .speed(0.2),
                );
                ui.end_row();
            }
            ui.label("Thickness");
            ui.add(
                egui::DragValue::new(&mut c.thickness)
                    .range(0..=MAX_THICKNESS)
                    .clamp_existing_to_range(false)
                    .speed(0.1),
            );
            ui.end_row();
            ui.label("Outline");
            egui::ComboBox::from_id_salt(("sightline-crosshair-outline", id))
                .selected_text(c.outline.label())
                .show_ui(ui, |ui| {
                    for o in Outline::ALL {
                        ui.selectable_value(&mut c.outline, o, o.label());
                    }
                });
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                ui.checkbox(&mut c.dot, "Centre dot");
                if bars {
                    ui.checkbox(&mut c.t, "T style");
                }
            });
            ui.end_row();
        })
        .response
        .on_hover_text(format!(
            "Pixels on a {} px high screen, scaled to the render's height",
            c.screen_height
        ));
}

/// The crosshair as the frames get it, from the same sprite FFmpeg puts on
/// them (a 1080 p frame, two screen pixels per pixel).
fn crosshair_preview(ui: &mut egui::Ui, c: &Crosshair) {
    const ZOOM: f32 = 2.0;
    let sprite = c.sprite(CROSSHAIR_PREVIEW_HEIGHT);
    let side = (sprite.width.max(sprite.height) as f32 * ZOOM).clamp(96.0, 240.0);
    let (rect, _) = ui.allocate_exact_size(vec2(side, side), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::egui_rgb(theme::VIEWPORT));
    let origin = rect.center() - vec2(sprite.width as f32, sprite.height as f32) * (ZOOM / 2.0);
    for y in 0..sprite.height {
        for x in 0..sprite.width {
            let [r, g, b, a] = sprite.at(x, y);
            if a == 0 {
                continue;
            }
            let min = origin + vec2(x as f32, y as f32) * ZOOM;
            painter.rect_filled(
                egui::Rect::from_min_size(min, vec2(ZOOM, ZOOM)),
                0.0,
                egui::Color32::from_rgba_unmultiplied(r, g, b, a),
            );
        }
    }
}

/// A camera path's or POV shot's own visuals: `None` takes the project's
/// (Render workspace), `Some` is its own copy, from a preset or the project's.
fn own_visuals(
    ui: &mut egui::Ui,
    own: &mut Option<Visuals>,
    project: &Visuals,
    (presets, waiting): (&[VisualPreset], &[Waiting]),
    id: &str,
    kind: TakeKind,
    item: Item,
) {
    let project_line = project.project_line(presets, kind);
    let shown = own
        .as_ref()
        .map_or_else(|| project_line.clone(), |v| v.label(presets));
    ui.horizontal(|ui| {
        ui.label("Visuals");
        egui::ComboBox::from_id_salt(("sightline-own-visuals", id))
            .selected_text(shown)
            // The project's line can be wider than the column.
            .wrap()
            .show_ui(ui, |ui| {
                if ui.selectable_label(own.is_none(), &project_line).clicked() {
                    *own = None;
                }
                if ui
                    .selectable_label(false, "A copy of the project's")
                    .clicked()
                {
                    *own = Some(project.own_copy(kind));
                }
                for p in presets {
                    let on = own.as_ref().is_some_and(|v| {
                        v.preset.as_deref() == Some(p.name.as_str()) && v.settings == p.settings
                    });
                    if ui.selectable_label(on, &p.name).clicked() {
                        *own = Some(Visuals::own_from_preset(p));
                    }
                }
            })
            .response
            .on_hover_text(
                "What this take shows besides the scene: the project's visuals \
                 (Render workspace), or its own",
            );
    });
    if let Some(v) = own {
        own_preset_rows(ui, v, (presets, waiting), item);
        egui::CollapsingHeader::new("Its own visuals")
            .id_salt(("sightline-own-visuals-edit", id))
            .default_open(false)
            .show(ui, |ui| visual_options(ui, v, id, kind.into()));
    }
}

/// The preset buttons of a path's or shot's own look, where it differs from
/// its preset.
fn own_preset_rows(
    ui: &mut egui::Ui,
    v: &mut Visuals,
    (presets, waiting): (&[VisualPreset], &[Waiting]),
    item: Item,
) {
    let Some(p) = presets.iter().find(|p| v.preset.as_ref() == Some(&p.name)) else {
        return;
    };
    match v.link(presets, Place::Own) {
        Link::Customised => {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Re-apply preset").clicked() {
                    v.take(p, Place::Own);
                }
                let update = match item {
                    Item::Shot(_) => "Update preset from this shot",
                    Item::Path(_) => "Update preset from this path",
                };
                if !p.is_built_in() && ui.button(update).clicked() {
                    ask_preset(ui, Ask::Save(p.name.clone(), Source::Item(item)));
                }
            });
        }
        Link::Older | Link::Unsure | Link::Another => {
            if let Some(w) = waiting.iter().find(|w| w.name == p.name) {
                waiting_rows(ui, w);
            }
        }
        Link::None | Link::Same | Link::Missing => {}
    }
}

/// The Render workspace's Look tab: the preset chips with "+ Save" (which
/// opens the save row), what waits for the user, the four groups and where
/// they apply.
fn look_tab(
    ui: &mut egui::Ui,
    user: &UserSettingsFile,
    v: &mut Visuals,
    presets: &[VisualPreset],
    waiting: &[Waiting],
) {
    let save_id = egui::Id::new(VISUAL_PRESET_NAME).with("open");
    let mut saving = ui.data(|d| d.get_temp::<bool>(save_id)).unwrap_or(false);
    preset_chips(ui, v, presets);
    if ui
        .selectable_label(saving, "+ Save as preset")
        .on_hover_text("Keep these settings as a preset of your own")
        .clicked()
    {
        saving = !saving;
    }
    ui.data_mut(|d| d.insert_temp(save_id, saving));
    if saving {
        visual_preset_save_row(ui, user);
    }
    for w in waiting {
        ui.add_space(4.0);
        waiting_rows(ui, w);
    }
    ui.add_space(6.0);
    visual_options(ui, v, "look", LookFor::Project);
    ui.add_space(2.0);
    ui.weak(
        "Applies to the whole project. A path or shot can use its own look from the Edit \
         inspector.",
    );
}

/// The name typed in the Visuals card's preset row (egui temp data).
const VISUAL_PRESET_NAME: &str = "sightline-visual-preset-name";

/// Save the project's visual settings as a preset of the user's own.
fn visual_preset_save_row(ui: &mut egui::Ui, user: &UserSettingsFile) {
    let id = egui::Id::new(VISUAL_PRESET_NAME);
    let mut name = ui
        .data_mut(|d| d.get_temp::<String>(id))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut name)
                .hint_text("preset name")
                .desired_width(110.0),
        );
        let n = name.trim();
        let exists = user.settings.visual_presets.iter().any(|p| p.name == n);
        let words = if exists {
            "Update preset"
        } else {
            "Save as preset"
        };
        if ui
            .add_enabled(
                user.error.is_none() && !n.is_empty(),
                egui::Button::new(words),
            )
            .on_hover_text(
                "Keep these visual settings as a preset for every project, in \
                 %APPDATA%\\Sightline\\settings.ron",
            )
            .clicked()
        {
            ask_preset(ui, Ask::Save(n.to_owned(), Source::Project));
        }
    });
    if let Some(e) = &user.error {
        ui.colored_label(WARN, format!("Presets can't be saved: {e}"));
    }
    ui.data_mut(|d| d.insert_temp(id, name));
}

/// The recording options, shown before a render starts (unless turned off
/// in Settings > Interface or here).
fn render_prompt(ctx: &egui::Context, ed: &mut Editor, rec: &mut Recording) {
    let Some(scope) = rec.ask.0 else {
        return;
    };
    let mut go = None;
    let mut ask = rec.user.settings.ask_before_render;
    let modal = egui::Modal::new(egui::Id::new("sightline-render-options")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.heading(match scope {
            RenderScope::Queued => {
                let (p, s) = queued(&ed.doc);
                format!("Render queue ({})", scope_words(p.len(), s.len()))
            }
            RenderScope::All => format!(
                "Render all ({})",
                scope_words(ed.doc.paths.len(), ed.doc.shots.len())
            ),
            RenderScope::Selected => "Record selected in CS2".to_owned(),
        });
        ui.label("Shots with their own look keep it.");
        ui.add_space(4.0);
        let presets = rec.user.settings.all_visual_presets();
        let max_height = (ctx.content_rect().height() - 200.).clamp(80., 420.);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                preset_chips(ui, &mut ed.doc.render.visuals, &presets);
                ui.add_space(4.0);
                visual_options(ui, &mut ed.doc.render.visuals, "prompt", LookFor::Project);
            });
        ui.add_space(4.0);
        ui.checkbox(&mut ask, "Show these options before every render");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, "Record in CS2")
                .on_hover_text("Start CS2 through HLAE and record")
                .clicked()
            {
                go = Some(true);
            }
            if ui.button("Cancel").clicked() {
                go = Some(false);
            }
        });
    });
    // Install ReShade... in the Depth of field card opens the HLAE window,
    // which would sit behind this modal: close the prompt instead.
    if (modal.should_close() || crate::reshade_setup::install_requested(ctx)) && go.is_none() {
        go = Some(false);
    }
    if ask != rec.user.settings.ask_before_render {
        rec.user.settings.ask_before_render = ask;
        if let Err(e) = rec.user.save() {
            rec.user.notice = Some(Notice::Error(format!("{e:#}")));
        }
    }
    if let Some(go) = go {
        rec.ask.0 = None;
        if go {
            rec.start.write(StartRender { scope, test: false });
        }
    }
}

fn commands_preview(ui: &mut egui::Ui, r: &RenderSettings) {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    r.configs.hash(&mut h);
    r.commands.hash(&mut h);
    let key = h.finish();
    let now = ui.input(|i| i.time);
    let id = egui::Id::new("sightline-commands-preview");
    let cached = ui.data_mut(|d| d.get_temp::<CommandsPreview>(id));
    let preview = match cached {
        Some(p) if p.key == key && now - p.at < 2.0 => p,
        _ => {
            let p = CommandsPreview {
                key,
                at: now,
                result: Commands::gather(r).map_err(|e| format!("{e:#}")),
            };
            ui.data_mut(|d| d.insert_temp(id, p.clone()));
            p
        }
    };
    let c = match &preview.result {
        Ok(c) => c,
        Err(e) => {
            ui.colored_label(ERROR, e);
            return;
        }
    };
    const SHOWN: usize = 30;
    if c.run.is_empty() {
        ui.weak("Nothing from configs or commands.");
    } else {
        ui.label(format!("{} command(s), in this order:", c.run.len()));
        for cmd in c.run.iter().take(SHOWN) {
            ui.label(egui::RichText::new(cmd).small().monospace());
        }
        if c.run.len() > SHOWN {
            ui.weak(format!("… and {} more", c.run.len() - SHOWN));
        }
    }
    let look = look(&r.visuals_of(None, TakeKind::Path), None);
    let options = look.options;
    for o in &options {
        ui.label(
            egui::RichText::new(format!("{} {} ({})", o.name, o.value, o.what))
                .small()
                .monospace(),
        );
    }
    for cmd in &look.commands {
        ui.label(egui::RichText::new(cmd).small().monospace());
    }
    ui.weak("POV shots also lock the view to the player and may set the kill feed and gun.");
    if c.aliases > 0 {
        ui.weak(format!("{} alias(es) defined.", c.aliases));
    }
    let saved = c.cvars().len() + options.len();
    if saved > 0 {
        ui.weak(format!(
            "The values of up to {saved} console variable(s) they set are saved first and \
             put back after the last take."
        ));
    }
    if !c.skipped.is_empty() {
        ui.colored_label(
            WARN,
            format!(
                "Skipped {} (Sightline runs these itself, or they would break the take):",
                c.skipped.len()
            ),
        );
        for s in c.skipped.iter().take(SHOWN) {
            ui.label(egui::RichText::new(s).small().color(WARN));
        }
        if c.skipped.len() > SHOWN {
            ui.weak(format!("… and {} more", c.skipped.len() - SHOWN));
        }
    }
}

/// Every shot's verdict, report and a jump to its worst frame.
fn batch_results(
    ui: &mut egui::Ui,
    rate: TickRate,
    playback: &mut Playback,
    ed: &mut Editor,
    dir: &std::path::Path,
    report: &BatchReport,
) {
    let n = report.shots.len();
    let verdicts: Vec<_> = report.shots.iter().map(shot_verdict).collect();
    let failed = verdicts.iter().filter(|v| !v.0).count();
    match (report.passed(), n) {
        (true, 1) => ui.colored_label(PASS, "PASS: the recording matches the preview"),
        (true, _) => ui.colored_label(PASS, format!("PASS: all {n} shots match the preview")),
        (false, 1) => ui.colored_label(
            ERROR,
            format!("FAIL: {} problem(s)", verdicts[0].2.len().max(1)),
        ),
        (false, _) => ui.colored_label(ERROR, format!("FAIL: {failed} of {n} shots")),
    };
    for (s, (pass, line, problems)) in report.shots.iter().zip(&verdicts) {
        if n == 1 {
            shot_result(ui, rate, playback, ed, s, problems);
            continue;
        }
        let colour = if *pass { PASS } else { ERROR };
        egui::CollapsingHeader::new(egui::RichText::new(line).color(colour))
            .id_salt(&s.dir)
            .default_open(!pass)
            .show(ui, |ui| shot_result(ui, rate, playback, ed, s, problems));
    }
    for note in &report.notes {
        ui.weak(note);
    }
    if n > 1 {
        folder_button(ui, dir);
    }
}

/// One shot: its problems, its report and buttons.
fn shot_result(
    ui: &mut egui::Ui,
    rate: TickRate,
    playback: &mut Playback,
    ed: &mut Editor,
    s: &ShotResult,
    problems: &[String],
) {
    for p in problems {
        ui.colored_label(ERROR, format!("• {p}"));
    }
    let RenderState::Finished(r) = &s.state else {
        folder_button(ui, &s.dir);
        return;
    };
    for l in report_lines(r) {
        ui.label(egui::RichText::new(l).small());
    }
    ui.horizontal(|ui| {
        if let Some(t) = r.worst_frame
            && ui
                .button("Jump to worst frame")
                .on_hover_text(
                    "Select this path, move the playhead there and look through the path camera",
                )
                .clicked()
        {
            if let Some(i) = ed.doc.paths.iter().position(|p| p.name == s.name) {
                ed.sel.select_path(i);
            }
            playback.playing = false;
            playback.tick = rate.ticks(t);
            ed.view.set_path(true);
        }
        folder_button(ui, &s.dir);
    });
}

/// Open a render folder in Explorer.
/// "Also make a video" and "Delete frames afterwards", for image
/// sequences.
/// The MP4 quality: a named level and the CRF itself (research §15.1).
fn mp4_quality(ui: &mut egui::Ui, id: &str, crf: &mut u8) {
    const TIP: &str = "How hard x264 compresses the MP4 (its CRF): lower is sharper and bigger. Every 6 lower roughly doubles the file size. Standard (22) is                        HLAE's own; 18 looks close to lossless to most eyes. Also used when                        Sightline re-encodes for the colour grade or a drawn crosshair. For no loss at all, pick MP4 lossless.";
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt(id)
            .selected_text(mp4_quality_label(*crf))
            .show_ui(ui, |ui| {
                for (label, c) in MP4_QUALITY_LEVELS {
                    ui.selectable_value(crf, c, label);
                }
            })
            .response
            .on_hover_text(TIP);
        ui.add(
            egui::DragValue::new(crf)
                .range(MP4_CRF_RANGE)
                .clamp_existing_to_range(false)
                .prefix("CRF "),
        )
        .on_hover_text(TIP);
    });
}

fn frames_video_row(ui: &mut egui::Ui, r: &mut RenderSettings) {
    if RenderFormat::of(r) == RenderFormat::Png {
        ui.checkbox(&mut r.keep_tga, "Keep the TGA frames")
            .on_hover_text(
                "HLAE writes only TGA or BMP. Sightline records TGA, and once CS2 has closed \
             HLAE's FFmpeg turns each frame into a PNG of the same number. The TGAs are \
             deleted only after every PNG is there, unless this is on.",
            );
    }
    ui.horizontal(|ui| {
        let mut on = r.frames_video.is_some();
        if ui
            .checkbox(&mut on, "Also make a video")
            .on_hover_text(
                "Once CS2 has closed, HLAE's FFmpeg turns each shot's frames into a video \
                 beside them (take\\takeNNNN\\video.mp4 or .avi)",
            )
            .changed()
        {
            r.frames_video = on.then_some(FramesVideo::Mp4);
        }
        if let Some(kind) = &mut r.frames_video {
            egui::ComboBox::from_id_salt("frames-video")
                .selected_text(kind.label())
                .show_ui(ui, |ui| {
                    for k in [FramesVideo::Mp4, FramesVideo::Avi] {
                        ui.selectable_value(kind, k, k.label());
                    }
                });
        }
    });
    if r.frames_video == Some(FramesVideo::Mp4) {
        ui.horizontal(|ui| {
            ui.label("Quality");
            mp4_quality(ui, "frames-mp4-quality", &mut r.mp4_crf);
        });
    }
    ui.add_enabled(
        r.frames_video.is_some(),
        egui::Checkbox::new(&mut r.delete_frames, "Delete frames afterwards"),
    )
    .on_hover_text(
        "Only after FFmpeg has finished and the video exists. Only the numbered frame \
         files go.",
    );
}

fn folder_button(ui: &mut egui::Ui, dir: &std::path::Path) {
    if ui
        .button("Open folder")
        .on_hover_text(dir.display().to_string())
        .clicked()
        && let Err(e) = std::process::Command::new("explorer").arg(dir).spawn()
    {
        warn!("could not open {}: {e}", dir.display());
    }
}

/// Position, rotation, FOV and tick of the selected key.
fn key_inspector(
    ui: &mut egui::Ui,
    rate: TickRate,
    cam: &mut FlyCam,
    playback: &mut Playback,
    bindings: &Bindings,
    ed: &mut Editor,
) {
    let Some(key) = ed
        .sel
        .key
        .and_then(|k| ed.sel.active(&ed.doc)?.keys().get(k).copied())
    else {
        ui.weak("No keyframe selected. Click one in the viewport, the outliner or the timeline.");
        return;
    };
    let first = ed
        .sel
        .active(&ed.doc)
        .and_then(|p| p.keys().first())
        .map_or(key.tick, |k| k.tick);

    let mut tick = key.tick.round();
    let mut pos = key.pos;
    let before = key.rot.to_euler();
    let mut angles = before;
    let mut fov = key.fov;
    let compact = ui.available_width() >= 232.;
    egui::Grid::new("key-grid")
        .num_columns(if compact { 4 } else { 2 })
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            let offset = format!("+{}", fmt_time(rate.seconds(key.tick - first.0)));
            ui.label("Tick");
            if compact {
                ui.add(egui::DragValue::new(&mut tick).speed(0.5))
                    .on_hover_text(offset);
            } else {
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut tick).speed(0.5));
                    ui.weak(offset);
                });
                ui.end_row();
            }
            let mut lens = |ui: &mut egui::Ui| {
                ui.label("FOV");
                ui.add(
                    egui::DragValue::new(&mut fov)
                        .speed(0.25)
                        .range(1.0..=179.0)
                        .clamp_existing_to_range(false)
                        .max_decimals(2)
                        .suffix("°"),
                );
                ui.end_row();
            };
            let xyz = ["X", "Y", "Z"].into_iter().zip(&mut pos);
            let turns = [
                ("Pitch", &mut angles.pitch),
                ("Yaw", &mut angles.yaw),
                ("Roll", &mut angles.roll),
            ];
            let coordinate = |ui: &mut egui::Ui, (label, v): (&str, &mut f64)| {
                ui.label(label);
                ui.add(egui::DragValue::new(v).speed(1.0).max_decimals(2));
            };
            let rotation = |ui: &mut egui::Ui, (label, v): (&str, &mut f64)| {
                ui.label(label);
                ui.add(
                    egui::DragValue::new(v)
                        .speed(0.25)
                        .max_decimals(2)
                        .suffix("°"),
                );
                ui.end_row();
            };
            if compact {
                lens(ui);
                for (axis, turn) in xyz.zip(turns) {
                    coordinate(ui, axis);
                    rotation(ui, turn);
                }
            } else {
                for axis in xyz {
                    coordinate(ui, axis);
                    ui.end_row();
                }
                for turn in turns {
                    rotation(ui, turn);
                }
                lens(ui);
            }
        });

    let mut new = CameraKey { pos, fov, ..key };
    if tick != key.tick.round() {
        new.tick = Tick::from_int(tick);
    }
    if angles != before {
        new = CameraKey::from_euler(new.tick, new.pos, angles, new.fov);
    }
    if new != key && !editor::edit_key(&mut ed.doc, &mut ed.sel, new) {
        ed.project
            .error(format!("Tick {tick} already has a keyframe on this path."));
    }

    ui.add_space(6.0);
    let btn = |text: &str| egui::Button::new(text).min_size(vec2(0.0, theme::BUTTON_HEIGHT));
    ui.horizontal_wrapped(|ui| {
        if ui
            .add(btn("Go to tick"))
            .on_hover_text("Move the playhead to this keyframe")
            .clicked()
        {
            playback.playing = false;
            playback.tick = key.tick;
        }
        if ui
            .add(btn("Set from view"))
            .on_hover_text("Take the position, rotation and FOV of the current view")
            .clicked()
        {
            let k = editor::key_at(key.tick, editor::current_pose(&ed.view, cam));
            editor::edit_key(&mut ed.doc, &mut ed.sel, k);
        }
        if ui
            .add(btn("Fly camera here"))
            .on_hover_text("Move the free camera to this keyframe (roll is dropped)")
            .clicked()
        {
            let a = editor::free_camera_angles(&key);
            cam.pos = key.pos;
            cam.pitch = a.pitch;
            cam.yaw = a.yaw;
            cam.fov = key.fov;
            ed.view.set_path(false);
            ed.view.next = crate::camera::CameraMove::Glide;
        }
        if ui
            .add(btn("Delete"))
            .on_hover_text(with_chord(
                "Delete this keyframe",
                &bindings.chords_label(Action::DeleteKeyframe),
            ))
            .clicked()
        {
            editor::delete_selected(&mut ed.doc, &mut ed.sel);
        }
    });
}

/// The Path card's Length: the time from the first to the last key, of the
/// selected keys when two or more are selected, else of the whole path.
/// Editing it stretches those keys about the first one
/// (`editor::set_length`, each key to the nearest tick; refused when two
/// keys would meet or one would pass the demo's end).
/// Ticks from `first` to `last`, widened before subtracting, so keys at the
/// two ends of the tick range can't overflow.
fn span_ticks(first: Tick, last: Tick) -> i64 {
    i64::from(last.round()) - i64::from(first.round())
}

/// The length in ticks the Length field asks for, or `None` for no edit:
/// the field still shows `shown` (drawing the card never edits the path),
/// the value isn't a usable length, or it is the same whole number of ticks
/// as `current`.
fn length_edit(current: i64, shown: f64, wanted: f64, rate: TickRate) -> Option<i64> {
    if wanted == shown || !wanted.is_finite() {
        return None;
    }
    let ticks = rate.ticks_in(wanted).round();
    if !(1.0..=(2 * editor::TICK_LIMIT) as f64).contains(&ticks) {
        return None;
    }
    let ticks = ticks as i64;
    (ticks != current).then_some(ticks)
}

fn length_row(ui: &mut egui::Ui, rate: TickRate, range: Option<(Tick, Tick)>, ed: &mut Editor) {
    let ticks = if ed.sel.count() >= 2 {
        let t = ed.sel.selected_ticks(&ed.doc);
        t.last()
            .copied()
            .zip(t.first().copied())
            .map(|(b, a)| b - a)
    } else {
        ed.sel
            .active(&ed.doc)
            .and_then(|p| p.tick_range())
            .map(|(a, b)| span_ticks(a, b))
    };
    let Some(ticks) = ticks.filter(|t| *t > 0) else {
        return;
    };
    let seconds = rate.seconds(Tick::new(ticks as f64));
    let mut wanted = seconds;
    let scope = if ed.sel.count() >= 2 {
        "the selected keys"
    } else {
        "the whole path"
    };
    ui.horizontal(|ui| {
        ui.label("Length");
        let changed = ui
            .add(
                egui::DragValue::new(&mut wanted)
                    .speed(0.02)
                    .range(0.01..=seconds.max(3600.0))
                    .clamp_existing_to_range(false)
                    .max_decimals(2)
                    .suffix(" s"),
            )
            .on_hover_text(format!(
                "Time from the first to the last of {scope}. Editing it stretches \
                 them about the first key, each to the nearest tick."
            ))
            .changed();
        if changed
            && let Some(length) = length_edit(ticks, seconds, wanted, rate)
            && !editor::set_length(&mut ed.doc, &mut ed.sel, length, range)
        {
            ed.project.info(
                "Can't stretch that far: two keys would meet or one would pass the demo's end.",
            );
        }
    });
}

/// Name, smoothing and hold of the active path, what it still needs, and
/// the per-channel interpolators under Advanced.
fn path_inspector(
    ui: &mut egui::Ui,
    rate: TickRate,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
) {
    let i = ed.sel.path;
    let Some(path) = ed.doc.paths.get_mut(i) else {
        return;
    };
    egui::Grid::new("path-grid")
        .num_columns(2)
        .spacing([8.0, 6.0])
        .show(ui, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut path.name).desired_width(f32::INFINITY));
            ui.end_row();
            ui.label("Smoothing");
            let mut s = editor::smoothing(path);
            let mut options = vec![
                (
                    Smoothing::Linear,
                    "Linear",
                    "Straight between keys: HLAE linear / sLinear. Needs 2 keys.",
                ),
                (
                    Smoothing::Cubic,
                    "Cubic",
                    "A smooth curve through the keys: HLAE cubic / sCubic, HLAE's default. \
                     Needs 4 keys.",
                ),
            ];
            if s == Smoothing::Custom {
                options.push((
                    Smoothing::Custom,
                    "Custom",
                    "Set per channel under Advanced",
                ));
            }
            if widgets::segmented(ui, &mut s, &options) {
                editor::set_smoothing(path, s);
            }
            ui.end_row();
        });
    ui.checkbox(&mut path.hold, "Hold first and last pose")
        .on_hover_text("Outside the path, hold its first or last pose (HLAE mirv_campath hold)");
    ui.add_space(2.0);
    let have = path.keys().len();
    match path.tick_range() {
        Some((lo, hi)) if path.can_eval() => {
            ui.weak(format!(
                "{have} keys, ticks {}–{}, {:.2} s",
                lo.round(),
                hi.round(),
                rate.seconds(hi - lo.0)
            ));
        }
        _ => {
            let need = editor::keys_needed(path);
            let smooth = editor::smoothing(path);
            ui.colored_label(
                WARN.gamma_multiply(theme::breathe(ui)),
                format!(
                    "{} needs {need} keys; this path has {have}. The path camera \
                     stays off until it has enough.",
                    smooth.label()
                ),
            );
            ui.horizontal_wrapped(|ui| {
                let add = with_chord(
                    "Add key at playhead",
                    &bindings.chords_label(Action::AddKeyframe),
                );
                if theme::primary_button(ui, add).clicked() {
                    invoke.write(Invoke(Action::AddKeyframe));
                }
                if smooth != Smoothing::Linear
                    && ui
                        .add(
                            egui::Button::new("Use linear (needs 2)")
                                .min_size(vec2(0.0, theme::BUTTON_HEIGHT)),
                        )
                        .on_hover_text("Straight lines between keys, as HLAE plays them")
                        .clicked()
                {
                    editor::set_smoothing(path, Smoothing::Linear);
                }
            });
        }
    }
    ui.add_space(2.0);
    egui::CollapsingHeader::new("Advanced")
        .id_salt("path-advanced")
        .default_open(false)
        .show(ui, |ui| {
            egui::Grid::new("path-interp")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Position");
                    combo(
                        ui,
                        "pos-interp",
                        &mut path.position_interp,
                        &[DoubleInterp::Cubic, DoubleInterp::Linear],
                    );
                    ui.end_row();
                    ui.label("Rotation");
                    combo(
                        ui,
                        "rot-interp",
                        &mut path.rotation_interp,
                        &[QuatInterp::SCubic, QuatInterp::SLinear],
                    );
                    ui.end_row();
                    ui.label("FOV");
                    combo(
                        ui,
                        "fov-interp",
                        &mut path.fov_interp,
                        &[DoubleInterp::Cubic, DoubleInterp::Linear],
                    );
                    ui.end_row();
                });
            ui.weak("HLAE mirv_campath edit interp, per channel.");
        });
    ui.add_space(4.0);
    let mut delete = false;
    ui.horizontal(|ui| {
        if ui
            .add(egui::Button::new("New path").min_size(vec2(0.0, theme::BUTTON_HEIGHT)))
            .clicked()
        {
            editor::new_path(&mut ed.doc, &mut ed.sel);
        }
        if ui
            .add(egui::Button::new("Duplicate").min_size(vec2(0.0, theme::BUTTON_HEIGHT)))
            .on_hover_text("Copy this path with its keys, smoothing, hold and visuals")
            .clicked()
        {
            let i = ed.sel.path;
            editor::duplicate_path(&mut ed.doc, &mut ed.sel, i);
        }
        delete = ui
            .add(egui::Button::new("Delete path").min_size(vec2(0.0, theme::BUTTON_HEIGHT)))
            .clicked();
    });
    if delete {
        editor::delete_path(&mut ed.doc, &mut ed.sel);
    }
}

/// HLAE's names for the interpolators.
fn interp_name<T: std::fmt::Debug>(v: &T) -> String {
    match format!("{v:?}").as_str() {
        "Linear" => "linear".to_owned(),
        "Cubic" => "cubic".to_owned(),
        "SLinear" => "sLinear".to_owned(),
        "SCubic" => "sCubic".to_owned(),
        other => other.to_owned(),
    }
}

fn combo<T: Copy + PartialEq + std::fmt::Debug>(
    ui: &mut egui::Ui,
    id: &str,
    value: &mut T,
    options: &[T],
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(interp_name(value))
        .width(90.0)
        .show_ui(ui, |ui| {
            for &o in options {
                ui.selectable_value(value, o, interp_name(&o));
            }
        });
}

/// What each group of the Controls window lists, in order. Every action
/// is in exactly one group (tested).
const CONTROL_GROUPS: [(&str, &[Action]); 4] = [
    (
        "Camera",
        &[
            Action::ToggleCamera,
            Action::PrevPlayer,
            Action::NextPlayer,
            Action::ToggleGuides,
        ],
    ),
    (
        "Keyframes",
        &[
            Action::AddKeyframe,
            Action::DeleteKeyframe,
            Action::SelectAll,
            Action::ClearSelection,
            Action::NudgeBack,
            Action::NudgeForward,
            Action::NudgeSecondBack,
            Action::NudgeSecondForward,
            Action::Copy,
            Action::Paste,
            Action::DuplicatePath,
            Action::MoveItemUp,
            Action::MoveItemDown,
        ],
    ),
    (
        "Playback",
        &[
            Action::PlayPause,
            Action::TickBack,
            Action::TickForward,
            Action::SecondBack,
            Action::SecondForward,
            Action::PrevRound,
            Action::NextRound,
        ],
    ),
    (
        "Project",
        &[
            Action::Undo,
            Action::Redo,
            Action::NewProject,
            Action::OpenProject,
            Action::OpenDemo,
            Action::Save,
            Action::SaveAs,
            Action::Settings,
            Action::DebugOverlay,
        ],
    ),
];

/// Help > Controls: the mouse and keyboard controls in groups, each row
/// the action and its keys drawn as key caps.
pub fn controls(ui: &mut egui::Ui, bindings: &Bindings) {
    let m = &bindings.movement;
    let k = crate::bindings::key_label;
    // Mouse and movement rows, before each group's rebindable actions.
    let fly = [k(m.forward), k(m.left), k(m.back), k(m.right)];
    let camera: Vec<(&str, Vec<String>)> = vec![
        ("Look around", vec!["Hold right mouse".into()]),
        ("Fly", fly.to_vec()),
        ("Up / down", vec![k(m.up), k(m.down)]),
        ("Fly faster", vec![format!("Hold {}", k(m.fast))]),
        ("Fly speed", vec!["Mouse wheel".into()]),
    ];
    let timeline: Vec<(&str, Vec<String>)> = vec![
        ("Scroll tracks", vec!["Mouse wheel".into()]),
        (
            "Pan in time",
            vec!["Shift+wheel".into(), "Middle drag".into()],
        ),
        (
            "Zoom at pointer",
            vec!["Alt+wheel".into(), "Ctrl+wheel".into()],
        ),
        ("Scrub", vec!["Drag ruler".into()]),
        ("Trim a shot", vec!["Drag either end".into()]),
        ("Resize timeline", vec!["Drag top edge".into()]),
    ];
    let keys: Vec<(&str, Vec<String>)> = vec![
        ("Select a keyframe", vec!["Click".into()]),
        (
            "Add to / take out of the selection",
            vec!["Shift+click".into()],
        ),
        ("Move it", vec!["Drag".into()]),
        ("Move it level", vec!["Alt+drag".into()]),
        ("Add a key on a curve", vec!["Ctrl+click".into()]),
    ];
    let group =
        |ui: &mut egui::Ui, title: &str, extra: &[(&str, Vec<String>)], actions: &[Action]| {
            ui.label(
                egui::RichText::new(title)
                    .strong()
                    .size(14.0)
                    .color(theme::egui_rgb(theme::ACCENT)),
            );
            ui.add_space(2.0);
            egui::Grid::new(("controls", title))
                .num_columns(2)
                .spacing(egui::vec2(16.0, 6.0))
                .min_col_width(150.0)
                .show(ui, |ui| {
                    for (what, caps) in extra {
                        ui.label(*what);
                        ui.horizontal(|ui| {
                            for c in caps {
                                key_cap(ui, c);
                            }
                        });
                        ui.end_row();
                    }
                    for &a in actions {
                        ui.label(a.label());
                        ui.horizontal(|ui| {
                            let chords: Vec<_> = bindings
                                .actions
                                .iter()
                                .filter(|(b, _)| *b == a)
                                .map(|&(_, c)| crate::bindings::chord_label(c))
                                .collect();
                            if chords.is_empty() {
                                ui.weak("not set");
                            }
                            for (i, c) in chords.iter().enumerate() {
                                if i > 0 {
                                    ui.weak("or");
                                }
                                key_cap(ui, c);
                            }
                        });
                        ui.end_row();
                    }
                });
            ui.add_space(12.0);
        };
    ui.columns(2, |cols| {
        let (left, right) = cols.split_at_mut(1);
        group(
            &mut left[0],
            CONTROL_GROUPS[0].0,
            &camera,
            CONTROL_GROUPS[0].1,
        );
        group(
            &mut left[0],
            CONTROL_GROUPS[1].0,
            &keys,
            CONTROL_GROUPS[1].1,
        );
        group(&mut right[0], "Timeline", &timeline, &[]);
        group(&mut right[0], CONTROL_GROUPS[2].0, &[], CONTROL_GROUPS[2].1);
        group(&mut right[0], CONTROL_GROUPS[3].0, &[], CONTROL_GROUPS[3].1);
    });
    for a in bindings.shadowed() {
        ui.colored_label(
            WARN,
            format!("{} is on a movement key and never fires", a.label()),
        );
    }
    ui.weak("Change keys in Settings > Keys.");
}

/// A key or mouse button drawn as a key cap.
fn key_cap(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(theme::egui_rgb(theme::S2))
        .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 1))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(13.0)
                    .color(theme::egui_rgb(theme::TEXT)),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Record column's buttons stay whole under any number of checks, and
    /// the list grows back after it was short (a `ScrollArea` around all of it
    /// kept the panel at its first height).
    #[test]
    fn the_record_buttons_never_scroll() {
        const BUTTONS: f32 = 150.;
        for column in [190., 260., 320., 480., 800.] {
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(300., column));
            // From no checks to many and back, as problems come and go.
            for rows in [0, 3, 100, 1, 0] {
                let (mut footer, mut buttons, mut list) =
                    (Rect::NOTHING, Rect::NOTHING, Rect::NOTHING);
                for _ in 0..4 {
                    let input = egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(input, |ui| {
                        let limit = checks_height(ui.available_height());
                        let panel = egui::Panel::bottom("render-footer").resizable(false);
                        footer = panel
                            .show(ui, |ui| {
                                list = Rect::NOTHING;
                                if rows > 0 {
                                    let shown = ui.scope(|ui| {
                                        checks_list(ui, limit, |ui| {
                                            for _ in 0..rows {
                                                ui.label("A problem");
                                            }
                                        })
                                    });
                                    list = shown.response.rect;
                                }
                                let size = vec2(ui.available_width(), BUTTONS);
                                buttons = ui.allocate_exact_size(size, Sense::hover()).0;
                            })
                            .response
                            .rect;
                    });
                    out.textures_delta.clear();
                }
                let at = format!("{rows} rows in {column}: {footer:?} {buttons:?} {list:?}");
                assert!(screen.contains_rect(buttons), "{at}");
                assert!(footer.contains_rect(buttons), "{at}");
                if rows > 0 {
                    assert!(list.top() >= 0. && list.bottom() <= buttons.top(), "{at}");
                    assert!(list.height() <= checks_height(column) + 1., "{at}");
                }
                if rows == 3 && column >= 480. {
                    assert!(list.height() > 40., "{at}");
                }
                if rows == 100 {
                    assert!(list.height() > checks_height(column) - 2., "{at}");
                }
            }
        }
    }

    /// However tall the timeline was dragged, the Render column keeps room for
    /// its buttons; the editor's own limit is unchanged.
    #[test]
    fn a_tall_timeline_leaves_the_render_column_its_buttons() {
        assert_eq!(timeline_height(Some(900.), 1080., 960., true), Some(540.));
        assert_eq!(timeline_height(Some(900.), 1080., 960., false), Some(740.));
        assert_eq!(timeline_height(Some(200.), 1080., 960., true), Some(200.));
        assert_eq!(timeline_height(None, 1080., 960., true), None);
    }

    #[test]
    fn the_end_is_cut_only_when_the_body_is_turned_off() {
        let end = Tick::new(900.0);
        // Shown (any demo, a follow shot without the body): untouched.
        assert_eq!(body_off_end(end, Some(599), false), end);
        assert_eq!(body_off_end(end, None, true), end);
        // Turned off by the checkbox or the Camera card's Reset (which
        // clears `body` too: `FollowCamera::default()`).
        assert_eq!(FollowCamera::default().body, None);
        assert_eq!(body_off_end(end, Some(599), true), Tick::new(599.0));
        assert_eq!(
            body_off_end(Tick::new(500.0), Some(599), true),
            Tick::new(500.0)
        );
    }
    use sightline_hlae::render::FrameProgress;

    /// Every ranged number field and slider in the app's UI, by source:
    /// each must leave a value outside its range alone until the user edits
    /// it. egui's default clamps the shown value and marks it changed, so
    /// just drawing a card edited the document (a 3,750 s path read 3,600 s).
    #[test]
    fn no_number_field_edits_a_value_by_drawing_it() {
        let files = [
            ("ui.rs", include_str!("ui.rs")),
            ("ui/highlights.rs", include_str!("ui/highlights.rs")),
            ("timeline.rs", include_str!("timeline.rs")),
            ("editor.rs", include_str!("editor.rs")),
            ("wall_check.rs", include_str!("wall_check.rs")),
            ("settings_window.rs", include_str!("settings_window.rs")),
            ("key_preview.rs", include_str!("key_preview.rs")),
            ("menu.rs", include_str!("menu.rs")),
        ];
        // The end of the call starting at `open` (an index just past "(").
        fn close(s: &str, open: usize) -> usize {
            let mut depth = 1;
            for (i, c) in s[open..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            return open + i;
                        }
                    }
                    _ => {}
                }
            }
            s.len()
        }
        let mut seen = 0;
        for (name, src) in files {
            // Only the code, not this test's own text.
            let src = src.split("#[cfg(test)]\nmod tests").next().unwrap();
            for (kind, builder, needs) in [
                (
                    "DragValue",
                    "DragValue::new(",
                    ".clamp_existing_to_range(false)",
                ),
                (
                    "Slider",
                    "Slider::new(",
                    ".clamping(egui::SliderClamping::Edits)",
                ),
            ] {
                for (at, _) in src.match_indices(builder) {
                    // The builder chain: up to the end of the enclosing
                    // statement or argument list.
                    let start = at + builder.len();
                    let mut end = close(src, start);
                    let mut chain = String::new();
                    loop {
                        let rest = &src[end + 1..];
                        let trimmed = rest.trim_start();
                        if !trimmed.starts_with('.') {
                            break;
                        }
                        let off = end + 1 + (rest.len() - trimmed.len());
                        let Some(p) = src[off..].find('(') else { break };
                        let e = close(src, off + p + 1);
                        chain.push_str(&src[off..=e]);
                        end = e;
                    }
                    let ranged = kind == "Slider" || chain.contains(".range(");
                    if ranged {
                        seen += 1;
                        let line = src[..at].lines().count();
                        assert!(
                            chain.contains(needs),
                            "{name}:{line}: a ranged {kind} without {needs}: {chain}"
                        );
                    }
                }
            }
        }
        assert!(seen >= 20, "the scan found the fields ({seen})");
    }

    #[test]
    fn the_view_label_grows_with_its_text() {
        let ctx = egui::Context::default();
        let rest = Rect::from_min_size(egui::pos2(0.0, 0.0), vec2(900.0, 500.0));
        let size = |text: &str| {
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(rest),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    view_label(&ui.ctx().clone(), rest, text.to_owned(), true)
                });
                out.textures_delta.clear();
            }
            let id = egui::Id::new("render-view-label");
            ctx.memory(|m| m.area_rect(id)).unwrap().size()
        };
        let short = size("R");
        let long = size("Ramp · through the path camera");
        assert_eq!(long.y, short.y, "one line");
        assert!(long.x > short.x);
        let more = size(&"a long name ".repeat(40));
        assert!(more.x <= rest.width() && more.y > short.y);
    }

    #[test]
    fn a_number_field_out_of_range_is_shown_as_it_is() {
        // The behaviour the source check relies on, in egui itself.
        let ctx = egui::Context::default();
        for allow in [false, true] {
            let mut v = 3750.0f64;
            let mut changed = false;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                changed = ui
                    .add(
                        egui::DragValue::new(&mut v)
                            .range(0.01..=3600.0)
                            .clamp_existing_to_range(allow),
                    )
                    .changed();
            });
            // Nothing paints here; epaint asserts deltas are handled.
            out.textures_delta.clear();
            if allow {
                assert_eq!((v, changed), (3600.0, true), "egui's default clamps");
            } else {
                assert_eq!((v, changed), (3750.0, false));
            }
        }
    }

    #[test]
    fn the_length_field_edits_only_when_the_user_changes_it() {
        let rate = TickRate::CS2_DEMO;
        let ticks = rate.ticks_in(3750.0).round() as i64;
        let shown = rate.seconds(Tick::new(ticks as f64));
        // Drawn and untouched: no edit, whatever the field's range.
        assert_eq!(length_edit(ticks, shown, shown, rate), None);
        // Typed the same length to fewer decimals: the same ticks, no edit.
        assert_eq!(length_edit(ticks, shown, 3750.0, rate), None);
        // A real change.
        assert_eq!(
            length_edit(ticks, shown, 10.0, rate),
            Some(rate.ticks_in(10.0).round() as i64)
        );
        // Nonsense is no edit.
        for bad in [f64::NAN, f64::INFINITY, -1.0, 0.0, 1e300] {
            assert_eq!(length_edit(ticks, shown, bad, rate), None, "{bad}");
        }
        // Keys at both ends of the tick range: widened before subtracting.
        let (a, b) = (
            Tick::from_int(-2_147_483_647),
            Tick::from_int(2_147_483_647),
        );
        assert_eq!(span_ticks(a, b), 4_294_967_294);
        assert_eq!(span_ticks(b, a), -4_294_967_294);
    }

    #[test]
    fn controls_list_every_action_once() {
        let listed: Vec<Action> = CONTROL_GROUPS
            .iter()
            .flat_map(|(_, a)| a.iter().copied())
            .collect();
        assert_eq!(listed.len(), Action::ALL.len());
        for a in Action::ALL {
            assert_eq!(listed.iter().filter(|&&b| b == a).count(), 1, "{a:?}");
        }
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(0.0), "0:00.00");
        assert_eq!(fmt_time(75.5), "1:15.50");
        assert_eq!(fmt_time(-1.25), "-0:01.25");
    }

    #[test]
    fn preview_text_explains_itself() {
        assert_eq!(preview_text(&PathPreview::Off, "K"), None);
        let (t, ok) = preview_text(&PathPreview::NeedsKeys { have: 2, need: 4 }, "K").unwrap();
        assert!(!ok && t.contains("4 keyframes (2 so far)"));
        assert!(
            preview_text(&PathPreview::NoPath, "K")
                .unwrap()
                .0
                .contains("Press K")
        );
        assert!(preview_text(&PathPreview::Showing, "K").unwrap().1);
    }

    #[test]
    fn interp_names_match_hlae() {
        assert_eq!(interp_name(&DoubleInterp::Cubic), "cubic");
        assert_eq!(interp_name(&QuatInterp::SLinear), "sLinear");
    }

    fn path(name: &str, keys: &[i32]) -> CameraPath {
        let mut p = CameraPath::new(name);
        editor::set_smoothing(&mut p, Smoothing::Linear);
        for (i, &t) in keys.iter().enumerate() {
            p.insert(CameraKey::from_euler(
                Tick::from_int(t),
                [i as f64 * 10.0, 0.0, 0.0],
                sightline_core::QEulerAngles::default(),
                90.0,
            ));
        }
        p
    }

    fn input<'a>(paths: &'a [CameraPath], scope: &'a [usize]) -> CheckInput<'a> {
        CheckInput {
            rate: TickRate::default(),
            demo_ready: true,
            demo_unreadable: None,
            patch_warning: None,
            checking: false,
            installs_error: None,
            hlae_too_old: None,
            in_game_folder: false,
            settings_error: None,
            ffmpeg_missing: false,
            ffmpeg_found: true,
            custom_preset: false,
            short_of_space: false,
            paths,
            scope,
            shots: &[],
            visuals: Box::leak(Box::default()),
            lut_exists: |p| p.ends_with("film.cube"),
            reshade: Some(true),
            game_reshade_ini: None,
        }
    }

    #[test]
    fn an_unreadable_demo_blocks_recording_with_its_reason() {
        let paths = [path("Ready", &[300, 400])];
        let items = render_checklist(&CheckInput {
            demo_unreadable: Some(crate::demo::DEMO_UNREADABLE),
            ..input(&paths, &[0])
        });
        let line = items
            .iter()
            .find(|i| i.fix == Some(Fix::OpenDemo))
            .expect("a demo line");
        assert!(line.blocks(), "{items:?}");
        assert_eq!(line.tip.as_deref(), Some(crate::demo::DEMO_UNREADABLE));
        assert!(!items.iter().any(|i| i.text == "Demo loaded"));
        // Test look and Test all looks are stopped by it too.
        assert!(crate::look_test::blocked_reason(&items, true, &[]).is_some());
    }

    #[test]
    fn test_look_of_the_selection_is_blocked_only_by_its_own_problems() {
        let test_blocked = |items: &[CheckItem], reel: bool| {
            crate::look_test::blocked_reason(items, reel, &[]).is_some()
        };
        // "Short" has one key of the two it needs; "Ready" is fine.
        let paths = [path("Short", &[100]), path("Ready", &[300, 400])];
        let queue = render_checklist(&input(&paths, &[0, 1]));
        // The queue (Test all looks, Start render) is blocked by "Short".
        assert!(test_blocked(&queue, true), "{queue:?}");
        // Test look of "Ready" alone: the other path doesn't block it,
        // ticked or not.
        let ready = render_checklist(&input(&paths, &[1]));
        assert!(!test_blocked(&ready, false), "{ready:?}");
        // A selected shot, with nothing ticked: fine.
        let shot = PovShot::new(
            "Entry",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick::from_int(100),
            Tick::from_int(400),
        );
        let shots = [shot];
        let one = render_checklist(&CheckInput {
            shots: &shots,
            ..input(&paths, &[])
        });
        assert!(!test_blocked(&one, false), "{one:?}");
        // Test look of "Short" itself: blocked, with its reason.
        let short = render_checklist(&input(&paths, &[0]));
        assert!(test_blocked(&short, false));
        assert!(
            short
                .iter()
                .any(|i| i.blocks() && i.text.contains("Short needs 1 more key"))
        );
        // Install-level lines still block a single test.
        let no_hlae = render_checklist(&CheckInput {
            installs_error: Some("no HLAE"),
            ..input(&paths, &[1])
        });
        assert!(test_blocked(&no_hlae, false));
        // The render folder doesn't matter to a test (it records in temp).
        let in_game = render_checklist(&CheckInput {
            in_game_folder: true,
            ..input(&paths, &[1])
        });
        assert!(in_game.iter().any(CheckItem::blocks));
        assert!(!test_blocked(&in_game, false));
    }

    #[test]
    fn a_graded_render_needs_space_for_the_retouch_copy() {
        let rate = TickRate::CS2_DEMO;
        let mut s = RenderSettings::default();
        RenderFormat::Tga.apply(&mut s);
        let paths = [path("Long", &[100, 1100]), path("Short", &[2000, 2200])];
        let (plain, n) = scope_estimate(&s, rate, &paths, &[]).unwrap();
        let mut graded = paths.clone();
        let mut v = Visuals::default();
        v.settings.grade.contrast = 1.2;
        graded[1].visuals = Some(v);
        let (more, m) = scope_estimate(&s, rate, &graded, &[]).unwrap();
        assert_eq!(n, m, "the frames recorded are the same");
        // The graded path's frames once more (only it is retouched).
        let short = sightline_hlae::output::batch_frames(&paths[1..], rate, s.fps);
        assert_eq!(more, plain + estimate_bytes(&s, short).unwrap());
        // Graded project-wide: the largest take is counted once more.
        s.visuals.settings.grade.contrast = 1.2;
        let (all, _) = scope_estimate(&s, rate, &paths, &[]).unwrap();
        let long = sightline_hlae::output::batch_frames(&paths[..1], rate, s.fps);
        assert_eq!(all, plain + estimate_bytes(&s, long).unwrap());
    }

    #[test]
    fn a_graded_pov_shots_estimate_counts_its_lead_in() {
        let rate = TickRate::CS2_DEMO;
        let mut s = RenderSettings::default();
        RenderFormat::Tga.apply(&mut s);
        s.fps = 60.0;
        // 2 s at 64 tick/s.
        let mut shot = PovShot::new(
            "Entry",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick::from_int(1600),
            Tick::from_int(1728),
        );
        let (_, n) = scope_estimate(&s, rate, &[], std::slice::from_ref(&shot)).unwrap();
        // 120 frames, both ends, and the 3 lead-in frames, as the job expects.
        assert_eq!(n, 124);
        let mut v = Visuals::default();
        v.settings.grade.contrast = 1.2;
        shot.visuals = Some(v);
        let (graded, m) = scope_estimate(&s, rate, &[], &[shot]).unwrap();
        assert_eq!(m, 124);
        // The retouch copy counts the lead-in too.
        assert_eq!(graded, estimate_bytes(&s, 2 * 124).unwrap());
    }

    #[test]
    fn the_estimate_counts_no_crosshair_where_show_on_is_off() {
        let rate = TickRate::CS2_DEMO;
        let mut s = RenderSettings::default();
        RenderFormat::Tga.apply(&mut s);
        s.fps = 60.0;
        s.visuals.settings.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        let shot = [PovShot::new(
            "Entry",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick::from_int(1600),
            Tick::from_int(1728),
        )];
        let bytes = |s: &RenderSettings| scope_estimate(s, rate, &[], &shot).unwrap().0;
        assert_eq!(bytes(&s), estimate_bytes(&s, 2 * 124).unwrap());
        s.visuals.show_on.pov = false;
        assert_eq!(bytes(&s), estimate_bytes(&s, 124).unwrap());
    }

    #[test]
    fn the_selected_scope_is_the_shot_else_the_active_path() {
        let mut doc = Document::default();
        doc.paths.push(path("A", &[100, 200]));
        doc.paths.push(path("B", &[300, 400]));
        doc.paths[1].left_out = true;
        let mut sel = Selection::default();
        sel.path = 1;
        assert_eq!(selected_scope(&doc, &sel), (vec![1], vec![]));
        doc.shots.push(PovShot::new(
            "S",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick::from_int(10),
            Tick::from_int(90),
        ));
        sel.shot = Some(0);
        let (p, s) = selected_scope(&doc, &sel);
        assert!(p.is_empty() && s.len() == 1);
        sel = Selection::default();
        sel.path = 9;
        assert_eq!(selected_scope(&doc, &sel), (vec![], vec![]));
    }

    #[test]
    fn checklist_needs_reshade_and_one_depth_of_field_per_launch() {
        let paths = [path("Entry", &[100, 200]), path("Exit", &[300, 400])];
        let with = |focus: f64| {
            let mut v = Visuals::default();
            v.settings.dof.on = true;
            v.settings.dof.focus = focus;
            Some(v)
        };
        let mut blurred = paths.clone();
        blurred[0].visuals = with(300.0);
        let items = render_checklist(&input(&blurred, &[0, 1]));
        assert!(!items.iter().any(CheckItem::blocks), "{items:?}");
        assert!(
            items
                .iter()
                .any(|i| i.text == "ReShade ready for depth of field")
        );
        let items = render_checklist(&CheckInput {
            reshade: Some(false),
            ..input(&blurred, &[0, 1])
        });
        let line = items
            .iter()
            .find(|i| i.fix == Some(Fix::InstallReShade))
            .unwrap();
        assert!(line.blocks());
        let items = render_checklist(&CheckInput {
            reshade: None,
            ..input(&blurred, &[0, 1])
        });
        assert!(items.iter().any(|i| i.dot == widgets::Dot::Busy));
        // A ReShade.ini beside cs2.exe blocks depth of field, and only it.
        let ini = std::path::Path::new(r"C:\CS2\game\bin\win64\ReShade.ini");
        let items = render_checklist(&CheckInput {
            game_reshade_ini: Some(ini),
            ..input(&blurred, &[0, 1])
        });
        let line = items
            .iter()
            .find(|i| i.text.starts_with("Rename or move"))
            .unwrap();
        assert!(line.blocks());
        assert!(
            line.text
                .ends_with(r"win64\ReShade.ini to use depth of field")
        );
        let items = render_checklist(&CheckInput {
            game_reshade_ini: Some(ini),
            ..input(&paths, &[0, 1])
        });
        assert!(!items.iter().any(|i| i.text.starts_with("Rename or move")));
        // Two values in one launch: refused, with "Render selected".
        blurred[1].visuals = with(900.0);
        let items = render_checklist(&input(&blurred, &[0, 1]));
        let line = items
            .iter()
            .find(|i| i.fix == Some(Fix::RenderSelected))
            .unwrap();
        assert!(line.blocks() && line.text.contains("separate renders"));
        // Unticking one leaves one value.
        let items = render_checklist(&input(&blurred, &[1]));
        assert!(!items.iter().any(CheckItem::blocks), "{items:?}");
        // Nothing with depth of field: no ReShade line at all.
        let items = render_checklist(&CheckInput {
            reshade: Some(false),
            ..input(&paths, &[0, 1])
        });
        assert!(!items.iter().any(|i| i.text.contains("ReShade")));
    }

    #[test]
    fn checklist_flags_what_stops_a_colour_grade() {
        let paths = [path("Entry", &[100, 200])];
        let graded = |lut: Option<&str>| {
            let mut v = Visuals::default();
            v.settings.grade.saturation = 1.2;
            v.settings.grade.lut = lut.map(PathBuf::from);
            &*Box::leak(Box::new(v))
        };
        // A grade with FFmpeg and a LUT that's there: all green.
        let items = render_checklist(&CheckInput {
            visuals: graded(Some("C:/luts/film.cube")),
            ..input(&paths, &[0])
        });
        assert!(items.iter().all(|i| i.dot == widgets::Dot::Ok), "{items:?}");
        // No FFmpeg, a custom preset, a missing LUT and a wrong one: warnings.
        let items = render_checklist(&CheckInput {
            visuals: graded(Some("C:/luts/gone.cube")),
            ffmpeg_found: false,
            custom_preset: true,
            ..input(&paths, &[0])
        });
        let texts: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
        assert!(texts.contains(&"HLAE's FFmpeg wasn't found (the colour grade needs it)"));
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("A custom HLAE preset can't get the colour"))
        );
        assert!(texts.iter().any(|t| t.contains("gone.cube wasn't found")));
        assert!(!items.iter().any(CheckItem::blocks), "{items:?}");
        let items = render_checklist(&CheckInput {
            visuals: graded(Some("C:/luts/look.png")),
            ..input(&paths, &[0])
        });
        assert!(
            items
                .iter()
                .any(|i| i.text.contains("look.png isn't a LUT"))
        );
        // A path left out of the queue doesn't count.
        let items = render_checklist(&CheckInput {
            visuals: graded(None),
            ffmpeg_found: false,
            ..input(&paths, &[])
        });
        assert!(!items.iter().any(|i| i.text.contains("colour grade")));
    }

    #[test]
    fn checklist_all_ready_is_green_and_does_not_block() {
        let paths = [path("Entry", &[100, 200])];
        let items = render_checklist(&input(&paths, &[0]));
        assert!(items.iter().all(|i| i.dot == widgets::Dot::Ok), "{items:?}");
        assert!(!items.iter().any(CheckItem::blocks));
        assert_eq!(
            ok_summary(&items).as_deref(),
            Some("Demo loaded, HLAE and CS2 found, 1 path ready")
        );
    }

    #[test]
    fn checklist_names_a_short_path_and_offers_show_me() {
        let paths = [path("Entry", &[100, 200]), path("Retake push", &[300])];
        let items = render_checklist(&input(&paths, &[0, 1]));
        let short = items
            .iter()
            .find(|i| i.text == "Retake push needs 1 more key")
            .expect("short path line");
        assert!(short.blocks());
        assert_eq!(short.fix, Some(Fix::ShowPath(1)));
        assert_eq!(Fix::ShowPath(1).label(), "Show me");
        assert!(items.iter().any(|i| i.text == "1 path ready"));

        let empty = [path("Empty", &[])];
        let items = render_checklist(&input(&empty, &[0]));
        assert!(items.iter().any(|i| i.text == "Empty needs 2 more keys"));
    }

    #[test]
    fn checklist_offers_the_hlae_update_when_hlae_is_too_old() {
        let paths = [path("Entry", &[100, 200])];
        let mut c = input(&paths, &[0]);
        c.hlae_too_old = Some("HLAE 2.190.0 is too old");
        let items = render_checklist(&c);
        let old = items
            .iter()
            .find(|i| i.text.starts_with("HLAE is too old"))
            .expect("too-old line");
        assert!(old.blocks());
        assert_eq!(old.fix, Some(Fix::UpdateHlae));
        assert_eq!(Fix::UpdateHlae.label(), "Update HLAE");
        assert_eq!(old.tip.as_deref(), Some("HLAE 2.190.0 is too old"));
        assert!(old.text.contains("2.191.0"), "{}", old.text);
        assert!(!items.iter().any(|i| i.text == "HLAE and CS2 found"));
        // Not found wins: the fix is then the paths.
        c.installs_error = Some("HLAE not found");
        let items = render_checklist(&c);
        assert!(!items.iter().any(|i| i.text.starts_with("HLAE is too old")));
    }

    #[test]
    fn checklist_blocks_without_demo_installs_or_paths_and_warns_otherwise() {
        let paths = [path("Entry", &[100, 200])];
        let mut c = input(&paths, &[]);
        c.demo_ready = false;
        c.installs_error = Some("HLAE not found");
        c.in_game_folder = true;
        c.ffmpeg_missing = true;
        c.short_of_space = true;
        c.patch_warning = Some("Demo from an older patch");
        let items = render_checklist(&c);
        let fixes: Vec<_> = items.iter().filter_map(|i| i.fix).collect();
        assert_eq!(
            fixes,
            [
                Fix::OpenDemo,
                Fix::Paths,
                Fix::ChooseFolder,
                Fix::ChooseFolder,
                Fix::SetUpHlae
            ]
        );
        let blocking = items.iter().filter(|i| i.blocks()).count();
        // No demo, no installs, game folder, no path.
        assert_eq!(blocking, 4, "{items:?}");
        assert_eq!(
            items.iter().filter(|i| i.dot == widgets::Dot::Warn).count(),
            3,
            "patch, space, FFmpeg"
        );
        assert_eq!(ok_summary(&items), None);
        assert_eq!(items[2].tip.as_deref(), Some("HLAE not found"));
    }

    #[test]
    fn checklist_takes_a_pov_shot_without_a_path() {
        let shots = [PovShot::new(
            "Clutch",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick(100.0),
            Tick(400.0),
        )];
        let c = CheckInput {
            shots: &shots,
            ..input(&[], &[])
        };
        let items = render_checklist(&c);
        assert!(!items.iter().any(CheckItem::blocks), "{items:?}");
        assert!(items.iter().any(|i| i.text == "1 POV shot ready"));
        assert!(!items.iter().any(|i| i.text.starts_with("Not checked")));
        let mut frag = shots.clone();
        frag[0].visuals = Some(Visuals::own_from_preset(
            &sightline_core::visuals::built_in_presets()[1],
        ));
        let items = render_checklist(&CheckInput {
            shots: &frag,
            ..input(&[], &[])
        });
        assert!(
            !items.iter().any(|i| i.text.starts_with("Not checked")),
            "the Frag clip look was checked in CS2"
        );
        let mut clouds = frag.clone();
        if let Some(v) = clouds[0].visuals.as_mut() {
            v.settings.sky_clouds = false;
        }
        let items = render_checklist(&CheckInput {
            shots: &clouds,
            ..input(&[], &[])
        });
        let line = items
            .iter()
            .find(|i| i.text.starts_with("Not checked"))
            .expect("clouds off is untested");
        assert_eq!(line.dot, widgets::Dot::Warn);
        assert!(line.text.contains("clouds off"), "{}", line.text);
        assert!(
            render_checklist(&input(&[], &[]))
                .iter()
                .any(|i| i.blocks() && i.text.starts_with("Add a camera path")),
            "nothing to render blocks"
        );
    }

    #[test]
    fn scope_words_count_paths_and_shots() {
        assert_eq!(scope_words(3, 0), "3 paths");
        assert_eq!(scope_words(1, 1), "1 path and 1 POV shot");
        assert_eq!(scope_words(0, 2), "2 POV shots");
    }

    #[test]
    fn checklist_warns_when_a_chosen_crosshair_cant_be_drawn() {
        let mut shot = PovShot::new("Clutch", 76561197960265728, Tick(100.0), Tick(400.0));
        let mut v = Visuals::default();
        v.settings.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        shot.visuals = Some(v);
        let shots = [shot];
        let mut c = input(&[], &[]);
        c.shots = &shots;
        // The "Not checked in CS2 yet" line names the drawn crosshair too; leave it out.
        let text = |c: &CheckInput| -> Vec<String> {
            render_checklist(c)
                .into_iter()
                .map(|i| i.text)
                .filter(|t| !t.starts_with("Not checked in CS2 yet"))
                .collect()
        };
        assert!(
            !text(&c).iter().any(|t| t.contains("crosshair")),
            "{:?}",
            text(&c)
        );
        c.ffmpeg_found = false;
        c.custom_preset = true;
        let lines = text(&c);
        assert!(
            lines
                .contains(&"HLAE's FFmpeg wasn't found (the chosen crosshair needs it)".to_owned())
        );
        assert!(lines.iter().any(|t| t.starts_with("A custom HLAE preset")));
        // A style Sightline can't draw yet.
        let mut v = Visuals::default();
        let circle = Crosshair {
            style: Style::StaticCircle.raw(),
            ..Crosshair::default()
        };
        v.settings.crosshair = CrosshairChoice::Drawn(circle);
        let shots = [PovShot {
            visuals: Some(v),
            ..shots[0].clone()
        }];
        c.shots = &shots;
        assert!(
            text(&c).contains(
                &"Sightline doesn't draw the Static circle crosshair style yet".to_owned()
            )
        );
        // Camera paths never draw one, whatever the project's look says.
        let mut project = Visuals::default();
        project.settings.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        let paths = [path("Entry", &[100, 200])];
        let mut c = input(&paths, &[0]);
        c.visuals = &project;
        c.ffmpeg_found = false;
        assert!(!text(&c).iter().any(|t| t.contains("crosshair")));
        // Nor does a POV shot while "Show on" is off for it.
        let shots = [PovShot {
            visuals: None,
            ..shots[0].clone()
        }];
        c.shots = &shots;
        assert!(text(&c).iter().any(|t| t.contains("the chosen crosshair")));
        let mut off = project.clone();
        off.show_on.pov = false;
        c.visuals = &off;
        assert!(!text(&c).iter().any(|t| t.contains("crosshair")));
    }

    #[test]
    fn checklist_holds_machine_lines_and_blocks_while_checking() {
        let paths = [path("Entry", &[100, 200])];
        let mut c = input(&paths, &[0]);
        c.checking = true;
        // Stale values from the last folder must not show.
        c.installs_error = Some("HLAE not found");
        c.in_game_folder = true;
        c.ffmpeg_missing = true;
        c.short_of_space = true;
        let items = render_checklist(&c);
        let busy: Vec<_> = items
            .iter()
            .filter(|i| i.dot == widgets::Dot::Busy)
            .collect();
        assert_eq!(busy.len(), 1, "{items:?}");
        assert!(busy[0].blocks());
        assert!(items.iter().all(|i| i.fix.is_none()), "{items:?}");
        assert!(!items.iter().any(|i| i.text == "HLAE and CS2 found"));
    }

    fn states(steps: &[(String, StepState)]) -> Vec<StepState> {
        steps.iter().map(|s| s.1).collect()
    }

    #[test]
    fn time_left_is_rough_and_rounded_up() {
        assert_eq!(fmt_left(0.0), "about 5 s left");
        assert_eq!(fmt_left(31.0), "about 35 s left");
        assert_eq!(fmt_left(59.5), "about 1 min left");
        assert_eq!(fmt_left(61.0), "about 2 min left");
        assert_eq!(fmt_left(3600.0), "about 1 h 0 min left");
        assert_eq!(fmt_left(3901.0), "about 1 h 6 min left");
    }

    #[test]
    fn progress_steps_follow_the_render() {
        use StepState::{Done, Now, Todo};
        let dir = PathBuf::from("r");
        let steps = progress_steps(&RenderStage::Preparing, false, false);
        assert_eq!(states(&steps), [Now, Todo, Todo, Todo]);
        let mut rec = RenderStage::Recording {
            dir: dir.clone(),
            shots: 2,
            finished: 1,
            frames: FrameProgress::default(),
            left: None,
        };
        let steps = progress_steps(&rec, true, true);
        assert_eq!(states(&steps), [Done, Done, Now, Todo, Todo]);
        assert_eq!(steps[2].0, "Record, shot 2 of 2");
        assert_eq!(render_progress_fraction(&steps, &rec), 2.5 / 5.0);
        // Once the script reports frames, recording fills frame by frame.
        if let RenderStage::Recording { frames, .. } = &mut rec {
            *frames = FrameProgress {
                done: 300,
                total: 400,
            };
        }
        assert_eq!(render_progress_fraction(&steps, &rec), 2.75 / 5.0);

        let making = RenderStage::MakingVideo {
            dir: dir.clone(),
            shots: 2,
            done: 0,
            pngs: true,
        };
        let waiting = progress_steps(&making, true, true);
        assert_eq!(states(&waiting), [Done, Done, Done, Now, Todo]);
        assert_eq!(waiting[4].0, "Make PNGs with FFmpeg, shot 1 of 2");
        let making = RenderStage::MakingVideo {
            dir,
            shots: 2,
            done: 1,
            pngs: false,
        };
        let steps = progress_steps(&making, false, true);
        assert_eq!(states(&steps), [Done, Done, Done, Done, Now]);
        assert_eq!(render_progress_fraction(&steps, &making), 4.5 / 5.0);
    }

    #[test]
    fn card_summaries_say_what_is_inside() {
        let mut r = RenderSettings::default();
        let presets = crate::settings::UserSettings::default().all_visual_presets();
        assert_eq!(r.visuals.project_label(&presets), "Clean");
        assert_eq!(
            RenderSettings::new_project()
                .visuals
                .project_label(&presets),
            "Clean"
        );
        r.visuals.settings.sky = Sky::Off;
        assert_eq!(r.visuals.project_label(&presets), "Custom");
    }

    /// A look's editor without a window, in a column `wide` points across.
    struct LookEditor {
        ctx: egui::Context,
        time: f64,
        wide: f32,
        /// The project's own look, else that of a take of this kind.
        kind: Option<TakeKind>,
        look: Visuals,
    }

    impl LookEditor {
        fn new(kind: Option<TakeKind>, look: Visuals, wide: f32) -> Self {
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            let mut e = Self {
                ctx,
                time: 0.0,
                wide,
                kind,
                look,
            };
            e.click("HUD and kill feed");
            e
        }

        /// One frame: every text shown and where it is.
        fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
            self.time += 0.5;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(self.wide, 2000.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let (kind, look) = (self.kind, &mut self.look);
            let mut out = self.ctx.run_ui(input, |ui| match kind {
                // Under "Its own visuals", as in the inspector.
                Some(kind) => {
                    ui.indent("own", |ui| visual_options(ui, look, "test", kind.into()));
                }
                None => visual_options(ui, look, "test", LookFor::Project),
            });
            // Nothing paints here, and egui panics if these are dropped.
            out.textures_delta.clear();
            fn texts(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::Shape::Text(t) => {
                        out.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                    _ => {}
                }
            }
            let mut found = Vec::new();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
            found
        }

        /// Where the text starting with `words` is, once all has opened.
        fn find(&mut self, words: &str) -> Option<Rect> {
            for _ in 0..3 {
                self.frame(vec![]);
            }
            let all = self.frame(vec![]);
            all.iter().find(|t| t.0.starts_with(words)).map(|t| t.1)
        }

        #[track_caller]
        fn click(&mut self, words: &str) {
            let place = self.find(words);
            let pos = place.unwrap_or_else(|| panic!("no {words:?}")).center();
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![press(true)]);
            self.frame(vec![press(false)]);
        }
    }

    /// The project's look and a take's own look of each kind.
    const LOOKS: [Option<TakeKind>; 4] = [
        None,
        Some(TakeKind::Pov),
        Some(TakeKind::Follow),
        Some(TakeKind::Path),
    ];

    #[test]
    fn hide_assists_shows_with_the_other_kill_feed_options() {
        // The Edit inspector at its narrowest (280), less its margins.
        const NARROW: f32 = 264.0;
        for kind in LOOKS {
            for hud in HudMode::ALL {
                let mut look = Visuals::default();
                look.settings.hud = hud;
                let mut e = LookEditor::new(kind, look, NARROW);
                let place = e.find("Hide assists");
                assert_eq!(place.is_some(), hud.shows_kill_feed(), "{hud:?}");
                // The option every kind of shot already had.
                let other = e.find("Keep kills on screen for");
                assert_eq!(place.is_some(), other.is_some(), "{hud:?}");
                if let Some(place) = place {
                    assert!(place.right() <= NARROW, "past the edge: {place:?}");
                    // On one line.
                    assert!(place.height() < 20.0, "{place:?}");
                }
            }
        }
    }

    #[test]
    fn a_click_on_hide_assists_is_one_change() {
        for kind in LOOKS {
            let mut look = Visuals::default();
            look.settings.hud = HudMode::KillFeed;
            let before = look.clone();
            let mut e = LookEditor::new(kind, look, 300.0);
            // Opening and drawing the card changes nothing.
            assert_eq!(e.look, before);
            e.click("Hide assists");
            let mut want = before.clone();
            want.settings.kill_feed.hide_assists = true;
            assert_eq!(e.look, want, "this setting and no other");

            // One undo step on a path or shot. The project's own look is
            // outside undo, whatever the option.
            if let Some(kind) = kind {
                let mut doc = Document::default();
                doc.paths.push(CameraPath::new("Path"));
                doc.shots
                    .push(PovShot::new("POV 1", 1, Tick::new(0.0), Tick::new(64.0)));
                if kind == TakeKind::Follow {
                    doc.shots[0].follow = Some(FollowCamera::default());
                }
                let set = |doc: &mut Document, look: &Visuals| {
                    *match kind {
                        TakeKind::Path => &mut doc.paths[0].visuals,
                        TakeKind::Pov | TakeKind::Follow => &mut doc.shots[0].visuals,
                    } = Some(look.clone());
                };
                set(&mut doc, &before);
                let old = doc.clone();
                let mut history = crate::project::History::default();
                history.reset(&doc);
                set(&mut doc, &e.look);
                assert!(history.commit(&doc));
                assert!(!history.commit(&doc));
                assert!(history.undo(&mut doc));
                assert_eq!(doc, old);
                assert!(!history.undo(&mut doc));
            }

            // A second click turns it off again.
            e.click("Hide assists");
            assert_eq!(e.look, before);
        }
    }

    #[test]
    fn look_groups_sum_themselves_up() {
        let mut s = VisualSettings::default();
        assert_eq!(hud_summary(&s), "Hidden");
        assert_eq!(player_view_summary(&s), "Gun shown · own crosshair");
        assert_eq!(world_summary(&s), "Default");
        assert_eq!(hidden_summary(&s), "All 6 hidden");
        s.hud = HudMode::KillFeed;
        s.radar = Radar::Hidden;
        assert_eq!(hud_summary(&s), "Kill feed only · no radar");
        s.viewmodel.custom = true;
        assert_eq!(player_view_summary(&s), "Gun moved · own crosshair");
        s.viewmodel.shown = false;
        s.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        assert_eq!(player_view_summary(&s), "Gun hidden · chosen crosshair");
        s.crosshair = CrosshairChoice::None;
        assert_eq!(player_view_summary(&s), "Gun hidden · no crosshair");
        s.sky = Sky::Swap("materials/skybox/sky_de_dust2.vmat_c".into());
        assert_eq!(world_summary(&s), "Sky: sky_de_dust2");
        s.exposure = Exposure::Fixed(2.0);
        assert_eq!(world_summary(&s), "Sky: sky_de_dust2 · fixed exposure");
        s.exposure = Exposure::Auto;
        s.sky = Sky::Off;
        s.sky_clouds = false;
        assert_eq!(
            world_summary(&s),
            "No sky",
            "clouds don't count without a sky"
        );
        s.no_fog = true;
        assert_eq!(world_summary(&s), "No sky · no fog");
        s.no_flash = true;
        assert_eq!(world_summary(&s), "3 changes");
        s.hide_xray = false;
        s.hide_build_info = false;
        s.replace_names = true;
        assert_eq!(hidden_summary(&s), "4 of 6 hidden · names replaced");
        s.hide_overhead = false;
        s.hide_target_id = false;
        s.hide_demo_panels = false;
        s.hide_telemetry = false;
        s.replace_names = false;
        assert_eq!(hidden_summary(&s), "Nothing hidden");
    }

    #[test]
    fn past_renders_say_how_long_ago() {
        use std::time::Duration;
        assert_eq!(ago(Duration::from_secs(5)), "just now");
        assert_eq!(ago(Duration::from_secs(4 * 60 + 10)), "4 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }

    #[test]
    fn path_rows_show_key_count_and_length() {
        assert_eq!(path_detail(0, 0.0), "0 keys · 0.0 s");
        assert_eq!(path_detail(1, 0.0), "1 key · 0.0 s");
        assert_eq!(path_detail(6, 4.25), "6 keys · 4.2 s");
    }

    fn round(num: i32, start: i32, end: i32, next: Option<i32>, winner: Team) -> RoundSpan {
        RoundSpan {
            num,
            start_tick: Some(start),
            freeze_end_tick: Some(start + 100),
            end_tick: end,
            official_end_tick: next,
            winner,
        }
    }

    #[test]
    fn score_counts_rounds_decided_before_the_tick() {
        let rounds = [
            round(1, 0, 1000, Some(1200), Team::T),
            round(2, 1200, 2000, Some(2200), Team::Ct),
            round(3, 2200, 3000, None, Team::T),
        ];
        assert_eq!(score_at(&rounds, 500.0), (0, 0));
        assert_eq!(score_at(&rounds, 1000.0), (1, 0));
        assert_eq!(score_at(&rounds, 2500.0), (1, 1));
        assert_eq!(score_at(&rounds, 9000.0), (2, 1));
    }

    #[test]
    fn round_kills_run_from_freeze_time_to_the_next_round() {
        let kill = |tick| sightline_demo::KillEvent {
            tick,
            attacker: None,
            victim: None,
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: false,
        };
        let kills = [kill(50), kill(1100), kill(1200), kill(5000)];
        let r1 = round(1, 0, 1000, Some(1200), Team::T);
        let r2 = round(2, 1200, 2000, None, Team::Ct);
        let ids = |r| kills_in(&kills, r).map(|(i, _)| i).collect::<Vec<_>>();
        // A kill after the round is decided still belongs to it.
        assert_eq!(ids(&r1), [0, 1]);
        // The last round runs to the end of the demo.
        assert_eq!(ids(&r2), [2, 3]);
    }

    #[test]
    fn the_queue_is_what_is_ticked() {
        let mut doc = Document::default();
        doc.paths.push(CameraPath::new("A"));
        doc.paths.push(CameraPath::new("B"));
        doc.shots
            .push(PovShot::new("POV 1", 1, Tick::new(0.0), Tick::new(64.0)));
        doc.shots
            .push(PovShot::new("POV 2", 1, Tick::new(0.0), Tick::new(128.0)));
        doc.paths[0].left_out = true;
        doc.shots[1].left_out = true;
        let (paths, shots) = queued(&doc);
        assert_eq!(paths, [1]);
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].name, "POV 1");
        // Keyless paths count as 0 s; the shot is 64 ticks at 64 Hz.
        let secs = queue_seconds(TickRate::CS2_DEMO, &[doc.paths[1].clone()], &shots);
        assert!((secs - 1.0).abs() < 1e-9);
    }

    #[test]
    fn breadcrumb_names_the_path_and_key_or_the_shot() {
        let mut doc = Document::default();
        assert_eq!(breadcrumb(&doc, &Selection::default()), None);
        doc.paths.push(CameraPath::new("Opening pick"));
        assert_eq!(
            breadcrumb(&doc, &Selection::path_key(0, None)).as_deref(),
            Some("Opening pick")
        );
        // A key past the end (a stale selection) shows the path alone.
        assert_eq!(
            breadcrumb(&doc, &Selection::path_key(0, Some(2))).as_deref(),
            Some("Opening pick")
        );
        doc.shots
            .push(PovShot::new("POV 1", 1, Tick::new(0.0), Tick::new(64.0)));
        let mut sel = Selection::default();
        sel.select_shot(0);
        assert_eq!(breadcrumb(&doc, &sel).as_deref(), Some("POV shots › POV 1"));
        doc.shots[0].follow = Some(FollowCamera::default());
        assert_eq!(
            breadcrumb(&doc, &sel).as_deref(),
            Some("Follow shots › POV 1")
        );
    }

    #[test]
    fn breadcrumb_counts_several_selected_keys() {
        let mut doc = Document::default();
        let mut path = CameraPath::new("Opening pick");
        for t in [0.0, 10.0, 20.0] {
            path.insert(CameraKey::from_euler(
                Tick::new(t),
                [0.0; 3],
                sightline_core::QEulerAngles::default(),
                90.0,
            ));
        }
        doc.paths.push(path);
        let mut sel = Selection::path_key(0, Some(1));
        assert_eq!(
            breadcrumb(&doc, &sel).as_deref(),
            Some("Opening pick › Key 2 of 3")
        );
        sel.select_all(&doc);
        assert_eq!(
            breadcrumb(&doc, &sel).as_deref(),
            Some("Opening pick › 3 keys")
        );
    }
}
