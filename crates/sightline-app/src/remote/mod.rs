//! The add-on channel (research §28): a local socket an installed add-on
//! uses to see and steer Sightline. It is open only while such an add-on is
//! on (Settings > Add-ons). Threat model: research §28.5.
//!
//! - `channel`: the listener, the hello and the request queue (no Bevy).
//! - `discovery`: the `<pid>.json` file that tells an add-on where to
//!   connect.
//! - `dispatch`: the checks (grants, busy, guard) and every request, without
//!   Bevy; `edit` changes paths and shots, `moments` searches the demo and
//!   `review` measures a path or a shot.
//! - `activity`: what add-ons changed, by request, and Undo all; `held`:
//!   what they tried while it was off.
//! - `shoot` and `picture`: offscreen pictures and contact sheets.
//! - `live`: the add-ons that may connect, which the page keeps.
//! - `text`: base64, hex and the cleaning of names shown in the UI.
//! - `trust`: which installed add-on is connected, and what it may do.
//!
//! The token never leaves the discovery file: it isn't logged, shown, put
//! in a toast or sent in a reply (T2). Replies carry no paths (T7).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bevy::app::AppExit;
use bevy::ecs::message::Messages;
use bevy::ecs::schedule::ScheduleConfigs;
use bevy::ecs::system::{ScheduleSystem, SystemParam};
use bevy::prelude::*;
use bevy_egui::egui;
use bevy_egui::input::EguiWantsInput;
use sightline_core::bvh::Budget;
use sightline_core::impact::REQUEST_WORK;
use sightline_demo::highlights::Moment;
use sightline_remote::{
    Access, Discovery, MapState, Outcome, PROTOCOL, Refusal, Request, Response, switch,
};

use crate::bodies::{CaptureJob, DemoBodies};
use crate::camera::{FlyCam, PathView};
use crate::demo::{DemoStatus, DemoTimeline};
use crate::editor::{Clipboard, Invoke, ProjectState, Selection};
use crate::files::{AppCommand, FileDialogs, UnsavedGuard};
use crate::follow_aim::FollowAims;
use crate::look_test::LookTests;
use crate::menu::{SettingsPage, Toasts, Windows};
use crate::playback::Playback;
use crate::preview::Preview;
use crate::project::{Document, History};
use crate::record::{ExportCampath, Recorder, RenderAsk, StartRender};
use crate::scene::MapStatus;
use crate::settings::UserSettingsFile;
use crate::wall_check::WallCheck;
use crate::widgets::{self, Dot};

pub mod activity;
// The listener's diagnostics (`live`, `panics`, `failed_hellos`) are read by
// its own tests only so far.
#[allow(dead_code)]
pub mod channel;
pub mod discovery;
pub mod dispatch;
mod draft;
pub mod edit;
pub mod held;
pub mod live;
pub mod moments;
pub mod picture;
pub mod review;
pub mod shoot;
#[cfg(test)]
mod tests;
pub mod text;
mod track;
pub mod trust;

use activity::Activity;
use channel::{Channel, Jobs, Limits};
use dispatch::{Busy, Ctx, Facts, Own, Session, Step};
use held::Held;
use live::Programs;
pub use shoot::RemoteCamera;
use shoot::Shooter;
use sightline_addons::live::{Ask, LiveStatus};
use trust::Grants;

/// The add-ons that may connect, kept by Settings > Add-ons.
#[derive(Resource, Clone)]
pub struct RemotePrograms(pub Arc<dyn Programs>);

/// The player a picture looks out of, hidden like Player view hides them.
#[derive(Resource, Default)]
pub struct RemoteHide(pub Option<u16>);

/// The add-on session the document guards belong to, and what is worked out
/// once for it.
#[derive(Resource, Default)]
pub struct RemoteSession {
    pub session: Session,
    own: Own,
    /// Counts loaded demos, so another demo is another session.
    demos: usize,
    moments: OnceLock<Vec<Moment>>,
    /// Add-ons' own, so their drafts can't push the user's shots out of the
    /// ones the views share.
    aims: FollowAims,
    /// No request is taken before this ([`rest`]).
    rest_until: Option<Instant>,
}

/// The listener while it runs.
#[derive(Resource, Default)]
pub struct Remote {
    channel: Option<Channel>,
    /// A `Mutex` only because resources must be `Sync`.
    jobs: Option<Mutex<Jobs>>,
    /// The discovery file this process wrote.
    file: Option<PathBuf>,
    /// Why it isn't listening (no paths, no token).
    error: Option<&'static str>,
    /// Whether it should listen, as last seen, so a failed start isn't
    /// retried each frame.
    wanted: bool,
    /// Who was connected last, and until when: an add-on lets go of its
    /// connection a few seconds after each request.
    last: Option<(String, Instant)>,
}

impl Remote {
    fn stop(&mut self) {
        self.jobs = None;
        self.last = None;
        if let Some(mut c) = self.channel.take() {
            c.stop();
        }
        if let Some(f) = self.file.take() {
            let _ = discovery::remove(&f);
        }
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the status chip, the settings page and the player menu show, and
/// what they ask for. Shared with egui code that has no Bevy access.
#[derive(Clone, Debug)]
struct Shown {
    listening: bool,
    /// The connected add-on's name.
    client: Option<String>,
    /// Nobody is connected: who was last, and how long ago.
    last: Option<(String, Duration)>,
    error: Option<&'static str>,
    disconnect: bool,
    /// The SteamID64 of "This is me".
    me: Option<u64>,
    /// "This is me" was clicked: the new value.
    set_me: Option<Option<u64>>,
    /// What add-ons changed, newest request first; `None` for nothing.
    log: Option<Arc<Vec<activity::ShownGroup>>>,
    /// Older requests aren't in it any more.
    log_dropped: bool,
    /// "Undo all" was clicked on this request, showing this many edits.
    undo_all: Option<(u64, usize)>,
    /// "Clear list" was clicked, showing these requests with this many edits.
    clear_log: Option<Vec<(u64, usize)>>,
    /// The switches that are off for the add-on connected now.
    off: Vec<&'static str>,
    /// What add-ons tried while it was off.
    held: Vec<held::Item>,
    dismiss: bool,
    open_settings: bool,
    /// The chip's "Try again".
    retry: bool,
}

static SHOWN: Mutex<Shown> = Mutex::new(Shown {
    listening: false,
    client: None,
    last: None,
    error: None,
    disconnect: false,
    me: None,
    set_me: None,
    log: None,
    log_dropped: false,
    undo_all: None,
    clear_log: None,
    off: Vec::new(),
    held: Vec::new(),
    dismiss: false,
    open_settings: false,
    retry: false,
});

fn with_shown<T>(f: impl FnOnce(&mut Shown) -> T) -> T {
    f(&mut SHOWN.lock().unwrap_or_else(|e| e.into_inner()))
}

fn shown() -> Shown {
    with_shown(|s| s.clone())
}

/// The add-on channel. Off for `--screenshot` and headless renders.
pub struct RemotePlugin {
    pub enabled: bool,
    pub programs: RemotePrograms,
}

impl Plugin for RemotePlugin {
    fn build(&self, app: &mut App) {
        if !self.enabled {
            return;
        }
        crate::capture::track_pipelines(app);
        app.insert_resource(self.programs.clone())
            .init_resource::<Remote>()
            .init_resource::<RemoteHide>()
            .init_resource::<RemoteSession>()
            .init_resource::<Activity>()
            .init_resource::<Held>()
            .add_systems(shoot::PictureHud, shoot::hud)
            .add_systems(Startup, shoot::setup)
            .add_systems(PreUpdate, shoot::interrupt.after(bevy::input::InputSystems))
            .add_systems(
                Update,
                steps()
                    .after(crate::editor::settle_history)
                    // A picture puts back the view this left for the playhead.
                    .after(crate::editor::update_path_view)
                    // A render takes the project as it was at the user's click.
                    .after(crate::record::start_render),
            )
            .add_systems(Last, remove_on_exit);
    }
}

/// What the channel does each frame, in order: a switch turned off or an
/// "Undo all" counts before the next request is read.
fn steps() -> ScheduleConfigs<ScheduleSystem> {
    (lifecycle, undo_all, take_job, shoot::run).chain()
}

/// Listen while a live add-on is on, end the connection of one that went, and
/// keep what the UI shows current.
fn lifecycle(
    mut remote: ResMut<Remote>,
    programs: Res<RemotePrograms>,
    mut file: ResMut<UserSettingsFile>,
    mut toasts: ResMut<Toasts>,
    mut held: ResMut<Held>,
    mut windows: ResMut<Windows>,
) {
    if with_shown(|s| std::mem::take(&mut s.open_settings)) {
        windows.open_settings(SettingsPage::Addons);
    }
    if with_shown(|s| std::mem::take(&mut s.dismiss)) {
        held.dismiss();
    }
    if let Some(me) = with_shown(|s| s.set_me.take())
        && file.settings.me != me
    {
        file.settings.me = me;
        if let Err(e) = file.save() {
            toasts.push(format!("Settings not saved: {e:#}"), true);
        }
    }
    let live = programs.0.now();
    held.follow(&live);
    // Both are asked, so that neither click waits for a later error.
    let retry = with_shown(|s| std::mem::take(&mut s.retry)) | programs.0.take_retry();
    // Also while an add-on is still being checked: its assistant hears "try
    // again" rather than that nobody is there.
    let want = !live.programs.is_empty() || !live.unchecked.is_empty();
    if want != remote.wanted || (retry && want && remote.channel.is_none()) {
        remote.wanted = want;
        remote.error = None;
        if want {
            start(&mut remote, &programs);
        } else {
            remote.stop();
        }
    }
    if remote.channel.as_ref().is_some_and(Channel::failed) {
        remote.stop();
        remote.error = Some("The add-on channel stopped.");
    }
    let mut status = LiveStatus {
        held: (held.items().iter())
            .map(|i| (i.install.clone(), i.ask))
            .collect(),
        error: remote.error.map(Into::into),
        ..LiveStatus::default()
    };
    // Named by what was installed, never by what it said it was.
    let mut client = None;
    let mut off = Vec::new();
    if let Some(c) = &remote.channel {
        if let Some(info) = c.client() {
            match trust::find(&live, &info.who) {
                Ok(p) => {
                    client = Some(text::clean_name(&p.name));
                    off = switches_off(trust::grants(p));
                    status.connected = Some(p.install.clone());
                }
                // Removed, switched off or updated, or a withdrawn copy runs.
                Err(_) => c.disconnect(),
            }
        }
        if with_shown(|s| std::mem::take(&mut s.disconnect)) {
            c.disconnect();
        }
        let here = |i: &String| live.programs.iter().any(|p| p.install == *i);
        let turned = c.turned();
        status.restart = turned.restart.into_iter().filter(here).collect();
        status.changed = turned.changed.into_iter().filter(here).collect();
    }
    if let Some(c) = &client {
        remote.last = Some((c.clone(), Instant::now()));
    }
    programs.0.report(status);
    with_shown(|s| {
        s.last = match (&client, &remote.last) {
            (None, Some((who, when))) => Some((who.clone(), when.elapsed())),
            _ => None,
        };
        s.listening = remote.channel.is_some();
        s.error = remote.error;
        s.client = client;
        s.off = off;
        if s.held != held.items() {
            s.held = held.items().to_vec();
        }
        s.me = file.settings.me;
    });
}

/// Do an "Undo all" the user clicked, and keep the list of changes the chip
/// shows current.
fn undo_all(
    mut log: ResMut<Activity>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
    mut history: ResMut<History>,
    mut toasts: ResMut<Toasts>,
    demo: Option<Res<DemoTimeline>>,
    mut last: Local<Option<(u64, u64, u64)>>,
) {
    if demo.is_some_and(|d| d.is_changed()) {
        log.end_request();
    }
    if let Some(seen) = with_shown(|s| s.clear_log.take()) {
        log.clear(&seen);
    }
    if let Some(clicked) = with_shown(|s| s.undo_all.take()) {
        let (mut d, mut s) = (doc.clone(), sel.clone());
        match log.undo_all(clicked, &mut d, &mut s, &mut history) {
            Ok(()) => {
                doc.set_if_neq(d);
                sel.set_if_neq(s);
            }
            Err(why) => toasts.push(why, true),
        }
    }
    log.follow(&history);
    let now = Some((log.version(), history.epoch(), history.revision()));
    if *last != now && history.settled(&doc) {
        *last = now;
        let groups = log.shown(&doc);
        with_shown(|s| {
            s.log = (!groups.is_empty()).then(|| Arc::new(groups));
            s.log_dropped = log.dropped();
        });
    }
}

/// The switches `granted` has off.
fn switches_off(granted: Grants) -> Vec<&'static str> {
    [
        (switch::STEER, granted.allows(Ask::Move)),
        (switch::EDIT, granted.allows(Ask::Edit)),
        (switch::NAMES, granted.names),
    ]
    .into_iter()
    .filter_map(|(name, on)| (!on).then_some(name))
    .collect()
}

fn start(remote: &mut Remote, programs: &RemotePrograms) {
    let Some(dir) = discovery::dir() else {
        remote.error = Some("LOCALAPPDATA isn't set, so add-ons can't find Sightline.");
        return;
    };
    let pid = std::process::id();
    discovery::clean_stale(&dir, pid, discovery::process_alive);
    let version = env!("CARGO_PKG_VERSION");
    let (channel, jobs) = match Channel::start(Limits::default(), version, programs.0.clone()) {
        Ok(c) => c,
        Err(e) => {
            warn!("add-on channel didn't start: {}", e.kind());
            remote.error = Some("The add-on channel couldn't start.");
            return;
        }
    };
    let record = Discovery {
        pid,
        port: channel.port(),
        token: channel.token().clone(),
        protocol: PROTOCOL,
        app_version: version.to_string(),
    };
    match discovery::write(&dir, &record) {
        Ok(file) => {
            info!("add-on channel listening");
            remote.file = Some(file);
            remote.channel = Some(channel);
            remote.jobs = Some(Mutex::new(jobs));
        }
        Err(e) => {
            warn!("add-on discovery file not written: {}", e.kind());
            remote.error = Some("Sightline couldn't write the file add-ons connect with.");
        }
    }
}

fn remove_on_exit(mut exit: MessageReader<AppExit>, mut remote: ResMut<Remote>) {
    if exit.read().next().is_some() {
        remote.stop();
    }
}

/// What makes Sightline busy for an add-on (research §28.5 T4), and what it
/// knows besides the project.
#[derive(SystemParam)]
struct Around<'w> {
    hands: shoot::Hands<'w>,
    egui: Res<'w, EguiWantsInput>,
    asking: Asking<'w>,
    clicks: Clicks<'w>,
    status: Res<'w, DemoStatus>,
    recorder: Res<'w, Recorder>,
    tests: Res<'w, LookTests>,
    capture: Res<'w, CaptureJob>,
    preview: ResMut<'w, Preview>,
    list: Res<'w, crate::ui::schedule::Sequence>,
    project: Res<'w, ProjectState>,
    demo: Option<Res<'w, DemoTimeline>>,
    map: Res<'w, MapStatus>,
    bodies: Res<'w, DemoBodies>,
    scene: Res<'w, crate::scene::SceneView>,
    settings: Res<'w, UserSettingsFile>,
    programs: Res<'w, RemotePrograms>,
}

/// What Sightline may be asking the user: a modal or a file dialog.
#[derive(SystemParam)]
struct Asking<'w> {
    unsaved: Res<'w, UnsavedGuard>,
    clipboard: Res<'w, Clipboard>,
    dialogs: Res<'w, FileDialogs>,
    render: Res<'w, RenderAsk>,
}

impl Asking<'_> {
    fn prompt(&self) -> bool {
        self.unsaved.asks() || self.clipboard.pending.is_some() || self.render.0.is_some()
    }
}

/// What the user clicked and Sightline may not have acted on yet. A message
/// stays here a frame or two after it was read, which only makes an add-on
/// wait that much longer.
#[derive(SystemParam)]
struct Clicks<'w> {
    render: Res<'w, Messages<StartRender>>,
    export: Res<'w, Messages<ExportCampath>>,
    command: Res<'w, Messages<AppCommand>>,
    invoked: Res<'w, Messages<Invoke>>,
    renderers: Res<'w, crate::renderer::Renderers>,
}

impl Clicks<'_> {
    fn waiting(&self) -> bool {
        !(self.render.is_empty()
            && self.export.is_empty()
            && self.command.is_empty()
            && self.invoked.is_empty())
            || self.renderers.clicked()
    }
}

impl Around<'_> {
    /// Locks the bodies for a moment, so not while they are locked.
    fn busy(&self, settled: bool) -> Busy {
        Busy {
            pointer: self.hands.busy(),
            typing: self.egui.wants_any_keyboard_input(),
            prompt: self.asking.prompt() || self.project.question.is_some(),
            dialog: self.asking.dialogs.busy(),
            loading: self.status.is_loading(),
            unsettled: !settled,
            rendering: self.recorder.busy() || self.tests.working() || self.capture.running(),
            clicked: self.clicks.waiting() || self.bodies.requested() || self.list.ask.is_some(),
            cs2: self.preview.for_add_ons(),
            relaunching: self.preview.replaying(),
            reviewing: self.list.playing(),
        }
    }

    fn map(&self) -> MapState {
        match &*self.map {
            MapStatus::NoDemo => MapState::None,
            MapStatus::Loading { .. } => MapState::Loading,
            MapStatus::Loaded { .. } => MapState::Ready,
            MapStatus::NotConfigured | MapStatus::NotFound { .. } | MapStatus::Failed { .. } => {
                MapState::Missing
            }
        }
    }
}

/// What a request may change.
#[derive(SystemParam)]
struct Editable<'w, 's> {
    doc: ResMut<'w, Document>,
    sel: ResMut<'w, Selection>,
    history: ResMut<'w, History>,
    playback: ResMut<'w, Playback>,
    view: ResMut<'w, PathView>,
    cams: Query<'w, 's, &'static mut FlyCam>,
}

fn fresh_id() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        // Only tells sessions apart; the token is what keeps others out.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = t.to_le_bytes();
    }
    text::hex(&bytes)
}

/// How long the app has to itself after a request that took `took`. A slow
/// one can be sent again and again; this keeps most of the app's time for the
/// user however many are waiting: four fifths, or 2 s after one so slow that
/// this would keep the add-on waiting for long.
fn rest(took: Duration) -> Duration {
    const NOTICED: Duration = Duration::from_millis(4);
    if took < NOTICED {
        Duration::ZERO
    } else {
        (took * 4).min(Duration::from_secs(2))
    }
}

/// The work one request may cost. The search for an impact shot's camera runs
/// in the app's frame. Drafts ask for it too, without any switch, so what only
/// looks gets a quarter: enough for eight shots at least, where one that
/// changes the project has room for 32.
fn work(access: Access) -> u64 {
    match access {
        Access::Edit => REQUEST_WORK,
        _ => REQUEST_WORK / 4,
    }
}

/// Take one request a frame and do it (none while a picture is drawn).
#[allow(clippy::too_many_arguments)] // Bevy system parameters
fn take_job(
    remote: Res<Remote>,
    mut shooter: ResMut<Shooter>,
    mut session: ResMut<RemoteSession>,
    mut around: Around,
    mut ed: Editable,
    mut wall: ResMut<WallCheck>,
    mut log: ResMut<Activity>,
    (mut held, mut toasts): (ResMut<Held>, ResMut<Toasts>),
) {
    let session = &mut *session;
    if around.demo.as_ref().is_some_and(|d| d.is_changed()) {
        session.demos += 1;
        session.aims.clear();
    }
    if session
        .session
        .refresh(&ed.history, session.demos, fresh_id)
    {
        session.moments = OnceLock::new();
        debug!("add-on session renewed");
    }
    if shooter.busy() || session.rest_until.is_some_and(|t| Instant::now() < t) {
        return;
    }
    let next = remote
        .jobs
        .as_ref()
        .and_then(|j| j.lock().ok().and_then(|j| j.try_next()));
    let Some(job) = next.and_then(channel::Job::take) else {
        return;
    };
    let began = Instant::now();
    // The add-on may have gone since it sent this, and its switches count as
    // they stand now.
    let live = around.programs.0.now();
    let program = match trust::find(&live, &job.who) {
        Ok(p) => p,
        Err(shut) => return job.finish(Outcome::Err(shut.refusal())),
    };
    let grants = trust::grants(program);
    (session.own).follow(&ed.history, &program.install);
    // Work on copies and write back only what changed, so change detection
    // fires only for real changes.
    let mut doc = ed.doc.clone();
    let mut sel = ed.sel.clone();
    let mut playback = ed.playback.clone();
    let mut view = ed.view.clone();
    let cam_now = ed.cams.iter().next().cloned();
    let mut cam = cam_now.clone().unwrap_or_default();
    let revision = ed.history.revision();
    let busy = around.busy(ed.history.settled(&ed.doc));
    let bodies = around.bodies.lock();
    let (step, want_geometry, shown) = {
        let mut cx = Ctx {
            tl: around.demo.as_ref().map(|d| d.0.as_ref()),
            doc: &mut doc,
            sel: &mut sel,
            playback: &mut playback,
            cam: &mut cam,
            view: &mut view,
            grants,
            session: &session.session,
            own: &mut session.own,
            busy,
            facts: Facts {
                app_version: env!("CARGO_PKG_VERSION"),
                unsaved: around.project.is_dirty(&ed.doc),
                map: around.map(),
                cannot_record: around.status.recording_refusal(),
                me: around.settings.settings.me,
                trial: around
                    .project
                    .trial
                    .as_ref()
                    .and_then(|t| t.current(&ed.sel, &ed.doc)),
                bodies: Some(&bodies.bodies),
                dead_players: around.scene.dead_players,
                wall: Some(&wall),
            },
            history: ed.history.bypass_change_detection(),
            moments: &session.moments,
            aims: (&mut session.aims).into(),
            work: Budget::new(work(job.request.access()), None).into(),
            want_geometry: false,
            on_air: around.preview.on_air(
                around.project.generation,
                around.demo.as_deref(),
                &around.settings.settings.preview,
            ),
            shown: None,
        };
        let step = dispatch::apply(&job.request, job.guard.as_ref(), &mut cx);
        (step, cx.want_geometry, cx.shown)
    };
    drop(bodies);
    if want_geometry {
        wall.want_geometry();
    }
    if let Step::Reply(Err(r)) = &step
        && let Some(new) = held.note(program, job.request.access(), r)
    {
        toasts.push(format!("{} {}", new.tried(), new.how()), true);
    }
    if let Step::Reply(Err(r)) = &step
        && let Some(what) = held::cs2_blocked(
            &job.request,
            r,
            shown.and_then(|id| crate::preview::name_of(&ed.doc, id)),
        )
    {
        let (add_on, name) = (&program.install, &program.name);
        around.preview.note_blocked(add_on, name, what, shown);
    }
    if let (Request::Edit { request, .. }, Step::Reply(Ok(_))) = (&job.request, &step) {
        let words = request.as_deref().map(str::trim);
        let who = text::clean_name(&program.name);
        log.follow(&ed.history);
        log.record(&who, &program.install, words, &ed.doc, &doc);
    }
    match step {
        Step::Reply(r) => job.finish(outcome(r)),
        Step::Picture(plan) => shooter.start(*plan, job),
    }
    if ed.history.revision() != revision {
        ed.history.set_changed();
    }
    ed.doc.set_if_neq(doc);
    ed.sel.set_if_neq(sel);
    ed.playback.set_if_neq(playback);
    ed.view.set_if_neq(view);
    if cam_now.is_some_and(|c| c != cam)
        && let Some(mut c) = ed.cams.iter_mut().next()
    {
        *c = cam;
    }
    let took = began.elapsed();
    session.rest_until = Some(Instant::now() + rest(took));
}

fn outcome(r: Result<Response, Refusal>) -> Outcome {
    r.map_or_else(Outcome::Err, Outcome::Ok)
}

// ---- the UI ------------------------------------------------------------------

/// The status chip (in the status bar, while add-ons are on).
pub fn chip(ui: &mut egui::Ui) {
    let s = shown();
    if !s.listening && s.error.is_none() && s.log.is_none() {
        return;
    }
    let (text, dot) = match (&s.client, s.error) {
        _ if !s.listening && s.error.is_none() => ("Add-on changes", Dot::Off),
        (_, None) if s.held.iter().any(|h| !h.dismissed) => ("Add-on needs permission", Dot::Warn),
        (_, Some(_)) => ("Add-ons: error", Dot::Error),
        (Some(_), None) => ("Add-on connected", Dot::Ok),
        (None, None) => ("Add-ons on", Dot::Off),
    };
    widgets::chip_popover(ui, "remote", text, dot, false, |ui| {
        still_under_the_pointer(ui, s, popover);
    });
}

/// What the popover showed, and where.
#[derive(Clone)]
struct Steady {
    shown: Shown,
    rect: egui::Rect,
    pass: u64,
}

/// Draw `add` with `live`, or with what it showed before while the pointer
/// is over it: a line an add-on adds must not move another button under a
/// click. A click brings it up to date.
fn still_under_the_pointer(
    ui: &mut egui::Ui,
    live: Shown,
    add: impl FnOnce(&mut egui::Ui, &Shown),
) {
    let id = egui::Id::new("remote-steady");
    let pass = ui.ctx().cumulative_pass_nr();
    let (at, clicked) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.any_click()));
    let kept: Option<Steady> = ui.data(|d| d.get_temp(id));
    let kept = kept.filter(|k| {
        // Open since the last pass, not from the last time it was.
        k.pass + 1 >= pass && at.is_some_and(|p| k.rect.contains(p))
    });
    let shown = kept.map_or(live, |k| k.shown);
    add(ui, &shown);
    let next = Steady {
        shown,
        rect: ui.min_rect().expand(12.0),
        pass,
    };
    ui.data_mut(|d| {
        if clicked {
            d.remove::<Steady>(id);
        } else {
            d.insert_temp(id, next);
        }
    });
}

fn popover(ui: &mut egui::Ui, s: &Shown) {
    held_back(ui, &s.held);
    if let Some(e) = s.error {
        ui.label(e);
        if ui.button("Try again").clicked() {
            with_shown(|s| s.retry = true);
        }
    } else if let Some(name) = &s.client {
        ui.label(format!("{} is connected.", text::the_add_on(name)));
        if s.off.is_empty() {
            ui.weak("It can look, move the view, make changes and see names.");
        } else {
            ui.weak(format!("It can look. Off: {}.", s.off.join(", ")));
        }
        ui.horizontal(|ui| {
            to_the_switches(ui);
            if ui.button("Disconnect").clicked() {
                with_shown(|s| s.disconnect = true);
            }
        });
    } else if s.listening {
        match &s.last {
            Some((who, ago)) => {
                let who = text::the_add_on(who);
                ui.label(format!("{who} was last connected {}.", fmt_ago(*ago)));
            }
            None => {
                ui.label("Waiting for an add-on to connect.");
            }
        }
        to_the_switches(ui);
    }
    if let Some(log) = &s.log {
        changes(ui, log, s.log_dropped);
    }
}

/// The way to what an add-on may do, from wherever it is talked about.
fn to_the_switches(ui: &mut egui::Ui) {
    if ui.button("What add-ons may do…").clicked() {
        with_shown(|s| s.open_settings = true);
        ui.close();
    }
}

/// What add-ons tried and may not do, and where to allow it.
fn held_back(ui: &mut egui::Ui, held: &[held::Item]) {
    let mut any = false;
    for h in held.iter().filter(|h| !h.dismissed) {
        any = true;
        ui.label(h.tried());
        ui.weak(h.how());
    }
    if any {
        ui.horizontal(|ui| {
            if ui.button("Open Settings > Add-ons").clicked() {
                with_shown(|s| s.open_settings = true);
                ui.close();
            }
            if ui.button("Dismiss").clicked() {
                with_shown(|s| s.dismiss = true);
            }
        });
        ui.separator();
    }
}

/// Lines shown for one request.
const MAX_LINES: usize = 50;

/// What add-ons changed, by request, each with its Undo all.
fn changes(ui: &mut egui::Ui, log: &[activity::ShownGroup], dropped: bool) {
    use activity::Undo;
    egui::ScrollArea::vertical()
        .max_height(320.0)
        .show(ui, |ui| {
            for g in log {
                ui.separator();
                // The words are the add-on's, so they are never shown as
                // Sightline's own.
                let who = text::the_add_on(&g.who);
                ui.label(match &g.request {
                    Some(words) => format!("{who}, for “{}”", text::inner_quotes(words)),
                    None => who,
                });
                for l in g.lines.iter().take(MAX_LINES) {
                    let text = egui::RichText::new(&l.text);
                    ui.label(if l.undone {
                        text.weak().strikethrough()
                    } else {
                        text
                    });
                }
                if g.lines.len() > MAX_LINES {
                    ui.weak(format!("and {} more changes", g.lines.len() - MAX_LINES));
                }
                let button = egui::Button::new("Undo all");
                match &g.undo {
                    Undo::Can => {
                        if ui.add(button).clicked() {
                            with_shown(|s| s.undo_all = Some((g.id, g.edits)));
                        }
                    }
                    Undo::Done => {
                        ui.weak("Undone");
                    }
                    Undo::Cant(why) => {
                        ui.add_enabled(false, button);
                        ui.weak(why);
                    }
                }
            }
            if dropped {
                ui.separator();
                ui.weak("Older requests aren't kept, so Undo all can't undo them.");
            }
        });
    ui.separator();
    if ui.button("Clear list").clicked() {
        let seen = log.iter().map(|g| (g.id, g.edits)).collect();
        with_shown(|s| s.clear_log = Some(seen));
    }
    ui.weak("Keeps the changes and gives up Undo all for them.");
}

fn fmt_ago(ago: Duration) -> String {
    match ago.as_secs() {
        s @ 0..60 => format!("{s} s ago"),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

/// "This is me" in a player's menu: whose plays an add-on means by "mine".
/// Kept in this computer's settings, never in a project. Only while a live
/// add-on is on: nothing else uses it.
pub fn me_button(ui: &mut egui::Ui, steamid: Option<u64>) {
    if !shown().listening {
        return;
    }
    let Some(id) = steamid else {
        ui.add_enabled(false, egui::Button::new("This is me"))
            .on_disabled_hover_text("Bots have no SteamID to remember.");
        return;
    };
    let mine = shown().me == Some(id);
    let text = if mine { "This isn't me" } else { "This is me" };
    if ui
        .button(text)
        .on_hover_text("Lets an add-on find \"my\" plays in any demo. Saved on this computer only.")
        .clicked()
    {
        with_shown(|s| s.set_me = Some((!mine).then_some(id)));
        ui.close();
    }
}

#[cfg(test)]
mod own_tests {
    use sightline_core::{CameraPath, PovShot, Tick};

    use sightline_addons::live::LiveProgram;

    use super::live::{TestList, test_program};
    use super::*;
    use crate::demo::AppConfig;

    /// The list of the add-ons that may connect, as a test changes it.
    #[derive(Resource)]
    struct List(Arc<TestList>);

    /// The one add-on of [`ready`].
    fn add_on(app: &App, f: impl FnOnce(&mut LiveProgram)) {
        let list = &app.world().resource::<List>().0;
        list.set(|l| f(&mut l.programs[0]));
    }

    /// However slow requests are and however many wait, most of the time is
    /// the user's.
    #[test]
    fn slow_requests_wait_for_the_app() {
        let ms = Duration::from_millis;
        assert_eq!(rest(ms(1)), Duration::ZERO);
        assert_eq!(rest(ms(50)), ms(200));
        assert_eq!(rest(ms(400)), ms(1600));
        assert_eq!(rest(ms(60_000)), ms(2000), "but never for long");
    }

    /// The systems' parameters resolve and run together (no conflicts, no
    /// missing resources), with add-ons off so nothing listens or writes.
    #[test]
    fn systems_run_headless() {
        let mut app = headless();
        app.add_systems(Startup, shoot::setup)
            .add_systems(PreUpdate, shoot::interrupt)
            .add_systems(Update, steps())
            .add_systems(Last, remove_on_exit);
        app.update();
        app.update();
        let w = app.world();
        assert!(w.resource::<Remote>().channel.is_none());
        assert!(!w.resource::<Shooter>().busy());
        assert!(!w.resource::<RemoteSession>().session.id.is_empty());
    }

    /// An app with what the add-on systems read, and no window or GPU.
    fn headless() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<bevy::window::RequestRedraw>()
            .insert_resource(Assets::<Image>::default())
            .insert_resource(UserSettingsFile::load(None))
            .insert_resource(RemotePrograms(TestList::new(vec![])))
            .add_message::<bevy::input::mouse::MouseWheel>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<RenderAsk>()
            .init_resource::<Preview>()
            .init_resource::<crate::ui::schedule::Sequence>()
            .init_resource::<EguiWantsInput>()
            .init_resource::<UnsavedGuard>()
            .init_resource::<Clipboard>()
            .init_resource::<FileDialogs>()
            .init_resource::<DemoStatus>()
            .init_resource::<Recorder>()
            .init_resource::<LookTests>()
            .insert_resource(crate::renderer::tests::idle())
            .init_resource::<CaptureJob>()
            .init_resource::<DemoBodies>()
            .insert_resource(WallCheck::new(true))
            .init_resource::<ProjectState>()
            .init_resource::<Document>()
            .init_resource::<Selection>()
            .init_resource::<History>()
            .init_resource::<Playback>()
            .init_resource::<PathView>()
            .init_resource::<MapStatus>()
            .init_resource::<crate::scene::SceneView>()
            .init_resource::<crate::map_textures::MapTextures>()
            .init_resource::<crate::model_textures::ModelTextures>()
            .init_resource::<Toasts>()
            .init_resource::<Windows>()
            .init_resource::<Remote>()
            .init_resource::<RemoteHide>()
            .init_resource::<RemoteSession>()
            .init_resource::<Activity>()
            .init_resource::<Held>()
            .add_message::<StartRender>()
            .add_message::<ExportCampath>()
            .add_message::<AppCommand>()
            .add_message::<Invoke>();
        app
    }

    // ---- between a click and the job it starts (research §28.5 T4) --------------

    /// What a job would take: the project, the selection and the playhead.
    type Taken = (Vec<CameraPath>, Vec<PovShot>, Selection, Tick);

    fn take(doc: &Document, sel: &Selection, playback: &Playback) -> Taken {
        (
            doc.paths.clone(),
            doc.shots.clone(),
            sel.clone(),
            playback.tick,
        )
    }

    /// What reached the job, noted just before the real system starts it.
    #[derive(Resource, Default)]
    struct Started(Option<Taken>);

    fn note_render(
        mut asked: MessageReader<StartRender>,
        mut started: ResMut<Started>,
        (doc, sel, playback): (Res<Document>, Res<Selection>, Res<Playback>),
    ) {
        if asked.read().count() > 0 {
            started.0 = Some(take(&doc, &sel, &playback));
        }
    }

    fn note_play(
        preview: Res<Preview>,
        mut started: ResMut<Started>,
        (doc, sel, playback): (Res<Document>, Res<Selection>, Res<Playback>),
    ) {
        use crate::preview::Want;
        if matches!(
            preview.want,
            Some(Want::PlaySelected | Want::PlayShown(_) | Want::Restart(_))
        ) {
            started.0 = Some(take(&doc, &sel, &playback));
        }
    }

    fn note_add_on(
        mut renderers: ResMut<crate::renderer::Renderers>,
        mut started: ResMut<Started>,
        (doc, sel, playback): (Res<Document>, Res<Selection>, Res<Playback>),
    ) {
        if crate::renderer::tests::takes(&mut renderers) {
            started.0 = Some(take(&doc, &sel, &playback));
        }
    }

    /// The user's click, as the UI does it after `Update`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Click {
        Render,
        TestLook,
        Play,
        PlayShown,
        Restart,
        AddOn,
    }

    fn click(app: &mut App, click: Click) {
        use crate::preview::Want;
        use bevy::ecs::system::RunSystemOnce;
        let scope = crate::record::RenderScope::Selected;
        let w = app.world_mut();
        match click {
            Click::Render => {
                w.write_message(StartRender { scope, test: false });
            }
            Click::TestLook => w
                .run_system_once(
                    move |mut t: ResMut<LookTests>, mut s: MessageWriter<StartRender>| {
                        t.start(scope, &mut s);
                    },
                )
                .unwrap(),
            Click::Play => w.resource_mut::<Preview>().want = Some(Want::PlaySelected),
            Click::PlayShown | Click::Restart => {
                let which = crate::preview::Which {
                    id: crate::preview::Id::Shot(1),
                    doc: w.resource::<ProjectState>().generation,
                    demo: crate::preview::demo_id(w.resource::<DemoTimeline>()),
                };
                let want = match click {
                    Click::Restart => Want::Restart(which),
                    _ => Want::PlayShown(which),
                };
                w.resource_mut::<Preview>().want = Some(want);
            }
            Click::AddOn => {
                let mut r = w.resource_mut::<crate::renderer::Renderers>();
                r.ask = Some(crate::renderer::Ask::Render);
            }
        }
    }

    /// Every request that could change what a job takes.
    #[derive(Clone, Copy, Debug)]
    enum Ask {
        Rename,
        Trim,
        Delete,
        Undo,
        Redo,
        Select,
        Seek,
    }

    impl Ask {
        const ALL: [Self; 7] = [
            Self::Rename,
            Self::Trim,
            Self::Delete,
            Self::Undo,
            Self::Redo,
            Self::Select,
            Self::Seek,
        ];

        fn request(self) -> Request {
            let edit = |c: serde_json::Value| Request::Edit {
                changes: vec![serde_json::from_value(c).unwrap()],
                request: None,
            };
            match self {
                Self::Rename => {
                    edit(serde_json::json!({"do": "path_set", "path": 1, "name": "Late"}))
                }
                Self::Trim => edit(serde_json::json!({"do": "shot_set", "shot": 1, "end": 500})),
                Self::Delete => edit(serde_json::json!({"do": "delete", "item": {"shot": 1}})),
                Self::Undo => Request::Undo,
                Self::Redo => Request::Redo,
                Self::Select => Request::View {
                    show: sightline_remote::Show::Path(1),
                },
                Self::Seek => Request::Seek {
                    tick: Some(450.0),
                    round: None,
                    seconds: None,
                },
            }
        }
    }

    /// An app with a path and a selected shot, an add-on step to undo or
    /// redo, and an add-on that may edit. The real render, Play in CS2 and
    /// Restart CS2 systems run; with no demo file open they refuse at the end,
    /// so nothing starts CS2. `first`: requests are read before those
    /// systems (else after them).
    fn ready(first: bool, ask: Ask) -> (App, channel::TestJobs) {
        let mut app = headless();
        app.init_resource::<Started>()
            .insert_resource(AppConfig(Default::default()));
        let render = (note_render, note_add_on, crate::record::start_render).chain();
        let play = (note_play, crate::preview::requests, crate::preview::status).chain();
        app.add_systems(Startup, shoot::setup);
        if first {
            app.add_systems(Update, (undo_all, take_job, render, play).chain());
        } else {
            app.add_systems(Update, (render, play, undo_all, take_job).chain());
        }
        let client = with_project(&mut app, ask);
        (app, client)
    }

    const INSTALL: &str = "0123456789abcdef0123456789abcdef";

    /// The project, the demo and the add-on of [`ready`], and a first frame.
    fn with_project(app: &mut App, ask: Ask) -> channel::TestJobs {
        app.insert_resource(DemoTimeline(Arc::new(tests::demo())));
        let mut program = test_program(INSTALL);
        program.may_edit = true;
        let list = TestList::new(vec![program]);
        let (client, jobs) = channel::Jobs::test(trust::Verified::test(INSTALL));
        let w = app.world_mut();
        w.insert_resource(RemotePrograms(list.clone()));
        w.insert_resource(List(list));
        w.resource_mut::<Remote>().jobs = Some(Mutex::new(jobs));
        let mut doc = Document::default();
        let mut path = CameraPath::new("Path");
        for t in [200, 300, 400, 500] {
            path.insert(sightline_core::CameraKey::from_euler(
                Tick::from_int(t),
                [f64::from(t), 0.0, 0.0],
                Default::default(),
                90.0,
            ));
        }
        doc.paths.push(path);
        doc.shots.push(PovShot::new(
            "Shot",
            tests::ME,
            Tick::from_int(200),
            Tick::from_int(600),
        ));
        doc.tidy(None);
        let mut history = History::default();
        history.reset(&doc);
        doc.shots[0].name = "By the add-on".into();
        history.commit_by(&doc, crate::project::By::AddOn);
        if matches!(ask, Ask::Redo) {
            assert!(history.undo_add_on(&mut doc));
        }
        w.insert_resource(doc);
        w.insert_resource(history);
        w.resource_mut::<Selection>().select_shot(0);
        w.resource_mut::<Playback>().tick = Tick::new(300.0);
        app.update();
        client
    }

    /// The systems as the plugin runs them: a request already sent when the
    /// user turns add-ons off isn't done, whichever permissions it had.
    #[test]
    fn turning_add_ons_off_stops_a_waiting_request() {
        for off in [false, true] {
            let mut app = headless();
            app.add_systems(Startup, shoot::setup)
                .add_systems(Update, steps());
            // As if it listened, without opening a port.
            app.world_mut().resource_mut::<Remote>().wanted = true;
            let client = with_project(&mut app, Ask::Rename);
            let before = w_doc(&app);
            let answer = send(&app, &client, Ask::Rename);
            if off {
                let list = &app.world().resource::<List>().0;
                list.set(|l| l.programs.clear());
            }
            app.update();
            assert_eq!(w_doc(&app) == before, off);
            assert_eq!(matches!(answer.try_recv(), Ok(Outcome::Ok(_))), !off);
        }
    }

    /// A change of what CS2 shows is named in the bar at once, by the add-on's
    /// name; the project stays as it is. It goes when CS2 has closed. Anything
    /// else may change meanwhile.
    #[test]
    fn a_change_refused_because_of_cs2_shows_in_the_bar() {
        use crate::preview::{Id, Preview, Stage, status, view};
        let words = "The add-on \"Assistant\" couldn't change \"Path\" while CS2 is showing it.";
        for (preview, code, noted) in [
            (
                Preview::playing_for_tests(Id::Path(1)),
                Some("cs2_shown"),
                Some(words),
            ),
            (Preview::playing_for_tests(Id::Shot(1)), None, None),
            (Preview::at_for_tests(Stage::Starting), None, None),
            (
                Preview::at_for_tests(Stage::Closing),
                Some("cs2_closing"),
                None,
            ),
        ] {
            let mut app = headless();
            app.add_systems(Startup, shoot::setup)
                .add_systems(Update, (undo_all, take_job, status, view).chain());
            let client = with_project(&mut app, Ask::Rename);
            app.insert_resource(preview);
            let before = w_doc(&app);
            let answer = send(&app, &client, Ask::Rename);
            app.update();
            let refused = match answer.try_recv().expect("answered") {
                Outcome::Err(r) => Some(r.code),
                _ => None,
            };
            assert_eq!(refused.as_deref(), code);
            assert_eq!(w_doc(&app) == before, code.is_some());
            let note = |app: &App| {
                let note = &app.world().resource::<Preview>().view().note;
                note.as_ref().map(|n| n.text().to_owned())
            };
            assert_eq!(note(&app).as_deref(), noted);
            if code.is_none() {
                continue;
            }
            // CS2 has closed.
            app.insert_resource(Preview::at_for_tests(Stage::Off));
            app.update();
            assert_eq!(note(&app), None);
            let answer = send(&app, &client, Ask::Rename);
            app.update();
            assert!(matches!(answer.try_recv(), Ok(Outcome::Ok(_))));
        }
    }

    fn send(app: &App, client: &channel::TestJobs, ask: Ask) -> std::sync::mpsc::Receiver<Outcome> {
        let w = app.world();
        let guard = w
            .resource::<RemoteSession>()
            .session
            .guard(w.resource::<History>());
        client.send(ask.request(), Some(guard))
    }

    fn now(app: &App) -> Taken {
        let w = app.world();
        take(w.resource(), w.resource(), w.resource())
    }

    /// From the user's click until the job has the project, no edit, undo,
    /// redo, selection or seek of an add-on gets in, whichever system runs
    /// first and however many requests it sends.
    #[test]
    fn nothing_gets_between_a_click_and_its_job() {
        let mut late = Vec::new();
        let clicks = [
            Click::Render,
            Click::TestLook,
            Click::Play,
            Click::PlayShown,
            Click::Restart,
            Click::AddOn,
        ];
        for how in clicks {
            for (ask, first) in Ask::ALL.into_iter().flat_map(|a| [(a, true), (a, false)]) {
                let (mut app, client) = ready(first, ask);
                let clicked = now(&app);
                click(&mut app, how);
                for _ in 0..200 {
                    let answer = send(&app, &client, ask);
                    app.update();
                    drop(answer);
                    if app.world().resource::<Started>().0.is_some() {
                        break;
                    }
                    // `status` looks at CS2 every 250 ms.
                    std::thread::sleep(Duration::from_millis(5));
                }
                let got = app.world_mut().resource_mut::<Started>().0.take();
                let got = got.unwrap_or_else(|| panic!("{how:?} never started"));
                if got != clicked {
                    late.push(format!("{ask:?} before {how:?} (requests first: {first})"));
                }
            }
        }
        assert!(late.is_empty(), "reached the job: {late:#?}");
    }

    /// CS2 isn't started beside an add-on's render, whoever asks for it.
    #[test]
    fn a_render_waits_for_an_add_on_that_renders() {
        for how in [Click::Render, Click::TestLook] {
            let (mut app, _client) = ready(true, Ask::Rename);
            let mut r = app.world_mut().resource_mut::<crate::renderer::Renderers>();
            crate::renderer::tests::set_at_work(&mut r, "Film");
            click(&mut app, how);
            app.update();
            let stage = app.world().resource::<Recorder>().stage();
            let crate::record::RenderStage::Failed { error, .. } = stage else {
                panic!("{how:?}: {stage:?}")
            };
            assert!(error.contains("Film is rendering"), "{how:?}: {error}");
        }
    }

    fn ask(app: &mut App, client: &channel::TestJobs, req: Request) -> Outcome {
        let w = app.world();
        let guard = (w.resource::<RemoteSession>().session).guard(w.resource::<History>());
        let answer = client.send(req, Some(guard));
        // The one before may have been slow on a busy machine.
        app.world_mut().resource_mut::<RemoteSession>().rest_until = None;
        app.update();
        answer.try_recv().expect("answered")
    }

    fn refused(o: Outcome) -> String {
        match o {
            Outcome::Err(r) => {
                assert!(r.next_step().contains(switch::PAGE), "{r:?}");
                r.code
            }
            Outcome::Ok(r) => panic!("done: {r:?}"),
        }
    }

    /// An add-on installed a moment ago changes nothing, whatever it asks. Its
    /// reply and Sightline name the switch, once.
    #[test]
    fn a_new_add_on_is_held_back_and_the_user_is_told() {
        for a in Ask::ALL {
            let (mut app, client) = ready(true, a);
            add_on(&app, |p| p.may_edit = false);
            let steps = |app: &App| app.world().resource::<History>().revision();
            let before = (now(&app), steps(&app));
            let want = match a {
                Ask::Select | Ask::Seek => ("steer_not_allowed", switch::STEER),
                _ => ("edit_not_allowed", switch::EDIT),
            };
            for _ in 0..3 {
                assert_eq!(refused(ask(&mut app, &client, a.request())), want.0);
            }
            assert_eq!((now(&app), steps(&app)), before, "{a:?}");
            let held = app.world().resource::<Held>().items();
            assert_eq!(held.len(), 1, "{a:?}");
            assert!(
                held[0]
                    .tried()
                    .starts_with("The add-on \"Assistant\" tried to")
            );
            assert!(held[0].how().contains(want.1) && held[0].how().contains(switch::PAGE));
        }
    }

    /// However a picture ends, the user's playhead, view, project and undo
    /// history are as they were.
    #[test]
    fn a_picture_that_fails_gives_everything_back() {
        type End = fn(&mut App, &channel::TestJobs);
        let ends: [(End, &str); 4] = [
            (|_, client| client.hang_up(), "disconnected"),
            (
                |app, _| app.world_mut().resource_mut::<Shooter>().expire(),
                "not_drawn",
            ),
            (
                |app, _| app.world_mut().resource_mut::<RemoteSession>().demos += 1,
                "stale",
            ),
            (
                |app, _| {
                    app.world_mut()
                        .resource_mut::<ButtonInput<KeyCode>>()
                        .press(KeyCode::KeyK);
                },
                "interrupted",
            ),
        ];
        for (end, code) in ends {
            let (mut app, client) = ready(true, Ask::Rename);
            app.add_systems(Update, shoot::run.after(take_job))
                .add_systems(PreUpdate, shoot::interrupt);
            let state = |app: &App| {
                let w = app.world();
                let (doc, history) = (w.resource::<Document>(), w.resource::<History>());
                (
                    now(app),
                    doc.clone(),
                    (
                        history.revision(),
                        history.can_undo(doc),
                        history.can_redo(doc),
                    ),
                    w.resource::<ProjectState>().is_dirty(doc),
                    (
                        w.resource::<PathView>().clone(),
                        w.resource::<RemoteHide>().0,
                    ),
                    w.resource::<Playback>().playing,
                )
            };
            let before = state(&app);
            let answer = picture(&app, &client);
            app.update();
            let w = app.world();
            assert!(
                w.resource::<Shooter>().busy(),
                "{code}: {:?}",
                answer.try_recv()
            );
            assert_eq!(w.resource::<Playback>().tick.0, 450.0);
            end(&mut app, &client);
            app.update();
            match answer.try_recv() {
                Ok(Outcome::Err(r)) => assert_eq!(r.code, code),
                other => panic!("{code}: {other:?}"),
            }
            assert!(!app.world().resource::<Shooter>().busy());
            assert_eq!(state(&app), before, "{code}");
        }
    }

    /// A click while a picture has moved the playhead: the job gets the
    /// user's own tick, and nothing an add-on sends then gets in.
    #[test]
    fn a_click_during_a_picture_takes_the_users_playhead() {
        for how in [Click::Render, Click::TestLook, Click::Play] {
            let (mut app, client) = ready(true, Ask::Rename);
            app.add_systems(Update, shoot::run.after(take_job))
                .add_systems(PreUpdate, shoot::interrupt);
            let before = now(&app);
            let answer = picture(&app, &client);
            app.update();
            assert_ne!(now(&app).3, before.3, "the picture moved it");
            // The button goes down, so the picture ends before egui acts.
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Left);
            let edit = send(&app, &client, Ask::Rename);
            app.update();
            assert!(matches!(edit.try_recv(), Ok(Outcome::Err(_))));
            assert!(matches!(answer.try_recv(), Ok(Outcome::Err(_))));
            click(&mut app, how);
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .reset_all();
            let edit = send(&app, &client, Ask::Rename);
            app.update();
            assert!(matches!(edit.try_recv(), Ok(Outcome::Err(_))));
            let got = app.world_mut().resource_mut::<Started>().0.take();
            assert_eq!(got.expect("started"), before, "{how:?}");
        }
    }

    /// Ask for a picture at two other ticks than the playhead's.
    fn picture(app: &App, client: &channel::TestJobs) -> std::sync::mpsc::Receiver<Outcome> {
        let w = app.world();
        let guard = (w.resource::<RemoteSession>().session).guard(w.resource::<History>());
        let picture = Request::Picture {
            camera: sightline_remote::CameraSpec::Player { player: 1 },
            frames: sightline_remote::Frames::At {
                ticks: vec![450.0, 500.0],
            },
            hud: None,
            width: None,
            draft: vec![],
        };
        client.send(picture, Some(guard))
    }

    /// Off means off for the next request of an add-on that is connected,
    /// also one it sent before.
    #[test]
    fn switching_off_applies_to_the_next_request() {
        let (mut app, client) = ready(true, Ask::Rename);
        let name = |app: &App| app.world().resource::<Document>().paths[0].name.clone();
        let names = |app: &mut App, client: &channel::TestJobs| match ask(
            app,
            client,
            Request::Status { detail: true },
        ) {
            Outcome::Ok(Response::Status(s)) => {
                serde_json::to_string(&s).unwrap().contains("Name0")
            }
            other => panic!("{other:?}"),
        };
        assert!(matches!(
            ask(&mut app, &client, Ask::Rename.request()),
            Outcome::Ok(_)
        ));
        assert_eq!(name(&app), "Late");
        // Sent while it was on, read after it went off.
        let waiting = send(&app, &client, Ask::Undo);
        add_on(&app, |p| p.may_edit = false);
        app.update();
        assert_eq!(refused(waiting.try_recv().unwrap()), "edit_not_allowed");
        assert_eq!(name(&app), "Late");

        // Moving went with it; on its own it moves and doesn't change.
        let seek = || Ask::Seek.request();
        assert_eq!(refused(ask(&mut app, &client, seek())), "steer_not_allowed");
        add_on(&app, |p| p.may_move = true);
        assert!(matches!(ask(&mut app, &client, seek()), Outcome::Ok(_)));
        let edit = ask(&mut app, &client, Ask::Delete.request());
        assert_eq!(refused(edit), "edit_not_allowed");
        add_on(&app, |p| p.may_move = false);
        assert_eq!(refused(ask(&mut app, &client, seek())), "steer_not_allowed");

        assert!(!names(&mut app, &client));
        add_on(&app, |p| p.may_names = true);
        assert!(names(&mut app, &client));
        add_on(&app, |p| p.may_names = false);
        assert!(!names(&mut app, &client));

        // Updated: this connection belongs to the install before, and doesn't
        // even get to look.
        add_on(&app, |p| {
            p.may_edit = true;
            p.install = "f".repeat(32);
        });
        for req in [Ask::Delete.request(), Request::Status { detail: false }] {
            match ask(&mut app, &client, req) {
                Outcome::Err(r) => assert_eq!(r.code, "not_installed"),
                other => panic!("{other:?}"),
            }
        }
    }

    /// An add-on that goes and comes back with the same words carries on
    /// with the same request, and what it did can still be undone while it
    /// is away.
    #[test]
    fn a_request_outlives_the_connection() {
        let (mut app, client) = ready(true, Ask::Rename);
        app.world_mut()
            .resource_scope(|w, mut log: Mut<Activity>| log.follow(w.resource::<History>()));
        let before = w_doc(&app);
        let who = client.1.clone();
        let edit = |name: &str| Request::Edit {
            changes: vec![
                serde_json::from_value(serde_json::json!({
                    "do": "path_set", "path": 1, "name": name
                }))
                .unwrap(),
            ],
            request: Some("Rename it".into()),
        };
        let run = |app: &mut App, client: &channel::TestJobs, name: &str| {
            let w = app.world();
            let guard = (w.resource::<RemoteSession>().session).guard(w.resource::<History>());
            let answer = client.send(edit(name), Some(guard));
            app.update();
            assert!(matches!(answer.try_recv(), Ok(Outcome::Ok(_))));
        };
        run(&mut app, &client, "One");
        drop(client);
        app.world_mut().resource_mut::<Remote>().jobs = None;
        app.update();
        let shown = |app: &mut App| {
            app.world_mut()
                .resource_scope(|w, mut log: Mut<Activity>| log.shown(w.resource::<Document>()))
        };
        assert_eq!(shown(&mut app)[0].undo, activity::Undo::Can);
        let (client, jobs) = channel::Jobs::test(who);
        app.world_mut().resource_mut::<Remote>().jobs = Some(Mutex::new(jobs));
        run(&mut app, &client, "Two");
        let groups = shown(&mut app);
        assert_eq!((groups.len(), groups[0].lines.len()), (1, 2));
        assert_eq!(groups[0].who, "Assistant");
        let clicked = (groups[0].id, groups[0].edits);
        let mut doc = w_doc(&app);
        app.world_mut()
            .resource_scope(|w, mut log: Mut<Activity>| {
                let mut sel = w.resource::<Selection>().clone();
                log.undo_all(
                    clicked,
                    &mut doc,
                    &mut sel,
                    &mut w.resource_mut::<History>(),
                )
            })
            .unwrap();
        assert_eq!(doc, before);
    }

    fn w_doc(app: &App) -> Document {
        app.world().resource::<Document>().clone()
    }

    /// Any other click still waiting (an export, a file command, a menu
    /// action, a body capture) holds an add-on's changes back too.
    #[test]
    fn any_waiting_click_holds_changes_back() {
        type Clicked = fn(&mut World);
        let clicks: [Clicked; 5] = [
            // The options before a render are open.
            |w| w.resource_mut::<RenderAsk>().0 = Some(crate::record::RenderScope::Selected),
            |w| {
                w.write_message(ExportCampath);
            },
            |w| {
                w.write_message(AppCommand::NewProject);
            },
            |w| {
                w.write_message(Invoke(crate::bindings::Action::Undo));
            },
            |w| assert!(w.resource::<DemoBodies>().request(1, 700)),
        ];
        for (i, clicked) in clicks.into_iter().enumerate() {
            let (mut app, client) = ready(true, Ask::Rename);
            let before = now(&app);
            clicked(app.world_mut());
            let answer = send(&app, &client, Ask::Rename);
            app.update();
            match answer.try_recv() {
                Ok(Outcome::Err(r)) => assert_eq!(r.code, "busy", "{i}"),
                other => panic!("{i}: {other:?}"),
            }
            assert_eq!(now(&app), before, "{i}");
        }
    }

    /// The other half of the proof: without a click, each of those requests
    /// is done at once and does change what a job would take.
    #[test]
    fn those_requests_do_get_in_without_a_click() {
        for (ask, first) in Ask::ALL.into_iter().flat_map(|a| [(a, true), (a, false)]) {
            let (mut app, client) = ready(first, ask);
            let before = now(&app);
            let answer = send(&app, &client, ask);
            app.update();
            match answer.try_recv() {
                Ok(Outcome::Ok(_)) => {}
                other => panic!("{ask:?}: {other:?}"),
            }
            assert_ne!(now(&app), before, "{ask:?}");
        }
    }

    #[test]
    fn a_draft_may_cost_less_than_an_edit() {
        let ask = |json: &str| work(serde_json::from_str::<Request>(json).unwrap().access());
        let draft = r#"{"cmd":"review","draft":[{"do":"impact_new","kill":1,"victim":0}]}"#;
        let edit = r#"{"cmd":"edit","changes":[{"do":"impact_new","kill":1,"victim":0}]}"#;
        assert_eq!(ask(edit), REQUEST_WORK);
        assert_eq!(ask(draft), REQUEST_WORK / 4);
    }

    #[test]
    fn session_ids_are_random_hex() {
        let a = fresh_id();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, fresh_id());
    }
}
