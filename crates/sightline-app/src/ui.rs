//! egui panels, top to bottom: the menu bar and status bar (`menu`), the
//! toolbar (play controls, readout, Free/Path switch, export and render),
//! the timeline, the outliner (left) and the tabbed properties panel
//! (right). The viewport is whatever space is left in the middle. Files are
//! opened and saved through `files::AppCommand` (menus, shortcuts, the start
//! screen and drag-and-drop), never by typed paths.

use std::path::PathBuf;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::{Color32, LayerId, Rect, Sense, Stroke, UiBuilder, vec2};
use sightline_core::interp::{DoubleInterp, QuatInterp};
use sightline_core::{CameraKey, CameraPath, Tick, TickRate};
use sightline_demo::{LoadSource, PlayerPose, RoundSpan, Team, Timeline};
use sightline_hlae::cmdline::{MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH};
use sightline_hlae::output::{FramesVideo, RenderFormat, batch_frames, estimate_bytes};
use sightline_hlae::render::{
    BatchReport, Commands, HudMode, RenderSettings, RenderState, ShotResult,
};

use crate::bindings::{Action, Bindings};
use crate::camera::{FlyCam, MAX_SPEED, MIN_SPEED, PathView, ViewportRect};
use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::{self, Invoke, Notice, PathPreview, ProjectState, Selection, Smoothing};
use crate::files::{AppCommand, PickFor};
use crate::key_gizmo::{GizmoMode, KeyGizmo};
use crate::map_import::{MEMORY_CAP, MapImport, gib};
use crate::map_textures::{MapTextures, TextureState};
use crate::menu::{Chip, MenuCtx, SettingsPage, Shell, Windows};
use crate::overlay::DebugOverlay;
use crate::playback::{Playback, SPEEDS};
use crate::player_models::{ModelsState, PlayerModels};
use crate::project::{Document, History};
use crate::record::{
    ExportCampath, GuardStage, Recorder, RenderAsk, RenderEnv, RenderStage, StartRender,
    guard_line, report_lines, shot_verdict,
};
use crate::scene::{MapStatus, SceneView};
use crate::settings::UserSettingsFile;
use crate::start_screen::DemoScan;
use crate::theme;
use crate::widgets;

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UiState>()
            .add_systems(EguiPrimaryContextPass, ui);
    }
}

#[derive(Resource, Default)]
struct UiState {
    themed: bool,
    poses: Vec<PlayerPose>,
    timeline: crate::timeline::TimelineView,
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
}

impl Recording<'_> {
    /// Start a render (`all`: every path), first showing the recording
    /// options unless the user turned that off.
    pub fn request(&mut self, all: bool) {
        if self.user.settings.ask_before_render {
            self.ask.0 = Some(all);
        } else {
            self.start.write(StartRender { all });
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
    /// Render the active path.
    pub one: bool,
    /// Render all paths (more than one, all renderable).
    pub all: bool,
    /// Why rendering is off, if it is.
    pub why: Option<String>,
}

pub fn render_gates(rate: TickRate, demo_ready: bool, ed: &Editor, rec: &Recording) -> RenderGates {
    let busy = rec.rec.busy();
    let valid = ed.doc.render.validate();
    let path = ed.sel.active(&ed.doc);
    let can_eval = path.is_some_and(|p| p.evaluator(rate).is_some());
    let n = ed.doc.paths.len();
    let all_eval = n > 0 && ed.doc.paths.iter().all(|p| p.evaluator(rate).is_some());
    let can_start = demo_ready && !busy && valid.is_ok();
    let why = if !demo_ready {
        Some("Open a demo to render.".to_owned())
    } else if busy {
        Some("A render is running.".to_owned())
    } else if let Err(e) = &valid {
        Some(format!("{e:#}"))
    } else if !can_eval {
        Some("The active path needs at least two keys to render.".to_owned())
    } else if n > 1 && !all_eval {
        Some("Render all needs at least two keys on every path.".to_owned())
    } else {
        None
    };
    RenderGates {
        export: path.is_some(),
        one: can_start && can_eval,
        all: can_start && n > 1 && all_eval,
        why,
    }
}

/// `m:ss.ss` for a duration in seconds (negative shows a minus sign).
pub fn fmt_time(seconds: f64) -> String {
    let sign = if seconds < 0.0 { "-" } else { "" };
    let s = seconds.abs();
    let m = (s / 60.0).floor();
    format!("{sign}{m}:{:05.2}", s - m * 60.0)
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
    if let Some(tl) = tl {
        tl.players_at(playback.tick, &mut state.poses);
    } else {
        state.poses.clear();
    }
    let ed = &mut ed;
    crate::menu::take_notice(&mut ed.project, &mut shell.toasts);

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
        )
    });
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
            crate::menu::status_bar(
                ui,
                tl,
                &playback,
                &import,
                &rec.rec.stage(),
                shell.memory.bytes(),
            );
        });
    });
    if shell.windows.timeline {
        egui::Panel::bottom("timeline")
            .resizable(false)
            .show(&mut root, |ui| {
                crate::timeline::timeline_panel(
                    ui,
                    tl,
                    &mut playback,
                    &bindings,
                    &mut shell.invoke,
                    ed,
                    &cam,
                    &mut state.timeline,
                )
            });
    }
    if shell.windows.outliner {
        egui::Panel::left("outliner")
            .resizable(true)
            .default_size(240.0)
            .min_size(220.0)
            .show(&mut root, |ui| {
                outliner(
                    ui,
                    tl,
                    &state.poses,
                    &mut playback,
                    &mut cam,
                    &bindings,
                    &mut scene_view,
                    ed,
                )
            });
    }
    if shell.windows.properties {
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

    let rest = root.available_rect_before_wrap();
    if let Some(tl) = tl {
        viewport_toolbar(
            &ctx,
            rest,
            tl,
            &playback,
            &mut cam,
            &bindings,
            &mut gizmo,
            &mut shell.windows,
            &mut shell.invoke,
            ed,
        );
        crate::key_preview::panel(
            &ctx,
            rest,
            tl.tick_rate(),
            &mut playback,
            &ed.doc,
            &ed.sel,
            &ed.view,
            &mut ed.key_preview,
        );
    }
    if tl.is_none() && !status.is_loading() && shell.hover.0.is_none() {
        crate::menu::empty_state(
            &ctx,
            rest,
            &bindings,
            &rec.user.settings.recent,
            !shell.dialogs.busy(),
            &mut shell.commands,
        );
    }
    crate::menu::drop_hint(&ctx, &shell.hover, ctx.viewport_rect());
    crate::menu::show_toasts(&ctx, &mut shell.toasts, rest);
    crate::menu::unsaved_prompt(&ctx, &mut shell, &ed.project);
    render_prompt(&ctx, ed, &mut rec);
    crate::menu::help_windows(&ctx, &mut shell.windows, &bindings);

    // egui works in points; the viewport is in logical pixels.
    let zoom = ctx.zoom_factor();
    *viewport = ViewportRect {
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
        ui.ctx().request_repaint();
    }
}

/// File and edit actions with their shortcuts in the tooltips, then
/// Export campath and Render… (pulsing while a render runs) on the right.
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
            if ui
                .add_enabled(free, button(text))
                .on_hover_text(tip(what, action))
                .clicked()
            {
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
        if ui
            .add_enabled(tl.is_some(), button("Add key"))
            .on_hover_text(tip(
                "Add a keyframe at the playhead from the current view",
                Action::AddKeyframe,
            ))
            .on_disabled_hover_text("Open a demo first")
            .clicked()
        {
            invoke.write(Invoke(Action::AddKeyframe));
        }
        let has_key = ed
            .sel
            .key
            .is_some_and(|k| ed.sel.active(&ed.doc).is_some_and(|p| k < p.keys().len()));
        if ui
            .add_enabled(has_key, button("Delete key"))
            .on_hover_text(tip("Delete the selected keyframe", Action::DeleteKeyframe))
            .on_disabled_hover_text("Select a keyframe first")
            .clicked()
        {
            invoke.write(Invoke(Action::DeleteKeyframe));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
            let g = render_gates(rate, tl.is_some(), ed, rec);
            let busy = rec.rec.busy();
            let r = theme::primary_button(ui, if busy { "Rendering…" } else { "Render…" })
                .on_hover_text(if busy {
                    "A render is running: open the drawer to follow it"
                } else {
                    "Render settings, then Render in CS2"
                });
            if busy {
                pulse(ui, r.rect);
            }
            if r.clicked() {
                windows.open_render();
            }
            if ui
                .add_enabled(g.export, button("Export campath"))
                .on_hover_text("Write the active path as an HLAE campath file")
                .on_disabled_hover_text("Add a camera path first")
                .clicked()
            {
                rec.export.write(ExportCampath);
            }
        });
    });
    ui.add_space(3.0);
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
            let back = crate::playback::round_jump(&tl.rounds, playback.tick, false, (lo, hi));
            let next = crate::playback::round_jump(&tl.rounds, playback.tick, true, (lo, hi));
            if widgets::icon_button(
                ui,
                Icon::SkipBack,
                back.is_some(),
                &tip("Previous round (end of freeze time)", Action::PrevRound),
            )
            .clicked()
                && let Some(t) = back
            {
                playback.tick = t;
            }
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
            if widgets::icon_button(
                ui,
                Icon::SkipForward,
                next.is_some(),
                &tip("Next round (end of freeze time)", Action::NextRound),
            )
            .clicked()
                && let Some(t) = next
            {
                playback.tick = t;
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
            if ui
                .add(egui::Button::new("Add key").min_size(vec2(0.0, theme::BUTTON_HEIGHT)))
                .on_hover_text(tip("Add a keyframe at the playhead", Action::AddKeyframe))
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
                ed.sel.key = Some(i);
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
/// key, gizmo mode, Frame players, Controls) and the hint under it.
#[allow(clippy::too_many_arguments)]
fn viewport_toolbar(
    ctx: &egui::Context,
    rest: Rect,
    tl: &Timeline,
    playback: &Playback,
    cam: &mut FlyCam,
    bindings: &Bindings,
    gizmo: &mut KeyGizmo,
    windows: &mut Windows,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
) {
    let chord = |a: Action| bindings.chords_label(a);
    let toggle = chord(Action::ToggleCamera);
    let add_key = chord(Action::AddKeyframe);
    let free_tip = with_chord("Fly freely", &toggle);
    let path_tip = with_chord("Look through the active path", &toggle);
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
                        widgets::segmented(
                            ui,
                            &mut ed.view.wanted,
                            &[(false, "Free", &free_tip), (true, "Path", &path_tip)],
                        );
                        ui.separator();
                        if theme::primary_button(ui, "Add key")
                            .on_hover_text(with_chord(
                                "Add a keyframe at the playhead from this view",
                                &add_key,
                            ))
                            .clicked()
                        {
                            invoke.write(Invoke(Action::AddKeyframe));
                        }
                        ui.separator();
                        widgets::segmented(
                            ui,
                            &mut gizmo.mode,
                            &[
                                (
                                    GizmoMode::Move,
                                    "Move",
                                    "Gizmo arrows only: move the key along X, Y, Z",
                                ),
                                (
                                    GizmoMode::Turn,
                                    "Turn",
                                    "Gizmo rings only: yaw, pitch, roll. Ctrl snaps to 5°",
                                ),
                                (GizmoMode::Both, "Both", "Arrows and rings"),
                            ],
                        );
                        ui.separator();
                        if theme::big_button(ui, "Frame players")
                            .on_hover_text("Put the free camera above the living players")
                            .clicked()
                        {
                            crate::camera::frame_players(tl, playback.tick, cam);
                            ed.view.wanted = false;
                            ed.view.next = crate::camera::CameraMove::Glide;
                        }
                        if theme::big_button(ui, "? Controls")
                            .on_hover_text("Mouse and keyboard controls")
                            .clicked()
                        {
                            windows.controls = true;
                        }
                    });
                });
            let (text, colour) = match preview_text(&ed.preview, &add_key) {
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
                    "Drag an arrow to move the key, a ring to turn it. Ctrl snaps turns to 5°.                      Ctrl+click a curve to add a key."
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
                .fill(theme::tint(theme::S0, 200))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 3))
                .show(ui, |ui| {
                    ui.colored_label(colour, text);
                });
        });
}

#[allow(clippy::too_many_arguments)]
fn outliner(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    poses: &[PlayerPose],
    playback: &mut Playback,
    cam: &mut FlyCam,
    bindings: &Bindings,
    scene_view: &mut SceneView,
    ed: &mut Editor,
) {
    ui.heading("Outliner");
    egui::ScrollArea::vertical().show(ui, |ui| {
        camera_paths(ui, tl, playback, bindings, ed);
        ui.separator();
        let Some(tl) = tl else {
            ui.weak("No demo.");
            return;
        };
        egui::CollapsingHeader::new("Players")
            .default_open(true)
            .show(ui, |ui| {
                for (team, label) in [(Team::T, "T"), (Team::Ct, "CT"), (Team::None, "Other")] {
                    let members: Vec<&PlayerPose> =
                        poses.iter().filter(|p| p.team == team).collect();
                    if members.is_empty() {
                        continue;
                    }
                    ui.label(
                        egui::RichText::new(label)
                            .strong()
                            .color(theme::team_egui(team)),
                    );
                    for p in members {
                        let name = tl
                            .players
                            .get(usize::from(p.player))
                            .map_or("?", |pl| pl.name.as_str());
                        ui.horizontal(|ui| {
                            alive_dot(ui, theme::team_egui(team), p.alive);
                            let text = if p.alive {
                                egui::RichText::new(name)
                            } else {
                                egui::RichText::new(name).weak()
                            };
                            if ui
                                .add(egui::Button::new(text).frame(false))
                                .on_hover_text("Fly the free camera to this player")
                                .clicked()
                            {
                                crate::camera::frame_point(p.pos, cam);
                                ed.view.wanted = false;
                                ed.view.next = crate::camera::CameraMove::Glide;
                            }
                        });
                    }
                    ui.add_space(4.0);
                }
            });
        let grenades = tl.grenades_at(playback.tick).count();
        let effects = tl.effects_at(playback.tick).count();
        ui.separator();
        ui.label(format!("Grenades in flight: {grenades}"));
        ui.label(format!("Smokes / fires: {effects}"));
        ui.checkbox(&mut scene_view.round_grenades, "Show this round's grenades")
            .on_hover_text(
                "Every grenade thrown in the playhead's round: its whole flight and a ring \
                 where it ended. Throws still to come are fainter.",
            );
        ui.separator();
        egui::CollapsingHeader::new(format!("Rounds ({})", tl.rounds.len()))
            .default_open(false)
            .show(ui, |ui| {
                for r in &tl.rounds {
                    let target = crate::playback::round_live_start(r);
                    let winner = match r.winner {
                        Team::T => "T",
                        Team::Ct => "CT",
                        Team::None => "–",
                    };
                    if ui
                        .button(format!("Round {:>2}  ({winner})", r.num))
                        .on_hover_text("Jump to the end of freeze time")
                        .clicked()
                    {
                        playback.playing = false;
                        playback.tick = target;
                    }
                }
            });
    });
}

/// Camera paths, and the keyframes of the active one.
fn camera_paths(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    bindings: &Bindings,
    ed: &mut Editor,
) {
    let rate = tl.map_or_else(TickRate::default, Timeline::tick_rate);
    egui::CollapsingHeader::new(format!("Camera paths ({})", ed.doc.paths.len()))
        .default_open(true)
        .show(ui, |ui| {
            if ed.doc.paths.is_empty() {
                ui.weak(format!(
                    "None yet. Press {} to add a keyframe at the camera.",
                    bindings.chords_label(Action::AddKeyframe)
                ));
            }
            let mut pick = None;
            for (i, p) in ed.doc.paths.iter().enumerate() {
                let active = i == ed.sel.path;
                let label = format!("{}  ({} keys)", p.name, p.keys().len());
                if ui.selectable_label(active, label).clicked() && !active {
                    pick = Some(i);
                }
            }
            if let Some(i) = pick {
                *ed.sel = Selection { path: i, key: None };
            }
            if ui.button("New path").clicked() {
                editor::new_path(&mut ed.doc, &mut ed.sel);
            }

            let Some(path) = ed.sel.active(&ed.doc) else {
                return;
            };
            ui.add_space(4.0);
            ui.label(egui::RichText::new(format!("Keyframes of {}", path.name)).strong());
            if path.keys().is_empty() {
                ui.weak("No keyframes.");
            }
            let first = path.keys().first().map(|k| k.tick);
            let mut clicked = None;
            for (i, k) in path.keys().iter().enumerate() {
                let rel = first.map_or(0.0, |f| rate.seconds(k.tick - f.0));
                let text = format!("{:>2}  {:>6}  +{}", i + 1, k.tick.round(), fmt_time(rel));
                let selected = ed.sel.key == Some(i);
                if ui
                    .add(
                        egui::Button::selectable(selected, egui::RichText::new(text).monospace())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    )
                    .on_hover_text(format!("Key {} at tick {}", i + 1, k.tick.round()))
                    .clicked()
                {
                    clicked = Some((i, k.tick));
                }
            }
            if let Some((i, t)) = clicked {
                ed.sel.key = Some(i);
                playback.playing = false;
                playback.tick = t;
            }
        });
}

/// Filled dot for a living player, ring for a dead one. Painted rather than
/// drawn as a glyph: egui's bundled fonts have no U+25CF.
fn alive_dot(ui: &mut egui::Ui, color: egui::Color32, alive: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    let r = 4.0;
    if alive {
        ui.painter().circle_filled(rect.center(), r, color);
    } else {
        ui.painter()
            .circle_stroke(rect.center(), r - 0.5, egui::Stroke::new(1.0, color));
    }
}

/// `text`, with its shortcut in brackets if it has one.
pub(crate) fn with_chord(text: &str, chord: &str) -> String {
    if chord.is_empty() {
        text.to_owned()
    } else {
        format!("{text} ({chord})")
    }
}

/// The right column: the Render drawer, or the inspector cards (Key, Path,
/// Output, Free camera).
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
    // 0 = cards, 1 = drawer. The drawer slides in from the right; closing it,
    // the cards slide back in from the left. Visual only: input lands where
    // things end up.
    let open = ui.ctx().animate_bool_with_time(
        egui::Id::new("render-drawer-slide"),
        windows.render_drawer,
        theme::ANIMATION_TIME * theme::motion_scale(ui.ctx()),
    );
    let (dx, opacity) = drawer_slide(open, windows.render_drawer, ui.available_width());
    if opacity < 1.0 {
        ui.set_opacity(opacity);
    }
    let shift = egui::emath::TSTransform::from_translation(vec2(dx, 0.0));
    if windows.render_drawer {
        let patch_warning = status.patch_warning();
        ui.with_visual_transform(shift, |ui| {
            render_drawer(
                ui,
                rate,
                tl.is_some(),
                patch_warning.as_deref(),
                cfg,
                playback,
                windows,
                commands,
                ed,
                rec,
            );
        });
        return;
    }
    ui.with_visual_transform(shift, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            key_card(ui, rate, tl.is_some(), cam, playback, bindings, invoke, ed);
            path_card(ui, rate, bindings, invoke, ed);
            output_card(ui, rate, tl.is_some(), windows, ed, rec);
            widgets::card(ui, "free-camera", "Free camera", None, false, false, |ui| {
                free_camera(ui, cam)
            });
        });
    });
}

/// Where the right column is drawn while it swaps between the cards and the
/// Render drawer: its sideways offset (points) and opacity. `open` is the
/// eased amount the drawer is open (0 to 1); `drawer` whether it is the
/// drawer being drawn. The drawer comes in from the right edge, the cards
/// from a little to the left.
pub fn drawer_slide(open: f32, drawer: bool, width: f32) -> (f32, f32) {
    let shown = if drawer { open } else { 1.0 - open };
    let e = egui::emath::easing::cubic_out(shown.clamp(0.0, 1.0));
    let dx = if drawer {
        (1.0 - e) * width
    } else {
        -(1.0 - e) * 24.0
    };
    (dx, e.max(0.05))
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

/// The active path: name, smoothing, hold and what it still needs.
fn path_card(
    ui: &mut egui::Ui,
    rate: TickRate,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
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
    });
}

/// What a render of the active path will make, and the way into the
/// Render drawer.
fn output_card(
    ui: &mut egui::Ui,
    rate: TickRate,
    demo_ready: bool,
    windows: &mut Windows,
    ed: &mut Editor,
    rec: &mut Recording,
) {
    let g = render_gates(rate, demo_ready, ed, rec);
    widgets::card(ui, "output", "Output", None, false, true, |ui| {
        let r = &ed.doc.render;
        ui.label(format!(
            "{} · {}×{} · {} fps",
            RenderFormat::of(r).label(),
            r.width,
            r.height,
            r.fps
        ));
        if let Some(p) = ed.sel.active(&ed.doc)
            && let Some((lo, hi)) = p.tick_range()
        {
            ui.weak(format!("{}: {:.2} s", p.name, rate.seconds(hi - lo.0)));
        }
        ui.add_space(4.0);
        if widgets::wide_primary(ui, "Render…")
            .on_hover_text("Render settings, then Render in CS2")
            .clicked()
        {
            windows.open_render();
        }
        if let Some(why) = &g.why {
            ui.weak(why);
        }
        if widgets::wide(ui, g.export, "Export campath")
            .on_hover_text("Write the active path as an HLAE campath file")
            .on_disabled_hover_text("Add a camera path first")
            .clicked()
        {
            rec.export.write(ExportCampath);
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

/// The Map chip's popover.
fn map_info(
    ui: &mut egui::Ui,
    map: &MapStatus,
    cfg: &AppConfig,
    import: &mut MapImport,
    windows: &mut Windows,
    scene_view: &mut SceneView,
    textures: &MapTextures,
) {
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
            import_row(ui, import, cfg, map_name);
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
        }
        MapStatus::Failed { path, error } => {
            ui.colored_label(ERROR, format!("{} failed: {error}", path.display()));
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
        let (text, dot) = map_chip(map, tl);
        widgets::chip_popover(ui, "map", &text, dot, open == Some(Chip::Map), |ui| {
            map_info(ui, map, cfg, import, windows, scene_view, textures)
        });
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
fn map_chip(map: &MapStatus, tl: Option<&Timeline>) -> (String, widgets::Dot) {
    use widgets::Dot;
    let name = tl.map_or("Map", |t| t.info.map_name.as_str());
    match map {
        MapStatus::NoDemo => ("Map".to_owned(), Dot::Off),
        MapStatus::Loading { .. } => (format!("{name} · loading"), Dot::Busy),
        MapStatus::Loaded { .. } => (name.to_owned(), Dot::Ok),
        MapStatus::NotFound { .. } | MapStatus::NotConfigured => {
            (format!("{name} · grid"), Dot::Warn)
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

fn free_camera(ui: &mut egui::Ui, cam: &mut FlyCam) {
    ui.monospace(format!(
        "pos   {:>6.0} {:>6.0} {:>6.0}",
        cam.pos[0], cam.pos[1], cam.pos[2]
    ));
    ui.monospace(format!("pitch {:>6.1}  yaw {:>6.1}", cam.pitch, cam.yaw));
    ui.horizontal(|ui| {
        ui.label("FOV");
        ui.add(egui::DragValue::new(&mut cam.fov).range(10.0..=150.0));
    });
    ui.horizontal(|ui| {
        ui.label("Speed");
        ui.add(
            egui::DragValue::new(&mut cam.speed)
                .range(MIN_SPEED..=MAX_SPEED)
                .suffix(" u/s"),
        );
    });
    ui.weak("Source units. FOV mapping is provisional (research §9.3).");
}

/// A fix the Render drawer's checklist offers for one of its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// Open a demo.
    OpenDemo,
    /// The HLAE window (installs, FFmpeg).
    SetUpHlae,
    /// Settings > Paths.
    Paths,
    /// Browse for another render folder.
    ChooseFolder,
    /// Select this path and put the playhead on its first key; the drawer
    /// stays open.
    ShowPath(usize),
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Self::ShowPath(_) => "Show me",
            Self::OpenDemo => "Open demo",
            Self::ChooseFolder => "Choose",
            Self::SetUpHlae | Self::Paths => "Fix",
        }
    }
}

/// One line of the Render drawer's checklist.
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

/// What the Render drawer's checklist is built from (all plain values, so
/// it can be tested without the ECS).
pub struct CheckInput<'a> {
    pub rate: TickRate,
    pub demo_ready: bool,
    pub patch_warning: Option<&'a str>,
    /// The machine check (`RenderEnv`) for this folder isn't back yet, so
    /// the installs, game-folder, space and FFmpeg lines aren't known.
    pub checking: bool,
    /// Why HLAE, Steam or CS2 weren't found.
    pub installs_error: Option<&'a str>,
    pub in_game_folder: bool,
    /// The render settings don't validate.
    pub settings_error: Option<String>,
    /// This format needs HLAE's FFmpeg and it wasn't found.
    pub ffmpeg_missing: bool,
    /// The frames estimate is more than the free space.
    pub short_of_space: bool,
    pub paths: &'a [CameraPath],
    /// Indices into `paths` that would be rendered.
    pub scope: &'a [usize],
}

/// The Render drawer's checklist: what is ready (green) and what isn't
/// (orange warns, red blocks the render), each problem with its fix.
pub fn render_checklist(c: &CheckInput) -> Vec<CheckItem> {
    use widgets::Dot;
    let mut items = Vec::new();
    items.push(if c.demo_ready {
        CheckItem::ok("Demo loaded")
    } else {
        CheckItem::problem(Dot::Error, "Open a demo to render", Some(Fix::OpenDemo))
    });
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
    items.extend(match c.installs_error {
        _ if c.checking => None,
        None => Some(CheckItem::ok("HLAE and CS2 found")),
        Some(e) => Some(CheckItem {
            tip: Some(e.to_owned()),
            ..CheckItem::problem(
                Dot::Error,
                "HLAE, Steam or CS2 wasn't found",
                Some(Fix::Paths),
            )
        }),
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
    if c.ffmpeg_missing && !c.checking {
        items.push(CheckItem {
            tip: Some(
                "HLAE\\ffmpeg\\ffmpeg.ini or ffmpeg\\bin\\ffmpeg.exe. Install the HLAE FFMPEG \
                 package; Sightline never downloads it."
                    .to_owned(),
            ),
            ..CheckItem::problem(
                Dot::Warn,
                "HLAE's FFmpeg wasn't found (this format needs it)",
                Some(Fix::SetUpHlae),
            )
        });
    }
    if c.scope.is_empty() {
        items.push(CheckItem::problem(
            Dot::Error,
            "Add a camera path: put a key at the playhead",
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
    items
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
        "Wait for CS2 to close, put back its settings".to_owned(),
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
/// share, recording and FFmpeg filled shot by shot.
pub fn render_progress_fraction(steps: &[(String, StepState)], stage: &RenderStage) -> f32 {
    if steps.is_empty() {
        return 0.0;
    }
    let done = steps.iter().filter(|s| s.1 == StepState::Done).count();
    let within = match stage {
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
) -> Option<(u64, usize)> {
    if !RenderFormat::of(s).is_sequence() || paths.is_empty() {
        return None;
    }
    let n = batch_frames(paths, rate, s.fps);
    (n > 0).then_some(())?;
    estimate_bytes(s, n).map(|b| (b, n))
}

/// The Render drawer: header with the preset and close, what to render,
/// grouped settings (Video, Hide while recording, Advanced) and a footer
/// with the checklist, Start and Export. While a render runs it is a
/// progress view instead.
#[allow(clippy::too_many_arguments)]
fn render_drawer(
    ui: &mut egui::Ui,
    rate: TickRate,
    demo_ready: bool,
    patch_warning: Option<&str>,
    cfg: &AppConfig,
    playback: &mut Playback,
    windows: &mut Windows,
    commands: &mut MessageWriter<AppCommand>,
    ed: &mut Editor,
    rec: &mut Recording,
) {
    let busy = rec.rec.busy();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Render").font(theme::semibold(17.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add(
                    egui::Button::new(egui::RichText::new("×").size(20.0))
                        .frame(false)
                        .min_size(vec2(theme::BUTTON_HEIGHT, theme::BUTTON_HEIGHT)),
                )
                .on_hover_text("Close: back to the keyframe and path cards")
                .clicked()
            {
                windows.render_drawer = false;
            }
            if !busy {
                preset_combo(ui, &rec.user, &mut ed.doc.render);
            }
        });
    });
    ui.separator();
    let root = cfg.0.render_root(ed.doc.render.output_dir.as_deref());
    rec.env.refresh(&root, &cfg.0.installs);
    if busy {
        egui::ScrollArea::vertical().show(ui, |ui| render_progress(ui, ed, rec));
        return;
    }

    let n = ed.doc.paths.len();
    let scope_id = egui::Id::new("render-scope-all");
    let mut all = n > 1 && ui.data(|d| d.get_temp::<bool>(scope_id)).unwrap_or(false);
    let scope: Vec<usize> = if all {
        (0..n).collect()
    } else if ed.doc.paths.get(ed.sel.path).is_some() {
        vec![ed.sel.path]
    } else {
        Vec::new()
    };
    let in_scope: Vec<CameraPath> = scope.iter().map(|&i| ed.doc.paths[i].clone()).collect();
    let estimate = scope_estimate(&ed.doc.render, rate, &in_scope);
    let items = render_checklist(&CheckInput {
        rate,
        demo_ready,
        patch_warning,
        checking: !rec.env.ready,
        installs_error: rec.env.installs_error.as_deref(),
        in_game_folder: rec.env.in_game_folder,
        settings_error: ed.doc.render.validate().err().map(|e| format!("{e:#}")),
        ffmpeg_missing: needs_ffmpeg(&ed.doc.render) && rec.env.ffmpeg.is_none(),
        short_of_space: estimate.is_some_and(|(b, _)| rec.env.free.is_some_and(|f| b > f)),
        paths: &ed.doc.paths,
        scope: &scope,
    });

    egui::Panel::bottom("render-footer")
        .resizable(false)
        .show(ui, |ui| {
            render_footer(
                ui,
                &items,
                all,
                scope.len(),
                playback,
                windows,
                commands,
                ed,
                rec,
            )
        });
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(4.0);
        if n > 1 {
            let every = format!("All {n} paths");
            widgets::segmented(
                ui,
                &mut all,
                &[
                    (false, "This path", "Render the active path"),
                    (
                        true,
                        every.as_str(),
                        "One CS2 launch records every path in tick order, each into its own \
                         folder",
                    ),
                ],
            );
        }
        let what: Vec<String> = scope
            .iter()
            .filter_map(|&i| ed.doc.paths.get(i))
            .map(|p| {
                let k = p.keys().len();
                format!("{} ({k} key{})", p.name, if k == 1 { "" } else { "s" })
            })
            .collect();
        if !what.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(what.join(", ")).weak()).wrap());
        }
        ui.add_space(6.0);
        last_render(ui, rate, playback, ed, rec);
        video_card(
            ui,
            &root,
            estimate,
            rec.env.free,
            commands,
            &mut ed.doc.render,
        );
        let r = &mut ed.doc.render;
        widgets::card(
            ui,
            "render-hide",
            "Hide while recording",
            Some(&hidden_summary(r)),
            false,
            false,
            |ui| recording_options(ui, r, "drawer"),
        );
        let advanced = advanced_summary(r);
        widgets::card(
            ui,
            "render-advanced",
            "Advanced",
            Some(&advanced),
            false,
            false,
            |ui| advanced_settings(ui, &mut rec.user, r),
        );
    });
    ui.data_mut(|d| d.insert_temp(scope_id, all));
}

/// The drawer's sticky footer: the checklist, Start and Export.
#[allow(clippy::too_many_arguments)]
fn render_footer(
    ui: &mut egui::Ui,
    items: &[CheckItem],
    all: bool,
    count: usize,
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
    if let Some(ok) = ok_summary(items) {
        ui.horizontal(|ui| {
            dot_row(ui, widgets::Dot::Ok);
            ui.add(egui::Label::new(egui::RichText::new(ok).weak()).wrap());
        });
    }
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
    match fix {
        Some(Fix::OpenDemo) => {
            commands.write(AppCommand::OpenDemoDialog);
        }
        Some(Fix::SetUpHlae) => windows.open_hlae(),
        Some(Fix::Paths) => windows.open_settings(SettingsPage::Paths),
        Some(Fix::ChooseFolder) => {
            commands.write(AppCommand::Pick(PickFor::RenderFolder));
        }
        Some(Fix::ShowPath(i)) => {
            ed.sel.path = i;
            ed.sel.key = None;
            if let Some(k) = ed.doc.paths.get(i).and_then(|p| p.keys().first()) {
                playback.playing = false;
                playback.tick = k.tick;
            }
        }
        None => {}
    }
    ui.add_space(6.0);
    let blocked = items.iter().any(CheckItem::blocks);
    let size = format!("{}x{}", ed.doc.render.width, ed.doc.render.height);
    let label = if all {
        format!("Render {count} paths in CS2")
    } else {
        "Start render in CS2".to_owned()
    };
    let tip = if all {
        format!(
            "One CS2 launch (windowed {size}, -insecure) records every path in tick order, \
             each into its own folder, and checks each against the preview"
        )
    } else {
        format!(
            "Start CS2 through HLAE (windowed {size}, -insecure), record the active path, \
             then check the recording against this preview"
        )
    };
    let start = ui
        .add_enabled_ui(!blocked, |ui| {
            let w = ui.available_width();
            theme::primary_button_sized(
                ui,
                egui::RichText::new(label).font(theme::semibold(15.0)),
                vec2(w, theme::BUTTON_HEIGHT + 8.0),
            )
        })
        .inner
        .on_hover_text(tip)
        .on_disabled_hover_text("Fix the red lines above first");
    if start.clicked() {
        rec.request(all);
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
    ui.add_space(4.0);
}

/// The last render's outcome (results, or why it failed) and what
/// happened to CS2's settings, until the next render starts.
fn last_render(
    ui: &mut egui::Ui,
    rate: TickRate,
    playback: &mut Playback,
    ed: &mut Editor,
    rec: &Recording,
) {
    let stage = rec.rec.stage();
    let guard = rec.rec.guard();
    let (title, highlight) = match &stage {
        RenderStage::Finished { .. } => ("Last render", true),
        RenderStage::Failed { .. } => ("Last render failed", true),
        _ => return,
    };
    widgets::card(ui, "render-last", title, None, highlight, true, |ui| {
        match &stage {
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
        if let Some(line) = guard_line(&guard) {
            if matches!(guard, GuardStage::Failed(_)) {
                ui.colored_label(ERROR, line);
            } else {
                ui.weak(line);
            }
        }
    });
}

/// The drawer while a render runs: the steps, a progress bar, the time
/// and the folder.
fn render_progress(ui: &mut egui::Ui, ed: &Editor, rec: &Recording) {
    let stage = rec.rec.stage();
    let guard = rec.rec.guard();
    let s = &ed.doc.render;
    let format = RenderFormat::of(s);
    let after = format == RenderFormat::Png || (format.is_sequence() && s.frames_video.is_some());
    let steps = progress_steps(&stage, matches!(guard, GuardStage::Waiting(_)), after);
    let fraction = render_progress_fraction(&steps, &stage);
    ui.add_space(6.0);
    ui.label(
        egui::RichText::new(format!("Rendering {}", rec.rec.label)).font(theme::semibold(15.0)),
    );
    ui.add_space(4.0);
    let elapsed = rec.rec.elapsed().map_or(String::new(), fmt_time);
    ui.add(
        egui::ProgressBar::new(fraction)
            .fill(theme::egui_rgb(theme::ACCENT))
            .desired_height(8.0)
            .corner_radius(4)
            .animate(false),
    );
    if !elapsed.is_empty() {
        ui.weak(format!("{elapsed} so far"));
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
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(250));
}

/// Format, size and frame rate, the folder, frames to video, and the disk
/// estimate.
fn video_card(
    ui: &mut egui::Ui,
    root: &std::path::Path,
    estimate: Option<(u64, usize)>,
    free: Option<u64>,
    commands: &mut MessageWriter<AppCommand>,
    r: &mut RenderSettings,
) {
    let note = format!(
        "{} · {}x{} · {} fps",
        RenderFormat::of(r).label(),
        r.width,
        r.height,
        r.fps
    );
    widgets::card(
        ui,
        "render-video",
        "Video",
        Some(&note),
        false,
        true,
        |ui| {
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
                    ui.label("Size");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut r.width).range(MIN_WIDTH..=MAX_WIDTH));
                        ui.label("x");
                        ui.add(egui::DragValue::new(&mut r.height).range(MIN_HEIGHT..=MAX_HEIGHT));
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
                            .suffix(" fps"),
                    );
                    ui.end_row();
                    ui.label("Folder");
                    let mut out = r
                        .output_dir
                        .as_ref()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default();
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut out)
                                    .hint_text("default")
                                    .desired_width(130.0),
                            )
                            .on_hover_text(format!(
                                "Where this project's render folders go (now {}). Empty uses \
                             render_dir from sightline.local.ron or Settings > Paths, else \
                             %TEMP%\\Sightline\\renders. --render-dir wins over all of them. \
                             Never CS2's game folder.",
                                root.display()
                            ))
                            .changed()
                        {
                            let t = out.trim().trim_matches('"');
                            r.output_dir = (!t.is_empty()).then(|| PathBuf::from(t));
                        }
                        if ui.button("Browse…").clicked() {
                            commands.write(AppCommand::Pick(PickFor::RenderFolder));
                        }
                    });
                    ui.end_row();
                });
            if RenderFormat::of(r).is_sequence() {
                frames_video_row(ui, r);
            }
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
                        ui.weak("That is the TGA it records first; the PNGs come out smaller.");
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
        },
    );
}

/// What the Hide card hides, for its title row, e.g. "HUD, names, X-ray".
pub fn hidden_summary(r: &RenderSettings) -> String {
    let mut parts = Vec::new();
    match r.hud {
        HudMode::Hidden => parts.push("HUD"),
        HudMode::KillFeed => parts.push("HUD but kill feed"),
        HudMode::Game => {}
    }
    for (on, what) in [
        (r.hide_overhead, "names"),
        (r.hide_xray, "X-ray"),
        (r.hide_demo_panels, "demo bar"),
        (r.hide_build_info, "build number"),
        (r.hide_telemetry, "FPS"),
    ] {
        if on {
            parts.push(what);
        }
    }
    if parts.is_empty() {
        "nothing".to_owned()
    } else {
        parts.join(", ")
    }
}

/// The Advanced card's title-row summary.
fn advanced_summary(r: &RenderSettings) -> String {
    let mut parts = vec![format!("pre-roll {}", r.preroll_ticks)];
    let configs = r.configs.len();
    if configs > 0 {
        parts.push(format!(
            "{configs} config{}",
            if configs == 1 { "" } else { "s" }
        ));
    }
    let cmds = r.commands.iter().filter(|c| !c.trim().is_empty()).count();
    if cmds > 0 {
        parts.push(format!(
            "{cmds} command{}",
            if cmds == 1 { "" } else { "s" }
        ));
    }
    parts.join(", ")
}

/// Pre-roll, configs, commands, what runs before recording, quitting CS2,
/// and saving presets.
fn advanced_settings(ui: &mut egui::Ui, user: &mut UserSettingsFile, r: &mut RenderSettings) {
    ui.horizontal(|ui| {
        ui.label("Pre-roll");
        ui.add(
            egui::DragValue::new(&mut r.preroll_ticks)
                .range(0..=6400)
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

/// The Render drawer header's preset picker.
fn preset_combo(ui: &mut egui::Ui, user: &UserSettingsFile, r: &mut RenderSettings) {
    let presets = &user.settings.presets;
    let current = presets.iter().find(|p| p.settings == *r).map(|p| &p.name);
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
/// with progress, Cancel and the last failure.
fn import_row(ui: &mut egui::Ui, import: &mut MapImport, cfg: &AppConfig, map_name: &str) {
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
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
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
    } else {
        "Import from CS2"
    };
    if ui
        .button(label)
        .on_hover_text(format!(
            "Export {map_name}'s geometry from your CS2 install with Source2Viewer-CLI into \
             the map folder, then load it. It takes a minute or two and is stopped above {} \
             of memory.",
            gib(MEMORY_CAP)
        ))
        .clicked()
    {
        import.start(&cfg.0, map_name);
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
        HudMode::Game => "Leave the HUD as CS2 has it (your configs and commands still run)",
    }
}

/// What CS2 hides while recording, shared by the Render tab and the
/// prompt before a render. `id` keeps the two HUD dropdowns apart.
fn recording_options(ui: &mut egui::Ui, r: &mut RenderSettings, id: &str) {
    ui.horizontal(|ui| {
        ui.label("HUD");
        egui::ComboBox::from_id_salt(("sightline-hud", id))
            .selected_text(r.hud.label())
            .show_ui(ui, |ui| {
                for m in HudMode::ALL {
                    ui.selectable_value(&mut r.hud, m, m.label())
                        .on_hover_text(hud_help(m));
                }
            })
            .response
            .on_hover_text(hud_help(r.hud));
    });
    let note = "Set after your configs and commands, so it wins, and put back after the render";
    ui.checkbox(&mut r.hide_overhead, "Hide names over players")
        .on_hover_text(format!("cl_drawhud_force_teamid_overhead -1. {note}"));
    ui.checkbox(&mut r.hide_xray, "Hide X-ray outlines")
        .on_hover_text(format!("spec_show_xray 0. {note}"));
    ui.checkbox(&mut r.hide_demo_panels, "Hide the demo playback bar")
        .on_hover_text("CS2's demo controls, which show a player name, hidden while recording");
    ui.checkbox(&mut r.hide_build_info, "Hide the build number")
        .on_hover_text(format!("r_show_build_info 0 (bottom-left corner). {note}"));
    ui.checkbox(&mut r.hide_telemetry, "Hide FPS and ping readouts")
        .on_hover_text(format!(
            "cl_hud_telemetry_frametime_show 0, cl_hud_telemetry_ping_show 0. {note}"
        ));
}

/// The recording options, shown before a render starts (unless turned off
/// in Settings > Interface or here).
fn render_prompt(ctx: &egui::Context, ed: &mut Editor, rec: &mut Recording) {
    let Some(all) = rec.ask.0 else {
        return;
    };
    let mut go = None;
    let mut ask = rec.user.settings.ask_before_render;
    let modal = egui::Modal::new(egui::Id::new("sightline-render-options")).show(ctx, |ui| {
        ui.set_width(340.0);
        ui.heading(if all {
            format!("Render all paths ({})", ed.doc.paths.len())
        } else {
            "Render in CS2".to_owned()
        });
        ui.label("What to hide while recording. Saved with the project.");
        ui.add_space(4.0);
        recording_options(ui, &mut ed.doc.render, "prompt");
        ui.add_space(4.0);
        ui.checkbox(&mut ask, "Show these options before every render");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, "Render")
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
    if modal.should_close() && go.is_none() {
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
            rec.start.write(StartRender { all });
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
    if r.hide_xray {
        ui.label(
            egui::RichText::new("spec_show_xray 0 (Hide X-ray)")
                .small()
                .monospace(),
        );
    }
    let options = r.options();
    for o in &options {
        ui.label(
            egui::RichText::new(format!("{} {} ({})", o.name, o.value, o.what))
                .small()
                .monospace(),
        );
    }
    if c.aliases > 0 {
        ui.weak(format!("{} alias(es) defined.", c.aliases));
    }
    let saved = c.cvars(r.hide_xray).len() + options.len();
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
                ed.sel.path = i;
                ed.sel.key = None;
            }
            playback.playing = false;
            playback.tick = rate.ticks(t);
            ed.view.wanted = true;
        }
        folder_button(ui, &s.dir);
    });
}

/// Open a render folder in Explorer.
/// "Also make a video" and "Delete frames afterwards", for image
/// sequences.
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
    egui::Grid::new("key-grid")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Tick");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut tick).speed(0.5));
                ui.weak(format!("+{}", fmt_time(rate.seconds(key.tick - first.0))));
            });
            ui.end_row();
            for (label, v) in ["X", "Y", "Z"].into_iter().zip(&mut pos) {
                ui.label(label);
                ui.add(egui::DragValue::new(v).speed(1.0).max_decimals(2));
                ui.end_row();
            }
            for (label, v) in [
                ("Pitch", &mut angles.pitch),
                ("Yaw", &mut angles.yaw),
                ("Roll", &mut angles.roll),
            ] {
                ui.label(label);
                ui.add(
                    egui::DragValue::new(v)
                        .speed(0.25)
                        .max_decimals(2)
                        .suffix("°"),
                );
                ui.end_row();
            }
            ui.label("FOV");
            ui.add(
                egui::DragValue::new(&mut fov)
                    .speed(0.25)
                    .range(1.0..=179.0)
                    .max_decimals(2)
                    .suffix("°"),
            );
            ui.end_row();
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
            ed.view.wanted = false;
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

pub fn controls(ui: &mut egui::Ui, bindings: &Bindings) {
    let m = &bindings.movement;
    ui.label("Hold right mouse in the viewport to look.");
    ui.label(format!(
        "Move {:?}{:?}{:?}{:?}, up/down {:?}/{:?}, fast {:?}",
        m.forward, m.left, m.back, m.right, m.up, m.down, m.fast
    ));
    ui.label("Wheel over the viewport: fly speed.");
    ui.label(
        "Left-click a keyframe gizmo to select it; drag to move it (hold Alt to move it level).",
    );
    let mut seen = Vec::new();
    for &(action, _) in &bindings.actions {
        if seen.contains(&action) {
            continue;
        }
        seen.push(action);
        ui.label(format!(
            "{}: {}",
            bindings.chords_label(action),
            action.label()
        ));
    }
    for a in bindings.shadowed() {
        ui.colored_label(
            WARN,
            format!("{} is on a movement key and never fires", a.label()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawer_slides_in_from_the_right() {
        // Opening: the drawer starts off the right edge, faint.
        let (dx, a) = drawer_slide(0.0, true, 300.0);
        assert_eq!(dx, 300.0);
        assert!(a < 0.1);
        assert_eq!(drawer_slide(1.0, true, 300.0), (0.0, 1.0));
        // Closing: the cards come back from a little to the left.
        let (dx, _) = drawer_slide(1.0, false, 300.0);
        assert!((-24.0..0.0).contains(&dx));
        assert_eq!(drawer_slide(0.0, false, 300.0), (0.0, 1.0));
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
            patch_warning: None,
            checking: false,
            installs_error: None,
            in_game_folder: false,
            settings_error: None,
            ffmpeg_missing: false,
            short_of_space: false,
            paths,
            scope,
        }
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
    fn progress_steps_follow_the_render() {
        use StepState::{Done, Now, Todo};
        let dir = PathBuf::from("r");
        let steps = progress_steps(&RenderStage::Preparing, false, false);
        assert_eq!(states(&steps), [Now, Todo, Todo, Todo]);
        let rec = RenderStage::Recording {
            dir: dir.clone(),
            shots: 2,
            finished: 1,
        };
        let steps = progress_steps(&rec, true, true);
        assert_eq!(states(&steps), [Done, Done, Now, Todo, Todo]);
        assert_eq!(steps[2].0, "Record, shot 2 of 2");
        assert_eq!(render_progress_fraction(&steps, &rec), 2.5 / 5.0);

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
        let mut r = RenderSettings {
            hud: HudMode::Hidden,
            hide_overhead: true,
            hide_xray: true,
            hide_demo_panels: false,
            hide_build_info: false,
            hide_telemetry: false,
            ..RenderSettings::default()
        };
        assert_eq!(hidden_summary(&r), "HUD, names, X-ray");
        r.hud = HudMode::Game;
        r.hide_overhead = false;
        r.hide_xray = false;
        assert_eq!(hidden_summary(&r), "nothing");
        r.preroll_ticks = 64;
        r.commands = vec!["cl_drawhud 0".into(), " ".into()];
        assert_eq!(advanced_summary(&r), "pre-roll 64, 1 command");
    }
}
