//! Phase 2 editing: camera paths and their keyframes, selection, viewport
//! picking and dragging, undo/redo, the path camera preview, and opening and
//! saving `.sightline` projects.
//!
//! The editable state is [`Document`]. Every edit, from any system or the
//! UI, changes the document in place; [`settle_history`] turns finished
//! edits into undo steps (see [`History`]). Nothing here converts
//! coordinates itself: positions go through `sightline_core::coords` (via
//! `scene::world_pos` and `coords::world_to_source`).

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::input::EguiWantsInput;
use sightline_core::coords;
use sightline_core::interp::{DoubleInterp, QuatInterp};
use sightline_core::{
    AimSmoother, CamPose, CameraKey, CameraPath, FollowCamera, PathEvaluator, PovShot,
    QEulerAngles, Tick, TickRate,
};
use sightline_demo::Timeline;

use crate::bindings::{Action, Bindings};
use crate::camera::{CameraMove, FlyCam, PathView, ViewportCamera, ViewportRect};
use crate::demo::{AppConfig, DemoStatus, DemoTimeline, OpenDemo};
use crate::key_gizmo::KeyGizmo;
use crate::playback::{self, Playback};
use crate::project::{Document, FreeCamera, History, ProjectFile, ViewState, with_extension};
use crate::scene::{MapStatus, world_pos};
use crate::settings::RecentProject;

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Document>()
            .init_resource::<History>()
            .init_resource::<Selection>()
            .init_resource::<ProjectState>()
            .init_resource::<PathPreview>()
            .init_resource::<KeyDrag>()
            .init_resource::<CurveHover>()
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
                    (open_project, new_project, save_project),
                    jump_on_demo_load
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
pub struct StartupProject(pub Option<ProjectFile>);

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

/// The active path, the selected key on it, and the selected POV shot.
/// A selected shot replaces the key: selecting one clears the other
/// ([`Selection::path_key`], [`Selection::shot`]). The active path stays,
/// so the path camera and Render keep working while a shot is selected.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct Selection {
    pub path: usize,
    pub key: Option<usize>,
    pub shot: Option<usize>,
}

impl Selection {
    /// Path `path`, key `key`, no shot.
    pub fn path_key(path: usize, key: Option<usize>) -> Self {
        Self {
            path,
            key,
            shot: None,
        }
    }

    /// Select POV shot `i`, keeping the active path.
    pub fn select_shot(&mut self, i: usize) {
        self.key = None;
        self.shot = Some(i);
    }

    /// Keep the indices valid after the document changed under them.
    pub fn clamp(&mut self, doc: &Document) {
        self.path = self.path.min(doc.paths.len().saturating_sub(1));
        let keys = doc.paths.get(self.path).map_or(0, |p| p.keys().len());
        if self.key.is_some_and(|k| k >= keys) {
            self.key = None;
        }
        if self.shot.is_some_and(|s| s >= doc.shots.len()) {
            self.shot = None;
        }
        if self.shot.is_some() {
            self.key = None;
        }
    }

    pub fn active<'a>(&self, doc: &'a Document) -> Option<&'a CameraPath> {
        doc.paths.get(self.path)
    }

    pub fn active_shot<'a>(&self, doc: &'a Document) -> Option<&'a PovShot> {
        self.shot.and_then(|s| doc.shots.get(s))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    Info(String),
    Error(String),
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
}

impl ProjectState {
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

/// A keyframe being dragged in the viewport.
#[derive(Resource, Default, Debug)]
pub struct KeyDrag(Option<Drag>);

#[derive(Debug, Clone, Copy)]
struct Drag {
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
    sel.key = Some(path.insert(key));
    sel.shot = None;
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

/// Remove the selected key. Returns false if nothing was selected.
pub fn delete_selected(doc: &mut Document, sel: &mut Selection) -> bool {
    let Some(k) = sel.key else {
        return false;
    };
    let Some(path) = doc.paths.get_mut(sel.path) else {
        return false;
    };
    if k >= path.keys().len() {
        return false;
    }
    path.remove(k);
    sel.key = None;
    true
}

/// Remove the active path.
pub fn delete_path(doc: &mut Document, sel: &mut Selection) {
    if sel.path < doc.paths.len() {
        doc.paths.remove(sel.path);
    }
    sel.key = None;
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
fn unique_name(doc: &Document, prefix: &str) -> String {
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

/// `player`'s follow camera at `tick` (research §24): [`FollowCamera::view`]
/// from their eye and their aim, the yaw and pitch smoothed as the render
/// script smooths them ([`AimSmoother`], one step per tick).
/// The smoother starts at `from` (the shot's start), or at
/// [`FollowCamera::warmup`] before `tick` if that is later, so a frame
/// costs at most that many ticks of poses. CS2 steps it per recorded frame
/// from the lead-in, so the two can differ by a fraction of a degree while
/// the aim swings. `None` unless the player is alive at `tick`.
pub fn follow_pose(
    tl: &Timeline,
    player: u16,
    tick: Tick,
    cam: &FollowCamera,
    fov: f64,
    from: Tick,
) -> Option<CamPose> {
    let rate = tl.tick_rate();
    let dt = 1.0 / rate.hz();
    let warm = tick.0 - rate.ticks_in(cam.warmup());
    let mut t = from.0.max(warm).min(tick.0);
    let mut poses = Vec::new();
    let mut smooth = AimSmoother::default();
    let mut aim = (0.0, 0.0);
    loop {
        tl.players_at(Tick::new(t), &mut poses);
        if let Some(p) = poses.iter().find(|p| p.player == player && p.alive) {
            aim = smooth.step(p.angles.pitch, p.angles.yaw, dt, cam.smoothing);
        }
        if t >= tick.0 {
            break;
        }
        t = (t + 1.0).min(tick.0);
    }
    let p = poses.iter().find(|p| p.player == player && p.alive)?;
    let v = cam.view(p.eye(), aim);
    Some(CamPose {
        pos: v.pos,
        rot: sightline_core::Quaternion::from_euler(QEulerAngles::new(v.pitch, v.yaw, v.roll)),
        fov,
    })
}

/// The camera of `shot` at `tick` as `player` (the shot's player): their
/// eyes for a POV shot, the follow camera for a follow shot.
pub fn shot_pose(tl: &Timeline, shot: &PovShot, player: u16, tick: Tick) -> Option<CamPose> {
    let fov = shot.fov.unwrap_or(PLAYER_FOV);
    match &shot.follow {
        Some(cam) => follow_pose(tl, player, tick, cam, fov, shot.start),
        None => eye_pose(tl, player, tick, fov),
    }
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

/// The life a shot sits in (the one containing its first tick).
pub fn shot_life(tl: &Timeline, shot: &PovShot) -> Option<sightline_demo::Life> {
    life_range(tl, shot.player, shot.start)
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

/// Delete the selected shot. False if none was selected.
pub fn delete_shot(doc: &mut Document, sel: &mut Selection) -> bool {
    let Some(i) = sel.shot.filter(|&i| i < doc.shots.len()) else {
        return false;
    };
    doc.shots.remove(i);
    sel.shot = None;
    true
}

/// How a timeline drag changes a shot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotDrag {
    /// An end moved: cut at the life's ends.
    Trim,
    /// The whole shot moved: stop at the life's ends, keeping its length.
    Move,
}

/// Replace shot `i` with `new` (whole ticks), kept inside `life` (the
/// ticks the player is alive, `None` when there is no demo to check
/// against). False, and nothing changed, if it doesn't fit or is the same.
pub fn edit_shot(
    doc: &mut Document,
    i: usize,
    mut new: PovShot,
    life: Option<(i32, i32)>,
    how: ShotDrag,
) -> bool {
    new.normalize();
    if let Some((lo, hi)) = life {
        match how {
            ShotDrag::Trim => match trim_to(new.start, new.end, lo, hi) {
                Some((a, b)) => (new.start, new.end) = (a, b),
                None => return false,
            },
            ShotDrag::Move => {
                if !new.fit(Tick::from_int(lo), Tick::from_int(hi)) {
                    return false;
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
) {
    view.wanted = cfg.0.path_camera;
    view.next = CameraMove::Cut;
    let Some(project) = startup.0.take() else {
        return;
    };
    doc.paths = project.paths;
    doc.shots = project.shots;
    doc.render = project.render.clone();
    history.reset(&doc);
    state.opened(cfg.0.project.clone(), &doc);
    // The command line wins over the saved view.
    let mut v = view_to_restore(project.view.as_ref(), &doc);
    v.path_camera |= cfg.0.path_camera;
    if cfg.0.start_tick.is_some() {
        v.tick = None;
    }
    apply_selection(&v, &doc, &mut sel, &mut view);
    state.pending_view = Some(v);
    if let Some(f) = &cfg.0.project {
        state.info(format!("Opened {}", short_name(f)));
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
) {
    let Some(OpenProject(file)) = requests.read().last().cloned() else {
        return;
    };
    if demo_status.is_loading() {
        state.error("Wait for the demo to finish loading, then open the project.");
        return;
    }
    let file = with_extension(&file);
    let project = match ProjectFile::read(&file) {
        Ok(p) => p,
        Err(e) => {
            state.error(format!("{e:#}"));
            return;
        }
    };
    doc.paths = project.paths;
    doc.shots = project.shots;
    doc.render = project.render.clone();
    history.reset(&doc);
    let v = view_to_restore(project.view.as_ref(), &doc);
    apply_selection(&v, &doc, &mut sel, &mut view);
    state.opened(Some(file.clone()), &doc);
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
    state.info(format!("Opened {}.{note}", short_name(&file)));
    events.write(ProjectEvent::Opened(recent_entry(
        &file,
        project.map.as_deref(),
        doc.paths.len(),
    )));
}

fn new_project(
    mut requests: MessageReader<NewProject>,
    mut doc: ResMut<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
    mut state: ResMut<ProjectState>,
) {
    if requests.read().last().is_none() {
        return;
    }
    *doc = Document::default();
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
    project.view = Some(view_state(playback.tick, &cam, &view, &sel));
    match project.write(&file) {
        Ok(()) => {
            state.opened(Some(file.clone()), &doc);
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
) {
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let mut actions = if wants.wants_any_keyboard_input() {
        Vec::new()
    } else {
        bindings.fired(|k| keys.just_pressed(k), shift, ctrl)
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
            | Action::DebugOverlay => {}
        }
    }
}

/// Selecting a POV shot (outliner, timeline, a new shot) looks through that
/// player's eyes. Not when a project's saved view is being put back (a
/// cut), which keeps the view it was saved with.
fn watch_selected_shot(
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
/// drags it; a key's frustum lines. A click on nothing deselects.
#[allow(clippy::too_many_arguments)]
fn pick_and_drag(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    egui: Res<EguiWantsInput>,
    rect: Res<ViewportRect>,
    view: Res<PathView>,
    window: Single<&Window, With<PrimaryWindow>>,
    camera: Single<(&Camera, &GlobalTransform), With<ViewportCamera>>,
    gizmo: Res<KeyGizmo>,
    hover: Res<CurveHover>,
    mut drag: ResMut<KeyDrag>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
) {
    // A drag on the aiming gizmo's handles is the gizmo's.
    if gizmo.grabbing() {
        drag.0 = None;
        return;
    }
    let (camera, gt) = *camera;
    let cursor = window.cursor_position();
    if !buttons.pressed(MouseButton::Left) {
        drag.0 = None;
    }

    if let (Some(d), Some(c)) = (drag.0, cursor) {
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
            doc.paths[d.path].replace(d.key, CameraKey { pos, ..key });
        }
        return;
    }

    if !buttons.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(c) = viewport_cursor(&window, &rect, &egui, &view) else {
        return;
    };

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
    let Some((path, key, w)) = picked else {
        sel.key = None;
        sel.shot = None;
        return;
    };
    *sel = Selection::path_key(path, Some(key));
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
        path,
        key,
        point: w,
        normal,
        offset: w - grab,
    });
}

/// Turn finished edits into an undo step: once no mouse button is held and
/// no text field has focus, any change since the last step is committed.
fn settle_history(
    buttons: Res<ButtonInput<MouseButton>>,
    egui: Res<EguiWantsInput>,
    doc: Res<Document>,
    mut history: ResMut<History>,
    mut sel: ResMut<Selection>,
) {
    sel.clamp(&doc);
    if buttons.get_pressed().next().is_some() || egui.wants_any_keyboard_input() {
        return;
    }
    history.commit(&doc);
}

/// Cached evaluator for the active path.
#[derive(Default)]
struct EvalCache {
    path: Option<CameraPath>,
    rate: Option<TickRate>,
    eval: Option<PathEvaluator>,
}

fn update_path_view(
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    playback: Res<Playback>,
    mut cache: Local<EvalCache>,
    mut view: ResMut<PathView>,
    mut preview: ResMut<PathPreview>,
) {
    let mut follow = false;
    let (status, pose) = match (&demo, view.wanted) {
        (Some(demo), _) if let Some(player) = view.watch => {
            let shot = sel
                .shot
                .and_then(|i| doc.shots.get(i))
                .filter(|s| player_index(&demo.0, s.player) == Some(player));
            follow = shot.is_some_and(PovShot::is_follow);
            let pose = match shot {
                Some(shot) => shot_pose(&demo.0, shot, player, playback.tick),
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
        fn trims_stop_at_the_life_and_moves_keep_the_length() {
            let tl = demo();
            let (mut doc, mut sel) = (Document::default(), Selection::default());
            let i = shot_from_here(&mut doc, &mut sel, &tl, BOB, Tick::new(500.0)).unwrap();
            let life = shot_life(&tl, &doc.shots[i]).map(|l| (l.start, l.end));
            assert_eq!(life, Some((0, 999)));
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
