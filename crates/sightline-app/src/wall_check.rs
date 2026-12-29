//! The wall check in the app (research §26): does a camera path go through a
//! wall, and what would fix it?
//!
//! The maths is in `sightline-core` (`bvh`, `wall`, `wall_fix`); this module
//! owns the app side:
//!
//! - **Geometry.** When a map has loaded and a path has a key, a background
//!   thread builds the [`Bvh`] ([`load_best`]): the collision sidecar
//!   `<map>_world_physics.glb` if there is a usable one whose record says it
//!   was made for this very map glb ([`Source::Collision`]),
//!   else the drawn map ([`Source::Drawn`], "less exact"), else nothing
//!   ([`Geo::Unusable`]). It is built again when the map or the sidecar changes
//!   ([`WallCheck::reload_geometry`]). Nothing here ever runs Source2Viewer-CLI
//!   by itself: "Get collision from CS2" is a button ([`Request::GetCollision`]).
//! - **Checking.** [`compute`] runs on a background thread, [`DEBOUNCE`] after
//!   the last edit, with the same `PathEvaluator` as the preview. Each path
//!   gets a [`PathCheck`]: the report, the bad stretches as lines, and the
//!   offered fixes with their ghost curve and the frame the key preview shows.
//!   A fix is offered only if its re-check has no wall or glass crossing, no
//!   more close-pass ticks and no closer approach than the original (also
//!   between ticks); it may still pass close to a wall, and its tooltip says
//!   so ([`still_close`]). A path whose keys span more than
//!   `MAX_CHECK_TICKS` is not checked: [`Status::TooLong`], never green. A
//!   result is used only while its path is
//!   unchanged ([`WallCheck::fresh`]); nothing green is ever shown for a path
//!   that was not checked.
//! - **Showing it.** The bad stretch is drawn red over the curve ([`draw`]),
//!   the path's timeline track gets a red band ([`WallCheck::bands`]), the Path
//!   card has a section ([`path_section`], with Show me and the fix buttons)
//!   and the Render checklist an amber, never blocking, line ([`checklist`]).
//!   Hovering a fix draws its ghost brighter and shows its frame in the key
//!   preview (`KeyPreview::fix`). Choosing one replaces the path in one
//!   assignment, so it is one undo step ([`apply_fix`]).
//!
//! `quiet` runs (`--screenshot`, headless renders) check nothing and start
//! nothing: the resource exists, no system does.

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use bevy::prelude::*;
use bevy_egui::egui;
use sightline_core::bvh::Bvh;
use sightline_core::wall::{Cause, Finding, Hit, Report};
use sightline_core::wall_fix::{self, Fix, FixKind};
use sightline_core::{CamPose, CameraPath, Tick, TickRate};

use crate::collision::{self, Geometry, Source};
use crate::collision_export::CollisionImport;
use crate::demo::{AppConfig, DemoTimeline};
use crate::editor::Selection;
use crate::key_preview::{FixPreview, KeyPreview};
use crate::map_import::{Completion, lock_tolerant, panic_text, same_slot};
use crate::path_view::{PathGizmos, sample_path};
use crate::playback::Playback;
use crate::project::Document;
use crate::scene::{MapStatus, world_pos};
use crate::theme;
use crate::ui::{CheckItem, Fix as UiFix};
use crate::widgets::Dot;

/// How long the paths stay unchanged before they are checked again.
pub const DEBOUNCE: f64 = 0.2;
/// A close pass this near (seconds) to a crossing isn't listed separately.
const NEAR_MERGE: f64 = 0.5;
/// The most points in a drawn red stretch.
const LINE_POINTS: f64 = 200.0;

pub struct WallCheckPlugin {
    /// `--screenshot` or a headless render: check nothing, start nothing.
    pub quiet: bool,
}

impl Plugin for WallCheckPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(WallCheck::new(self.quiet));
        if self.quiet {
            return;
        }
        app.add_systems(
            Update,
            (
                track_map,
                poll_load,
                schedule_check,
                poll_check,
                handle_requests,
                sync_import,
                sync_hover,
            )
                .chain(),
        )
        .add_systems(Update, draw.after(crate::path_view::draw_paths));
    }
}

/// What the check is working with.
pub enum Geo {
    /// A map is there; nothing has been asked of it yet.
    Idle,
    Loading,
    Ready(Arc<Geometry>),
    /// Neither the sidecar nor the drawn map could be read.
    Unusable(String),
}

/// One thing the Path card or the checklist asks for; [`handle_requests`]
/// does it (they have no `Playback` or CLI at hand).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Request {
    /// Put the playhead here.
    Show(Tick),
    /// Replace path `path` with its offered `kind` fix.
    Apply {
        path: usize,
        kind: FixKind,
    },
    /// "Get collision from CS2".
    GetCollision,
    CancelCollision,
}

/// A running "Get collision from CS2", for the card.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportNote {
    pub map: String,
    pub seconds: f64,
    pub last_line: Option<String>,
    pub cancelling: bool,
}

/// A bad stretch of a path.
#[derive(Clone, Debug, PartialEq)]
pub struct Bad {
    pub finding: Finding,
    /// The path's positions over the stretch, Source units.
    pub line: Vec<[f64; 3]>,
}

/// An offered fix and what shows for it.
#[derive(Clone, Debug)]
pub struct Offer {
    pub fix: Fix,
    /// The fixed path's curve, for the ghost.
    pub line: Vec<[f64; 3]>,
    /// The fixed camera at the worst spot, for the key preview.
    pub preview: Option<FixPreview>,
}

/// The result for one path, for the path as it was checked.
#[derive(Clone, Debug)]
pub struct PathCheck {
    pub path: CameraPath,
    /// `None`: the path can't be evaluated (too few keys).
    pub report: Option<Report>,
    pub bad: Vec<Bad>,
    pub offers: Vec<Offer>,
}

/// What a job was given; also what a result is for.
#[derive(Clone, Debug, PartialEq)]
struct Inputs {
    paths: Vec<CameraPath>,
    aspect: f32,
    rate: TickRate,
    generation: u64,
}

/// Whether `a` and `b` are the same path for the check: equal, or (for a
/// value that isn't a number, as NaN != NaN) written out the same in full.
/// Every field counts, so an edit is always a change, and a NaN arriving any
/// way can't make a path look edited every frame (the debounce would restart
/// forever and no path would be checked).
fn same_path(a: &CameraPath, b: &CameraPath) -> bool {
    a == b || format!("{a:?}") == format!("{b:?}")
}

impl Inputs {
    fn is(&self, paths: &[CameraPath], aspect: f32, rate: TickRate, generation: u64) -> bool {
        self.paths.len() == paths.len()
            && self.paths.iter().zip(paths).all(|(a, b)| same_path(a, b))
            && self.aspect == aspect
            && self.rate == rate
            && self.generation == generation
    }
}

/// What a geometry load hands back: the geometry and a note on why the
/// collision file wasn't used, or the error.
type Loaded = Result<(Geometry, Option<String>), String>;

struct Loading {
    file: PathBuf,
    slot: Arc<Mutex<Option<Loaded>>>,
    /// Set to stop the read early (a new map or a reload superseded it).
    cancel: Arc<AtomicBool>,
}

/// A finished check, or why it crashed.
type Checked = Result<Vec<PathCheck>, String>;

struct Job {
    inputs: Inputs,
    slot: Arc<Mutex<Option<Checked>>>,
    /// Set when the geometry the job holds is replaced; the check polls it.
    cancel: Arc<AtomicBool>,
}

#[derive(Resource)]
pub struct WallCheck {
    quiet: bool,
    pub geo: Geo,
    /// Why the geometry is what it is, when that is worth saying (the
    /// sidecar was there but unreadable).
    pub note: Option<String>,
    /// The map file the geometry is for (`None`: no map has loaded).
    map_file: Option<PathBuf>,
    /// The map is still loading (the card says so).
    map_loading: bool,
    reload: bool,
    /// An add-on's review needs the geometry although no path has a key
    /// (`remote::review`). Until the map changes.
    wanted_by_review: bool,
    loading: Option<Loading>,
    /// A superseded load, told to stop and not finished yet. A new load waits
    /// until it has returned, so at most one geometry read holds memory.
    retiring: Option<Loading>,
    /// A superseded check, told to stop and not finished yet: its worker
    /// still holds the old geometry (an `Arc`). No new geometry is read and no
    /// new check starts until it has returned, so old BVHs don't pile up.
    retiring_job: Option<Job>,
    /// Counts geometry changes, so old results are never used for new.
    generation: u64,
    results: Vec<PathCheck>,
    /// What `results` are for.
    done: Option<Inputs>,
    /// What the running job, if any, was given.
    job: Option<Job>,
    /// What was last asked for, to know when something changed.
    wanted: Option<Inputs>,
    pending: Option<(Inputs, f64)>,
    /// The aspect and rate now, for [`WallCheck::fresh`].
    now: Option<(f32, TickRate)>,
    pub requests: Vec<Request>,
    /// The fix button under the mouse this frame: path index and kind.
    pub hover: Option<(usize, FixKind)>,
    pub import: Option<ImportNote>,
    /// The last "Get collision from CS2" error, only while the demo's map
    /// is the map it was for ([`import_error_for`]).
    pub import_error: Option<String>,
}

impl WallCheck {
    pub fn new(quiet: bool) -> Self {
        Self {
            quiet,
            geo: Geo::Idle,
            note: None,
            map_file: None,
            map_loading: false,
            reload: false,
            wanted_by_review: false,
            loading: None,
            retiring: None,
            retiring_job: None,
            generation: 0,
            results: Vec::new(),
            done: None,
            job: None,
            wanted: None,
            pending: None,
            now: None,
            requests: Vec::new(),
            hover: None,
            import: None,
            import_error: None,
        }
    }

    /// The collision file changed: read the geometry again.
    pub fn reload_geometry(&mut self) {
        self.reload = true;
    }

    /// Read the map's geometry even if no path needs it yet.
    pub fn want_geometry(&mut self) {
        self.wanted_by_review = true;
    }

    /// The geometry, once it is ready.
    pub fn geometry(&self) -> Option<&Geometry> {
        match &self.geo {
            Geo::Ready(g) => Some(g),
            _ => None,
        }
    }

    /// The geometry isn't ready but will be once it is wanted: a map is
    /// loaded or loading.
    pub fn geometry_coming(&self) -> bool {
        !self.quiet
            && match &self.geo {
                Geo::Idle => self.map_file.is_some() || self.map_loading,
                Geo::Loading => true,
                Geo::Ready(_) | Geo::Unusable(_) => false,
            }
    }

    /// Where the geometry came from, once it is ready.
    pub fn basis(&self) -> Option<Source> {
        match &self.geo {
            Geo::Ready(g) => Some(g.source),
            _ => None,
        }
    }

    /// The result for path `i`, if it is for this very path and the current
    /// geometry, aspect and rate.
    pub fn fresh(&self, i: usize, path: &CameraPath) -> Option<&PathCheck> {
        let done = self.done.as_ref()?;
        let (aspect, rate) = self.now?;
        if done.aspect != aspect || done.rate != rate || done.generation != self.generation {
            return None;
        }
        self.results.get(i).filter(|c| same_path(&c.path, path))
    }

    /// The bad stretches of path `i` as (first tick, last tick, severity), for
    /// the timeline's red band. Empty unless the result is fresh.
    pub fn bands(&self, i: usize, path: &CameraPath) -> Vec<(f64, f64, Hit)> {
        self.fresh(i, path).map_or_else(Vec::new, |c| {
            c.bad
                .iter()
                .map(|b| (b.finding.start.0, b.finding.end.0, b.finding.hit))
                .collect()
        })
    }

    /// Where Show me goes for path `i`: its worst stretch.
    pub fn show_tick(&self, i: usize, path: &CameraPath) -> Option<Tick> {
        self.fresh(i, path)?
            .report
            .as_ref()?
            .worst()
            .map(|f| f.start)
    }

    fn drop_geometry(&mut self) {
        self.geo = Geo::Idle;
        self.note = None;
        if let Some(old) = self.loading.take() {
            old.cancel.store(true, Ordering::Relaxed);
            self.retiring = Some(old);
        }
        self.generation += 1;
        self.results.clear();
        self.done = None;
        // The running check still holds the old geometry: stop it and keep
        // it tracked until it returns.
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            // At most one: no check starts while one is retiring.
            self.retiring_job = Some(job);
        }
        self.wanted = None;
        self.pending = None;
    }

    /// What to say about path `i`.
    pub fn status(&self, i: usize, path: &CameraPath, rate: TickRate) -> Status {
        if self.quiet {
            return Status::Off;
        }
        if self.map_file.is_none() {
            return Status::NoMap {
                waiting: self.map_loading,
            };
        }
        match &self.geo {
            Geo::Idle | Geo::Loading => return Status::Loading,
            Geo::Unusable(e) => return Status::Unusable(e.clone()),
            Geo::Ready(_) => {}
        }
        let Some(basis) = self.basis() else {
            return Status::Loading;
        };
        let Some(check) = self.fresh(i, path) else {
            return if path.keys().is_empty() {
                Status::TooFewKeys
            } else {
                Status::Checking
            };
        };
        let Some(report) = &check.report else {
            return Status::TooFewKeys;
        };
        if report.too_long {
            Status::TooLong
        } else if report.inconclusive && report.findings.is_empty() {
            Status::Inconclusive(partial(report.cause))
        } else if report.is_clear() {
            Status::Clear(basis)
        } else {
            Status::Found(basis, describe(check, rate), coverage(report))
        }
    }

    /// What the timeline's band for path `i` should add beside the stretches
    /// it draws: set when the result is only partly checked, so a red band
    /// never reads as the whole story.
    pub fn band_note(&self, i: usize, path: &CameraPath) -> Option<&'static str> {
        let report = self.fresh(i, path)?.report.as_ref()?;
        (!self.bands(i, path).is_empty())
            .then(|| coverage_note(report))
            .flatten()
    }
}

/// What is said about a path that wasn't checked in full: the short note
/// ("Not fully checked"), the reason in a few words for the checklist, and
/// the explanation under the note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partial {
    pub note: &'static str,
    pub reason: &'static str,
    pub tip: &'static str,
}

/// The wording for a report that is inconclusive for `cause` (the most
/// serious reason the core gave; `None` reads generically).
pub fn partial(cause: Option<Cause>) -> Partial {
    let (reason, tip) = match cause {
        Some(Cause::Jump) => (
            "a jump between two ticks is too big to check closely",
            "The camera jumps so far between two ticks that the wall check can't \
             follow it closely, so a close pass in between could be missed. Add a key in between.",
        ),
        Some(Cause::Close) => (
            "it passes too close to a surface to tell",
            "The camera passes so close to a wall that the check can't tell \
             whether it touches it. Move it a little further away.",
        ),
        Some(Cause::Work) => (
            "the check reached its work limit",
            "The wall check reached its work limit before the end of the path, \
             so the rest wasn't checked. Fewer keys, keys closer together, or two shorter paths may help.",
        ),
        Some(Cause::Invalid) => (
            "a key isn't a valid number",
            "A key's position, field of view or time isn't a valid number, so \
             the path couldn't be checked. Edit or delete that key.",
        ),
        None => (
            "part of the path wasn't checked closely",
            "Part of the path wasn't checked closely, so there may be more than \
             what is listed.",
        ),
    };
    Partial {
        note: INCONCLUSIVE,
        reason,
        tip,
    }
}

/// Set when `report` says part of the path wasn't checked, whatever it
/// found: the wording the Path card, the checklist and the timeline band all
/// show beside the findings.
pub fn coverage(report: &Report) -> Option<Partial> {
    if report.too_long {
        Some(Partial {
            note: TOO_LONG,
            reason: "the path wasn't checked for walls",
            tip: TOO_LONG_TIP,
        })
    } else if report.inconclusive {
        Some(partial(report.cause))
    } else {
        None
    }
}

/// "Not fully checked" or "Too long to check": [`coverage`]'s short note.
pub fn coverage_note(report: &Report) -> Option<&'static str> {
    coverage(report).map(|p| p.note)
}

/// What the Path card says about a path.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// `quiet`: nothing is checked, nothing is said.
    Off,
    /// No map is loaded (a ground grid only).
    NoMap {
        waiting: bool,
    },
    Loading,
    Unusable(String),
    /// Too few keys to be a curve.
    TooFewKeys,
    /// The result is for an older version of the path.
    Checking,
    /// The keys span more than `MAX_CHECK_TICKS`: not checked, never green.
    TooLong,
    /// Nothing found, but part of the path couldn't be decided (the
    /// [`Partial`] says why): not checked in full, never green.
    Inconclusive(Partial),
    Clear(Source),
    /// Findings, and [`coverage`]: set when part of the path wasn't
    /// checked, so the findings are not the whole story.
    Found(Source, Vec<Line>, Option<Partial>),
}

/// What the Path card and the checklist say about a path that couldn't be
/// checked in full ([`partial`] gives the reason).
pub const INCONCLUSIVE: &str = "Not fully checked";

/// What the Path card and the checklist say about a path too long to check.
pub const TOO_LONG: &str = "Too long to check";
const TOO_LONG_TIP: &str = "The keys span more than two hours of demo time, so this path \
    wasn't checked against walls.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Through a wall or glass.
    Bad,
    /// Close to a wall.
    Warn,
}

/// One finding in words.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub severity: Severity,
    pub text: String,
    /// Where Show me goes.
    pub at: Tick,
}

/// `m:ss.s`, e.g. `0:41.2`.
pub fn fmt_time(secs: f64) -> String {
    let tenths = (secs.max(0.0) * 10.0).round() as u64;
    format!("{}:{:02}.{}", tenths / 600, (tenths / 10) % 60, tenths % 10)
}

/// `0:41.2–0:41.5`, or one time when they match: from the path's first key.
pub fn span_text(start: Tick, end: Tick, first: Tick, rate: TickRate) -> String {
    let at = |t: Tick| fmt_time(rate.seconds(Tick::new(t.0 - first.0)));
    let (a, b) = (at(start), at(end));
    if a == b { a } else { format!("{a}–{b}") }
}

/// The findings of a result, worst first, in words.
pub fn describe(check: &PathCheck, rate: TickRate) -> Vec<Line> {
    let (Some(report), Some((first, _))) = (&check.report, check.path.tick_range()) else {
        return Vec::new();
    };
    // A close pass right beside a crossing is the same event: not said twice.
    let secs = |t: Tick| rate.seconds(t);
    let beside = |n: &Finding| {
        report.findings.iter().any(|c| {
            c.hit != Hit::Near
                && secs(n.start) <= secs(c.end) + NEAR_MERGE
                && secs(c.start) <= secs(n.end) + NEAR_MERGE
        })
    };
    let mut findings: Vec<&Finding> = report
        .findings
        .iter()
        .filter(|f| f.hit != Hit::Near || !beside(f))
        .collect();
    findings.sort_by(|a, b| a.hit.cmp(&b.hit).then(a.start.0.total_cmp(&b.start.0)));
    findings
        .into_iter()
        .map(|f| {
            let when = span_text(f.start, f.end, first, rate);
            let (severity, text) = match f.hit {
                Hit::Wall => (Severity::Bad, format!("Goes through a wall at {when}")),
                Hit::Glass => (Severity::Bad, format!("Passes through glass at {when}")),
                Hit::Near => (
                    Severity::Warn,
                    format!(
                        "Comes within {:.0} u of a wall at {when}; it may be cut off on screen",
                        f.closest
                    ),
                ),
            };
            Line {
                severity,
                text,
                at: f.start,
            }
        })
        .collect()
}

/// "Checked against the map's collision" or "…the drawn map (less exact)".
pub fn basis_text(basis: Source) -> &'static str {
    match basis {
        Source::Collision => "Checked against the map's collision",
        Source::Drawn => "Checked against the drawn map (less exact)",
    }
}

const ENTITY_NOTE: &str = "Doors, breakables and other entities aren't in the map's collision, \
    so the check doesn't know about them.";

// ---- the check itself ----------------------------------------------------

/// The path's positions from `start` to `end`, at most [`LINE_POINTS`] of them.
fn line_of(ev: &sightline_core::PathEvaluator, start: Tick, end: Tick) -> Vec<[f64; 3]> {
    let step = ((end.0 - start.0) / LINE_POINTS).max(1.0);
    let mut out = Vec::new();
    let mut t = start.0;
    while t < end.0 {
        out.extend(ev.eval_tick(Tick::new(t)).map(|p| p.pos));
        t += step;
    }
    out.extend(ev.eval_tick(end).map(|p| p.pos));
    out
}

/// One path's check, or `None` when `cancel` stopped it.
fn check_one(
    bvh: &Bvh,
    path: &CameraPath,
    rate: TickRate,
    aspect: f64,
    cancel: &AtomicBool,
) -> Option<PathCheck> {
    let none = |path: &CameraPath| PathCheck {
        path: path.clone(),
        report: None,
        bad: Vec::new(),
        offers: Vec::new(),
    };
    let Some(report) = wall_fix::check_path_cancellable(bvh, path, rate, aspect, cancel) else {
        return (!cancel.load(Ordering::Relaxed)).then(|| none(path));
    };
    let ev = path.evaluator(rate);
    let bad = report
        .findings
        .iter()
        .map(|f| Bad {
            finding: *f,
            line: ev
                .as_ref()
                .map_or_else(Vec::new, |e| line_of(e, f.start, f.end)),
        })
        .collect();
    let at = report.worst().map_or(Tick::from_int(0), |f| {
        Tick::new(((f.start.0 + f.end.0) / 2.0).round())
    });
    let mut offers: Vec<Offer> = Vec::new();
    for fix in wall_fix::candidates_cancellable(bvh, path, rate, aspect, &report, cancel) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if offers.iter().any(|o| o.fix.kind == fix.kind) {
            continue;
        }
        let line = sample_path(&fix.path, rate).line;
        let preview =
            fix.path
                .evaluator(rate)
                .and_then(|e| e.eval_tick(at))
                .map(|pose: CamPose| FixPreview {
                    pose,
                    tick: at,
                    label: fix.kind.label(),
                });
        offers.push(Offer { fix, line, preview });
    }
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    Some(PathCheck {
        path: path.clone(),
        report: Some(report),
        bad,
        offers,
    })
}

/// Check every path against `bvh`; a path in `prev` that hasn't changed keeps
/// its result.
#[cfg(test)]
pub fn compute(
    bvh: &Bvh,
    paths: &[CameraPath],
    rate: TickRate,
    aspect: f64,
    prev: &[PathCheck],
) -> Vec<PathCheck> {
    compute_cancellable(bvh, paths, rate, aspect, prev, &AtomicBool::new(false))
        .expect("never cancelled")
}

/// [`compute`], returning `None` soon after `cancel` is set (the check polls it
/// every tick), so a job holding an old map's geometry lets go of it quickly.
pub fn compute_cancellable(
    bvh: &Bvh,
    paths: &[CameraPath],
    rate: TickRate,
    aspect: f64,
    prev: &[PathCheck],
    cancel: &AtomicBool,
) -> Option<Vec<PathCheck>> {
    paths
        .iter()
        .map(|p| match prev.iter().find(|c| same_path(&c.path, p)) {
            Some(c) => Some(c.clone()),
            None => check_one(bvh, p, rate, aspect, cancel),
        })
        .collect()
}

/// What the card says when the sidecar's record doesn't match the map glb.
const STALE_SIDECAR: &str =
    "The collision file was made for a different copy of this map, so it isn't used.";

/// Read the geometry for `map_glb`: its collision sidecar if there is a usable
/// one made for this very map glb (`collision::sidecar_matches`), else the
/// drawn map. The note says why the sidecar wasn't used when it was there but
/// unreadable or made for another copy of the map.
#[cfg(test)]
pub fn load_best(map_glb: &Path) -> Result<(Geometry, Option<String>)> {
    load_best_cancellable(map_glb, &AtomicBool::new(false))
}

/// [`load_best`], stopped by `cancel` (the error is then
/// [`collision::Cancelled`], with no fallback to the drawn map). A reader that
/// panics counts as a file that didn't read, so the drawn-map fallback or the
/// error state still runs.
pub fn load_best_cancellable(
    map_glb: &Path,
    cancel: &AtomicBool,
) -> Result<(Geometry, Option<String>)> {
    let mut note = None;
    let side = collision::sidecar_for(map_glb).filter(|s| s.is_file());
    // A sidecar made for another copy of the map glb (or with no record of
    // which, research §26.7) would check geometry that isn't drawn.
    let side = side.filter(|s| {
        let ok = collision::sidecar_matches(s, map_glb);
        if !ok {
            info!(
                "wall check: {} has no record matching {}; using the drawn map",
                s.display(),
                map_glb.display()
            );
            note = Some(STALE_SIDECAR.to_owned());
        }
        ok
    });
    if let Some(side) = side {
        match guarded_load(&side, Source::Collision, cancel) {
            Ok(g) => {
                let note = skipped_note(&g);
                return Ok((g, note));
            }
            Err(e) if e.downcast_ref::<collision::Cancelled>().is_some() => return Err(e),
            Err(e) => {
                warn!("wall check: {} didn't read: {e:#}", side.display());
                note = Some(format!("The collision file didn't read: {e:#}"));
            }
        }
    }
    let g = guarded_load(map_glb, Source::Drawn, cancel)?;
    let note = match (note, skipped_note(&g)) {
        (Some(a), Some(b)) => Some(format!("{a}\n{b}")),
        (a, b) => a.or(b),
    };
    Ok((g, note))
}

/// What the card says about the points and lines the reader left out (they
/// have no surface, so the check can't hit them; research §26.7).
fn skipped_note(g: &Geometry) -> Option<String> {
    match g.skipped_primitives {
        0 => None,
        1 => Some(
            "1 part of the file is points or lines, not a surface; the check leaves it out."
                .to_owned(),
        ),
        n => Some(format!(
            "{n} parts of the file are points or lines, not surfaces; the check leaves them out."
        )),
    }
}

/// `collision::load_cancellable`, a panic in it turned into an error.
fn guarded_load(path: &Path, source: Source, cancel: &AtomicBool) -> Result<Geometry> {
    std::panic::catch_unwind(AssertUnwindSafe(|| {
        collision::load_cancellable(path, source, cancel)
    }))
    .unwrap_or_else(|p| Err(anyhow::anyhow!("the reader crashed: {}", panic_text(&*p))))
}

/// Replace path `path` by its offered `kind` fix: one assignment, so one undo
/// step. `false` when there is no such fresh offer.
pub fn apply_fix(
    wall: &WallCheck,
    doc: &mut Document,
    sel: &mut Selection,
    path: usize,
    kind: FixKind,
) -> bool {
    let Some(new) = doc
        .paths
        .get(path)
        .and_then(|p| wall.fresh(path, p))
        .and_then(|c| c.offers.iter().find(|o| o.fix.kind == kind))
        .map(|o| o.fix.path.clone())
    else {
        return false;
    };
    doc.paths[path] = new;
    sel.path = path;
    // The keys were replaced: clear the active key and the other selected ones.
    sel.clear_keys();
    true
}

// ---- systems -------------------------------------------------------------

fn track_map(
    status: Res<MapStatus>,
    cfg: Res<AppConfig>,
    doc: Res<Document>,
    mut wall: ResMut<WallCheck>,
) {
    let file = match &*status {
        MapStatus::Loaded { path } => cfg.0.map_root.as_ref().map(|r| r.join(path)),
        _ => None,
    };
    let loading = matches!(&*status, MapStatus::Loading { .. });
    if wall.map_loading != loading {
        wall.map_loading = loading;
    }
    if wall.map_file != file || wall.reload {
        wall.reload = false;
        wall.drop_geometry();
        if wall.map_file != file {
            wall.wanted_by_review = false;
        }
        wall.map_file = file;
    }
    let needed = wall.wanted_by_review || doc.paths.iter().any(|p| !p.keys().is_empty());
    // One read at a time: not while a superseded read or check (which still
    // holds the old geometry) is still stopping.
    if needed
        && wall.loading.is_none()
        && wall.retiring.is_none()
        && wall.retiring_job.is_none()
        && matches!(wall.geo, Geo::Idle)
    {
        let Some(file) = wall.map_file.clone() else {
            return;
        };
        let slot = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let (thread_file, thread_slot, thread_cancel) =
            (file.clone(), Arc::clone(&slot), Arc::clone(&cancel));
        let spawned = std::thread::Builder::new()
            .name("wall-geometry".into())
            .spawn(move || {
                // A result is published on every way out, so the load never
                // stays "reading" for good, even if a panic gets past the
                // catch below.
                let done = Completion::new(thread_slot, same_slot, "the geometry read");
                let out = std::panic::catch_unwind(AssertUnwindSafe(|| {
                    load_best_cancellable(&thread_file, &thread_cancel)
                }))
                .unwrap_or_else(|p| Err(anyhow::anyhow!("the reader crashed: {}", panic_text(&*p))))
                .map_err(|e| format!("{e:#}"));
                done.finish(out);
            });
        match spawned {
            Ok(_) => {
                info!("wall check: reading the geometry for {}", file.display());
                wall.loading = Some(Loading { file, slot, cancel });
                wall.geo = Geo::Loading;
            }
            Err(e) => wall.geo = Geo::Unusable(format!("starting a thread: {e}")),
        }
    }
}

fn poll_load(mut wall: ResMut<WallCheck>) {
    // A stopped read has returned: its result is dropped and a new read may start.
    if wall
        .retiring
        .as_ref()
        .is_some_and(|r| lock_tolerant(&r.slot).is_some())
    {
        wall.retiring = None;
    }
    let Some(l) = &wall.loading else { return };
    let Some(out) = lock_tolerant(&l.slot).take() else {
        return;
    };
    let file = l.file.clone();
    wall.loading = None;
    if wall.map_file.as_ref() != Some(&file) {
        // The map changed while this was reading.
        wall.geo = Geo::Idle;
        return;
    }
    match out {
        Ok((g, note)) => {
            info!(
                "wall check: {:?} geometry, {} triangles ({} nodes, {} triangles left out)",
                g.source, g.triangles, g.left_out_nodes, g.left_out_triangles
            );
            wall.note = note;
            wall.generation += 1;
            wall.geo = Geo::Ready(Arc::new(g));
        }
        Err(e) => {
            warn!("wall check: no geometry: {e}");
            wall.geo = Geo::Unusable(e);
        }
    }
}

fn schedule_check(
    doc: Res<Document>,
    view: Res<crate::camera::PathView>,
    demo: Option<Res<DemoTimeline>>,
    time: Res<Time<Real>>,
    mut wall: ResMut<WallCheck>,
) {
    let Geo::Ready(geo) = &wall.geo else { return };
    if wall.retiring_job.is_some() {
        return;
    }
    let geo = Arc::clone(geo);
    let rate = demo.map_or_else(TickRate::default, |d| d.0.tick_rate());
    let aspect = view.frame_aspect();
    if wall.now != Some((aspect, rate)) {
        wall.now = Some((aspect, rate));
    }
    let generation = wall.generation;
    if wall
        .wanted
        .as_ref()
        .is_some_and(|w| w.is(&doc.paths, aspect, rate, generation))
    {
        if wall.pending.is_some() {
            wall.pending = None;
        }
        return;
    }
    let now = time.elapsed_secs_f64();
    let same_pending = wall
        .pending
        .as_ref()
        .is_some_and(|(p, _)| p.is(&doc.paths, aspect, rate, generation));
    if !same_pending {
        wall.pending = Some((
            Inputs {
                paths: doc.paths.clone(),
                aspect,
                rate,
                generation,
            },
            now,
        ));
        return;
    }
    let Some((inputs, since)) = wall.pending.clone() else {
        return;
    };
    if now - since < DEBOUNCE || wall.job.is_some() {
        return;
    }
    let prev = match &wall.done {
        Some(d) if d.aspect == aspect && d.rate == rate && d.generation == generation => {
            wall.results.clone()
        }
        _ => Vec::new(),
    };
    let slot = Arc::new(Mutex::new(None));
    let cancel = Arc::new(AtomicBool::new(false));
    let (thread_inputs, thread_slot, thread_cancel) =
        (inputs.clone(), Arc::clone(&slot), Arc::clone(&cancel));
    let spawned = std::thread::Builder::new()
        .name("wall-check".into())
        .spawn(move || {
            // Declared first, so on a panic the geometry (the next local) is
            // let go of before this publishes the failure.
            let done = Completion::new(thread_slot, same_slot, "the check");
            let geo = geo;
            let out = std::panic::catch_unwind(AssertUnwindSafe(|| {
                compute_cancellable(
                    &geo.bvh,
                    &thread_inputs.paths,
                    thread_inputs.rate,
                    f64::from(thread_inputs.aspect),
                    &prev,
                    &thread_cancel,
                )
            }))
            .map_err(|p| format!("the check crashed: {}", panic_text(&*p)))
            .and_then(|r| r.ok_or_else(|| "the check was cancelled".to_owned()));
            // Let go of the geometry before the slot says the job is over.
            drop(geo);
            done.finish(out);
        });
    match spawned {
        Ok(_) => {
            wall.wanted = Some(inputs.clone());
            wall.pending = None;
            wall.job = Some(Job {
                inputs,
                slot,
                cancel,
            });
        }
        Err(e) => warn!("wall check: could not start a thread: {e}"),
    }
}

fn poll_check(mut wall: ResMut<WallCheck>) {
    // A stopped check has returned (and let go of its geometry): a new read
    // or check may start.
    if wall
        .retiring_job
        .as_ref()
        .is_some_and(|j| lock_tolerant(&j.slot).is_some())
    {
        wall.retiring_job = None;
    }
    let Some(job) = &wall.job else { return };
    let Some(out) = lock_tolerant(&job.slot).take() else {
        return;
    };
    let inputs = job.inputs.clone();
    wall.job = None;
    if inputs.generation != wall.generation {
        wall.wanted = None;
        return;
    }
    match out {
        Ok(results) => {
            wall.results = results;
            wall.done = Some(inputs);
        }
        Err(e) => {
            // Never green for a path that wasn't checked.
            warn!("wall check: {e}");
            wall.geo = Geo::Unusable(e);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_requests(
    mut wall: ResMut<WallCheck>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
    mut playback: ResMut<Playback>,
    mut import: ResMut<CollisionImport>,
    cfg: Res<AppConfig>,
    demo: Option<Res<DemoTimeline>>,
) {
    if wall.requests.is_empty() {
        return;
    }
    for req in std::mem::take(&mut wall.requests) {
        match req {
            Request::Show(t) => {
                playback.tick = t;
                playback.playing = false;
            }
            Request::Apply { path, kind } => {
                if apply_fix(&wall, &mut doc, &mut sel, path, kind) {
                    info!("wall check: applied {}", kind.label());
                }
            }
            Request::GetCollision => {
                if let Some(d) = demo.as_ref().filter(|_| !import.is_running()) {
                    import.start(&cfg.0, &d.0.info.map_name);
                }
            }
            Request::CancelCollision => import.cancel(),
        }
    }
}

/// The error of the last collision export, if it was for `map` (the loaded
/// demo's map): one map's refusal never hides the offer on another. Pure.
fn import_error_for(
    last: Option<&(String, Result<(), String>)>,
    map: Option<&str>,
) -> Option<String> {
    let (for_map, result) = last?;
    (Some(for_map.as_str()) == map)
        .then(|| result.as_ref().err().cloned())
        .flatten()
}

fn sync_import(
    import: Res<CollisionImport>,
    demo: Option<Res<DemoTimeline>>,
    mut wall: ResMut<WallCheck>,
) {
    let note = import.progress().map(|p| ImportNote {
        map: p.map,
        seconds: p.elapsed.as_secs_f64().floor(),
        last_line: p.last_line,
        cancelling: p.cancelling,
    });
    if wall.import != note {
        wall.import = note;
    }
    let map = demo.as_ref().map(|d| d.0.info.map_name.as_str());
    let err = import_error_for(import.last.as_ref(), map);
    if wall.import_error != err {
        wall.import_error = err;
    }
}

/// The hovered fix's frame goes to the key preview.
fn sync_hover(mut wall: ResMut<WallCheck>, doc: Res<Document>, mut preview: ResMut<KeyPreview>) {
    let hovered = wall.hover.take();
    let want = hovered.and_then(|(i, kind)| {
        let check = wall.fresh(i, doc.paths.get(i)?)?;
        check
            .offers
            .iter()
            .find(|o| o.fix.kind == kind)
            .and_then(|o| o.preview)
    });
    if preview.fix != want {
        preview.fix = want;
    }
}

/// The bad stretches in red over the curve, and the offered fixes of the
/// active path as ghosts (the hovered one brighter). Not while looking
/// through the path camera.
fn draw(
    wall: Res<WallCheck>,
    doc: Res<Document>,
    sel: Res<Selection>,
    view: Res<crate::camera::PathView>,
    preview: Res<KeyPreview>,
    mut gizmos: Gizmos<PathGizmos>,
) {
    if view.pose.is_some() {
        return;
    }
    let red = Color::srgb_u8(0xFF, 0x5C, 0x5C);
    let amber = Color::srgb_u8(0xF7, 0xC9, 0x48);
    let green = Color::srgb_u8(0x42, 0xD3, 0x92);
    for (i, path) in doc.paths.iter().enumerate() {
        let Some(check) = wall.fresh(i, path) else {
            continue;
        };
        for b in &check.bad {
            let c = if b.finding.hit == Hit::Near {
                amber
            } else {
                red
            };
            gizmos.linestrip(b.line.iter().map(|&p| world_pos(p)), c);
        }
    }
    let Some(path) = doc.paths.get(sel.path) else {
        return;
    };
    let Some(check) = wall.fresh(sel.path, path) else {
        return;
    };
    for o in &check.offers {
        let hovered = preview.fix.is_some_and(|f| f.label == o.fix.kind.label());
        let c = if hovered {
            green
        } else {
            green.with_alpha(0.35)
        };
        gizmos.linestrip(o.line.iter().map(|&p| world_pos(p)), c);
    }
}

// ---- the Path card and the checklist -------------------------------------

fn dot(ui: &mut egui::Ui, colour: egui::Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 3.5, colour);
}

fn colour(s: Severity) -> egui::Color32 {
    match s {
        Severity::Bad => theme::ERROR,
        Severity::Warn => theme::WARN,
    }
}

fn note_line(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text.into())
                .small()
                .color(theme::egui_rgb(theme::MUTED)),
        )
        .wrap(),
    );
}

/// The Path card's wall check: what it found, Show me, the offered fixes and
/// how the check was made. Nothing in a `quiet` run.
pub fn path_section(
    ui: &mut egui::Ui,
    wall: &mut WallCheck,
    index: usize,
    path: &CameraPath,
    rate: TickRate,
) {
    let status = wall.status(index, path, rate);
    if matches!(status, Status::Off | Status::TooFewKeys) {
        return;
    }
    ui.add_space(6.0);
    ui.label(egui::RichText::new("Wall check").font(theme::semibold(13.0)))
        .on_hover_text(ENTITY_NOTE);
    match &status {
        Status::Off | Status::TooFewKeys => {}
        Status::NoMap { waiting } => {
            let text = if *waiting {
                "Wall check is waiting for the map to load"
            } else {
                "Wall check needs a map"
            };
            ui.horizontal(|ui| {
                dot(ui, theme::egui_rgb(theme::MUTED));
                ui.add(egui::Label::new(text).wrap());
            });
        }
        Status::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the map's collision…");
            });
        }
        Status::Unusable(e) => {
            ui.horizontal(|ui| {
                dot(ui, theme::WARN);
                ui.add(egui::Label::new("Wall check couldn't read the map").wrap());
            });
            note_line(ui, e.as_str());
        }
        Status::Checking => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Checking…");
            });
        }
        Status::TooLong => {
            ui.horizontal(|ui| {
                dot(ui, theme::WARN);
                ui.add(egui::Label::new(TOO_LONG).wrap());
            });
            note_line(ui, TOO_LONG_TIP);
        }
        Status::Inconclusive(partial) => {
            ui.horizontal(|ui| {
                dot(ui, theme::WARN);
                ui.add(egui::Label::new(partial.note).wrap());
            });
            note_line(ui, partial.tip);
            note_line(ui, "Nothing was found.");
        }
        Status::Clear(basis) => {
            ui.horizontal(|ui| {
                dot(ui, theme::OK);
                ui.add(egui::Label::new("Clear of walls").wrap());
            });
            note_line(ui, basis_text(*basis));
        }
        Status::Found(basis, lines, partial) => {
            if let Some(partial) = partial {
                ui.horizontal(|ui| {
                    dot(ui, theme::WARN);
                    ui.add(egui::Label::new(partial.note).wrap());
                });
                note_line(ui, partial.tip);
            }
            for line in lines.iter().take(3) {
                ui.horizontal_wrapped(|ui| {
                    dot(ui, colour(line.severity));
                    ui.add(egui::Label::new(line.text.as_str()).wrap());
                    if ui
                        .small_button("Show me")
                        .on_hover_text("Move the playhead to the start of it")
                        .clicked()
                    {
                        wall.requests.push(Request::Show(line.at));
                    }
                });
            }
            if lines.len() > 3 {
                note_line(ui, format!("and {} more", lines.len() - 3));
            }
            fix_buttons(ui, wall, index, path, rate);
            note_line(ui, basis_text(*basis));
        }
    }
    if let Some(note) = wall.note.clone() {
        note_line(ui, note);
    }
    collision_row(ui, wall, &status);
}

/// "Still passes within 9 u of a wall at 0:41.2" when the fixed path still has
/// a close pass (a fix is never offered with a crossing, but may keep one), the
/// closest one.
pub fn still_close(fix: &wall_fix::Fix, rate: TickRate) -> Option<String> {
    let (first, _) = fix.path.tick_range()?;
    let f = fix
        .report
        .findings
        .iter()
        .filter(|f| f.hit == Hit::Near)
        .min_by(|a, b| a.closest.total_cmp(&b.closest))?;
    let at = fmt_time(rate.seconds(Tick::new(f.start.0 - first.0)));
    Some(format!(
        "Still passes within {:.0} u of a wall at {at}",
        f.closest
    ))
}

fn fix_buttons(
    ui: &mut egui::Ui,
    wall: &mut WallCheck,
    index: usize,
    path: &CameraPath,
    rate: TickRate,
) {
    let kinds: Vec<(FixKind, Option<String>)> = wall
        .fresh(index, path)
        .map(|c| {
            c.offers
                .iter()
                .map(|o| (o.fix.kind, still_close(&o.fix, rate)))
                .collect()
        })
        .unwrap_or_default();
    if kinds.is_empty() {
        note_line(ui, "No automatic fix found; move or add a key by hand.");
        return;
    }
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        for (kind, close) in kinds {
            let mut tip = format!("{} (ghost curve in the viewport)", kind.about());
            if let Some(close) = close {
                tip = format!("{tip}\n{close}");
            }
            let r = ui.button(kind.label()).on_hover_text(tip);
            if r.hovered() {
                wall.hover = Some((index, kind));
            }
            if r.clicked() {
                wall.requests.push(Request::Apply { path: index, kind });
            }
        }
    });
}

/// Whether the last export was refused because the map file doesn't match
/// CS2's (the error says to import it again, `collision_export::IMPORT_AGAIN`):
/// no button that would only refuse again. Other errors, such as a VPK that
/// can't be read, keep it, since trying again can work. Pure.
fn needs_import(error: Option<&str>) -> bool {
    error.is_some_and(|e| e.contains(crate::collision_export::IMPORT_AGAIN))
}

/// "Get collision from CS2" while the check runs on the drawn map, its
/// progress and the last error. The button is hidden while [`needs_import`].
fn collision_row(ui: &mut egui::Ui, wall: &mut WallCheck, status: &Status) {
    if let Some(p) = wall.import.clone() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(format!(
                "Getting the collision of {} from CS2… {:.0} s",
                p.map, p.seconds
            ));
            if !p.cancelling && ui.small_button("Cancel").clicked() {
                wall.requests.push(Request::CancelCollision);
            }
        });
        if let Some(l) = &p.last_line {
            note_line(ui, l.as_str());
        }
        return;
    }
    let drawn = matches!(
        status,
        Status::Clear(Source::Drawn) | Status::Found(Source::Drawn, ..)
    );
    let refused = needs_import(wall.import_error.as_deref());
    if drawn
        && !refused
        && ui
            .button("Get collision from CS2")
            .on_hover_text(
                "Export the map's collision mesh with Source2Viewer-CLI (a minute or so), \
                 for a more exact check",
            )
            .clicked()
    {
        wall.requests.push(Request::GetCollision);
    }
    if let Some(e) = &wall.import_error {
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!("Couldn't get the collision: {e}"))
                    .small()
                    .color(theme::WARN),
            )
            .wrap(),
        );
    }
}

/// The Render checklist's wall-check lines for the paths in `scope`: amber and
/// never blocking. Nothing green unless the paths were really checked.
pub fn checklist(
    wall: &WallCheck,
    paths: &[CameraPath],
    scope: &[usize],
    rate: TickRate,
) -> Vec<CheckItem> {
    let item = |dot: Dot, text: String, tip: Option<String>, fix: Option<UiFix>| CheckItem {
        dot,
        text,
        tip,
        fix,
    };
    let in_scope: Vec<usize> = scope
        .iter()
        .copied()
        .filter(|&i| paths.get(i).is_some_and(|p| !p.keys().is_empty()))
        .collect();
    if wall.quiet || in_scope.is_empty() {
        return Vec::new();
    }
    let blocked =
        |text: &str, tip: Option<String>| vec![item(Dot::Warn, text.to_owned(), tip, None)];
    if wall.map_file.is_none() {
        return blocked("Wall check needs a map (the paths weren't checked)", None);
    }
    match &wall.geo {
        Geo::Idle | Geo::Loading => return blocked("Wall check is still reading the map", None),
        Geo::Unusable(e) => {
            return blocked(
                "Wall check couldn't read the map (the paths weren't checked)",
                Some(e.clone()),
            );
        }
        Geo::Ready(_) => {}
    }
    let Some(basis) = wall.basis() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let (mut checked, mut waiting, mut skipped) = (0, false, 0);
    for &i in &in_scope {
        let path = &paths[i];
        let Some(check) = wall.fresh(i, path) else {
            waiting = true;
            continue;
        };
        let Some(report) = &check.report else {
            // Not checked (too few keys): never counts towards green.
            skipped += 1;
            continue;
        };
        if report.too_long {
            // Never green: say it was not checked.
            skipped += 1;
            out.push(item(
                Dot::Warn,
                format!(
                    "{}: {TOO_LONG} (the path wasn't checked for walls)",
                    path.name
                ),
                Some(TOO_LONG_TIP.to_owned()),
                None,
            ));
            continue;
        }
        if report.inconclusive && report.findings.is_empty() {
            // Never green: part of the path couldn't be decided.
            let p = partial(report.cause);
            skipped += 1;
            out.push(item(
                Dot::Warn,
                format!("{}: {} ({})", path.name, p.note, p.reason),
                Some(p.tip.to_owned()),
                None,
            ));
            continue;
        }
        checked += 1;
        if report.is_clear() {
            continue;
        }
        let lines = describe(check, rate);
        let Some(first) = lines.first() else { continue };
        let mut tip = lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        // Findings are not the whole story when part of the path wasn't
        // checked: say so beside them.
        let mut text = format!("{}: {}", path.name, first.text);
        if let Some(p) = coverage(report) {
            text = format!("{text} ({}: {})", p.note, p.reason);
            tip = format!("{tip}\n{}: {}", p.note, p.tip);
        }
        out.push(item(
            Dot::Warn,
            text,
            Some(format!("{tip}\n{}", basis_text(basis))),
            Some(UiFix::ShowWall(i)),
        ));
    }
    if waiting {
        out.push(item(
            Dot::Warn,
            "Wall check is still running".to_owned(),
            None,
            None,
        ));
    } else if checked > 0 && out.is_empty() && skipped == 0 {
        let how = match basis {
            Source::Collision => "checked against the map's collision",
            Source::Drawn => "checked against the drawn map, less exact",
        };
        out.push(item(
            Dot::Ok,
            format!("No path goes through a wall ({how})"),
            Some(ENTITY_NOTE.to_owned()),
            None,
        ));
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::collision::tests::{CS2_MATRIX, TestNode, glb, temp_file};

    /// A collision export's error shows (and hides the offer) only on the map
    /// it was for: a refusal on de_a never hides "Get collision" on de_b.
    #[test]
    fn a_collision_error_belongs_to_its_map() {
        let refused = (
            "de_a".to_owned(),
            Err(format!("… {}", crate::collision_export::IMPORT_AGAIN)),
        );
        assert!(import_error_for(Some(&refused), Some("de_a")).is_some());
        assert_eq!(import_error_for(Some(&refused), Some("de_b")), None);
        assert_eq!(import_error_for(Some(&refused), None), None);
        let ok = ("de_a".to_owned(), Ok(()));
        assert_eq!(import_error_for(Some(&ok), Some("de_a")), None);
        assert_eq!(import_error_for(None, Some("de_a")), None);
    }

    /// Only a refusal that says to import the map again hides the offer.
    #[test]
    fn only_an_import_again_refusal_hides_the_offer() {
        let again = format!("… {}", crate::collision_export::IMPORT_AGAIN);
        assert!(needs_import(Some(&again)));
        assert!(!needs_import(Some("Can't read de_a.vpk in CS2, …")));
        assert!(!needs_import(None));
    }
    use sightline_core::interp::{DoubleInterp, QuatInterp};
    use sightline_core::wall::{GLASS, WALL};
    use sightline_core::{CameraKey, QEulerAngles};

    const RATE: TickRate = TickRate::CS2_DEMO;
    const ASPECT: f64 = 16.0 / 9.0;

    /// A wall in the plane x = `x`, `half` wide and tall.
    fn wall_at(x: f32, half: f32) -> Vec<[[f32; 3]; 3]> {
        let a = [x, -half, -half];
        let b = [x, half, -half];
        let c = [x, half, half];
        let d = [x, -half, half];
        vec![[a, b, c], [a, c, d]]
    }

    fn bvh_of(tris: Vec<[[f32; 3]; 3]>, kind: u8) -> Bvh {
        let kinds = vec![kind; tris.len()];
        Bvh::build(tris, kinds)
    }

    fn path(points: &[(i32, [f64; 3])]) -> CameraPath {
        let mut p = CameraPath::new("t");
        for (tick, pos) in points {
            p.insert(CameraKey::from_euler(
                Tick::from_int(*tick),
                *pos,
                QEulerAngles::default(),
                90.0,
            ));
        }
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        p.fov_interp = DoubleInterp::Linear;
        p
    }

    fn through_wall() -> CameraPath {
        path(&[(0, [0.0, 0.0, 0.0]), (128, [200.0, 0.0, 0.0])])
    }

    /// A resource that holds `results` for `paths`, as after a finished job.
    fn with_results(bvh: Bvh, paths: &[CameraPath], source: Source) -> WallCheck {
        let mut w = WallCheck::new(false);
        w.map_file = Some(PathBuf::from("de_x.glb"));
        w.geo = Geo::Ready(Arc::new(Geometry {
            bvh,
            source,
            triangles: 2,
            left_out_nodes: 0,
            left_out_triangles: 0,
            skipped_primitives: 0,
        }));
        let Geo::Ready(g) = &w.geo else {
            unreachable!()
        };
        w.results = compute(&g.bvh, paths, RATE, ASPECT, &[]);
        w.done = Some(Inputs {
            paths: paths.to_vec(),
            aspect: ASPECT as f32,
            rate: RATE,
            generation: w.generation,
        });
        w.now = Some((ASPECT as f32, RATE));
        w
    }

    /// A check that found a wall across this path at x = 100, and the first
    /// fix it offers. The path is the project's first.
    pub(crate) fn with_a_fix(path: &CameraPath) -> (WallCheck, FixKind) {
        let bvh = bvh_of(wall_at(100.0, 400.0), WALL);
        let wall = with_results(bvh, std::slice::from_ref(path), Source::Collision);
        let kind = wall.fresh(0, path).unwrap().offers[0].fix.kind;
        (wall, kind)
    }

    #[test]
    fn a_jump_too_big_to_follow_is_never_green() {
        // 100 000 u in one tick, far from the wall: nothing found, but not
        // checked closely either.
        let p = path(&[(0, [0.0, 500.0, 0.0]), (1, [100_000.0, 500.0, 0.0])]);
        let wall = with_results(
            bvh_of(wall_at(50_000.0, 10.0), sightline_core::wall::WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        assert_eq!(
            wall.status(0, &p, RATE),
            Status::Inconclusive(partial(Some(Cause::Jump)))
        );
        let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].dot, Dot::Warn);
        assert!(items[0].text.contains(INCONCLUSIVE), "{}", items[0].text);
        assert!(items.iter().all(|i| i.dot != Dot::Ok));
        // And no fix is offered on it.
        assert!(wall.fresh(0, &p).unwrap().offers.is_empty());
    }

    #[test]
    fn an_inconclusive_check_names_its_real_reason() {
        // The reviewer's point: every inconclusive result used to blame a
        // jump between ticks. Each cause gets its own words, on the Path
        // card, in the checklist and beside findings.
        let p = path(&[(0, [0.0, 500.0, 0.0]), (64, [100.0, 500.0, 0.0])]);
        let mut wall = with_results(
            bvh_of(wall_at(50_000.0, 10.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let cases = [
            (Some(Cause::Jump), "jump"),
            (Some(Cause::Close), "close"),
            (Some(Cause::Work), "work limit"),
            (Some(Cause::Invalid), "valid number"),
            (None, "checked closely"),
        ];
        let mut tips = Vec::new();
        for (cause, word) in cases {
            let r = wall.results[0].report.as_mut().unwrap();
            r.findings.clear();
            r.inconclusive = true;
            r.cause = cause;
            let Status::Inconclusive(part) = wall.status(0, &p, RATE) else {
                panic!("{cause:?}: expected inconclusive");
            };
            assert_eq!(part.note, INCONCLUSIVE);
            assert!(part.reason.contains(word), "{cause:?}: {}", part.reason);
            if cause != Some(Cause::Jump) {
                assert!(!part.reason.contains("jump"), "{}", part.reason);
                assert!(!part.tip.contains("jump"), "{}", part.tip);
            }
            let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].dot, Dot::Warn);
            assert!(items[0].text.contains(part.reason), "{}", items[0].text);
            assert_eq!(items[0].tip.as_deref(), Some(part.tip));
            tips.push(part.tip);

            // Beside a finding the same reason shows.
            let r = wall.results[0].report.as_mut().unwrap();
            r.findings.push(Finding {
                hit: Hit::Near,
                start: Tick::from_int(10),
                end: Tick::from_int(12),
                closest: 1.0,
            });
            let Status::Found(_, _, Some(found)) = wall.status(0, &p, RATE) else {
                panic!("{cause:?}: expected findings with a note");
            };
            assert_eq!(found, part);
            let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
            assert!(items[0].text.contains(part.reason), "{}", items[0].text);
            assert!(
                items[0].tip.as_deref().unwrap().contains(part.tip),
                "{:?}",
                items[0].tip
            );
        }
        tips.sort();
        tips.dedup();
        assert_eq!(tips.len(), cases.len(), "each cause has its own words");
    }

    #[test]
    fn findings_and_a_partial_check_say_both() {
        // The wording decision, whatever the report holds.
        let found = |hit| Finding {
            hit,
            start: Tick::from_int(0),
            end: Tick::from_int(1),
            closest: 0.0,
        };
        let report = |findings: Vec<Finding>, inconclusive, too_long| Report {
            findings,
            inconclusive,
            too_long,
            ..Report::default()
        };
        assert_eq!(coverage_note(&report(vec![], false, false)), None);
        assert_eq!(
            coverage_note(&report(vec![found(Hit::Wall)], false, false)),
            None
        );
        for findings in [vec![], vec![found(Hit::Wall)], vec![found(Hit::Near)]] {
            assert_eq!(
                coverage_note(&report(findings.clone(), true, false)),
                Some(INCONCLUSIVE)
            );
            assert_eq!(
                coverage_note(&report(findings, false, true)),
                Some(TOO_LONG)
            );
        }

        // A path through a wall whose check was also only partial: the Path
        // card's status, the checklist and the timeline band each say both.
        let p = through_wall();
        let mut wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let r = wall.results[0].report.as_mut().unwrap();
        assert!(!r.findings.is_empty());
        r.inconclusive = true;
        let Status::Found(Source::Collision, lines, Some(note)) = wall.status(0, &p, RATE) else {
            panic!("expected findings with a note");
        };
        assert!(!lines.is_empty());
        assert_eq!(note.note, INCONCLUSIVE);
        let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
        assert_eq!(items.len(), 1, "{items:?}");
        assert!(
            items[0].text.contains("Goes through a wall"),
            "{}",
            items[0].text
        );
        assert!(items[0].text.contains(INCONCLUSIVE), "{}", items[0].text);
        assert!(items[0].fix.is_some());
        assert!(!wall.bands(0, &p).is_empty());
        assert_eq!(wall.band_note(0, &p), Some(INCONCLUSIVE));
        // Fully checked: no note anywhere.
        wall.results[0].report.as_mut().unwrap().inconclusive = false;
        assert!(matches!(
            wall.status(0, &p, RATE),
            Status::Found(_, _, None)
        ));
        let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
        assert!(!items[0].text.contains(INCONCLUSIVE));
        assert_eq!(wall.band_note(0, &p), None);
    }

    #[test]
    fn a_map_change_keeps_the_running_check_tracked_and_cancelled() {
        let mut w = WallCheck::new(false);
        let cancel = Arc::new(AtomicBool::new(false));
        let slot: Arc<Mutex<Option<Checked>>> = Arc::new(Mutex::new(None));
        w.job = Some(Job {
            inputs: Inputs {
                paths: Vec::new(),
                aspect: 1.0,
                rate: RATE,
                generation: 0,
            },
            slot: Arc::clone(&slot),
            cancel: Arc::clone(&cancel),
        });
        w.drop_geometry();
        // Told to stop, and not forgotten while the worker still runs.
        assert!(cancel.load(Ordering::Relaxed));
        assert!(w.job.is_none());
        assert!(w.retiring_job.is_some());
    }

    #[test]
    fn a_cancelled_compute_returns_none_at_once() {
        let bvh = bvh_of(wall_at(500.0, 2000.0), sightline_core::wall::WALL);
        let p = through_wall();
        let stop = AtomicBool::new(true);
        assert!(
            compute_cancellable(&bvh, std::slice::from_ref(&p), RATE, ASPECT, &[], &stop).is_none()
        );
        let go = AtomicBool::new(false);
        assert!(
            compute_cancellable(&bvh, std::slice::from_ref(&p), RATE, ASPECT, &[], &go).is_some()
        );
    }

    #[test]
    fn times_read_minutes_seconds_tenths() {
        assert_eq!(fmt_time(41.2), "0:41.2");
        assert_eq!(fmt_time(75.04), "1:15.0");
        assert_eq!(fmt_time(-3.0), "0:00.0");
        let first = Tick::from_int(1000);
        assert_eq!(
            span_text(Tick::from_int(1064), Tick::from_int(1064), first, RATE),
            "0:01.0"
        );
        assert_eq!(
            span_text(Tick::from_int(1064), Tick::from_int(1128), first, RATE),
            "0:01.0–0:02.0"
        );
    }

    #[test]
    fn a_path_through_a_wall_is_described_and_fixed() {
        let p = through_wall();
        let paths = vec![p.clone()];
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            &paths,
            Source::Collision,
        );
        let Status::Found(Source::Collision, lines, None) = wall.status(0, &p, RATE) else {
            panic!("expected a finding");
        };
        assert_eq!(lines[0].severity, Severity::Bad);
        assert!(
            lines[0].text.starts_with("Goes through a wall at 0:"),
            "{}",
            lines[0].text
        );
        // The close passes either side of the crossing are bands but not lines.
        let bands = wall.bands(0, &p);
        assert_eq!(bands.iter().filter(|b| b.2 == Hit::Wall).count(), 1);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(wall.show_tick(0, &p).is_some());
        // Every offer keeps the original keys' ticks and checks clear.
        let check = wall.fresh(0, &p).unwrap();
        for o in &check.offers {
            for k in p.keys() {
                assert!(
                    o.fix.path.keys().iter().any(|n| n.tick == k.tick),
                    "{} lost a key tick",
                    o.fix.kind.label()
                );
            }
            assert!(!o.fix.report.crosses());
            assert!(!o.line.is_empty());
            assert!(o.preview.is_some());
        }
    }

    #[test]
    fn glass_is_worded_as_glass() {
        let p = through_wall();
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), GLASS),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let Status::Found(_, lines, _) = wall.status(0, &p, RATE) else {
            panic!("expected a finding");
        };
        assert!(
            lines[0].text.starts_with("Passes through glass at"),
            "{}",
            lines[0].text
        );
    }

    #[test]
    fn a_close_pass_is_a_warning_with_its_distance() {
        // 5 u from a wall the path runs along: inside the 11.9 u clearance.
        let p = path(&[(0, [0.0, 0.0, 0.0]), (128, [0.0, 400.0, 0.0])]);
        let wall = with_results(
            bvh_of(wall_at(5.0, 2000.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let Status::Found(_, lines, _) = wall.status(0, &p, RATE) else {
            panic!("expected a finding");
        };
        assert_eq!(lines[0].severity, Severity::Warn);
        assert!(
            lines[0].text.contains("Comes within 5 u of a wall"),
            "{}",
            lines[0].text
        );
        assert!(lines[0].text.ends_with("it may be cut off on screen"));
    }

    #[test]
    fn a_clear_path_says_so_with_its_basis() {
        let p = path(&[(0, [0.0, 0.0, 0.0]), (128, [50.0, 0.0, 0.0])]);
        let wall = with_results(
            bvh_of(wall_at(900.0, 400.0), WALL),
            std::slice::from_ref(&p),
            Source::Drawn,
        );
        assert_eq!(wall.status(0, &p, RATE), Status::Clear(Source::Drawn));
        assert_eq!(
            basis_text(Source::Drawn),
            "Checked against the drawn map (less exact)"
        );
        let items = checklist(&wall, &[p], &[0], RATE);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].dot, Dot::Ok);
        assert!(items[0].text.contains("drawn map, less exact"));
    }

    #[test]
    fn nothing_green_when_nothing_was_checked() {
        let p = through_wall();
        // No map: grid only.
        let mut wall = WallCheck::new(false);
        assert_eq!(wall.status(0, &p, RATE), Status::NoMap { waiting: false });
        let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].dot, Dot::Warn);
        assert!(items[0].text.starts_with("Wall check needs a map"));
        // The map is still loading.
        wall.map_loading = true;
        assert_eq!(wall.status(0, &p, RATE), Status::NoMap { waiting: true });
        // A map, no geometry yet.
        wall.map_file = Some(PathBuf::from("de_x.glb"));
        assert_eq!(wall.status(0, &p, RATE), Status::Loading);
        wall.geo = Geo::Loading;
        assert_eq!(wall.status(0, &p, RATE), Status::Loading);
        assert_eq!(
            checklist(&wall, std::slice::from_ref(&p), &[0], RATE)[0].dot,
            Dot::Warn
        );
        // Unreadable.
        wall.geo = Geo::Unusable("no triangles".into());
        assert_eq!(
            wall.status(0, &p, RATE),
            Status::Unusable("no triangles".into())
        );
        let items = checklist(&wall, std::slice::from_ref(&p), &[0], RATE);
        assert_eq!(items[0].dot, Dot::Warn);
        assert!(items.iter().all(|i| i.dot != Dot::Ok));
        // Quiet runs say nothing.
        let quiet = WallCheck::new(true);
        assert_eq!(quiet.status(0, &p, RATE), Status::Off);
        assert!(checklist(&quiet, &[p], &[0], RATE).is_empty());
    }

    #[test]
    fn an_edited_path_is_not_trusted_until_rechecked() {
        let p = through_wall();
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let mut edited = p.clone();
        edited.name = "other".into();
        assert_eq!(wall.status(0, &edited, RATE), Status::Checking);
        assert!(wall.bands(0, &edited).is_empty());
        // A new generation (the map or sidecar changed) drops every result.
        let mut wall = wall;
        wall.generation += 1;
        assert!(wall.fresh(0, &p).is_none());
        // And the checklist waits instead of claiming clear.
        let items = checklist(&wall, &[p], &[0], RATE);
        assert!(items.iter().all(|i| i.dot != Dot::Ok));
    }

    #[test]
    fn the_checklist_warns_with_show_me_and_never_blocks() {
        let p = through_wall();
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let items = checklist(&wall, &[p], &[0], RATE);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].dot, Dot::Warn);
        assert!(!items[0].blocks());
        assert_eq!(items[0].fix, Some(UiFix::ShowWall(0)));
        assert!(items[0].text.starts_with("t: Goes through a wall"));
    }

    #[test]
    fn applying_a_fix_replaces_the_path_in_one_step() {
        let p = through_wall();
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            std::slice::from_ref(&p),
            Source::Collision,
        );
        let check = wall.fresh(0, &p).unwrap();
        let Some(offer) = check.offers.first() else {
            panic!("a wall this size has a way around");
        };
        let kind = offer.fix.kind;
        let mut doc = Document {
            paths: vec![p.clone()],
            ..Document::default()
        };
        let mut sel = Selection::path_key(0, Some(1));
        sel.toggle(&doc, 0, 0);
        assert_eq!(sel.count(), 2);
        assert!(apply_fix(&wall, &mut doc, &mut sel, 0, kind));
        assert_eq!(doc.paths[0], offer.fix.path);
        assert_eq!(sel.key, None);
        assert_eq!(sel.count(), 0);
        // Re-checking the result: clear.
        let Geo::Ready(g) = &wall.geo else {
            unreachable!()
        };
        let report = wall_fix::check_path(&g.bvh, &doc.paths[0], RATE, ASPECT).unwrap();
        assert!(!report.crosses());
        // A stale or unknown request changes nothing.
        let before = doc.clone();
        assert!(!apply_fix(&wall, &mut doc, &mut sel, 0, kind));
        assert_eq!(doc, before);
        assert!(!apply_fix(&wall, &mut doc, &mut sel, 5, kind));
    }

    #[test]
    fn an_unchanged_path_keeps_its_result() {
        let p = through_wall();
        let bvh = bvh_of(wall_at(100.0, 400.0), WALL);
        let first = compute(&bvh, std::slice::from_ref(&p), RATE, ASPECT, &[]);
        // Even against an empty map the old result is reused for the same path.
        let empty = bvh_of(Vec::new(), WALL);
        let again = compute(&empty, std::slice::from_ref(&p), RATE, ASPECT, &first);
        assert_eq!(
            again[0].report.as_ref().map(|r| r.findings.len()),
            first[0].report.as_ref().map(|r| r.findings.len())
        );
        // A path with no keys is not a failure.
        let none = compute(&bvh, &[CameraPath::new("empty")], RATE, ASPECT, &[]);
        assert!(none[0].report.is_none());
    }

    /// A value that isn't a number (NaN != NaN) never makes a path look
    /// edited: the scheduler sees the same inputs, a result stays fresh and is
    /// reused, so one such path can't hold every path on "Checking…". A real
    /// edit still compares different.
    #[test]
    fn a_path_holding_nan_is_still_the_same_path() {
        let good = through_wall();
        let mut nan_key = path(&[(0, [0.0, 50.0, 0.0]), (128, [200.0, 50.0, 0.0])]);
        let mut k = nan_key.keys()[1];
        k.pos[2] = f64::NAN;
        nan_key.insert(k);
        let mut nan_look = through_wall();
        nan_look.visuals = Some(sightline_core::visuals::Visuals {
            preset: None,
            settings: sightline_core::visuals::VisualSettings {
                sky_brightness: f64::NAN,
                ..Default::default()
            },
            ..Default::default()
        });
        let paths = vec![good.clone(), nan_key.clone(), nan_look.clone()];
        let inputs = Inputs {
            paths: paths.clone(),
            aspect: ASPECT as f32,
            rate: RATE,
            generation: 0,
        };
        assert!(inputs.is(&paths.clone(), ASPECT as f32, RATE, 0));
        let wall = with_results(
            bvh_of(wall_at(100.0, 400.0), WALL),
            &paths,
            Source::Collision,
        );
        for (i, p) in paths.iter().enumerate() {
            assert!(wall.fresh(i, &p.clone()).is_some(), "path {i}");
        }
        // Reused, not rechecked: the empty map would find nothing.
        let bvh = bvh_of(wall_at(100.0, 400.0), WALL);
        let first = compute(&bvh, std::slice::from_ref(&nan_look), RATE, ASPECT, &[]);
        let empty = bvh_of(Vec::new(), WALL);
        let again = compute(&empty, &[nan_look.clone()], RATE, ASPECT, &first);
        assert!(again[0].report.as_ref().is_some_and(|r| r.crosses()));
        // An edit is still an edit.
        let mut moved = paths.clone();
        let mut k = moved[1].keys()[0];
        k.pos[0] += 1.0;
        moved[1].insert(k);
        assert!(!inputs.is(&moved, ASPECT as f32, RATE, 0));
        assert!(wall.fresh(1, &moved[1]).is_none());
    }

    /// Real-data check (ignored by default): players never walk through
    /// walls, so paths along their eyes must come out clear of Wall and Glass,
    /// and a straight line across the map must not. Needs the collision glb
    /// and a demo of the same map with a cached timeline (never parses one).
    /// ```text
    /// $env:SIGHTLINE_TEST_COLLISION = "<map>_world_physics.glb"
    /// $env:SIGHTLINE_TEST_DEMO = "<demo.dem>"
    /// cargo test -p sightline-app wall_check::tests::real_map -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "needs a collision glb and a demo with a cached timeline"]
    fn real_map_players_walk_clear() {
        use sightline_demo::cache::{cache_path, default_cache_dir, load_or_parse};
        use std::time::Instant;

        let (Some(glb), Some(demo)) = (
            std::env::var_os("SIGHTLINE_TEST_COLLISION"),
            std::env::var_os("SIGHTLINE_TEST_DEMO"),
        ) else {
            return;
        };
        let demo = PathBuf::from(demo);
        let dir = default_cache_dir().expect("cache dir");
        assert!(
            cache_path(&dir, &demo).is_file(),
            "no cached timeline for this demo; open it in Sightline once first"
        );
        let t = Instant::now();
        // A drawn map (no sidecar suffix) is the fallback: its walk findings
        // are printed, not asserted (foliage and props may flag).
        let drawn = !glb.to_string_lossy().ends_with(collision::SIDECAR_SUFFIX);
        let source = if drawn {
            Source::Drawn
        } else {
            Source::Collision
        };
        let g = collision::load(Path::new(&glb), source).expect("map glb");
        println!(
            "geometry: {} triangles, {} nodes left out, read and built in {:.1} s",
            g.triangles,
            g.left_out_nodes,
            t.elapsed().as_secs_f64()
        );
        let tl = load_or_parse(&demo, Some(&dir)).expect("timeline").timeline;
        let rate = tl.tick_rate();
        let (first, last) = tl.tick_range().expect("ticks");
        let (mut paths, mut walls, mut glass, mut near) = (0, 0, 0, 0);
        let mut worst: Vec<(f32, String)> = Vec::new();
        let mut spent = 0.0;
        let mut poses = Vec::new();
        let windows = 40;
        for w in 0..windows {
            let t0 = first.0 + (last.0 - first.0 - 600.0) * f64::from(w) / f64::from(windows);
            tl.players_at(Tick::new(t0), &mut poses);
            let living: Vec<u16> = poses.iter().filter(|p| p.alive).map(|p| p.player).collect();
            for player in living {
                let mut path = CameraPath::new("walk");
                for k in 0..32 {
                    let tick = Tick::new((t0 + f64::from(k) * 16.0).round());
                    if let Some(p) = crate::editor::eye_pose(&tl, player, tick, 90.0) {
                        path.insert(CameraKey {
                            tick,
                            pos: p.pos,
                            rot: p.rot,
                            fov: p.fov,
                        });
                    }
                }
                // Whole paths only: a respawn or round start teleports the eyes
                // (a jump over 150 u in 16 ticks; running is about 62 u), and
                // a straight line across that is no walk.
                let teleports = path.keys().windows(2).any(|w| {
                    let d: f64 = (0..3).map(|i| (w[1].pos[i] - w[0].pos[i]).powi(2)).sum();
                    d.sqrt() > 150.0
                });
                if path.keys().len() < 32 || teleports {
                    continue;
                }
                path.position_interp = DoubleInterp::Linear;
                path.rotation_interp = QuatInterp::SLinear;
                path.fov_interp = DoubleInterp::Linear;
                let t = Instant::now();
                let Some(report) = wall_fix::check_path(&g.bvh, &path, rate, 16.0 / 9.0) else {
                    continue;
                };
                spent += t.elapsed().as_secs_f64();
                paths += 1;
                for f in &report.findings {
                    match f.hit {
                        Hit::Wall => walls += 1,
                        Hit::Glass => glass += 1,
                        Hit::Near => near += 1,
                    }
                    if f.hit != Hit::Near {
                        let at = path.evaluator(rate).and_then(|e| e.eval_tick(f.start));
                        worst.push((
                            f.closest,
                            format!(
                                "{:?} at tick {:.0}, eyes {:?}",
                                f.hit,
                                f.start.0,
                                at.map(|p| p.pos)
                            ),
                        ));
                    }
                }
            }
        }
        println!(
            "{paths} player paths of 8 s: {walls} wall, {glass} glass, {near} near findings; \
             {:.1} ms a check on average",
            1000.0 * spent / f64::from(paths.max(1))
        );
        for (_, line) in worst.iter().take(10) {
            println!("  {line}");
        }
        assert!(paths > 100, "too few paths checked: {paths}");
        // A few hits are fine (doors and windows the players really pass
        // through are in the collision); most paths must be clear.
        assert!(
            drawn || walls + glass <= paths / 20,
            "{} of {paths} player paths cross a wall or glass",
            walls + glass
        );

        // Straight lines between opposite sides of the map must cross something.
        tl.players_at(Tick::new(first.0 + (last.0 - first.0) / 3.0), &mut poses);
        let eyes: Vec<[f64; 3]> = poses.iter().filter(|p| p.alive).map(|p| p.eye()).collect();
        let (mut lines, mut crossing, mut offered, mut clear_offers) = (0, 0, 0, 0);
        let mut fully_clear = 0;
        for a in &eyes {
            for b in &eyes {
                if a == b {
                    continue;
                }
                let mut path = path_between(*a, *b);
                path.position_interp = DoubleInterp::Linear;
                let Some(report) = wall_fix::check_path(&g.bvh, &path, rate, 16.0 / 9.0) else {
                    continue;
                };
                lines += 1;
                if report.crosses() {
                    crossing += 1;
                    for fix in wall_fix::candidates(&g.bvh, &path, rate, 16.0 / 9.0, &report) {
                        offered += 1;
                        clear_offers += usize::from(!fix.report.crosses());
                        fully_clear += usize::from(fix.report.is_clear());
                    }
                }
            }
        }
        println!(
            "{lines} straight lines between players: {crossing} cross; {offered} fixes offered, \
             {clear_offers} re-check without a crossing, {fully_clear} with no close pass either"
        );
        assert!(crossing > 0, "no straight line crossed a wall");
        assert_eq!(offered, clear_offers);
    }

    fn path_between(a: [f64; 3], b: [f64; 3]) -> CameraPath {
        path(&[(0, a), (192, b)])
    }

    /// A sidecar is used only for the map glb it was made for: one with no
    /// record, or whose map glb was replaced since, is never the basis (and
    /// so never gives a green "clear" for geometry that isn't drawn).
    #[test]
    fn a_sidecar_is_used_only_for_the_map_glb_it_was_made_for() {
        let tri = vec![[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]];
        let node = |extras: Option<&'static str>| TestNode {
            extras,
            matrix: CS2_MATRIX,
            tris: tri.clone(),
            indexed: true,
        };
        let map = temp_file("bound-de_x.glb", &glb(&[node(None)]));
        let side = collision::sidecar_for(&map).unwrap();
        std::fs::write(
            &side,
            glb(&[node(Some(
                r#"{"CollisionGroup":"Default","InteractAs":[]}"#,
            ))]),
        )
        .unwrap();
        // No record (an older export, or one copied in): the drawn map.
        let (g, note) = load_best(&map).unwrap();
        assert_eq!(g.source, Source::Drawn);
        assert!(note.is_some_and(|n| n.contains("different copy of this map")));
        // Recorded for this map glb: the sidecar.
        collision::record_sidecar(&side, &map);
        let (g, note) = load_best(&map).unwrap();
        assert_eq!((g.source, note), (Source::Collision, None));
        // The map glb replaced (another file, another length): the drawn map.
        std::fs::write(&map, glb(&[node(None), node(None)])).unwrap();
        let (g, note) = load_best(&map).unwrap();
        assert_eq!(g.source, Source::Drawn);
        assert!(note.is_some_and(|n| n.contains("different copy of this map")));
        // A record that isn't Sightline's (too long) doesn't count either.
        std::fs::write(collision::sidecar_record(&side), vec![b'1'; 4096]).unwrap();
        assert_eq!(load_best(&map).unwrap().0.source, Source::Drawn);
    }

    #[test]
    fn the_sidecar_is_preferred_and_the_drawn_map_is_the_fallback() {
        let tri = vec![[[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]]];
        let node = |extras: &'static str| TestNode {
            extras: Some(extras),
            matrix: CS2_MATRIX,
            tris: tri.clone(),
            indexed: true,
        };
        let drawn = TestNode {
            extras: None,
            matrix: CS2_MATRIX,
            tris: tri.clone(),
            indexed: true,
        };
        let map = temp_file("wall-de_x.glb", &glb(&[drawn]));
        // No sidecar: the drawn map, less exact.
        let (g, note) = load_best(&map).unwrap();
        assert_eq!((g.source, note), (Source::Drawn, None));
        // A usable sidecar wins.
        let side = collision::sidecar_for(&map).unwrap();
        std::fs::write(
            &side,
            glb(&[node(r#"{"CollisionGroup":"Default","InteractAs":[]}"#)]),
        )
        .unwrap();
        collision::record_sidecar(&side, &map);
        let (g, note) = load_best(&map).unwrap();
        assert_eq!((g.source, note), (Source::Collision, None));
        // A broken sidecar falls back and says why.
        std::fs::write(&side, b"not a glb").unwrap();
        let (g, note) = load_best(&map).unwrap();
        assert_eq!(g.source, Source::Drawn);
        assert!(note.is_some_and(|n| n.contains("didn't read")));
        // A sidecar with an index past its vertices is a bad file, not a map
        // with a face missing: the drawn map is used and the line says why.
        let mut bad = glb(&[node(r#"{"CollisionGroup":"Default","InteractAs":[]}"#)]);
        // One triangle's three u16 indices are 6 bytes, padded to 8: the last
        // index is the two bytes before the padding.
        let n = bad.len();
        bad[n - 4..n - 2].copy_from_slice(&u16::MAX.to_le_bytes());
        std::fs::write(&side, bad).unwrap();
        let (g, note) = load_best(&map).unwrap();
        assert_eq!(g.source, Source::Drawn);
        assert!(note.is_some_and(|n| n.contains("didn't read") && n.contains("vertex index")));
        // A sidecar with nothing the check counts falls back too.
        std::fs::write(
            &side,
            glb(&[node(
                r#"{"CollisionGroup":"Default","InteractAs":["playerclip"]}"#,
            )]),
        )
        .unwrap();
        assert_eq!(load_best(&map).unwrap().0.source, Source::Drawn);
        // No usable map at all is an error, not a panic.
        std::fs::write(&map, b"junk").unwrap();
        std::fs::remove_file(&side).unwrap();
        assert!(load_best(&map).is_err());
    }
}
