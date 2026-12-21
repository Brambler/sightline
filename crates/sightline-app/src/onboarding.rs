//! The getting-started tour (onboarding): a card that walks a new user
//! through one shot, from setup to recording, pointing at the part of the
//! UI each step is about.
//!
//! - It starts from the start screen's "New here?" card (first run, until
//!   `onboarding_done` is set), from Help > Getting started tour
//!   ([`Windows::start_tour`]) or from `--tour <step>` (for `--screenshot`;
//!   that one stays on its step).
//! - Steps move on by themselves when the user does the thing ([`done`]),
//!   or with Next. Steps that don't apply are passed over ([`needed`]):
//!   Open a demo when one is open, Get the map when it was found.
//! - The UI code marks where things are with [`anchor`] (egui temp data,
//!   so no resources are threaded through it). The tour paints an accent
//!   ring round the step's anchor and places its card next to it.
//! - The card is an `Area` at `Order::Tooltip`, above the start screen's
//!   modal, so it can be clicked while the modal is open. The ring is
//!   painted only and never takes input. Hidden while a render runs.
//! - The tour never launches CS2: the Record step only points at Start
//!   render in CS2 and Export campath.

use bevy::prelude::{
    App, IntoScheduleConfigs, Plugin, Query, Res, ResMut, Resource, resource_exists,
};
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use egui::{Id, Order, Pos2, Rect, RichText, Stroke, vec2};

use crate::bindings::{Action, Bindings};
use crate::camera::{FlyCam, PathView, ViewMode};
use crate::demo::DemoTimeline;
use crate::menu::{Chip, SettingsPage, Toasts, Windows, Workspace};
use crate::playback::Playback;
use crate::project::Document;
use crate::record::Recorder;
use crate::scene::MapStatus;
use crate::settings::UserSettingsFile;
use crate::theme;

/// How far the free camera must fly (Source units) for the Fly step.
pub const FLY_DISTANCE: f64 = 200.0;
/// Or how far it must turn (degrees, yaw or pitch).
pub const FLY_TURN: f64 = 20.0;
/// The card's width, logical px.
const CARD_WIDTH: f32 = 330.0;

/// The tour's steps, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Setup,
    OpenDemo,
    GetMap,
    FindMoment,
    Fly,
    PlaceKeys,
    Preview,
    Record,
    Done,
}

impl Step {
    pub const ALL: [Step; 9] = [
        Step::Setup,
        Step::OpenDemo,
        Step::GetMap,
        Step::FindMoment,
        Step::Fly,
        Step::PlaceKeys,
        Step::Preview,
        Step::Record,
        Step::Done,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0)
    }

    pub fn next(self) -> Option<Step> {
        Self::ALL.get(self.index() + 1).copied()
    }

    pub fn prev(self) -> Option<Step> {
        self.index().checked_sub(1).map(|i| Self::ALL[i])
    }

    /// The name `--tour` takes.
    pub fn name(self) -> &'static str {
        match self {
            Step::Setup => "setup",
            Step::OpenDemo => "open-demo",
            Step::GetMap => "get-map",
            Step::FindMoment => "find-moment",
            Step::Fly => "fly",
            Step::PlaceKeys => "place-keys",
            Step::Preview => "preview",
            Step::Record => "record",
            Step::Done => "done",
        }
    }

    pub fn from_name(name: &str) -> Option<Step> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    fn title(self) -> &'static str {
        match self {
            Step::Setup => "Check your setup",
            Step::OpenDemo => "Open a demo",
            Step::GetMap => "Get the map",
            Step::FindMoment => "Find the moment",
            Step::Fly => "Fly the camera",
            Step::PlaceKeys => "Place keys",
            Step::Preview => "Preview the shot",
            Step::Record => "Record it",
            Step::Done => "You're set",
        }
    }
}

/// The names `--tour` takes, comma separated.
pub fn step_names() -> String {
    Step::ALL.map(Step::name).join(", ")
}

/// Every step the user counts ("Step n of 8"); Done is the closing card.
pub const COUNTED: usize = Step::ALL.len() - 1;

/// What the tour can see of the app, each frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Signals {
    pub start_screen: bool,
    /// Bumped each time a demo loads; `None` with no demo.
    pub demo: Option<u64>,
    /// A demo is open and its map wasn't found (or no map folder is set).
    pub map_missing: bool,
    pub tick: f64,
    pub cam_pos: [f64; 3],
    pub cam_yaw: f64,
    pub cam_pitch: f64,
    /// Keys in all paths, and in the path with the most.
    pub keys: usize,
    pub most_keys: usize,
    /// The path camera is showing and the demo is playing.
    pub path_playing: bool,
    pub render_workspace: bool,
}

/// Whether `step` applies at all: Open a demo only without one, Get the
/// map only when a demo is open and its map is missing.
pub fn needed(step: Step, s: &Signals) -> bool {
    match step {
        Step::OpenDemo => s.demo.is_none(),
        Step::GetMap => s.demo.is_some() && s.map_missing,
        _ => true,
    }
}

/// Whether the user has done `step` since it began (`base` is how things
/// were then). Setup, Record and Done only move on with Next.
pub fn done(step: Step, base: &Signals, now: &Signals) -> bool {
    match step {
        Step::Setup | Step::Record | Step::Done => false,
        Step::OpenDemo => now.demo.is_some() && now.demo != base.demo,
        Step::GetMap => now.demo.is_some() && !now.map_missing,
        Step::FindMoment => now.demo.is_some() && (now.tick - base.tick).abs() >= 1.0,
        Step::Fly => {
            let d = (0..3)
                .map(|i| (now.cam_pos[i] - base.cam_pos[i]).powi(2))
                .sum::<f64>()
                .sqrt();
            let yaw = (now.cam_yaw - base.cam_yaw + 180.0).rem_euclid(360.0) - 180.0;
            let turn = yaw.abs().max((now.cam_pitch - base.cam_pitch).abs());
            d >= FLY_DISTANCE || turn >= FLY_TURN
        }
        Step::PlaceKeys => now.keys > base.keys && now.most_keys >= 2,
        Step::Preview => now.path_playing,
    }
}

/// The first step from `from` on (or back, with `forward` false) that
/// applies. Done always applies, so going forward always lands somewhere.
pub fn seek(from: Step, forward: bool, s: &Signals) -> Option<Step> {
    let mut step = Some(from);
    while let Some(st) = step {
        if needed(st, s) {
            return Some(st);
        }
        step = if forward { st.next() } else { st.prev() };
    }
    None
}

/// The step after `step` that applies.
pub fn after(step: Step, s: &Signals) -> Option<Step> {
    step.next().and_then(|n| seek(n, true, s))
}

/// Where in the UI a step points.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    /// The start screen's install lines (HLAE, CS2, Source2Viewer-CLI).
    StartInstalls,
    /// The start screen's Open demo... button.
    StartOpenDemo,
    /// The toolbar's Open demo.
    OpenDemo,
    /// The status bar's Map chip.
    MapChip,
    /// The timeline's ruler.
    Ruler,
    /// The 3D viewport.
    Viewport,
    /// The viewport bar's Free / Path / Player toggle.
    ViewMode,
    /// The viewport bar's Add key.
    AddKey,
    /// The toolbar's Render… button.
    RenderButton,
    /// The Render workspace's footer (Start render in CS2).
    RenderFooter,
}

/// Mark where `what` is this frame. Called from the UI code.
pub fn anchor(ctx: &egui::Context, what: Anchor, rect: Rect) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(Id::new(("tour-anchor", what)), (rect, pass)));
}

/// Where `what` was drawn this frame or the last one (the tour isn't
/// ordered against the UI systems, so it may run before them).
fn anchored(ctx: &egui::Context, what: Anchor) -> Option<Rect> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| d.get_temp::<(Rect, u64)>(Id::new(("tour-anchor", what))))
        .filter(|&(_, p)| p + 1 >= pass)
        .map(|(r, _)| r)
}

/// Which anchor `step` points at, given what is open.
pub fn anchor_for(step: Step, s: &Signals) -> Option<Anchor> {
    match step {
        Step::Setup => s.start_screen.then_some(Anchor::StartInstalls),
        Step::OpenDemo if s.start_screen => Some(Anchor::StartOpenDemo),
        Step::OpenDemo => Some(Anchor::OpenDemo),
        Step::GetMap => Some(Anchor::MapChip),
        Step::FindMoment => Some(Anchor::Ruler),
        Step::Fly => Some(Anchor::Viewport),
        Step::PlaceKeys => Some(Anchor::AddKey),
        Step::Preview => Some(Anchor::ViewMode),
        Step::Record if s.render_workspace => Some(Anchor::RenderFooter),
        Step::Record => Some(Anchor::RenderButton),
        Step::Done => None,
    }
}

/// The tour's state.
#[derive(Resource, Default)]
pub struct Tour {
    /// The step showing; `None` when the tour isn't running.
    pub step: Option<Step>,
    /// Signals when the step began, for [`done`].
    base: Signals,
    /// Stay on the step (`--tour`): no moving on by itself.
    pub pinned: bool,
    demo_gen: u64,
    last_demo: Option<usize>,
}

impl Tour {
    fn go(&mut self, step: Option<Step>, now: &Signals) {
        self.step = step;
        self.base = now.clone();
    }
}

/// `--tour <step>`: start on that step and stay there.
pub struct OnboardingPlugin {
    pub start: Option<Step>,
}

impl Plugin for OnboardingPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Tour {
            step: self.start,
            pinned: self.start.is_some(),
            ..Default::default()
        })
        .add_systems(
            EguiPrimaryContextPass,
            tour.run_if(resource_exists::<Windows>),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn tour(
    mut contexts: EguiContexts,
    mut tour: ResMut<Tour>,
    mut windows: ResMut<Windows>,
    mut user: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
    timeline: Option<Res<DemoTimeline>>,
    map: Res<MapStatus>,
    playback: Res<Playback>,
    view: Res<PathView>,
    doc: Res<Document>,
    rec: Res<Recorder>,
    cams: Query<&FlyCam>,
    bindings: Res<Bindings>,
) -> bevy::prelude::Result {
    // Which demo is open: a new `Arc` is a new load.
    let demo_ptr = timeline
        .as_ref()
        .map(|t| std::sync::Arc::as_ptr(&t.0) as usize);
    if demo_ptr != tour.last_demo {
        tour.last_demo = demo_ptr;
        tour.demo_gen += 1;
    }
    let cam = cams.iter().next().cloned().unwrap_or_default();
    let now = Signals {
        start_screen: windows.start_screen,
        demo: demo_ptr.map(|_| tour.demo_gen),
        map_missing: matches!(*map, MapStatus::NotFound { .. } | MapStatus::NotConfigured),
        tick: playback.tick.0,
        cam_pos: cam.pos,
        cam_yaw: cam.yaw,
        cam_pitch: cam.pitch,
        keys: doc.paths.iter().map(|p| p.keys().len()).sum(),
        most_keys: doc.paths.iter().map(|p| p.keys().len()).max().unwrap_or(0),
        path_playing: view.mode() == ViewMode::Path && view.pose.is_some() && playback.playing,
        render_workspace: windows.workspace == Workspace::Render,
    };

    if std::mem::take(&mut windows.start_tour) {
        let first = seek(Step::Setup, true, &now);
        tour.pinned = false;
        tour.go(first, &now);
    }
    let Some(mut step) = tour.step else {
        return Ok(());
    };
    // A demo opened mid-tour: measure the later steps from it.
    if tour.base.demo != now.demo && step != Step::OpenDemo {
        tour.base = now.clone();
    }
    if !tour.pinned && done(step, &tour.base, &now) {
        let next = after(step, &now);
        tour.go(next, &now);
        match next {
            Some(s) => step = s,
            None => return Ok(()),
        }
    }
    if rec.busy() {
        return Ok(());
    }

    let ctx = contexts.ctx_mut()?.clone();
    if !theme::fonts_ready(&ctx) {
        return Ok(());
    }
    let target = anchor_for(step, &now).and_then(|a| anchored(&ctx, a));
    if let Some(rect) = target {
        ring(&ctx, rect);
    }
    let size = ctx
        .data(|d| d.get_temp::<egui::Vec2>(Id::new("tour-card-size")))
        .unwrap_or(vec2(CARD_WIDTH, 170.0));
    let pos = card_pos(ctx.content_rect(), target, size);
    let mut act = None;
    let shown = egui::Area::new(Id::new("tour-card"))
        .order(Order::Tooltip)
        .fixed_pos(pos)
        .interactable(true)
        .show(&ctx, |ui| {
            card(ui, step, &body(step, &now, &bindings), &mut act)
        });
    ctx.data_mut(|d| d.insert_temp(Id::new("tour-card-size"), shown.response.rect.size()));

    match act {
        Some(Act::Next) => {
            let next = after(step, &now);
            tour.go(next, &now);
            if next.is_none() {
                finished(&mut user, &mut toasts);
            }
        }
        Some(Act::Back) => {
            let prev = step
                .prev()
                .and_then(|p| seek(p, false, &now))
                .unwrap_or(step);
            tour.go(Some(prev), &now);
        }
        Some(Act::Skip) => {
            tour.go(None, &now);
            finished(&mut user, &mut toasts);
        }
        Some(Act::Settings) => windows.open_settings(SettingsPage::Paths),
        Some(Act::MapChip) => windows.open_chip = Some(Chip::Map),
        None => {}
    }
    Ok(())
}

/// The tour was finished or skipped: don't offer it at startup again.
fn finished(user: &mut UserSettingsFile, toasts: &mut Toasts) {
    if user.settings.onboarding_done {
        return;
    }
    user.settings.onboarding_done = true;
    if let Err(e) = user.save() {
        toasts.push(format!("Settings not saved: {e:#}"), true);
    }
}

enum Act {
    Next,
    Back,
    Skip,
    Settings,
    MapChip,
}

/// What the card says for `step`.
/// " (or K)" with the action's current chords, or nothing when it's unbound.
fn or_key(b: &Bindings, a: Action) -> String {
    let chords = b.chords_label(a);
    if chords.is_empty() {
        String::new()
    } else {
        format!(" (or {chords})")
    }
}

/// The step's text, naming the hotkeys as they are bound now.
fn body(step: Step, s: &Signals, b: &Bindings) -> String {
    let play = b.chords_label(Action::PlayPause);
    let play = if play.is_empty() {
        "Play".to_owned()
    } else {
        play
    };
    match step {
        Step::Setup => "Sightline plans the camera; CS2 records it through HLAE. The start \
             screen shows whether HLAE, CS2 and Source2Viewer-CLI were found. Set their \
             folders in Settings > Paths if they weren't. You can plan shots without them."
            .into(),
        Step::OpenDemo => "Open a CS2 demo (.dem): use Open demo, pick one from the list, or \
             drop the file on the window. Older demos may not play in the current CS2 patch."
            .into(),
        Step::GetMap => "The demo's map wasn't found. Import from CS2 exports it from your CS2 \
             install with Source2Viewer-CLI. Until then, players move on a grid."
            .into(),
        Step::FindMoment => format!(
            "Drag on the ruler to scrub, click a round to jump to it, or press {play} to \
             play. Turn on Kills for markers, or open Match for highlights."
        ),
        Step::Fly => "Hold the right mouse button to look around, and use WASD to fly (Q and E \
             for down and up). Hold Shift to go faster; scroll to change the fly speed."
            .into(),
        Step::PlaceKeys => format!(
            "Frame the shot and press Add key{}. Move the playhead, frame the next view and \
             add another. Two keys make a path; Cubic smoothing needs four.",
            or_key(b, Action::AddKeyframe)
        ),
        Step::Preview => format!(
            "Switch to Path{} and press {play}: you see what CS2 will record. The Path \
             card's Smoothing picks Linear or Cubic.",
            or_key(b, Action::ToggleCamera)
        ),
        Step::Record if s.render_workspace => "Start render in CS2 records every ticked shot \
             through HLAE, then checks the frames. Export campath only writes the path for \
             HLAE. The tour never starts CS2 for you."
            .into(),
        Step::Record => "Render… opens the Render workspace: the queue, the output and look \
             settings, and Start render in CS2."
            .into(),
        Step::Done => "Try + Add shot in the shot list for a POV or follow shot. Compare angles \
             in the strip or grid at the same tick. Pick one to preview it, then choose \
             Assign camera or Keep original. Set In and Out to trim the shot."
            .into(),
    }
}

fn card(ui: &mut egui::Ui, step: Step, text: &str, act: &mut Option<Act>) {
    egui::Frame::new()
        .fill(theme::egui_rgb(theme::S2))
        .stroke(Stroke::new(1.0, theme::egui_rgb(theme::ACCENT)))
        .corner_radius(8)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(CARD_WIDTH - 24.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            let head = if step == Step::Done {
                step.title().to_owned()
            } else {
                format!("Step {} of {COUNTED} · {}", step.index() + 1, step.title())
            };
            ui.label(
                RichText::new(head)
                    .font(theme::semibold(14.0))
                    .color(theme::egui_rgb(theme::TEXT)),
            );
            ui.label(RichText::new(text).color(theme::egui_rgb(theme::MUTED)));
            match step {
                Step::Setup if ui.button("Settings > Paths").clicked() => {
                    *act = Some(Act::Settings);
                }
                Step::GetMap if ui.button("Import from CS2…").clicked() => {
                    *act = Some(Act::MapChip);
                }
                _ => {}
            }
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if step.prev().is_some() && ui.button("Back").clicked() {
                    *act = Some(Act::Back);
                }
                if step != Step::Done && ui.button("Skip tour").clicked() {
                    *act = Some(Act::Skip);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let text = if step == Step::Done { "Finish" } else { "Next" };
                    if theme::primary_button(ui, text).clicked() {
                        *act = Some(Act::Next);
                    }
                });
            });
        });
}

/// The accent ring round the step's target. Painted only: it takes no
/// input. Breathes unless Reduce motion is on.
fn ring(ctx: &egui::Context, rect: Rect) {
    let layer = egui::LayerId::new(Order::Tooltip, Id::new("tour-ring"));
    let painter = ctx.layer_painter(layer);
    let alpha = if theme::motion(ctx) {
        crate::redraw::animate_slowly(ctx);
        theme::breathe_at(ctx.input(|i| i.time))
    } else {
        1.0
    };
    let accent = theme::egui_rgb(theme::ACCENT).gamma_multiply(alpha);
    painter.rect_stroke(
        rect.expand(4.0),
        8,
        Stroke::new(2.0, accent),
        egui::StrokeKind::Outside,
    );
}

/// Where the card goes: below the target if it fits, else above, else
/// beside it; inside a big target (the viewport) near its bottom; with
/// none, centred. Always on screen.
pub fn card_pos(screen: Rect, target: Option<Rect>, size: egui::Vec2) -> Pos2 {
    const GAP: f32 = 14.0;
    let clamp = |p: Pos2| {
        Pos2::new(
            p.x.clamp(
                screen.left() + 8.0,
                (screen.right() - size.x - 8.0).max(screen.left()),
            ),
            p.y.clamp(
                screen.top() + 8.0,
                (screen.bottom() - size.y - 8.0).max(screen.top()),
            ),
        )
    };
    let Some(t) = target else {
        return clamp(screen.center() - size / 2.0);
    };
    if t.width() > size.x * 1.5 && t.height() > size.y * 2.0 {
        return clamp(Pos2::new(
            t.center().x - size.x / 2.0,
            t.bottom() - size.y - 60.0,
        ));
    }
    let x = t.center().x - size.x / 2.0;
    if t.bottom() + GAP + size.y <= screen.bottom() - 8.0 {
        return clamp(Pos2::new(x, t.bottom() + GAP));
    }
    if t.top() - GAP - size.y >= screen.top() + 8.0 {
        return clamp(Pos2::new(x, t.top() - GAP - size.y));
    }
    let y = t.center().y - size.y / 2.0;
    if t.left() - GAP - size.x >= screen.left() + 8.0 {
        return clamp(Pos2::new(t.left() - GAP - size.x, y));
    }
    clamp(Pos2::new(t.right() + GAP, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Signals {
        Signals {
            demo: Some(1),
            ..Default::default()
        }
    }

    #[test]
    fn names_round_trip() {
        for s in Step::ALL {
            assert_eq!(Step::from_name(s.name()), Some(s));
        }
        assert_eq!(Step::from_name("nope"), None);
    }

    #[test]
    fn open_demo_and_get_map_are_passed_over_when_not_needed() {
        let none = Signals::default();
        assert_eq!(after(Step::Setup, &none), Some(Step::OpenDemo));
        let found = demo();
        assert_eq!(after(Step::Setup, &found), Some(Step::FindMoment));
        let missing = Signals {
            map_missing: true,
            ..demo()
        };
        assert_eq!(after(Step::Setup, &missing), Some(Step::GetMap));
        // Back from Find the moment skips both too.
        assert_eq!(seek(Step::GetMap, false, &found), Some(Step::Setup));
        assert_eq!(after(Step::Done, &found), None);
    }

    #[test]
    fn open_demo_is_done_when_a_demo_loads() {
        let base = Signals::default();
        assert!(!done(Step::OpenDemo, &base, &base));
        assert!(done(Step::OpenDemo, &base, &demo()));
        // Another demo while one was open counts too.
        let next = Signals {
            demo: Some(2),
            ..demo()
        };
        assert!(done(Step::OpenDemo, &demo(), &next));
    }

    #[test]
    fn find_moment_needs_the_playhead_to_move() {
        let base = Signals {
            tick: 100.0,
            ..demo()
        };
        assert!(!done(Step::FindMoment, &base, &base));
        let moved = Signals {
            tick: 164.0,
            ..base.clone()
        };
        assert!(done(Step::FindMoment, &base, &moved));
    }

    #[test]
    fn fly_needs_a_real_move_or_turn() {
        let base = demo();
        let nudge = Signals {
            cam_pos: [50.0, 0.0, 0.0],
            cam_yaw: 5.0,
            ..base.clone()
        };
        assert!(!done(Step::Fly, &base, &nudge));
        let flown = Signals {
            cam_pos: [150.0, 150.0, 0.0],
            ..base.clone()
        };
        assert!(done(Step::Fly, &base, &flown));
        // Turning across ±180 is a small turn, not 350°.
        let wrap = Signals {
            cam_yaw: 175.0,
            ..base.clone()
        };
        let back = Signals {
            cam_yaw: -175.0,
            ..base.clone()
        };
        assert!(!done(Step::Fly, &wrap, &back));
        let turned = Signals {
            cam_pitch: 25.0,
            ..base.clone()
        };
        assert!(done(Step::Fly, &base, &turned));
    }

    #[test]
    fn place_keys_needs_a_new_key_and_a_path_of_two() {
        let base = Signals { keys: 0, ..demo() };
        let one = Signals {
            keys: 1,
            most_keys: 1,
            ..demo()
        };
        assert!(!done(Step::PlaceKeys, &base, &one));
        let two = Signals {
            keys: 2,
            most_keys: 2,
            ..demo()
        };
        assert!(done(Step::PlaceKeys, &base, &two));
        // A project that already had a long path needs a new key.
        assert!(!done(Step::PlaceKeys, &two, &two));
    }

    #[test]
    fn manual_steps_wait_for_next() {
        let s = Signals {
            render_workspace: true,
            path_playing: true,
            ..demo()
        };
        for step in [Step::Setup, Step::Record, Step::Done] {
            assert!(!done(step, &Signals::default(), &s), "{step:?}");
        }
        assert!(done(Step::Preview, &Signals::default(), &s));
    }

    #[test]
    fn record_points_at_the_footer_in_the_render_workspace() {
        let edit = demo();
        assert_eq!(anchor_for(Step::Record, &edit), Some(Anchor::RenderButton));
        let render = Signals {
            render_workspace: true,
            ..demo()
        };
        assert_eq!(
            anchor_for(Step::Record, &render),
            Some(Anchor::RenderFooter)
        );
        let start = Signals {
            start_screen: true,
            ..Default::default()
        };
        assert_eq!(
            anchor_for(Step::OpenDemo, &start),
            Some(Anchor::StartOpenDemo)
        );
        assert_eq!(anchor_for(Step::Setup, &edit), None);
    }

    #[test]
    fn texts_name_the_keys_as_bound() {
        let mut b = Bindings::default();
        let s = Signals::default();
        assert!(body(Step::PlaceKeys, &s, &b).contains("Add key (or K)"));
        assert!(body(Step::Preview, &s, &b).contains("Path (or Tab)"));
        b.actions.retain(|(a, _)| *a != Action::AddKeyframe);
        assert!(body(Step::PlaceKeys, &s, &b).contains("press Add key. "));
    }

    #[test]
    fn the_card_stays_on_screen() {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 720.0));
        let size = vec2(330.0, 170.0);
        let inside = |p: Pos2| screen.contains_rect(Rect::from_min_size(p, size));
        // A toolbar button near the top-left: below it.
        let b = Rect::from_min_size(Pos2::new(4.0, 30.0), vec2(80.0, 28.0));
        let p = card_pos(screen, Some(b), size);
        assert!(inside(p) && p.y > b.bottom());
        // The ruler near the bottom, full width: above it.
        let r = Rect::from_min_size(Pos2::new(0.0, 600.0), vec2(1280.0, 40.0));
        let p = card_pos(screen, Some(r), size);
        assert!(inside(p) && p.y + size.y < r.top());
        // The viewport: inside, near its bottom.
        let v = Rect::from_min_max(Pos2::new(250.0, 60.0), Pos2::new(1000.0, 560.0));
        let p = card_pos(screen, Some(v), size);
        assert!(inside(p) && v.contains_rect(Rect::from_min_size(p, size)));
        // No target: centred.
        assert!(inside(card_pos(screen, None, size)));
    }
}
