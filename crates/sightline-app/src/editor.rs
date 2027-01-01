//! Phase 2 editing: camera paths and their keyframes, selection, viewport
//! picking and dragging, undo/redo, the path camera preview, and opening and
//! saving `.sightline` projects.
//!
//! The editable state is [`Document`]. Every edit, from any system or the
//! UI, changes the document in place; [`settle_history`] turns finished
//! edits into undo steps (see [`History`]). Nothing here converts
//! coordinates itself: positions go through `sightline_core::coords` (via
//! `scene::world_pos` and `coords::world_to_source`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::input::EguiWantsInput;
use sightline_core::coords;
use sightline_core::impact::Impact;
use sightline_core::interp::{DoubleInterp, QuatInterp};
use sightline_core::preset_link::{opened_note, waiting};
use sightline_core::{
    CamPose, CameraKey, CameraPath, FollowCamera, PathEvaluator, PovShot, QEulerAngles, Tick,
    TickRate,
};
use sightline_demo::Timeline;
use sightline_demo::ragdoll::{ATTACHMENTS, BODY_SECONDS, Bodies};

use crate::asks::{self, Answer, Question};
use crate::bindings::{Action, Bindings};
use crate::camera::{CameraMove, FlyCam, PathView, ViewportCamera, ViewportRect};
use crate::demo::{AppConfig, DemoStatus, DemoTimeline, OpenDemo};
use crate::key_gizmo::KeyGizmo;
use crate::playback::{self, Playback};
use crate::project::{Document, FreeCamera, History, Item, ProjectFile, ViewState, with_extension};
use crate::scene::{MapStatus, world_pos};
use crate::settings::{RecentProject, UserSettingsFile};

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Document::new_project())
            .init_resource::<History>()
            .init_resource::<Selection>()
            .insert_resource(ProjectState::of(&Document::new_project()))
            .init_resource::<PathPreview>()
            .init_resource::<KeyDrag>()
            .init_resource::<CurveHover>()
            .init_resource::<Clipboard>()
            .init_resource::<crate::follow_aim::FollowAims>()
            .init_resource::<crate::path_view::PathSamples>()
            .init_resource::<crate::key_gizmo::KeyGizmo>()
            .add_message::<OpenProject>()
            .add_message::<SaveProject>()
            .add_message::<NewProject>()
            .add_message::<ProjectEvent>()
            .add_message::<Invoke>()
            .insert_gizmo_config(
                crate::path_view::PathGizmos,
                crate::path_view::path_gizmo_config(),
            )
            .insert_gizmo_config(
                crate::key_gizmo::KeyGizmos,
                crate::key_gizmo::key_gizmo_config(),
            )
            .add_systems(Startup, load_startup_project)
            .add_systems(
                Update,
                (
                    (
                        open_project,
                        new_project,
                        // In the frame the save was asked for: a later one
                        // could be an add-on picture's, at another tick.
                        save_project.after(crate::files::poll_dialog),
                    ),
                    (jump_on_demo_load, forget_aims)
                        .run_if(resource_exists_and_changed::<DemoTimeline>)
                        .after(playback::reset_on_new_demo)
                        .after(crate::camera::frame_new_demo),
                    hotkeys,
                    crate::path_view::update_samples,
                    curve_hover,
                    crate::key_gizmo::key_gizmo,
                    pick_and_drag,
                    settle_history,
                    watch_selected_shot,
                    update_path_view
                        .after(playback::advance_clock)
                        .before(crate::camera::apply_transform),
                    crate::path_view::draw_paths,
                )
                    .chain(),
            );
    }
}

/// The project read for `--project`, handed over by `main`.
#[derive(Resource, Default)]
pub struct StartupProject {
    pub project: Option<ProjectFile>,
    /// It asks for more than its cameras, so it waits for the player's word
    /// (`asks`). It comes this way and not in [`ProjectState`], which
    /// [`EditorPlugin`] makes anew.
    pub question: Option<Question>,
}

#[derive(Message, Clone, Debug)]
pub struct OpenProject(pub PathBuf);

#[derive(Message, Clone, Debug)]
pub struct SaveProject(pub PathBuf);

#[derive(Message, Clone, Debug, Default)]
pub struct NewProject;

/// An editor action chosen in a menu or toolbar (Add key, Delete key,
/// Undo, Redo, Free/Path camera): handled exactly like its hotkey.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invoke(pub Action);

/// What happened to the project file: feeds the recent list (`files`) and
/// the unsaved-changes guard, which waits for `Saved` before going on.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum ProjectEvent {
    Opened(RecentProject),
    Saved(RecentProject),
    SaveFailed,
}

/// The recent-list entry for a project file.
pub fn recent_entry(file: &Path, map: Option<&Path>, paths: usize) -> RecentProject {
    RecentProject {
        path: absolute(file),
        map: map
            .and_then(Path::file_stem)
            .map(|s| s.to_string_lossy().into_owned()),
        paths,
        opened: crate::settings::unix_now(),
    }
}

/// The active path, the selected keys on it, and the selected POV shot.
/// A selected shot replaces the keys: selecting one clears the other
/// ([`Selection::path_key`], [`Selection::shot`]). The active path stays,
/// so the path camera and Render keep working while a shot is selected.
///
/// Several keys of the active path can be selected at once (multi-key
/// editing). `key` is the *active* key (the one the Key card and the gizmo
/// show; the only one a project file saves) and `others` holds the whole
/// ticks of the remaining selected keys. Ticks, not indices, so keys that
/// are added, moved or re-sorted don't shift the group. Invariants (kept by
/// the helpers and by [`Selection::clamp`]): `others` never holds the active
/// key's own tick, only keys that exist, and is empty when `key` is `None`.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct Selection {
    pub path: usize,
    pub key: Option<usize>,
    pub shot: Option<usize>,
    others: BTreeSet<i64>,
}

/// A key's whole tick, the way the selection names it. A cast that
/// saturates (and sends NaN to 0), so a hostile project's tick never panics
/// here; sums of these go through the saturating helpers below.
pub fn key_tick(key: &CameraKey) -> i64 {
    key.tick.0.round() as i64
}

/// The furthest from tick 0 an edit may put a key: the range `Tick::round`
/// speaks (an `i32`). A demo is nowhere near it; the limit exists so no sum
/// of ticks can overflow an `i64` or wrap in a cast, and no key can be given
/// a NaN or infinite tick by a stretch.
pub const TICK_LIMIT: i64 = i32::MAX as i64;

/// A tick an edit may write: finite and within [`TICK_LIMIT`].
pub fn tick_in_range(t: f64) -> bool {
    t.is_finite() && t.abs() <= TICK_LIMIT as f64
}

impl Selection {
    /// Path `path`, key `key`, no shot.
    pub fn path_key(path: usize, key: Option<usize>) -> Self {
        Self {
            path,
            key,
            shot: None,
            others: BTreeSet::new(),
        }
    }

    /// Select POV shot `i`, keeping the active path.
    pub fn select_shot(&mut self, i: usize) {
        self.key = None;
        self.others.clear();
        self.shot = Some(i);
    }

    /// Keep the indices valid after the document changed under them. Keys
    /// that no longer exist drop out of the selection; if the active key is
    /// gone, another selected key takes its place.
    pub fn clamp(&mut self, doc: &Document) {
        self.path = self.path.min(doc.paths.len().saturating_sub(1));
        let keys = doc.paths.get(self.path).map_or(&[][..], |p| p.keys());
        if self.key.is_some_and(|k| k >= keys.len()) {
            self.key = None;
        }
        if self.shot.is_some_and(|s| s >= doc.shots.len()) {
            self.shot = None;
        }
        if self.shot.is_some() {
            self.key = None;
        }
        if self.others.is_empty() {
            return;
        }
        if self.shot.is_some() {
            self.others.clear();
            return;
        }
        self.others
            .retain(|t| keys.iter().any(|k| key_tick(k) == *t));
        if let Some(k) = self.key {
            self.others.remove(&key_tick(&keys[k]));
        } else if let Some(t) = self.others.pop_last() {
            self.key = keys.iter().position(|k| key_tick(k) == t);
        }
    }

    /// The same path, keys and shot in `after`, wherever they are there now.
    /// What is gone drops out as in [`Selection::clamp`].
    pub fn carried(&self, before: &Document, after: &Document) -> Self {
        let path = self.active(before);
        let shot = self.active_shot(before);
        let found = path.and_then(|p| after.paths.iter().position(|q| q.id == p.id));
        let mut new = Self {
            path: found.unwrap_or(self.path),
            shot: shot.and_then(|s| after.shots.iter().position(|q| q.id == s.id)),
            ..Self::default()
        };
        if let (Some(i), Some(p)) = (found, path) {
            new.others = self.selected_ticks(before);
            let active = self.key.and_then(|k| p.keys().get(k)).map(key_tick);
            let keys = after.paths[i].keys();
            new.key = active.and_then(|t| keys.iter().position(|k| key_tick(k) == t));
        }
        new.clamp(after);
        new
    }

    pub fn active<'a>(&self, doc: &'a Document) -> Option<&'a CameraPath> {
        doc.paths.get(self.path)
    }

    pub fn active_shot<'a>(&self, doc: &'a Document) -> Option<&'a PovShot> {
        self.shot.and_then(|s| doc.shots.get(s))
    }

    /// How many keys are selected on the active path.
    pub fn count(&self) -> usize {
        usize::from(self.key.is_some()) + self.others.len()
    }

    /// The other selected keys (not the active one) number this many.
    pub fn more(&self) -> usize {
        self.others.len()
    }

    /// Key `index` (which is `key` on the active path) is selected: it is
    /// the active key or one of the others.
    pub fn is_selected(&self, index: usize, key: &CameraKey) -> bool {
        self.key == Some(index) || self.others.contains(&key_tick(key))
    }

    /// The whole ticks of every selected key on the active path, the active
    /// key's included.
    pub fn selected_ticks(&self, doc: &Document) -> BTreeSet<i64> {
        let mut ticks = self.others.clone();
        if let Some(k) = self
            .key
            .and_then(|k| doc.paths.get(self.path)?.keys().get(k))
        {
            ticks.insert(key_tick(k));
        }
        ticks
    }

    /// The indices of the selected keys on the active path, ascending.
    pub fn selected_indices(&self, doc: &Document) -> Vec<usize> {
        let Some(path) = doc.paths.get(self.path) else {
            return Vec::new();
        };
        path.keys()
            .iter()
            .enumerate()
            .filter(|(i, k)| self.is_selected(*i, k))
            .map(|(i, _)| i)
            .collect()
    }

    /// Select only key `index` of path `path`.
    pub fn select_only(&mut self, path: usize, index: usize) {
        *self = Self::path_key(path, Some(index));
    }

    /// Make `path` the active path with no key and no shot selected.
    pub fn select_path(&mut self, path: usize) {
        *self = Self::path_key(path, None);
    }

    /// Select nothing on the path (the path and a selected shot stay).
    pub fn clear_keys(&mut self) {
        self.key = None;
        self.others.clear();
    }

    /// Add key `index` of path `path` to the selection, or take it out if
    /// it is selected (Ctrl+click on the timeline, Shift+click in the
    /// viewport). A key added becomes the active one. On another path it
    /// selects just that key.
    pub fn toggle(&mut self, doc: &Document, path: usize, index: usize) {
        let Some(keys) = doc.paths.get(path).map(|p| p.keys()) else {
            return;
        };
        let Some(tick) = keys.get(index).map(key_tick) else {
            return;
        };
        if path != self.path || self.shot.is_some() {
            self.select_only(path, index);
            return;
        }
        if self.key == Some(index) {
            // Take the active key out; another selected key takes over.
            self.key = None;
            if let Some(t) = self.others.pop_last() {
                self.key = keys.iter().position(|k| key_tick(k) == t);
            }
        } else if !self.others.remove(&tick) {
            if let Some(k) = self.key.and_then(|k| keys.get(k)) {
                self.others.insert(key_tick(k));
            }
            self.key = Some(index);
        }
    }

    /// Select every key from the active key to `index` (Shift+click on the
    /// timeline), keeping the active key as the anchor. With no active key
    /// on the path it selects just `index`.
    pub fn select_range(&mut self, doc: &Document, path: usize, index: usize) {
        let anchor = self
            .key
            .filter(|_| path == self.path && self.shot.is_none());
        let Some(keys) = doc.paths.get(path).map(|p| p.keys()) else {
            return;
        };
        if index >= keys.len() {
            return;
        }
        let Some(anchor) = anchor.filter(|a| *a < keys.len()) else {
            self.select_only(path, index);
            return;
        };
        let (lo, hi) = (anchor.min(index), anchor.max(index));
        self.others = keys[lo..=hi]
            .iter()
            .map(key_tick)
            .filter(|t| *t != key_tick(&keys[anchor]))
            .collect();
        self.key = Some(anchor);
    }

    /// Select every key of the active path (Ctrl+A). The active key stays if
    /// there is one, else the first key becomes it.
    pub fn select_all(&mut self, doc: &Document) {
        let Some(keys) = doc.paths.get(self.path).map(|p| p.keys()) else {
            return;
        };
        if keys.is_empty() {
            return;
        }
        self.shot = None;
        let active = self.key.filter(|k| *k < keys.len()).unwrap_or(0);
        self.key = Some(active);
        let own = key_tick(&keys[active]);
        self.others = keys.iter().map(key_tick).filter(|t| *t != own).collect();
    }

    /// Select the keys `indices` of path `path` (a box drag on the
    /// timeline). With `add` they join the keys already selected on that
    /// path, which keep their active key; else they replace them and the
    /// first becomes active.
    pub fn select_set(&mut self, doc: &Document, path: usize, indices: &[usize], add: bool) {
        let Some(keys) = doc.paths.get(path).map(|p| p.keys()) else {
            return;
        };
        let mut ticks: BTreeSet<i64> = indices
            .iter()
            .filter_map(|i| keys.get(*i))
            .map(key_tick)
            .collect();
        let mut active = ticks.first().copied();
        if add && path == self.path && self.shot.is_none() {
            if let Some(a) = self.key.and_then(|k| keys.get(k)).map(key_tick) {
                active = Some(a);
            }
            ticks.extend(self.selected_ticks(doc));
        }
        self.path = path;
        self.set_ticks(doc, active, &ticks);
    }

    /// Select exactly the keys at `ticks` of the active path, `active`
    /// among them the active one (used after keys were moved or pasted).
    fn set_ticks(&mut self, doc: &Document, active: Option<i64>, ticks: &BTreeSet<i64>) {
        let keys = doc.paths.get(self.path).map_or(&[][..], |p| p.keys());
        self.shot = None;
        self.key = active.and_then(|a| keys.iter().position(|k| key_tick(k) == a));
        self.others = ticks
            .iter()
            .copied()
            .filter(|t| Some(*t) != active)
            .collect();
        self.clamp(doc);
    }
}

// ---------------------------------------------------------------------------
// Several keys at once: move, nudge and stretch in time, copy and paste.

/// Replace every key of `path` with `keys` (sorted, unique ticks, as given).
/// `CameraPath` keeps its keys private, so this empties it and puts them
/// back; the interpolators, `hold` and `visuals` stay.
fn set_keys(path: &mut CameraPath, keys: &[CameraKey]) {
    while !path.keys().is_empty() {
        path.remove(path.keys().len() - 1);
    }
    for k in keys {
        path.insert(*k);
    }
}

/// A path's keys and which of them are selected, as they were when a group
/// edit began. A drag retimes from the snapshot every frame, never from the
/// previous frame, so rounding doesn't build up and a refused frame (two
/// keys on one tick) doesn't lose the group's shape.
#[derive(Clone, Debug, PartialEq)]
pub struct KeySnapshot {
    path: usize,
    keys: Vec<CameraKey>,
    /// The ticks that move.
    selected: BTreeSet<i64>,
    /// The selection as it was: the active key's tick and every selected
    /// tick (it can be fewer than `selected`: a whole-path edit).
    sel_active: Option<i64>,
    sel_ticks: BTreeSet<i64>,
    /// What the path was as an impact shot: a drag back to where it began
    /// is one again.
    impact: Option<Impact>,
}

impl KeySnapshot {
    /// The selected keys of the active path; `None` with nothing selected.
    pub fn take(doc: &Document, sel: &Selection) -> Option<Self> {
        let path = doc.paths.get(sel.path)?;
        let selected = sel.selected_ticks(doc);
        if selected.is_empty() {
            return None;
        }
        Some(Self {
            path: sel.path,
            keys: path.keys().to_vec(),
            sel_active: sel.key.and_then(|k| path.keys().get(k)).map(key_tick),
            sel_ticks: selected.clone(),
            selected,
            impact: path.impact().copied(),
        })
    }

    /// Every key of path `path` moves; the selection stays what it is.
    pub fn whole_path(doc: &Document, sel: &Selection, path: usize) -> Option<Self> {
        let impact = doc.paths.get(path)?.impact().copied();
        let keys = doc.paths[path].keys().to_vec();
        if keys.is_empty() {
            return None;
        }
        let mine = sel.path == path;
        Some(Self {
            path,
            selected: keys.iter().map(key_tick).collect(),
            sel_active: mine
                .then(|| sel.key.and_then(|k| keys.get(k)).map(key_tick))
                .flatten(),
            sel_ticks: if mine {
                sel.selected_ticks(doc)
            } else {
                BTreeSet::new()
            },
            keys,
            impact,
        })
    }

    /// The first and last tick that moves.
    pub fn span(&self) -> (i64, i64) {
        (
            self.selected.first().copied().unwrap_or(0),
            self.selected.last().copied().unwrap_or(0),
        )
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.selected.len()
    }

    /// The move nearest `shift` (in ticks) that keeps the whole group within
    /// `lo..=hi`, or `None` when no move does (the group is wider than the
    /// range): a refusal, never a clamp that leaves one end outside.
    pub fn clamp_shift(&self, shift: i64, lo: i64, hi: i64) -> Option<i64> {
        let (first, last) = self.span();
        let least = i128::from(lo) - i128::from(first);
        let most = i128::from(hi) - i128::from(last);
        if least > most {
            return None;
        }
        i64::try_from(i128::from(shift).clamp(least, most)).ok()
    }

    /// Whether stretching `from` onto `to` keeps every selected key inside
    /// `lo..=hi`, each rounded to a whole tick as `retime` does. A key that is
    /// already outside may stay where it is, never move further out; a tick
    /// that isn't finite never fits. A span that would reach or pass its
    /// other end (`to.1 <= to.0`, or NaN) never fits either, whatever the
    /// caller asked for: a stretch never turns the keys round or puts them on
    /// one tick (round 6: keys past the demo's end could ask for that).
    pub fn stretch_fits(&self, from: (f64, f64), to: (f64, f64), lo: i64, hi: i64) -> bool {
        if from.1 > from.0 && to.1.partial_cmp(&to.0) != Some(std::cmp::Ordering::Greater) {
            return false;
        }
        self.selected.iter().all(|&old| {
            let t = stretched(old as f64, from, to).round();
            t.is_finite() && t >= lo.min(old) as f64 && t <= hi.max(old) as f64
        })
    }
}

/// Stretch the snapshot's selected keys from the span `from` onto `to`, each
/// rounded to a whole tick. The one stretch write path (the timeline's
/// bracket and [`set_length`]). Refused, with nothing written, when
/// [`KeySnapshot::stretch_fits`] says no for `range` (none: no demo limit) or
/// two keys would share a tick.
pub fn stretch(
    doc: &mut Document,
    sel: &mut Selection,
    snap: &KeySnapshot,
    from: (f64, f64),
    to: (f64, f64),
    range: Option<(i64, i64)>,
) -> bool {
    let (lo, hi) = range.unwrap_or((i64::MIN, i64::MAX));
    snap.stretch_fits(from, to, lo, hi) && retime(doc, sel, snap, |t| stretched(t, from, to))
}

/// Where tick `t` goes when the span `from` is stretched onto `to`
/// (both `(first, last)`); a span of no length just moves.
pub fn stretched(t: f64, from: (f64, f64), to: (f64, f64)) -> f64 {
    if from.1 > from.0 {
        to.0 + (t - from.0) * (to.1 - to.0) / (from.1 - from.0)
    } else {
        t + (to.0 - from.0)
    }
}

/// Retime the snapshot's selected keys with `f` (old tick to new tick, each
/// rounded to a whole tick) and write the result to the document. The
/// selection follows the keys. Returns false, with the keys back as the
/// snapshot had them, when two keys would share a tick (a selected key
/// landing on another selected or an unselected one).
pub fn retime(
    doc: &mut Document,
    sel: &mut Selection,
    snap: &KeySnapshot,
    f: impl Fn(f64) -> f64,
) -> bool {
    let Some(path) = doc.paths.get_mut(snap.path) else {
        return false;
    };
    let mut keys = snap.keys.clone();
    let mut moved = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut clash = false;
    for k in &mut keys {
        let old = key_tick(k);
        if snap.selected.contains(&old) {
            let t = f(k.tick.0).round();
            // A tick that isn't finite or is out of range (a stretch of
            // f64::MAX, a NaN) is a refusal, not a key at tick 0.
            if !tick_in_range(t) {
                clash = true;
                continue;
            }
            k.tick = Tick::new(t);
            moved.insert(old, key_tick(k));
        }
        clash |= !used.insert(key_tick(k));
    }
    let follow = |t: i64| moved.get(&t).copied().unwrap_or(t);
    if clash {
        if path.keys() != snap.keys.as_slice() {
            set_keys(path, &snap.keys);
            path.restore_impact(snap.impact);
        }
        if sel.path == snap.path {
            sel.set_ticks(doc, snap.sel_active, &snap.sel_ticks);
        }
        return false;
    }
    keys.sort_by(|a, b| a.tick.0.total_cmp(&b.tick.0));
    if path.keys() != keys.as_slice() {
        set_keys(path, &keys);
        if keys == snap.keys {
            path.restore_impact(snap.impact);
        }
    }
    if sel.path == snap.path {
        let ticks = snap.sel_ticks.iter().map(|t| follow(*t)).collect();
        sel.set_ticks(doc, snap.sel_active.map(follow), &ticks);
    }
    true
}

/// How far a nudge action moves the keys: one tick, or one second of demo
/// time as whole ticks.
pub fn nudge_ticks(action: Action, rate: TickRate) -> i64 {
    // A rate from a hostile project can be anything: a second is at least a
    // tick and at most the tick limit, whatever the float says.
    let second = (rate.ticks_in(1.0).round() as i64).clamp(1, TICK_LIMIT);
    match action {
        Action::NudgeBack => -1,
        Action::NudgeForward => 1,
        Action::NudgeSecondBack => -second,
        Action::NudgeSecondForward => second,
        _ => 0,
    }
}

/// Move the selected keys by `ticks` (negative = earlier), within the demo's
/// ticks `range` when it is known. False when a key would leave the range or
/// land on another.
pub fn nudge(
    doc: &mut Document,
    sel: &mut Selection,
    ticks: i64,
    range: Option<(Tick, Tick)>,
) -> bool {
    let Some(snap) = KeySnapshot::take(doc, sel) else {
        return false;
    };
    if let Some((lo, hi)) = range {
        let (first, last) = snap.span();
        if first.saturating_add(ticks) < i64::from(lo.round())
            || last.saturating_add(ticks) > i64::from(hi.round())
        {
            return false;
        }
    }
    retime(doc, sel, &snap, |t| t + ticks as f64)
}

/// Move path `path` so its first key sits on `tick`, keeping the spacing
/// (right-click > Move path to playhead).
pub fn move_path_to(
    doc: &mut Document,
    sel: &mut Selection,
    path: usize,
    tick: Tick,
    range: Option<(Tick, Tick)>,
) -> bool {
    let Some(snap) = KeySnapshot::whole_path(doc, sel, path) else {
        return false;
    };
    let (first, last) = snap.span();
    let shift = i64::from(tick.round()).saturating_sub(first);
    if let Some((lo, hi)) = range
        && (first.saturating_add(shift) < i64::from(lo.round())
            || last.saturating_add(shift) > i64::from(hi.round()))
    {
        return false;
    }
    retime(doc, sel, &snap, |t| t + shift as f64)
}

/// Stretch the selected keys (or, with fewer than two selected, the whole
/// active path) to `length` ticks, the first key staying where it is. False
/// when the length isn't positive, a key would leave `range` or two keys
/// would end up on one tick.
pub fn set_length(
    doc: &mut Document,
    sel: &mut Selection,
    length: i64,
    range: Option<(Tick, Tick)>,
) -> bool {
    let snap = if sel.count() >= 2 {
        KeySnapshot::take(doc, sel)
    } else {
        KeySnapshot::whole_path(doc, sel, sel.path)
    };
    let Some(snap) = snap else {
        return false;
    };
    let (first, last) = snap.span();
    if length <= 0 || last == first {
        return false;
    }
    if first.saturating_add(length).unsigned_abs() > TICK_LIMIT as u64 {
        return false;
    }
    let from = (first as f64, last as f64);
    let to = (first as f64, (first + length) as f64);
    // Every key, not just the last, must stay inside the demo (or no
    // further out than it already was).
    let range = range.map(|(lo, hi)| (i64::from(lo.round()), i64::from(hi.round())));
    stretch(doc, sel, &snap, from, to, range)
}

/// Keys copied with Ctrl+C. Lives as long as the app is open, so it carries
/// into another path or project. `pending` is a paste waiting for the user's
/// answer to "Replace those keys?".
#[derive(Resource, Default, Debug)]
pub struct Clipboard {
    keys: Vec<CameraKey>,
    /// The map of the demo the keys were copied on.
    map: Option<String>,
    pub pending: Option<PendingPaste>,
    /// How many times the user chose Replace in the prompt this session; the
    /// prompt offers "Always replace" from the second.
    pub replaced: u32,
}

impl Clipboard {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Put `keys` (sorted by tick) on the clipboard.
    pub fn set(&mut self, keys: Vec<CameraKey>, map: Option<String>) {
        self.keys = keys;
        self.map = map;
    }
}

/// The gizmo's group move: put each key of `group` (whole tick, Source
/// position when the drag began) at its start plus `step`, leaving its time,
/// rotation and FOV alone. Ticks no longer on the path are skipped. Moving a
/// key in space never changes its tick, so this can't collide.
pub fn move_keys_by(path: &mut CameraPath, group: &[(i64, [f64; 3])], step: [f64; 3]) {
    for (tick, start) in group {
        if let Some(i) = path.keys().iter().position(|k| key_tick(k) == *tick) {
            let mut k = path.keys()[i];
            k.pos = [start[0] + step[0], start[1] + step[1], start[2] + step[2]];
            path.replace(i, k);
        }
    }
}

/// A paste that landed on taken ticks and waits for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingPaste {
    /// The tick of the first pasted key.
    pub tick: i64,
    /// How many existing keys it would replace.
    pub taken: usize,
    /// The path it would paste onto (an index into the document's paths).
    pub path: usize,
    /// That path's key ticks when the prompt opened. If they differ later the
    /// question is about keys that no longer exist, so the prompt is dropped.
    pub fingerprint: Vec<i64>,
}

/// The key ticks of path `i`, or `None` if there is no such path.
pub fn key_fingerprint(doc: &Document, i: usize) -> Option<Vec<i64>> {
    doc.paths
        .get(i)
        .map(|p| p.keys().iter().map(key_tick).collect())
}

/// Whether `pending` still describes the document: its target path exists,
/// is still the one a paste would go onto, and has the same keys' ticks.
pub fn pending_valid(pending: &PendingPaste, doc: &Document, sel: &Selection) -> bool {
    let target = sel.path.min(doc.paths.len().saturating_sub(1));
    target == pending.path
        && key_fingerprint(doc, pending.path).is_some_and(|f| f == pending.fingerprint)
}

/// What [`paste`] did.
#[derive(Clone, Debug, PartialEq)]
pub enum Paste {
    /// `count` keys went in, `replaced` of them over existing keys.
    Done {
        count: usize,
        replaced: usize,
    },
    /// `n` pasted keys would land on existing keys; nothing changed.
    Taken(usize),
    /// A pasted key would fall outside the demo; nothing changed.
    OutOfDemo,
    /// Two copied keys would land on one whole tick; nothing changed.
    Overlap,
    Empty,
}

/// The selected keys of the active path, in tick order (Ctrl+C). Empty with
/// a POV shot selected.
pub fn copy_selected(doc: &Document, sel: &Selection) -> Vec<CameraKey> {
    if sel.shot.is_some() {
        return Vec::new();
    }
    let Some(path) = doc.paths.get(sel.path) else {
        return Vec::new();
    };
    sel.selected_indices(doc)
        .into_iter()
        .map(|i| path.keys()[i])
        .collect()
}

/// Both maps are known and differ.
pub fn other_map(copied_on: Option<&str>, now: Option<&str>) -> bool {
    matches!((copied_on, now), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b))
}

/// Paste `keys` (sorted) on the active path (a new one if there is none) with
/// the first key on whole tick `at`, keeping the spacing; the pasted keys
/// become the selection. Refuses, changing nothing, when a key would leave
/// `range` or, unless `replace`, when a key would land on an existing one.
pub fn paste(
    doc: &mut Document,
    sel: &mut Selection,
    keys: &[CameraKey],
    at: i64,
    range: Option<(Tick, Tick)>,
    replace: bool,
) -> Paste {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return Paste::Empty;
    };
    let shift = at.saturating_sub(key_tick(first));
    let moved = |k: &CameraKey| key_tick(k).saturating_add(shift);
    // No pasted key may land outside the tick limit (with or without a demo's
    // range), so the sums above never wrap and nothing is cast down.
    if keys
        .iter()
        .any(|k| moved(k).unsigned_abs() > TICK_LIMIT as u64)
    {
        return Paste::OutOfDemo;
    }
    if let Some((lo, hi)) = range
        && (moved(first) < i64::from(lo.round()) || moved(last) > i64::from(hi.round()))
    {
        return Paste::OutOfDemo;
    }
    // Each key keeps its own tick: two that round onto one would merge.
    // (Checked after the range, where `moved` can no longer saturate.)
    let mut landing = BTreeSet::new();
    if !keys.iter().all(|k| landing.insert(moved(k))) {
        return Paste::Overlap;
    }
    let target = sel.path.min(doc.paths.len().saturating_sub(1));
    let taken = doc.paths.get(target).map_or(0, |p| {
        keys.iter()
            .filter(|k| {
                let t = moved(k);
                p.keys().iter().any(|e| key_tick(e) == t)
            })
            .count()
    });
    if taken > 0 && !replace {
        return Paste::Taken(taken);
    }
    if doc.paths.is_empty() {
        new_path(doc, sel);
    } else {
        sel.path = target;
    }
    let path = &mut doc.paths[sel.path];
    let mut ticks = BTreeSet::new();
    for k in keys {
        let mut k = *k;
        k.tick = Tick::new(moved(&k) as f64);
        ticks.insert(key_tick(&k));
        path.insert(k);
    }
    sel.set_ticks(doc, ticks.first().copied(), &ticks);
    Paste::Done {
        count: ticks.len(),
        replaced: taken,
    }
}

/// Paste the clipboard at `at` and report it (a toast through `state`).
/// Taken ticks without `replace` leave a [`PendingPaste`] for the prompt.
/// `auto` is a replace nobody was asked about (the setting): the toast then
/// says how to undo it, `undo_hint` being the Undo chord.
#[allow(clippy::too_many_arguments)] // one call from the keys, one from the prompt
pub fn paste_clipboard(
    doc: &mut Document,
    sel: &mut Selection,
    clip: &mut Clipboard,
    state: &mut ProjectState,
    at: i64,
    range: Option<(Tick, Tick)>,
    replace: bool,
    auto: bool,
    now_map: Option<&str>,
    undo_hint: &str,
) {
    clip.pending = None;
    let keys = clip.keys.clone();
    match paste(doc, sel, &keys, at, range, replace) {
        Paste::Done { count, replaced } => {
            let s = if count == 1 { "" } else { "s" };
            let mut text = format!("Pasted {count} key{s} at tick {at}.");
            if replaced > 0 {
                let r = if replaced == 1 { "" } else { "s" };
                text = format!("Pasted {count} key{s} at tick {at}, replacing {replaced} key{r}.");
                if auto {
                    text.push_str(&format!(" {undo_hint} puts them back."));
                }
            }
            if other_map(clip.map.as_deref(), now_map) {
                text.push_str(&format!(
                    " Careful: they were copied on {}, this demo is {}.",
                    clip.map.as_deref().unwrap_or("another map"),
                    now_map.unwrap_or("another map")
                ));
            }
            state.info(text);
        }
        Paste::Taken(taken) => {
            let path = sel.path.min(doc.paths.len().saturating_sub(1));
            clip.pending = Some(PendingPaste {
                tick: at,
                taken,
                path,
                fingerprint: key_fingerprint(doc, path).unwrap_or_default(),
            });
        }
        Paste::OutOfDemo => state.info("Can't paste there: the keys would run past the demo."),
        Paste::Overlap => state.info("Can't paste: two of the copied keys would land on one tick."),
        Paste::Empty => state.info("Nothing copied yet: select keys and copy them first."),
    }
}

/// "<name> copy", then "<name> copy 2", … not used by any path yet.
fn copy_name(doc: &Document, name: &str) -> String {
    let taken = |n: &str| doc.paths.iter().any(|p| p.name == n);
    let first = format!("{name} copy");
    if !taken(&first) {
        return first;
    }
    (2..)
        .map(|n| format!("{first} {n}"))
        .find(|n| !taken(n))
        .expect("unbounded")
}

/// Copy path `i` (keys, the three interpolators, `hold` and `visuals`) as
/// "<name> copy", right after it, and make the copy the active path. The
/// copy is queued for rendering. Returns its index.
pub fn duplicate_path(doc: &mut Document, sel: &mut Selection, i: usize) -> Option<usize> {
    let mut copy = doc.paths.get(i)?.clone();
    copy.name = copy_name(doc, &copy.name);
    copy.left_out = false;
    doc.paths.insert(i + 1, copy);
    doc.place_after(Item::Path(i + 1), Item::Path(i));
    sel.select_path(i + 1);
    Some(i + 1)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Info(String),
    Error(String),
}

/// A camera audition belongs to one exact take. Never put it in the
/// document: saving, recording and undo must only see assigned cameras.
#[derive(Debug)]
pub struct CameraTrial {
    index: usize,
    original: PovShot,
    preview: PovShot,
}

impl CameraTrial {
    pub fn new(index: usize, shot: &PovShot, follow: Option<FollowCamera>) -> Self {
        let mut preview = shot.clone();
        preview.follow = follow;
        Self {
            index,
            original: shot.clone(),
            preview,
        }
    }

    pub fn current(&self, sel: &Selection, doc: &Document) -> Option<&PovShot> {
        (sel.shot == Some(self.index) && doc.shots.get(self.index) == Some(&self.original))
            .then_some(&self.preview)
    }

    pub fn camera(&mut self) -> (&mut Option<FollowCamera>, &mut Option<f64>) {
        (&mut self.preview.follow, &mut self.preview.fov)
    }

    /// Put the auditioned camera on the shot, one undo step. Only the
    /// camera changes: the take isn't re-trimmed to another life. But a take
    /// that ran on after the death on the body, given a camera that doesn't
    /// stay on it, is cut to the death in the same step (false, nothing
    /// changed, if too little would be left).
    pub fn assign(self, sel: &Selection, doc: &mut Document, tl: Option<&Timeline>) -> bool {
        if self.current(sel, doc).is_none() {
            return false;
        }
        let past_end = tl
            .and_then(|tl| shot_bounds(tl, &self.preview))
            .filter(|b| self.preview.end.0 > f64::from(b.hi));
        edit_shot(doc, self.index, self.preview, past_end, ShotDrag::Trim)
    }

    /// Keep a second angle alongside the original. Never shorten the new
    /// take silently (e.g. when leaving a body camera after death).
    pub fn save_angle(
        &self,
        sel: &mut Selection,
        doc: &mut Document,
        tl: &Timeline,
    ) -> Result<(), &'static str> {
        let mut shot = self
            .current(sel, doc)
            .ok_or("The original shot changed. Try that angle again.")?
            .clone();
        let bounds =
            shot_bounds(tl, &shot).ok_or("This camera needs a living player at the start.")?;
        if shot.start.0 < f64::from(bounds.lo)
            || shot.start.0 > f64::from(bounds.last_start)
            || shot.end.0 > f64::from(bounds.hi)
            || shot.end <= shot.start
        {
            return Err(
                "This angle can't cover the original range. Trim the shot or choose a body camera.",
            );
        }
        shot.name = unique_name(doc, &format!("{} · angle", shot.name));
        shot.left_out = true;
        shot.id = 0;
        let index = doc.shots.len();
        doc.shots.push(shot);
        doc.place_after(Item::Shot(index), Item::Shot(self.index));
        sel.select_shot(index);
        Ok(())
    }

    /// Whether the auditioned camera differs from the shot's.
    pub fn changes_camera(&self) -> bool {
        (self.preview.follow, self.preview.fov) != (self.original.follow, self.original.fov)
    }
}

/// Project file state (window title, unsaved mark, notices).
#[derive(Resource, Debug, Default)]
pub struct ProjectState {
    /// The file the document was last opened from or saved to.
    pub file: Option<PathBuf>,
    /// The document as last opened or saved, for the unsaved-changes mark.
    saved: Document,
    pub message: Option<Notice>,
    /// Playhead and free camera to put back once the project's demo has
    /// loaded (project v2 `view`).
    pub pending_view: Option<ViewState>,
    pub trial: Option<CameraTrial>,
    /// A project that isn't open yet: it asks for more than its cameras,
    /// and the player hasn't answered (`asks`).
    pub question: Option<Question>,
    /// The shot list's collapsed folders (project v5 `view.collapsed`): a
    /// view setting, so it never marks the project unsaved.
    pub collapsed: BTreeSet<u32>,
    /// Counts New and Open: ids are unique only within one document, so
    /// something found again by id (Play in CS2's live look) checks this too.
    pub generation: u64,
}

impl ProjectState {
    /// The state of a session that starts with `doc`, not marked unsaved.
    fn of(doc: &Document) -> Self {
        Self {
            saved: doc.clone(),
            ..Self::default()
        }
    }

    pub fn is_dirty(&self, doc: &Document) -> bool {
        self.saved != *doc
    }

    pub fn info(&mut self, s: impl Into<String>) {
        self.message = Some(Notice::Info(s.into()));
    }

    pub fn error(&mut self, s: impl Into<String>) {
        self.message = Some(Notice::Error(s.into()));
    }

    fn opened(&mut self, file: Option<PathBuf>, doc: &Document) {
        self.generation += 1;
        self.trial = None;
        self.collapsed.clear();
        self.saved_to(file, doc);
    }

    pub(crate) fn saved_to(&mut self, file: Option<PathBuf>, doc: &Document) {
        self.file = file;
        self.saved = doc.clone();
    }
}

/// Why the path camera is or isn't showing, for the UI.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub enum PathPreview {
    /// The free camera is wanted.
    #[default]
    Off,
    NoDemo,
    NoPath,
    /// Not enough keys for the path's interpolators (HLAE `CanEval`).
    NeedsKeys {
        have: usize,
        need: usize,
    },
    /// The playhead is outside the path and `hold` is off.
    OutsideRange,
    Showing,
    /// Player view: looking through the watched player's eyes.
    Watching,
    /// Player view, but the watched player isn't alive at the playhead.
    NotAlive,
}

/// How far the mouse moves before a press on a key or a handle is a drag,
/// logical pixels.
const DRAG_START: f32 = 3.0;

/// A press on a path in the viewport that may become a drag. A click changes
/// nothing: a key's position doesn't survive the way to the screen and back
/// exactly, and an impact shot is one only with its own keys.
#[derive(Debug, Clone)]
pub struct Press {
    at: Vec2,
    /// The free camera then. Flying with a key held carries it along; a glide
    /// of the view on screen isn't flying.
    fly: FlyCam,
    dragging: bool,
    /// The path when the button went down.
    before: CameraPath,
    /// The path as this drag last left it.
    left: CameraPath,
    /// Something else changed the path since (an undo), so `before` is old.
    outside: bool,
}

impl Press {
    pub fn new(at: Vec2, fly: &FlyCam, path: &CameraPath) -> Self {
        Self {
            at,
            fly: fly.clone(),
            dragging: false,
            before: path.clone(),
            left: path.clone(),
            outside: false,
        }
    }

    /// Do the drag's `edit` for the mouse at `c`, or nothing while it's still
    /// a click. Back where it began, the path is what it was.
    pub fn drag(
        &mut self,
        c: Vec2,
        fly: &FlyCam,
        path: &mut CameraPath,
        edit: impl FnOnce(&mut CameraPath),
    ) {
        let pose = |f: &FlyCam| (f.pos, f.pitch, f.yaw, f.fov);
        let flown = pose(fly) != pose(&self.fly);
        self.dragging |= flown || c.distance(self.at) >= DRAG_START;
        if !self.dragging {
            return;
        }
        if *path != self.left {
            self.outside = *path != self.before;
        }
        if c == self.at && !flown && !self.outside {
            path.clone_from(&self.before);
        } else {
            edit(path);
            if !self.outside && path.keys() == self.before.keys() {
                path.restore_impact(self.before.impact().copied());
            }
        }
        self.left.clone_from(path);
    }
}

/// A keyframe being dragged in the viewport.
#[derive(Resource, Default, Debug)]
pub struct KeyDrag(Option<Drag>);

#[derive(Debug, Clone)]
struct Drag {
    press: Press,
    path: usize,
    key: usize,
    /// Plane the key moves in (renderer space).
    point: Vec3,
    normal: Vec3,
    /// Key position minus the grab point, so the key doesn't jump.
    offset: Vec3,
}

/// With Ctrl held over a path's curve: the key a click there would add.
/// Set by [`curve_hover`], drawn by `path_view::draw_paths`, named in the
/// viewport's hint and used by [`pick_and_drag`].
#[derive(Resource, Default, Debug, Clone, Copy)]
pub struct CurveHover(pub Option<CurveHit>);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveHit {
    pub path: usize,
    pub key: CameraKey,
}

// ---------------------------------------------------------------------------
// Pure edits (unit tested).

/// A name like "Path 3" not used by any path yet.
pub fn unique_path_name(doc: &Document) -> String {
    (1..)
        .map(|n| format!("Path {n}"))
        .find(|name| doc.paths.iter().all(|p| &p.name != name))
        .expect("unbounded")
}

/// Add an empty path and make it active.
pub fn new_path(doc: &mut Document, sel: &mut Selection) {
    doc.paths.push(CameraPath::new(unique_path_name(doc)));
    *sel = Selection::path_key(doc.paths.len() - 1, None);
}

/// Add (or replace, on the same tick) a key on the active path, creating
/// the first path if there is none. Returns true if a key was replaced.
pub fn add_key(doc: &mut Document, sel: &mut Selection, key: CameraKey) -> bool {
    if doc.paths.is_empty() {
        new_path(doc, sel);
    }
    sel.clamp(doc);
    let path = &mut doc.paths[sel.path];
    let replaced = path.keys().iter().any(|k| k.tick == key.tick);
    let i = path.insert(key);
    sel.select_only(sel.path, i);
    replaced
}

/// The key to add on a path's curve at `tick`: rounded to a whole tick, with
/// the curve's own position, rotation and FOV there, so the curve doesn't
/// move (exactly for linear and cubic position and FOV, where the curve
/// through the new key is the same curve; sCubic rotation shifts a little,
/// see the tests). `None` if the path can't be evaluated, or the rounded
/// tick is on or outside the path's ends or on an existing key.
pub fn insert_on_curve(path: &CameraPath, tick: f64, rate: TickRate) -> Option<CameraKey> {
    let (lo, hi) = path.tick_range()?;
    let t = tick.round();
    if t <= lo.0 || t >= hi.0 || path.keys().iter().any(|k| k.tick.0 == t) {
        return None;
    }
    let pose = path.evaluator(rate)?.eval_tick(Tick::new(t))?;
    Some(CameraKey {
        tick: Tick::new(t),
        pos: pose.pos,
        rot: pose.rot,
        fov: pose.fov,
    })
}

/// Remove every selected key in one edit (one undo step). Returns false if
/// nothing was selected.
pub fn delete_selected(doc: &mut Document, sel: &mut Selection) -> bool {
    let indices = sel.selected_indices(doc);
    let Some(path) = doc.paths.get_mut(sel.path) else {
        return false;
    };
    if indices.is_empty() {
        return false;
    }
    for i in indices.into_iter().rev() {
        path.remove(i);
    }
    sel.clear_keys();
    true
}

/// Remove the active path.
pub fn delete_path(doc: &mut Document, sel: &mut Selection) {
    if sel.path < doc.paths.len() {
        doc.paths.remove(sel.path);
    }
    sel.clear_keys();
    sel.clamp(doc);
}

/// Change one key, keeping the path sorted and following the key with the
/// selection. False (nothing changed) when its new tick is taken.
pub fn edit_key(doc: &mut Document, sel: &mut Selection, key: CameraKey) -> bool {
    let (Some(path), Some(i)) = (doc.paths.get_mut(sel.path), sel.key) else {
        return false;
    };
    match path.replace(i, key) {
        Some(j) => {
            sel.key = Some(j);
            true
        }
        None => false,
    }
}

/// How long a new POV shot runs, in seconds (plan, Phase B).
pub const SHOT_SECONDS: f64 = 5.0;

/// A name like "`prefix` 3" not used by any shot yet.
pub(crate) fn unique_name(doc: &Document, prefix: &str) -> String {
    (1..)
        .map(|n| format!("{prefix} {n}"))
        .find(|name| doc.shots.iter().all(|s| &s.name != name))
        .expect("unbounded")
}

/// The timeline's index of the player with this SteamID64.
pub fn player_index(tl: &Timeline, steamid: u64) -> Option<u16> {
    tl.players
        .iter()
        .position(|p| p.steamid == Some(steamid))
        .and_then(|i| u16::try_from(i).ok())
}

/// The FOV of player view when the shot doesn't set one: CS2's unzoomed
/// FOV, 90 (HLAE's `mirv_fov handleZoom minUnzoomedFov` default, research
/// §22.10). A scoped player's zoom isn't in the timeline, so it isn't shown.
pub const PLAYER_FOV: f64 = 90.0;

/// `player`'s eyes at `tick`: the demo's view angles (no roll) at the
/// pawn's eye height. `None` unless they are alive then.
pub fn eye_pose(tl: &Timeline, player: u16, tick: Tick, fov: f64) -> Option<CamPose> {
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    let p = poses.iter().find(|p| p.player == player && p.alive)?;
    let angles = QEulerAngles::new(p.angles.pitch, p.angles.yaw, 0.0);
    Some(CamPose {
        pos: p.eye(),
        rot: sightline_core::Quaternion::from_euler(angles),
        fov,
    })
}

/// [`FollowCamera::view`] as a pose.
fn follow_view(cam: &FollowCamera, eye: [f64; 3], aim: (f64, f64), fov: f64) -> CamPose {
    let v = cam.view(eye, aim);
    CamPose {
        pos: v.pos,
        rot: sightline_core::Quaternion::from_euler(QEulerAngles::new(v.pitch, v.yaw, v.roll)),
        fov,
    }
}

/// `player`'s eye at `tick`, if they are alive then.
fn alive_eye(tl: &Timeline, player: u16, tick: Tick) -> Option<[f64; 3]> {
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    poses
        .iter()
        .find(|p| p.player == player && p.alive)
        .map(|p| p.eye())
}

/// A follow shot's smoothed aim at a tick (smoothing from the shot's
/// start): the shared [`crate::follow_aim::FollowAims`] in views,
/// [`crate::follow_aim::aim_from_scratch`] in tests. Equal either way.
type AimAt<'a> = dyn FnMut(&FollowCamera, Tick) -> Option<(f64, f64)> + 'a;

/// A follow camera that stays on the body (research §30), after the
/// player's death: [`FollowCamera::view`] from the captured body's mount
/// point ([`sightline_demo::ragdoll::BodyTrack::mount`], which starts at the eye), with the aim held
/// at the last alive tick, and held at the body's last captured place after
/// the capture ends. Without a capture of this death (or before its first
/// frame) the eye stays where it was at the last alive tick. `None`
/// while the player is alive, or for a shot that doesn't stay on the body.
/// `life` is the shot's, from [`body_life`].
fn body_view(
    tl: &Timeline,
    bodies: Option<&Bodies>,
    shot: &PovShot,
    player: u16,
    life: Option<sightline_demo::Life>,
    tick: Tick,
    aim_at: &mut AimAt,
) -> Option<CamPose> {
    let cam = shot.follow.as_ref()?;
    let mount = cam.body?;
    let life = life?;
    let death = life.death?;
    if tick.0 <= f64::from(life.end) || tick.0 > f64::from(body_end(tl, death)) {
        return None;
    }
    let last = Tick::from_int(life.end);
    let aim = aim_at(cam, last)?;
    let eye = alive_eye(tl, player, last)?;
    let point = ATTACHMENTS
        .iter()
        .position(|a| *a == mount.attachment())
        .expect("every mount is a captured attachment");
    // Past the capture's end the camera stays where the body was last seen.
    let at = bodies
        .and_then(|b| b.find(player, death))
        .and_then(|t| t.mount(point, t.end_tick().map_or(tick.0, |e| tick.0.min(e))))
        .unwrap_or(eye);
    Some(follow_view(cam, at, aim, shot.fov.unwrap_or(PLAYER_FOV)))
}

/// The life [`body_view`] needs: only of a shot that stays on the body.
fn body_life(
    shot: &PovShot,
    life_at: impl FnOnce(Tick) -> Option<sightline_demo::Life>,
) -> Option<sightline_demo::Life> {
    shot.follow.as_ref()?.body?;
    life_at(shot.start)
}

/// [`body_view`] with the aim smoothed from scratch (tests).
#[cfg(test)]
pub fn body_pose(
    tl: &Timeline,
    bodies: Option<&Bodies>,
    shot: &PovShot,
    player: u16,
    tick: Tick,
) -> Option<CamPose> {
    let life = body_life(shot, |at| tl.life_at(player, at));
    body_view(tl, bodies, shot, player, life, tick, &mut |cam, at| {
        crate::follow_aim::aim_from_scratch(tl, player, shot.start, cam.smoothing, at)
    })
}

/// The last tick a camera may stay on the body of a player killed at
/// `death`: [`BODY_SECONDS`] later, but not past the round (the next
/// round's freeze time clears the bodies) nor the demo. The round is the
/// one whose official end (the next freeze time) comes at or after the
/// death, so a death after the winner was decided still belongs to it; the
/// last round has no official end and is capped at the demo's last tick.
pub fn body_end(tl: &Timeline, death: i32) -> i32 {
    let end = death + tl.tick_rate().ticks_in(BODY_SECONDS).round() as i32;
    let round_end = tl
        .rounds
        .iter()
        .find(|r| r.official_end_tick.is_none_or(|o| o >= death))
        .and_then(|r| r.official_end_tick)
        .map(|next| next - 1);
    let last = tl.tick_range().map(|(_, last)| last.0.floor() as i32);
    let cap = match (round_end, last) {
        (Some(r), Some(l)) => r.min(l),
        (Some(c), None) | (None, Some(c)) => c,
        (None, None) => end,
    };
    end.min(cap).max(death)
}

/// The camera of `shot` at `tick` as `player`, with the aim from `aim_at`:
/// their eyes for a POV shot, the follow camera for a follow shot, and
/// after the death a follow camera that stays on the body ([`body_view`]).
/// The follow camera (research §24) is [`FollowCamera::view`] from the eye
/// and the aim smoothed as the render script smooths it
/// ([`sightline_core::AimSmoother`], one step per tick from the shot's
/// start, research §31.3). CS2 steps it per recorded frame from the
/// lead-in, so the two can differ by a fraction of a degree while the aim
/// swings. `None` unless the player is alive at `tick`, or on the body.
fn shot_view(
    tl: &Timeline,
    bodies: Option<&Bodies>,
    shot: &PovShot,
    player: u16,
    life: Option<sightline_demo::Life>,
    tick: Tick,
    aim_at: &mut AimAt,
) -> Option<CamPose> {
    if let Some(p) = body_view(tl, bodies, shot, player, life, tick, aim_at) {
        return Some(p);
    }
    let fov = shot.fov.unwrap_or(PLAYER_FOV);
    match &shot.follow {
        Some(cam) => {
            let eye = alive_eye(tl, player, tick)?;
            Some(follow_view(cam, eye, aim_at(cam, tick)?, fov))
        }
        None => eye_pose(tl, player, tick, fov),
    }
}

/// The camera of `shot` at `tick` as `player` (the shot's player), no
/// captured bodies. Stepping a follow shot from its start, so tests only;
/// views use [`shot_pose_with`].
#[cfg(test)]
pub fn shot_pose(tl: &Timeline, shot: &PovShot, player: u16, tick: Tick) -> Option<CamPose> {
    let life = body_life(shot, |at| tl.life_at(player, at));
    shot_view(tl, None, shot, player, life, tick, &mut |cam, at| {
        crate::follow_aim::aim_from_scratch(tl, player, shot.start, cam.smoothing, at)
    })
}

/// The camera of `shot` at `tick` as `player`, the one function every view
/// poses a shot with (Player view, the key preview and its Pop out, the
/// Angles tiles): a follow shot's aim from the shared `aims` (equal to
/// [`shot_pose`]'s, and cheap from one frame to the next), and after the
/// death the body from `bodies` when this death was captured, with the
/// aim held at the last alive tick.
pub fn shot_pose_with(
    aims: &mut crate::follow_aim::FollowAims,
    tl: &Timeline,
    bodies: Option<&Bodies>,
    shot: &PovShot,
    player: u16,
    tick: Tick,
) -> Option<CamPose> {
    let life = body_life(shot, |at| aims.life(tl, player, at));
    shot_view(tl, bodies, shot, player, life, tick, &mut |cam, at| {
        aims.aim(tl, player, shot.start, cam.smoothing, at)
    })
}

/// The player to watch after `from` (`step` +1 next, -1 previous): the
/// living players at `tick` in timeline order, wrapping around. With no
/// `from` (or `from` dead), the first (or last) living player after it.
pub fn cycle_player(tl: &Timeline, tick: Tick, from: Option<u16>, step: i32) -> Option<u16> {
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    let alive: Vec<u16> = poses.iter().filter(|p| p.alive).map(|p| p.player).collect();
    if alive.is_empty() {
        return None;
    }
    let n = alive.len();
    let i = match from {
        Some(f) => match alive.binary_search(&f) {
            Ok(i) => (i as i64 + i64::from(step)).rem_euclid(n as i64) as usize,
            // Between two living players: the one on the `step` side.
            Err(i) if step > 0 => i % n,
            Err(i) => (i + n - 1) % n,
        },
        None if step > 0 => 0,
        None => n - 1,
    };
    Some(alive[i])
}

/// Whom player view should start on: the selected shot's player, else
/// the last one watched, else the first living player.
pub fn player_to_watch(
    tl: &Timeline,
    doc: &Document,
    sel: &Selection,
    last: Option<u16>,
    tick: Tick,
) -> Option<u16> {
    sel.shot
        .and_then(|i| doc.shots.get(i))
        .and_then(|s| player_index(tl, s.player))
        .or(last)
        .or_else(|| cycle_player(tl, tick, None, 1))
}

/// The ticks a shot of `steamid` around `at` may cover: that player's life
/// containing `at`, ending 1 tick before the death (owner, 2026-12-02).
/// `None` if the player isn't in the demo or isn't alive at `at`.
pub fn life_range(tl: &Timeline, steamid: u64, at: Tick) -> Option<sightline_demo::Life> {
    tl.life_at(player_index(tl, steamid)?, at)
}

/// The life a shot sits in (the one containing its first tick). A follow
/// shot that stays on the body may run on past the death to [`body_end`]
/// (research §30).
pub fn shot_life(tl: &Timeline, shot: &PovShot) -> Option<sightline_demo::Life> {
    let life = life_range(tl, shot.player, shot.start)?;
    let on_body = shot.follow.as_ref().is_some_and(|f| f.body.is_some());
    Some(match life.death {
        Some(death) if on_body => sightline_demo::Life {
            end: body_end(tl, death).max(life.end),
            ..life
        },
        _ => life,
    })
}

/// The ticks a shot may cover when it is edited: `lo` to `hi`, starting no
/// later than `last_start`. A shot must start while its player is alive, so
/// for a follow shot that stays on the body (`hi` past the death, research
/// §30) `last_start` is the last alive tick; otherwise it is `hi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShotBounds {
    pub lo: i32,
    pub hi: i32,
    pub last_start: i32,
}

impl ShotBounds {
    /// `lo` to `hi`, starting anywhere in it.
    pub fn span(lo: i32, hi: i32) -> Self {
        Self {
            lo,
            hi,
            last_start: hi,
        }
    }
}

/// [`ShotBounds`] for `shot`: its life ([`shot_life`], the body's end for a
/// shot that stays on the body), starting while the player is alive.
pub fn shot_bounds(tl: &Timeline, shot: &PovShot) -> Option<ShotBounds> {
    let alive = life_range(tl, shot.player, shot.start)?;
    let life = shot_life(tl, shot)?;
    Some(ShotBounds {
        lo: life.start,
        hi: life.end,
        last_start: alive.end.min(life.end),
    })
}

/// `[start, end]` cut to `[lo, hi]` (whole ticks), or `None` if less than a
/// tick is left.
fn trim_to(start: Tick, end: Tick, lo: i32, hi: i32) -> Option<(Tick, Tick)> {
    let a = start.0.round().max(f64::from(lo));
    let b = end.0.round().min(f64::from(hi));
    (b - a >= sightline_core::pov::MIN_TICKS).then(|| (Tick::new(a), Tick::new(b)))
}

/// Add a shot of `steamid` over `[start, end]`, cut to the player's life
/// around `anchor` (so it stops 1 tick before a death), and select it: a
/// POV shot named "POV n" when `follow` is `None`, else a follow shot
/// named "Follow n". Errors are the message to show.
fn add_shot(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    steamid: u64,
    (start, end): (Tick, Tick),
    anchor: Tick,
    follow: Option<FollowCamera>,
) -> Result<usize, String> {
    let Some(life) = life_range(tl, steamid, anchor) else {
        return Err("That player isn't alive there.".into());
    };
    let Some((a, b)) = trim_to(start, end, life.start, life.end) else {
        return Err("That player dies too soon for a shot there.".into());
    };
    let name = unique_name(doc, if follow.is_some() { "Follow" } else { "POV" });
    let mut shot = PovShot::new(name, steamid, a, b);
    shot.follow = follow;
    doc.shots.push(shot);
    let i = doc.shots.len() - 1;
    sel.select_shot(i);
    Ok(i)
}

/// The shot through `steamid`'s eyes from the playhead: [`SHOT_SECONDS`]
/// long or until they die.
pub fn shot_from_here(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    steamid: u64,
    tick: Tick,
) -> Result<usize, String> {
    from_here(doc, sel, tl, steamid, tick, None)
}

/// [`shot_from_here`] as a follow shot over the player's shoulder
/// (`sightline_core::pov::SHOULDER`).
pub fn follow_from_here(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    steamid: u64,
    tick: Tick,
) -> Result<usize, String> {
    from_here(doc, sel, tl, steamid, tick, Some(FollowCamera::default()))
}

fn from_here(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    steamid: u64,
    tick: Tick,
    follow: Option<FollowCamera>,
) -> Result<usize, String> {
    let start = Tick::new(tick.0.round());
    let end = Tick::new(start.0 + tl.tick_rate().ticks_in(SHOT_SECONDS));
    add_shot(doc, sel, tl, steamid, (start, end), start, follow)
}

/// The shot through the killer's eyes for kill `k`: from [`SHOT_SECONDS`]
/// before the kill to the kill (cut to the killer's life).
pub fn shot_of_kill(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    k: usize,
) -> Result<usize, String> {
    of_kill(doc, sel, tl, k, None)
}

/// [`shot_of_kill`] as a follow shot over the killer's shoulder.
pub fn follow_of_kill(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    k: usize,
) -> Result<usize, String> {
    of_kill(doc, sel, tl, k, Some(FollowCamera::default()))
}

fn of_kill(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    k: usize,
    follow: Option<FollowCamera>,
) -> Result<usize, String> {
    let kill = tl.kills.get(k).ok_or("No such kill.")?;
    let steamid = kill
        .attacker
        .and_then(|a| tl.players.get(usize::from(a)))
        .ok_or("That kill has no player as the killer.")?
        .steamid
        .ok_or("Bots can't be a POV or follow shot (no SteamID to lock to).")?;
    let end = Tick::from_int(kill.tick);
    let start = Tick::new(end.0 - tl.tick_rate().ticks_in(SHOT_SECONDS));
    add_shot(doc, sel, tl, steamid, (start, end), end, follow)
}

/// The shot through the eyes of the player in a highlight `m`
/// ([`sightline_demo::highlights`]) over the moment's own range, cut to
/// their life around the first kill.
pub fn shot_of_moment(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    m: &sightline_demo::highlights::Moment,
) -> Result<usize, String> {
    of_moment(doc, sel, tl, m, None)
}

/// [`shot_of_moment`] as a follow shot over the player's shoulder.
pub fn follow_of_moment(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    m: &sightline_demo::highlights::Moment,
) -> Result<usize, String> {
    of_moment(doc, sel, tl, m, Some(FollowCamera::default()))
}

fn of_moment(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    m: &sightline_demo::highlights::Moment,
    follow: Option<FollowCamera>,
) -> Result<usize, String> {
    let steamid = tl
        .players
        .get(usize::from(m.player))
        .ok_or("No such player.")?
        .steamid
        .ok_or("Bots can't be a POV or follow shot (no SteamID to lock to).")?;
    let anchor = tl
        .kills
        .get(m.first_kill())
        .map_or(Tick::from_int(m.start), |k| Tick::from_int(k.tick));
    let range = (Tick::from_int(m.start), Tick::from_int(m.end));
    add_shot(doc, sel, tl, steamid, range, anchor, follow)
}

/// A new camera path, selected, with its first key at the start of
/// highlight `m` through its player's eyes there (no SteamID needed). The
/// key is the whole-tick start of the moment; add the rest by flying.
pub fn path_of_moment(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    m: &sightline_demo::highlights::Moment,
) -> Result<(), String> {
    let at = Tick::from_int(m.start);
    let pose = eye_pose(tl, m.player, at, PLAYER_FOV)
        .ok_or("That player isn't alive at the start of the moment.")?;
    new_path(doc, sel);
    add_key(doc, sel, key_at(at, pose));
    Ok(())
}

/// Delete the selected shot. False if none was selected.
pub fn delete_shot(doc: &mut Document, sel: &mut Selection) -> bool {
    let Some(i) = sel.shot.filter(|&i| i < doc.shots.len()) else {
        return false;
    };
    doc.shots.remove(i);
    sel.shot = None;
    true
}

/// Mark a single edge at the playhead. Unlike a free-form numeric edit,
/// a mark must land exactly where requested, not swap ends or slide to fit.
/// In never lands after `bounds.last_start` (a shot that stays on the body
/// still starts while its player is alive).
pub fn mark_tick(shot: &PovShot, tick: Tick, bounds: ShotBounds, out: bool) -> Option<Tick> {
    let t = tick.round();
    let tick = Tick::from_int(t);
    let inside = (bounds.lo..=bounds.hi).contains(&t);
    let fits = if out {
        tick > shot.start
    } else {
        tick < shot.end && t <= bounds.last_start
    };
    (inside && fits).then_some(tick)
}

/// Both endpoints are recorded. The playhead is the first tick of the
/// second take, so the outgoing take must end one tick earlier. The second
/// take starts no later than `bounds.last_start`, so a shot that stays on
/// the body can't be split after the death.
pub fn split_tick(shot: &PovShot, at: Tick, bounds: ShotBounds) -> Option<Tick> {
    let cut = Tick::from_int(at.round());
    let last = Tick::from_int(at.round().checked_sub(1)?);
    (shot.start >= Tick::from_int(bounds.lo)
        && shot.end <= Tick::from_int(bounds.hi)
        && shot.start < last
        && cut < shot.end
        && cut <= Tick::from_int(bounds.last_start))
    .then_some(cut)
}

pub fn split_shot(
    doc: &mut Document,
    sel: &mut Selection,
    at: Tick,
    bounds: ShotBounds,
) -> Option<Tick> {
    let i = sel.shot?;
    let mut right = doc.shots.get(i)?.clone();
    let cut = split_tick(&right, at, bounds)?;
    right.start = cut;
    right.name = unique_name(doc, &format!("{} · part", right.name));
    doc.shots[i].end = Tick::from_int(cut.round() - 1);
    doc.shots.insert(i + 1, right);
    doc.place_after(Item::Shot(i + 1), Item::Shot(i));
    sel.select_shot(i + 1);
    Some(cut)
}

/// How a timeline drag changes a shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotDrag {
    /// An end moved: cut at the life's ends.
    Trim,
    /// The whole shot moved: stop at the life's ends, keeping its length.
    Move,
}

/// Replace shot `i` with `new` (whole ticks), kept inside `bounds` (the
/// ticks the player is alive, or on the body, [`shot_bounds`]; `None` when
/// there is no demo to check against). A trim never takes the start past
/// `last_start`, and a move stops there, keeping the length. False, and
/// nothing changed, if it doesn't fit or is the same.
pub fn edit_shot(
    doc: &mut Document,
    i: usize,
    mut new: PovShot,
    bounds: Option<ShotBounds>,
    how: ShotDrag,
) -> bool {
    new.normalize();
    if let Some(b) = bounds {
        match how {
            ShotDrag::Trim => {
                let start = Tick::new(new.start.0.min(f64::from(b.last_start)));
                match trim_to(start, new.end, b.lo, b.hi) {
                    Some((a, z)) => (new.start, new.end) = (a, z),
                    None => return false,
                }
            }
            ShotDrag::Move => {
                if !new.fit(Tick::from_int(b.lo), Tick::from_int(b.hi)) {
                    return false;
                }
                let over = new.start.0 - f64::from(b.last_start);
                if over > 0.0 {
                    if new.start.0 - over < f64::from(b.lo) {
                        return false;
                    }
                    new.start = Tick::new(new.start.0 - over);
                    new.end = Tick::new(new.end.0 - over);
                }
            }
        }
    }
    match doc.shots.get_mut(i) {
        Some(s) if *s != new => {
            *s = new;
            true
        }
        _ => false,
    }
}

/// Where a ray meets a plane, in front of the ray's origin.
pub fn ray_plane(origin: Vec3, dir: Vec3, point: Vec3, normal: Vec3) -> Option<Vec3> {
    let denom = normal.dot(dir);
    if denom.abs() < 1e-6 {
        return None;
    }
    let t = normal.dot(point - origin) / denom;
    (t > 0.0).then(|| origin + dir * t)
}

/// The pose a new key takes: the path camera's if it is showing, else the
/// free camera's (no roll).
pub fn current_pose(view: &PathView, cam: &FlyCam) -> CamPose {
    view.pose.unwrap_or_else(|| {
        let key = CameraKey::from_euler(Tick::new(0.0), cam.pos, cam.angles(), cam.fov);
        CamPose {
            pos: key.pos,
            rot: key.rot,
            fov: key.fov,
        }
    })
}

/// A key at `tick` with `pose`.
pub fn key_at(tick: Tick, pose: CamPose) -> CameraKey {
    CameraKey {
        tick,
        pos: pose.pos,
        rot: pose.rot,
        fov: pose.fov,
    }
}

/// The free camera's angles for a key (roll can't be shown by the free
/// camera, so it is dropped).
pub fn free_camera_angles(key: &CameraKey) -> QEulerAngles {
    let a = key.rot.to_euler();
    QEulerAngles { roll: 0.0, ..a }
}

/// Fewest keys the path's interpolators need (HLAE `CanEval`).
pub fn keys_needed(path: &CameraPath) -> usize {
    path.position_interp
        .min_keys()
        .max(path.rotation_interp.min_keys())
        .max(path.fov_interp.min_keys())
}

/// The Path card's one-switch view of a path's three interpolators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Smoothing {
    /// HLAE `linear` position and FOV, `sLinear` rotation (2 keys).
    Linear,
    /// HLAE `cubic` position and FOV, `sCubic` rotation (4 keys, HLAE's
    /// default).
    Cubic,
    /// Anything else, set per channel under Advanced.
    Custom,
}

impl Smoothing {
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Cubic => "Cubic",
            Self::Custom => "Custom",
        }
    }
}

/// Which [`Smoothing`] a path's interpolators amount to.
pub fn smoothing(path: &CameraPath) -> Smoothing {
    use DoubleInterp as D;
    use QuatInterp as Q;
    match (path.position_interp, path.rotation_interp, path.fov_interp) {
        (D::Linear, Q::SLinear, D::Linear) => Smoothing::Linear,
        (D::Cubic, Q::SCubic, D::Cubic) => Smoothing::Cubic,
        _ => Smoothing::Custom,
    }
}

/// Set all three interpolators at once. `Custom` leaves them as they are.
pub fn set_smoothing(path: &mut CameraPath, s: Smoothing) {
    let (pos, rot) = match s {
        Smoothing::Linear => (DoubleInterp::Linear, QuatInterp::SLinear),
        Smoothing::Cubic => (DoubleInterp::Cubic, QuatInterp::SCubic),
        Smoothing::Custom => return,
    };
    path.position_interp = pos;
    path.rotation_interp = rot;
    path.fov_interp = pos;
}

/// The key before (or after, with `forward`) `tick` on `path`: the
/// transport's key navigator. Keys on the playhead's own (rounded) tick
/// don't count, so pressing it again moves on.
pub fn neighbour_key(path: &CameraPath, tick: Tick, forward: bool) -> Option<usize> {
    let here = tick.round();
    let keys = path.keys();
    if forward {
        keys.iter().position(|k| k.tick.round() > here)
    } else {
        keys.iter().rposition(|k| k.tick.round() < here)
    }
}

/// Status of the path camera for `tick`.
pub fn preview_status(
    path: Option<&CameraPath>,
    eval: Option<&PathEvaluator>,
    tick: Tick,
) -> PathPreview {
    let Some(path) = path else {
        return PathPreview::NoPath;
    };
    if !path.can_eval() {
        return PathPreview::NeedsKeys {
            have: path.keys().len(),
            need: keys_needed(path),
        };
    }
    match eval.and_then(|e| e.eval_tick(tick)) {
        Some(_) => PathPreview::Showing,
        None => PathPreview::OutsideRange,
    }
}

/// The view saved with a project (project v2 `view`).
pub fn view_state(tick: Tick, cam: &FlyCam, view: &PathView, sel: &Selection) -> ViewState {
    ViewState {
        tick: Some(tick.0),
        camera: Some(FreeCamera {
            pos: cam.pos,
            pitch: cam.pitch,
            yaw: cam.yaw,
            fov: cam.fov,
            speed: cam.speed,
        }),
        path_camera: view.wanted,
        path: sel.path,
        key: sel.key,
        shot: sel.shot,
        collapsed: Vec::new(),
    }
}

/// The view to restore for a project: its saved view, or for a version 1
/// file (no view) the first key of the first path.
pub fn view_to_restore(saved: Option<&ViewState>, doc: &Document) -> ViewState {
    saved.cloned().unwrap_or_else(|| ViewState {
        tick: first_key_tick(doc).map(|t| t.0),
        ..ViewState::default()
    })
}

/// Put back the saved selection and Free/Path choice (clamped to the
/// document).
pub fn apply_selection(v: &ViewState, doc: &Document, sel: &mut Selection, view: &mut PathView) {
    *sel = Selection {
        path: v.path,
        key: v.key,
        shot: v.shot,
        ..Selection::default()
    };
    sel.clamp(doc);
    view.set_path(v.path_camera);
    view.next = CameraMove::Cut;
}

/// Put back the saved playhead (clamped to the demo) and free camera.
pub fn apply_pose(
    v: &ViewState,
    range: Option<(Tick, Tick)>,
    playback: &mut Playback,
    cam: &mut FlyCam,
) {
    if let (Some(t), Some((lo, hi))) = (v.tick, range) {
        playback.tick = Tick::new(t).clamp(lo, hi);
        playback.playing = false;
    }
    if let Some(c) = v.camera {
        cam.pos = c.pos;
        cam.pitch = c.pitch;
        cam.yaw = c.yaw;
        cam.fov = c.fov;
        cam.speed = c.speed;
    }
}

// ---------------------------------------------------------------------------
// Systems.

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn load_startup_project(
    mut startup: ResMut<StartupProject>,
    cfg: Res<AppConfig>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut state: ResMut<ProjectState>,
    mut view: ResMut<PathView>,
    mut sel: ResMut<Selection>,
    mut events: MessageWriter<ProjectEvent>,
    user: Res<UserSettingsFile>,
) {
    view.wanted = cfg.0.path_camera;
    view.next = CameraMove::Cut;
    if let Some(q) = startup.question.take() {
        state.question = Some(q);
    }
    let Some(project) = startup.project.take() else {
        return;
    };
    *doc = Document::from_project(&project);
    let presets = user.settings.all_visual_presets();
    doc.note_origins(&presets);
    history.reset(&doc);
    state.opened(cfg.0.project.clone(), &doc);
    // The command line wins over the saved view.
    let mut v = view_to_restore(project.view.as_ref(), &doc);
    v.path_camera |= cfg.0.path_camera;
    if cfg.0.start_tick.is_some() {
        v.tick = None;
    }
    apply_selection(&v, &doc, &mut sel, &mut view);
    state.collapsed = v.collapsed.iter().copied().collect();
    state.pending_view = Some(v);
    if let Some(f) = &cfg.0.project {
        let news = opened_note(&waiting(doc.looks(), &presets));
        state.info(format!("Opened {}.{news}", short_name(f)));
        events.write(ProjectEvent::Opened(recent_entry(
            f,
            project.map.as_deref(),
            doc.paths.len(),
        )));
    }
}

fn first_key_tick(doc: &Document) -> Option<Tick> {
    doc.paths.first()?.tick_range().map(|r| r.0)
}

#[allow(clippy::too_many_arguments)]
fn open_project(
    mut requests: MessageReader<OpenProject>,
    mut cfg: ResMut<AppConfig>,
    demo_status: Res<DemoStatus>,
    demo: Option<Res<DemoTimeline>>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
    mut state: ResMut<ProjectState>,
    mut playback: ResMut<Playback>,
    mut cam: Single<&mut FlyCam>,
    mut view: ResMut<PathView>,
    mut open_demo: MessageWriter<OpenDemo>,
    mut events: MessageWriter<ProjectEvent>,
    mut clip: ResMut<Clipboard>,
    mut user: ResMut<UserSettingsFile>,
) {
    let asked = requests.read().last().cloned();
    // An answer waits for a demo that is still loading.
    let ready =
        !demo_status.is_loading() && (state.question.as_ref()).is_some_and(|q| q.answer.is_some());
    let answered = ready.then(|| state.question.take()).flatten();
    // A newer request takes the place of a question.
    let (file, answered) = match (asked, answered) {
        (Some(OpenProject(file)), _) => {
            state.question = None;
            (file, None)
        }
        (None, Some(q)) => (q.file.clone(), Some(q)),
        (None, None) => return,
    };
    if demo_status.is_loading() {
        state.error("Wait for the demo to finish loading, then open the project.");
        return;
    }
    let file = with_extension(&file);
    let mut without = "";
    let project = match answered {
        // What was read when the question was asked, not the file again: it
        // may say something else by now.
        Some(q) => match q.answer {
            Some(Answer::Open) => {
                asks::allow(&mut user.settings, q.new);
                q.project
            }
            Some(Answer::WithoutCommands) => {
                without = " without its commands";
                q.project
            }
            Some(Answer::DontOpen) | None => return,
        },
        None => match ProjectFile::read(&file) {
            Ok(p) => {
                state.question = Question::about(&file, &p, &user.settings);
                if state.question.is_some() {
                    return;
                }
                p
            }
            Err(e) => {
                state.error(format!("{e:#}"));
                return;
            }
        },
    };
    *doc = Document::from_project(&project);
    let presets = user.settings.all_visual_presets();
    doc.note_origins(&presets);
    state.opened(Some(file.clone()), &doc);
    if !without.is_empty() {
        // After `opened`, so the project shows as changed: a save would
        // take them out of the file too.
        doc.render.commands.clear();
        doc.render.configs.clear();
    }
    clip.pending = None; // a "Replace those keys?" about the old document
    history.reset(&doc);
    let v = view_to_restore(project.view.as_ref(), &doc);
    apply_selection(&v, &doc, &mut sel, &mut view);
    state.collapsed = v.collapsed.iter().copied().collect();
    let mut note = String::new();

    let mut reload = false;
    if let Some(map) = &project.map {
        if cfg.0.map_relative(map).is_some() {
            reload |= cfg.0.map.as_ref() != Some(map);
            cfg.0.map = Some(map.clone());
        } else {
            note = format!(
                " Its map ({}) is outside the folder this session loads maps from; \
                 restart with --project to load it.",
                map.display()
            );
        }
    }
    let current = current_demo(&demo_status, &cfg.0);
    if let Some(d) = &project.demo {
        reload |= current.as_ref() != Some(d);
        cfg.0.demo = Some(d.clone());
    }
    match (&cfg.0.demo, reload || demo.is_none()) {
        (Some(d), true) => {
            state.pending_view = Some(v);
            open_demo.write(OpenDemo(d.clone()));
        }
        _ => {
            let range = demo.as_ref().and_then(|d| d.0.tick_range());
            apply_pose(&v, range, &mut playback, &mut cam);
        }
    }
    let news = opened_note(&waiting(doc.looks(), &presets));
    state.info(format!(
        "Opened {}{without}.{note}{news}",
        short_name(&file)
    ));
    events.write(ProjectEvent::Opened(recent_entry(
        &file,
        project.map.as_deref(),
        doc.paths.len(),
    )));
}

pub(crate) fn new_project(
    mut requests: MessageReader<NewProject>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
    mut state: ResMut<ProjectState>,
    mut clip: ResMut<Clipboard>,
    mut view: ResMut<PathView>,
) {
    if requests.read().last().is_none() {
        return;
    }
    clip.pending = None;
    // The last project's: its path or player, and where it was looking.
    view.set_path(false);
    state.pending_view = None;
    *doc = Document::new_project();
    history.reset(&doc);
    *sel = Selection::default();
    state.opened(None, &doc);
    state.info("New project.");
}

/// The demo the session is showing or loading.
fn current_demo(status: &DemoStatus, cfg: &crate::config::Config) -> Option<PathBuf> {
    match status {
        DemoStatus::Loading { path, .. }
        | DemoStatus::Ready { path, .. }
        | DemoStatus::Failed { path, .. } => Some(path.clone()),
        DemoStatus::NoDemo => cfg.demo.clone(),
    }
}

fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn save_project(
    mut requests: MessageReader<SaveProject>,
    cfg: Res<AppConfig>,
    demo_status: Res<DemoStatus>,
    map: Res<MapStatus>,
    doc: Res<Document>,
    playback: Res<Playback>,
    cam: Single<&FlyCam>,
    view: Res<PathView>,
    sel: Res<Selection>,
    mut state: ResMut<ProjectState>,
    mut events: MessageWriter<ProjectEvent>,
    mut user: ResMut<UserSettingsFile>,
) {
    let Some(SaveProject(file)) = requests.read().last().cloned() else {
        return;
    };
    let file = with_extension(&file);
    let demo = current_demo(&demo_status, &cfg.0).map(|p| absolute(&p));
    let map_file = match &*map {
        MapStatus::Loading { path, .. }
        | MapStatus::Loaded { path }
        | MapStatus::Failed { path, .. } => cfg.0.map_root.as_ref().map(|root| root.join(path)),
        _ => None,
    }
    .or_else(|| cfg.0.map.clone())
    .map(|p| absolute(&p));
    let entry = recent_entry(&file, map_file.as_deref(), doc.paths.len());
    let mut project = ProjectFile::new(demo, map_file, doc.paths.clone());
    project.render = doc.render.clone();
    project.shots = doc.shots.clone();
    project.list = doc.list.clone();
    project.names = doc.names.clone();
    let mut v = view_state(playback.tick, &cam, &view, &sel);
    v.collapsed = state.collapsed.iter().copied().collect();
    project.view = Some(v);
    match project.write(&file) {
        Ok(()) => {
            // What the player saves is theirs (`files` writes the settings
            // at `Saved`).
            asks::allow(&mut user.settings, asks::wants(&project, &file));
            state.saved_to(Some(file.clone()), &doc);
            state.info(format!("Saved {}", short_name(&file)));
            events.write(ProjectEvent::Saved(entry));
        }
        Err(e) => {
            state.error(format!("{e:#}"));
            events.write(ProjectEvent::SaveFailed);
        }
    }
}

/// Put back the project's saved playhead and camera once its demo has
/// loaded (after the demo was framed, so a saved camera wins).
fn jump_on_demo_load(
    demo: Res<DemoTimeline>,
    mut state: ResMut<ProjectState>,
    mut playback: ResMut<Playback>,
    mut cam: Single<&mut FlyCam>,
) {
    let Some(v) = state.pending_view.take() else {
        return;
    };
    apply_pose(&v, demo.0.tick_range(), &mut playback, &mut cam);
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    wants: Res<EguiWantsInput>,
    mut invoked: MessageReader<Invoke>,
    bindings: Res<Bindings>,
    demo: Option<Res<DemoTimeline>>,
    playback: Res<Playback>,
    cam: Single<&FlyCam>,
    mut view: ResMut<PathView>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
    mut state: ResMut<ProjectState>,
    mut clip: ResMut<Clipboard>,
    user: Res<crate::settings::UserSettingsFile>,
    player_menu: Res<crate::player_pick::PlayerMenu>,
) {
    // The "Replace those keys?" prompt is modal: nothing edits the document
    // behind it (a delete or nudge would make its question stale).
    // The same while a project waits for a yes: it takes the document's place.
    if clip.pending.is_some() || state.question.is_some() {
        invoked.clear();
        return;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let mut actions = if wants.wants_any_keyboard_input() {
        Vec::new()
    } else {
        bindings.fired(|k| keys.just_pressed(k), shift, ctrl, alt)
    };
    actions.extend(invoked.read().map(|i| i.0));
    for action in actions {
        match action {
            Action::AddKeyframe => {
                if demo.is_none() {
                    state.error("Open a demo before adding keyframes.");
                    continue;
                }
                let tick = Tick::from_int(playback.tick.round());
                let key = key_at(tick, current_pose(&view, &cam));
                let replaced = add_key(&mut doc, &mut sel, key);
                let verb = if replaced { "Replaced" } else { "Added" };
                state.info(format!("{verb} a keyframe at tick {}.", tick.round()));
            }
            Action::DeleteKeyframe => {
                if sel.shot.is_some() {
                    delete_shot(&mut doc, &mut sel);
                } else {
                    delete_selected(&mut doc, &mut sel);
                }
            }
            Action::SelectAll => {
                sel.shot = None;
                sel.select_all(&doc);
            }
            // Esc with the player menu open closes only the menu
            // (`player_pick`), keeping the selection.
            Action::ClearSelection if player_menu.open.is_some() => {}
            Action::ClearSelection => sel.clear_keys(),
            Action::NudgeBack
            | Action::NudgeForward
            | Action::NudgeSecondBack
            | Action::NudgeSecondForward => {
                if sel.shot.is_some() || sel.count() == 0 {
                    continue;
                }
                let rate = demo
                    .as_ref()
                    .map_or(TickRate::CS2_DEMO, |d| d.0.tick_rate());
                let range = demo.as_ref().and_then(|d| d.0.tick_range());
                let ticks = nudge_ticks(action, rate);
                if !nudge(&mut doc, &mut sel, ticks, range) {
                    state.info("Can't move the keys there: one would leave the demo or land on another key.");
                }
            }
            Action::Copy => {
                let keys = copy_selected(&doc, &sel);
                if keys.is_empty() {
                    state.info("Select keys to copy first.");
                    continue;
                }
                let n = keys.len();
                let map = demo.as_ref().map(|d| d.0.info.map_name.clone());
                clip.set(keys, map);
                state.info(format!("Copied {n} key{}.", if n == 1 { "" } else { "s" }));
            }
            Action::Paste => {
                let Some(demo) = &demo else {
                    state.error("Open a demo before pasting keys.");
                    continue;
                };
                if clip.is_empty() {
                    state.info("Nothing copied yet: select keys and copy them first.");
                    continue;
                }
                let always = user.settings.always_replace_paste;
                paste_clipboard(
                    &mut doc,
                    &mut sel,
                    &mut clip,
                    &mut state,
                    i64::from(playback.tick.round()),
                    demo.0.tick_range(),
                    always,
                    always,
                    Some(demo.0.info.map_name.as_str()),
                    &bindings.chords_label(Action::Undo),
                );
            }
            Action::DuplicatePath => {
                let i = sel.path;
                if duplicate_path(&mut doc, &mut sel, i).is_none() {
                    state.info("Add a path to duplicate first.");
                }
            }
            Action::MoveItemUp | Action::MoveItemDown => {
                let item = Item::selected(&sel);
                if doc.id_of(item).is_some() {
                    doc.move_step(item, action == Action::MoveItemDown);
                }
            }
            Action::ToggleCamera => {
                let path = view.watch.is_none() && !view.wanted;
                view.set_path(path);
            }
            Action::PrevPlayer | Action::NextPlayer => {
                let Some(demo) = &demo else {
                    continue;
                };
                let step = if action == Action::NextPlayer { 1 } else { -1 };
                let from = view
                    .watch
                    .or_else(|| player_to_watch(&demo.0, &doc, &sel, None, playback.tick));
                // Entering player view starts on that player; in it, steps on.
                let next = if view.watch.is_some() {
                    cycle_player(&demo.0, playback.tick, from, step)
                } else {
                    from.or_else(|| cycle_player(&demo.0, playback.tick, None, step))
                };
                match next {
                    Some(p) => view.watch_player(p),
                    None => state.info("Nobody is alive at the playhead."),
                }
            }
            Action::Undo => {
                history.undo(&mut doc);
                sel.clamp(&doc);
            }
            Action::Redo => {
                history.redo(&mut doc);
                sel.clamp(&doc);
            }
            // File actions: crate::files.
            Action::Save
            | Action::SaveAs
            | Action::NewProject
            | Action::OpenProject
            | Action::OpenDemo
            | Action::Settings
            | Action::PlayPause
            | Action::TickBack
            | Action::TickForward
            | Action::SecondBack
            | Action::SecondForward
            | Action::PrevRound
            | Action::NextRound
            | Action::ToggleGuides
            | Action::DebugOverlay => {}
        }
    }
}

/// Selecting a POV shot (outliner, timeline, a new shot) looks through that
/// player's eyes. Not when a project's saved view is being put back (a
/// cut), which keeps the view it was saved with.
pub(crate) fn watch_selected_shot(
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    mut last: Local<Option<(usize, u64)>>,
    mut view: ResMut<PathView>,
) {
    let now = sel.shot.and_then(|i| Some((i, doc.shots.get(i)?.player)));
    if now == *last {
        return;
    }
    *last = now;
    if view.next == CameraMove::Cut {
        return;
    }
    if let (Some((_, steamid)), Some(demo)) = (now, &demo)
        && let Some(p) = player_index(&demo.0, steamid)
    {
        view.watch_player(p);
    }
}

/// Pixels within which a click picks a key.
const PICK_RADIUS: f32 = 14.0;
/// Pixels within which Ctrl+click picks a path's curve.
const CURVE_RADIUS: f32 = 10.0;
/// Pixels within which a click picks a key's frustum lines.
const FRUSTUM_RADIUS: f32 = 8.0;

fn ctrl_held(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
}

/// The key whose eye is nearest the cursor, within [`PICK_RADIUS`]:
/// (distance, path, key, world position).
fn pick_key(
    camera: &Camera,
    gt: &GlobalTransform,
    doc: &Document,
    c: Vec2,
) -> Option<(f32, usize, usize, Vec3)> {
    let mut best: Option<(f32, usize, usize, Vec3)> = None;
    for (pi, path) in doc.paths.iter().enumerate() {
        for (ki, key) in path.keys().iter().enumerate() {
            let w = world_pos(key.pos);
            let Ok(p) = camera.world_to_viewport(gt, w) else {
                continue;
            };
            let d = p.distance(c);
            if d <= PICK_RADIUS && best.is_none_or(|b| d < b.0) {
                best = Some((d, pi, ki, w));
            }
        }
    }
    best
}

/// The key whose frustum lines pass nearest the cursor, within
/// [`FRUSTUM_RADIUS`]: (distance, path, key).
fn pick_frustum(
    camera: &Camera,
    gt: &GlobalTransform,
    doc: &Document,
    aspect: f64,
    c: Vec2,
) -> Option<(f32, usize, usize)> {
    let mut best: Option<(f32, usize, usize)> = None;
    for (pi, path) in doc.paths.iter().enumerate() {
        for (ki, key) in path.keys().iter().enumerate() {
            let pts = crate::path_view::frustum(key, aspect)
                .map(|p| camera.world_to_viewport(gt, world_pos(p)).ok());
            for (a, b) in crate::path_view::FRUSTUM_EDGES {
                let (Some(a), Some(b)) = (pts[a], pts[b]) else {
                    continue;
                };
                let (d, _) = crate::path_view::closest_on_segment(c, a, b);
                if d <= FRUSTUM_RADIUS && best.is_none_or(|x| d < x.0) {
                    best = Some((d, pi, ki));
                }
            }
        }
    }
    best
}

/// The key a Ctrl+click at `c` would add on an evaluated path's curve.
fn pick_curve(
    camera: &Camera,
    gt: &GlobalTransform,
    doc: &Document,
    samples: &crate::path_view::PathSamples,
    rate: TickRate,
    c: Vec2,
) -> Option<CurveHit> {
    let mut best: Option<(f32, usize, f64)> = None;
    for (pi, s) in samples.samples.iter().enumerate() {
        if !s.evaluated {
            continue;
        }
        let pts: Vec<Option<Vec2>> = s
            .line
            .iter()
            .map(|&p| camera.world_to_viewport(gt, world_pos(p)).ok())
            .collect();
        if let Some((d, t)) = crate::path_view::curve_hit(&pts, &s.ticks, c, CURVE_RADIUS)
            && best.is_none_or(|b| d < b.0)
        {
            best = Some((d, pi, t));
        }
    }
    let (_, path, tick) = best?;
    let key = insert_on_curve(doc.paths.get(path)?, tick, rate)?;
    Some(CurveHit { path, key })
}

/// Is the cursor free to pick in the viewport: inside it, not over egui,
/// and the free camera is showing?
fn viewport_cursor(
    window: &Window,
    rect: &ViewportRect,
    egui: &EguiWantsInput,
    view: &PathView,
) -> Option<Vec2> {
    let c = window.cursor_position()?;
    let free = rect.contains(c)
        && !egui.is_pointer_over_area()
        && !egui.is_using_pointer()
        && !egui.is_popup_open()
        && view.pose.is_none();
    free.then_some(c)
}

/// With Ctrl held and the mouse free, find the key a click on the curve
/// would add ([`CurveHover`]). A key's eye under the cursor wins: a click
/// there picks the key.
#[allow(clippy::too_many_arguments)]
fn curve_hover(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    egui: Res<EguiWantsInput>,
    rect: Res<ViewportRect>,
    view: Res<PathView>,
    window: Single<&Window, With<PrimaryWindow>>,
    camera: Single<(&Camera, &GlobalTransform), With<ViewportCamera>>,
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    samples: Res<crate::path_view::PathSamples>,
    drag: Res<KeyDrag>,
    gizmo: Res<KeyGizmo>,
    mut hover: ResMut<CurveHover>,
) {
    let (camera, gt) = *camera;
    let hit = if ctrl_held(&keys)
        && drag.0.is_none()
        && !gizmo.grabbing()
        && !buttons.pressed(MouseButton::Right)
        && let Some(c) = viewport_cursor(&window, &rect, &egui, &view)
        && pick_key(camera, gt, &doc, c).is_none()
    {
        let rate = demo.map_or_else(TickRate::default, |d| d.0.tick_rate());
        pick_curve(camera, gt, &doc, &samples, rate, c)
    } else {
        None
    };
    if hover.0 != hit {
        hover.0 = hit;
    }
}

/// Left-click a keyframe to select it; drag to move it on the plane facing
/// the camera (hold Alt to move it horizontally instead). A click picks, in
/// order: a key's eye; with Ctrl, a point on a path's curve, which adds a
/// key there (on the curve's own pose, so the path keeps its shape) and
/// drags it; a key's frustum lines; a living player's body, which opens
/// `player_pick`'s menu. A click on nothing deselects.
#[allow(clippy::too_many_arguments)]
fn pick_and_drag(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    egui: Res<EguiWantsInput>,
    rect: Res<ViewportRect>,
    view: Res<PathView>,
    window: Single<&Window, With<PrimaryWindow>>,
    camera: Single<(&Camera, &GlobalTransform, &FlyCam), With<ViewportCamera>>,
    gizmo: Res<KeyGizmo>,
    hover: Res<CurveHover>,
    mut drag: ResMut<KeyDrag>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
    (demo, playback, mut menu): (
        Option<Res<DemoTimeline>>,
        Res<Playback>,
        ResMut<crate::player_pick::PlayerMenu>,
    ),
) {
    // A drag on the aiming gizmo's handles is the gizmo's.
    if gizmo.grabbing() {
        drag.0 = None;
        return;
    }
    let (camera, gt, fly) = *camera;
    let cursor = window.cursor_position();
    if !buttons.pressed(MouseButton::Left) {
        drag.0 = None;
    }

    if let (Some(d), Some(c)) = (&mut drag.0, cursor) {
        let Ok(ray) = camera.viewport_to_world(gt, c) else {
            return;
        };
        let Some(hit) = ray_plane(ray.origin, *ray.direction, d.point, d.normal) else {
            return;
        };
        let w = hit + d.offset;
        let pos = coords::world_to_source([f64::from(w.x), f64::from(w.y), f64::from(w.z)]);
        if let Some(key) = doc
            .paths
            .get(d.path)
            .and_then(|p| p.keys().get(d.key))
            .copied()
            && key.pos != pos
        {
            let i = d.key;
            d.press.drag(c, fly, &mut doc.paths[d.path], |path| {
                path.replace(i, CameraKey { pos, ..key });
            });
        }
        return;
    }

    if !buttons.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(c) = viewport_cursor(&window, &rect, &egui, &view) else {
        return;
    };
    // A click in the viewport closes a player's menu (or opens another).
    menu.open = None;

    let picked = if let Some((_, path, key, w)) = pick_key(camera, gt, &doc, c) {
        Some((path, key, w))
    } else if let Some(h) = hover.0.filter(|_| ctrl_held(&keys))
        && h.path < doc.paths.len()
    {
        let key = doc.paths[h.path].insert(h.key);
        Some((h.path, key, world_pos(h.key.pos)))
    } else {
        pick_frustum(camera, gt, &doc, f64::from(view.frame_aspect()), c).map(|(_, path, key)| {
            let w = world_pos(doc.paths[path].keys()[key].pos);
            (path, key, w)
        })
    };
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    // Then a living player's body: a menu to make a shot of them.
    if picked.is_none()
        && !shift
        && !ctrl_held(&keys)
        && let Some(demo) = &demo
        && let Ok(ray) = camera.viewport_to_world(gt, c)
        && let Some(player) =
            crate::player_pick::player_under(&demo.0, playback.tick, ray.origin, *ray.direction)
    {
        menu.open = Some(crate::player_pick::OpenMenu {
            player,
            at: c,
            fresh: true,
        });
        return;
    }
    let Some((path, key, w)) = picked else {
        // Shift+click on nothing keeps the selection (a slip must not lose it).
        if !shift {
            sel.clear_keys();
            sel.shot = None;
        }
        return;
    };
    // Shift+click adds the key to the selection or takes it out. It doesn't
    // start a drag.
    if shift && !ctrl_held(&keys) {
        sel.toggle(&doc, path, key);
        return;
    }
    sel.select_only(path, key);
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let normal = if alt {
        let [x, y, z] = coords::source_dir_to_world([0.0, 0.0, 1.0]);
        Vec3::new(x as f32, y as f32, z as f32)
    } else {
        *gt.forward()
    };
    let Ok(ray) = camera.viewport_to_world(gt, c) else {
        return;
    };
    // An edge-on plane gives no hit: the key is selected but can't move.
    let Some(grab) = ray_plane(ray.origin, *ray.direction, w, normal) else {
        return;
    };
    drag.0 = Some(Drag {
        press: Press::new(c, fly, &doc.paths[path]),
        path,
        key,
        point: w,
        normal,
        offset: w - grab,
    });
}

/// Turn finished edits into an undo step: once no mouse button is held and
/// no text field has focus, any change since the last step is committed.
///
/// First the shot list is tidied (`Document::tidy`), every frame: a path or
/// shot added anywhere this frame gets its id and goes right after the item
/// that was selected before it (`anchor`, last frame's selection), so the
/// list change lands in the same undo step as the addition.
pub(crate) fn settle_history(
    buttons: Res<ButtonInput<MouseButton>>,
    egui: Res<EguiWantsInput>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
    mut state: ResMut<ProjectState>,
    mut anchor: Local<Option<crate::project::ListItem>>,
) {
    let ids = |d: &Document| -> Vec<u32> {
        let paths = d.paths.iter().map(|p| p.id);
        paths.chain(d.shots.iter().map(|s| s.id)).collect()
    };
    let was = ids(&doc);
    let tidied = doc.bypass_change_detection().tidy(*anchor);
    history.number_new(doc.bypass_change_detection());
    if tidied || was != ids(&doc) {
        doc.set_changed();
    }
    // A folder that went (deleted, or its creation undone) is no longer
    // collapsed, so a new folder reusing its id opens expanded.
    if !state.collapsed.is_empty() {
        state
            .bypass_change_detection()
            .collapsed
            .retain(|&id| doc.folder(id).is_some());
    }
    sel.clamp(&doc);
    *anchor = doc.id_of(Item::selected(&sel));
    if buttons.get_pressed().next().is_some() || egui.wants_any_keyboard_input() {
        return;
    }
    history.commit(&doc);
}

/// A new demo: the follow aims were of the old one.
fn forget_aims(mut aims: ResMut<crate::follow_aim::FollowAims>) {
    aims.clear();
}

/// Cached evaluator for the active path.
#[derive(Default)]
pub(crate) struct EvalCache {
    path: Option<CameraPath>,
    rate: Option<TickRate>,
    eval: Option<PathEvaluator>,
}

#[allow(clippy::too_many_arguments)] // Bevy system parameters
pub(crate) fn update_path_view(
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    playback: Res<Playback>,
    project: Res<ProjectState>,
    bodies: Option<Res<crate::bodies::DemoBodies>>,
    mut cache: Local<EvalCache>,
    mut aims: ResMut<crate::follow_aim::FollowAims>,
    mut view: ResMut<PathView>,
    mut preview: ResMut<PathPreview>,
) {
    let mut follow = false;
    let held = bodies.as_ref().map(|b| b.lock());
    let (status, pose) = match (&demo, view.wanted) {
        (Some(demo), _) if let Some(player) = view.watch => {
            let shot = project
                .trial
                .as_ref()
                .and_then(|t| t.current(&sel, &doc))
                .or_else(|| sel.active_shot(&doc))
                .filter(|s| player_index(&demo.0, s.player) == Some(player));
            follow = shot.is_some_and(PovShot::is_follow);
            let pose = match shot {
                Some(shot) => shot_pose_with(
                    &mut aims,
                    &demo.0,
                    held.as_ref().map(|h| &h.bodies),
                    shot,
                    player,
                    playback.tick,
                ),
                None => eye_pose(&demo.0, player, playback.tick, PLAYER_FOV),
            };
            match pose {
                Some(pose) => (PathPreview::Watching, Some(pose)),
                None => (PathPreview::NotAlive, None),
            }
        }
        (None, _) if view.watch.is_some() => (PathPreview::NoDemo, None),
        (_, false) => (PathPreview::Off, None),
        (None, true) => (PathPreview::NoDemo, None),
        (Some(demo), true) => {
            let rate = demo.0.tick_rate();
            let path = sel.active(&doc);
            if cache.path.as_ref() != path || cache.rate != Some(rate) {
                cache.path = path.cloned();
                cache.rate = Some(rate);
                cache.eval = path.and_then(|p| p.evaluator(rate));
            }
            let status = preview_status(path, cache.eval.as_ref(), playback.tick);
            let pose = cache.eval.as_ref().and_then(|e| e.eval_tick(playback.tick));
            (status, pose)
        }
    };
    if *preview != status {
        *preview = status;
    }
    if view.pose != pose {
        view.pose = pose;
    }
    if view.follow != follow {
        view.follow = follow;
    }
    let aspect = doc.render.aspect();
    if view.aspect != aspect {
        view.aspect = aspect;
    }
}

/// A file's name for messages; the full path is in the window title.
fn short_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app with just `open_project`, and the demos it was told to load.
    fn opener() -> App {
        let mut app = App::new();
        app.insert_resource(AppConfig(crate::config::Config::default()))
            .insert_resource(UserSettingsFile::load(None))
            .init_resource::<DemoStatus>()
            .init_resource::<Document>()
            .init_resource::<History>()
            .init_resource::<Selection>()
            .init_resource::<ProjectState>()
            .init_resource::<Playback>()
            .init_resource::<PathView>()
            .init_resource::<Clipboard>()
            .add_message::<OpenProject>()
            .add_message::<OpenDemo>()
            .add_message::<ProjectEvent>()
            .add_systems(Update, open_project);
        app.world_mut().spawn(FlyCam::default());
        app
    }

    fn demos(app: &mut App) -> Vec<PathBuf> {
        let mut m = app.world_mut().resource_mut::<Messages<OpenDemo>>();
        m.drain().map(|d| d.0).collect()
    }

    #[test]
    fn a_project_that_asks_for_more_waits_for_the_answer() {
        let dir = crate::test_dir::TestDir::new("project-asks");
        let file = dir.join("clip.sightline");
        let demo = PathBuf::from(r"\\sightline-test.invalid\demos\a.dem");
        let mut p = ProjectFile::new(Some(demo.clone()), None, Vec::new());
        p.render.commands = vec!["echo a".into()];
        p.write(&file).unwrap();

        let mut app = opener();
        let ask = |app: &mut App| {
            app.world_mut().write_message(OpenProject(file.clone()));
            app.update();
            let state = app.world().resource::<ProjectState>();
            assert!(state.question.is_some() && state.file.is_none());
            assert!(
                app.world()
                    .resource::<Document>()
                    .render
                    .commands
                    .is_empty()
            );
            assert_eq!(app.world().resource::<AppConfig>().0.demo, None);
            assert!(demos(app).is_empty(), "opened before the answer");
        };
        let answer = |app: &mut App, a: Answer| {
            let mut state = app.world_mut().resource_mut::<ProjectState>();
            state.question.as_mut().unwrap().answer = Some(a);
            app.update();
            assert!(app.world().resource::<ProjectState>().question.is_none());
        };

        ask(&mut app);
        answer(&mut app, Answer::DontOpen);
        assert!(demos(&mut app).is_empty());
        assert!(app.world().resource::<ProjectState>().file.is_none());
        // A no isn't remembered as a yes.
        ask(&mut app);
        // The file changes while the question is open: what was asked about
        // is what opens.
        let mut other = p.clone();
        other.render.commands = vec!["echo b".into()];
        other.write(&file).unwrap();
        answer(&mut app, Answer::Open);
        assert_eq!(demos(&mut app), std::slice::from_ref(&demo));
        let doc = app.world().resource::<Document>();
        assert_eq!(doc.render.commands, ["echo a"]);

        // The same project again: no question.
        p.write(&file).unwrap();
        app.world_mut().write_message(OpenProject(file.clone()));
        app.update();
        let state = app.world().resource::<ProjectState>();
        assert!(state.question.is_none() && state.file.is_some());
    }

    #[test]
    fn a_question_from_the_start_is_asked() {
        let mut p = ProjectFile::new(None, None, Vec::new());
        p.render.commands = vec!["echo a".into()];
        let user = crate::settings::UserSettings::default();
        let question = Question::about(Path::new("clip.sightline"), &p, &user);
        assert!(question.is_some());
        let mut app = opener();
        // In the order `main` has them: what it hands over, then the plugin.
        app.insert_resource(StartupProject {
            project: None,
            question,
        })
        .insert_resource(ProjectState::of(&Document::new_project()))
        .add_systems(Startup, load_startup_project);
        app.update();
        assert!(app.world().resource::<ProjectState>().question.is_some());
    }

    #[test]
    fn a_project_can_open_without_its_commands() {
        let dir = crate::test_dir::TestDir::new("project-asks-less");
        let file = dir.join("clip.sightline");
        let mut p = ProjectFile::new(None, None, Vec::new());
        p.render.commands = vec!["echo a".into()];
        p.render.configs = vec![dir.join("a.cfg")];
        p.write(&file).unwrap();
        let mut app = opener();
        app.world_mut().write_message(OpenProject(file.clone()));
        app.update();
        let mut state = app.world_mut().resource_mut::<ProjectState>();
        state.question.as_mut().unwrap().answer = Some(Answer::WithoutCommands);
        app.update();
        let (doc, state) = (
            app.world().resource::<Document>(),
            app.world().resource::<ProjectState>(),
        );
        assert!(doc.render.commands.is_empty() && doc.render.configs.is_empty());
        assert_eq!(state.file.as_ref(), Some(&file));
        assert!(state.is_dirty(doc), "a save would change the file");
        let user = app.world().resource::<UserSettingsFile>();
        assert!(user.settings.allowed.is_empty());
    }

    fn key(tick: i32, x: f64) -> CameraKey {
        CameraKey::from_euler(
            Tick::from_int(tick),
            [x, 0.0, 0.0],
            QEulerAngles::default(),
            90.0,
        )
    }

    /// A curving path: five keys turning, climbing and zooming.
    fn curvy(smoothing: Smoothing) -> CameraPath {
        let mut p = CameraPath::new("p");
        set_smoothing(&mut p, smoothing);
        let keys = [
            (0, [0.0, 0.0, 64.0], (0.0, 0.0, 0.0), 90.0),
            (64, [200.0, 80.0, 96.0], (10.0, 40.0, 0.0), 80.0),
            (160, [260.0, 320.0, 64.0], (-5.0, 120.0, 10.0), 70.0),
            (200, [100.0, 400.0, 128.0], (20.0, 170.0, -5.0), 95.0),
            (320, [-150.0, 250.0, 80.0], (0.0, 250.0, 0.0), 60.0),
        ];
        for (t, pos, (pitch, yaw, roll), fov) in keys {
            p.insert(CameraKey::from_euler(
                Tick::from_int(t),
                pos,
                QEulerAngles { pitch, yaw, roll },
                fov,
            ));
        }
        p
    }

    /// The largest differences in position (units), rotation (degrees) and
    /// FOV (degrees) between two paths, over 200 points of their range.
    fn largest_change(a: &CameraPath, b: &CameraPath) -> (f64, f64, f64) {
        let rate = TickRate::CS2_DEMO;
        let (ea, eb) = (a.evaluator(rate).unwrap(), b.evaluator(rate).unwrap());
        let (lo, hi) = a.tick_range().unwrap();
        let mut worst = (0.0_f64, 0.0_f64, 0.0_f64);
        for i in 0..=200 {
            let t = Tick::new(lo.0 + (hi.0 - lo.0) * f64::from(i) / 200.0);
            let (pa, pb) = (ea.eval_tick(t).unwrap(), eb.eval_tick(t).unwrap());
            let dp = (0..3)
                .map(|k| (pa.pos[k] - pb.pos[k]).abs())
                .fold(0.0, f64::max);
            let dot = pa.rot.dot(pb.rot).abs().min(1.0);
            let dr = 2.0 * dot.acos().to_degrees();
            worst = (
                worst.0.max(dp),
                worst.1.max(dr),
                worst.2.max((pa.fov - pb.fov).abs()),
            );
        }
        worst
    }

    #[test]
    fn insert_on_curve_takes_the_curves_pose() {
        let p = curvy(Smoothing::Cubic);
        let rate = TickRate::CS2_DEMO;
        let k = insert_on_curve(&p, 100.4, rate).unwrap();
        assert_eq!(k.tick, Tick::from_int(100), "rounded to a whole tick");
        let pose = p.evaluator(rate).unwrap().eval_tick(k.tick).unwrap();
        assert_eq!((k.pos, k.rot, k.fov), (pose.pos, pose.rot, pose.fov));
    }

    #[test]
    fn insert_on_curve_refuses_ends_keys_and_short_paths() {
        let p = curvy(Smoothing::Cubic);
        let rate = TickRate::CS2_DEMO;
        // On or past an end, or rounding onto one.
        for t in [-5.0, 0.0, 0.4, 319.6, 320.0, 400.0] {
            assert!(insert_on_curve(&p, t, rate).is_none(), "{t}");
        }
        // On an existing key's tick.
        assert!(insert_on_curve(&p, 64.3, rate).is_none());
        assert!(insert_on_curve(&p, 1.0, rate).is_some());
        // A cubic path with three keys can't be evaluated.
        let mut short = CameraPath::new("s");
        for t in [0, 64, 128] {
            short.insert(key(t, f64::from(t)));
        }
        assert!(insert_on_curve(&short, 32.0, rate).is_none());
    }

    #[test]
    fn inserting_on_a_cubic_curve_keeps_its_shape() {
        let p = curvy(Smoothing::Cubic);
        let mut q = p.clone();
        for t in [17.0, 100.0, 181.0, 290.0] {
            q.insert(insert_on_curve(&p, t, TickRate::CS2_DEMO).unwrap());
        }
        let (pos, rot, fov) = largest_change(&p, &q);
        // Position and FOV are HLAE's clamped spline: the spline through
        // the added points is the same spline.
        assert!(pos < 1e-6, "position moved {pos}");
        assert!(fov < 1e-6, "FOV moved {fov}");
        // sCubic rotation is solved iteratively per key, so it shifts a
        // little: 0.18° on this path, well under a degree.
        assert!(rot < ROTATION_SHIFT, "rotation moved {rot} degrees");
    }

    /// How far (degrees) sCubic rotation may move when keys are added on
    /// the curve, in `inserting_on_a_cubic_curve_keeps_its_shape`.
    const ROTATION_SHIFT: f64 = 0.5;

    #[test]
    fn inserting_on_a_linear_curve_is_exact() {
        let p = curvy(Smoothing::Linear);
        let mut q = p.clone();
        for t in [17.0, 100.0, 181.0, 290.0] {
            q.insert(insert_on_curve(&p, t, TickRate::CS2_DEMO).unwrap());
        }
        let (pos, rot, fov) = largest_change(&p, &q);
        assert!(pos < 1e-9 && fov < 1e-9, "{pos} {fov}");
        // Only rounding: acos near 1 is coarse.
        assert!(rot < 1e-4, "{rot}");
    }

    #[test]
    fn smoothing_reads_and_sets_all_three_interpolators() {
        let mut p = CameraPath::new("p");
        assert_eq!(smoothing(&p), Smoothing::Cubic, "HLAE's default");
        set_smoothing(&mut p, Smoothing::Linear);
        assert_eq!(p.position_interp, DoubleInterp::Linear);
        assert_eq!(p.rotation_interp, QuatInterp::SLinear);
        assert_eq!(p.fov_interp, DoubleInterp::Linear);
        assert_eq!(smoothing(&p), Smoothing::Linear);
        assert_eq!(keys_needed(&p), 2);
        p.fov_interp = DoubleInterp::Cubic;
        assert_eq!(smoothing(&p), Smoothing::Custom);
        set_smoothing(&mut p, Smoothing::Custom);
        assert_eq!(p.fov_interp, DoubleInterp::Cubic, "Custom changes nothing");
        set_smoothing(&mut p, Smoothing::Cubic);
        assert_eq!(smoothing(&p), Smoothing::Cubic);
        assert_eq!(keys_needed(&p), 4);
    }

    #[test]
    fn neighbour_key_skips_the_playhead_tick() {
        let mut doc = Document::default();
        let mut sel = Selection::default();
        for t in [100, 200, 300] {
            add_key(&mut doc, &mut sel, key(t, 0.0));
        }
        let p = &doc.paths[0];
        assert_eq!(neighbour_key(p, Tick::from_int(50), false), None);
        assert_eq!(neighbour_key(p, Tick::from_int(50), true), Some(0));
        assert_eq!(neighbour_key(p, Tick::from_int(200), true), Some(2));
        assert_eq!(neighbour_key(p, Tick::from_int(200), false), Some(0));
        assert_eq!(neighbour_key(p, Tick::new(200.3), false), Some(0));
        assert_eq!(neighbour_key(p, Tick::from_int(250), false), Some(1));
        assert_eq!(neighbour_key(p, Tick::from_int(300), true), None);
    }

    #[test]
    fn first_key_creates_a_path_and_selects_the_key() {
        let mut doc = Document::default();
        let mut sel = Selection::default();
        assert!(!add_key(&mut doc, &mut sel, key(100, 1.0)));
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(doc.paths[0].name, "Path 1");
        assert_eq!(sel.key, Some(0));
        // Earlier tick: inserted before, selection follows it.
        add_key(&mut doc, &mut sel, key(50, 2.0));
        assert_eq!(sel.key, Some(0));
        assert_eq!(doc.paths[0].keys()[1].tick, Tick::from_int(100));
        // Same tick replaces.
        assert!(add_key(&mut doc, &mut sel, key(100, 3.0)));
        assert_eq!(doc.paths[0].keys().len(), 2);
        assert_eq!(doc.paths[0].keys()[1].pos[0], 3.0);
    }

    #[test]
    fn delete_and_new_paths() {
        let mut doc = Document::default();
        let mut sel = Selection::default();
        assert!(!delete_selected(&mut doc, &mut sel));
        add_key(&mut doc, &mut sel, key(1, 0.0));
        assert!(delete_selected(&mut doc, &mut sel));
        assert!(doc.paths[0].keys().is_empty());
        assert_eq!(sel.key, None);

        new_path(&mut doc, &mut sel);
        assert_eq!(doc.paths[1].name, "Path 2");
        assert_eq!(sel.path, 1);
        doc.paths[0].name = "Path 3".into();
        sel.path = 0;
        delete_path(&mut doc, &mut sel);
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(unique_path_name(&doc), "Path 1");
        delete_path(&mut doc, &mut sel);
        assert!(doc.paths.is_empty());
        assert_eq!(sel, Selection::default());
    }

    #[test]
    fn edit_key_follows_and_refuses_collisions() {
        let mut doc = Document::default();
        let mut sel = Selection::default();
        for t in [0, 64, 128] {
            add_key(&mut doc, &mut sel, key(t, 0.0));
        }
        sel.key = Some(0);
        assert!(edit_key(&mut doc, &mut sel, key(200, 0.0)));
        assert_eq!(sel.key, Some(2));
        assert!(!edit_key(&mut doc, &mut sel, key(64, 0.0)));
        assert_eq!(doc.paths[0].keys()[2].tick, Tick::from_int(200));
    }

    #[test]
    fn selection_clamps() {
        let mut doc = Document::default();
        let mut sel = Selection::path_key(3, Some(5));
        sel.clamp(&doc);
        assert_eq!(sel, Selection::default());
        add_key(&mut doc, &mut sel, key(0, 0.0));
        sel.key = Some(1);
        sel.clamp(&doc);
        assert_eq!(sel.key, None);
    }

    /// One path "p" with keys at `ticks`, nothing selected.
    fn path_doc(ticks: &[i32]) -> (Document, Selection) {
        let mut doc = Document::default();
        let mut p = CameraPath::new("p");
        for (i, &t) in ticks.iter().enumerate() {
            p.insert(key(t, i as f64));
        }
        doc.paths.push(p);
        (doc, Selection::path_key(0, None))
    }

    fn ticks_of(doc: &Document) -> Vec<i32> {
        doc.paths[0].keys().iter().map(|k| k.tick.round()).collect()
    }

    fn selected(doc: &Document, sel: &Selection) -> Vec<i64> {
        sel.selected_ticks(doc).into_iter().collect()
    }

    #[test]
    fn toggle_adds_and_removes_and_the_newest_is_active() {
        let (doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        sel.select_only(0, 1);
        sel.toggle(&doc, 0, 3);
        assert_eq!(selected(&doc, &sel), vec![10, 30]);
        assert_eq!(sel.key, Some(3));
        assert_eq!((sel.count(), sel.more()), (2, 1));
        // Taking out a non-active key leaves the active one.
        sel.toggle(&doc, 0, 1);
        assert_eq!(selected(&doc, &sel), vec![30]);
        assert_eq!(sel.key, Some(3));
        // Taking out the last one leaves nothing, and no stray active key.
        sel.toggle(&doc, 0, 3);
        assert_eq!(sel.count(), 0);
        assert_eq!(sel.key, None);
        // Taking out the active key hands over to another selected key.
        sel.select_only(0, 0);
        sel.toggle(&doc, 0, 2);
        sel.toggle(&doc, 0, 2);
        assert_eq!((sel.key, sel.count()), (Some(0), 1));
        sel.toggle(&doc, 0, 2);
        sel.toggle(&doc, 0, 2);
        assert_eq!(selected(&doc, &sel), vec![0]);
    }

    #[test]
    fn toggle_on_another_path_or_with_a_shot_starts_over() {
        let (mut doc, mut sel) = path_doc(&[0, 10]);
        let mut q = CameraPath::new("q");
        q.insert(key(5, 0.0));
        doc.paths.push(q);
        sel.select_all(&doc);
        sel.toggle(&doc, 1, 0);
        assert_eq!((sel.path, sel.key, sel.count()), (1, Some(0), 1));
    }

    #[test]
    fn range_runs_from_the_active_key() {
        let (doc, mut sel) = path_doc(&[0, 10, 20, 30, 40]);
        sel.select_only(0, 1);
        sel.select_range(&doc, 0, 3);
        assert_eq!(selected(&doc, &sel), vec![10, 20, 30]);
        assert_eq!(sel.key, Some(1), "the anchor stays active");
        // Backwards, and a second range from the same anchor replaces the first.
        sel.select_range(&doc, 0, 0);
        assert_eq!(selected(&doc, &sel), vec![0, 10]);
        // With nothing selected a range is just the clicked key.
        sel.clear_keys();
        sel.select_range(&doc, 0, 4);
        assert_eq!(selected(&doc, &sel), vec![40]);
    }

    #[test]
    fn nudge_sizes_follow_the_tick_rate() {
        let rate = TickRate::CS2_DEMO;
        assert_eq!(nudge_ticks(Action::NudgeBack, rate), -1);
        assert_eq!(nudge_ticks(Action::NudgeForward, rate), 1);
        assert_eq!(nudge_ticks(Action::NudgeSecondForward, rate), 64);
        assert_eq!(nudge_ticks(Action::NudgeSecondBack, rate), -64);
        assert_eq!(nudge_ticks(Action::Undo, rate), 0);
    }

    #[test]
    fn select_set_replaces_or_adds() {
        let (doc, mut sel) = path_doc(&[0, 10, 20, 30, 40]);
        sel.select_only(0, 4);
        sel.select_set(&doc, 0, &[1, 2], false);
        assert_eq!(selected(&doc, &sel), vec![10, 20]);
        assert_eq!(sel.key, Some(1), "the first becomes active");
        sel.select_set(&doc, 0, &[3, 4], true);
        assert_eq!(selected(&doc, &sel), vec![10, 20, 30, 40]);
        assert_eq!(sel.key, Some(1), "the active key stays");
        // An empty box without add clears.
        sel.select_set(&doc, 0, &[], false);
        assert_eq!((sel.key, sel.count()), (None, 0));
    }

    #[test]
    fn select_all_keeps_the_active_key() {
        let (doc, mut sel) = path_doc(&[0, 10, 20]);
        sel.select_all(&doc);
        assert_eq!((sel.key, sel.count()), (Some(0), 3));
        sel.select_only(0, 2);
        sel.select_all(&doc);
        assert_eq!((sel.key, sel.count()), (Some(2), 3));
        sel.clear_keys();
        assert_eq!((sel.key, sel.count()), (None, 0));
        let (empty, mut none) = path_doc(&[]);
        none.select_all(&empty);
        assert_eq!(none.count(), 0);
    }

    #[test]
    fn selection_drops_keys_that_are_gone() {
        let (mut doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        sel.select_all(&doc);
        // The active key (0) and 20 disappear, as after an undo.
        doc.paths[0].remove(2);
        doc.paths[0].remove(0);
        sel.clamp(&doc);
        assert_eq!(selected(&doc, &sel), vec![10, 30]);
        assert!(sel.key.is_some(), "another selected key became active");
        doc.paths[0].remove(1);
        doc.paths[0].remove(0);
        sel.clamp(&doc);
        assert_eq!((sel.key, sel.count()), (None, 0));
    }

    #[test]
    fn a_carried_selection_stays_on_its_own_items() {
        let (mut before, _) = path_doc(&[0, 10, 20, 30]);
        before.paths.insert(0, CameraPath::new("first"));
        (before.paths[0].id, before.paths[1].id) = (1, 2);
        let mut sel = Selection::path_key(1, Some(3));
        sel.toggle(&before, 1, 1);
        assert_eq!((sel.key, selected(&before, &sel)), (Some(1), vec![10, 30]));
        // The path before it goes, and so does its first key.
        let mut after = before.clone();
        after.paths.remove(0);
        after.paths[0].remove(0);
        let now = sel.carried(&before, &after);
        assert_eq!((now.path, now.key), (0, Some(0)));
        assert_eq!(selected(&after, &now), vec![10, 30]);
        assert_eq!(now.carried(&after, &before), sel);
        // The active key goes: another selected one takes its place.
        after.paths[0].remove(0);
        let now = sel.carried(&before, &after);
        assert_eq!((now.key, selected(&after, &now)), (Some(1), vec![30]));
    }

    #[test]
    fn deleting_several_keys_is_one_edit() {
        let (mut doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        let mut history = History::default();
        history.commit(&doc);
        sel.select_only(0, 0);
        sel.toggle(&doc, 0, 2);
        assert!(delete_selected(&mut doc, &mut sel));
        assert_eq!(ticks_of(&doc), vec![10, 30]);
        assert_eq!(sel.count(), 0);
        history.commit(&doc);
        history.undo(&mut doc);
        assert_eq!(ticks_of(&doc), vec![0, 10, 20, 30]);
        history.redo(&mut doc);
        assert_eq!(ticks_of(&doc), vec![10, 30]);
        assert!(!delete_selected(&mut doc, &mut sel), "nothing selected");
    }

    #[test]
    fn nudge_moves_the_group_and_the_selection_follows() {
        let (mut doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        sel.select_only(0, 1);
        sel.toggle(&doc, 0, 2);
        assert!(nudge(&mut doc, &mut sel, 5, None));
        assert_eq!(ticks_of(&doc), vec![0, 15, 25, 30]);
        assert_eq!(selected(&doc, &sel), vec![15, 25]);
        assert_eq!(doc.paths[0].keys()[sel.key.unwrap()].tick.round(), 25);
        // Into an unselected key: refused, nothing moved.
        assert!(!nudge(&mut doc, &mut sel, 5, None));
        assert_eq!(ticks_of(&doc), vec![0, 15, 25, 30]);
        assert_eq!(selected(&doc, &sel), vec![15, 25]);
        // Past the demo's ticks: refused.
        let range = Some((Tick::from_int(0), Tick::from_int(30)));
        assert!(!nudge(&mut doc, &mut sel, 10, range));
        // Onto the unselected key at 0: refused.
        assert!(!nudge(&mut doc, &mut sel, -15, range));
        assert!(nudge(&mut doc, &mut sel, -5, range));
        assert_eq!(ticks_of(&doc), vec![0, 10, 20, 30]);
    }

    #[test]
    fn retime_from_a_snapshot_rounds_and_refuses_without_losing_the_shape() {
        let (mut doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        sel.select_only(0, 1);
        sel.toggle(&doc, 0, 2);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        assert_eq!((snap.span(), snap.count()), ((10, 20), 2));
        // Each frame of a drag retimes from the snapshot: 10/20 -> 10.5/20.5
        // rounds to 11/21 (ties away from zero), and back again exactly.
        assert!(retime(&mut doc, &mut sel, &snap, |t| t + 0.5));
        assert_eq!(ticks_of(&doc), vec![0, 11, 21, 30]);
        // A frame that lands 20 on the key at 30 is refused: the keys and the
        // selection are the snapshot's again.
        assert!(!retime(&mut doc, &mut sel, &snap, |t| t + 10.0));
        assert_eq!(ticks_of(&doc), vec![0, 10, 20, 30]);
        assert_eq!(selected(&doc, &sel), vec![10, 20]);
        assert_eq!(doc.paths[0].keys()[sel.key.unwrap()].tick.round(), 20);
        // The next frame can be fine again.
        assert!(retime(&mut doc, &mut sel, &snap, |t| t + 3.0));
        assert_eq!(ticks_of(&doc), vec![0, 13, 23, 30]);
        // Moving past the unselected keys re-sorts and the selection follows.
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        assert!(retime(&mut doc, &mut sel, &snap, |t| t + 30.0));
        assert_eq!(ticks_of(&doc), vec![0, 30, 43, 53]);
        assert_eq!(selected(&doc, &sel), vec![43, 53]);
        // The keys carry their data with them (x was the original index).
        let xs: Vec<f64> = doc.paths[0].keys().iter().map(|k| k.pos[0]).collect();
        assert_eq!(xs, vec![0.0, 3.0, 1.0, 2.0]);
    }

    #[test]
    fn a_drag_back_to_where_it_began_is_an_impact_shot_again() {
        use sightline_core::impact::{Framing, Side};
        let (mut doc, mut sel) = path_doc(&[0, 10, 20, 30]);
        let keys = doc.paths[0].keys().to_vec();
        let impact = Impact {
            kill: 10,
            victim: 1,
            camera: Framing {
                side: Side::Left,
                angle: 90.0,
                distance: 100.0,
                height: 24.0,
                fov: 60.0,
                before: 0.5,
                after: 1.75,
            },
        };
        doc.paths[0].set_impact(impact, &keys);
        let before = doc.clone();
        sel.select_only(0, 1);
        for snap in [
            KeySnapshot::take(&doc, &sel).unwrap(),
            KeySnapshot::whole_path(&doc, &sel, 0).unwrap(),
        ] {
            assert!(retime(&mut doc, &mut sel, &snap, |t| t + 3.0));
            assert_eq!(doc.paths[0].impact(), None, "moved by hand");
            assert!(retime(&mut doc, &mut sel, &snap, |t| t));
            assert_eq!(doc, before, "nothing to undo");
        }
        // A refused frame puts the keys back too.
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        assert!(retime(&mut doc, &mut sel, &snap, |t| t + 3.0));
        assert!(!retime(&mut doc, &mut sel, &snap, |t| t + 10.0));
        assert_eq!(doc, before);
    }

    #[test]
    fn a_click_on_a_key_leaves_an_impact_shot_alone() {
        use sightline_core::impact::{Framing, Side};
        let (mut doc, _) = path_doc(&[0, 10, 20, 30]);
        let mut keys = doc.paths[0].keys().to_vec();
        // Like a placed camera's: not a number an f32 can hold.
        keys[1].pos = [1000.1, -200.7, 64.3];
        let camera = Framing {
            side: Side::Left,
            angle: 90.0,
            distance: 100.0,
            height: 24.0,
            fov: 60.0,
            before: 0.5,
            after: 1.75,
        };
        let impact = Impact {
            kill: 10,
            victim: 1,
            camera,
        };
        doc.paths[0].set_impact(impact, &keys);
        let before = doc.paths[0].clone();
        let path = &mut doc.paths[0];
        let at = Vec2::new(200.0, 100.0);
        // What a drag by `by` makes of the key, the way the viewport does it.
        let moved = |by: f32| {
            let w = world_pos(keys[1].pos) + Vec3::X * by;
            let pos = coords::world_to_source([f64::from(w.x), f64::from(w.y), f64::from(w.z)]);
            CameraKey { pos, ..keys[1] }
        };
        assert_ne!(moved(0.0), keys[1], "or this shows nothing");
        let view = FlyCam::default();
        let mut press = Press::new(at, &view, path);
        for by in [0.0, 1.0, 2.0, 0.0] {
            press.drag(at + Vec2::X * by, &view, path, |p| {
                p.replace(1, moved(by));
            });
            assert_eq!(*path, before, "still a click");
        }
        press.drag(at + Vec2::X * 8.0, &view, path, |p| {
            p.replace(1, moved(8.0));
        });
        assert_eq!(path.impact(), None, "moved by hand");
        // A drag may end on less than what started it.
        press.drag(at + Vec2::X, &view, path, |p| {
            p.replace(1, moved(1.0));
        });
        assert_eq!(path.keys()[1], moved(1.0));
        press.drag(at, &view, path, |p| {
            p.replace(1, moved(0.0));
        });
        assert_eq!(*path, before, "back where it began");
        // A turn that snaps back to nothing does the same.
        press.drag(at + Vec2::X * 9.0, &view, path, |p| {
            p.replace(1, keys[1]);
        });
        assert_eq!(*path, before);
        // The wheel changes the fly speed only.
        let faster = FlyCam {
            speed: view.speed * 2.0,
            ..view.clone()
        };
        let mut press = Press::new(at, &view, path);
        press.drag(at, &faster, path, |p| {
            p.replace(1, moved(0.0));
        });
        assert_eq!(*path, before);
        // Flying with the button held carries the key along.
        let flown = FlyCam {
            yaw: view.yaw + 1.0,
            ..view.clone()
        };
        let mut press = Press::new(at, &view, path);
        press.drag(at, &flown, path, |p| {
            p.replace(1, moved(1.0));
        });
        assert_eq!(path.keys()[1], moved(1.0));
        press.drag(at, &view, path, |p| {
            p.replace(1, moved(0.0));
        });
        assert_eq!(*path, before);
        // An undo in the middle of a drag isn't undone by its end.
        press.drag(at + Vec2::X * 5.0, &view, path, |p| {
            p.replace(1, moved(5.0));
        });
        *path = before.clone();
        press.drag(at, &view, path, |p| {
            p.replace(1, moved(0.0));
        });
        assert_eq!(*path, before);
        path.remove(3);
        press.drag(at, &view, path, |p| {
            p.replace(1, moved(0.0));
        });
        assert_eq!(path.keys().len(), 3);
    }

    /// The viewport with a click held on a key while the view on screen still
    /// glides to where the free camera already is.
    #[test]
    fn a_press_while_the_view_glides_is_still_a_click() {
        use bevy::camera::{CameraProjection, RenderTargetInfo};
        use std::time::Duration;

        use crate::camera::{CameraMove, Glide, apply_transform};
        use sightline_core::impact::{Framing, Side};

        /// One frame at mouse place `at`: the view moves on, then the press.
        fn frame(app: &mut App, at: Vec2) {
            let mut windows = app.world_mut().query::<&mut Window>();
            let mut window = windows.single_mut(app.world_mut()).unwrap();
            window.set_cursor_position(Some(at));
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .update_with_duration(Duration::from_millis(50));
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .clear();
        }
        fn on_screen(app: &mut App) -> Transform {
            let mut views = app
                .world_mut()
                .query_filtered::<&Transform, With<ViewportCamera>>();
            *views.single(app.world()).unwrap()
        }

        let size = Vec2::new(800.0, 600.0);
        let mut camera = Camera::default();
        camera.computed.target_info = Some(RenderTargetInfo {
            physical_size: size.as_uvec2(),
            scale_factor: 1.0,
        });
        let mut lens = PerspectiveProjection::default();
        lens.update(size.x, size.y);
        camera.computed.clip_from_view = lens.get_clip_from_view();

        let mut app = App::new();
        app.init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<EguiWantsInput>()
            .init_resource::<PathView>()
            .init_resource::<KeyGizmo>()
            .init_resource::<CurveHover>()
            .init_resource::<KeyDrag>()
            .init_resource::<Document>()
            .init_resource::<Selection>()
            .init_resource::<Playback>()
            .init_resource::<crate::player_pick::PlayerMenu>()
            .init_resource::<Glide>()
            .init_resource::<Time<Real>>()
            .insert_resource(ViewportRect {
                min: Vec2::ZERO,
                max: size,
                covered: false,
            })
            .add_systems(
                Update,
                (
                    apply_transform,
                    |mut q: Query<(&Transform, &mut GlobalTransform)>| {
                        for (t, mut g) in &mut q {
                            *g = GlobalTransform::from(*t);
                        }
                    },
                    pick_and_drag,
                )
                    .chain(),
            );
        let mut window = Window::default();
        window.resolution.set(size.x, size.y);
        app.world_mut().spawn((window, PrimaryWindow));
        let start = FlyCam {
            pos: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            ..FlyCam::default()
        };
        app.world_mut().spawn((
            camera,
            Projection::Perspective(lens),
            Transform::default(),
            GlobalTransform::default(),
            ViewportCamera,
            start.clone(),
        ));

        // An impact shot with one key straight ahead.
        let key = |tick, pos| {
            CameraKey::from_euler(Tick::from_int(tick), pos, QEulerAngles::default(), 90.0)
        };
        let mut path = CameraPath::new("a");
        let impact = Impact {
            kill: 10,
            victim: 1,
            camera: Framing {
                side: Side::Left,
                angle: 90.0,
                distance: 100.0,
                height: 24.0,
                fov: 60.0,
                before: 0.5,
                after: 1.75,
            },
        };
        let keys = [key(0, [300.1, 0.0, 0.0]), key(20, [300.1, 900.0, 0.0])];
        path.set_impact(impact, &keys);
        app.world_mut()
            .resource_mut::<Document>()
            .paths
            .push(path.clone());

        let middle = size / 2.0;
        frame(&mut app, middle);
        // A new view: the free camera is there at once, the screen glides.
        let there = FlyCam {
            pos: [0.0, 40.0, 0.0],
            ..start
        };
        let mut cams = app.world_mut().query::<&mut FlyCam>();
        *cams.single_mut(app.world_mut()).unwrap() = there;
        app.world_mut().resource_mut::<PathView>().next = CameraMove::Glide;
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        frame(&mut app, middle);
        assert!(app.world().resource::<KeyDrag>().0.is_some(), "on the key");
        let pressed = on_screen(&mut app);
        for by in [0.0, 1.0, 0.0] {
            frame(&mut app, middle + Vec2::X * by);
            let paths = &app.world().resource::<Document>().paths;
            assert_eq!(paths[0], path, "still a click");
        }
        let gone = on_screen(&mut app).translation - pressed.translation;
        assert!(gone.length() > 0.1, "or no view glided: {gone}");
        // Moving the mouse does drag the key, and that ends the impact shot.
        frame(&mut app, middle + Vec2::X * 30.0);
        let now = &app.world().resource::<Document>().paths[0];
        assert_ne!(now.keys()[0].pos, keys[0].pos);
        assert_eq!(now.impact(), None);
    }

    #[test]
    fn a_paste_never_merges_two_copied_keys() {
        // Keys the clipboard could hold only from a file that slipped past
        // the load check: 0.25 and 0.4 would both land on one whole tick.
        let mut doc = Document::default();
        let mut sel = Selection::default();
        new_path(&mut doc, &mut sel);
        let at = |t: f64| {
            CameraKey::from_euler(Tick::new(t), [t, 0.0, 0.0], QEulerAngles::default(), 90.0)
        };
        let keys = [at(0.25), at(0.4), at(10.0)];
        let before = format!("{doc:?}");
        assert_eq!(
            paste(&mut doc, &mut sel, &keys, 100, None, true),
            Paste::Overlap
        );
        assert_eq!(format!("{doc:?}"), before, "nothing changed");
        // Whole ticks paste as before, every key kept.
        let keys = [at(0.0), at(1.0), at(10.0)];
        assert_eq!(
            paste(&mut doc, &mut sel, &keys, 100, None, true),
            Paste::Done {
                count: 3,
                replaced: 0
            }
        );
        assert_eq!(doc.paths[0].keys().len(), 3);
    }

    #[test]
    fn a_group_wider_than_the_demo_is_refused_never_clamped_past_an_end() {
        // The reviewer's case: keys spanning 0..20 in a demo of 0..10.
        let (doc, mut sel) = path_doc(&[0, 20]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        for wanted in [-10, -1, 0, 5, 20] {
            assert_eq!(snap.clamp_shift(wanted, 0, 10), None, "{wanted}");
        }
        // Exactly as wide as the demo: only no move fits.
        assert_eq!(snap.clamp_shift(-7, 0, 20), Some(0));
        assert_eq!(snap.clamp_shift(7, 0, 20), Some(0));
        // A backwards range fits nothing.
        assert_eq!(snap.clamp_shift(0, 10, 0), None);
    }

    #[test]
    fn clamp_shift_keeps_a_dragged_group_inside_the_demo() {
        let (doc, mut sel) = path_doc(&[100, 110, 150]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        assert_eq!(snap.clamp_shift(-500, 0, 1000), Some(-100));
        assert_eq!(snap.clamp_shift(900, 0, 1000), Some(850));
        assert_eq!(snap.clamp_shift(7, 0, 1000), Some(7));
    }

    #[test]
    fn stretching_scales_around_the_first_key_and_rounds() {
        let (mut doc, mut sel) = path_doc(&[100, 110, 125, 200]);
        sel.select_only(0, 0);
        sel.select_range(&doc, 0, 2);
        // 100..125 (25 ticks) to 50 ticks: 110 -> 120, 125 -> 150.
        assert!(set_length(&mut doc, &mut sel, 50, None));
        assert_eq!(ticks_of(&doc), vec![100, 120, 150, 200]);
        assert_eq!(selected(&doc, &sel), vec![100, 120, 150]);
        // Rounding to the nearest tick: 100..150 to 30 ticks puts 120 on 112.
        assert!(set_length(&mut doc, &mut sel, 30, None));
        assert_eq!(ticks_of(&doc), vec![100, 112, 130, 200]);
        // Squeezing two keys onto one tick is refused and changes nothing.
        let (mut doc2, mut sel2) = path_doc(&[0, 1, 2, 100]);
        sel2.select_only(0, 0);
        sel2.select_range(&doc2, 0, 2);
        assert!(!set_length(&mut doc2, &mut sel2, 1, None));
        assert_eq!(ticks_of(&doc2), vec![0, 1, 2, 100]);
        assert_eq!(selected(&doc2, &sel2), vec![0, 1, 2]);
        // A stretch onto an unselected key is refused too.
        assert!(!set_length(&mut doc, &mut sel, 100, None));
        assert_eq!(ticks_of(&doc), vec![100, 112, 130, 200]);
        // Not positive, or past the demo's last tick.
        assert!(!set_length(&mut doc, &mut sel, 0, None));
        let range = Some((Tick::from_int(0), Tick::from_int(150)));
        assert!(!set_length(&mut doc, &mut sel, 60, range));
    }

    /// A stretch is refused when any key it moves would land outside the
    /// demo, at either end; a key already outside may stay, never go further.
    #[test]
    fn a_stretch_never_moves_a_key_out_of_the_demo_at_either_end() {
        let range = Some((Tick::from_int(100), Tick::from_int(200)));
        // 90..150 to 30 ticks would put 105 on 98, before the demo's start.
        let (mut doc, mut sel) = path_doc(&[90, 105, 150]);
        assert!(!set_length(&mut doc, &mut sel, 30, range));
        assert_eq!(ticks_of(&doc), vec![90, 105, 150]);
        // A key already before the start stays there; the rest stretch.
        let (mut doc, mut sel) = path_doc(&[90, 120]);
        assert!(set_length(&mut doc, &mut sel, 60, range));
        assert_eq!(ticks_of(&doc), vec![90, 150]);
        // The timeline's bracket uses the same check, for either handle.
        let (doc, mut sel) = path_doc(&[105, 120, 150]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        let from = (105.0, 150.0);
        assert!(snap.stretch_fits(from, (100.0, 150.0), 100, 200));
        assert!(!snap.stretch_fits(from, (95.0, 150.0), 100, 200));
        assert!(snap.stretch_fits(from, (105.0, 200.0), 100, 200));
        assert!(!snap.stretch_fits(from, (105.0, 201.0), 100, 200));
        assert!(!snap.stretch_fits(from, (105.0, f64::NAN), 100, 200));
        assert!(!snap.stretch_fits(from, (105.0, f64::INFINITY), 100, 200));
    }

    /// A stretch never turns the stretched keys round or puts two on one
    /// tick, whatever span the caller asks for: a moving end that reaches or
    /// passes the fixed end is refused. Keys outside the demo (a hand-edited
    /// project) are the way the timeline's handle could ask for that.
    #[test]
    fn a_stretch_never_reverses_or_merges_the_keys() {
        // Keys 210..230 on a demo ending at 200: the right handle's end is
        // pulled back to 200, before the fixed end 210.
        let (doc, mut sel) = path_doc(&[210, 220, 230]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        let from = (210.0, 230.0);
        let end = crate::timeline::stretch_end(500.0, 0.0, 210, true, (0.0, 200.0));
        assert!(end <= 210, "{end}");
        assert!(!snap.stretch_fits(from, (210.0, end as f64), 0, 200));
        // Onto the fixed end itself, or past it, without any demo limit.
        assert!(!snap.stretch_fits(from, (210.0, 210.0), i64::MIN, i64::MAX));
        assert!(!snap.stretch_fits(from, (210.0, 150.0), i64::MIN, i64::MAX));
        assert!(!snap.stretch_fits(from, (240.0, 230.0), i64::MIN, i64::MAX));
        assert!(!snap.stretch_fits(from, (231.0, 230.0), i64::MIN, i64::MAX));
        // The left handle on a demo that starts after the keys.
        let (doc, mut sel) = path_doc(&[10, 20, 30]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        let start = crate::timeline::stretch_end(-50.0, 0.0, 30, false, (40.0, 1000.0));
        assert!(start >= 30, "{start}");
        assert!(!snap.stretch_fits((10.0, 30.0), (start as f64, 30.0), 40, 1000));
        // The write path refuses it too and leaves the keys as they were.
        let (mut doc, mut sel) = path_doc(&[210, 220, 230]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        assert!(!stretch(
            &mut doc,
            &mut sel,
            &snap,
            from,
            (210.0, 200.0),
            None
        ));
        assert!(!stretch(
            &mut doc,
            &mut sel,
            &snap,
            from,
            (210.0, 200.0),
            Some((0, 200))
        ));
        assert_eq!(ticks_of(&doc), vec![210, 220, 230]);
        // A forward stretch still works, in order.
        assert!(stretch(
            &mut doc,
            &mut sel,
            &snap,
            from,
            (210.0, 250.0),
            None
        ));
        assert_eq!(ticks_of(&doc), vec![210, 230, 250]);
        // set_length keeps the same guarantee with or without a demo range.
        let (mut doc, mut sel) = path_doc(&[210, 220, 230]);
        sel.select_all(&doc);
        for range in [None, Some((Tick::from_int(0), Tick::from_int(200)))] {
            for len in [-30, -20, -1, 0] {
                assert!(!set_length(&mut doc, &mut sel, len, range), "{len}");
            }
            assert_eq!(ticks_of(&doc), vec![210, 220, 230]);
        }
    }

    /// One path with keys at exactly these (possibly hostile) ticks.
    fn hostile_doc(ticks: &[f64]) -> (Document, Selection) {
        let mut doc = Document::default();
        let mut p = CameraPath::new("p");
        for (i, &t) in ticks.iter().enumerate() {
            let mut k = key(0, i as f64);
            k.tick = Tick::new(t);
            p.insert(k);
        }
        doc.paths.push(p);
        (doc, Selection::path_key(0, None))
    }

    /// A project file can hold any f64 as a tick, and the edit boxes take any
    /// i64. None of these may panic (debug) or wrap (release), and a refusal
    /// changes nothing.
    #[test]
    fn tick_arithmetic_holds_at_the_edges() {
        let lo = f64::from(i32::MIN);
        let hi = f64::from(i32::MAX);
        let edge_sets: [&[f64]; 4] = [
            &[lo, 0.0, hi],
            &[-f64::MAX, 0.0, f64::MAX],
            &[f64::MAX, f64::INFINITY],
            &[f64::NAN, 5.0],
        ];
        let range = Some((Tick::from_int(0), Tick::from_int(i32::MAX)));
        for ticks in edge_sets {
            for (r, name) in [(None, "no range"), (range, "range")] {
                let (mut doc, mut sel) = hostile_doc(ticks);
                sel.select_all(&doc);
                for n in [i64::MIN, i64::MIN + 1, -1, 1, i64::MAX - 1, i64::MAX] {
                    // Each is allowed to be refused; none to panic, and a
                    // refusal leaves the document as it was.
                    // (Compared as text: a NaN tick is never equal to itself.)
                    let before = format!("{doc:?}");
                    if !nudge(&mut doc, &mut sel, n, r) {
                        assert_eq!(format!("{doc:?}"), before, "{ticks:?} nudge {n} {name}");
                    }
                    let before = format!("{doc:?}");
                    if !set_length(&mut doc, &mut sel, n, r) {
                        assert_eq!(format!("{doc:?}"), before, "{ticks:?} length {n} {name}");
                    }
                }
                for at in [i32::MIN, -1, 0, i32::MAX] {
                    let before = format!("{doc:?}");
                    if !move_path_to(&mut doc, &mut sel, 0, Tick::from_int(at), r) {
                        assert_eq!(format!("{doc:?}"), before, "{ticks:?} move {at} {name}");
                    }
                }
                let (doc, mut sel) = hostile_doc(ticks);
                sel.select_all(&doc);
                let snap = KeySnapshot::take(&doc, &sel).unwrap();
                let _ = snap.clamp_shift(i64::MIN, i64::MIN, i64::MAX);
                let _ = snap.clamp_shift(i64::MAX, i64::MIN, i64::MAX);
                assert_eq!(snap.clamp_shift(0, i64::MAX, i64::MIN), None);
            }
        }
        // Nothing in range may become a NaN, an infinity or an out-of-range
        // tick: a stretch to f64::MAX is a refusal, never a key at tick 0.
        let (mut doc, mut sel) = path_doc(&[0, 10, 20]);
        sel.select_all(&doc);
        let snap = KeySnapshot::take(&doc, &sel).unwrap();
        for bad in [f64::MAX, -f64::MAX, f64::INFINITY, f64::NAN, hi + 1.0] {
            assert!(!retime(&mut doc, &mut sel, &snap, |_| bad), "{bad}");
            assert_eq!(ticks_of(&doc), vec![0, 10, 20]);
        }
        assert!(retime(&mut doc, &mut sel, &snap, |t| t + hi - 20.0));
        assert_eq!(ticks_of(&doc), vec![i32::MAX - 20, i32::MAX - 10, i32::MAX]);
        // The stretch's own arithmetic can overflow f64 to NaN: refused.
        assert!(!set_length(&mut doc, &mut sel, i64::MAX, None));
        assert!(stretched(1.0, (0.0, 1.0), (0.0, f64::MAX)).is_finite());
        assert!(!stretched(f64::MAX, (0.0, 1.0), (0.0, f64::MAX)).is_finite());
        // The nudge size, from a rate nobody should have: at least 1 tick.
        for hz in [f64::MAX, 1e-300, 1.0, 64.0] {
            let rate = TickRate::new(hz).unwrap();
            let s = nudge_ticks(Action::NudgeSecondForward, rate);
            assert!((1..=TICK_LIMIT).contains(&s), "{hz}: {s}");
            assert_eq!(nudge_ticks(Action::NudgeSecondBack, rate), -s);
        }
        // Paste: a shift past i32 either way, with and without a demo range.
        let (clip, _, _) = copied(&[100, 110, 140]);
        for at in [
            i64::MIN,
            i64::MIN + 1,
            i64::from(i32::MIN) - 1,
            i64::MAX,
            i64::from(i32::MAX) - 10,
        ] {
            for r in [None, range] {
                let (mut doc, mut sel) = path_doc(&[]);
                let got = paste(&mut doc, &mut sel, &clip.keys, at, r, true);
                assert_eq!(got, Paste::OutOfDemo, "at {at}");
                assert!(doc.paths[0].keys().is_empty());
            }
        }
        // A paste that fits exactly at the limit lands where it says.
        let (mut doc, mut sel) = path_doc(&[]);
        let at = i64::from(i32::MAX) - 40;
        assert_eq!(
            paste(&mut doc, &mut sel, &clip.keys, at, None, false),
            Paste::Done {
                count: 3,
                replaced: 0
            }
        );
        assert_eq!(ticks_of(&doc), vec![i32::MAX - 40, i32::MAX - 30, i32::MAX]);
    }

    #[test]
    fn length_with_less_than_two_keys_selected_stretches_the_whole_path() {
        let (mut doc, mut sel) = path_doc(&[0, 10, 40]);
        sel.select_only(0, 1);
        assert!(set_length(&mut doc, &mut sel, 80, None));
        assert_eq!(ticks_of(&doc), vec![0, 20, 80]);
        // The selection is what it was, on the key that moved.
        assert_eq!(selected(&doc, &sel), vec![20]);
        // A single key has no length to set.
        let (mut one, mut sel1) = path_doc(&[5]);
        assert!(!set_length(&mut one, &mut sel1, 10, None));
    }

    #[test]
    fn move_path_to_puts_the_first_key_on_the_tick() {
        let (mut doc, mut sel) = path_doc(&[100, 110, 140]);
        sel.select_only(0, 2);
        assert!(move_path_to(
            &mut doc,
            &mut sel,
            0,
            Tick::from_int(500),
            None
        ));
        assert_eq!(ticks_of(&doc), vec![500, 510, 540]);
        assert_eq!(selected(&doc, &sel), vec![540], "the selection is kept");
        let range = Some((Tick::from_int(0), Tick::from_int(520)));
        assert!(!move_path_to(
            &mut doc,
            &mut sel,
            0,
            Tick::from_int(10),
            Some((Tick::from_int(0), Tick::from_int(30)))
        ));
        assert!(!move_path_to(
            &mut doc,
            &mut sel,
            0,
            Tick::from_int(500),
            range
        ));
        assert!(move_path_to(
            &mut doc,
            &mut sel,
            0,
            Tick::from_int(0),
            range
        ));
        assert_eq!(ticks_of(&doc), vec![0, 10, 40]);
        // An empty path has nothing to move.
        let (mut empty, mut es) = path_doc(&[]);
        assert!(!move_path_to(
            &mut empty,
            &mut es,
            0,
            Tick::from_int(5),
            None
        ));
    }

    /// Keys 0..n of `path_doc(ticks)` selected and copied on "de_dust2".
    fn copied(ticks: &[i32]) -> (Clipboard, Document, Selection) {
        let (doc, mut sel) = path_doc(ticks);
        sel.select_all(&doc);
        let mut clip = Clipboard::default();
        clip.set(copy_selected(&doc, &sel), Some("de_dust2".into()));
        (clip, doc, sel)
    }

    #[test]
    fn group_move_starts_from_the_start_positions_and_touches_only_the_group() {
        let (mut doc, _) = path_doc(&[10, 20, 30, 40]);
        let start: Vec<[f64; 3]> = doc.paths[0].keys().iter().map(|k| k.pos).collect();
        let group = [(20, start[1]), (40, start[3]), (99, [5.0; 3])];
        move_keys_by(&mut doc.paths[0], &group, [10.0, -2.0, 4.0]);
        // A second frame of the same drag with a bigger step doesn't add up.
        move_keys_by(&mut doc.paths[0], &group, [30.0, -6.0, 12.0]);
        let keys = doc.paths[0].keys();
        assert_eq!(keys[0].pos, start[0], "unselected keys stay put");
        assert_eq!(keys[2].pos, start[2]);
        assert_eq!(keys[1].pos, [start[1][0] + 30.0, -6.0, 12.0]);
        assert_eq!(keys[3].pos, [start[3][0] + 30.0, -6.0, 12.0]);
        assert_eq!(ticks_of(&doc), vec![10, 20, 30, 40], "ticks don't change");
        assert_eq!(keys.len(), 4, "a tick no longer there is skipped");
        let before = key(20, 1.0);
        assert_eq!((keys[1].rot, keys[1].fov), (before.rot, before.fov));
    }

    #[test]
    fn pasting_with_a_shot_selected_selects_the_keys_not_the_shot() {
        let (clip, _, _) = copied(&[0, 20]);
        let (mut doc, mut sel) = path_doc(&[]);
        sel.shot = Some(0);
        paste(&mut doc, &mut sel, &clip.keys, 64, None, false);
        assert_eq!(sel.shot, None);
        assert_eq!(selected(&doc, &sel), vec![64, 84]);
    }

    #[test]
    fn copy_takes_the_selected_keys_in_order_and_nothing_with_a_shot() {
        let (mut doc, mut sel) = path_doc(&[10, 20, 30, 40]);
        sel.select_only(0, 3);
        sel.toggle(&doc, 0, 1);
        let ticks: Vec<i32> = copy_selected(&doc, &sel)
            .iter()
            .map(|k| k.tick.round())
            .collect();
        assert_eq!(ticks, vec![20, 40]);
        sel.shot = Some(0);
        assert!(copy_selected(&doc, &sel).is_empty());
        doc.paths.clear();
        sel.shot = None;
        assert!(copy_selected(&doc, &sel).is_empty());
    }

    #[test]
    fn paste_puts_the_first_key_at_the_playhead_and_keeps_the_spacing() {
        let (clip, _, _) = copied(&[100, 110, 140]);
        let (mut doc, mut sel) = path_doc(&[1000]);
        let r = paste(&mut doc, &mut sel, &clip.keys, 500, None, false);
        assert_eq!(
            r,
            Paste::Done {
                count: 3,
                replaced: 0
            }
        );
        assert_eq!(ticks_of(&doc), vec![500, 510, 540, 1000]);
        assert_eq!(selected(&doc, &sel), vec![500, 510, 540]);
        assert_eq!(
            sel.key.map(|i| doc.paths[0].keys()[i].tick.round()),
            Some(500)
        );
    }

    #[test]
    fn paste_onto_taken_ticks_is_refused_until_replace() {
        let (clip, _, _) = copied(&[100, 110, 140]);
        let (mut doc, mut sel) = path_doc(&[510, 700]);
        let before = doc.clone();
        assert_eq!(
            paste(&mut doc, &mut sel, &clip.keys, 500, None, false),
            Paste::Taken(1)
        );
        assert_eq!(doc, before, "a refusal changes nothing");
        let x_before = doc.paths[0].keys()[0].pos[0];
        assert_eq!(
            paste(&mut doc, &mut sel, &clip.keys, 500, None, true),
            Paste::Done {
                count: 3,
                replaced: 1
            }
        );
        assert_eq!(ticks_of(&doc), vec![500, 510, 540, 700]);
        let at_510 = doc.paths[0].keys()[1].pos[0];
        assert_ne!(at_510, x_before, "the pasted key replaced the old one");
    }

    #[test]
    fn paste_outside_the_demo_is_refused_and_an_empty_clipboard_says_so() {
        let (clip, _, _) = copied(&[100, 110, 140]);
        let (mut doc, mut sel) = path_doc(&[]);
        let range = Some((Tick::from_int(0), Tick::from_int(530)));
        assert_eq!(
            paste(&mut doc, &mut sel, &clip.keys, 500, range, false),
            Paste::OutOfDemo
        );
        assert_eq!(
            paste(&mut doc, &mut sel, &clip.keys, 480, range, false),
            Paste::Done {
                count: 3,
                replaced: 0
            }
        );
        let before = doc.clone();
        assert_eq!(paste(&mut doc, &mut sel, &[], 5, None, false), Paste::Empty);
        assert_eq!(doc, before);
    }

    #[test]
    fn paste_without_a_path_makes_one() {
        let (clip, _, _) = copied(&[0, 20]);
        let mut doc = Document::default();
        let mut sel = Selection::default();
        let r = paste(&mut doc, &mut sel, &clip.keys, 64, None, false);
        assert_eq!(
            r,
            Paste::Done {
                count: 2,
                replaced: 0
            }
        );
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(ticks_of(&doc), vec![64, 84]);
        assert_eq!(selected(&doc, &sel), vec![64, 84]);
    }

    #[test]
    fn other_map_needs_two_known_different_maps() {
        assert!(other_map(Some("de_dust2"), Some("de_inferno")));
        assert!(!other_map(Some("de_dust2"), Some("DE_DUST2")));
        assert!(!other_map(None, Some("de_inferno")));
        assert!(!other_map(Some("de_dust2"), None));
    }

    #[test]
    fn paste_clipboard_reports_waits_and_warns() {
        let (mut clip, _, _) = copied(&[100, 110]);
        let (mut doc, mut sel) = path_doc(&[210]);
        let mut state = ProjectState::default();
        // Taken: nothing changes, the prompt's question is left behind.
        paste_clipboard(
            &mut doc, &mut sel, &mut clip, &mut state, 200, None, false, false, None, "Ctrl+Z",
        );
        assert_eq!(
            clip.pending,
            Some(PendingPaste {
                tick: 200,
                taken: 1,
                path: 0,
                fingerprint: vec![210],
            })
        );
        assert_eq!(ticks_of(&doc), vec![210]);
        assert_eq!(state.message, None);
        // Replace by the prompt, on another map: both facts in the toast.
        paste_clipboard(
            &mut doc,
            &mut sel,
            &mut clip,
            &mut state,
            200,
            None,
            true,
            false,
            Some("de_inferno"),
            "Ctrl+Z",
        );
        assert_eq!(clip.pending, None);
        assert_eq!(ticks_of(&doc), vec![200, 210]);
        let Some(Notice::Info(text)) = &state.message else {
            panic!("expected a toast, got {:?}", state.message);
        };
        assert!(text.contains("replacing 1 key"), "{text}");
        assert!(!text.contains("puts them back"), "{text}");
        assert!(
            text.contains("de_dust2") && text.contains("de_inferno"),
            "{text}"
        );
        // An automatic replace says how to take it back.
        paste_clipboard(
            &mut doc, &mut sel, &mut clip, &mut state, 200, None, true, true, None, "Ctrl+Z",
        );
        let Some(Notice::Info(text)) = &state.message else {
            panic!("expected a toast");
        };
        assert!(text.contains("Ctrl+Z puts them back"), "{text}");
    }

    #[test]
    fn a_pending_paste_is_stale_once_its_path_or_keys_change() {
        let (clip_keys, _, _) = copied(&[100]);
        let mut clip = clip_keys;
        let (mut doc, mut sel) = path_doc(&[200, 210]);
        let mut state = ProjectState::default();
        paste_clipboard(
            &mut doc, &mut sel, &mut clip, &mut state, 210, None, false, false, None, "Ctrl+Z",
        );
        let pending = clip.pending.clone().expect("a prompt");
        assert!(pending_valid(&pending, &doc, &sel));
        // A key deleted behind the prompt: its question is about nothing.
        let mut changed = doc.clone();
        changed.paths[0].remove(0);
        assert!(!pending_valid(&pending, &changed, &sel));
        // A different document with no such path (New, Open, a dropped project).
        let empty = Document::default();
        assert!(!pending_valid(&pending, &empty, &Selection::default()));
        // The target moved to another path.
        let mut other = doc.clone();
        other.paths.push(other.paths[0].clone());
        let mut moved = sel.clone();
        moved.path = 1;
        assert!(!pending_valid(&pending, &other, &moved));
    }

    #[test]
    fn duplicating_a_path_copies_everything_and_names_it() {
        let (mut doc, mut sel) = path_doc(&[10, 20, 30]);
        set_smoothing(&mut doc.paths[0], Smoothing::Linear);
        doc.paths[0].hold = true;
        doc.paths[0].left_out = true;
        doc.paths[0].visuals = Some(sightline_core::visuals::Visuals {
            preset: Some("Frag clip".into()),
            ..Default::default()
        });
        doc.paths.push(CameraPath::new("other"));
        assert_eq!(duplicate_path(&mut doc, &mut sel, 0), Some(1));
        assert_eq!(doc.paths.len(), 3);
        assert_eq!(sel.path, 1, "the copy is the active path");
        let (a, b) = (&doc.paths[0], &doc.paths[1]);
        assert_eq!(b.name, "p copy");
        assert_eq!(a.keys(), b.keys());
        assert_eq!(smoothing(b), Smoothing::Linear);
        assert!(b.hold);
        assert_eq!(a.visuals, b.visuals);
        assert!(!b.left_out, "the copy is queued for rendering");
        assert_eq!(
            doc.paths[2].name, "other",
            "the copy sits next to its source"
        );
        // A second copy of the same path doesn't reuse the name.
        duplicate_path(&mut doc, &mut sel, 0);
        assert_eq!(doc.paths[1].name, "p copy 2");
        assert_eq!(duplicate_path(&mut doc, &mut sel, 9), None);
    }

    #[test]
    fn ray_meets_plane_only_in_front() {
        let hit = ray_plane(Vec3::ZERO, Vec3::NEG_Z, Vec3::new(0.0, 0.0, -10.0), Vec3::Z);
        assert_eq!(hit, Some(Vec3::new(0.0, 0.0, -10.0)));
        assert_eq!(
            ray_plane(Vec3::ZERO, Vec3::Z, Vec3::new(0.0, 0.0, -10.0), Vec3::Z),
            None
        );
        assert_eq!(
            ray_plane(Vec3::ZERO, Vec3::X, Vec3::new(0.0, 0.0, -10.0), Vec3::Z),
            None
        );
    }

    #[test]
    fn preview_status_explains_itself() {
        let rate = TickRate::CS2_DEMO;
        assert_eq!(
            preview_status(None, None, Tick::new(0.0)),
            PathPreview::NoPath
        );
        let mut p = CameraPath::new("a");
        for t in [0, 64] {
            p.insert(key(t, 0.0));
        }
        assert_eq!(
            preview_status(Some(&p), None, Tick::new(0.0)),
            PathPreview::NeedsKeys { have: 2, need: 4 }
        );
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        let e = p.evaluator(rate);
        assert_eq!(
            preview_status(Some(&p), e.as_ref(), Tick::new(32.0)),
            PathPreview::Showing
        );
        assert_eq!(
            preview_status(Some(&p), e.as_ref(), Tick::new(65.0)),
            PathPreview::OutsideRange
        );
    }

    #[test]
    fn recent_entry_names_the_map_by_its_stem() {
        let e = recent_entry(
            Path::new(r"C:\p\shots.sightline"),
            Some(Path::new(r"C:\maps\de_inferno.glb")),
            3,
        );
        assert_eq!(e.map.as_deref(), Some("de_inferno"));
        assert_eq!(e.paths, 3);
        assert_eq!(e.name(), "shots");
    }

    #[test]
    fn free_camera_drops_roll() {
        let k = CameraKey::from_euler(
            Tick::new(0.0),
            [0.0; 3],
            QEulerAngles {
                pitch: 10.0,
                yaw: 20.0,
                roll: 30.0,
            },
            90.0,
        );
        let a = free_camera_angles(&k);
        assert!((a.pitch - 10.0).abs() < 1e-9 && (a.yaw - 20.0).abs() < 1e-9);
        assert_eq!(a.roll, 0.0);
    }

    #[test]
    fn saved_view_round_trips_and_v1_falls_back_to_first_key() {
        let mut doc = Document::default();
        let mut sel = Selection::default();
        add_key(&mut doc, &mut sel, key(100, 0.0));
        add_key(&mut doc, &mut sel, key(200, 1.0));

        // Version 1 file: no view, so the playhead goes to the first key.
        let v1 = view_to_restore(None, &doc);
        assert_eq!(v1.tick, Some(100.0));
        assert!(v1.camera.is_none());

        let cam = FlyCam {
            pos: [1.0, 2.0, 3.0],
            pitch: 10.0,
            yaw: -20.0,
            fov: 70.0,
            speed: 900.0,
        };
        let view = PathView {
            wanted: true,
            ..default()
        };
        let saved = view_state(
            Tick::new(150.0),
            &cam,
            &view,
            &Selection::path_key(0, Some(1)),
        );

        let mut playback = Playback::default();
        let mut cam2 = FlyCam::default();
        let mut view2 = PathView::default();
        let mut sel2 = Selection::default();
        apply_selection(&saved, &doc, &mut sel2, &mut view2);
        apply_pose(
            &saved,
            Some((Tick::new(0.0), Tick::new(1000.0))),
            &mut playback,
            &mut cam2,
        );
        assert_eq!(playback.tick, Tick::new(150.0));
        assert_eq!(cam2.pos, cam.pos);
        assert_eq!(
            (cam2.pitch, cam2.yaw, cam2.fov, cam2.speed),
            (10.0, -20.0, 70.0, 900.0)
        );
        assert!(view2.wanted);
        assert_eq!(sel2, Selection::path_key(0, Some(1)));

        // Clamped to the demo and to the document.
        let far = ViewState {
            tick: Some(5000.0),
            path: 7,
            key: Some(9),
            ..ViewState::default()
        };
        apply_selection(&far, &doc, &mut sel2, &mut view2);
        apply_pose(
            &far,
            Some((Tick::new(0.0), Tick::new(1000.0))),
            &mut playback,
            &mut cam2,
        );
        assert_eq!(playback.tick, Tick::new(1000.0));
        assert_eq!(sel2, Selection::path_key(0, None));
    }

    mod shots {
        use super::*;
        use sightline_core::pov::STEAMID64_BASE;
        use sightline_demo::{DemoInfo, KillEvent, NO_AGENT, Player, PlayerSample, Team};

        const ALICE: u64 = STEAMID64_BASE + 1;
        const BOB: u64 = STEAMID64_BASE + 2;

        fn sample(player: u16, team: Team, alive: bool) -> PlayerSample {
            PlayerSample {
                player,
                team,
                alive,
                pos: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                body_yaw: 0.0,
                agent: NO_AGENT,
                weapon: sightline_demo::weapon::NO_WEAPON,
                crouched: false,
                airborne: false,
                eye_height: sightline_demo::STANDING_EYE,
            }
        }

        /// 64 ticks/s, ticks 0..=2000. Player 0 (T, human) is always alive.
        /// Player 1 (CT, human) is killed by player 0 at tick 1000 and back
        /// from 1200. Player 2 (T) is a bot that kills player 1 at 1900.
        fn demo() -> Timeline {
            let players = vec![
                Player {
                    name: "a".into(),
                    steamid: Some(ALICE),
                    crosshair: None,
                },
                Player {
                    name: "b".into(),
                    steamid: Some(BOB),
                    crosshair: None,
                },
                Player {
                    name: "bot".into(),
                    steamid: None,
                    crosshair: None,
                },
            ];
            let mut rows = Vec::new();
            for t in (0..=2000).step_by(10) {
                rows.push((t, sample(0, Team::T, true)));
                rows.push((t, sample(1, Team::Ct, !(1010..1200).contains(&t))));
                rows.push((t, sample(2, Team::T, true)));
            }
            let kill = |tick, attacker, victim| KillEvent {
                tick,
                attacker: Some(attacker),
                victim: Some(victim),
                attacker_team: Team::T,
                victim_team: Team::Ct,
                weapon: "ak47".into(),
                headshot: false,
            };
            Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![])
                .with_kills(vec![kill(1000, 0, 1), kill(1900, 2, 1)])
        }

        #[test]
        fn a_shot_from_here_stops_before_the_death() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_from_here(&mut doc, &mut sel, &tl, BOB, Tick::new(900.4)).unwrap();
            let s = &doc.shots[i];
            assert_eq!((s.start.0, s.end.0), (900.0, 999.0), "cut at death - 1");
            assert_eq!((s.player, s.name.as_str()), (BOB, "POV 1"));
            assert_eq!(sel.shot, Some(i));
            assert_eq!(sel.key, None);
            // Long life: the full five seconds (320 ticks at 64/s).
            let j = shot_from_here(&mut doc, &mut sel, &tl, ALICE, Tick::new(100.0)).unwrap();
            assert_eq!((doc.shots[j].start.0, doc.shots[j].end.0), (100.0, 420.0));
            assert_eq!(doc.shots[j].name, "POV 2");
            // Dead, or a bot: no shot.
            assert!(shot_from_here(&mut doc, &mut sel, &tl, BOB, Tick::new(1100.0)).is_err());
            assert!(shot_from_here(&mut doc, &mut sel, &tl, 12345, Tick::new(100.0)).is_err());
            assert_eq!(doc.shots.len(), 2);
        }

        #[test]
        fn follow_shots_are_named_apart_and_sit_over_the_shoulder() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            shot_from_here(&mut doc, &mut sel, &tl, ALICE, Tick::new(100.0)).unwrap();
            let i = follow_from_here(&mut doc, &mut sel, &tl, BOB, Tick::new(900.0)).unwrap();
            let s = &doc.shots[i];
            assert_eq!(s.name, "Follow 1");
            assert_eq!(s.follow, Some(FollowCamera::default()));
            assert_eq!((s.start.0, s.end.0), (900.0, 999.0), "cut at death - 1");
            let k = follow_of_kill(&mut doc, &mut sel, &tl, 0).unwrap();
            assert_eq!(
                (doc.shots[k].name.as_str(), doc.shots[k].player),
                ("Follow 2", ALICE)
            );
            assert!(follow_of_kill(&mut doc, &mut sel, &tl, 1).is_err(), "bot");
            assert!(!doc.shots[0].is_follow());
        }

        /// One player, alive until tick 600 (killed then), looking along
        /// +X; round 1 ends at 900 and the next freeze time starts at 950.
        fn dying_timeline() -> Timeline {
            let players = vec![Player {
                name: "a".into(),
                steamid: Some(ALICE),
                crosshair: None,
            }];
            let rows = (0..=1200)
                .map(|t| (t, sample(0, Team::T, t < 600)))
                .collect();
            let rounds = vec![sightline_demo::RoundSpan {
                num: 1,
                start_tick: Some(0),
                freeze_end_tick: Some(0),
                end_tick: 900,
                official_end_tick: Some(950),
                winner: Team::Ct,
            }];
            Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], rounds).with_kills(
                vec![sightline_demo::KillEvent {
                    tick: 600,
                    attacker: None,
                    victim: Some(0),
                    attacker_team: Team::Ct,
                    victim_team: Team::T,
                    weapon: "ak47".into(),
                    headshot: true,
                }],
            )
        }

        #[test]
        fn assigning_a_camera_off_the_body_cuts_the_take_to_the_death() {
            let tl = dying_timeline();
            let mut shot = PovShot::new("f", ALICE, Tick::new(100.0), Tick::new(900.0));
            shot.follow = Some(FollowCamera {
                body: Some(sightline_core::BodyMount::Back),
                ..FollowCamera::default()
            });
            let mut doc = Document::default();
            doc.shots.push(shot.clone());
            let mut sel = Selection::default();
            sel.select_shot(0);
            // Player POV: no body, so the take stops 1 tick before the death.
            let trial = CameraTrial::new(0, &shot, None);
            assert!(trial.changes_camera());
            assert!(trial.assign(&sel, &mut doc, Some(&tl)));
            assert_eq!(doc.shots[0].follow, None);
            assert_eq!(
                (doc.shots[0].start, doc.shots[0].end),
                (Tick::new(100.0), Tick::new(599.0))
            );
            // A take that already ends before the death isn't touched.
            let short = doc.shots[0].clone();
            let trial = CameraTrial::new(0, &short, Some(FollowCamera::default()));
            assert!(trial.assign(&sel, &mut doc, Some(&tl)));
            assert_eq!(doc.shots[0].end, Tick::new(599.0));
        }

        #[test]
        fn a_follow_shot_on_the_body_runs_past_the_death_within_the_round() {
            let tl = dying_timeline();
            let mut shot = PovShot::new("f", ALICE, Tick::new(100.0), Tick::new(500.0));
            shot.follow = Some(FollowCamera::default());
            assert_eq!(shot_life(&tl, &shot).unwrap().end, 599);
            shot.follow = Some(FollowCamera {
                body: Some(sightline_core::BodyMount::Head),
                ..FollowCamera::default()
            });
            // 10 s at 64 ticks would be 1240; the next round's freeze time cuts it.
            assert_eq!(body_end(&tl, 600), 949);
            // A death after the winner was decided (900) but before the next
            // freeze time is still in that round.
            assert_eq!(body_end(&tl, 920), 949);
            // The last round has no official end: the demo's last tick caps it.
            let mut last = tl.clone();
            last.rounds[0].official_end_tick = None;
            assert_eq!(body_end(&last, 600), 1200);
            let life = shot_life(&tl, &shot).unwrap();
            assert_eq!((life.start, life.end, life.death), (0, 949, Some(600)));
            // So a trim can take the shot's end past the death.
            let mut doc = Document::default();
            doc.shots.push(shot.clone());
            let mut longer = shot.clone();
            longer.end = Tick::new(940.0);
            let bounds = shot_bounds(&tl, &shot).unwrap();
            assert_eq!(
                bounds,
                ShotBounds {
                    lo: 0,
                    hi: 949,
                    last_start: 599
                }
            );
            assert!(edit_shot(&mut doc, 0, longer, Some(bounds), ShotDrag::Trim));
            assert_eq!(doc.shots[0].end, Tick::new(940.0));
            // But its start can't be trimmed past the death: it stops on the
            // last alive tick, so the player is alive when the shot starts.
            let mut late = doc.shots[0].clone();
            late.start = Tick::new(700.0);
            assert!(edit_shot(&mut doc, 0, late, Some(bounds), ShotDrag::Trim));
            assert_eq!(
                (doc.shots[0].start, doc.shots[0].end),
                (Tick::new(599.0), Tick::new(940.0))
            );
            assert!(shot_bounds(&tl, &doc.shots[0]).is_some());
            // A move past the death stops with the start on the last alive
            // tick, keeping the length.
            let mut moved = doc.shots[0].clone();
            moved.start = Tick::new(800.0);
            moved.end = Tick::new(1141.0);
            assert!(!edit_shot(&mut doc, 0, moved, Some(bounds), ShotDrag::Move));
            let mut moved = doc.shots[0].clone();
            moved.start = Tick::new(500.0);
            moved.end = Tick::new(600.0);
            assert!(edit_shot(&mut doc, 0, moved, Some(bounds), ShotDrag::Move));
            let mut moved = doc.shots[0].clone();
            moved.start = Tick::new(800.0);
            moved.end = Tick::new(900.0);
            assert!(edit_shot(&mut doc, 0, moved, Some(bounds), ShotDrag::Move));
            assert_eq!(
                (doc.shots[0].start, doc.shots[0].end),
                (Tick::new(599.0), Tick::new(699.0))
            );
        }

        #[test]
        fn after_the_death_the_camera_rides_the_captured_body() {
            use sightline_demo::ragdoll::{BodyFrame, BodyTrack, HEAD, Points};
            let tl = dying_timeline();
            let eye = f64::from(sightline_demo::STANDING_EYE);
            let mut shot = PovShot::new("f", ALICE, Tick::new(100.0), Tick::new(900.0));
            shot.follow = Some(FollowCamera {
                body: Some(sightline_core::BodyMount::Head),
                ..FollowCamera::default()
            });
            let behind = |p: [f64; 3]| [p[0] - 45.0, p[1] - 22.0, p[2] + 4.0];
            // Alive: the usual follow camera; body_pose has nothing to say.
            assert_eq!(body_pose(&tl, None, &shot, 0, Tick::new(599.0)), None);
            let alive = shot_pose(&tl, &shot, 0, Tick::new(599.0)).unwrap();
            assert_eq!(alive.pos, behind([0.0, 0.0, eye]));
            // Dead, not captured: held where the eye was, aim kept.
            let held = shot_pose(&tl, &shot, 0, Tick::new(700.0)).unwrap();
            assert_eq!(held.pos, alive.pos);
            assert_eq!(held.rot, alive.rot);
            // Captured: the head falls 4 u below the eye to (10, 0, 10).
            let at = |p: [f32; 3]| -> Points {
                let mut ps: Points = [None; 8];
                ps[HEAD] = Some(p);
                ps
            };
            let e = eye as f32;
            let track = BodyTrack {
                player: 0,
                death_tick: 600,
                eye: [0.0, 0.0, e],
                alive: at([0.0, 0.0, e - 4.0]),
                frames: vec![
                    BodyFrame {
                        tick: 600.0,
                        points: at([0.0, 0.0, e - 4.0]),
                    },
                    BodyFrame {
                        tick: 700.0,
                        points: at([10.0, 0.0, 10.0]),
                    },
                ],
            };
            let mut bodies = Bodies::default();
            bodies.insert(track);
            let b = Some(&bodies);
            let mut aims = crate::follow_aim::FollowAims::default();
            // At the death the mount is the eye, so the camera doesn't jump.
            let p = shot_pose_with(&mut aims, &tl, b, &shot, 0, Tick::new(600.0)).unwrap();
            assert_eq!(p.pos, alive.pos);
            let p = shot_pose_with(&mut aims, &tl, b, &shot, 0, Tick::new(700.0)).unwrap();
            assert_eq!(p.pos, behind([10.0, 0.0, 14.0]));
            assert_eq!(p.rot, alive.rot);
            // Past the capture the camera stays where the body was last seen.
            let p = shot_pose_with(&mut aims, &tl, b, &shot, 0, Tick::new(800.0)).unwrap();
            assert_eq!(p.pos, behind([10.0, 0.0, 14.0]));
            // Past the body's end, and for a shot that doesn't stay, nothing.
            assert_eq!(
                shot_pose_with(&mut aims, &tl, b, &shot, 0, Tick::new(1000.0)),
                None
            );
            shot.follow = Some(FollowCamera::default());
            assert_eq!(
                shot_pose_with(&mut aims, &tl, b, &shot, 0, Tick::new(700.0)),
                None
            );
        }

        #[test]
        fn a_follow_camera_sits_behind_the_eye_and_smooths_the_turn() {
            // One player, alive throughout, recorded every tick, looking
            // along +X until tick 500, then along +Y.
            let players = vec![Player {
                name: "a".into(),
                steamid: Some(ALICE),
                crosshair: None,
            }];
            let rows = (0..=1000)
                .map(|t| {
                    let mut s = sample(0, Team::T, true);
                    s.yaw = if t < 500 { 0.0 } else { 90.0 };
                    (t, s)
                })
                .collect();
            let tl = Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![]);
            let eye = f64::from(sightline_demo::STANDING_EYE);
            let mut shot = PovShot::new("f", ALICE, Tick::new(0.0), Tick::new(1000.0));
            shot.follow = Some(FollowCamera::default());
            let cam = shot.follow.unwrap();

            // Settled: 45 back, 22 right, 4 up, looking along the aim.
            let p = shot_pose(&tl, &shot, 0, Tick::new(400.0)).unwrap();
            assert_eq!(p.pos, [-45.0, -22.0, eye + 4.0]);
            assert_eq!(p.fov, PLAYER_FOV);
            // Just after the turn the camera still looks nearly along +X...
            let yaw = |p: CamPose| p.rot.to_euler().yaw;
            let early = shot_pose(&tl, &shot, 0, Tick::new(502.0)).unwrap();
            assert!(yaw(early) > 10.0 && yaw(early) < 70.0, "{}", yaw(early));
            // ...and has caught up a warm-up later.
            let late = shot_pose(&tl, &shot, 0, Tick::new(600.0)).unwrap();
            assert!((yaw(late) - 90.0).abs() < 0.1, "{}", yaw(late));
            let want = cam.place([0.0, 0.0, eye], yaw(late));
            assert!(late.pos.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9));
            // A shot starting on the turn takes the aim as it is there.
            shot.start = Tick::new(500.0);
            let first = shot_pose(&tl, &shot, 0, Tick::new(500.0)).unwrap();
            assert!((yaw(first) - 90.0).abs() < 1e-6, "{}", yaw(first));
            // No smoothing: the raw aim.
            shot.start = Tick::new(0.0);
            shot.follow = Some(FollowCamera {
                smoothing: 0.0,
                ..cam
            });
            let raw = shot_pose(&tl, &shot, 0, Tick::new(502.0)).unwrap();
            assert!((yaw(raw) - 90.0).abs() < 1e-6, "{}", yaw(raw));
            // Turned to face back at the player, tilted down, rolled: the
            // preview takes FollowCamera::view's angles.
            shot.follow = Some(FollowCamera {
                turn: 180.0,
                tilt: 10.0,
                roll: 5.0,
                ..cam
            });
            let back = shot_pose(&tl, &shot, 0, Tick::new(400.0)).unwrap();
            let e = back.rot.to_euler();
            assert!(
                (e.yaw.abs() - 180.0).abs() < 1e-6
                    && (e.pitch - 10.0).abs() < 1e-6
                    && (e.roll - 5.0).abs() < 1e-6,
                "{e:?}"
            );
            assert_eq!(back.pos, [-45.0, -22.0, eye + 4.0]);
        }

        #[test]
        fn the_shared_follow_aim_gives_the_from_scratch_pose_while_scrubbing() {
            let players = vec![Player {
                name: "a".into(),
                steamid: Some(ALICE),
                crosshair: None,
            }];
            let rows = (0..=1000)
                .map(|t| {
                    let mut s = sample(0, Team::T, true);
                    s.yaw = (f64::from(t) * 3.7).rem_euclid(360.0) as f32 - 180.0;
                    s.pitch = (f64::from(t) * 0.11).sin() as f32 * 20.0;
                    (t, s)
                })
                .collect();
            let tl = Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![]);
            let mut shot = PovShot::new("f", ALICE, Tick::new(100.0), Tick::new(900.0));
            shot.follow = Some(FollowCamera {
                smoothing: 0.3,
                ..FollowCamera::default()
            });
            let mut aims = crate::follow_aim::FollowAims::default();
            for t in [
                100.0, 101.0, 102.5, 103.0, 150.0, 700.0, 701.0, 300.25, 299.0, 50.0, 900.0, 120.0,
            ] {
                let tick = Tick::new(t);
                assert_eq!(
                    shot_pose_with(&mut aims, &tl, None, &shot, 0, tick),
                    shot_pose(&tl, &shot, 0, tick),
                    "tick {t}"
                );
            }
        }

        #[test]
        fn a_kill_shot_looks_through_the_killer_up_to_the_kill() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_of_kill(&mut doc, &mut sel, &tl, 0).unwrap();
            let s = &doc.shots[i];
            assert_eq!(s.player, ALICE);
            assert_eq!((s.start.0, s.end.0), (680.0, 1000.0));
            let err = shot_of_kill(&mut doc, &mut sel, &tl, 1).unwrap_err();
            assert!(err.contains("Bots"), "{err}");
        }

        #[test]
        fn a_moment_shot_covers_the_moment_and_stays_in_the_life() {
            use sightline_demo::highlights::{Moment, Tag};
            let tl = demo();
            let moment = |player, start, end| Moment {
                player,
                team: Team::T,
                round: 1,
                kills: vec![0],
                tags: vec![Tag::Quick],
                clutch_vs: None,
                start,
                end,
                score: 0,
            };
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_of_moment(&mut doc, &mut sel, &tl, &moment(0, 808, 1096)).unwrap();
            let s = &doc.shots[i];
            assert_eq!((s.player, s.name.as_str()), (ALICE, "POV 1"));
            assert_eq!((s.start.0, s.end.0), (808.0, 1096.0));
            assert_eq!(sel.shot, Some(i));
            let j = follow_of_moment(&mut doc, &mut sel, &tl, &moment(0, 808, 1096)).unwrap();
            assert_eq!(doc.shots[j].name, "Follow 1");
            assert!(doc.shots[j].is_follow());
            // Past the player's death: stops 1 tick before it.
            let k = shot_of_moment(&mut doc, &mut sel, &tl, &moment(1, 900, 1100)).unwrap();
            assert_eq!(doc.shots[k].end.0, 999.0);
            // A bot can't be locked to.
            let err = shot_of_moment(&mut doc, &mut sel, &tl, &moment(2, 100, 200)).unwrap_err();
            assert!(err.contains("Bots"), "{err}");
            assert_eq!(doc.shots.len(), 3);
        }

        #[test]
        fn a_moment_path_starts_with_a_key_at_the_players_eyes() {
            use sightline_demo::highlights::{Moment, Tag};
            let tl = demo();
            let moment = |player, start| Moment {
                player,
                team: Team::T,
                round: 1,
                kills: vec![0],
                tags: vec![Tag::Quick],
                clutch_vs: None,
                start,
                end: start + 100,
                score: 0,
            };
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            path_of_moment(&mut doc, &mut sel, &tl, &moment(2, 300)).unwrap();
            assert_eq!(doc.paths.len(), 1);
            let keys = doc.paths[0].keys();
            assert_eq!(keys.len(), 1);
            assert_eq!(keys[0].tick.0, 300.0);
            let eye = f64::from(sightline_demo::STANDING_EYE);
            assert_eq!(keys[0].pos, [0.0, 0.0, eye]);
            assert_eq!((sel.path, sel.key), (0, Some(0)));
            // A second moment is a second path, not a second key.
            path_of_moment(&mut doc, &mut sel, &tl, &moment(0, 500)).unwrap();
            assert_eq!(doc.paths.len(), 2);
            assert_eq!(doc.paths[1].keys().len(), 1);
            // Dead at the start: nothing is added.
            assert!(path_of_moment(&mut doc, &mut sel, &tl, &moment(1, 1100)).is_err());
            assert_eq!(doc.paths.len(), 2);
        }

        #[test]
        fn camera_trial_changes_the_pose_but_only_assign_is_an_edit() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let tick = Tick::from_int(500);
            let i = shot_from_here(&mut doc, &mut sel, &tl, BOB, tick).unwrap();
            let p = player_index(&tl, BOB).unwrap();
            doc.shots[i].fps = Some(120.0);
            let before = doc.clone();
            let mut history = History::default();
            history.reset(&doc);
            let mut trial = CameraTrial::new(i, &doc.shots[i], Some(FollowCamera::default()));
            *trial.camera().1 = Some(72.0);
            let preview = trial.current(&sel, &doc).unwrap();
            assert_ne!(
                shot_pose(&tl, preview, p, tick).unwrap().pos,
                shot_pose(&tl, &doc.shots[i], p, tick).unwrap().pos
            );
            assert_eq!(doc, before);
            assert!(!history.commit(&doc));
            assert!(trial.assign(&sel, &mut doc, None));
            assert!(doc.shots[i].is_follow());
            assert_eq!(doc.shots[i].fov, Some(72.0));
            assert_eq!(doc.shots[i].fps, Some(120.0));
            assert!(history.commit(&doc));
            assert!(history.undo(&mut doc));
            assert_eq!(doc, before);
            assert!(!history.undo(&mut doc));
        }

        #[test]
        fn alternate_keeps_timing_and_original_queue_in_one_undo_step() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_from_here(&mut doc, &mut sel, &tl, BOB, Tick::from_int(500)).unwrap();
            doc.tidy(None);
            let original = doc.clone();
            let mut history = History::default();
            history.reset(&doc);
            let mut trial = CameraTrial::new(i, &doc.shots[i], Some(FollowCamera::default()));
            *trial.camera().1 = Some(73.0);
            trial.save_angle(&mut sel, &mut doc, &tl).unwrap();
            let angle = sel.active_shot(&doc).unwrap();
            assert!(angle.left_out && angle.is_follow());
            assert_eq!(angle.fov, Some(73.0));
            assert_eq!(
                (angle.start, angle.end),
                (doc.shots[i].start, doc.shots[i].end)
            );
            assert_ne!(angle.id, doc.shots[i].id);
            assert_eq!(doc.shots[i], original.shots[i]);
            assert_eq!(doc.ordered(), [Item::Shot(0), Item::Shot(1)]);
            assert!(trial.save_angle(&mut sel, &mut doc, &tl).is_err());
            assert!(history.commit(&doc));
            assert!(history.undo(&mut doc));
            assert_eq!(doc, original);
        }

        #[test]
        fn stale_trials_cannot_overwrite_other_edits_or_takes() {
            let mut doc = Document::default();
            let mut sel = Selection::default();
            let i =
                follow_from_here(&mut doc, &mut sel, &demo(), BOB, Tick::from_int(500)).unwrap();
            let trial = CameraTrial::new(i, &doc.shots[i], None);
            assert!(!trial.current(&sel, &doc).unwrap().is_follow());
            sel.select_path(0);
            assert!(trial.current(&sel, &doc).is_none());
            sel.select_shot(i);
            doc.shots[i].start = Tick::from_int(501);
            assert!(!trial.assign(&sel, &mut doc, None));
            assert!(doc.shots[i].is_follow());
            assert_eq!(doc.shots[i].start, Tick::from_int(501));
        }

        #[test]
        fn split_preserves_the_camera_and_queue_without_recording_the_cut_twice() {
            let mut shot = PovShot::new("A", BOB, Tick::from_int(10), Tick::from_int(20));
            shot.follow = Some(Default::default());
            shot.fps = Some(90.0);
            shot.fov = Some(65.0);
            shot.left_out = true;
            let mut doc = Document {
                shots: vec![shot.clone()],
                ..Default::default()
            };
            let mut sel = Selection::default();
            sel.select_shot(0);
            let mut history = History::default();
            history.reset(&doc);
            for (tick, (lo, hi)) in [(11., (0, 20)), (20., (0, 20)), (16., (0, 19))] {
                let bounds = ShotBounds::span(lo, hi);
                assert_eq!(
                    split_shot(&mut doc, &mut sel, Tick::new(tick), bounds),
                    None
                );
            }
            // On the body after the death (last alive tick 14): no split at 15.
            let on_body = ShotBounds {
                lo: 0,
                hi: 20,
                last_start: 14,
            };
            assert_eq!(split_tick(&shot, Tick::new(15.0), on_body), None);
            assert_eq!(
                split_tick(&shot, Tick::new(14.0), on_body),
                Some(Tick::from_int(14))
            );
            assert_eq!(doc.shots, [shot.clone()]);
            assert_eq!(
                split_shot(&mut doc, &mut sel, Tick::new(14.7), ShotBounds::span(0, 20)),
                Some(Tick::from_int(15))
            );
            assert_eq!(sel.shot, Some(1));
            assert_eq!(doc.shots[0].end, Tick::from_int(14));
            let mut expected = shot.clone();
            expected.start = Tick::from_int(15);
            expected.name.clone_from(&doc.shots[1].name);
            assert_ne!(expected.name, shot.name);
            // The second part has its own list id, right after the first.
            expected.id = doc.shots[1].id;
            assert_ne!(doc.shots[0].id, doc.shots[1].id);
            assert_eq!(doc.ordered(), [Item::Shot(0), Item::Shot(1)]);
            assert_eq!(doc.shots[1], expected);
            assert!(history.commit(&doc));
            assert!(history.undo(&mut doc));
            assert_eq!(doc.shots, [shot]);
        }

        #[test]
        fn marks_round_to_ticks_without_crossing_or_slipping_at_death() {
            let shot = PovShot::new("test", BOB, Tick::from_int(10), Tick::from_int(20));
            let mark = |t, out| mark_tick(&shot, Tick::new(t), ShotBounds::span(5, 25), out);
            assert_eq!(mark(5.4, false), Some(Tick::from_int(5)));
            assert_eq!(mark(24.6, true), Some(Tick::from_int(25)));
            assert_eq!(mark(4.0, false), None);
            assert_eq!(mark(26.0, true), None);
            assert_eq!(mark(19.9, false), None);
            assert_eq!(mark(10.0, true), None);
            // On the body after the death (last alive tick 12): In stops there.
            let on_body = ShotBounds {
                lo: 5,
                hi: 25,
                last_start: 12,
            };
            let mark = |t, out| mark_tick(&shot, Tick::new(t), on_body, out);
            assert_eq!(mark(12.0, false), Some(Tick::from_int(12)));
            assert_eq!(mark(13.0, false), None);
            assert_eq!(mark(24.0, true), Some(Tick::from_int(24)));
        }

        #[test]
        fn trims_stop_at_the_life_and_moves_keep_the_length() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_from_here(&mut doc, &mut sel, &tl, BOB, Tick::new(500.0)).unwrap();
            let life = shot_bounds(&tl, &doc.shots[i]);
            assert_eq!(life, Some(ShotBounds::span(0, 999)));
            assert_eq!(shot_life(&tl, &doc.shots[i]).unwrap().death, Some(1000));

            // Trim the end past the death: stops at 999.
            let mut new = doc.shots[i].clone();
            new.end = Tick::new(1500.0);
            assert!(edit_shot(&mut doc, i, new, life, ShotDrag::Trim));
            assert_eq!((doc.shots[i].start.0, doc.shots[i].end.0), (500.0, 999.0));
            // Again: nothing changes.
            let mut new = doc.shots[i].clone();
            new.end = Tick::new(1200.0);
            assert!(!edit_shot(&mut doc, i, new, life, ShotDrag::Trim));

            // Move it earlier: same length.
            let mut new = doc.shots[i].clone();
            new.start = Tick::new(100.0);
            new.end = Tick::new(599.0);
            assert!(edit_shot(&mut doc, i, new, life, ShotDrag::Move));
            assert_eq!((doc.shots[i].start.0, doc.shots[i].end.0), (100.0, 599.0));
            // Move it past the death: stops against it, same length.
            let mut new = doc.shots[i].clone();
            new.start = Tick::new(800.0);
            new.end = Tick::new(1299.0);
            assert!(edit_shot(&mut doc, i, new, life, ShotDrag::Move));
            assert_eq!((doc.shots[i].start.0, doc.shots[i].end.0), (500.0, 999.0));
            // Moving it later again changes nothing.
            let mut new = doc.shots[i].clone();
            new.start = Tick::new(600.0);
            new.end = Tick::new(1099.0);
            assert!(!edit_shot(&mut doc, i, new, life, ShotDrag::Move));

            // Trim the start before the spawn: stops at the spawn.
            let mut new = doc.shots[i].clone();
            new.start = Tick::new(-50.0);
            assert!(edit_shot(&mut doc, i, new, life, ShotDrag::Trim));
            assert_eq!((doc.shots[i].start.0, doc.shots[i].end.0), (0.0, 999.0));
        }

        #[test]
        fn deleting_a_shot_clears_the_selection_and_undoes() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let mut history = crate::project::History::default();
            history.commit(&doc);
            shot_from_here(&mut doc, &mut sel, &tl, ALICE, Tick::new(0.0)).unwrap();
            history.commit(&doc);
            assert!(delete_shot(&mut doc, &mut sel));
            assert!(doc.shots.is_empty());
            assert_eq!(sel.shot, None);
            assert!(!delete_shot(&mut doc, &mut sel), "nothing selected");
            history.commit(&doc);
            assert!(history.undo(&mut doc));
            assert_eq!(doc.shots.len(), 1);
        }

        #[test]
        fn selection_drops_a_shot_that_is_gone() {
            let mut doc = Document::default();
            doc.shots
                .push(PovShot::new("S", ALICE, Tick::new(0.0), Tick::new(10.0)));
            let mut sel = Selection::path_key(0, Some(3));
            sel.select_shot(0);
            assert_eq!((sel.key, sel.shot), (None, Some(0)));
            sel.clamp(&doc);
            assert_eq!(sel.active_shot(&doc).map(|s| s.name.as_str()), Some("S"));
            doc.shots.clear();
            sel.clamp(&doc);
            assert_eq!(sel.shot, None);
        }

        #[test]
        fn cycling_players_skips_the_dead_and_wraps() {
            let tl = demo();
            let at = Tick::new(500.0);
            assert_eq!(cycle_player(&tl, at, None, 1), Some(0));
            assert_eq!(cycle_player(&tl, at, None, -1), Some(2));
            assert_eq!(cycle_player(&tl, at, Some(0), 1), Some(1));
            assert_eq!(cycle_player(&tl, at, Some(2), 1), Some(0), "wraps");
            assert_eq!(cycle_player(&tl, at, Some(0), -1), Some(2), "wraps back");
            // Player 1 is dead at 1100: skipped either way, and a dead
            // `from` moves on to the next living player.
            let dead = Tick::new(1100.0);
            assert_eq!(cycle_player(&tl, dead, Some(0), 1), Some(2));
            assert_eq!(cycle_player(&tl, dead, Some(2), -1), Some(0));
            assert_eq!(cycle_player(&tl, dead, Some(1), 1), Some(2));
            assert_eq!(cycle_player(&tl, dead, Some(1), -1), Some(0));
        }

        #[test]
        fn eyes_are_the_living_players_at_eye_height() {
            let tl = demo();
            let pose = eye_pose(&tl, 1, Tick::new(500.0), PLAYER_FOV).unwrap();
            assert_eq!(
                pose.pos,
                [0.0, 0.0, f64::from(sightline_demo::STANDING_EYE)]
            );
            assert_eq!(pose.fov, PLAYER_FOV);
            assert!(
                eye_pose(&tl, 1, Tick::new(1100.0), PLAYER_FOV).is_none(),
                "dead"
            );
            assert!(
                eye_pose(&tl, 9, Tick::new(500.0), PLAYER_FOV).is_none(),
                "no such player"
            );
        }

        #[test]
        fn the_player_to_watch_is_the_selected_shots_first() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let at = Tick::new(500.0);
            assert_eq!(
                player_to_watch(&tl, &doc, &sel, None, at),
                Some(0),
                "first alive"
            );
            assert_eq!(
                player_to_watch(&tl, &doc, &sel, Some(2), at),
                Some(2),
                "last watched"
            );
            shot_from_here(&mut doc, &mut sel, &tl, BOB, at).unwrap();
            assert_eq!(
                player_to_watch(&tl, &doc, &sel, Some(2), at),
                Some(1),
                "the shot's"
            );
        }
    }
}
