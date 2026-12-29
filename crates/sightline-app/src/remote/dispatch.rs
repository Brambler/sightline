//! What each add-on request does (research §28.5), as plain functions over
//! the editor's own state, so every rule is unit-tested without Bevy. The
//! Bevy system in `mod.rs` gathers the resources into a [`Ctx`] and calls
//! [`apply`]; a picture comes back as a [`PicturePlan`] that `shoot` draws.
//!
//! Order per request: grant, busy, guard, then every value checked, and only
//! then a change. A refused request changes nothing. Messages never name a
//! player: players are "player 3", by the index an add-on knows them by.
//!
//! `edit` does the project's changes, `moments` the search, `review` the
//! measuring.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use sightline_addons::live::Ask;
use sightline_core::bvh::Budget;
use sightline_core::impact::{self, Impact};
use sightline_core::visuals::{TakeKind, VisualSettings};
use sightline_core::{CamPose, CameraPath, PovShot, QEulerAngles, Quaternion, Tick};
use sightline_demo::highlights::{self, Moment};
use sightline_demo::ragdoll::Bodies;
use sightline_demo::{RoundSpan, Team as DemoTeam, Timeline};
use sightline_remote::{
    Access, Allowed, Angles, Body, CameraSpec, Change, Cs2Edits, Cs2Info, Cs2Stage, DemoInfo, Fall,
    Follow, FollowLook, Frames, Framing, Guard, HIDDEN_NAME, ImpactInfo, Item, Key, ListRow,
    MAX_FRAMES, MAX_PICTURE_HEIGHT, MAX_PICTURE_PIXELS, MAX_PICTURE_WIDTH, MAX_REQUEST_WORDS,
    MAX_SHEET_WIDTH, MapState, Moved, PROTOCOL, PathInfo, PlayerInfo, Pose, Refusal,
    RefusalKind as K, Request, Response, RoundInfo, SelectionInfo, ShotInfo, Show, Smoothing,
    Status, Target, Team, ViewInfo, cs2,
};

use super::text::{self, clean_name};
use super::trust::Grants;
use super::{draft, edit, moments, review, track};
use crate::camera::{CameraMove, FlyCam, PITCH_LIMIT, PathView, ViewMode as AppView};
use crate::editor::{self, Selection};
use crate::follow_aim::FollowAims;
use crate::playback::Playback;
use crate::preview::{Id, OnAir};
use crate::project::{Document, History, ListItem, ListRow as AppRow};
use crate::wall_check::WallCheck;

/// The furthest from the origin a position may be, in Source units.
pub const POS_LIMIT: f64 = 65536.0;
/// Key and shot FOV range, degrees.
pub const KEY_FOV: (f64, f64) = (1.0, 179.0);
/// Free camera FOV range, degrees.
pub const FREE_FOV: (f64, f64) = (10.0, 150.0);
/// Default width of each frame when a picture holds several.
pub const SHEET_WIDTH: u32 = 320;
/// Narrowest picture asked for.
pub const MIN_WIDTH: u32 = 16;

/// The add-on session: a random id, new whenever a demo or project is
/// opened or a new project made. The guard's revision is
/// [`History::revision`] itself (one up per settled change, undo and redo
/// included); the id tells sessions apart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    /// [`History::epoch`] it was made for.
    pub epoch: u64,
    /// The loaded timeline it was made for (its address; 0 for none).
    pub demo: usize,
}

impl Session {
    /// Start a new session if the project or demo changed since. `fresh`
    /// makes a new random id. True if it was renewed.
    pub fn refresh(
        &mut self,
        history: &History,
        demo: usize,
        fresh: impl FnOnce() -> String,
    ) -> bool {
        if !self.id.is_empty() && self.epoch == history.epoch() && self.demo == demo {
            return false;
        }
        self.id = fresh();
        self.epoch = history.epoch();
        self.demo = demo;
        true
    }

    /// The guard the document has now.
    pub fn guard(&self, history: &History) -> Guard {
        Guard {
            session: self.id.clone(),
            revision: history.revision(),
        }
    }
}

const MAX_OWN_NAMES: usize = 10_000;

/// What the connected add-on itself put in the open project.
#[derive(Clone, Debug, Default)]
pub struct Own {
    /// [`History::epoch`] it was made for.
    epoch: u64,
    /// The names this install gave while names were off, so it can read them
    /// back (also after an undo). At most [`MAX_OWN_NAMES`]. Those it gave
    /// while the user shared names aren't here: they can hold a player's, and
    /// go with the switch.
    install: String,
    names: HashSet<(ListItem, String)>,
}

impl Own {
    /// Before each request: start over with another project, and forget the
    /// names with another program.
    pub fn follow(&mut self, history: &History, install: &str) {
        if self.epoch != history.epoch() {
            *self = Self {
                epoch: history.epoch(),
                ..Self::default()
            };
        }
        if self.install != install {
            self.names.clear();
            self.install = install.to_owned();
        }
    }

    /// The add-on changed `before` to `after`: the new names are its own.
    pub fn gave(&mut self, before: &Document, after: &Document) {
        if self.names.len() > MAX_OWN_NAMES {
            self.names.clear();
        }
        let was: HashMap<ListItem, &str> = named(before).collect();
        for (id, name) in named(after) {
            if was.get(&id) != Some(&name) {
                self.names.insert((id, name.to_owned()));
            }
        }
    }
}

fn named(doc: &Document) -> impl Iterator<Item = (ListItem, &str)> {
    let paths = (doc.paths.iter()).map(|p| (ListItem::Path(p.id), p.name.as_str()));
    paths.chain((doc.shots.iter()).map(|s| (ListItem::Shot(s.id), s.name.as_str())))
}

/// Why Sightline would refuse changes and pictures now (research §28.5 T4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Busy {
    /// A mouse button or a key is held (a drag may be under way).
    pub pointer: bool,
    /// A text field has the keyboard.
    pub typing: bool,
    /// A modal is open (Save changes?, Replace keys?, the options before a
    /// render).
    pub prompt: bool,
    /// A file dialog is open.
    pub dialog: bool,
    /// A demo or project is loading.
    pub loading: bool,
    /// The document has a change not yet settled into an undo step.
    pub unsettled: bool,
    /// A render, a look test, a body capture or a renderer add-on's
    /// recording is running.
    pub rendering: bool,
    /// CS2 is open from Sightline (Play in CS2). It shows the playing shot's
    /// look live, and nothing an add-on does may reach CS2: changes to what
    /// it shows are refused ([`Ctx::on_air`]), and every change while it
    /// closes, plays a list or says anything but [`Cs2Edits::ShownRefused`].
    pub cs2: Option<Cs2Info>,
    /// The user clicked something Sightline hasn't acted on yet: a render,
    /// an export, a file command, a menu action.
    pub clicked: bool,
    /// CS2 is closing to open again with whatever is selected then, so
    /// nothing may change the selection.
    pub relaunching: bool,
    /// Play list or Play queue is running; a picture would end it.
    pub reviewing: bool,
}

impl Busy {
    /// The first reason, if any.
    pub fn reason(&self) -> Option<&'static str> {
        if self.loading {
            Some("A demo or project is loading.")
        } else if self.prompt {
            Some("Sightline is asking the user something.")
        } else if self.dialog {
            Some("A file dialog is open.")
        } else if self.pointer {
            Some("The user is holding a mouse button or a key.")
        } else if self.typing {
            Some("The user is typing in a field.")
        } else if self.unsettled {
            Some("The user's last change hasn't settled yet.")
        } else if self.clicked {
            Some("Sightline is about to do what the user just asked for.")
        } else if self.relaunching {
            Some("CS2 is about to play the selected shot.")
        } else if self.rendering {
            Some("CS2 is recording for Sightline.")
        } else {
            None
        }
    }

    /// Why CS2 keeps every change waiting, if it does: the refusal's code
    /// and message. What only waits for some is up to `edit`.
    fn cs2_waits(&self) -> Option<(&'static str, &'static str)> {
        let c = self.cs2?;
        Some(if c.stage == Cs2Stage::Closing {
            ("cs2_closing", cs2::CLOSING)
        } else if c.list {
            ("cs2_list", cs2::LIST)
        } else if c.edits == Cs2Edits::ShownRefused {
            return None;
        } else {
            ("cs2_open", cs2::OPEN)
        })
    }
}

/// What the app knows besides the document.
#[derive(Clone, Copy, Default)]
pub struct Facts<'a> {
    pub app_version: &'a str,
    /// The project has unsaved changes.
    pub unsaved: bool,
    pub map: MapState,
    /// [`crate::demo::DemoStatus::recording_refusal`].
    pub cannot_record: Option<&'static str>,
    /// The SteamID64 the user marked "This is me".
    pub me: Option<u64>,
    /// The camera the user is trying out on the selected shot, if any.
    pub trial: Option<&'a PovShot>,
    pub bodies: Option<&'a Bodies>,
    /// The 3D view shows the dead ([`crate::scene::SceneView`]).
    pub dead_players: bool,
    pub wall: Option<&'a WallCheck>,
}

/// Everything a request reads or changes.
pub struct Ctx<'a> {
    pub tl: Option<&'a Timeline>,
    pub doc: &'a mut Document,
    pub sel: &'a mut Selection,
    pub history: &'a mut History,
    pub playback: &'a mut Playback,
    pub cam: &'a mut FlyCam,
    pub view: &'a mut PathView,
    /// What this add-on may do, as its switches stand now.
    pub grants: Grants,
    pub session: &'a Session,
    pub own: &'a mut Own,
    pub busy: Busy,
    pub facts: Facts<'a>,
    /// The demo's moments, found once per session.
    pub moments: &'a OnceLock<Vec<Moment>>,
    pub aims: RefCell<&'a mut FollowAims>,
    /// What this request may still spend on impact shots and bodies: all its
    /// changes, its review and its pictures share `impact::REQUEST_WORK`, so
    /// none can hold up the window.
    pub work: RefCell<Budget<'static>>,
    /// Set by a request that needs the map's geometry read.
    pub want_geometry: bool,
    /// What CS2 shows or is about to: no change may reach it.
    pub on_air: OnAir<'a>,
    /// Set when a change is refused because it would reach CS2: the path or
    /// shot it is about.
    pub shown: Option<Id>,
}

impl<'a> Ctx<'a> {
    pub fn guard(&self) -> Guard {
        self.session.guard(self.history)
    }

    pub fn demo(&self) -> Result<&'a Timeline, Refusal> {
        self.tl
            .ok_or_else(|| Refusal::new(K::NoDemo, "No demo is loaded."))
    }

    /// The demo's moments, best first; an index into it is a moment's
    /// number for the whole session.
    pub fn all_moments(&self) -> &'a [Moment] {
        match self.tl {
            Some(tl) => self.moments.get_or_init(|| highlights::find(tl)),
            None => &[],
        }
    }

    /// A path's, shot's or folder's name as this add-on may see it. People
    /// name them after players, from this demo or another, so while
    /// identities aren't shared only Sightline's own names and those this
    /// add-on gave are sent.
    pub fn item_name(&self, id: Option<ListItem>, name: &str) -> String {
        let own = |id| self.own.names.contains(&(id, name.to_owned()));
        let ours = text::is_default_name(id, name);
        if self.grants.names || ours || id.is_some_and(own) {
            clean_name(name)
        } else {
            HIDDEN_NAME.to_owned()
        }
    }

    /// The index of the player the user marked "This is me", in this demo.
    pub fn me(&self) -> Option<u16> {
        editor::player_index(self.tl?, self.facts.me?)
    }

    /// A shot's camera at `tick`, as every view in Sightline poses it.
    pub fn shot_pose(
        &self,
        tl: &Timeline,
        shot: &PovShot,
        player: u16,
        t: Tick,
    ) -> Option<CamPose> {
        let mut aims = self.aims.borrow_mut();
        editor::shot_pose_with(&mut aims, tl, self.facts.bodies, shot, player, t)
    }
}

/// One frame of a picture: where the playhead goes and what the camera is.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub tick: f64,
    pub pose: CamPose,
    /// The player whose body is hidden (the one looked out of).
    pub hide: Option<u16>,
    /// The player the HUD mock-up is of.
    pub pov: Option<u16>,
}

/// A picture, checked and ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct PicturePlan {
    pub frames: Vec<Frame>,
    /// Each frame's size.
    pub width: u32,
    pub height: u32,
    pub hud: Option<VisualSettings>,
    /// The camera as asked, for the reply.
    pub camera: CameraSpec,
    /// It shows a draft.
    pub draft: bool,
    pub guard: Guard,
    pub caption: String,
    /// Where the bodies in it come from, if it shows any.
    pub fall: Option<Fall>,
    /// The playhead and whether it was playing, put back afterwards.
    pub restore: (f64, bool),
    /// What the viewport looked through: [`PathView::pose`] and
    /// [`PathView::follow`].
    pub restore_view: (Option<CamPose>, bool),
}

/// What the Bevy side does next.
#[derive(Debug)]
pub enum Step {
    Reply(Result<Response, Refusal>),
    Picture(Box<PicturePlan>),
}

pub fn refuse<T>(kind: K, code: &str, msg: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal::coded(kind, code, msg))
}

pub fn bad<T>(code: &str, msg: impl Into<String>) -> Result<T, Refusal> {
    refuse(K::BadRequest, code, msg)
}

/// Run one request: the checks, then the change.
pub fn apply(req: &Request, guard: Option<&Guard>, cx: &mut Ctx) -> Step {
    let step = answer(req, guard, cx);
    if matches!(&step, Step::Reply(Err(r)) if r.code == "walls_loading") {
        cx.want_geometry = true;
    }
    step
}

fn answer(req: &Request, guard: Option<&Guard>, cx: &mut Ctx) -> Step {
    if let Err(r) = check(req, guard, cx) {
        return Step::Reply(Err(r));
    }
    match req {
        Request::Picture {
            camera,
            frames,
            hud,
            width,
            draft,
        } => match drafted(cx, *camera, frames, *hud, *width, draft) {
            // A picture at another tick would move the playhead.
            Ok(p) if cx.busy.cs2.is_some() && p.frames.iter().any(|f| f.tick != p.restore.0) => {
                Step::Reply(refuse(K::Busy, "cs2_picture", cs2::PICTURE))
            }
            Ok(p) => Step::Picture(Box::new(p)),
            Err(r) => Step::Reply(Err(r)),
        },
        _ => {
            let reply = run(req, cx);
            if req.access() != Access::Read && reply.is_ok() {
                let (pose, follow) = view_pose(cx);
                (cx.view.pose, cx.view.follow) = (pose, follow);
            }
            Step::Reply(reply)
        }
    }
}

/// Grants, busy and guard, in that order.
pub fn check(req: &Request, guard: Option<&Guard>, cx: &Ctx) -> Result<(), Refusal> {
    let grant = match req.access() {
        Access::Read => None,
        Access::Steer => Some((
            Ask::Move,
            "steer_not_allowed",
            "This add-on isn't allowed to move the playhead or the camera.",
        )),
        Access::Edit => Some((
            Ask::Edit,
            "edit_not_allowed",
            "This add-on isn't allowed to change paths and shots.",
        )),
    };
    if let Some((grant, code, message)) = grant
        && !cx.grants.allows(grant)
    {
        return refuse(K::Refused, code, message);
    }
    // Status always answers: it says what is in the way.
    if matches!(req, Request::Status { .. }) {
        return Ok(());
    }
    // These only read the demo and the project.
    let busy = if matches!(
        req,
        Request::Moments(_) | Request::Track(_) | Request::Review { .. }
    ) {
        Busy {
            loading: cx.busy.loading,
            ..Busy::default()
        }
    } else {
        cx.busy
    };
    if let Some(why) = busy.reason() {
        return refuse(K::Busy, "busy", why);
    }
    if req.access() == Access::Edit
        && let Some((code, message)) = busy.cs2_waits()
    {
        return refuse(K::Busy, code, message);
    }
    // The list in CS2 is the user's to steer; the editor stays as it is
    // beside it. Pictures only read.
    if busy.cs2.is_some_and(|c| c.list)
        && matches!(
            req,
            Request::Seek { .. } | Request::Camera { .. } | Request::View { .. }
        )
    {
        return refuse(K::Busy, "cs2_list", cs2::LIST);
    }
    // A picture stops the playback while it is drawn.
    if req.is_picture() && (busy.reviewing || cx.playback.playing) {
        return refuse(K::Busy, "playing", "The user is playing the demo.");
    }
    // These would end the audition, which the document doesn't hold.
    if cx.facts.trial.is_some()
        && (req.access() == Access::Edit || matches!(req, Request::View { .. }))
    {
        return refuse(
            K::Busy,
            "audition",
            "The user is trying out another camera on the selected shot.",
        );
    }
    if req.needs_guard() {
        match guard {
            None => {
                return refuse(
                    K::Stale,
                    "no_guard",
                    "This request needs the guard from the last status or reply.",
                );
            }
            Some(g) if *g != cx.guard() => {
                return refuse(
                    K::Stale,
                    "stale",
                    "The project changed since it was last read; nothing was done.",
                );
            }
            Some(_) => {}
        }
    }
    Ok(())
}

fn run(req: &Request, cx: &mut Ctx) -> Result<Response, Refusal> {
    match req {
        Request::Hello { .. } => bad("hello", "Hello is only the first request."),
        Request::Status { detail } => Ok(Response::Status(Box::new(status(cx, *detail)))),
        Request::Moments(q) => moments::search(q, cx).map(Response::Moments),
        Request::Track(q) => track::track(q, cx).map(Response::Track),
        Request::Review {
            item,
            subject,
            draft,
        } => {
            let r = if draft.is_empty() {
                let Some(item) = *item else {
                    return bad("item", "Give a path or a shot to review.");
                };
                review::review(cx, item, *subject, None)
            } else {
                draft::with(draft, cx, |cx, d| {
                    review::review(cx, item.unwrap_or(d.item), *subject, Some(d))
                })
            };
            r.map(|r| Response::Review(Box::new(r)))
        }
        Request::Picture { .. } => refuse(K::Internal, "internal", "Pictures are drawn elsewhere."),
        Request::Seek {
            tick,
            round,
            seconds,
        } => {
            let t = seek_target(cx.demo()?, *tick, *round, *seconds)?;
            cx.playback.tick = Tick::new(t);
            cx.playback.playing = false;
            Ok(moved(cx))
        }
        Request::Camera {
            pos,
            angles,
            look_at,
            fov,
        } => {
            camera(cx, *pos, *angles, *look_at, *fov)?;
            Ok(moved(cx))
        }
        Request::View { show } => {
            view(cx, *show)?;
            Ok(moved(cx))
        }
        Request::Edit { changes, request } => {
            if let Some(words) = request {
                let n = words.trim().chars().count();
                if n == 0 || n > MAX_REQUEST_WORDS || !text::is_plain(words) {
                    return refuse(
                        K::BadRequest,
                        "request",
                        format!(
                            "`request` must be 1 to {MAX_REQUEST_WORDS} visible characters on one line."
                        ),
                    );
                }
            }
            edit::edit(changes, cx).map(Response::Edited)
        }
        Request::Undo => edit::undo(cx).map(Response::Edited),
        Request::Redo => edit::redo(cx).map(Response::Edited),
    }
}

// ---- values ----------------------------------------------------------------

/// The demo's first and last tick.
pub fn demo_range(tl: &Timeline) -> Result<(f64, f64), Refusal> {
    tl.tick_range()
        .map(|(a, b)| (a.0, b.0))
        .ok_or_else(|| Refusal::new(K::NoDemo, "The demo has no ticks."))
}

pub fn in_demo(tl: &Timeline, t: f64) -> Result<f64, Refusal> {
    let (lo, hi) = demo_range(tl)?;
    if !t.is_finite() || t < lo || t > hi {
        return refuse(
            K::Refused,
            "outside_demo",
            format!("Tick {t} is outside the demo, which runs from {lo} to {hi}."),
        );
    }
    Ok(t)
}

pub fn check_pos(p: [f64; 3]) -> Result<[f64; 3], Refusal> {
    if p.iter().all(|v| v.is_finite() && v.abs() <= POS_LIMIT) {
        Ok(p)
    } else {
        bad(
            "position",
            "A position must be finite and within ±65536 units.",
        )
    }
}

pub fn check_range(what: &str, v: f64, (lo, hi): (f64, f64)) -> Result<f64, Refusal> {
    if v.is_finite() && (lo..=hi).contains(&v) {
        Ok(v)
    } else {
        bad("range", format!("{what} must be from {lo} to {hi}."))
    }
}

pub fn check_fov(f: f64, range: (f64, f64)) -> Result<f64, Refusal> {
    check_range("The field of view", f, range)
}

pub fn check_angles(a: Angles) -> Result<Angles, Refusal> {
    if a.pitch.is_finite() && a.yaw.is_finite() && a.roll.is_finite() {
        Ok(a)
    } else {
        bad("angles", "Angles must be finite.")
    }
}

pub fn check_pose(p: Pose) -> Result<CamPose, Refusal> {
    Ok(CamPose {
        pos: check_pos(p.pos)?,
        rot: rot(check_angles(p.angles)?),
        fov: check_fov(p.fov, KEY_FOV)?,
    })
}

pub fn rot(a: Angles) -> Quaternion {
    Quaternion::from_euler(QEulerAngles::new(a.pitch, a.yaw, a.roll))
}

/// Wrap into (-180, 180].
fn wrap(deg: f64) -> f64 {
    let w = deg.rem_euclid(360.0);
    if w > 180.0 { w - 360.0 } else { w }
}

pub fn path_index(doc: &Document, id: u32) -> Result<usize, Refusal> {
    doc.paths
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| Refusal::coded(K::NotFound, "no_path", format!("There is no path {id}.")))
}

pub fn shot_index(doc: &Document, id: u32) -> Result<usize, Refusal> {
    doc.shots
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| Refusal::coded(K::NotFound, "no_shot", format!("There is no shot {id}.")))
}

/// Most key ticks a refusal names.
const LISTED_KEYS: usize = 24;

pub fn key_index(path: &CameraPath, tick: i64) -> Result<usize, Refusal> {
    path.keys()
        .iter()
        .position(|k| editor::key_tick(k) == tick)
        .ok_or_else(|| {
            let ticks: Vec<String> = (path.keys().iter().take(LISTED_KEYS))
                .map(|k| editor::key_tick(k).to_string())
                .collect();
            let there = match path.keys().len() {
                0 => "it has none".to_owned(),
                n if n > LISTED_KEYS => {
                    format!("its first {LISTED_KEYS} are at {}", ticks.join(", "))
                }
                _ => format!("its keys are at {}", ticks.join(", ")),
            };
            Refusal::coded(
                K::NotFound,
                "no_key",
                format!("Path {} has no key at tick {tick}: {there}.", path.id),
            )
        })
}

pub fn player_index(tl: &Timeline, p: u16) -> Result<u16, Refusal> {
    if usize::from(p) < tl.players.len() {
        Ok(p)
    } else {
        refuse(K::NotFound, "no_player", format!("There is no player {p}."))
    }
}

/// The index of a shot's player in this demo.
pub fn shot_player(tl: &Timeline, shot: &PovShot) -> Result<u16, Refusal> {
    editor::player_index(tl, shot.player).ok_or_else(|| {
        Refusal::coded(
            K::NotFound,
            "no_player",
            format!("Shot {}'s player isn't in this demo.", shot.id),
        )
    })
}

pub fn evaluator(
    path: &CameraPath,
    tl: &Timeline,
) -> Result<sightline_core::PathEvaluator, Refusal> {
    path.evaluator(tl.tick_rate()).ok_or_else(|| {
        Refusal::coded(
            K::Refused,
            "too_few_keys",
            format!(
                "Path {} has {} key(s) and needs {} to play.",
                path.id,
                path.keys().len(),
                editor::keys_needed(path)
            ),
        )
    })
}

fn not_alive(player: u16, tick: f64) -> Refusal {
    Refusal::coded(
        K::Refused,
        "not_alive",
        format!("Player {player} isn't alive at tick {}.", tick.round()),
    )
}

// ---- what a reply says -------------------------------------------------------

pub fn pose_of(p: &CamPose) -> Pose {
    let e = p.rot.to_euler();
    Pose {
        pos: p.pos,
        angles: Angles {
            pitch: e.pitch,
            yaw: e.yaw,
            roll: e.roll,
        },
        fov: p.fov,
    }
}

fn free_pose(cam: &FlyCam) -> CamPose {
    CamPose {
        pos: cam.pos,
        rot: Quaternion::from_euler(cam.angles()),
        fov: cam.fov,
    }
}

pub fn team(t: DemoTeam) -> Option<Team> {
    match t {
        DemoTeam::T => Some(Team::T),
        DemoTeam::Ct => Some(Team::Ct),
        DemoTeam::None => None,
    }
}

/// A round's live start: freeze time's end, else its start, else its end.
pub fn live(r: &RoundSpan) -> f64 {
    f64::from(r.freeze_end_tick.or(r.start_tick).unwrap_or(r.end_tick))
}

pub fn round_number(tl: &Timeline, tick: f64) -> Option<u32> {
    let r = crate::ui::round_at(&tl.rounds, tick)?;
    u32::try_from(r.num).ok()
}

/// The shot the viewport shows in player view, as the editor picks it: the
/// selected shot (or the camera being tried on it) if it is the watched
/// player's.
fn watched_shot<'c>(cx: &'c Ctx, tl: &Timeline, player: u16) -> Option<&'c PovShot> {
    cx.facts
        .trial
        .or_else(|| cx.sel.active_shot(cx.doc))
        .filter(|s| editor::player_index(tl, s.player) == Some(player))
}

/// What the viewport looks through now, in the add-on's words.
fn show(cx: &Ctx) -> Show {
    match cx.view.mode() {
        AppView::Free => Show::Free,
        AppView::Path => cx
            .sel
            .active(cx.doc)
            .map_or(Show::Free, |p| Show::Path(p.id)),
        AppView::Player => {
            let player = cx.view.watch.unwrap_or_default();
            cx.tl
                .and_then(|tl| watched_shot(cx, tl, player))
                .map_or(Show::Player(player), |s| Show::Shot(s.id))
        }
    }
}

/// What the viewport shows for the state as it is now (computed, not read
/// from last frame's [`PathView::pose`], so a reply right after a change is
/// already true).
pub fn shown(cx: &Ctx) -> CamPose {
    view_pose(cx).0.unwrap_or_else(|| free_pose(cx.cam))
}

/// [`PathView::pose`] and [`PathView::follow`] as `editor::update_path_view`
/// will set them for the state as it is now. [`apply`] sets them with what it
/// moved: a key the user adds in the next frame comes before that system.
fn view_pose(cx: &Ctx) -> (Option<CamPose>, bool) {
    let Some(tl) = cx.tl else {
        return (None, false);
    };
    let t = cx.playback.tick;
    match cx.view.mode() {
        AppView::Free => (None, false),
        AppView::Path => {
            let eval = cx
                .sel
                .active(cx.doc)
                .and_then(|p| p.evaluator(tl.tick_rate()));
            (eval.and_then(|e| e.eval_tick(t)), false)
        }
        AppView::Player => match cx.view.watch {
            None => (None, false),
            Some(w) => match watched_shot(cx, tl, w) {
                Some(shot) => (cx.shot_pose(tl, shot, w, t), shot.is_follow()),
                None => (editor::eye_pose(tl, w, t, editor::PLAYER_FOV), false),
            },
        },
    }
}

pub fn view_info(cx: &Ctx) -> ViewInfo {
    ViewInfo {
        show: show(cx),
        free_camera: pose_of(&free_pose(cx.cam)),
        shown: pose_of(&shown(cx)),
    }
}

pub fn path_info(cx: &Ctx, p: &CameraPath, with_keys: bool) -> PathInfo {
    let ticks: Vec<i64> = p.keys().iter().map(editor::key_tick).collect();
    PathInfo {
        id: p.id,
        name: cx.item_name(Some(ListItem::Path(p.id)), &p.name),
        smoothing: match editor::smoothing(p) {
            editor::Smoothing::Linear => Smoothing::Linear,
            editor::Smoothing::Cubic => Smoothing::Cubic,
            editor::Smoothing::Custom => Smoothing::Custom,
        },
        keys_needed: editor::keys_needed(p),
        key_count: ticks.len(),
        range: ticks.first().zip(ticks.last()).map(|(a, b)| [*a, *b]),
        keys: with_keys.then(|| {
            p.keys()
                .iter()
                .map(|k| Key {
                    tick: editor::key_tick(k),
                    pose: pose_of(&CamPose {
                        pos: k.pos,
                        rot: k.rot,
                        fov: k.fov,
                    }),
                })
                .collect()
        }),
        impact: p.impact().map(|i| impact_info(i, cx.tl)),
    }
}

fn impact_info(i: &Impact, tl: Option<&Timeline>) -> ImpactInfo {
    let c = &i.camera;
    // Without a shot line (a grenade, a fall) there is none to look along.
    let shot_line = || {
        let tl = tl?;
        let k = sightline_demo::impact::kill_at(tl, i.kill, i.victim)?;
        sightline_demo::impact::scene(tl, k, 0.0, i.kill, None, 1.0)?.shot_line()
    };
    ImpactInfo {
        kill: i64::from(i.kill),
        victim: i.victim,
        side: match c.side {
            impact::Side::Left => sightline_remote::Side::Left,
            impact::Side::Right => sightline_remote::Side::Right,
        },
        angle: c.angle,
        distance: c.distance,
        height: c.height,
        fov: c.fov,
        before: c.before,
        after: c.after,
        along: c.is_along() && shot_line().is_some(),
    }
}

pub fn follow_info(f: &sightline_core::FollowCamera) -> Follow {
    Follow {
        framing: Framing::ALL
            .into_iter()
            .zip(&sightline_core::pov::FRAMINGS)
            .find(|(_, (_, _, camera))| f.is_framed_as(camera))
            .map(|(framing, _)| framing),
        back: f.back,
        right: f.right,
        up: f.up,
        look: match f.look {
            sightline_core::FollowLook::Aim => FollowLook::Aim,
            sightline_core::FollowLook::Player => FollowLook::Player,
        },
        turn: f.turn,
        tilt: f.tilt,
        roll: f.roll,
        follow_pitch: f.follow_pitch,
        smoothing: f.smoothing,
        body: match f.body {
            None => Body::None,
            Some(sightline_core::pov::BodyMount::Head) => Body::Head,
            Some(sightline_core::pov::BodyMount::Back) => Body::Back,
        },
    }
}

/// `limits`: also look up the ticks it may cover, which reads the player's
/// whole life.
pub fn shot_info(cx: &Ctx, s: &PovShot, limits: bool) -> ShotInfo {
    let tl = cx.tl;
    ShotInfo {
        id: s.id,
        name: cx.item_name(Some(ListItem::Shot(s.id)), &s.name),
        player: tl.and_then(|tl| editor::player_index(tl, s.player)),
        start: s.start.0 as i64,
        end: s.end.0 as i64,
        limits: tl
            .filter(|_| limits)
            .and_then(|tl| editor::shot_bounds(tl, s))
            .map(|b| [i64::from(b.lo), i64::from(b.hi)]),
        fov: s.fov,
        fps: s.fps,
        follow: s.follow.as_ref().map(follow_info),
    }
}

pub fn selection_info(sel: &Selection, doc: &Document) -> SelectionInfo {
    let path = sel.active(doc);
    SelectionInfo {
        path: path.map(|p| p.id),
        key: path
            .and_then(|p| p.keys().get(sel.key?))
            .map(editor::key_tick),
        keys: sel.selected_ticks(doc).into_iter().collect(),
        shot: sel.active_shot(doc).map(|s| s.id),
    }
}

/// The players at the playhead. Names, custom names and SteamIDs only when
/// the user shares them with this add-on.
fn players(cx: &Ctx, tl: &Timeline) -> Vec<PlayerInfo> {
    let tick = cx.playback.tick;
    let me = cx.me();
    let mut poses = Vec::new();
    tl.players_at(tick, &mut poses);
    tl.players
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let index = u16::try_from(i).ok()?;
            let pose = poses.iter().find(|q| q.player == index);
            let alive = pose.is_some_and(|q| q.alive);
            let share = cx.grants.names;
            Some(PlayerInfo {
                index,
                name: share.then(|| clean_name(&p.name)),
                custom_name: p
                    .steamid
                    .filter(|_| share)
                    .and_then(|id| cx.doc.names.get(id))
                    .map(clean_name),
                steamid: p.steamid.filter(|_| share).map(|s| s.to_string()),
                me: me == Some(index),
                bot: p.steamid.is_none(),
                team: pose.and_then(|q| team(q.team)),
                alive,
                eyes: alive
                    .then(|| editor::eye_pose(tl, index, tick, editor::PLAYER_FOV))
                    .flatten()
                    .map(|e| pose_of(&e)),
            })
        })
        .collect()
}

fn wire(id: ListItem) -> Item {
    match id {
        ListItem::Path(id) => Item::Path(id),
        ListItem::Shot(id) => Item::Shot(id),
    }
}

fn demo_info(tl: &Timeline) -> Option<DemoInfo> {
    let (first, last) = tl.tick_range()?;
    Some(DemoInfo {
        map: clean_name(&tl.info.map_name),
        tick_rate: tl.tick_rate().hz(),
        first_tick: first.0,
        last_tick: last.0,
        rounds: tl
            .rounds
            .iter()
            .filter_map(|r| {
                Some(RoundInfo {
                    number: u32::try_from(r.num).ok()?,
                    start: f64::from(r.start_tick.unwrap_or(r.end_tick)),
                    live: live(r),
                    end: f64::from(r.end_tick),
                    winner: team(r.winner),
                })
            })
            .collect(),
    })
}

pub fn status(cx: &Ctx, detail: bool) -> Status {
    let active = cx.sel.active(cx.doc).map(|p| p.id);
    let tick = cx.playback.tick.0;
    Status {
        app_version: cx.facts.app_version.to_string(),
        protocol: PROTOCOL,
        guard: cx.guard(),
        allowed: Allowed {
            names: cx.grants.names,
            steer: cx.grants.allows(Ask::Move),
            edit: cx.grants.allows(Ask::Edit),
        },
        busy: cx.busy.reason().map(str::to_string).or_else(|| {
            cx.facts
                .trial
                .map(|_| "The user is trying out another camera on the selected shot.".into())
        }),
        demo: cx.tl.and_then(demo_info),
        map: cx.facts.map,
        cannot_record: cx.facts.cannot_record.map(str::to_string),
        playhead: tick,
        playing: cx.playback.playing,
        round: cx.tl.and_then(|tl| round_number(tl, tick)),
        view: view_info(cx),
        players: cx.tl.map(|tl| players(cx, tl)).unwrap_or_default(),
        paths: cx
            .doc
            .paths
            .iter()
            .map(|p| path_info(cx, p, detail || active == Some(p.id)))
            .collect(),
        shots: cx
            .doc
            .shots
            .iter()
            .map(|s| shot_info(cx, s, detail))
            .collect(),
        list: cx
            .doc
            .list
            .iter()
            .map(|r| match r {
                AppRow::Path(id) => ListRow::Path(*id),
                AppRow::Shot(id) => ListRow::Shot(*id),
                AppRow::Folder(f) => ListRow::Folder {
                    name: cx.item_name(None, &f.name),
                    items: f.items.iter().copied().map(wire).collect(),
                },
            })
            .collect(),
        selection: selection_info(cx.sel, cx.doc),
        unsaved: cx.facts.unsaved,
        can_undo: cx.history.can_undo_add_on(cx.doc),
        can_redo: cx.history.can_redo_add_on(cx.doc),
        render_size: [cx.doc.render.width, cx.doc.render.height],
        cs2: cx.busy.cs2,
    }
}

fn moved(cx: &Ctx) -> Response {
    let tick = cx.playback.tick.0;
    Response::Moved(Moved {
        guard: cx.guard(),
        playhead: tick,
        round: cx.tl.and_then(|tl| round_number(tl, tick)),
        view: view_info(cx),
    })
}

// ---- steering ----------------------------------------------------------------

/// Where a seek goes.
pub fn seek_target(
    tl: &Timeline,
    tick: Option<f64>,
    round: Option<u32>,
    seconds: Option<f64>,
) -> Result<f64, Refusal> {
    let (first, _) = demo_range(tl)?;
    let hz = tl.tick_rate().hz();
    let finite = |s: f64| {
        if s.is_finite() {
            Ok(s)
        } else {
            bad("seconds", "Seconds must be finite.")
        }
    };
    let t = match (tick, round, seconds) {
        (Some(t), None, None) => t,
        (None, Some(r), s) => {
            let span = tl
                .rounds
                .iter()
                .find(|x| u32::try_from(x.num).ok() == Some(r))
                .ok_or_else(|| {
                    Refusal::coded(K::NotFound, "no_round", format!("There is no round {r}."))
                })?;
            live(span) + finite(s.unwrap_or(0.0))? * hz
        }
        (None, None, Some(s)) => first + finite(s)? * hz,
        _ => {
            return bad(
                "seek",
                "Give exactly one of tick, round (with optional seconds) or seconds.",
            );
        }
    };
    in_demo(tl, t)
}

/// Pose the free camera and show it.
fn camera(
    cx: &mut Ctx,
    pos: Option<[f64; 3]>,
    angles: Option<Angles>,
    look_at: Option<Target>,
    fov: Option<f64>,
) -> Result<(), Refusal> {
    if angles.is_some() && look_at.is_some() {
        return bad("camera", "Give angles or look_at, not both.");
    }
    if pos.is_none() && angles.is_none() && look_at.is_none() && fov.is_none() {
        return bad(
            "camera",
            "Give at least one of pos, angles, look_at or fov.",
        );
    }
    let mut cam = cx.cam.clone();
    if let Some(p) = pos {
        cam.pos = check_pos(p)?;
    }
    if let Some(a) = angles.map(check_angles).transpose()? {
        cam.pitch = check_range(
            "The free camera's pitch",
            a.pitch,
            (-PITCH_LIMIT, PITCH_LIMIT),
        )?;
        cam.yaw = wrap(a.yaw);
        if a.roll != 0.0 {
            return bad("roll", "The free camera can't roll; leave roll at 0.");
        }
    }
    if let Some(f) = fov {
        cam.fov = check_fov(f, FREE_FOV)?;
    }
    if let Some(target) = look_at {
        let target = match target {
            Target::Point(p) => check_pos(p)?,
            Target::Player(p) => {
                let tl = cx.demo()?;
                let p = player_index(tl, p)?;
                editor::eye_pose(tl, p, cx.playback.tick, editor::PLAYER_FOV)
                    .ok_or_else(|| not_alive(p, cx.playback.tick.0))?
                    .pos
            }
        };
        (cam.pitch, cam.yaw) = look_angles(cam.pos, target).ok_or_else(|| {
            Refusal::coded(
                K::Refused,
                "same_point",
                "The camera is already at that point.",
            )
        })?;
    }
    *cx.cam = cam;
    cx.view.set_path(false);
    cx.view.next = CameraMove::Cut;
    Ok(())
}

/// Pitch (positive looks down) and yaw from one point to another; `None`
/// when they are the same point.
fn look_angles(from: [f64; 3], to: [f64; 3]) -> Option<(f64, f64)> {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let flat = d[0].hypot(d[1]);
    (flat.hypot(d[2]) >= 1e-6).then(|| {
        (
            (-d[2].atan2(flat).to_degrees()).clamp(-PITCH_LIMIT, PITCH_LIMIT),
            wrap(d[1].atan2(d[0]).to_degrees()),
        )
    })
}

/// Choose what the viewport looks through.
fn view(cx: &mut Ctx, show: Show) -> Result<(), Refusal> {
    let enter = |playback: &mut Playback, a: Tick, b: Tick| {
        if playback.tick < a || playback.tick > b {
            playback.tick = a;
            playback.playing = false;
        }
    };
    match show {
        Show::Free => cx.view.set_path(false),
        Show::Path(id) => {
            let tl = cx.demo()?;
            let i = path_index(cx.doc, id)?;
            let path = &cx.doc.paths[i];
            evaluator(path, tl)?;
            let range = path.tick_range();
            if cx.sel.path != i || cx.sel.shot.is_some() {
                cx.sel.select_path(i);
            }
            cx.view.set_path(true);
            if let Some((a, b)) = range {
                in_demo(tl, a.0)?;
                enter(cx.playback, a, b);
            }
        }
        Show::Shot(id) => {
            let tl = cx.demo()?;
            let i = shot_index(cx.doc, id)?;
            let (a, b) = (cx.doc.shots[i].start, cx.doc.shots[i].end);
            let player = shot_player(tl, &cx.doc.shots[i])?;
            in_demo(tl, a.0)?;
            cx.sel.select_shot(i);
            cx.view.watch_player(player);
            enter(cx.playback, a, b);
        }
        Show::Player(p) => {
            let p = player_index(cx.demo()?, p)?;
            cx.view.watch_player(p);
        }
    }
    cx.view.next = CameraMove::Cut;
    Ok(())
}

// ---- pictures ------------------------------------------------------------------

/// `n` ticks from `first` to `last`, both included.
pub fn spread(first: f64, last: f64, n: u32) -> Vec<f64> {
    let n = n.max(2);
    (0..n)
        .map(|j| {
            if j + 1 == n {
                last
            } else {
                first + f64::from(j) * (last - first) / f64::from(n - 1)
            }
        })
        .collect()
}

/// Each frame's size in a picture of `frames`: `width` at the render's
/// aspect, or smaller in the same shape so that no picture outgrows what a
/// GPU can draw or the memory it should take. (The render size comes from the
/// project, which can be anybody's.)
pub fn frame_size(width: u32, aspect: f32, frames: usize) -> (u32, u32) {
    let a = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        crate::camera::RENDER_ASPECT
    };
    let (w, h) = (f64::from(width), f64::from(width) / f64::from(a));
    let pixels = w * h * frames.max(1) as f64;
    let fit = (f64::from(MAX_PICTURE_HEIGHT) / h)
        .min((f64::from(MAX_PICTURE_PIXELS) / pixels).sqrt())
        .min(1.0);
    let side = |v: f64| ((v * fit).floor() as u32).clamp(1, MAX_PICTURE_HEIGHT);
    // Unscaled sides round as they always did.
    if fit < 1.0 {
        (side(w), side(h))
    } else {
        (width, (h.round() as u32).max(1))
    }
}

/// One frame through `spec` at `tick`.
fn frame(cx: &Ctx, tl: &Timeline, spec: CameraSpec, tick: f64) -> Result<Frame, Refusal> {
    let t = Tick::new(tick);
    let plain = |pose| Frame {
        tick,
        pose,
        hide: None,
        pov: None,
    };
    Ok(match spec {
        CameraSpec::Current => plain(shown(cx)),
        CameraSpec::Free => plain(free_pose(cx.cam)),
        CameraSpec::Path { path } => {
            let path = &cx.doc.paths[path_index(cx.doc, path)?];
            plain(evaluator(path, tl)?.eval_tick(t).ok_or_else(|| {
                Refusal::coded(
                    K::Refused,
                    "outside_path",
                    format!("Path {} has no camera at tick {}.", path.id, tick.round()),
                )
            })?)
        }
        CameraSpec::Key { path, key } => {
            let path = &cx.doc.paths[path_index(cx.doc, path)?];
            let k = path.keys()[key_index(path, key)?];
            plain(CamPose {
                pos: k.pos,
                rot: k.rot,
                fov: k.fov,
            })
        }
        CameraSpec::Shot { shot } => {
            let s = &cx.doc.shots[shot_index(cx.doc, shot)?];
            shot_frame(cx, tl, s, tick)?
        }
        CameraSpec::Player { player } => {
            let p = player_index(tl, player)?;
            let pose =
                editor::eye_pose(tl, p, t, editor::PLAYER_FOV).ok_or_else(|| not_alive(p, tick))?;
            Frame {
                tick,
                pose,
                hide: Some(p),
                pov: Some(p),
            }
        }
    })
}

fn shot_frame(cx: &Ctx, tl: &Timeline, shot: &PovShot, tick: f64) -> Result<Frame, Refusal> {
    let player = shot_player(tl, shot)?;
    let pose = cx
        .shot_pose(tl, shot, player, Tick::new(tick))
        .ok_or_else(|| not_alive(player, tick))?;
    Ok(Frame {
        tick,
        pose,
        // A follow camera looks at the player, so their body stays.
        hide: (!shot.is_follow()).then_some(player),
        pov: Some(player),
    })
}

/// "Current" as the camera it means now.
fn resolve(cx: &Ctx, spec: CameraSpec) -> CameraSpec {
    match spec {
        CameraSpec::Current => match show(cx) {
            Show::Free => CameraSpec::Free,
            Show::Path(path) => CameraSpec::Path { path },
            Show::Shot(shot) => CameraSpec::Shot { shot },
            Show::Player(player) => CameraSpec::Player { player },
        },
        other => other,
    }
}

/// [`plan`], as if `changes` had been made.
fn drafted(
    cx: &mut Ctx,
    asked: CameraSpec,
    frames: &Frames,
    hud: Option<bool>,
    width: Option<u32>,
    changes: &[Change],
) -> Result<PicturePlan, Refusal> {
    if changes.is_empty() {
        return plan(cx, asked, frames, hud, width, false);
    }
    draft::with(changes, cx, |cx, d| {
        let camera = match asked {
            CameraSpec::Current => d.camera(),
            other => other,
        };
        let p = plan(cx, camera, frames, hud, width, true)?;
        Ok(PicturePlan {
            camera: asked,
            caption: format!("A draft, not in the project. {}", d.words(&p.caption)),
            ..p
        })
    })
}

/// `Captured` when a frame shows a body captured in CS2; no other body is
/// ever drawn falling.
fn bodies_shown(cx: &Ctx, tl: &Timeline, frames: &[Frame], aspect: f64) -> Option<Fall> {
    let bodies = cx.facts.bodies.filter(|_| cx.facts.dead_players)?;
    let walls = cx.facts.wall.and_then(|w| w.geometry()).map(|g| &g.bvh);
    let mut work = cx.work.borrow_mut();
    let shown = frames.iter().any(|f| {
        crate::impact::bodies_at(tl, bodies, f.tick)
            .iter()
            .any(|b| {
                // Out of work, a body counts as shown: better said once too
                // often than one capture passed off as the demo's.
                let m = impact::measure(&f.pose, b, walls, aspect, &mut work);
                work.stopped().is_some()
                    || m.is_some_and(|m| m.in_frame > 0.0 && m.blocked.is_none_or(|b| b < 1.0))
            })
    });
    shown.then_some(Fall::Captured)
}

/// Check a picture and work out every frame.
fn plan(
    cx: &Ctx,
    asked: CameraSpec,
    frames: &Frames,
    hud: Option<bool>,
    width: Option<u32>,
    draft: bool,
) -> Result<PicturePlan, Refusal> {
    let tl = cx.demo()?;
    let spec = resolve(cx, asked);
    let (own_range, visuals, kind, what) = match spec {
        CameraSpec::Path { path } => {
            let p = &cx.doc.paths[path_index(cx.doc, path)?];
            let range = p.tick_range().map(|(a, b)| (a.0, b.0));
            (
                range,
                p.visuals.as_ref(),
                TakeKind::Path,
                format!("Path {path}'s camera"),
            )
        }
        CameraSpec::Key { path, key } => {
            let p = &cx.doc.paths[path_index(cx.doc, path)?];
            let what = format!("The key at tick {key} of path {path}");
            (None, p.visuals.as_ref(), TakeKind::Path, what)
        }
        CameraSpec::Shot { shot } => {
            let s = &cx.doc.shots[shot_index(cx.doc, shot)?];
            let what = if s.is_follow() {
                format!("Follow shot {shot}'s camera")
            } else {
                format!("POV shot {shot}, the player's own eyes")
            };
            // A picture through the camera the user is trying out is of that
            // camera's kind.
            let shown = match cx.facts.trial {
                Some(trial) if asked == CameraSpec::Current => trial,
                _ => s,
            };
            (
                Some((s.start.0, s.end.0)),
                s.visuals.as_ref(),
                shown.take_kind(),
                what,
            )
        }
        CameraSpec::Player { player } => {
            (None, None, TakeKind::Pov, format!("Player {player}'s eyes"))
        }
        CameraSpec::Free | CameraSpec::Current => {
            (None, None, TakeKind::Path, "The free camera".into())
        }
    };
    let count = |n: usize, least: usize| {
        if (least..=MAX_FRAMES as usize).contains(&n) {
            Ok(())
        } else {
            bad("frames", format!("Ask for {least} to {MAX_FRAMES} frames."))
        }
    };
    let ticks = match frames {
        Frames::Playhead => vec![cx.playback.tick.0],
        Frames::At { ticks } => {
            count(ticks.len(), 1)?;
            ticks.clone()
        }
        Frames::Spread { count: n, from, to } => {
            count(*n as usize, 2)?;
            let (from, to) = match (
                from.or(own_range.map(|r| r.0)),
                to.or(own_range.map(|r| r.1)),
            ) {
                (Some(a), Some(b)) if a < b => (a, b),
                (Some(_), Some(_)) => return bad("frames", "from must be before to."),
                _ => {
                    return bad(
                        "frames",
                        "Give from and to: this camera has no range of its own.",
                    );
                }
            };
            spread(from, to, *n)
        }
    };
    // A follow camera is worked out from its shot's start, and a draft's
    // start is the add-on's to choose.
    if let Some((a, b)) = own_range.filter(|_| draft)
        && !ticks.iter().all(|t| (a..=b).contains(t))
    {
        return refuse(
            K::Refused,
            "outside_draft",
            format!(
                "That camera runs from tick {} to {}: ask for frames in there.",
                a.round(),
                b.round()
            ),
        );
    }
    let several = ticks.len() > 1;
    let (default, most) = if several {
        (SHEET_WIDTH, MAX_SHEET_WIDTH)
    } else {
        (MAX_PICTURE_WIDTH, MAX_PICTURE_WIDTH)
    };
    let width = width.unwrap_or(default);
    if !(MIN_WIDTH..=most).contains(&width) {
        return bad(
            "width",
            format!("The width must be from {MIN_WIDTH} to {most} pixels."),
        );
    }
    let size = &cx.doc.render;
    if sightline_hlae::cmdline::window_size_problem(size.width, size.height).is_some() {
        return refuse(
            K::Refused,
            "render_size",
            "The project's render size isn't one Sightline can record or draw.",
        );
    }
    let (width, height) = frame_size(width, size.aspect(), ticks.len());
    let trying = asked == CameraSpec::Current && cx.facts.trial.is_some();
    let list = ticks
        .iter()
        .map(|&t| {
            let t = in_demo(tl, t)?;
            match cx.facts.trial {
                Some(trial) if trying && matches!(spec, CameraSpec::Shot { .. }) => {
                    shot_frame(cx, tl, trial, t)
                }
                _ => frame(cx, tl, spec, t),
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    let hud = hud
        .unwrap_or(!several)
        .then(|| cx.doc.render.visuals_of(visuals, kind).into_owned());
    let when = if several {
        format!(
            "{} frames, ticks {} to {}, left to right then down",
            ticks.len(),
            ticks[0].round(),
            ticks[ticks.len() - 1].round()
        )
    } else {
        format!("tick {}", ticks[0].round())
    };
    let trying = if trying {
        " (a camera the user is trying out)"
    } else {
        ""
    };
    let hud_note = if hud.is_some() {
        "with an approximate HUD"
    } else {
        "without a HUD"
    };
    let grid = match cx.facts.map {
        MapState::Ready => "",
        _ => "; no map is loaded, so there are no walls or floors",
    };
    let fall = bodies_shown(cx, tl, &list, f64::from(size.aspect()));
    let body = match fall {
        Some(_) => " The body after the kill was captured once in CS2.",
        None => "",
    };
    Ok(PicturePlan {
        frames: list,
        width,
        height,
        hud,
        camera: asked,
        draft,
        guard: cx.guard(),
        caption: format!(
            "{what}{trying}, {when}. Sightline's 3D recreation, {hud_note}{grid}.{body}"
        ),
        fall,
        restore: (cx.playback.tick.0, cx.playback.playing),
        restore_view: (cx.view.pose, cx.view.follow),
    })
}
