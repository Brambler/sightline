//! The timeline panel (UI Phase 3): the transport, then a ruler and one
//! track per camera path, all on one tick axis that zooms and pans.
//!
//! - The view is a tick span inside the demo (`TimelineView`). The wheel
//!   scrolls tracks; Alt+wheel, Ctrl+wheel or pinch zoom. Shift+wheel or a sideways
//!   scroll pans. Fit demo, Fit round and Fit path frame those spans. When
//!   the playhead moves out of the view (playing, jumping to a round), the
//!   view pages along.
//! - The ruler shows round spans and numbers, freeze-time ends, kill
//!   markers (hover lists the kills, click jumps) and a time grid. Click or
//!   drag on it to scrub.
//! - Each path's track shows its span and keys. Click a track to make its
//!   path active; click a key to select it and go to it. Ctrl+click adds a
//!   key to the selection or takes it out, Shift+click selects the keys from
//!   the active one to the clicked one, and a click on empty space clears the
//!   selection. Drag empty track space to box-select the keys in its tick
//!   range on that path (Ctrl or Shift adds); middle-drag pans, as does a
//!   sideways scroll. The active key is orange, the others amber.
//! - Drag a selected key to move the whole selection in time (a key outside
//!   it becomes the selection first; select all and drag shifts the path):
//!   whole ticks, the group stopping at the demo's ends, never two keys on
//!   one tick. Every frame retimes from the keys as the drag found them
//!   (`editor::KeySnapshot`, `retime`), so a refused tick (the selected
//!   diamonds turn red) costs nothing: the keys snap back to where the drag
//!   began and follow again once the pointer reaches a free tick. With two or more selected, a bracket along the top of the
//!   track spans them; drag a handle to stretch the selection about the
//!   other end (each key to the nearest tick, `editor::stretched`).
//!   `editor::settle_history` commits a drag as one undo step once the
//!   button is released.
//! - Right-click a key for Go to, Set from view, Copy, Paste, Delete (the
//!   whole selection), Move path to playhead and Duplicate path; empty track
//!   space for Add key at playhead, Paste, Fit path, Move path to playhead
//!   and Duplicate path. Paste lands at the playhead, not the click, and
//!   Copy, Paste and Duplicate act on the next frame (`Invoke`, like the
//!   keys, so the shortcuts and the menus share one path).
//! - A path's triangle expands its Position, Rotation and FOV lanes. Each
//!   shows its value at the playhead and has a key navigator; Rotation
//!   draws its pitch and yaw curves and FOV its curve, with the same
//!   `PathEvaluator` the path camera uses.
//! - Each POV shot has a track below the paths: a bar in the player's team
//!   colour and a red tick where they die. Click the bar to select the shot
//!   and go to its start; drag an end to trim it, the middle to move it
//!   (whole ticks, never past the death or before the spawn, through
//!   `editor::edit_shot`). Right-click it for Go to start/end and Delete.
//! - Right-click empty track space for Add POV shot (players alive at the
//!   playhead), and a kill marker for POV of this kill.

use bevy::prelude::MessageWriter;
use bevy_egui::egui;
use egui::{
    Align2, Color32, CursorIcon, FontId, PointerButton, Pos2, Rect, RichText, Sense, Stroke,
    UiBuilder, vec2,
};
use sightline_core::names::PlayerNames;
use sightline_core::{CamPose, PathEvaluator, PovShot, Tick, TickRate};
use sightline_demo::{KillEvent, Player, RoundSpan, Timeline};

use crate::bindings::{Action, Bindings};
use crate::camera::FlyCam;
use crate::editor::{self, Invoke};
use crate::onboarding;
use crate::playback::Playback;
use crate::project::Row;
use crate::theme;
use crate::ui::schedule::Item;
use crate::ui::{Editor, round_at, shot_player_name, transport, with_chord};

/// Width of the name column left of the tracks.
const NAME_W: f32 = 220.0;
/// Space kept free at either end of the axis so end keys aren't cut.
const AXIS_PAD_LEFT: f32 = 6.0;
const AXIS_PAD_RIGHT: f32 = 12.0;
/// Ruler height. From the top: round numbers, freeze-end ticks, kill
/// markers, then the time grid's labels.
const RULER_H: f32 = 50.0;
const TRACK_H: f32 = 24.0;
const LANE_H: f32 = 24.0;
/// Without a height set by dragging the timeline's top edge, the tracks
/// scroll past this height (the scroll bar, or the wheel).
const TRACKS_MAX: f32 = 168.0;
const KEY_SIZE: f32 = 5.0;
const LANE_KEY_SIZE: f32 = 4.0;
/// Centre of the kill-marker row, from the ruler's top.
const KILL_Y: f32 = 29.0;
const KILL_SIZE: f32 = 3.0;
/// Kills listed in one marker's hover text before "and N more".
const KILL_TIPS: usize = 6;
/// The narrowest view, in seconds.
const MIN_SPAN_SECONDS: f64 = 0.5;
/// Fit round and Fit path leave this share of the span free at each end.
const FIT_PAD: f64 = 0.06;
/// Time-grid labels are at least this many points apart.
const GRID_POINTS: f32 = 90.0;
/// Seconds between grid labels, smallest first.
const GRID_STEPS: [f64; 14] = [
    0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1200.0,
];
/// Zoom per point of wheel scroll (e^(-k·dy)).
const ZOOM_PER_POINT: f64 = 0.004;
/// Smallest value range a lane curve is stretched to (degrees).
const CURVE_MIN_RANGE: f64 = 10.0;
/// Points between curve samples.
const CURVE_STEP: f32 = 2.0;

/// The tick axis shared by the ruler and every track: `range` maps onto
/// `x0..x1`. Unclamped both ways; painters clip to their row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Axis {
    pub range: (f64, f64),
    pub x0: f32,
    pub x1: f32,
}

impl Axis {
    pub fn x(&self, tick: f64) -> f32 {
        let span = (self.range.1 - self.range.0).max(1e-9);
        self.x0 + (self.x1 - self.x0) * ((tick - self.range.0) / span) as f32
    }

    pub fn tick(&self, x: f32) -> f64 {
        let w = (self.x1 - self.x0).max(1e-6);
        self.range.0 + (self.range.1 - self.range.0) * f64::from((x - self.x0) / w)
    }

    pub fn ticks_per_point(&self) -> f64 {
        (self.range.1 - self.range.0) / f64::from((self.x1 - self.x0).max(1e-6))
    }

    /// The marker nearest to `x` within `radius` points.
    pub fn hit(&self, x: f32, ticks: &[f64], radius: f32) -> Option<usize> {
        ticks
            .iter()
            .enumerate()
            .map(|(i, &t)| (i, (self.x(t) - x).abs()))
            .filter(|&(_, d)| d <= radius)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    }

    /// Every marker within `radius` points of `x`, in marker order.
    pub fn near(&self, x: f32, ticks: &[f64], radius: f32) -> Vec<usize> {
        ticks
            .iter()
            .enumerate()
            .filter(|&(_, &t)| (self.x(t) - x).abs() <= radius)
            .map(|(i, _)| i)
            .collect()
    }
}

/// `range` kept inside `full` and at least `min_span` wide (or the whole
/// of `full` when that is narrower). The width is kept when it fits.
pub fn clamp_view((a, b): (f64, f64), full: (f64, f64), min_span: f64) -> (f64, f64) {
    let whole = (full.1 - full.0).max(0.0);
    let span = (b - a).max(min_span.min(whole)).min(whole);
    let a = a.clamp(full.0, full.1 - span);
    (a, a + span)
}

/// Zoom by `factor` (below 1 zooms in) keeping `anchor` at the same place
/// on screen. The wheel uses [`zoom_at`]; this is its still-view case.
#[cfg(test)]
pub fn zoom_about(
    range: (f64, f64),
    anchor: f64,
    factor: f64,
    full: (f64, f64),
    min_span: f64,
) -> (f64, f64) {
    let old = range.1 - range.0;
    let at = if old > 0.0 {
        ((anchor - range.0) / old).clamp(0.0, 1.0)
    } else {
        0.5
    };
    zoom_at(range, anchor, at, factor, full, min_span)
}

/// Zoom `range`'s span by `factor`, putting `anchor` at `at` (0 left edge,
/// 1 right edge).
pub fn zoom_at(
    range: (f64, f64),
    anchor: f64,
    at: f64,
    factor: f64,
    full: (f64, f64),
    min_span: f64,
) -> (f64, f64) {
    let whole = (full.1 - full.0).max(0.0);
    let span = ((range.1 - range.0) * factor).clamp(min_span.min(whole), whole);
    let a = anchor - at.clamp(0.0, 1.0) * span;
    clamp_view((a, a + span), full, min_span)
}

/// Pan by `dt` ticks, stopping at the demo's ends.
pub fn pan_by(range: (f64, f64), dt: f64, full: (f64, f64)) -> (f64, f64) {
    clamp_view((range.0 + dt, range.1 + dt), full, 0.0)
}

/// The view after the playhead moved to `tick`: unchanged while the tick
/// is in view, else paged so the playhead sits a tenth of the way in.
pub fn follow(range: (f64, f64), tick: f64, full: (f64, f64)) -> (f64, f64) {
    if (range.0..=range.1).contains(&tick) {
        return range;
    }
    let span = range.1 - range.0;
    clamp_view((tick - span * 0.1, tick + span * 0.9), full, 0.0)
}

/// A view framing `a..b` with a margin at each end.
pub fn fit(a: f64, b: f64, full: (f64, f64), min_span: f64) -> (f64, f64) {
    let pad = (b - a).max(0.0) * FIT_PAD;
    let span = ((b - a) + 2.0 * pad).max(min_span);
    let mid = (a + b) / 2.0;
    clamp_view((mid - span / 2.0, mid + span / 2.0), full, min_span)
}

/// Where a dragged key lands: the pointer's tick less where on the key it
/// was grabbed, rounded to a whole tick, inside the demo.
pub fn drag_tick(pointer: f64, offset: f64, full: (f64, f64)) -> f64 {
    (pointer - offset)
        .round()
        .clamp(full.0.ceil(), full.1.floor().max(full.0.ceil()))
}

/// Seconds between time-grid labels at `seconds_per_point`.
pub fn grid_step(seconds_per_point: f64, min_points: f32) -> f64 {
    GRID_STEPS
        .iter()
        .copied()
        .find(|s| s / seconds_per_point.max(1e-12) >= f64::from(min_points))
        .unwrap_or(3600.0)
}

/// A grid label: `m:ss`, or `m:ss.s` when the step is under a second.
pub fn clock(seconds: f64, step: f64) -> String {
    let s = seconds.max(0.0);
    if step < 1.0 {
        let t = (s * 10.0).round() as i64;
        format!("{}:{:02}.{}", t / 600, (t / 10) % 60, t % 10)
    } else {
        let t = s.round() as i64;
        format!("{}:{:02}", t / 60, t % 60)
    }
}

/// `next` moved by whole turns to be within 180° of `prev`, so a yaw curve
/// doesn't jump at ±180°.
pub fn unwrap_deg(prev: f64, next: f64) -> f64 {
    next - 360.0 * ((next - prev) / 360.0).round()
}

/// One lane under an expanded path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Position,
    Rotation,
    Fov,
}

impl Lane {
    pub const ALL: [Self; 3] = [Self::Position, Self::Rotation, Self::Fov];

    pub fn label(self) -> &'static str {
        match self {
            Self::Position => "Position",
            Self::Rotation => "Rotation",
            Self::Fov => "FOV",
        }
    }

    /// The lane's value at the playhead (`None`: outside the path).
    pub fn value(self, pose: Option<&CamPose>) -> String {
        let Some(p) = pose else {
            return "–".to_owned();
        };
        match self {
            Self::Position => format!("{:.0}  {:.0}  {:.0}", p.pos[0], p.pos[1], p.pos[2]),
            Self::Rotation => {
                let a = p.game_angles();
                format!("{:.0}°  {:.0}°  {:.0}°", a.pitch, a.yaw, a.roll)
            }
            Self::Fov => format!("{:.1}°", p.fov),
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Self::Position => "Position at the playhead: X, Y, Z in Source units",
            Self::Rotation => {
                "Angles at the playhead: pitch, yaw, roll. The curves are yaw (bright) and pitch"
            }
            Self::Fov => "Field of view at the playhead, and its curve",
        }
    }
}

/// The shortest timeline a drag of its top edge leaves: the transport, the
/// ruler and one track.
pub const MIN_HEIGHT: f32 = 172.0;
/// The tallest, as a share of the window's height.
pub const MAX_SHARE: f32 = 0.8;

/// The timeline's height from `settings.ron` (`timeline_height`) for a
/// window `window` points tall: `None` (fit the content, as before 0.1.7)
/// for none or a value that isn't a number, else clamped so the transport
/// and ruler always show and the viewport keeps a fifth of the window.
pub fn clamp_height(saved: Option<f32>, window: f32) -> Option<f32> {
    let h = saved.filter(|h| h.is_finite())?;
    let max = (window * MAX_SHARE).max(MIN_HEIGHT);
    Some(h.clamp(MIN_HEIGHT, max))
}

/// Last frame's tracks, for the wheel over the names column.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TracksScroll {
    names: Rect,
    offset: f32,
    max: f32,
}

/// Where the wheel acts over the timeline (`wheel_zone`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WheelZone {
    /// Over the names column: up/down scrolls the tracks.
    Names,
    /// Over the ruler and tracks: there is a time under the pointer.
    Tracks,
    Outside,
}

/// Which zone `p` is in: names and Fit controls or the ruler and tracks.
/// Both pan and scroll alike, but only the latter has a time under the pointer.
fn wheel_zone(p: Pos2, area: Rect, names: Option<Rect>) -> WheelZone {
    if names.is_some_and(|n| n.contains(p)) {
        WheelZone::Names
    } else if area.contains(p) {
        WheelZone::Tracks
    } else {
        WheelZone::Outside
    }
}

/// The tracks' scroll position after a wheel step of `dy` points (positive
/// = content down, as egui's scroll delta), kept within `0..=max`.
fn scrolled(offset: f32, dy: f32, max: f32) -> f32 {
    (offset - dy).clamp(0.0, max.max(0.0))
}

/// The timeline's own state: the view, which paths are expanded and what
/// the pointer is doing.
#[derive(Default)]
pub struct TimelineView {
    /// The visible ticks; `None` shows the whole demo.
    range: Option<(f64, f64)>,
    /// The demo's tick range the view was made for.
    full: (f64, f64),
    /// Expanded paths, by index.
    expanded: Vec<bool>,
    drag: Option<KeyDrag>,
    /// A box being dragged over empty track space.
    boxsel: Option<BoxSel>,
    /// The target of the open right-click menu.
    menu: Option<MenuTarget>,
    /// A POV shot being dragged.
    shot_drag: Option<ShotGrab>,
    /// Keep rows under the pointer until a retiming gesture ends.
    drag_order: Option<Vec<Row>>,
    /// The shot whose bar was right-clicked (`None`: empty space).
    shot_menu: Option<usize>,
    /// Match events are opt-in; hidden markers must not intercept scrubbing.
    show_kills: bool,
    /// The kill marker that was right-clicked (`None`: elsewhere).
    kill_menu: Option<usize>,
    /// The playhead last frame, to page the view only when it moves.
    last_tick: Option<f64>,
    /// Last frame's timeline area and axis, for the wheel.
    last: Option<(Rect, Axis)>,
    /// Last frame's names column, scroll offset and vertical limit.
    tracks: Option<TracksScroll>,
    /// Keep the last wheel event's Alt state while egui smooths that notch.
    wheel_alt: bool,
    /// A scroll position for the tracks to take next frame.
    scroll_to: Option<f32>,
    /// The selection the tracks last revealed.
    last_selected: Option<Item>,
    /// A zoom or Fit easing in: the range shown when it started, and when
    /// (egui time, seconds).
    ease: Option<((f64, f64), f64)>,
    /// The range drawn this frame: `range()`, or on its way there.
    shown: Option<(f64, f64)>,
    /// Each path's key ticks last frame, to spot a key being added.
    last_keys: Vec<Vec<f64>>,
    /// The key that was just added (path, tick) and when, for its pop.
    pop: Option<(usize, f64, f64)>,
}

/// How long a Fit takes to ease in, in seconds (the wheel zooms directly).
pub const ZOOM_TIME: f64 = 0.18;
/// How long a new key's diamond takes to pop in, in seconds.
pub const POP_TIME: f64 = 0.25;

/// A box-select drag: the row it began on and the pointer's x at each end.
#[derive(Clone, Copy, Debug)]
struct BoxSel {
    /// The row's response id: only that row's drag moves the box.
    row: egui::Id,
    path: usize,
    from: f32,
    to: f32,
    /// Ctrl or Shift was held at the start: add to the selection.
    add: bool,
}

/// The keys of `ticks` inside the box between ticks `a` and `b` (either way
/// round, ends included). Only the horizontal extent counts.
pub fn box_hit(ticks: &[f64], a: f64, b: f64) -> Vec<usize> {
    let (lo, hi) = (a.min(b), a.max(b));
    ticks
        .iter()
        .enumerate()
        .filter(|(_, t)| **t >= lo && **t <= hi)
        .map(|(i, _)| i)
        .collect()
}

/// A drag on a path's keys. Every frame it retimes from `snap`, the keys as
/// they were when the drag began, so a refused tick costs nothing: the keys
/// snap back to where the drag began until the pointer reaches a free tick.
#[derive(Clone, Debug)]
struct KeyDrag {
    path: usize,
    mode: DragMode,
    snap: editor::KeySnapshot,
    /// The last frame's change was refused (two keys on one tick): the
    /// selected diamonds show red meanwhile.
    refused: bool,
}

#[derive(Clone, Copy, Debug)]
enum DragMode {
    /// Move every selected key. `grabbed` is the pressed key's tick and
    /// `offset` the pointer's tick less it.
    Move { grabbed: i64, offset: f64 },
    /// Stretch the selection by one end of its bracket (`right`: the last
    /// key moves, else the first), the other end staying put. `offset` is
    /// the pointer's tick less the end's.
    Stretch { right: bool, offset: f64 },
}

/// Height of the bracket's strip at the top of a track, in points.
const BRACKET_H: f32 = 11.0;
/// How near (in points) the pointer must be to a bracket's end to take it.
const BRACKET_REACH: f32 = 6.0;

/// Which end of the bracket between x `first` and `last` the pointer at `x`
/// takes (`Some(true)` the right one), the nearer when both are in reach.
pub fn bracket_end(first: f32, last: f32, x: f32) -> Option<bool> {
    let (l, r) = ((x - first).abs(), (x - last).abs());
    if l.min(r) > BRACKET_REACH {
        None
    } else {
        Some(r < l)
    }
}

/// The ticks the bracket spans: the first and last selected key of the
/// active path, when two or more are selected and they differ.
fn bracket_ticks(ed: &Editor, path: usize) -> Option<(i64, i64)> {
    if ed.sel.path != path || ed.sel.shot.is_some() || ed.sel.count() < 2 {
        return None;
    }
    let t = ed.sel.selected_ticks(&ed.doc);
    let (a, b) = (*t.first()?, *t.last()?);
    (a < b).then_some((a, b))
}

/// The tick a stretch's moving end goes to: the pointer's, rounded, no
/// closer than a tick to the fixed end and inside the demo. With keys past
/// the demo the demo wins and the end can reach or pass the fixed one;
/// `editor::stretch` refuses that.
pub fn stretch_end(pointer: f64, offset: f64, fixed: i64, right: bool, full: (f64, f64)) -> i64 {
    let t = (pointer - offset).round() as i64;
    if right {
        t.max(fixed.saturating_add(1)).min(full.1.floor() as i64)
    } else {
        t.min(fixed.saturating_sub(1)).max(full.0.ceil() as i64)
    }
}

#[derive(Clone, Copy, Debug)]
struct MenuTarget {
    path: usize,
    key: Option<usize>,
}

/// Which part of a shot's bar was grabbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShotPart {
    Start,
    End,
    Body,
}

#[derive(Clone, Copy, Debug)]
struct ShotGrab {
    shot: usize,
    part: ShotPart,
    /// Pointer tick less the grabbed tick (the end for `End`, else the
    /// start).
    offset: f64,
}

/// Bar height of a POV shot's track.
const SHOT_BAR_H: f32 = 12.0;
/// How close to a bar's end (in points) a press trims instead of moving.
const SHOT_EDGE: f32 = 5.0;

/// The "Add POV shot" menu's choices this frame (players with a SteamID
/// alive at the playhead) and what the menus picked.
#[derive(Default)]
struct PovMenu {
    players: Vec<(String, u64)>,
    /// A player picked for a shot from the playhead, and whether it follows
    /// them (over the shoulder) rather than looking through their eyes.
    picked: Option<(u64, bool)>,
    /// A kill picked for a shot of the killer, and whether it follows them.
    kill: Option<(usize, bool)>,
    /// A kill picked for an impact shot of its victim.
    impact: Option<usize>,
    /// The + Add menu asked for a key at the playhead.
    add_key: bool,
    /// The + Add menu asked for a new, empty camera path.
    new_path: bool,
}

impl PovMenu {
    fn new(tl: &Timeline, tick: Tick, names: &PlayerNames) -> Self {
        let mut poses = Vec::new();
        tl.players_at(tick, &mut poses);
        let players = poses
            .iter()
            .filter(|p| p.alive)
            .filter_map(|p| {
                let pl = tl.players.get(usize::from(p.player))?;
                let shown = crate::names::editor_name(&tl.players, Some(p.player), names);
                Some((shown, pl.steamid?))
            })
            .collect();
        Self {
            players,
            ..Self::default()
        }
    }

    /// The ruler's + Add menu: everything that can go on the timeline.
    fn add_menu(&mut self, ui: &mut egui::Ui, key_chord: &str) {
        ui.weak("At the playhead:");
        if ui
            .button(with_chord("Camera key", key_chord))
            .on_hover_text(
                "A key on the active path from the current view; starts a path if there is none",
            )
            .clicked()
        {
            self.add_key = true;
            ui.close();
        }
        if ui
            .button("New camera path")
            .on_hover_text("An empty camera path; add keys with the camera")
            .clicked()
        {
            self.new_path = true;
            ui.close();
        }
        ui.separator();
        self.show(ui);
        ui.separator();
        ui.weak(
            "A follow shot is a third-person camera on a player.
             Pick its framing in the shot's Camera card.",
        );
    }

    /// The "Add POV shot" and "Add follow shot" submenus.
    fn show(&mut self, ui: &mut egui::Ui) {
        let Self {
            players, picked, ..
        } = self;
        for (follow, label, how) in [
            (false, "Add POV shot", "A shot through this player's eyes"),
            (
                true,
                "Add follow shot",
                "A third-person camera that follows this player, over the shoulder at first",
            ),
        ] {
            ui.menu_button(label, |ui| {
                if players.is_empty() {
                    ui.weak("No player with a SteamID is alive at the playhead.");
                }
                for (name, id) in players.iter() {
                    if ui
                        .button(name)
                        .on_hover_text(format!(
                            "{how} from the playhead, {} s or until they die.",
                            editor::SHOT_SECONDS
                        ))
                        .clicked()
                    {
                        *picked = Some((*id, follow));
                        ui.close();
                    }
                }
            });
        }
    }
}

impl TimelineView {
    fn range(&self) -> (f64, f64) {
        self.range.unwrap_or(self.full)
    }

    /// Change the target range. An easing in progress carries on towards it.
    fn set(&mut self, r: (f64, f64)) {
        self.range = Some(r);
    }

    /// Change the range at once, ending any easing (drag-pan).
    fn jump(&mut self, r: (f64, f64)) {
        self.range = Some(r);
        self.ease = None;
        self.shown = None;
    }

    /// Ease from what is shown to `r` (`None`: the whole demo), over
    /// [`ZOOM_TIME`], or at once with Reduce motion.
    fn ease_to(&mut self, r: Option<(f64, f64)>, now: f64, motion: bool) {
        let from = self.shown();
        self.range = r;
        self.ease = (motion && from != self.range()).then_some((from, now));
    }

    /// The range drawn this frame.
    fn shown(&self) -> (f64, f64) {
        self.shown.unwrap_or_else(|| self.range())
    }

    /// Work out this frame's shown range. True while it is still easing.
    fn step(&mut self, now: f64) -> bool {
        let to = self.range();
        let shown = self.ease.and_then(|(from, start)| {
            let p = crate::camera::progress(now - start, ZOOM_TIME)?;
            let t = f64::from(egui::emath::easing::cubic_out(p));
            Some((from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t))
        });
        if shown.is_none() {
            self.ease = None;
        }
        self.shown = shown;
        shown.is_some()
    }

    /// Spot a key added since last frame (K, Add key, the context menu) and
    /// start its pop.
    fn watch_keys(&mut self, keys: Vec<Vec<f64>>, now: f64, motion: bool) {
        if let Some((path, tick)) = crate::path_view::added_key(&self.last_keys, &keys) {
            self.pop = motion.then_some((path, tick, now));
        }
        self.last_keys = keys;
    }

    /// The size of key `tick` on path `path`, as a multiple of its normal
    /// size: it springs up from nothing (with a little overshoot) when it
    /// was just added.
    fn key_scale(&self, path: usize, tick: f64, now: f64) -> f32 {
        match self.pop {
            Some((p, t, start)) if p == path && t == tick => {
                crate::camera::progress(now - start, POP_TIME)
                    .map_or(1.0, |p| egui::emath::easing::back_out(p).max(0.0))
            }
            _ => 1.0,
        }
    }

    fn expanded(&self, i: usize) -> bool {
        self.expanded.get(i).copied().unwrap_or(false)
    }

    fn toggle(&mut self, i: usize) {
        if self.expanded.len() <= i {
            self.expanded.resize(i + 1, false);
        }
        self.expanded[i] = !self.expanded[i];
    }

    /// Start over for a new demo.
    fn sync(&mut self, full: (f64, f64)) {
        if self.full != full {
            *self = Self {
                full,
                ..Self::default()
            };
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn timeline_panel(
    ui: &mut egui::Ui,
    tl: Option<&Timeline>,
    playback: &mut Playback,
    bindings: &Bindings,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
    cam: &FlyCam,
    view: &mut TimelineView,
    fill: bool,
) {
    ui.add_space(4.0);
    let Some((tl, (lo, hi))) = tl.and_then(|t| Some((t, t.tick_range()?))) else {
        ui.weak("Timeline: load a demo to scrub.");
        ui.add_space(4.0);
        return;
    };
    transport(ui, tl, (lo, hi), playback, bindings, invoke, ed);
    ui.add_space(4.0);

    let rate = tl.tick_rate();
    let full = (lo.0, hi.0);
    let min_span = rate.ticks_in(MIN_SPAN_SECONDS);
    view.sync(full);
    let now = ui.input(|i| i.time);
    let keys = ed
        .doc
        .paths
        .iter()
        .map(|p| p.keys().iter().map(|k| k.tick.0).collect())
        .collect();
    view.watch_keys(keys, now, theme::motion(ui.ctx()));
    if view
        .drag
        .as_ref()
        .is_some_and(|d| d.path >= ed.doc.paths.len())
    {
        view.drag = None;
    }
    if view.shot_drag.is_some_and(|d| d.shot >= ed.doc.shots.len()) {
        view.shot_drag = None;
    }
    wheel(ui, view, full, min_span);
    let tick = playback.tick.0;
    let mut pov = PovMenu::new(tl, playback.tick, &ed.doc.names);
    // A picture's ticks don't page the user's timeline: the playhead comes back.
    if view.last_tick != Some(tick)
        && view.drag.is_none()
        && view.shot_drag.is_none()
        && !crate::remote::shoot::drawing()
    {
        if let Some(r) = view.range {
            view.set(follow(r, tick, full));
        }
        view.last_tick = Some(tick);
    }
    if let Some(r) = view.range {
        view.set(clamp_view(r, full, min_span));
    }

    let top = ui.cursor().min.y;
    let key_chord = bindings.chords_label(Action::AddKeyframe);
    let axis = ruler(
        ui, tl, rate, full, min_span, playback, ed, view, &mut pov, &key_chord,
    );
    let grid = grid_lines(&axis, rate, lo.0);

    ui.spacing_mut().item_spacing.y = 1.0;
    // A selection made anywhere else scrolls its track into view once,
    // opening its folder if it is collapsed.
    let selected = Item::selected(&ed.sel);
    let reveal = view.last_selected.replace(selected) != Some(selected);
    if reveal
        && let Some(id) = ed.doc.id_of(selected)
        && let Some(f) = ed.doc.slot_of(id).and_then(|s| s.folder)
    {
        ed.project.collapsed.remove(&f);
    }
    let mut area = egui::ScrollArea::vertical()
        .id_salt("timeline-tracks")
        .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR);
    area = match fill {
        // A height set by dragging the top edge: the tracks take the rest.
        true => area
            .max_height(ui.available_height().max(TRACK_H))
            .auto_shrink([false, false]),
        false => area.max_height(TRACKS_MAX).auto_shrink([false, true]),
    };
    if let Some(y) = view.scroll_to.take() {
        area = area.vertical_scroll_offset(y.max(0.0));
    }
    let shown = area.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        let order = view.drag_order.take().unwrap_or_else(|| ed.doc.rows());
        if order.is_empty() {
            empty_track(ui, &axis, &grid, full, bindings, playback, view, &mut pov);
        }
        let counts = (ed.doc.paths.len(), ed.doc.shots.len());
        for &row in &order {
            let item = match row {
                Row::Folder { id, len } => {
                    folder_track(ui, &axis, &grid, full, playback, ed, view, id, len);
                    continue;
                }
                Row::Item {
                    folder: Some(f), ..
                } if ed.project.collapsed.contains(&f) => {
                    continue;
                }
                Row::Item { item, .. } => item,
            };
            let before = ui.cursor().min.y;
            match item {
                Item::Path(i) if i < counts.0 => path_track(
                    ui, &axis, &grid, rate, full, i, bindings, playback, invoke, ed, cam, view,
                    &mut pov,
                ),
                Item::Shot(i) if i < counts.1 => shot_track(
                    ui, &axis, &grid, tl, full, i, bindings, playback, ed, view, &mut pov,
                ),
                _ => continue,
            }
            if reveal && item == selected {
                let rows = ui.max_rect().x_range();
                let ys = egui::Rangef::new(before, ui.cursor().min.y.max(before + 1.0));
                ui.scroll_to_rect(Rect::from_x_y_ranges(rows, ys), None);
            }
            // A menu can change indices. Rebuild on the next pass rather
            // than giving a stale row the next item's input.
            if counts != (ed.doc.paths.len(), ed.doc.shots.len()) {
                break;
            }
        }
        if view.drag.is_some() || view.shot_drag.is_some() {
            view.drag_order = Some(order);
        }
    });
    view.tracks = Some(TracksScroll {
        names: Rect::from_min_max(
            Pos2::new(shown.inner_rect.left(), top),
            Pos2::new(shown.inner_rect.left() + NAME_W, shown.inner_rect.bottom()),
        ),
        offset: shown.state.offset.y,
        max: (shown.content_size.y - shown.inner_rect.height()).max(0.0),
    });
    if pov.new_path {
        editor::new_path(&mut ed.doc, &mut ed.sel);
    }
    if pov.add_key {
        invoke.write(Invoke(Action::AddKeyframe));
    }
    if let Some((id, follow)) = pov.picked {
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
    if let Some(k) = pov.impact {
        ed.impacts.ask(k);
    }
    if let Some((k, follow)) = pov.kill {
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
    let area = Rect::from_min_max(
        Pos2::new(axis.x0 - AXIS_PAD_LEFT, top),
        Pos2::new(axis.x1 + AXIS_PAD_RIGHT, ui.cursor().min.y),
    );
    view.last = Some((area, axis));
    ui.add_space(4.0);
}

/// egui already maps Shift+wheel to X and Ctrl+wheel/pinch to zoom. Route
/// only the vertical component here; never change modes at a scroll limit.
fn wheel(ui: &egui::Ui, view: &mut TimelineView, full: (f64, f64), min_span: f64) {
    let Some((area, axis)) = view.last else {
        return;
    };
    let (pointer, scroll, zoom) = ui.input(|i| {
        if let Some(alt) = i.events.iter().rev().find_map(|event| match event {
            egui::Event::MouseWheel { modifiers, .. } => Some(modifiers.alt),
            _ => None,
        }) {
            view.wheel_alt = alt;
        }
        (i.pointer.hover_pos(), i.smooth_scroll_delta, i.zoom_delta())
    });
    let Some(p) = pointer else {
        return;
    };
    let zone = wheel_zone(p, area, view.tracks.map(|t| t.names));
    // Only when nothing (a popup, a window) is over the timeline.
    if zone == WheelZone::Outside || ui.ctx().layer_id_at(p) != Some(ui.layer_id()) {
        return;
    }
    let mut factor = 1.0;
    if view.wheel_alt {
        factor = (-f64::from(scroll.y) * ZOOM_PER_POINT).exp();
    } else if let Some(t) = view.tracks
        && scroll.y != 0.0
    {
        let y = scrolled(t.offset, scroll.y, t.max);
        if y != t.offset {
            view.scroll_to = Some(y);
        }
    }
    if (zoom - 1.0).abs() > f32::EPSILON {
        factor /= f64::from(zoom);
    }
    let zooming = (factor - 1.0).abs() > 1e-9;
    // egui spreads each wheel step over about 0.15 s, so the view follows it
    // directly. An easing of its own would start over on every frame of that
    // and hold the view still until the wheel stops. Zooming takes over from
    // what is drawn, also while a Fit still eases in.
    let old = if zooming { view.shown() } else { view.range() };
    let mut r = old;
    if zooming && axis.x1 > axis.x0 {
        // Keep the visible tick under the pointer.
        // The names have no time coordinate, so zoom around the view centre.
        let x = if zone == WheelZone::Names {
            f32::midpoint(axis.x0, axis.x1)
        } else {
            p.x.clamp(axis.x0, axis.x1)
        };
        let at = f64::from((x - axis.x0) / (axis.x1 - axis.x0).max(1.0));
        r = zoom_at(r, axis.tick(x), at, factor, full, min_span);
    }
    if scroll.x != 0.0 {
        r = pan_by(r, -f64::from(scroll.x) * axis.ticks_per_point(), full);
    }
    if r != old {
        view.jump(r);
    }
}

/// Grid positions (ticks) and labels for the visible span.
fn grid_lines(axis: &Axis, rate: TickRate, lo: f64) -> Vec<(f64, String)> {
    let hz = rate.hz();
    let step = grid_step(axis.ticks_per_point() / hz, GRID_POINTS);
    let s0 = (axis.range.0 - lo) / hz;
    let s1 = (axis.range.1 - lo) / hz;
    let first = (s0 / step).ceil() as i64;
    let last = (s1 / step).floor() as i64;
    (first..=last.max(first.saturating_sub(1)))
        .take(200)
        .map(|k| {
            let s = k as f64 * step;
            (lo + s * hz, clock(s, step))
        })
        .collect()
}

/// A timeline row: the name column (filled by `name`) and the track area,
/// which senses clicks and drags.
fn row(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    height: f32,
    name: impl FnOnce(&mut egui::Ui, Rect),
) -> (Rect, egui::Response) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (nr, _) = ui.allocate_exact_size(vec2(NAME_W, height), Sense::hover());
        let mut child = ui.new_child(
            UiBuilder::new()
                .id_salt(salt)
                .max_rect(nr.shrink2(vec2(6.0, 0.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        name(&mut child, nr);
        let (r, resp) = ui.allocate_exact_size(
            vec2(ui.available_width().max(1.0), height),
            Sense::click_and_drag(),
        );
        (r, resp)
    })
    .inner
}

fn small_button(ui: &mut egui::Ui, enabled: bool, text: &str, tip: &str) -> bool {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(12.0)).min_size(vec2(0.0, 22.0)),
    )
    .on_hover_text(tip)
    .on_disabled_hover_text(tip)
    .clicked()
}

/// The ruler with the Fit buttons and the + Add menu in its name column.
/// Returns the axis every track uses.
#[allow(clippy::too_many_arguments)]
fn ruler(
    ui: &mut egui::Ui,
    tl: &Timeline,
    rate: TickRate,
    full: (f64, f64),
    min_span: f64,
    playback: &mut Playback,
    ed: &Editor,
    view: &mut TimelineView,
    pov: &mut PovMenu,
    key_chord: &str,
) -> Axis {
    let tick = playback.tick.0;
    let round = round_at(&tl.rounds, tick).map(round_span);
    let (label, range) = match ed.sel.active_shot(&ed.doc) {
        Some(shot) => ("Shot", Some((shot.start, shot.end))),
        None => ("Path", ed.sel.active(&ed.doc).and_then(|p| p.tick_range())),
    };
    let mut fit_to = None;
    let (rect, resp) = row(ui, "tl-ruler", RULER_H, |ui, _| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
            ui.horizontal(|ui| {
                ui.menu_button(RichText::new("+ Add").size(12.0).strong(), |ui| {
                    pov.add_menu(ui, key_chord);
                })
                .response
                .on_hover_text(
                    "Add a camera key, a camera path, a POV shot or a follow shot at the playhead",
                );
                if ui
                    .checkbox(&mut view.show_kills, "Kills")
                    .on_hover_text("Show kill markers on the ruler")
                    .changed()
                {
                    view.kill_menu = None;
                }
                ui.add(egui::Label::new(RichText::new("Alt+wheel: zoom").small()).truncate())
                    .on_hover_text("Wheel: scroll tracks\nShift+wheel: pan through time\nAlt+wheel: zoom at the pointer");
            });
            ui.horizontal(|ui| {
                ui.weak("Fit");
                if small_button(ui, view.range.is_some(), "Demo", "Show the whole demo") {
                    fit_to = Some(None);
                }
                if small_button(ui, round.is_some(), "Round", "Show the playhead's round") {
                    fit_to = round.map(Some);
                }
                if small_button(ui, range.is_some(), label, "Show the selected shot or path") {
                    fit_to = range.map(|(a, b)| Some((a.0, b.0)));
                }
            });
        });
    });
    onboarding::anchor(ui.ctx(), onboarding::Anchor::Ruler, rect);
    let now = ui.input(|i| i.time);
    match fit_to {
        Some(None) => view.ease_to(None, now, theme::motion(ui.ctx())),
        Some(Some((a, b))) => {
            view.ease_to(
                Some(fit(a, b, full, min_span)),
                now,
                theme::motion(ui.ctx()),
            );
        }
        None => {}
    }
    if view.step(now) {
        ui.ctx().request_repaint();
    }
    let axis = Axis {
        range: view.shown(),
        x0: rect.left() + AXIS_PAD_LEFT,
        x1: rect.right() - AXIS_PAD_RIGHT,
    };
    RulerBar {
        axis,
        tick,
        rounds: &tl.rounds,
        kills: if view.show_kills { &tl.kills } else { &[] },
        players: &tl.players,
        names: &ed.doc.names,
        rate,
        lo: full.0,
    }
    .show(ui, rect, resp, full, playback, view, pov);
    axis
}

/// A round's span: freeze time to the next round's freeze time.
fn round_span(r: &RoundSpan) -> (f64, f64) {
    (
        f64::from(r.start_tick.unwrap_or(r.end_tick)),
        f64::from(r.official_end_tick.unwrap_or(r.end_tick)),
    )
}

/// One kill-feed line, e.g. `A killed B (ak47, headshot)`, with the
/// editor's names (`names::editor_name`), so for the UI only.
pub(crate) fn kill_line(k: &KillEvent, players: &[Player], names: &PlayerNames) -> String {
    let name = |i: Option<u16>, none: &'static str| match i {
        Some(i) if players.get(usize::from(i)).is_some() => {
            crate::names::editor_name(players, Some(i), names)
        }
        _ => none.to_owned(),
    };
    let hs = if k.headshot { ", headshot" } else { "" };
    format!(
        "{} killed {} ({}{hs})",
        name(k.attacker, "The world"),
        name(k.victim, "a player"),
        k.weapon
    )
}

struct RulerBar<'a> {
    axis: Axis,
    tick: f64,
    rounds: &'a [RoundSpan],
    kills: &'a [KillEvent],
    /// For the kill markers' hover text (names stay in the UI).
    players: &'a [Player],
    names: &'a PlayerNames,
    rate: TickRate,
    lo: f64,
}

impl RulerBar<'_> {
    #[allow(clippy::too_many_arguments)]
    fn show(
        &self,
        ui: &egui::Ui,
        rect: Rect,
        mut resp: egui::Response,
        full: (f64, f64),
        playback: &mut Playback,
        view: &mut TimelineView,
        pov: &mut PovMenu,
    ) {
        let axis = self.axis;
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);

        let band = theme::egui_rgb(theme::S2);
        let text = theme::egui_rgb(theme::MUTED);
        for (i, r) in self.rounds.iter().enumerate() {
            let (start, end) = round_span(r);
            let a = axis.x(start);
            let b = axis.x(end);
            if b < rect.left() || a > rect.right() {
                continue;
            }
            if i % 2 == 0 {
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(a, rect.top()), Pos2::new(b, rect.bottom())),
                    0.0,
                    band,
                );
            }
            if let Some(fe) = r.freeze_end_tick {
                let x = axis.x(f64::from(fe));
                painter.line_segment(
                    [
                        Pos2::new(x, rect.top() + 14.0),
                        Pos2::new(x, rect.top() + 22.0),
                    ],
                    Stroke::new(1.0, text),
                );
            }
            // The number sticks to the left edge while its round is in view.
            let left = a.max(rect.left());
            if b - left > 18.0 {
                painter.text(
                    Pos2::new(left + 3.0, rect.top() + 2.0),
                    Align2::LEFT_TOP,
                    r.num.to_string(),
                    FontId::proportional(10.0),
                    text,
                );
            }
        }

        // The time grid along the bottom.
        let grid_y = rect.bottom();
        for (t, label) in grid_lines(&axis, self.rate, self.lo) {
            let x = axis.x(t);
            painter.line_segment(
                [Pos2::new(x, grid_y - 4.0), Pos2::new(x, grid_y)],
                Stroke::new(1.0, text),
            );
            painter.text(
                Pos2::new(x + 3.0, grid_y - 1.0),
                Align2::LEFT_BOTTOM,
                label,
                FontId::proportional(10.0),
                text.gamma_multiply(0.8),
            );
        }

        // Kill markers in the attacker's team colour; a light ring for a
        // headshot.
        let outline = theme::egui_rgb(theme::S0);
        let kill_y = rect.top() + KILL_Y;
        let kill_ticks: Vec<f64> = self.kills.iter().map(|k| f64::from(k.tick)).collect();
        for (k, &t) in self.kills.iter().zip(&kill_ticks) {
            let ring = if k.headshot {
                theme::egui_rgb(theme::TEXT)
            } else {
                outline
            };
            painter.circle(
                Pos2::new(axis.x(t), kill_y),
                KILL_SIZE,
                theme::team_egui(k.attacker_team),
                Stroke::new(1.0, ring),
            );
        }
        let on_kill_row = |y: f32| (y - kill_y).abs() <= KILL_SIZE + 3.0;
        if let Some(p) = resp.hover_pos()
            && on_kill_row(p.y)
        {
            let hits = axis.near(p.x, &kill_ticks, KILL_SIZE + 2.0);
            if !hits.is_empty() {
                resp = resp.on_hover_ui_at_pointer(|ui| {
                    for &i in hits.iter().take(KILL_TIPS) {
                        ui.label(kill_line(&self.kills[i], self.players, self.names));
                    }
                    if hits.len() > KILL_TIPS {
                        ui.weak(format!("and {} more", hits.len() - KILL_TIPS));
                    }
                    ui.weak("Click to jump to the kill, right-click for a POV shot");
                });
            }
        }
        if resp.secondary_clicked() {
            view.kill_menu = resp
                .interact_pointer_pos()
                .filter(|p| on_kill_row(p.y))
                .and_then(|p| axis.hit(p.x, &kill_ticks, KILL_SIZE + 2.0));
        }
        resp.context_menu(|ui| {
            match view.kill_menu.and_then(|k| Some((k, self.kills.get(k)?))) {
                Some((k, kill)) => {
                    ui.weak(kill_line(kill, self.players, self.names));
                    let human = kill
                        .attacker
                        .and_then(|a| self.players.get(usize::from(a)))
                        .map(|p| p.steamid.is_some());
                    let why_not = match human {
                        None => Some("No player made this kill."),
                        Some(false) => Some("Bots can't be a POV shot: CS2 locks the view by SteamID."),
                        Some(true) => None,
                    };
                    let r = ui.add_enabled(why_not.is_none(), egui::Button::new("POV of this kill"));
                    let r = match why_not {
                        Some(w) => r.on_disabled_hover_text(w),
                        None => r.on_hover_text(format!(
                            "A shot through the killer's eyes, from {} s before the kill to the kill.",
                            editor::SHOT_SECONDS
                        )),
                    };
                    if r.clicked() {
                        pov.kill = Some((k, false));
                        ui.close();
                    }
                    let r = ui.add_enabled(why_not.is_none(), egui::Button::new("Follow this kill"));
                    let r = match why_not {
                        Some(w) => r.on_disabled_hover_text(w),
                        None => r.on_hover_text(format!(
                            "A camera over the killer's shoulder, from {} s before the kill to the kill.",
                            editor::SHOT_SECONDS
                        )),
                    };
                    if r.clicked() {
                        pov.kill = Some((k, true));
                        ui.close();
                    }
                    if crate::impact::menu_button(ui, kill) {
                        pov.impact = Some(k);
                    }
                }
                None => pov.show(ui),
            }
        });

        let x = axis.x(self.tick);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(2.0, theme::egui_rgb(theme::ACCENT)),
        );
        painter.circle_filled(
            Pos2::new(x, rect.top() + 3.0),
            4.0,
            theme::egui_rgb(theme::ACCENT_START),
        );

        if resp.dragged_by(PointerButton::Middle) {
            pan(view, &axis, resp.drag_delta().x, full);
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            return;
        }
        let Some(pos) = resp.interact_pointer_pos() else {
            return;
        };
        if resp.clicked()
            && on_kill_row(pos.y)
            && let Some(i) = axis.hit(pos.x, &kill_ticks, KILL_SIZE + 2.0)
        {
            playback.playing = false;
            playback.tick = Tick::from_int(self.kills[i].tick).clamp(Tick(full.0), Tick(full.1));
            return;
        }
        if resp.clicked() || resp.dragged_by(PointerButton::Primary) {
            scrub(playback, &axis, pos.x, full);
        }
    }
}

/// Move the playhead to `x`, kept inside the view (so a scrub dragged past
/// the end doesn't page the view) and the demo.
fn scrub(playback: &mut Playback, axis: &Axis, x: f32, full: (f64, f64)) {
    let t = axis
        .tick(x.clamp(axis.x0, axis.x1))
        .clamp(axis.range.0, axis.range.1)
        .clamp(full.0, full.1);
    playback.playing = false;
    playback.tick = Tick::new(t);
}

fn pan(view: &mut TimelineView, axis: &Axis, dx: f32, full: (f64, f64)) {
    if dx != 0.0 {
        let r = pan_by(view.range(), -f64::from(dx) * axis.ticks_per_point(), full);
        view.jump(r);
    }
}

/// Track background: faint grid lines and the playhead.
fn track_back(painter: &egui::Painter, rect: Rect, axis: &Axis, grid: &[(f64, String)], tick: f64) {
    let line = theme::egui_rgb(theme::LINE);
    for (t, _) in grid {
        let x = axis.x(*t);
        painter.line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0, line),
        );
    }
    let x = axis.x(tick);
    painter.line_segment(
        [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
        Stroke::new(2.0, theme::egui_rgb(theme::ACCENT)),
    );
}

/// A key's diamond colour: the active key is the accent, the other selected
/// keys the lighter accent, the rest dimmed by `dim`. `mark` is (active,
/// selected), `None` off the active path.
fn key_fill(mark: Option<(bool, bool)>, dim: f32, refused: bool) -> Color32 {
    match mark {
        // A change the group can't make (two keys on one tick): red.
        Some((_, true)) if refused => theme::ERROR,
        Some((true, _)) => theme::egui_rgb(theme::ACCENT),
        Some((false, true)) => theme::egui_rgb(theme::ACCENT_START),
        _ => theme::egui_rgb(theme::KEY_DOT).gamma_multiply(dim),
    }
}

/// The stretch bracket over the selected keys: a line along the top of the
/// track from `xa` to `xb` with a handle at each end (red when refused).
fn draw_bracket(painter: &egui::Painter, rect: Rect, xa: f32, xb: f32, refused: bool) {
    let colour = if refused {
        theme::ERROR
    } else {
        theme::egui_rgb(theme::ACCENT_START)
    };
    let y = rect.top() + BRACKET_H / 2.0;
    painter.line_segment(
        [Pos2::new(xa, y), Pos2::new(xb, y)],
        Stroke::new(1.5, colour),
    );
    for x in [xa, xb] {
        painter.rect_filled(
            Rect::from_center_size(Pos2::new(x, y), vec2(5.0, BRACKET_H - 1.0)),
            1.0,
            colour,
        );
    }
}

fn diamond(painter: &egui::Painter, c: Pos2, r: f32, fill: Color32) {
    // Painted: egui's fonts have no U+25C6.
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(c.x, c.y - r),
            Pos2::new(c.x + r, c.y),
            Pos2::new(c.x, c.y + r),
            Pos2::new(c.x - r, c.y),
        ],
        fill,
        Stroke::new(1.0, theme::egui_rgb(theme::S0)),
    ));
}

/// The row shown when there are no paths: scrub and pan still work.
/// A shot-list folder's row: its name and a chevron that hides or shows
/// the tracks of the items in it (`ProjectState::collapsed`, shared with
/// the shot list), and a faint bar under each item's range.
#[allow(clippy::too_many_arguments)]
fn folder_track(
    ui: &mut egui::Ui,
    axis: &Axis,
    grid: &[(f64, String)],
    full: (f64, f64),
    playback: &Playback,
    ed: &mut Editor,
    view: &mut TimelineView,
    id: u32,
    len: usize,
) {
    let open = !ed.project.collapsed.contains(&id);
    let name = ed
        .doc
        .folder(id)
        .map_or_else(String::new, |f| f.name.clone());
    let mut toggle = false;
    let (rect, resp) = row(ui, ("tl-folder", id), TRACK_H, |ui, nr| {
        let (ar, ares) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
        let colour = if ares.hovered() {
            theme::egui_rgb(theme::TEXT)
        } else {
            theme::egui_rgb(theme::MUTED)
        };
        expander(ui.painter(), ar.center(), open, colour);
        toggle |= ares
            .on_hover_text(if open {
                "Hide this folder's tracks"
            } else {
                "Show this folder's tracks"
            })
            .clicked();
        ui.scope(|ui| {
            ui.set_max_width(NAME_W - 70.0);
            toggle |= ui
                .add(
                    egui::Label::new(
                        RichText::new(&name)
                            .font(theme::semibold(12.0))
                            .color(theme::egui_rgb(theme::MUTED)),
                    )
                    .sense(Sense::click())
                    .truncate(),
                )
                .clicked();
        });
        ui.painter().text(
            Pos2::new(nr.right() - 8.0, nr.center().y),
            Align2::RIGHT_CENTER,
            if len == 1 {
                "1 shot".to_owned()
            } else {
                format!("{len} shots")
            },
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    });
    if toggle && !ed.project.collapsed.remove(&id) {
        ed.project.collapsed.insert(id);
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
    track_back(&painter, rect, axis, grid, playback.tick.0);
    let bar = theme::egui_rgb(theme::MUTED).gamma_multiply(0.45);
    for item in ed.doc.folder_items(id) {
        if let Some((a, b)) = ed.doc.range(item) {
            let (xa, xb) = (axis.x(a.0), axis.x(b.0).max(axis.x(a.0) + 2.0));
            painter.rect_filled(
                Rect::from_x_y_ranges(xa..=xb, rect.center().y - 3.0..=rect.center().y + 3.0),
                2.0,
                bar,
            );
        }
    }
    if resp.dragged_by(PointerButton::Middle) || resp.dragged_by(PointerButton::Primary) {
        pan(view, axis, resp.drag_delta().x, full);
    }
}

#[allow(clippy::too_many_arguments)]
fn empty_track(
    ui: &mut egui::Ui,
    axis: &Axis,
    grid: &[(f64, String)],
    full: (f64, f64),
    bindings: &Bindings,
    playback: &mut Playback,
    view: &mut TimelineView,
    pov: &mut PovMenu,
) {
    let (rect, resp) = row(ui, "tl-empty", TRACK_H, |ui, _| {
        ui.weak("No camera paths");
    });
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    track_back(&painter, rect, axis, grid, playback.tick.0);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        format!(
            "{} · + Add (top left) for a POV or follow shot",
            with_chord(
                "Add a key to start a camera path",
                &bindings.chords_label(Action::AddKeyframe),
            )
        ),
        FontId::proportional(12.0),
        ui.visuals().weak_text_color(),
    );
    if resp.dragged() {
        pan(view, axis, resp.drag_delta().x, full);
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        scrub(playback, axis, p.x, full);
    }
    resp.context_menu(|ui| pov.show(ui));
}

/// What a right-click menu item asks for.
enum MenuAct {
    GoTo(usize),
    SetFromView(usize),
    Delete(usize),
    AddKey,
    FitPath,
    MovePath,
    Copy(usize),
    Paste,
    Duplicate,
}

/// A path's track and, when expanded, its lanes.
#[allow(clippy::too_many_arguments)]
fn path_track(
    ui: &mut egui::Ui,
    axis: &Axis,
    grid: &[(f64, String)],
    rate: TickRate,
    full: (f64, f64),
    i: usize,
    bindings: &Bindings,
    playback: &mut Playback,
    invoke: &mut MessageWriter<Invoke>,
    ed: &mut Editor,
    cam: &FlyCam,
    view: &mut TimelineView,
    pov: &mut PovMenu,
) {
    let active = ed.sel.path == i && ed.sel.shot.is_none();
    let expanded = view.expanded(i);
    let path = &ed.doc.paths[i];
    let name = path.name.clone();
    let keys: Vec<f64> = path.keys().iter().map(|k| k.tick.0).collect();
    let span = path.tick_range().map(|(a, b)| (a.0, b.0));
    // Per key: (the active key, selected at all), only on the active path.
    let marks: Vec<(bool, bool)> = if active {
        path.keys()
            .iter()
            .enumerate()
            .map(|(k, key)| (ed.sel.key == Some(k), ed.sel.is_selected(k, key)))
            .collect()
    } else {
        Vec::new()
    };
    let accent = theme::egui_rgb(theme::ACCENT);

    let mut toggle = false;
    let mut pick = false;
    let (rect, resp) = row(ui, ("tl-track", i), TRACK_H, |ui, nr| {
        if active {
            ui.painter()
                .rect_filled(nr, 2.0, theme::egui_rgb(theme::S2));
            ui.painter().rect_filled(
                Rect::from_min_size(nr.min, vec2(3.0, nr.height())),
                0.0,
                accent,
            );
        }
        let (ar, ares) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
        let colour = if ares.hovered() {
            theme::egui_rgb(theme::TEXT)
        } else {
            theme::egui_rgb(theme::MUTED)
        };
        expander(ui.painter(), ar.center(), expanded, colour);
        if ares
            .on_hover_text(if expanded {
                "Hide the Position, Rotation and FOV lanes"
            } else {
                "Show the Position, Rotation and FOV lanes"
            })
            .clicked()
        {
            toggle = true;
        }
        let text = if active {
            RichText::new(&name)
                .font(theme::semibold(13.0))
                .color(theme::egui_rgb(theme::TEXT))
        } else {
            RichText::new(&name).color(theme::egui_rgb(theme::MUTED))
        };
        ui.scope(|ui| {
            ui.set_max_width(NAME_W - 90.0);
            if ui
                .add(egui::Label::new(text).sense(Sense::click()).truncate())
                .on_hover_text("Make this the active path")
                .clicked()
            {
                pick = true;
            }
        });
        let n = keys.len();
        ui.painter().text(
            Pos2::new(nr.right() - 8.0, nr.center().y),
            Align2::RIGHT_CENTER,
            if n == 1 {
                "1 key".to_owned()
            } else {
                format!("{n} keys")
            },
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    });
    if toggle {
        view.toggle(i);
    }
    if pick && !active {
        ed.sel.select_path(i);
    }

    // Track: span band and keys.
    let painter = ui.painter_at(rect);
    let fill = if active {
        theme::egui_rgb(theme::S2)
    } else {
        ui.visuals().extreme_bg_color
    };
    painter.rect_filled(rect, 2.0, fill);
    track_back(&painter, rect, axis, grid, playback.tick.0);
    let key_y = rect.center().y;
    let now = ui.input(|inp| inp.time);
    let dim = if active { 1.0 } else { 0.45 };
    // The last frame's drag change was refused: the selection shows red.
    let refused = view.drag.as_ref().is_some_and(|d| d.path == i && d.refused);
    if let Some((a, b)) = span {
        let (a, b) = (axis.x(a), axis.x(b));
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(a, key_y - 1.5),
                Pos2::new(b.max(a + 1.0), key_y + 1.5),
            ),
            1.0,
            accent.gamma_multiply(0.5 * dim),
        );
    }
    // Where the wall check found the path in or near a wall.
    let bands = ed.wall.bands(i, &ed.doc.paths[i]);
    // Findings of a partly checked path: the bands are not the whole story.
    let band_note = ed
        .wall
        .band_note(i, &ed.doc.paths[i])
        .zip(bands.first().map(|b| b.0));
    for (a, b, hit) in bands {
        let (a, b) = (axis.x(a), axis.x(b));
        let colour = if hit == sightline_core::wall::Hit::Near {
            theme::WARN
        } else {
            theme::ERROR
        };
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(a, rect.top() + 2.0),
                Pos2::new(b.max(a + 3.0), rect.bottom() - 2.0),
            ),
            1.0,
            colour.gamma_multiply(0.55 * dim),
        );
    }
    for (k, &t) in keys.iter().enumerate() {
        let fill = key_fill(marks.get(k).copied(), dim, refused);
        let size = KEY_SIZE * view.key_scale(i, t, now);
        if (size - KEY_SIZE).abs() > f32::EPSILON {
            ui.ctx().request_repaint();
        }
        diamond(&painter, Pos2::new(axis.x(t), key_y), size, fill);
    }
    if let Some((note, first)) = band_note {
        painter.text(
            Pos2::new(axis.x(first).max(rect.left() + 2.0), rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            note,
            egui::FontId::proportional(9.0),
            theme::WARN,
        );
    }
    let mut act = None;
    path_input(
        ui, &resp, axis, full, i, key_y, KEY_SIZE, true, &keys, playback, ed, view,
    );
    if let Some((a, b)) = bracket_ticks(ed, i) {
        draw_bracket(&painter, rect, axis.x(a as f64), axis.x(b as f64), refused);
    }
    let group = if ed.sel.path == i && ed.sel.shot.is_none() {
        ed.sel.count()
    } else {
        0
    };
    let can_paste = !ed.clip.is_empty();
    context_menu(
        &resp, i, &keys, bindings, view, group, can_paste, &mut act, pov,
    );

    if expanded {
        let eval = ed.doc.paths[i].evaluator(rate);
        let pose = eval.as_ref().and_then(|e| e.eval_tick(playback.tick));
        for lane in Lane::ALL {
            let mut nav = None;
            let (rect, resp) = row(ui, ("tl-lane", i, lane.label()), LANE_H, |ui, nr| {
                ui.add_space(22.0);
                ui.label(
                    RichText::new(lane.label())
                        .size(12.0)
                        .color(theme::egui_rgb(theme::MUTED)),
                )
                .on_hover_text(lane.tip());
                ui.painter().text(
                    Pos2::new(nr.right() - 40.0, nr.center().y),
                    Align2::RIGHT_CENTER,
                    lane.value(pose.as_ref()),
                    FontId::monospace(11.0),
                    theme::egui_rgb(theme::TEXT),
                );
                nav = lane_nav(ui, nr, &ed.doc.paths[i], playback.tick);
            });
            if let Some(k) = nav {
                go_to(i, k, &keys, full, playback, ed);
            }
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
            track_back(&painter, rect, axis, grid, playback.tick.0);
            if let Some(e) = &eval
                && let Some((a, b)) = span
            {
                lane_curve(&painter, rect, axis, rate, e, (a, b), lane);
            }
            let y = rect.center().y;
            for (k, &t) in keys.iter().enumerate() {
                let fill = key_fill(marks.get(k).copied(), 0.8 * dim, refused);
                diamond(&painter, Pos2::new(axis.x(t), y), LANE_KEY_SIZE, fill);
            }
            path_input(
                ui,
                &resp,
                axis,
                full,
                i,
                y,
                LANE_KEY_SIZE,
                false,
                &keys,
                playback,
                ed,
                view,
            );
            context_menu(
                &resp, i, &keys, bindings, view, group, can_paste, &mut act, pov,
            );
        }
    }

    match act {
        Some(MenuAct::GoTo(k)) => go_to(i, k, &keys, full, playback, ed),
        Some(MenuAct::SetFromView(k)) => {
            select(ed, i, Some(k));
            let tick = ed.doc.paths[i].keys()[k].tick;
            let pose = editor::current_pose(&ed.view, cam);
            editor::edit_key(&mut ed.doc, &mut ed.sel, editor::key_at(tick, pose));
        }
        Some(MenuAct::Delete(k)) => {
            // A key inside the selection deletes the whole selection.
            let inside = ed.sel.path == i
                && ed.doc.paths[i]
                    .keys()
                    .get(k)
                    .is_some_and(|key| ed.sel.is_selected(k, key));
            if !inside {
                select(ed, i, Some(k));
            }
            editor::delete_selected(&mut ed.doc, &mut ed.sel);
        }
        Some(MenuAct::AddKey) => {
            select(ed, i, None);
            invoke.write(Invoke(Action::AddKeyframe));
        }
        Some(MenuAct::MovePath) => {
            let tick = Tick::new(playback.tick.0.round());
            let range = Some((Tick::new(full.0), Tick::new(full.1)));
            if !editor::move_path_to(&mut ed.doc, &mut ed.sel, i, tick, range) {
                ed.project.info(
                    "Can't move the path there: a key would leave the demo or land on another key.",
                );
            }
        }
        Some(MenuAct::Copy(k)) => {
            let inside = ed.sel.path == i
                && ed.doc.paths[i]
                    .keys()
                    .get(k)
                    .is_some_and(|key| ed.sel.is_selected(k, key));
            if !inside {
                select(ed, i, Some(k));
            }
            invoke.write(Invoke(Action::Copy));
        }
        Some(MenuAct::Paste) => {
            select(ed, i, None);
            invoke.write(Invoke(Action::Paste));
        }
        Some(MenuAct::Duplicate) => {
            select(ed, i, None);
            invoke.write(Invoke(Action::DuplicatePath));
        }
        Some(MenuAct::FitPath) => {
            if let Some((a, b)) = span {
                let min_span = rate.ticks_in(MIN_SPAN_SECONDS);
                let now = ui.input(|i| i.time);
                view.ease_to(
                    Some(fit(a, b, full, min_span)),
                    now,
                    theme::motion(ui.ctx()),
                );
            }
        }
        None => {}
    }
}

/// The expand triangle: pointing right when closed, down when open.
pub(crate) fn expander(p: &egui::Painter, c: Pos2, open: bool, colour: Color32) {
    let pts = if open {
        vec![
            Pos2::new(c.x - 4.5, c.y - 2.5),
            Pos2::new(c.x + 4.5, c.y - 2.5),
            Pos2::new(c.x, c.y + 3.0),
        ]
    } else {
        vec![
            Pos2::new(c.x - 2.5, c.y - 4.5),
            Pos2::new(c.x + 3.0, c.y),
            Pos2::new(c.x - 2.5, c.y + 4.5),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, colour, Stroke::NONE));
}

/// A lane's key navigator (previous / next key from the playhead), two
/// painted arrows at the name column's right edge. Returns the key to go to.
fn lane_nav(
    ui: &mut egui::Ui,
    nr: Rect,
    path: &sightline_core::CameraPath,
    tick: Tick,
) -> Option<usize> {
    let mut go = None;
    for (forward, dx) in [(false, -26.0), (true, -12.0)] {
        let target = editor::neighbour_key(path, tick, forward);
        let r = Rect::from_center_size(Pos2::new(nr.right() + dx, nr.center().y), vec2(14.0, 16.0));
        let resp = ui.interact(
            r,
            ui.id().with(("lane-nav", forward)),
            if target.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        let colour = if target.is_none() {
            ui.visuals().weak_text_color().gamma_multiply(0.5)
        } else if resp.hovered() {
            theme::egui_rgb(theme::TEXT)
        } else {
            theme::egui_rgb(theme::MUTED)
        };
        let c = r.center();
        let (tip, base) = if forward {
            (c.x + 3.5, c.x - 2.5)
        } else {
            (c.x - 3.5, c.x + 2.5)
        };
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                Pos2::new(base, c.y - 4.5),
                Pos2::new(tip, c.y),
                Pos2::new(base, c.y + 4.5),
            ],
            colour,
            Stroke::NONE,
        ));
        let resp = resp.on_hover_text(if forward { "Next key" } else { "Previous key" });
        if resp.clicked() {
            go = target;
        }
    }
    go
}

/// A lane's curve over the path's visible span: Rotation draws yaw and
/// pitch, FOV its value. Position has none.
fn lane_curve(
    painter: &egui::Painter,
    rect: Rect,
    axis: &Axis,
    rate: TickRate,
    eval: &PathEvaluator,
    span: (f64, f64),
    lane: Lane,
) {
    if lane == Lane::Position {
        return;
    }
    let a = span.0.max(axis.range.0);
    let b = span.1.min(axis.range.1);
    if b <= a {
        return;
    }
    let (xa, xb) = (axis.x(a), axis.x(b));
    let n = (((xb - xa) / CURVE_STEP).ceil() as usize).clamp(1, 2000);
    let mut yaw: Vec<f64> = Vec::with_capacity(n + 1);
    let mut pitch: Vec<f64> = Vec::with_capacity(n + 1);
    let mut xs = Vec::with_capacity(n + 1);
    for s in 0..=n {
        let x = xa + (xb - xa) * s as f32 / n as f32;
        let t = axis.tick(x).clamp(a, b);
        let pose = eval.eval_raw(rate.seconds(Tick::new(t)));
        xs.push(x);
        match lane {
            Lane::Rotation => {
                let g = pose.game_angles();
                let y = yaw.last().map_or(g.yaw, |&p| unwrap_deg(p, g.yaw));
                yaw.push(y);
                pitch.push(g.pitch);
            }
            _ => yaw.push(pose.fov),
        }
    }
    let (mut lo, mut hi) = yaw
        .iter()
        .chain(&pitch)
        .fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    if hi - lo < CURVE_MIN_RANGE {
        let mid = (lo + hi) / 2.0;
        lo = mid - CURVE_MIN_RANGE / 2.0;
        hi = mid + CURVE_MIN_RANGE / 2.0;
    }
    let (top, bottom) = (rect.top() + 4.0, rect.bottom() - 4.0);
    let to_pts = |vals: &[f64]| -> Vec<Pos2> {
        xs.iter()
            .zip(vals)
            .map(|(&x, &v)| {
                let f = ((v - lo) / (hi - lo)) as f32;
                Pos2::new(x, bottom - (bottom - top) * f)
            })
            .collect()
    };
    if !pitch.is_empty() {
        painter.add(egui::Shape::line(
            to_pts(&pitch),
            Stroke::new(1.25, theme::egui_rgb(theme::MUTED).gamma_multiply(0.8)),
        ));
    }
    painter.add(egui::Shape::line(
        to_pts(&yaw),
        Stroke::new(
            1.5,
            theme::egui_rgb(theme::ACCENT_START).gamma_multiply(0.9),
        ),
    ));
}

fn select(ed: &mut Editor, path: usize, key: Option<usize>) {
    match key {
        Some(k) => ed.sel.select_only(path, k),
        None => ed.sel.select_path(path),
    }
}

fn go_to(
    path: usize,
    key: usize,
    keys: &[f64],
    full: (f64, f64),
    playback: &mut Playback,
    ed: &mut Editor,
) {
    let Some(&t) = keys.get(key) else {
        return;
    };
    select(ed, path, Some(key));
    playback.playing = false;
    playback.tick = Tick::new(t.clamp(full.0, full.1));
}

/// Pointer handling shared by a path's track and lanes: click a key to
/// select it and go to it, click elsewhere to make the path active and
/// scrub, drag a key in time, drag elsewhere (or middle-drag) to pan.
#[allow(clippy::too_many_arguments)]
fn path_input(
    ui: &egui::Ui,
    resp: &egui::Response,
    axis: &Axis,
    full: (f64, f64),
    i: usize,
    key_y: f32,
    size: f32,
    main: bool,
    keys: &[f64],
    playback: &mut Playback,
    ed: &mut Editor,
    view: &mut TimelineView,
) {
    let hit_at = |p: Pos2| {
        ((p.y - key_y).abs() <= size + 5.0)
            .then(|| axis.hit(p.x, keys, size + 3.0))
            .flatten()
    };
    let ctx = ui.ctx();
    // The stretch bracket's ends, in points, on the main track only.
    let ends = main
        .then(|| bracket_ticks(ed, i))
        .flatten()
        .map(|(a, b)| (a, b, axis.x(a as f64), axis.x(b as f64)));
    let handle_at = |p: Pos2| {
        ends.filter(|_| p.y <= resp.rect.top() + BRACKET_H)
            .and_then(|(_, _, xa, xb)| bracket_end(xa, xb, p.x))
    };
    if view.drag.is_none()
        && let Some(p) = resp.hover_pos()
        && (hit_at(p).is_some() || handle_at(p).is_some())
    {
        ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
    }
    let mods = ctx.input(|inp| inp.modifiers);
    if resp.drag_started_by(PointerButton::Primary)
        && let Some(o) = ctx.input(|inp| inp.pointer.press_origin())
    {
        if let Some(right) = handle_at(o)
            && let Some((a, b, _, _)) = ends
            && let Some(snap) = editor::KeySnapshot::take(&ed.doc, &ed.sel)
        {
            view.drag = Some(KeyDrag {
                path: i,
                mode: DragMode::Stretch {
                    right,
                    offset: axis.tick(o.x) - (if right { b } else { a }) as f64,
                },
                snap,
                refused: false,
            });
        } else if let Some(k) = hit_at(o) {
            // Grabbing a selected key moves the whole selection; any other
            // key becomes the selection.
            let selected = ed.sel.path == i
                && ed.sel.shot.is_none()
                && ed.doc.paths[i]
                    .keys()
                    .get(k)
                    .is_some_and(|key| ed.sel.is_selected(k, key));
            if !selected {
                select(ed, i, Some(k));
            }
            if let Some(snap) = editor::KeySnapshot::take(&ed.doc, &ed.sel) {
                view.drag = Some(KeyDrag {
                    path: i,
                    mode: DragMode::Move {
                        grabbed: keys[k].round() as i64,
                        offset: axis.tick(o.x) - keys[k],
                    },
                    snap,
                    refused: false,
                });
            }
        } else {
            view.boxsel = Some(BoxSel {
                row: resp.id,
                path: i,
                from: o.x,
                to: o.x,
                add: mods.ctrl || mods.shift,
            });
        }
    }
    if let Some(b) = view.boxsel.as_mut().filter(|b| b.row == resp.id)
        && resp.dragged_by(PointerButton::Primary)
    {
        if let Some(p) = resp.interact_pointer_pos() {
            b.to = p.x;
        }
        ctx.set_cursor_icon(CursorIcon::Crosshair);
        // Painted on its own layer so the track's clip doesn't cut it off.
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::new("tl-box"));
        let band = Rect::from_x_y_ranges(b.from.min(b.to)..=b.from.max(b.to), resp.rect.y_range());
        let accent = theme::egui_rgb(theme::ACCENT);
        let painter = ctx.layer_painter(layer);
        painter.rect_filled(band, 0.0, accent.gamma_multiply(0.18));
        painter.rect_stroke(
            band,
            0.0,
            Stroke::new(1.0, accent),
            egui::StrokeKind::Inside,
        );
    }
    if let Some(d) = view.drag.as_mut().filter(|d| d.path == i)
        && resp.dragged_by(PointerButton::Primary)
    {
        ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        if let Some(p) = resp.interact_pointer_pos() {
            let pointer = axis.tick(p.x);
            let (first, last) = d.snap.span();
            let ok = match d.mode {
                DragMode::Move { grabbed, offset } => {
                    let wanted = (drag_tick(pointer, offset, full) as i64).saturating_sub(grabbed);
                    // The group stops at the demo's ends; a taken tick, or
                    // a group wider than the demo, refuses and the keys snap
                    // back to where the drag began.
                    match d
                        .snap
                        .clamp_shift(wanted, full.0.ceil() as i64, full.1.floor() as i64)
                    {
                        Some(shift) => {
                            editor::retime(&mut ed.doc, &mut ed.sel, &d.snap, |t| t + shift as f64)
                        }
                        None => {
                            editor::retime(&mut ed.doc, &mut ed.sel, &d.snap, |t| t);
                            false
                        }
                    }
                }
                DragMode::Stretch { right, offset } => {
                    let fixed = if right { first } else { last };
                    let end = stretch_end(pointer, offset, fixed, right, full) as f64;
                    let from = (first as f64, last as f64);
                    let to = if right {
                        (first as f64, end)
                    } else {
                        (end, last as f64)
                    };
                    // Both ends of the demo bound every key, not only the
                    // dragged end; a stretch that would push one out, or
                    // bring the moving end to or past the fixed one (keys
                    // past the demo's end), is refused and the keys snap
                    // back.
                    let range = (full.0.ceil() as i64, full.1.floor() as i64);
                    if editor::stretch(&mut ed.doc, &mut ed.sel, &d.snap, from, to, Some(range)) {
                        true
                    } else {
                        editor::retime(&mut ed.doc, &mut ed.sel, &d.snap, |t| t);
                        false
                    }
                }
            };
            d.refused = !ok;
        }
    } else if resp.dragged_by(PointerButton::Middle) {
        pan(view, axis, resp.drag_delta().x, full);
        ctx.set_cursor_icon(CursorIcon::Grabbing);
    }
    if resp.drag_stopped() {
        view.drag = None;
        if let Some(b) = view.boxsel.take_if(|b| b.row == resp.id) {
            let (a, z) = (axis.tick(b.from), axis.tick(b.to));
            ed.sel
                .select_set(&ed.doc, b.path, &box_hit(keys, a, z), b.add);
        }
    }
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if let Some(k) = hit_at(p) {
            if mods.ctrl {
                ed.sel.toggle(&ed.doc, i, k);
            } else if mods.shift {
                ed.sel.select_range(&ed.doc, i, k);
            } else {
                go_to(i, k, keys, full, playback, ed);
            }
        } else {
            if ed.sel.path != i {
                select(ed, i, None);
            } else {
                ed.sel.clear_keys();
            }
            scrub(playback, axis, p.x, full);
        }
    }
    if resp.secondary_clicked() {
        let key = resp.interact_pointer_pos().and_then(hit_at);
        // A right-click on a selected key keeps the selection, so the menu
        // acts on all of it.
        let inside = key.is_some_and(|k| {
            ed.sel.path == i
                && ed.sel.shot.is_none()
                && ed.doc.paths[i]
                    .keys()
                    .get(k)
                    .is_some_and(|key| ed.sel.is_selected(k, key))
        });
        if !inside && (ed.sel.path != i || key.is_some()) {
            select(ed, i, key);
        }
        view.menu = Some(MenuTarget { path: i, key });
    }
}

/// The right-click menu on a path's rows.
#[allow(clippy::too_many_arguments)]
fn context_menu(
    resp: &egui::Response,
    i: usize,
    keys: &[f64],
    bindings: &Bindings,
    view: &TimelineView,
    group: usize,
    can_paste: bool,
    act: &mut Option<MenuAct>,
    pov: &mut PovMenu,
) {
    let target = view.menu.filter(|m| m.path == i);
    resp.context_menu(
        |ui| match target.and_then(|m| m.key).filter(|&k| k < keys.len()) {
            Some(k) => {
                if group > 1 {
                    ui.weak(format!("{group} keys selected"));
                } else {
                    ui.weak(format!("Key {} · tick {:.0}", k + 1, keys[k]));
                }
                if ui.button("Go to").clicked() {
                    *act = Some(MenuAct::GoTo(k));
                }
                if ui
                    .button("Set from view")
                    .on_hover_text(
                        "Replace this key's position, angles and FOV with the current view",
                    )
                    .clicked()
                {
                    *act = Some(MenuAct::SetFromView(k));
                }
                ui.separator();
                if ui
                    .button(with_chord(
                        &if group > 1 {
                            format!("Delete {group} keys")
                        } else {
                            "Delete key".to_owned()
                        },
                        &bindings.chords_label(Action::DeleteKeyframe),
                    ))
                    .clicked()
                {
                    *act = Some(MenuAct::Delete(k));
                }
                ui.separator();
                if ui
                    .button(with_chord(
                        &if group > 1 {
                            format!("Copy {group} keys")
                        } else {
                            "Copy key".to_owned()
                        },
                        &bindings.chords_label(Action::Copy),
                    ))
                    .clicked()
                {
                    *act = Some(MenuAct::Copy(k));
                }
                paste_item(ui, bindings, can_paste, act);
                ui.separator();
                path_items(ui, bindings, act);
            }
            None => {
                if ui
                    .button(with_chord(
                        "Add key at playhead",
                        &bindings.chords_label(Action::AddKeyframe),
                    ))
                    .clicked()
                {
                    *act = Some(MenuAct::AddKey);
                }
                if ui
                    .add_enabled(!keys.is_empty(), egui::Button::new("Fit path"))
                    .clicked()
                {
                    *act = Some(MenuAct::FitPath);
                }
                paste_item(ui, bindings, can_paste, act);
                path_items(ui, bindings, act);
                ui.separator();
                pov.show(ui);
            }
        },
    );
}

fn paste_item(ui: &mut egui::Ui, bindings: &Bindings, can_paste: bool, act: &mut Option<MenuAct>) {
    if ui
        .add_enabled(
            can_paste,
            egui::Button::new(with_chord(
                "Paste at playhead",
                &bindings.chords_label(Action::Paste),
            )),
        )
        .clicked()
    {
        *act = Some(MenuAct::Paste);
    }
}

/// The whole-path items of a path's right-click menu.
fn path_items(ui: &mut egui::Ui, bindings: &Bindings, act: &mut Option<MenuAct>) {
    if ui
        .button("Move path to playhead")
        .on_hover_text(
            "Shift the whole path so its first key sits at the playhead, keeping the spacing",
        )
        .clicked()
    {
        *act = Some(MenuAct::MovePath);
    }
    if ui
        .button(with_chord(
            "Duplicate path",
            &bindings.chords_label(Action::DuplicatePath),
        ))
        .on_hover_text("Copy the path with its keys, smoothing, hold and visuals")
        .clicked()
    {
        *act = Some(MenuAct::Duplicate);
    }
}

/// What a shot's right-click menu asks for.
enum ShotAct {
    GoStart,
    GoEnd,
    Split,
    Delete,
}

/// Which part of a shot's bar `[a, b]` (in points) is at `x`: an end within
/// [`SHOT_EDGE`] (the nearer one), else the body, else nothing.
fn shot_part(a: f32, b: f32, x: f32) -> Option<ShotPart> {
    let (da, db) = ((x - a).abs(), (x - b).abs());
    if da.min(db) <= SHOT_EDGE {
        Some(if da <= db {
            ShotPart::Start
        } else {
            ShotPart::End
        })
    } else {
        (x > a && x < b).then_some(ShotPart::Body)
    }
}

/// The shot a drag of `part` to tick `t` (already whole) asks for. An end
/// never passes the other end.
fn dragged_shot(shot: &PovShot, part: ShotPart, t: f64) -> PovShot {
    let mut new = shot.clone();
    let min = sightline_core::pov::MIN_TICKS;
    match part {
        ShotPart::Start => new.start = Tick::new(t.min(shot.end.0 - min)),
        ShotPart::End => new.end = Tick::new(t.max(shot.start.0 + min)),
        ShotPart::Body => {
            new.start = Tick::new(t);
            new.end = Tick::new(t + shot.ticks());
        }
    }
    new
}

/// A POV shot's track: its bar in the player's team colour and their death.
#[allow(clippy::too_many_arguments)]
fn shot_track(
    ui: &mut egui::Ui,
    axis: &Axis,
    grid: &[(f64, String)],
    tl: &Timeline,
    full: (f64, f64),
    i: usize,
    bindings: &Bindings,
    playback: &mut Playback,
    ed: &mut Editor,
    view: &mut TimelineView,
    pov: &mut PovMenu,
) {
    let shot = ed.doc.shots[i].clone();
    let selected = ed.sel.shot == Some(i);
    let life = editor::shot_life(tl, &shot);
    let bounds = editor::shot_bounds(tl, &shot);
    let player = shot_player_name(Some(tl), &shot, &ed.doc.names);
    let accent = theme::egui_rgb(theme::ACCENT);

    let mut pick = false;
    let (rect, resp) = row(ui, ("tl-shot", i), TRACK_H, |ui, nr| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if selected {
            ui.painter()
                .rect_filled(nr, 2.0, theme::egui_rgb(theme::S2));
            ui.painter().rect_filled(
                Rect::from_min_size(nr.min, vec2(3.0, nr.height())),
                0.0,
                accent,
            );
        }
        ui.add_space(16.0);
        let text = if selected {
            RichText::new(&shot.name)
                .font(theme::semibold(13.0))
                .color(theme::egui_rgb(theme::TEXT))
        } else {
            RichText::new(&shot.name).color(theme::egui_rgb(theme::MUTED))
        };
        ui.scope(|ui| {
            ui.set_max_width(80.0);
            if ui
                .add(egui::Label::new(text).sense(Sense::click()).truncate())
                .on_hover_text(if shot.is_follow() {
                    "Select this follow shot"
                } else {
                    "Select this POV shot"
                })
                .clicked()
            {
                pick = true;
            }
        });
        ui.add(
            egui::Label::new(RichText::new(&player).size(11.0).weak())
                .truncate()
                .selectable(false),
        );
    });
    if pick {
        ed.sel.select_shot(i);
    }

    let painter = ui.painter_at(rect);
    let fill = if selected {
        theme::egui_rgb(theme::S2)
    } else {
        ui.visuals().extreme_bg_color
    };
    painter.rect_filled(rect, 2.0, fill);
    track_back(&painter, rect, axis, grid, playback.tick.0);

    let y = rect.center().y;
    let (a, b) = (axis.x(shot.start.0), axis.x(shot.end.0));
    let bar = Rect::from_min_max(
        Pos2::new(a, y - SHOT_BAR_H / 2.0),
        Pos2::new(b.max(a + 2.0), y + SHOT_BAR_H / 2.0),
    );
    let colour = life.map_or(theme::egui_rgb(theme::MUTED), |l| theme::team_egui(l.team));
    painter.rect_filled(
        bar,
        3.0,
        colour.gamma_multiply(if selected { 0.9 } else { 0.55 }),
    );
    if selected {
        painter.rect_stroke(
            bar,
            3.0,
            Stroke::new(1.5, accent),
            egui::StrokeKind::Outside,
        );
        let handle = theme::egui_rgb(theme::TEXT);
        for x in [bar.left() + 2.5, bar.right() - 2.5] {
            painter.line_segment(
                [Pos2::new(x, y - 3.5), Pos2::new(x, y + 3.5)],
                Stroke::new(1.5, handle),
            );
        }
    }
    let death = life.and_then(|l| l.death);
    if let Some(d) = death {
        let x = axis.x(f64::from(d));
        painter.line_segment(
            [
                Pos2::new(x, rect.top() + 2.0),
                Pos2::new(x, rect.bottom() - 2.0),
            ],
            Stroke::new(2.0, theme::ERROR),
        );
    }

    // Pointer.
    let ctx = ui.ctx().clone();
    let grab_at = |p: Pos2| {
        ((p.y - y).abs() <= SHOT_BAR_H / 2.0 + 4.0)
            .then(|| shot_part(a, b, p.x))
            .flatten()
    };
    let mut resp = resp;
    if let Some(p) = resp.hover_pos() {
        if view.shot_drag.is_none() {
            match grab_at(p) {
                Some(ShotPart::Start | ShotPart::End) => {
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                Some(ShotPart::Body) => ctx.set_cursor_icon(CursorIcon::Grab),
                None => {}
            }
        }
        if let Some(d) = death
            && (p.x - axis.x(f64::from(d))).abs() <= 4.0
        {
            // A follow shot that stays on the body runs on past the death,
            // to the body's end (research §30).
            let mounted = shot.follow.is_some_and(|f| f.body.is_some());
            resp = resp.on_hover_text(match life.filter(|_| mounted) {
                Some(l) => format!(
                    "Dies at tick {d}: the camera stays on the body, up to tick {}.",
                    l.end
                ),
                None => format!("Dies at tick {d}: the shot can't run past tick {}.", d - 1),
            });
        }
    }
    if resp.drag_started_by(PointerButton::Primary)
        && let Some(o) = ctx.input(|inp| inp.pointer.press_origin())
        && let Some(part) = grab_at(o)
    {
        ed.sel.select_shot(i);
        let from = if part == ShotPart::End {
            shot.end.0
        } else {
            shot.start.0
        };
        view.shot_drag = Some(ShotGrab {
            shot: i,
            part,
            offset: axis.tick(o.x) - from,
        });
    }
    let mine = view.shot_drag.filter(|d| d.shot == i);
    if let Some(d) = mine
        && resp.dragged_by(PointerButton::Primary)
    {
        ctx.set_cursor_icon(match d.part {
            ShotPart::Body => CursorIcon::Grabbing,
            _ => CursorIcon::ResizeHorizontal,
        });
        if let Some(p) = resp.interact_pointer_pos() {
            let t = drag_tick(axis.tick(p.x), d.offset, full);
            let new = dragged_shot(&shot, d.part, t);
            // Inside the life the shot started in (starting while the
            // player is alive, for a shot that stays on the body); without
            // the player in this demo, inside the demo.
            let bounds = bounds.unwrap_or_else(|| {
                editor::ShotBounds::span(full.0.ceil() as i32, full.1.floor() as i32)
            });
            let how = if d.part == ShotPart::Body {
                editor::ShotDrag::Move
            } else {
                editor::ShotDrag::Trim
            };
            editor::edit_shot(&mut ed.doc, i, new, Some(bounds), how);
            // The playhead follows the end being dragged, so the view (the
            // player's eyes once the shot is selected) shows that frame.
            ed.sel.select_shot(i);
            let edited = &ed.doc.shots[i];
            playback.playing = false;
            playback.tick = match d.part {
                ShotPart::End => edited.end,
                _ => edited.start,
            }
            .clamp(Tick(full.0), Tick(full.1));
        }
    } else if resp.dragged() {
        pan(view, axis, resp.drag_delta().x, full);
        ctx.set_cursor_icon(CursorIcon::Grabbing);
    }
    if resp.drag_stopped() {
        view.shot_drag = None;
    }
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if grab_at(p).is_some() {
            ed.sel.select_shot(i);
            playback.playing = false;
            playback.tick = shot.start.clamp(Tick(full.0), Tick(full.1));
        } else {
            scrub(playback, axis, p.x, full);
        }
    }
    if resp.secondary_clicked() {
        let on_bar = resp.interact_pointer_pos().and_then(grab_at).is_some();
        if on_bar {
            ed.sel.select_shot(i);
        }
        view.shot_menu = on_bar.then_some(i);
    }

    let mut act = None;
    let target = view.shot_menu == Some(i);
    resp.context_menu(|ui| {
        if target {
            ui.weak(format!("{} · {player}", shot.name));
            if ui.button("Go to start").clicked() {
                act = Some(ShotAct::GoStart);
            }
            if ui.button("Go to end").clicked() {
                act = Some(ShotAct::GoEnd);
            }
            let can_split = ed.project.trial.is_none()
                && bounds.is_some_and(|b| editor::split_tick(&shot, playback.tick, b).is_some());
            if ui
                .add_enabled(can_split, egui::Button::new("Split at playhead"))
                .on_disabled_hover_text(
                    "Finish any camera preview and leave at least two recorded ticks on each side.",
                )
                .clicked()
            {
                act = Some(ShotAct::Split);
            }
            ui.separator();
            if ui
                .button(with_chord(
                    "Delete shot",
                    &bindings.chords_label(Action::DeleteKeyframe),
                ))
                .clicked()
            {
                act = Some(ShotAct::Delete);
            }
        } else {
            pov.show(ui);
        }
    });
    match act {
        Some(ShotAct::GoStart | ShotAct::GoEnd) => {
            ed.sel.select_shot(i);
            playback.playing = false;
            let t = if matches!(act, Some(ShotAct::GoEnd)) {
                shot.end
            } else {
                shot.start
            };
            playback.tick = t.clamp(Tick(full.0), Tick(full.1));
        }
        Some(ShotAct::Split) => {
            ed.sel.select_shot(i);
            if let Some(b) = bounds
                && let Some(tick) = editor::split_shot(&mut ed.doc, &mut ed.sel, playback.tick, b)
            {
                playback.playing = false;
                playback.tick = tick;
            }
            view.shot_menu = None;
        }
        Some(ShotAct::Delete) => {
            ed.sel.select_shot(i);
            editor::delete_shot(&mut ed.doc, &mut ed.sel);
            view.shot_menu = None;
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timeline_height_is_clamped_to_the_window() {
        assert_eq!(clamp_height(None, 1000.0), None);
        assert_eq!(clamp_height(Some(f32::NAN), 1000.0), None);
        assert_eq!(clamp_height(Some(f32::INFINITY), 1000.0), None);
        assert_eq!(clamp_height(Some(300.0), 1000.0), Some(300.0));
        // Never below the transport and ruler, never over 80% of the window.
        assert_eq!(clamp_height(Some(10.0), 1000.0), Some(MIN_HEIGHT));
        assert_eq!(clamp_height(Some(-5.0), 1000.0), Some(MIN_HEIGHT));
        assert_eq!(clamp_height(Some(5000.0), 1000.0), Some(800.0));
        // A window too small for both still keeps the transport and ruler.
        assert_eq!(clamp_height(Some(500.0), 100.0), Some(MIN_HEIGHT));
    }

    #[test]
    fn wheel_hit_testing_and_vertical_limits() {
        let area = Rect::from_min_max(Pos2::new(220.0, 0.0), Pos2::new(1000.0, 300.0));
        let names = Rect::from_min_max(Pos2::new(0.0, 80.0), Pos2::new(220.0, 300.0));
        let zone = |x, y| wheel_zone(Pos2::new(x, y), area, Some(names));
        assert_eq!(zone(100.0, 150.0), WheelZone::Names);
        assert_eq!(zone(500.0, 150.0), WheelZone::Tracks);
        // The ruler has a time axis; above a shorter names rectangle is outside.
        assert_eq!(zone(500.0, 20.0), WheelZone::Tracks);
        assert_eq!(zone(100.0, 20.0), WheelZone::Outside);
        assert_eq!(zone(100.0, 400.0), WheelZone::Outside);
        assert_eq!(
            wheel_zone(Pos2::new(100.0, 150.0), area, None),
            WheelZone::Outside
        );
        // Scrolling stays within the content.
        assert_eq!(scrolled(0.0, -40.0, 100.0), 40.0);
        assert_eq!(scrolled(90.0, -40.0, 100.0), 100.0);
        assert_eq!(scrolled(10.0, 40.0, 100.0), 0.0);
        assert_eq!(scrolled(10.0, 40.0, -3.0), 0.0);
    }
    use sightline_core::{QEulerAngles, Quaternion};
    use sightline_demo::Team;

    const FULL: (f64, f64) = (0.0, 10_000.0);

    fn axis() -> Axis {
        Axis {
            range: (100.0, 300.0),
            x0: 10.0,
            x1: 110.0,
        }
    }

    #[test]
    fn wheel_scrolls_tracks_shift_pans_and_alt_zooms_at_the_pointer() {
        use egui::{Event, Modifiers, MouseWheelUnit, RawInput, TouchPhase};

        let axis = Axis {
            range: (1000., 1800.),
            x0: 200.,
            x1: 1000.,
        };
        let turn = |x, modifiers, dy, max| {
            let ctx = egui::Context::default();
            let mut view = TimelineView {
                full: FULL,
                range: Some(axis.range),
                last: Some((
                    Rect::from_min_size(Pos2::new(200., 0.), vec2(800., 300.)),
                    axis,
                )),
                tracks: Some(TracksScroll {
                    names: Rect::from_min_size(Pos2::ZERO, vec2(200., 300.)),
                    offset: 0.,
                    max,
                }),
                ..Default::default()
            };
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 400.))),
                events: vec![
                    Event::ModifiersChanged(modifiers),
                    Event::PointerMoved(Pos2::new(x, 150.)),
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: vec2(0., dy),
                        phase: TouchPhase::Move,
                        modifiers,
                    },
                ],
                ..Default::default()
            };
            // Release the modifier before the smoothed wheel step ends.
            let release = RawInput {
                events: vec![Event::ModifiersChanged(Modifiers::NONE)],
                ..Default::default()
            };
            for frame in [input, release] {
                let mut out = ctx.run_ui(frame, |ui| wheel(ui, &mut view, FULL, 5.));
                out.textures_delta.clear();
            }
            (view.range(), view.scroll_to)
        };
        for x in [100., 400.] {
            let (r, offset) = turn(x, Modifiers::NONE, -1., 200.);
            assert_eq!(r, axis.range);
            assert!(offset.unwrap() > 0.);
            assert_eq!(turn(x, Modifiers::NONE, -1., 0.), (axis.range, None));
            let ((lo, hi), offset) = turn(x, Modifiers::SHIFT, -1., 200.);
            assert!(lo > 1000. && (hi - lo - 800.).abs() < 1e-6);
            assert_eq!(offset, None);
        }
        for mods in [Modifiers::ALT, Modifiers::COMMAND] {
            let ((lo, hi), offset) = turn(400., mods, 1., 200.);
            assert!(hi - lo < 800.);
            assert!((lo + (hi - lo) * 0.25 - axis.tick(400.)).abs() < 1e-6);
            assert_eq!(offset, None);
        }
        assert_eq!(turn(1100., Modifiers::NONE, -1., 200.), (axis.range, None));
        let ((lo, hi), offset) = turn(400., Modifiers::ALT, -1., 200.);
        assert!(hi - lo > 800.);
        assert_eq!(offset, None);
    }

    /// The view follows the wheel from the first frame on, also while more
    /// steps keep coming, and rests soon after the last one.
    #[test]
    fn the_wheel_zooms_at_once_while_it_keeps_turning() {
        use egui::{Event, Modifiers, MouseWheelUnit, RawInput, TouchPhase};

        for modifiers in [Modifiers::ALT, Modifiers::COMMAND] {
            let ctx = egui::Context::default();
            theme::apply(&ctx);
            theme::set_motion(&ctx, true);
            let mut view = TimelineView {
                full: FULL,
                range: Some((1000., 1800.)),
                ..Default::default()
            };
            let area = Rect::from_min_size(Pos2::new(200., 0.), vec2(800., 300.));
            let mut spans = vec![800.];
            for frame in 0..50 {
                let mut events = vec![
                    Event::ModifiersChanged(modifiers),
                    Event::PointerMoved(Pos2::new(400., 150.)),
                ];
                // A step every 50 ms, ten of them.
                if frame % 3 == 0 && frame < 30 {
                    events.push(Event::MouseWheel {
                        unit: MouseWheelUnit::Line,
                        delta: vec2(0., 1.),
                        phase: TouchPhase::Move,
                        modifiers,
                    });
                }
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 400.))),
                    time: Some(f64::from(frame) / 60.),
                    events,
                    ..Default::default()
                };
                let axis = Axis {
                    range: view.shown(),
                    x0: 200.,
                    x1: 1000.,
                };
                view.last = Some((area, axis));
                let under = axis.tick(400.);
                let mut out = ctx.run_ui(input, |ui| {
                    wheel(ui, &mut view, FULL, 5.);
                    view.step(ui.input(|i| i.time));
                });
                out.textures_delta.clear();
                let (lo, hi) = view.shown();
                assert!((lo + (hi - lo) * 0.25 - under).abs() < 1e-6);
                spans.push(hi - lo);
            }
            // Two frames may pass before egui has a pointer and a layer.
            assert!(spans[3] < 790., "{spans:?}");
            assert!(spans[3..30].windows(2).all(|w| w[1] < w[0]), "{spans:?}");
            // At rest a fifth of a second after the last step (frame 27).
            assert!((spans[40] - spans[50]).abs() < 1e-6, "{spans:?}");
        }
    }

    #[test]
    fn bracket_ends_are_taken_by_the_nearer_one_within_reach() {
        assert_eq!(bracket_end(100.0, 300.0, 103.0), Some(false));
        assert_eq!(bracket_end(100.0, 300.0, 297.0), Some(true));
        assert_eq!(bracket_end(100.0, 300.0, 200.0), None);
        // Close together: the nearer end wins.
        assert_eq!(bracket_end(100.0, 104.0, 103.0), Some(true));
        assert_eq!(bracket_end(100.0, 104.0, 101.0), Some(false));
    }

    #[test]
    fn a_stretched_end_stays_a_tick_from_the_fixed_one_and_in_the_demo() {
        const FULL: (f64, f64) = (0.0, 10_000.0);
        assert_eq!(stretch_end(500.4, 0.0, 100, true, FULL), 500);
        assert_eq!(stretch_end(50.0, 0.0, 100, true, FULL), 101);
        assert_eq!(stretch_end(99_999.0, 0.0, 100, true, FULL), 10_000);
        assert_eq!(stretch_end(50.0, 0.0, 400, false, FULL), 50);
        assert_eq!(stretch_end(900.0, 0.0, 400, false, FULL), 399);
        assert_eq!(stretch_end(-30.0, 0.0, 400, false, FULL), 0);
        assert_eq!(stretch_end(510.0, 10.0, 100, true, FULL), 500);
    }

    #[test]
    fn box_hit_takes_the_keys_in_the_tick_range_either_way_round() {
        let ticks = [0.0, 10.0, 20.0, 30.0];
        assert_eq!(box_hit(&ticks, 5.0, 25.0), vec![1, 2]);
        assert_eq!(box_hit(&ticks, 25.0, 5.0), vec![1, 2], "dragged backwards");
        assert_eq!(box_hit(&ticks, 10.0, 20.0), vec![1, 2], "ends included");
        assert_eq!(box_hit(&ticks, -50.0, 100.0), vec![0, 1, 2, 3]);
        assert!(box_hit(&ticks, 11.0, 19.0).is_empty());
        assert!(box_hit(&[], 0.0, 10.0).is_empty());
    }

    #[test]
    fn axis_maps_both_ways_unclamped() {
        let a = axis();
        assert_eq!(a.x(200.0), 60.0);
        assert_eq!(a.tick(60.0), 200.0);
        assert_eq!(a.x(400.0), 160.0);
        assert_eq!(a.tick(-40.0), 0.0);
        assert_eq!(a.ticks_per_point(), 2.0);
    }

    #[test]
    fn hit_picks_the_nearest_marker_and_near_lists_all() {
        let a = Axis {
            range: (0.0, 100.0),
            x0: 0.0,
            x1: 100.0,
        };
        let keys = [10.0, 14.0, 80.0];
        assert_eq!(a.hit(13.0, &keys, 5.0), Some(1));
        assert_eq!(a.hit(11.0, &keys, 5.0), Some(0));
        assert_eq!(a.hit(50.0, &keys, 5.0), None);
        assert_eq!(a.hit(50.0, &[], 5.0), None);
        assert_eq!(a.near(12.0, &keys, 2.0), vec![0, 1]);
        assert!(a.near(50.0, &keys, 2.0).is_empty());
    }

    #[test]
    fn views_stay_inside_the_demo_and_above_the_minimum() {
        assert_eq!(clamp_view((-50.0, 50.0), FULL, 10.0), (0.0, 100.0));
        assert_eq!(
            clamp_view((9_990.0, 10_090.0), FULL, 10.0),
            (9_900.0, 10_000.0)
        );
        assert_eq!(clamp_view((500.0, 502.0), FULL, 32.0), (500.0, 532.0));
        assert_eq!(clamp_view((-5.0, 20_000.0), FULL, 32.0), FULL);
        // A demo shorter than the minimum shows all of it.
        assert_eq!(clamp_view((0.0, 5.0), (0.0, 10.0), 32.0), (0.0, 10.0));
    }

    #[test]
    fn zoom_keeps_the_anchor_in_place() {
        let r = (1_000.0, 3_000.0);
        let z = zoom_about(r, 1_500.0, 0.5, FULL, 32.0);
        assert_eq!(z, (1_250.0, 2_250.0));
        // The anchor is a quarter of the way in, before and after.
        assert_eq!((1_500.0 - z.0) / (z.1 - z.0), 0.25);
        // Out as far as the demo goes, and in no further than the minimum.
        assert_eq!(zoom_about(r, 2_000.0, 100.0, FULL, 32.0), FULL);
        let tight = zoom_about(r, 2_000.0, 1e-6, FULL, 32.0);
        assert!((tight.1 - tight.0 - 32.0).abs() < 1e-9);
        assert!(tight.0 <= 2_000.0 && 2_000.0 <= tight.1);
    }

    #[test]
    fn pan_stops_at_the_ends() {
        assert_eq!(pan_by((100.0, 300.0), 50.0, FULL), (150.0, 350.0));
        assert_eq!(pan_by((100.0, 300.0), -500.0, FULL), (0.0, 200.0));
        assert_eq!(pan_by((9_000.0, 9_500.0), 900.0, FULL), (9_500.0, 10_000.0));
    }

    #[test]
    fn view_pages_only_when_the_playhead_leaves_it() {
        let r = (1_000.0, 2_000.0);
        assert_eq!(follow(r, 1_500.0, FULL), r);
        assert_eq!(follow(r, 2_500.0, FULL), (2_400.0, 3_400.0));
        assert_eq!(follow(r, 50.0, FULL), (0.0, 1_000.0));
    }

    #[test]
    fn fit_pads_and_respects_the_minimum() {
        let f = fit(1_000.0, 2_000.0, FULL, 32.0);
        assert!((f.0 - 940.0).abs() < 1e-9 && (f.1 - 2_060.0).abs() < 1e-9);
        // One key: the minimum span, centred on it.
        assert_eq!(fit(500.0, 500.0, FULL, 32.0), (484.0, 516.0));
        assert_eq!(fit(0.0, 10_000.0, FULL, 32.0), FULL);
    }

    #[test]
    fn dragged_keys_land_on_whole_ticks_inside_the_demo() {
        assert_eq!(drag_tick(1_000.4, 0.0, FULL), 1_000.0);
        assert_eq!(drag_tick(1_000.6, 0.0, FULL), 1_001.0);
        // Grabbed 2.3 ticks right of the key's centre.
        assert_eq!(drag_tick(1_010.0, 2.3, FULL), 1_008.0);
        assert_eq!(drag_tick(-40.0, 0.0, FULL), 0.0);
        assert_eq!(drag_tick(12_000.0, 0.0, FULL), 10_000.0);
    }

    #[test]
    fn grid_steps_and_labels() {
        // 64 ticks/s, 2 ticks per point: 1/32 s per point, 90 pt is 2.8 s.
        assert_eq!(grid_step(1.0 / 32.0, 90.0), 5.0);
        assert_eq!(grid_step(0.001, 90.0), 0.1);
        assert_eq!(grid_step(100.0, 90.0), 3600.0);
        assert_eq!(clock(75.0, 5.0), "1:15");
        assert_eq!(clock(59.6, 1.0), "1:00");
        assert_eq!(clock(61.25, 0.25), "1:01.3");
        assert_eq!(clock(-1.0, 1.0), "0:00");
    }

    #[test]
    fn grid_lines_cover_the_view() {
        let rate = TickRate::CS2_DEMO;
        // 640 ticks (10 s) over 640 points: grid every 2 s (90 pt is 1.4 s).
        let a = Axis {
            range: (6_400.0, 7_040.0),
            x0: 0.0,
            x1: 640.0,
        };
        let g = grid_lines(&a, rate, 0.0);
        let labels: Vec<&str> = g.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(labels, ["1:40", "1:42", "1:44", "1:46", "1:48", "1:50"]);
        assert_eq!(g[0].0, 6_400.0);
    }

    /// A key at an edge tick, a view at f64::MAX or NaN, a grab at i64::MIN:
    /// none of the timeline's tick sums may panic or wrap.
    #[test]
    fn tick_arithmetic_holds_at_the_edges() {
        for fixed in [i64::MIN, i64::MIN + 1, 0, i64::MAX - 1, i64::MAX] {
            for right in [true, false] {
                for pointer in [f64::MIN, -1e300, 0.0, 1e300, f64::MAX, f64::NAN] {
                    let t = stretch_end(pointer, 0.0, fixed, right, FULL);
                    // Never on the fixed end itself, whatever the clamp did
                    // (the end is at least a tick away unless the demo's own
                    // end is closer), and no panic getting there.
                    let _ = t;
                }
            }
        }
        assert_eq!(stretch_end(f64::MAX, 0.0, i64::MAX, true, FULL), 10_000);
        assert_eq!(stretch_end(f64::MIN, 0.0, i64::MIN, false, FULL), 0);
        // Grid labels at the extremes of time.
        let rate = TickRate::CS2_DEMO;
        for range in [
            (f64::MIN, f64::MAX),
            (f64::MAX, f64::MAX),
            (f64::NAN, f64::NAN),
            (-1e300, -1e299),
            (1e300, 1e301),
        ] {
            let a = Axis {
                range,
                x0: 0.0,
                x1: 640.0,
            };
            let g = grid_lines(&a, rate, 0.0);
            assert!(g.len() <= 200);
        }
        for s in [f64::MAX, f64::INFINITY, f64::NAN, -f64::MAX] {
            let _ = clock(s, 0.5);
            let _ = clock(s, 1.0);
        }
        let _ = drag_tick(f64::MAX, f64::MIN, FULL);
        let _ = drag_tick(f64::NAN, 0.0, FULL);
    }

    #[test]
    fn yaw_unwraps_across_the_seam() {
        assert_eq!(unwrap_deg(170.0, -170.0), 190.0);
        assert_eq!(unwrap_deg(-170.0, 170.0), -190.0);
        assert_eq!(unwrap_deg(10.0, 20.0), 20.0);
        assert_eq!(unwrap_deg(350.0, -5.0), 355.0);
    }

    #[test]
    fn lane_values_read_at_the_playhead() {
        let pose = CamPose {
            pos: [-1234.4, 567.6, 89.0],
            rot: Quaternion::from_euler(QEulerAngles {
                pitch: 10.0,
                yaw: -90.0,
                roll: 0.0,
            }),
            fov: 75.25,
        };
        assert_eq!(Lane::Position.value(Some(&pose)), "-1234  568  89");
        assert_eq!(Lane::Rotation.value(Some(&pose)), "10°  -90°  0°");
        assert_eq!(Lane::Fov.value(Some(&pose)), "75.2°");
        assert_eq!(Lane::Fov.value(None), "–");
    }

    #[test]
    fn a_new_demo_resets_the_view() {
        let mut v = TimelineView::default();
        v.sync(FULL);
        v.set((10.0, 500.0));
        v.toggle(2);
        assert!(v.expanded(2) && !v.expanded(0));
        v.sync(FULL);
        assert_eq!(v.range(), (10.0, 500.0));
        v.sync((0.0, 20_000.0));
        assert_eq!(v.range(), (0.0, 20_000.0));
        assert!(!v.expanded(2));
    }

    #[test]
    fn kill_lines_name_both_sides() {
        let players = [
            Player {
                name: "Alpha".into(),
                steamid: None,
                crosshair: None,
            },
            Player {
                name: "Bravo".into(),
                steamid: None,
                crosshair: None,
            },
        ];
        let mut k = KillEvent {
            tick: 10,
            attacker: Some(0),
            victim: Some(1),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: true,
        };
        let none = PlayerNames::default();
        assert_eq!(
            kill_line(&k, &players, &none),
            "Alpha killed Bravo (ak47, headshot)"
        );
        // A custom name shows; Replace names doesn't apply in the editor.
        let mut named = players.clone();
        named[0].steamid = Some(76_561_198_000_000_007);
        let mut names = PlayerNames::default();
        assert!(names.set(76_561_198_000_000_007, "Entry"));
        assert_eq!(
            kill_line(&k, &named, &names),
            "Entry killed Bravo (ak47, headshot)"
        );
        k.attacker = None;
        k.victim = Some(9);
        k.headshot = false;
        assert_eq!(
            kill_line(&k, &players, &none),
            "The world killed a player (ak47)"
        );
    }

    #[test]
    fn zoom_lands_the_anchor_under_the_pointer() {
        // Mid-ease: the target is 2000..4000 but 0..10000 is drawn, and the
        // pointer is 80% across, over tick 8000. Zooming in again puts 8000
        // 80% across the new target, where the pointer is.
        let r = zoom_at((2000.0, 4000.0), 8000.0, 0.8, 0.5, FULL, 10.0);
        assert!((r.1 - r.0 - 1000.0).abs() < 1e-9);
        assert!((r.0 + 0.8 * 1000.0 - 8000.0).abs() < 1e-9);
        // When nothing eases, it is zoom_about.
        assert_eq!(
            zoom_at((2000.0, 4000.0), 2500.0, 0.25, 0.5, FULL, 10.0),
            zoom_about((2000.0, 4000.0), 2500.0, 0.5, FULL, 10.0),
        );
    }

    #[test]
    fn zoom_eases_to_its_target() {
        let mut v = TimelineView {
            full: FULL,
            ..TimelineView::default()
        };
        v.ease_to(Some((2000.0, 4000.0)), 10.0, true);
        // The target is set at once; what's drawn starts at the old range.
        assert_eq!(v.range(), (2000.0, 4000.0));
        assert!(v.step(10.0));
        assert_eq!(v.shown(), FULL);
        assert!(v.step(10.0 + ZOOM_TIME / 2.0));
        let (a, b) = v.shown();
        assert!(a > 0.0 && a < 2000.0 && b < 10_000.0 && b > 4000.0);
        assert!(!v.step(10.0 + ZOOM_TIME + 1e-6));
        assert_eq!(v.shown(), (2000.0, 4000.0));
        // Fit Demo eases back out; Reduce motion jumps.
        v.ease_to(None, 20.0, true);
        assert!(v.step(20.05));
        v.ease_to(Some((1.0, 2.0)), 30.0, false);
        assert!(!v.step(30.0));
        assert_eq!(v.shown(), (1.0, 2.0));
        // A drag-pan ends any easing.
        v.ease_to(Some((5000.0, 6000.0)), 40.0, true);
        v.jump((100.0, 200.0));
        assert!(!v.step(40.01));
        assert_eq!(v.shown(), (100.0, 200.0));
    }

    #[test]
    fn new_key_pops() {
        let mut v = TimelineView::default();
        v.watch_keys(vec![vec![0.0, 64.0]], 0.0, true);
        assert_eq!(v.key_scale(0, 32.0, 1.0), 1.0);
        v.watch_keys(vec![vec![0.0, 32.0, 64.0]], 1.0, true);
        assert_eq!(v.key_scale(0, 32.0, 1.0), 0.0);
        assert!(
            v.key_scale(0, 32.0, 1.0 + POP_TIME * 0.6) > 1.0,
            "overshoots"
        );
        assert_eq!(v.key_scale(0, 32.0, 1.0 + POP_TIME + 1e-6), 1.0);
        assert_eq!(v.key_scale(0, 0.0, 1.1), 1.0, "other keys stay put");
        // Reduce motion: no pop.
        v.watch_keys(vec![vec![0.0, 16.0, 32.0, 64.0]], 2.0, false);
        assert_eq!(v.key_scale(0, 16.0, 2.0), 1.0);
    }

    #[test]
    fn shot_bars_grab_the_nearer_end_or_the_middle() {
        assert_eq!(shot_part(100.0, 200.0, 103.0), Some(ShotPart::Start));
        assert_eq!(shot_part(100.0, 200.0, 204.0), Some(ShotPart::End));
        assert_eq!(shot_part(100.0, 200.0, 150.0), Some(ShotPart::Body));
        assert_eq!(shot_part(100.0, 200.0, 90.0), None);
        // A bar narrower than both edges: the nearer end.
        assert_eq!(shot_part(100.0, 104.0, 103.5), Some(ShotPart::End));
    }

    #[test]
    fn dragged_ends_never_cross() {
        let s = PovShot::new("S", 1, Tick::new(100.0), Tick::new(200.0));
        let d = dragged_shot(&s, ShotPart::Start, 250.0);
        assert_eq!((d.start.0, d.end.0), (199.0, 200.0));
        let d = dragged_shot(&s, ShotPart::End, 50.0);
        assert_eq!((d.start.0, d.end.0), (100.0, 101.0));
        let d = dragged_shot(&s, ShotPart::Body, 300.0);
        assert_eq!((d.start.0, d.end.0), (300.0, 400.0));
    }
}
