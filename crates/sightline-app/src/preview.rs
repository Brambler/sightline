//! Play in CS2 (research §27): a CS2 that stays open beside Sightline and
//! shows the selected POV shot, else the active camera path, with its look,
//! recording nothing. Play again at any time; CS2 isn't restarted.
//!
//! - The game side and the files it reads are `sightline_hlae::preview`.
//! - A session thread ([`run_session`]) finds the installs, checks HLAE's
//!   version ([`sightline_hlae::update::MIN_VERSION`]), snapshots CS2's
//!   settings **to disk** before the launch (`SettingsGuard::persist`, owner
//!   2026-12-06: preserving the user's settings comes first), starts CS2
//!   through HLAE (`Cs2CommandLine`, always `-insecure`), watches its process
//!   and, once it has exited, puts the settings back and removes the copy.
//! - Plays and Stops are written from the main thread (`Session::send`).
//! - **Live look**: while a Play shows, [`live_look`] compares the playing
//!   shot's look (the one a render of it gets, plus the Settings > Preview
//!   options) with the last one sent, and sends a `Look` message
//!   [`LIVE_DEBOUNCE`] after it last changed. None is sent before CS2 has
//!   answered the Play (the script loads only the newest message, so an
//!   earlier Look would swallow it). A Play or Stop is what CS2 runs only
//!   once it has taken it ([`Preview::settle`]: of several sent, the newest
//!   taken wins); one it couldn't load leaves the previous one in force.
//!   Once Quit is sent nothing more is written ([`PreviewHandle::send`]). The playing item is found again by its
//!   id in the same document and demo, and must still be the same kind
//!   (path, POV or follow) and, for a shot, the same player ([`Target`]).
//!   Once it isn't (deleted, or a new item that reused its id), it stays
//!   gone until the next Play or Stop, and the status says to Play again.
//!   Path and time edits need Play again.
//! - A render closes the preview first and relaunches (owner, 2026-12-06):
//!   `record` calls [`PreviewHandle::close_and_wait`] before its snapshot.
//! - Closing Sightline while CS2 is open sends Quit, and once CS2 has closed
//!   and the settings are back asks to exit again (`AppCommand::FinishExit`),
//!   through the same checks as any exit ([`Preview::exit_after`]).
//! - On start, a snapshot an earlier Sightline left (it crashed or was
//!   killed) is put back ([`recover_at_start`]) at once, or by a waiter once
//!   no CS2 runs; Plays and renders wait only for its first look
//!   ([`recovering`]). Every launch also puts one back itself first and
//!   never replaces it (`guard::recover_then_persist`, under the same lock).
//! - Each launch has its own session folder,
//!   `%TEMP%\Sightline\preview\<pid>-<unix secs>`
//!   (`sightline_hlae::preview::new_session_dir`), so two Sightlines never
//!   share one. It names SteamIDs and custom names, so it is removed once
//!   CS2 has closed; a launch also removes other session folders unchanged
//!   for a day (`remove_stale_sessions`). Once CS2 has answered the newest
//!   message, earlier ones' files are removed, but the Play's (`Session::prune`).
//! - **Depth of field** (research §33.9): ReShade's settings are fixed per
//!   CS2 launch. A session starts with ReShade only when its first Play has
//!   depth of field on, with that Play's values (`<session>\reshade`). Later
//!   Plays switch it on for the same values and off otherwise
//!   (`mirv_reshade enabled`); one that wants other values, or depth of
//!   field in a session without ReShade, plays without it and the status
//!   asks for a relaunch ([`Preview::relaunch`], the Relaunch button; never
//!   by itself).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::prelude::{
    App, IntoScheduleConfigs, MessageWriter, Plugin, Res, ResMut, Resource, Startup, Update, info,
    warn,
};
use sightline_core::visuals::DepthOfField;
use sightline_core::{CameraPath, PovShot};
use sightline_hlae::guard::{
    RECORD, Recovery, Waited, clear_pending, default_pending_dir, own_pending, pending_stamp,
    put_kept_back, recover_then_persist, touch_pending, wait_tick,
};
use sightline_hlae::launch::{InstallPaths, Installs, cs2_pids, cs2_running, launch_with, quiet};
use sightline_hlae::preview::{
    Ack, LiveLook, Message, PreviewOptions, Session, live_path, live_shot, new_session_dir,
    play_path, play_shot, remove_stale_sessions, sessions_root,
};
use sightline_hlae::update::{check_min_version, is_too_old};

use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::{ProjectState, Selection};
use crate::files::AppCommand;
use crate::menu::Toasts;
use crate::project::Document;
use crate::settings::UserSettingsFile;

/// A changed look is sent this long after it last changed.
pub const LIVE_DEBOUNCE: Duration = Duration::from_millis(250);
/// How often the session thread looks at CS2's process.
const WATCH: Duration = Duration::from_millis(500);
/// How often the persisted snapshot is told CS2 is still running.
const TOUCH: Duration = Duration::from_secs(10);
/// After Quit, how long before CS2 is asked to close like a user would
/// (`taskkill` without `/F`), and then forced (`close_step`).
const QUIT_GRACE: Duration = Duration::from_secs(20);
const CLOSE_GRACE: Duration = Duration::from_secs(15);

/// What the session thread does about a CS2 it was told to close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseStep {
    Wait,
    /// `taskkill` without `/F`, like a user closing the window.
    Close,
    /// `taskkill /F`.
    Kill,
}

/// The next step closing CS2, `quit_for` after Quit was asked.
///
/// - The script answered `ready`: it puts its cvars back and quits by
///   itself; after `QUIT_GRACE` (a demo load blocks it) CS2 is closed like a
///   user would, and forced `CLOSE_GRACE` later, or at once if that close was
///   refused.
/// - Not ready yet (CS2 still starting): nothing to put back in the game and
///   no script to quit it, and a starting CS2 refuses a plain close (probed
///   2026-12-21: about 42 s to close), so it is forced at once. The settings
///   files are put back from the snapshot after it is gone, either way.
fn close_step(
    ready: bool,
    quit_for: Duration,
    closed_for: Option<Duration>,
    close_refused: bool,
) -> CloseStep {
    if !ready {
        return CloseStep::Kill;
    }
    match closed_for {
        None if quit_for > QUIT_GRACE => CloseStep::Close,
        None => CloseStep::Wait,
        Some(c) if close_refused || c > CLOSE_GRACE => CloseStep::Kill,
        Some(_) => CloseStep::Wait,
    }
}
/// How long HLAE's launch may take to show a `cs2.exe`.
const PID_WAIT: Duration = Duration::from_secs(30);

pub struct PreviewPlugin {
    /// `--screenshot` and headless renders: no recovery at start.
    pub quiet: bool,
    /// `--play-in-cs2`: Play the selection once the demo has loaded.
    pub play_at_start: bool,
}

impl Plugin for PreviewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Preview>()
            .add_systems(Update, (requests, live_look, status).chain());
        if !self.quiet {
            app.add_systems(Startup, recover_at_start);
        }
        if self.play_at_start {
            app.insert_resource(PlayAtStart(true))
                .add_systems(Update, play_at_start.before(requests));
        }
    }
}

/// Where the session is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Off,
    /// Finding installs, snapshotting, starting CS2.
    Starting,
    /// CS2 is open (the script may still be loading: see `Session::ready`).
    Open,
    /// Quit was sent; waiting for CS2 to exit and the settings to go back.
    Closing,
    Failed(String),
}

impl Stage {
    pub fn alive(&self) -> bool {
        matches!(self, Stage::Starting | Stage::Open | Stage::Closing)
    }
}

#[derive(Default)]
struct Shared {
    stage: Mutex<Stage>,
    session: Mutex<Option<Session>>,
    /// Quit was asked for.
    quit: AtomicBool,
    /// The last launch was refused because HLAE is older than
    /// `update::MIN_VERSION`: the toolbar offers "Update HLAE".
    hlae_too_old: AtomicBool,
    /// Files put back after the last session, for a toast.
    restored: Mutex<Option<Result<Vec<PathBuf>, String>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `record` needs to close the preview before a render.
#[derive(Clone, Default)]
pub struct PreviewHandle(Arc<Shared>);

impl PreviewHandle {
    pub fn stage(&self) -> Stage {
        lock(&self.0.stage).clone()
    }

    /// Ask CS2 to quit (the script puts its cvars back first). The flag is
    /// set under the session's lock, so no message is written after Quit
    /// ([`PreviewHandle::send`]).
    pub fn close(&self) {
        let mut session = lock(&self.0.session);
        if self.0.quit.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(s) = session.as_mut()
            && let Err(e) = s.send(&Message::Quit)
        {
            warn!("could not ask the preview CS2 to quit: {e:#}");
        }
    }

    /// Write `msg` for the script, unless Quit was sent: the script loads
    /// only the newest message, so anything after Quit would replace it and
    /// leave CS2 open until it is forced. `None` then, or with no session.
    fn send(&self, msg: &Message) -> Option<anyhow::Result<u64>> {
        let mut session = lock(&self.0.session);
        if self.0.quit.load(Ordering::SeqCst) {
            return None;
        }
        session.as_mut().map(|s| s.send(msg))
    }

    /// Close the preview and wait (up to `limit`) until CS2 has exited and
    /// the settings are back. Call from a worker thread.
    pub fn close_and_wait(&self, limit: Duration) -> bool {
        if !self.stage().alive() {
            return true;
        }
        self.close();
        let began = Instant::now();
        while self.stage().alive() {
            if began.elapsed() > limit {
                return false;
            }
            std::thread::sleep(WATCH);
        }
        true
    }
}

/// What the UI asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    /// The selected POV shot, else the active path.
    PlaySelected,
    Stop,
    Close,
    /// Close CS2, then Play the selection in a new one (depth of field
    /// changed, [`Preview::relaunch`]).
    Relaunch,
}

/// What kind of item is playing: the camera running in CS2 can show only
/// this kind's look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Path,
    Pov,
    Follow,
}

fn shot_kind(s: &PovShot) -> Kind {
    if s.follow.is_some() {
        Kind::Follow
    } else {
        Kind::Pov
    }
}

/// What is playing, to find it again for live updates: the item's id
/// (project v5) in the document and demo it was played from, its kind and,
/// for a shot, its player. Ids are reused (a new item takes the largest
/// plus one), so the kind and the player must match too.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    kind: Kind,
    id: u32,
    /// The shot's player (SteamID64); 0 for a path.
    player: u64,
    /// `ProjectState::generation` when it was played: another project
    /// reuses ids.
    doc: u64,
    /// The loaded timeline's address: another demo, another match.
    demo: usize,
}

/// The address `Target::demo` compares.
fn demo_id(demo: &DemoTimeline) -> usize {
    Arc::as_ptr(&demo.0) as usize
}

/// A Play or Stop sent but not settled yet ([`Preview::settle`]).
#[derive(Clone, Debug)]
struct Next {
    n: u64,
    /// A Play's target and look; `None` for a Stop.
    play: Option<(Target, LiveLook)>,
    /// Its target went while CS2 hadn't answered yet (latched like
    /// [`Preview::gone`], which it becomes once taken).
    gone: bool,
}

/// What CS2's answers say about a Play or Stop: not answered yet, taken
/// (it is what CS2 runs now), or not (`loadfailed`, `skipped`: CS2 goes on
/// with the one before).
#[derive(Debug, PartialEq)]
enum Taken {
    NotYet,
    Yes,
    No,
}

fn taken(acks: &[Ack]) -> Taken {
    if acks.is_empty() {
        Taken::NotYet
    } else if acks
        .iter()
        .any(|a| matches!(a, Ack::LoadFailed | Ack::Skipped))
    {
        Taken::No
    } else {
        Taken::Yes
    }
}

/// The messages whose files stay when pruning: the Play CS2 runs
/// (`in_force`, for a Loop or seek back), every Play or Stop not settled
/// yet (any may turn out to be the one CS2 runs) and the last one sent
/// (`play_n`, whose answers the status line shows, a failure included).
fn kept(in_force: Option<u64>, unsettled: &[Next], play_n: Option<u64>) -> Vec<u64> {
    let mut keep: Vec<u64> = in_force
        .into_iter()
        .chain(unsettled.iter().map(|x| x.n))
        .chain(play_n)
        .collect();
    keep.sort_unstable();
    keep.dedup();
    keep
}

#[derive(Resource, Default)]
pub struct Preview {
    handle: PreviewHandle,
    pub want: Option<Want>,
    /// What CS2 plays now (a Play it has taken), for live looks.
    target: Option<Target>,
    /// The last message that wasn't a Look, and its name: the status line
    /// follows it, failures included.
    play_n: Option<(u64, String)>,
    /// Plays and Stops sent and not settled yet, oldest first; one becomes
    /// `target` and `in_force` only once CS2 has taken it ([`Taken`]).
    unsettled: Vec<Next>,
    /// The Play or Stop CS2 runs now: its files are kept (`Session::prune`).
    in_force: Option<u64>,
    /// The last look sent.
    sent: Option<LiveLook>,
    /// A look not sent yet, and when it last changed (the debounce restarts
    /// with each change).
    pending_look: Option<(LiveLook, Instant)>,
    /// The playing item is no longer in the document, is another item now,
    /// or the demo changed (it still plays in CS2 until Stop; the status
    /// says to Play again). Stays set until the next Play or Stop.
    gone: bool,
    /// The newest message sent (Play, Stop or Look).
    newest: u64,
    /// Files of messages before this one were removed (`Session::prune`).
    pruned: u64,
    /// The line the toolbar and the status chip show.
    pub line: String,
    /// The last answer that was a problem, toasted once.
    said: Option<(u64, Ack)>,
    /// A failure to open CS2 was toasted.
    failed_said: bool,
    /// Ask to exit again once CS2 has closed (`AppCommand::FinishExit`,
    /// which runs the exit checks again). Cleared when the session fails.
    pub exit_after: bool,
    last_poll: Option<Instant>,
    /// The depth of field this CS2 was launched with (ReShade loaded), if
    /// any.
    dof: Option<DepthOfField>,
    /// What plays wants depth of field this CS2 can't show: Relaunch.
    pub relaunch: bool,
    /// Play the selection once CS2 has closed ([`Want::Relaunch`]).
    replay: bool,
    /// Which of CS2's settings to use, still to be answered, the oldest
    /// first ([`settings_prompt`]).
    settings_questions: Vec<SettingsQuestion>,
    /// Putting the settings from before back.
    settings_worker: Option<std::thread::JoinHandle<anyhow::Result<Vec<PathBuf>>>>,
}

impl Preview {
    pub fn handle(&self) -> PreviewHandle {
        self.handle.clone()
    }

    pub fn stage(&self) -> Stage {
        self.handle.stage()
    }

    /// Is CS2 (ours) open or opening or closing?
    pub fn alive(&self) -> bool {
        self.stage().alive()
    }

    pub fn playing(&self) -> bool {
        self.target.is_some() || self.unsettled.last().is_some_and(|x| x.play.is_some())
    }

    /// Act on CS2's answers (`acks_of` a message number) to the Plays and
    /// Stops not settled yet. The newest one taken is what CS2 runs now:
    /// a Play's target and look, or for a Stop nothing. Older ones are
    /// settled with it, ones not taken (`loadfailed`, `skipped`) are
    /// dropped, and newer ones not answered yet wait. With none taken, the
    /// one before stays in force (its target, look and files).
    fn settle(&mut self, acks_of: impl Fn(u64) -> Vec<Ack>) {
        if self.unsettled.is_empty() {
            return;
        }
        let verdicts: Vec<Taken> = self
            .unsettled
            .iter()
            .map(|x| taken(&acks_of(x.n)))
            .collect();
        let won = verdicts.iter().rposition(|v| *v == Taken::Yes);
        // The script loads only the newest message and answers older unseen
        // ones `skipped`; should that answer be lost, an older one still
        // waiting behind a newer answered one is never taken, so it goes.
        let answered = verdicts.iter().rposition(|v| *v != Taken::NotYet);
        let mut winner = None;
        let mut waiting = Vec::new();
        for (i, (x, v)) in self.unsettled.drain(..).zip(verdicts).enumerate() {
            match won {
                Some(w) if i == w => winner = Some(x),
                Some(w) if i < w => {}
                _ if v == Taken::No || answered.is_some_and(|a| i < a) => {}
                _ => waiting.push(x),
            }
        }
        self.unsettled = waiting;
        let Some(x) = winner else {
            return;
        };
        self.in_force = Some(x.n);
        self.pending_look = None;
        match x.play {
            Some((target, live)) => {
                self.target = Some(target);
                self.sent = Some(live);
                self.gone = x.gone;
            }
            None => {
                self.target = None;
                self.gone = false;
            }
        }
    }
}

/// Set by a recovery thread while it waits to put an earlier session's
/// settings back; no new CS2 is started meanwhile.
static RECOVERING: AtomicBool = AtomicBool::new(false);

pub fn recovering() -> bool {
    RECOVERING.load(Ordering::SeqCst)
}

/// What waiters and launches found, for a toast or the question
/// ([`settings_prompt`]).
static RECOVERY_NOTES: Mutex<Vec<Recovered>> = Mutex::new(Vec::new());

/// What a launch or a waiter did with an earlier copy of CS2's settings:
/// logged, and told the player.
pub fn note_recovery(r: Option<Recovery>) {
    let Some(r) = r else {
        return;
    };
    for p in &r.restored {
        info!("put back {} (left by an earlier {})", p.display(), r.what);
    }
    if let Some(d) = &r.kept_dir {
        warn!(
            "CS2's settings changed after an earlier {} and were left as they are; copies from \
             before it are in {}",
            r.what,
            d.display()
        );
    }
    lock(&RECOVERY_NOTES).push(Recovered::Done(r));
}

/// How many waiters started by [`put_back_when_closed`] run.
static PUTTING_BACK: AtomicUsize = AtomicUsize::new(0);

/// A CS2 this Sightline started is still open and its settings wait for it.
/// A headless render doesn't quit before they are back.
pub fn putting_back() -> bool {
    PUTTING_BACK.load(Ordering::SeqCst) > 0
}

/// Have this Sightline's copy of CS2's settings put back once no CS2 runs:
/// HLAE failed after it had started one, or a CS2 couldn't be closed.
/// Nothing to do when there is none, or only another Sightline's. Nothing is
/// ended here.
pub fn put_back_when_closed() {
    let dir = default_pending_dir();
    let Some(stamp) = own_pending(&dir) else {
        return;
    };
    PUTTING_BACK.fetch_add(1, Ordering::SeqCst);
    let spawned = std::thread::Builder::new()
        .name("sightline-guard-wait".into())
        .spawn(move || {
            wait_and_put_back(&dir, Some(stamp), || {});
            PUTTING_BACK.fetch_sub(1, Ordering::SeqCst);
        });
    if spawned.is_err() {
        PUTTING_BACK.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What a waiter found.
enum Recovered {
    Done(Recovery),
    Failed(String),
    /// A CS2 runs (an earlier preview's, or the user's own): the waiter puts
    /// the settings back once none does (`guard::wait_tick`).
    Cs2Running,
}

/// Shown when settings left by an earlier session wait for CS2 to close.
pub const WAITING_FOR_CS2: &str =
    "CS2 is running; Sightline puts its settings back once it closes.";

/// How often the start-up waiter looks again.
const RECOVERY_POLL: Duration = Duration::from_secs(2);

/// Put back what an earlier Sightline left: at once if no CS2 runs, else
/// once none does. A background waiter (`guard::wait_tick`, every
/// [`RECOVERY_POLL`]) keeps the record touched while its own CS2 runs, so
/// what that CS2 writes as it quits is put back rather than kept as the
/// user's, and stops without touching anything once the record is gone or
/// is a later session's. Only its first look holds Plays, renders and
/// captures back (`recovering`); while it waits, a launch is refused anyway
/// because a CS2 runs, and every launch's own recovery takes the same lock.
/// The thread is never joined: exiting leaves the snapshot pending, as
/// before.
fn recover_at_start() {
    let dir = default_pending_dir();
    if !dir.join(sightline_hlae::guard::RECORD).is_file() {
        return;
    }
    RECOVERING.store(true, Ordering::SeqCst);
    let spawned = std::thread::Builder::new()
        .name("sightline-guard-recovery".into())
        .spawn(move || {
            let done = || RECOVERING.store(false, Ordering::SeqCst);
            wait_and_put_back(&dir, None, done);
            done();
        });
    if spawned.is_err() {
        RECOVERING.store(false, Ordering::SeqCst);
    }
}

/// How often in a row the waiter may fail before it leaves the copy for the
/// next start: Steam's sync can hold a file just as CS2 quits.
const RECOVERY_TRIES: u32 = 5;

/// The waiter's loop: put the copy in `dir` back once no CS2 runs, and say
/// what happened in [`RECOVERY_NOTES`]. `stamp`: the copy it is for, or the
/// one that is there. `looked` runs after each look.
fn wait_and_put_back(dir: &std::path::Path, stamp: Option<u64>, looked: impl Fn()) {
    let failed = |e: anyhow::Error| {
        warn!("could not put back CS2's settings from an earlier session: {e:#}");
        lock(&RECOVERY_NOTES).push(Recovered::Failed(format!("{e:#}")));
    };
    let started = match stamp.map_or_else(|| pending_stamp(dir), |s| Ok(Some(s))) {
        Ok(Some(s)) => s,
        Ok(None) => return,
        Err(e) => return failed(e),
    };
    let mut first = true;
    let mut touch_failed = false;
    let mut errors = 0;
    loop {
        let step = wait_tick(dir, started, cs2_pids());
        looked();
        errors = if step.is_err() { errors + 1 } else { 0 };
        match step {
            Ok(Waited::Stopped) => return,
            // Goes on: the next tick tries again.
            Ok(Waited::TouchFailed(why)) => {
                if !std::mem::replace(&mut touch_failed, true) {
                    warn!("could not note that CS2 still runs: {why}");
                }
                if first {
                    lock(&RECOVERY_NOTES).push(Recovered::Cs2Running);
                }
            }
            Ok(Waited::Recovered(r)) => return note_recovery(Some(r)),
            Ok(Waited::Touched | Waited::Waiting) if first => {
                info!("an earlier session's CS2 settings wait until CS2 closes");
                lock(&RECOVERY_NOTES).push(Recovered::Cs2Running);
            }
            Ok(Waited::Touched | Waited::Waiting) => {}
            Err(e) if errors >= RECOVERY_TRIES => return failed(e),
            Err(_) => {}
        }
        first = false;
        std::thread::sleep(RECOVERY_POLL);
    }
}

/// Settings files nobody can tell whose changes they hold
/// ([`Recovery::kept`]).
struct SettingsQuestion {
    /// Where the copies from before are.
    dir: PathBuf,
    /// When they were made (unix seconds).
    created: u64,
    files: Vec<PathBuf>,
}

/// Which version of CS2's settings does the player want? Both are kept
/// either way. Not while a CS2 session has its own copy (a render runs, say):
/// the question comes once that is over.
pub fn settings_prompt(ctx: &bevy_egui::egui::Context, preview: &mut Preview, toasts: &mut Toasts) {
    if preview
        .settings_worker
        .as_ref()
        .is_some_and(std::thread::JoinHandle::is_finished)
        && let Some(done) = preview.settings_worker.take()
    {
        match done.join() {
            Ok(Ok(files)) => {
                for p in &files {
                    info!("put back {} (chosen)", p.display());
                }
                preview.settings_questions.remove(0);
                toasts.push("CS2's settings from before are back.".to_owned(), false);
            }
            // The question stays, to try again.
            Ok(Err(e)) => toasts.push(format!("Couldn't put CS2's settings back: {e:#}"), true),
            Err(_) => toasts.push("Couldn't put CS2's settings back.".to_owned(), true),
        }
    }
    let Some(q) = preview.settings_questions.first() else {
        return;
    };
    if default_pending_dir().join(RECORD).is_file() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match settings_question(ctx, q, now, preview.settings_worker.is_some()) {
        None => {}
        Some(false) => {
            preview.settings_questions.remove(0);
        }
        Some(true) => {
            let (dir, files) = (q.dir.clone(), q.files.clone());
            preview.settings_worker = Some(std::thread::spawn(move || {
                put_kept_back(&dir, &files, &default_pending_dir(), cs2_running())
            }));
        }
    }
}

/// What the files hold, in the player's words.
fn settings_in(files: &[PathBuf]) -> String {
    use sightline_hlae::guard::{MACHINE_CONVARS, USER_CONVARS, VIDEO};
    let has = |n: &str| files.iter().any(|p| p.file_name().is_some_and(|f| f == n));
    [
        (VIDEO, "video"),
        (MACHINE_CONVARS, "game"),
        (USER_CONVARS, "crosshair and other personal"),
    ]
    .iter()
    .filter(|(n, _)| has(n))
    .map(|(_, w)| *w)
    .collect::<Vec<_>>()
    .join(", ")
}

/// The question itself: `Some(true)` for the settings from before. Neither
/// answer is the suggested one.
fn settings_question(
    ctx: &bevy_egui::egui::Context,
    q: &SettingsQuestion,
    now: u64,
    busy: bool,
) -> Option<bool> {
    use bevy_egui::egui;
    let mut answer = None;
    egui::Modal::new(egui::Id::new("cs2-settings-question")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.heading("Which CS2 settings do you want?");
        ui.label(format!(
            "Sightline kept a copy of your settings when it went to open CS2 ({}). They have changed \
             since, and Sightline can't tell whether you or CS2 changed them.",
            crate::settings::ago(now, q.created),
        ));
        ui.add_space(4.0);
        ui.label(format!("Changed: {} settings.", settings_in(&q.files)));
        ui.label(format!(
            "The version you don't pick stays in {}.",
            q.dir.display()
        ));
        ui.add_space(8.0);
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal(|ui| {
                if ui.button("From before Sightline opened CS2").clicked() {
                    answer = Some(true);
                }
                if ui.button("As they are now").clicked() {
                    answer = Some(false);
                }
            });
        });
    });
    answer
}

#[derive(Resource)]
struct PlayAtStart(bool);

/// `--play-in-cs2`: Play once the demo has loaded.
fn play_at_start(
    mut once: ResMut<PlayAtStart>,
    mut preview: ResMut<Preview>,
    demo: Option<Res<DemoTimeline>>,
    status: Res<DemoStatus>,
) {
    if once.0 && demo.is_some() && matches!(*status, DemoStatus::Ready { .. }) {
        once.0 = false;
        preview.want = Some(Want::PlaySelected);
    }
}

/// What a Play of the selection would be.
enum Selected<'a> {
    Path(&'a CameraPath),
    Shot(&'a PovShot),
}

fn selected<'a>(doc: &'a Document, sel: &Selection) -> Option<Selected<'a>> {
    if let Some(shot) = sel.active_shot(doc) {
        return Some(Selected::Shot(shot));
    }
    sel.active(doc).map(Selected::Path)
}

/// Why Play can't run now, if it can't (for the button's tooltip).
pub fn play_blocker(
    demo_ready: bool,
    doc: &Document,
    sel: &Selection,
    rate: sightline_core::TickRate,
    rendering: bool,
    capturing: bool,
) -> Option<&'static str> {
    if !demo_ready {
        return Some("Open a demo first");
    }
    if rendering {
        return Some("A render is running");
    }
    if capturing {
        return Some("Capturing a body in CS2");
    }
    match selected(doc, sel) {
        None => Some("Select a POV shot or add a camera path"),
        Some(Selected::Path(p)) if p.evaluator(rate).is_none() => {
            Some("The active path needs more keys")
        }
        Some(Selected::Shot(s)) if s.account_id().is_none() => {
            Some("Bots have no SteamID, so CS2 can't watch them")
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn requests(
    mut preview: ResMut<Preview>,
    cfg: Res<AppConfig>,
    status: Res<DemoStatus>,
    demo: Option<Res<DemoTimeline>>,
    doc: Res<Document>,
    sel: Res<Selection>,
    project: Res<ProjectState>,
    user: Res<UserSettingsFile>,
    rec: Res<crate::record::Recorder>,
    capture: Res<crate::bodies::CaptureJob>,
    mut toasts: ResMut<Toasts>,
    reshade: Option<Res<crate::reshade_setup::ReShadeSetup>>,
) {
    // Still being checked counts as ready: the session refuses a missing one.
    let reshade_ready =
        !reshade.is_some_and(|r| matches!(r.status(), crate::reshade_setup::Status::Missing(_)));
    let Some(want) = preview.want.take() else {
        return;
    };
    let handle = preview.handle.clone();
    match want {
        Want::Relaunch => {
            preview.handle.close();
            preview.replay = true;
            return;
        }
        Want::Close => {
            preview.handle.close();
            preview.target = None;
            preview.unsettled.clear();
            preview.gone = false;
            return;
        }
        // What plays stays until CS2 has taken the Stop (`Preview::settle`).
        Want::Stop => {
            match handle.send(&Message::Stop) {
                Some(Ok(n)) => {
                    preview.play_n = Some((n, String::new()));
                    preview.newest = n;
                    preview.unsettled.push(Next {
                        n,
                        play: None,
                        gone: false,
                    });
                }
                Some(Err(e)) => {
                    toasts.push(format!("Play in CS2: couldn't send Stop: {e:#}"), true)
                }
                None => {}
            }
            return;
        }
        Want::PlaySelected => {}
    }
    let refuse = |toasts: &mut Toasts, why: String| toasts.push(why, true);
    if rec.busy() {
        return refuse(
            &mut toasts,
            "A render is running; Play in CS2 after it.".into(),
        );
    }
    if capture.running() {
        return refuse(
            &mut toasts,
            "A body capture is running in CS2; Play in CS2 after it.".into(),
        );
    }
    if recovering() {
        return refuse(
            &mut toasts,
            "Sightline is putting back CS2's settings from an earlier session; \
             try again in a moment."
                .into(),
        );
    }
    let (
        DemoStatus::Ready {
            path: demo_file, ..
        },
        Some(demo),
    ) = (&*status, demo)
    else {
        return refuse(&mut toasts, "Open a demo first.".into());
    };
    if let Some(why) = status.recording_refusal() {
        return refuse(&mut toasts, why.into());
    }
    let rate = demo.0.tick_rate();
    let Some(range) = demo.0.tick_range() else {
        return refuse(&mut toasts, "The demo has no ticks to play.".into());
    };
    let options = user.settings.preview.clone();
    let stage = preview.stage();
    if stage == Stage::Closing {
        return refuse(
            &mut toasts,
            "CS2 is closing; Play again once it has.".into(),
        );
    }
    let Some(target) = selected(&doc, &sel) else {
        return refuse(
            &mut toasts,
            "Select a POV shot or add a camera path.".into(),
        );
    };
    // A new session if none is open. The Play is built and checked before
    // CS2 is started, so a Play that can't be sent never launches it.
    let fresh = !stage.alive();
    let dir = new_session_dir(&sessions_root());
    let mut new_session = None;
    let mut guard = lock(&handle.0.session);
    let session = if fresh {
        match Session::create(&dir) {
            Ok(s) => new_session.insert(s),
            Err(e) => return refuse(&mut toasts, format!("Play in CS2: {e:#}")),
        }
    } else {
        // Nothing goes after Quit (see `PreviewHandle::send`); the lock is
        // held, so the flag can't change under us.
        if handle.0.quit.load(Ordering::SeqCst) {
            return refuse(
                &mut toasts,
                "CS2 is closing; Play again once it has.".into(),
            );
        }
        match guard.as_mut() {
            Some(s) => s,
            None => return,
        }
    };
    let render = &doc.render;
    // Depth of field: a new CS2 loads ReShade with this Play's values; an
    // open one shows them only if it was launched with the same.
    let wanted = match target {
        Selected::Path(p) => dof_of(render.visuals_of(p.visuals.as_ref())),
        Selected::Shot(s) => dof_of(render.visuals_of(s.visuals.as_ref())),
    };
    if fresh && wanted.is_some() && !reshade_ready {
        drop(guard);
        // The folder was made for this launch only, a moment ago.
        drop(new_session);
        let _ = std::fs::remove_dir_all(&dir);
        return refuse(
            &mut toasts,
            "Depth of field needs ReShade: install it in the HLAE window (Help > Install or \
             update HLAE)."
                .into(),
        );
    }
    let session_dof = if fresh { wanted } else { preview.dof };
    let built = match target {
        Selected::Path(p) => session.write_campath(p, rate).and_then(|campath| {
            play_path(
                p, campath, rate, demo_file, range, render, &options, &doc.names,
            )
            .map(|play| {
                (
                    play,
                    (Kind::Path, p.id, 0),
                    live_path(p, render, &options, &doc.names),
                )
            })
        }),
        Selected::Shot(s) => play_shot(s, rate, demo_file, range, render, &options, &doc.names)
            .map(|play| {
                (
                    play,
                    (shot_kind(s), s.id, s.player),
                    live_shot(s, render, &options, &doc.names),
                )
            }),
    };
    let (mut play, (kind, id, player), mut live) = match built {
        Ok(b) => b,
        Err(e) => {
            drop(guard);
            if fresh {
                let _ = std::fs::remove_dir_all(&dir);
            }
            return refuse(&mut toasts, format!("Play in CS2: {e:#}"));
        }
    };
    reshade_look(&mut play.look, session_dof, wanted);
    reshade_look(&mut live.look, session_dof, wanted);
    if !fresh && wanted.is_some() && wanted != session_dof {
        toasts.push(
            "This CS2 can't change depth of field: Relaunch to see it.",
            false,
        );
    }
    let name = play.name.clone();
    let sent = session.send(&Message::Play(Box::new(play)));
    if let Some(s) = new_session {
        if sent.is_err() {
            drop(guard);
            let _ = std::fs::remove_dir_all(&dir);
        } else {
            *guard = Some(s.clone());
            drop(guard);
            preview.pruned = 0;
            preview.in_force = None;
            preview.failed_said = false;
            // Message numbers start again at 1 in a new session.
            preview.said = None;
            preview.target = None;
            preview.sent = None;
            preview.pending_look = None;
            preview.gone = false;
            preview.unsettled.clear();
            preview.dof = wanted;
            preview.relaunch = false;
            let shared = &preview.handle.0;
            shared.quit.store(false, Ordering::SeqCst);
            shared.hlae_too_old.store(false, Ordering::SeqCst);
            *lock(&shared.stage) = Stage::Starting;
            let handle = preview.handle.clone();
            let installs = cfg.0.installs.clone();
            let opts = options.clone();
            let spawned = std::thread::Builder::new()
                .name("sightline-preview".into())
                .spawn(move || run_session(&handle, &installs, s, &opts, wanted));
            if let Err(e) = spawned {
                *lock(&preview.handle.0.session) = None;
                *lock(&preview.handle.0.stage) =
                    Stage::Failed(format!("could not start the preview thread: {e}"));
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
    } else {
        drop(guard);
    }
    match sent {
        Ok(n) => {
            preview.play_n = Some((n, name));
            preview.newest = n;
            // It becomes the target once CS2 has taken it (`Preview::settle`);
            // until then CS2 plays the one before.
            let target = Target {
                kind,
                id,
                player,
                doc: project.generation,
                demo: demo_id(&demo),
            };
            preview.unsettled.push(Next {
                n,
                play: Some((target, live)),
                gone: false,
            });
        }
        Err(e) => refuse(&mut toasts, format!("Play in CS2: {e:#}")),
    }
}

/// The depth of field a look asks for, as used; `None` when off.
fn dof_of(v: &sightline_core::visuals::VisualSettings) -> Option<DepthOfField> {
    v.dof.on.then(|| v.dof.sanitized())
}

/// In a CS2 launched with ReShade (`session`), switch it on for a look
/// that wants the same depth of field and off otherwise. Without ReShade
/// nothing (HLAE would only print an error).
fn reshade_look(
    l: &mut sightline_hlae::script::ShotLook,
    session: Option<DepthOfField>,
    wanted: Option<DepthOfField>,
) {
    if session.is_some() {
        sightline_hlae::render::switch_reshade(l, wanted.is_some() && wanted == session);
    }
}

/// The depth of field the playing target asks for now (`None` when off or
/// gone).
fn target_dof(target: &Target, doc: &Document) -> Option<DepthOfField> {
    let render = &doc.render;
    match target.kind {
        Kind::Path => doc
            .paths
            .iter()
            .find(|p| p.id == target.id)
            .and_then(|p| dof_of(render.visuals_of(p.visuals.as_ref()))),
        _ => doc
            .shots
            .iter()
            .find(|s| s.id == target.id)
            .and_then(|s| dof_of(render.visuals_of(s.visuals.as_ref()))),
    }
}

/// The look the playing target has now, if it is still in the same
/// document and demo and is still the same kind of item (and player).
fn current_look(
    target: &Target,
    doc: &Document,
    generation: u64,
    demo: Option<&DemoTimeline>,
    options: &PreviewOptions,
) -> Option<LiveLook> {
    if target.id == 0 || target.doc != generation || demo.map(demo_id) != Some(target.demo) {
        return None;
    }
    let render = &doc.render;
    if target.kind == Kind::Path {
        let p = doc.paths.iter().find(|p| p.id == target.id)?;
        Some(live_path(p, render, options, &doc.names))
    } else {
        let s = doc.shots.iter().find(|s| s.id == target.id)?;
        if shot_kind(s) != target.kind || s.player != target.player {
            return None;
        }
        Some(live_shot(s, render, options, &doc.names))
    }
}

/// The look to keep in step with: `now`, until the first time it is `None`
/// (the target went). From then on `None`, even if an item with its id
/// comes back, until the next Play or Stop clears `gone`.
fn latched(gone: &mut bool, now: Option<LiveLook>) -> Option<LiveLook> {
    if *gone {
        return None;
    }
    *gone = now.is_none();
    now
}

/// What to do with the look now: send it, wait, or nothing.
#[derive(Debug, PartialEq)]
enum LookStep {
    Nothing,
    Wait,
    Send,
}

/// `answered`: CS2 has answered the Play (any ack). `quiet_for`: how long
/// the pending look has been unchanged.
fn look_step(same_as_sent: bool, answered: bool, quiet_for: Duration) -> LookStep {
    if same_as_sent {
        LookStep::Nothing
    } else if !answered || quiet_for < LIVE_DEBOUNCE {
        LookStep::Wait
    } else {
        LookStep::Send
    }
}

/// Send the playing shot's look again when it changes (see the module docs).
fn live_look(
    mut preview: ResMut<Preview>,
    doc: Res<Document>,
    project: Res<ProjectState>,
    demo: Option<Res<DemoTimeline>>,
    user: Res<UserSettingsFile>,
) {
    // Plays not settled yet: note if a target goes (CS2 may take a while to
    // start), and send no look until they are settled.
    let options = &user.settings.preview;
    let preview = &mut *preview;
    for x in &mut preview.unsettled {
        if let Some((t, _)) = &x.play
            && !x.gone
        {
            x.gone = current_look(t, &doc, project.generation, demo.as_deref(), options).is_none();
        }
    }
    let Some(target) = preview.target.clone() else {
        preview.relaunch = false;
        return;
    };
    let wanted = target_dof(&target, &doc);
    preview.relaunch = wanted.is_some() && wanted != preview.dof;
    let session_dof = preview.dof;
    let found = current_look(
        &target,
        &doc,
        project.generation,
        demo.as_deref(),
        &user.settings.preview,
    )
    .map(|mut l| {
        reshade_look(&mut l.look, session_dof, wanted);
        l
    });
    let Some(now) = latched(&mut preview.gone, found) else {
        // Still playing in CS2 (Stop stays available); the status says to
        // Play again.
        preview.pending_look = None;
        return;
    };
    if preview.stage() != Stage::Open {
        return;
    }
    if preview.sent.as_ref() == Some(&now) {
        preview.pending_look = None;
        return;
    }
    // The debounce restarts each time the look changes.
    let at = match &preview.pending_look {
        Some((l, at)) if *l == now => *at,
        _ => Instant::now(),
    };
    // A Play or Stop CS2 hasn't answered: a Look now would replace it.
    let answered = preview.unsettled.is_empty();
    match look_step(false, answered, at.elapsed()) {
        LookStep::Nothing => {
            preview.pending_look = None;
            return;
        }
        LookStep::Wait => {
            preview.pending_look = Some((now, at));
            return;
        }
        LookStep::Send => {}
    }
    match preview.handle.send(&Message::Look(Box::new(now.clone()))) {
        Some(Ok(n)) => {
            preview.sent = Some(now);
            preview.pending_look = None;
            preview.newest = n;
        }
        Some(Err(e)) => warn!("could not send the look: {e:#}"),
        None => {}
    }
}

/// What to do about an exit asked for while CS2 was open.
#[derive(Debug, PartialEq)]
enum AfterClose {
    Nothing,
    /// CS2 has closed: ask to exit again, through the usual checks.
    Exit,
    /// CS2 never opened: stay open (the failure is toasted).
    Cancel,
}

fn after_close(stage: &Stage, exit_after: bool) -> AfterClose {
    match stage {
        _ if !exit_after || stage.alive() => AfterClose::Nothing,
        Stage::Failed(_) => AfterClose::Cancel,
        _ => AfterClose::Exit,
    }
}

/// The status line, toasts for problems, the guard's outcome, and exiting
/// once CS2 has closed.
fn status(
    mut preview: ResMut<Preview>,
    mut toasts: ResMut<Toasts>,
    mut commands: MessageWriter<AppCommand>,
) {
    if preview
        .last_poll
        .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
    {
        return;
    }
    preview.last_poll = Some(Instant::now());
    // From any launch: a render, Play in CS2, Test look or a body capture.
    for n in sightline_hlae::console_port::take_notices() {
        if n.warn {
            warn!("{}", n.text);
            toasts.push(n.text, true);
        } else {
            info!("{}", n.text);
        }
    }
    let notes = std::mem::take(&mut *lock(&RECOVERY_NOTES));
    for r in notes {
        let r = match r {
            Recovered::Done(r) => r,
            Recovered::Failed(e) => {
                toasts.push(
                    format!("Couldn't put back CS2's settings from an earlier session: {e}"),
                    true,
                );
                Recovery::default()
            }
            Recovered::Cs2Running => {
                toasts.push(WAITING_FOR_CS2.to_string(), false);
                Recovery::default()
            }
        };
        if !r.restored.is_empty() {
            toasts.push(
                format!(
                    "Put back {} CS2 settings file(s) an earlier {} left changed.",
                    r.restored.len(),
                    r.what
                ),
                false,
            );
        }
        if let Some(dir) = r.kept_dir {
            preview.settings_questions.push(SettingsQuestion {
                dir,
                created: r.created,
                files: r.kept,
            });
        }
    }
    if let Some(r) = lock(&preview.handle.0.restored).take() {
        match r {
            Ok(files) if !files.is_empty() => {
                info!(
                    "put back {} CS2 settings file(s) after the preview",
                    files.len()
                )
            }
            Ok(_) => {}
            Err(e) => toasts.push(format!("Couldn't put CS2's settings back: {e}"), true),
        }
    }
    let stage = preview.stage();
    if !stage.alive() {
        preview.target = None;
        preview.unsettled.clear();
        preview.in_force = None;
        preview.pending_look = None;
        preview.gone = false;
        preview.relaunch = false;
        // Relaunch: CS2 has closed and its settings are back.
        // Not while Sightline is closing: that would start CS2 again.
        if std::mem::take(&mut preview.replay) && stage == Stage::Off && !preview.exit_after {
            preview.want = Some(Want::PlaySelected);
        }
    }
    match after_close(&stage, preview.exit_after) {
        AfterClose::Nothing => {}
        AfterClose::Exit => {
            preview.exit_after = false;
            commands.write(AppCommand::FinishExit);
        }
        AfterClose::Cancel => {
            preview.exit_after = false;
            commands.write(AppCommand::CancelExit);
            toasts.push(
                "CS2 didn't open, so Sightline stayed open; close it again.".to_owned(),
                true,
            );
        }
    }
    let ready = lock(&preview.handle.0.session)
        .as_ref()
        .is_some_and(Session::ready);
    let play_n = preview.play_n.as_ref().map(|(n, _)| *n);
    let handle = preview.handle.clone();
    let session = lock(&handle.0.session);
    let acks_of = |n| session.as_ref().map_or_else(Vec::new, |s| s.acks(n));
    let acks = play_n.map_or_else(Vec::new, acks_of);
    preview.settle(acks_of);
    // Once the newest message has an answer CS2 has listed every earlier
    // one: their files can go, but those of the Play CS2 runs and of the
    // last Play or Stop sent ([`kept`]).
    let newest = preview.newest;
    if let Some(s) = session.as_ref()
        && preview.pruned < newest
        && !s.acks(newest).is_empty()
    {
        s.prune(newest, &kept(preview.in_force, &preview.unsettled, play_n));
        preview.pruned = newest;
    }
    drop(session);
    let name = preview
        .play_n
        .as_ref()
        .map(|(_, n)| n.clone())
        .unwrap_or_default();
    preview.line = if preview.gone && preview.unsettled.is_empty() && stage == Stage::Open {
        "Play again to preview this shot".to_owned()
    } else if preview.relaunch && stage == Stage::Open {
        "Depth of field changed: Relaunch CS2 to see it".to_owned()
    } else {
        status_line(&stage, ready, &acks, &name)
    };
    if let (Some((n, _)), Some(bad)) = (
        preview.play_n.clone(),
        acks.iter().copied().filter(|a| a.is_problem()).max(),
    ) && preview.said != Some((n, bad))
    {
        preview.said = Some((n, bad));
        toasts.push(format!("Play in CS2: {}", problem_text(bad)), true);
    }
    match &stage {
        Stage::Failed(why) if !preview.failed_said => {
            preview.failed_said = true;
            toasts.push(format!("Play in CS2: {why}"), true);
        }
        Stage::Starting => preview.failed_said = false,
        _ => {}
    }
}

fn problem_text(a: Ack) -> &'static str {
    match a {
        Ack::LoadFailed => "CS2 couldn't read the message.",
        Ack::NoPlayer => "that player isn't in the demo here.",
        Ack::PlayerSlow => "the spectator hasn't reached the player yet.",
        Ack::CampathFailed => "HLAE couldn't load the camera path.",
        Ack::DemoTimeout => "the demo didn't load within 2 minutes.",
        Ack::SeekTimeout => "the demo didn't reach the shot.",
        Ack::DemoGone => "the demo stopped playing.",
        Ack::BodyLost => "the body was lost in CS2; the camera holds its last view.",
        _ => "something went wrong.",
    }
}

/// One line for the toolbar's tooltip and the status chip.
pub fn status_line(stage: &Stage, ready: bool, acks: &[Ack], name: &str) -> String {
    match stage {
        Stage::Off => return String::new(),
        Stage::Failed(why) => return format!("Couldn't open CS2: {why}"),
        Stage::Closing => return "Closing CS2…".into(),
        Stage::Starting => return "Starting CS2…".into(),
        Stage::Open if !ready => return "CS2 is starting…".into(),
        Stage::Open => {}
    }
    let has = |a| acks.contains(&a);
    if let Some(bad) = acks.iter().copied().filter(|a| a.is_problem()).max() {
        return format!("{name}: {}", problem_text(bad));
    }
    if has(Ack::Stopped) {
        "Stopped".into()
    } else if has(Ack::Ended) {
        format!("{name}: ended")
    } else if has(Ack::Playing) || has(Ack::Looped) {
        format!("Playing {name}")
    } else if has(Ack::Seeking) {
        format!("Going to {name}…")
    } else if has(Ack::LoadingDemo) {
        "Loading the demo in CS2…".into()
    } else if acks.is_empty() && name.is_empty() {
        "CS2 is open".into()
    } else {
        format!("Sending {name}…")
    }
}

/// The session thread (see the module docs).
fn run_session(
    handle: &PreviewHandle,
    installs: &InstallPaths,
    session: Session,
    opts: &PreviewOptions,
    dof: Option<DepthOfField>,
) {
    let shared = &handle.0;
    let dir = session.dir.clone();
    let fail = |why: String| {
        warn!("Play in CS2: {why}");
        *lock(&shared.session) = None;
        let _ = std::fs::remove_dir_all(&dir);
        *lock(&shared.stage) = Stage::Failed(why);
    };
    let installs = match Installs::locate(installs) {
        Ok(i) => i,
        Err(e) => return fail(format!("{e:#}")),
    };
    if let Err(e) = check_min_version(&installs.hlae_dir) {
        shared.hlae_too_old.store(is_too_old(&e), Ordering::SeqCst);
        return fail(format!("{e:#}"));
    }
    let cmd = match session.command_line(opts.width, opts.height) {
        Ok(c) => c,
        Err(e) => return fail(format!("{e:#}")),
    };
    info!("Play in CS2: {cmd}");
    // Depth of field: ReShade with this launch's values in the session
    // folder (research §33.9).
    let reshade = match dof.map(|d| reshade_session(&dir, &d)) {
        None => None,
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => return fail(format!("{e:#}")),
    };
    let pending = default_pending_dir();
    // Refused while a CS2 runs; puts back what an earlier session left,
    // then keeps a copy on disk (one at a time with the start-up waiter).
    let guard = match recover_then_persist(&pending, &installs.steam_dir, "preview", note_recovery)
    {
        Ok(guard) => guard,
        Err(e) => return fail(format!("{e:#}")),
    };
    // No CS2 runs, so no other session folder is in use: remove those left a
    // day or more ago (here, off the UI thread).
    let stale = remove_stale_sessions(&sessions_root(), std::time::SystemTime::now(), &dir);
    if stale > 0 {
        info!("Play in CS2: removed {stale} old session folder(s)");
    }
    if let Err(e) = launch_with(&installs, &cmd, reshade.as_ref(), &pending) {
        put_back_when_closed();
        return fail(format!("{e:#}"));
    }
    *lock(&shared.stage) = Stage::Open;
    // Our CS2's process id, to know when it is gone.
    let began = Instant::now();
    let mut pid = None;
    while pid.is_none() && began.elapsed() < PID_WAIT {
        pid = cs2_pids().ok().and_then(|p| p.first().copied());
        if pid.is_none() {
            std::thread::sleep(WATCH);
        }
    }
    let _ = touch_pending(&pending, pid);
    let mut last_touch = Instant::now();
    let mut quit_at: Option<Instant> = None;
    let mut closed_at: Option<Instant> = None;
    let mut close_refused = false;
    let mut killed = false;
    loop {
        std::thread::sleep(WATCH);
        let alive = match pid {
            // A failed look is never "gone": tried again next time.
            Some(p) => cs2_pids().map_or(true, |all| all.contains(&p)),
            None => cs2_running(),
        };
        if !alive {
            break;
        }
        if last_touch.elapsed() >= TOUCH {
            last_touch = Instant::now();
            let _ = touch_pending(&pending, pid);
        }
        if shared.quit.load(Ordering::SeqCst) {
            *lock(&shared.stage) = Stage::Closing;
            let q = *quit_at.get_or_insert_with(Instant::now);
            if let Some(p) = pid {
                let pid = p.to_string();
                let step = close_step(
                    session.ready(),
                    q.elapsed(),
                    closed_at.map(|c: Instant| c.elapsed()),
                    close_refused,
                );
                match step {
                    CloseStep::Wait => {}
                    CloseStep::Close => {
                        closed_at = Some(Instant::now());
                        let ok = quiet("taskkill")
                            .args(["/PID", &pid])
                            .status()
                            .is_ok_and(|s| s.success());
                        close_refused = !ok;
                    }
                    CloseStep::Kill => {
                        if !killed {
                            info!("Play in CS2: forcing CS2 to close");
                        }
                        killed = true;
                        let _ = quiet("taskkill").args(["/F", "/PID", &pid]).status();
                    }
                }
            }
        }
    }
    *lock(&shared.stage) = Stage::Closing;
    // CS2 writes its settings files as it quits; it is gone now. Every file
    // goes back: nothing a preview changed should stay.
    let restored = guard.restore(true);
    match &restored {
        Ok(files) => {
            for p in files {
                info!("put back {}", p.display());
            }
            if let Err(e) = clear_pending(&pending) {
                warn!("could not remove {}: {e:#}", pending.display());
            }
        }
        Err(e) => warn!("could not put CS2's settings back: {e:#}"),
    }
    *lock(&shared.restored) = Some(restored.map_err(|e| format!("{e:#}")));
    *lock(&shared.session) = None;
    // Before `Off`, so a new Play can't race the removal.
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        warn!("could not remove {}: {e}", dir.display());
    }
    *lock(&shared.stage) = Stage::Off;
    info!("Play in CS2: CS2 closed");
}

/// ReShade for a session with depth of field: the verified install and the
/// session's `reshade` folder.
fn reshade_session(
    dir: &std::path::Path,
    dof: &DepthOfField,
) -> anyhow::Result<sightline_hlae::launch::ReShadeLaunch> {
    use sightline_hlae::reshade;
    match reshade::state(&reshade::default_tools_dir()) {
        reshade::State::Installed(i) => reshade::prepare_session(&dir.join("reshade"), &i, dof),
        reshade::State::NotInstalled => {
            anyhow::bail!("depth of field needs ReShade: install it in the HLAE window")
        }
        reshade::State::Broken(why) => anyhow::bail!("ReShade needs reinstalling: {why}"),
    }
}

/// The toolbar's Play in CS2 button, with Stop and Close CS2 beside it while
/// CS2 is open.
pub fn toolbar_buttons(ui: &mut bevy_egui::egui::Ui, preview: &mut Preview, blocker: Option<&str>) {
    use crate::theme;
    use bevy_egui::egui;
    let button =
        |text: &str| egui::Button::new(text).min_size(egui::vec2(0.0, theme::BUTTON_HEIGHT));
    let stage = preview.stage();
    if stage.alive() {
        if ui
            .add_enabled(stage == Stage::Open, button("Close CS2"))
            .on_hover_text("Close the preview CS2; its settings are put back")
            .clicked()
        {
            preview.want = Some(Want::Close);
        }
        if ui
            .add_enabled(preview.playing(), button("Stop"))
            .on_hover_text("Pause the demo in CS2 and undo the look")
            .clicked()
        {
            preview.want = Some(Want::Stop);
        }
        if preview.relaunch
            && stage == Stage::Open
            && ui
                .add(button("Relaunch"))
                .on_hover_text(
                    "Depth of field is set when CS2 starts: close this CS2 (its settings are \
                     put back) and play the selection in a new one",
                )
                .clicked()
        {
            preview.want = Some(Want::Relaunch);
        }
    }
    let label = if preview.playing() {
        "Play again in CS2"
    } else {
        "Play in CS2"
    };
    let tip = if preview.line.is_empty() {
        "Show the selected POV shot, or the active path, in CS2 with its look. \
         CS2 stays open: Play again at any time."
            .to_string()
    } else {
        preview.line.clone()
    };
    if matches!(stage, Stage::Failed(_)) && preview.handle.0.hlae_too_old.load(Ordering::SeqCst) {
        crate::hlae_setup::update_button(ui);
    }
    let enabled = blocker.is_none() && stage != Stage::Closing;
    if ui
        .add_enabled(enabled, button(label))
        .on_hover_text(tip)
        .on_disabled_hover_text(blocker.unwrap_or("CS2 is closing"))
        .clicked()
    {
        preview.want = Some(Want::PlaySelected);
    }
}

/// Words Settings' search finds the Play in CS2 page by.
pub fn settings_match(query: &str) -> bool {
    "play in cs2 preview live window size focus loop end look sky fog fov exposure".contains(query)
}

/// Settings > Play in CS2. Returns whether anything changed.
pub fn settings_page(ui: &mut bevy_egui::egui::Ui, o: &mut PreviewOptions) -> bool {
    use bevy_egui::egui;
    use sightline_hlae::cmdline::{MAX_HEIGHT, MAX_WIDTH, MIN_HEIGHT, MIN_WIDTH};
    use sightline_hlae::preview::{AtEnd, PREVIEW_HEIGHT, PREVIEW_WIDTH};
    let mut changed = false;
    ui.weak(
        "Play in CS2 opens CS2 beside Sightline and shows the selected POV shot, or the \
         active camera path, with the look its render gets. Nothing is recorded, and CS2 \
         stays open: Play again at any time.",
    );
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label("Window size");
        let before = (o.width, o.height);
        ui.add(
            egui::DragValue::new(&mut o.width)
                .range(MIN_WIDTH..=MAX_WIDTH)
                .speed(2.0)
                .clamp_existing_to_range(false),
        );
        ui.label("×");
        ui.add(
            egui::DragValue::new(&mut o.height)
                .range(MIN_HEIGHT..=MAX_HEIGHT)
                .speed(2.0)
                .clamp_existing_to_range(false),
        );
        // CS2's window needs even sides (`Cs2CommandLine::with_window`).
        o.width += o.width % 2;
        o.height += o.height % 2;
        if ui
            .add_enabled(
                (o.width, o.height) != (PREVIEW_WIDTH, PREVIEW_HEIGHT),
                egui::Button::new("Reset"),
            )
            .clicked()
        {
            (o.width, o.height) = (PREVIEW_WIDTH, PREVIEW_HEIGHT);
        }
        changed |= (o.width, o.height) != before;
    });
    ui.weak("Takes effect the next time CS2 opens. Renders use their own size.");
    ui.add_space(6.0);
    changed |= ui
        .checkbox(
            &mut o.keep_awake,
            "Keep CS2 playing smoothly while Sightline has the focus",
        )
        .on_hover_text(
            "Sets engine_no_focus_sleep 0 while a Play shows (put back afterwards), so CS2 \
             doesn't slow down in the background.",
        )
        .changed();
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("When a Play ends");
        changed |= ui
            .selectable_value(&mut o.at_end, AtEnd::Pause, "Pause on the last frame")
            .changed();
        changed |= ui
            .selectable_value(&mut o.at_end, AtEnd::Loop, "Play it again")
            .changed();
    });
    ui.add_space(10.0);
    ui.label(egui::RichText::new("The look").strong());
    ui.weak(
        "A Play uses the shot's own visual settings, else the project's (Render > Look): the \
         HUD and kill feed, the gun, the sky, fog, exposure, names and a POV or follow shot's \
         FOV and camera. Changes show in CS2 as you make them. Changing the flash setting \
         shows from the next Play.",
    );
    ui.add_space(4.0);
    ui.weak(
        "Not in the preview: the drawn crosshair and the colour grade. FFmpeg adds them to \
         the frames after a render.",
    );
    changed
}

#[cfg(test)]
mod tests {
    #[test]
    fn reshade_is_switched_only_in_a_cs2_that_has_it() {
        use super::{DepthOfField, dof_of, reshade_look};
        use sightline_core::visuals::VisualSettings;
        let mut v = VisualSettings::default();
        assert_eq!(dof_of(&v), None);
        v.dof = DepthOfField {
            on: true,
            focus: 1e9,
            blur: 0.5,
        };
        let d = dof_of(&v).unwrap();
        assert_eq!(d.focus, *sightline_core::visuals::DOF_FOCUS_RANGE.end());
        let other = DepthOfField { focus: 200.0, ..d };
        let cmds = |session, wanted| {
            let mut l = sightline_hlae::script::ShotLook::default();
            reshade_look(&mut l, session, wanted);
            l.commands
        };
        assert!(cmds(None, Some(d)).is_empty(), "no ReShade, no command");
        assert_eq!(cmds(Some(d), Some(d)), ["mirv_reshade enabled 1"]);
        assert_eq!(cmds(Some(d), None), ["mirv_reshade enabled 0"]);
        assert_eq!(
            cmds(Some(d), Some(other)),
            ["mirv_reshade enabled 0"],
            "other values wait for a relaunch"
        );
    }

    #[test]
    fn a_cs2_still_starting_is_closed_at_once() {
        let s = Duration::from_secs;
        // Before the script is ready: forced straight away.
        assert_eq!(close_step(false, s(0), None, false), CloseStep::Kill);
        // Ready: the script quits by itself; then a plain close, then forced.
        assert_eq!(close_step(true, s(1), None, false), CloseStep::Wait);
        let late = QUIT_GRACE + s(1);
        assert_eq!(close_step(true, late, None, false), CloseStep::Close);
        assert_eq!(close_step(true, late, Some(s(1)), false), CloseStep::Wait);
        let later = CLOSE_GRACE + s(1);
        assert_eq!(close_step(true, late, Some(later), false), CloseStep::Kill);
        // A plain close that was refused is forced on the next look.
        assert_eq!(close_step(true, late, Some(s(0)), true), CloseStep::Kill);
    }

    use super::*;

    #[test]
    fn the_status_line_follows_the_answers() {
        assert_eq!(status_line(&Stage::Off, false, &[], ""), "");
        assert_eq!(
            status_line(&Stage::Starting, false, &[], "A"),
            "Starting CS2…"
        );
        assert_eq!(
            status_line(&Stage::Open, false, &[], "A"),
            "CS2 is starting…"
        );
        assert_eq!(status_line(&Stage::Open, true, &[], ""), "CS2 is open");
        assert_eq!(
            status_line(&Stage::Open, true, &[Ack::Received], "A"),
            "Sending A…"
        );
        assert_eq!(
            status_line(&Stage::Open, true, &[Ack::Received, Ack::LoadingDemo], "A"),
            "Loading the demo in CS2…"
        );
        assert_eq!(
            status_line(
                &Stage::Open,
                true,
                &[Ack::Received, Ack::Seeking, Ack::Playing],
                "A"
            ),
            "Playing A"
        );
        assert_eq!(
            status_line(&Stage::Open, true, &[Ack::Playing, Ack::Ended], "A"),
            "A: ended"
        );
        assert_eq!(
            status_line(&Stage::Open, true, &[Ack::Playing, Ack::NoPlayer], "A"),
            "A: that player isn't in the demo here."
        );
        assert_eq!(status_line(&Stage::Closing, true, &[], "A"), "Closing CS2…");
    }

    #[test]
    fn an_exit_waits_for_cs2_and_is_dropped_if_it_never_opened() {
        assert_eq!(after_close(&Stage::Open, true), AfterClose::Nothing);
        assert_eq!(after_close(&Stage::Closing, true), AfterClose::Nothing);
        assert_eq!(after_close(&Stage::Off, false), AfterClose::Nothing);
        assert_eq!(after_close(&Stage::Off, true), AfterClose::Exit);
        assert_eq!(
            after_close(&Stage::Failed("x".into()), true),
            AfterClose::Cancel
        );
    }

    #[test]
    fn a_look_waits_for_the_play_and_for_quiet() {
        let s = Duration::from_millis;
        assert_eq!(look_step(true, true, s(999)), LookStep::Nothing);
        // CS2 hasn't answered the Play: a Look now would replace it.
        assert_eq!(look_step(false, false, s(999)), LookStep::Wait);
        assert_eq!(look_step(false, true, s(10)), LookStep::Wait);
        assert_eq!(look_step(false, true, LIVE_DEBOUNCE + s(1)), LookStep::Send);
    }

    #[test]
    fn the_playing_item_is_found_by_id_in_the_same_document_and_demo() {
        use sightline_core::Tick;
        let tl = DemoTimeline(Arc::new(sightline_demo::Timeline::default()));
        let other = DemoTimeline(Arc::new(sightline_demo::Timeline::default()));
        let mut doc = Document::default();
        let new = |id| {
            let mut s = PovShot::new("s", 76_561_198_000_000_001, Tick::new(0.0), Tick::new(64.0));
            s.id = id;
            s
        };
        doc.shots.push(new(7));
        let o = PreviewOptions::default();
        let t = Target {
            kind: Kind::Pov,
            id: 7,
            player: 76_561_198_000_000_001,
            doc: 3,
            demo: demo_id(&tl),
        };
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_some());
        // Reordered or renamed: still found.
        doc.shots[0].name = "renamed".into();
        doc.shots.insert(0, new(8));
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_some());
        // Another project, another demo, or deleted: gone.
        assert!(current_look(&t, &doc, 4, Some(&tl), &o).is_none());
        assert!(current_look(&t, &doc, 3, Some(&other), &o).is_none());
        // Made a follow shot, or another player's: not what CS2 shows.
        doc.shots[1].follow = Some(sightline_core::FollowCamera::default());
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_none());
        doc.shots[1].follow = None;
        doc.shots[1].player += 1;
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_none());
        doc.shots[1].player -= 1;
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_some());
        doc.shots.retain(|s| s.id != 7);
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_none());
    }

    fn target(id: u32) -> Target {
        Target {
            kind: Kind::Path,
            id,
            player: 0,
            doc: 0,
            demo: 1,
        }
    }

    fn play(n: u64) -> Next {
        let look = live_path(
            &CameraPath::new("p"),
            &Default::default(),
            &PreviewOptions::default(),
            &Default::default(),
        );
        Next {
            n,
            play: Some((target(n as u32), look)),
            gone: false,
        }
    }

    fn stop(n: u64) -> Next {
        Next {
            n,
            play: None,
            gone: false,
        }
    }

    /// Answers by message number.
    fn answers(list: &[(u64, &[Ack])]) -> impl Fn(u64) -> Vec<Ack> {
        let list: Vec<(u64, Vec<Ack>)> = list.iter().map(|(n, a)| (*n, a.to_vec())).collect();
        move |n| {
            list.iter()
                .find(|(m, _)| *m == n)
                .map(|(_, a)| a.clone())
                .unwrap_or_default()
        }
    }

    fn shown(p: &Preview) -> Option<u32> {
        p.target.as_ref().map(|t| t.id)
    }

    #[test]
    fn a_play_cs2_couldnt_load_leaves_the_running_one_in_force() {
        // Play 1 is taken: it is the target and its files are kept.
        let mut p = Preview {
            unsettled: vec![play(1)],
            ..Preview::default()
        };
        assert!(p.playing() && p.target.is_none());
        p.settle(answers(&[]));
        assert_eq!(p.unsettled.len(), 1, "not answered yet");
        p.settle(answers(&[(1, &[Ack::Received, Ack::Playing])]));
        assert_eq!((p.in_force, shown(&p)), (Some(1), Some(1)));
        // Play 2 fails to load: CS2 goes on with 1.
        p.unsettled.push(play(2));
        p.settle(answers(&[(2, &[Ack::LoadFailed])]));
        assert!(p.unsettled.is_empty());
        assert_eq!((p.in_force, shown(&p)), (Some(1), Some(1)));
        // Pruning keeps the running Play's files and the failed one's answers.
        assert_eq!(kept(p.in_force, &p.unsettled, Some(2)), vec![1, 2]);
        // Skipped likewise.
        p.unsettled.push(play(3));
        p.settle(answers(&[(3, &[Ack::Skipped])]));
        assert_eq!(p.in_force, Some(1));
        // A Play whose target went before CS2 answered stays gone once taken.
        let mut gone = play(4);
        gone.gone = true;
        p.unsettled.push(gone);
        p.settle(answers(&[(4, &[Ack::Received])]));
        assert!(p.gone && p.in_force == Some(4));
        assert_eq!(taken(&[Ack::Received, Ack::LoadFailed]), Taken::No);
    }

    #[test]
    fn a_stop_takes_effect_only_once_cs2_has_taken_it() {
        let mut p = Preview {
            unsettled: vec![play(1)],
            ..Preview::default()
        };
        p.settle(answers(&[(1, &[Ack::Received, Ack::Playing])]));
        // Stop sent: until CS2 answers, Play 1 still shows and Stop stays.
        p.unsettled.push(stop(2));
        p.settle(answers(&[]));
        assert!(p.playing() && shown(&p) == Some(1));
        // CS2 couldn't load it: Play 1 is still in force.
        p.settle(answers(&[(2, &[Ack::LoadFailed])]));
        assert_eq!((p.in_force, shown(&p)), (Some(1), Some(1)));
        assert!(p.playing() && p.unsettled.is_empty() && !p.gone);
        // Skipped the same.
        p.unsettled.push(stop(3));
        p.settle(answers(&[(3, &[Ack::Skipped])]));
        assert_eq!((p.in_force, shown(&p)), (Some(1), Some(1)));
        assert!(p.unsettled.is_empty());
        // A Stop CS2 takes: nothing plays, its own files are the ones kept.
        p.unsettled.push(stop(4));
        p.settle(answers(&[(4, &[Ack::Received, Ack::Stopped])]));
        assert_eq!((p.in_force, shown(&p)), (Some(4), None));
        assert!(!p.playing());
    }

    #[test]
    fn of_two_plays_sent_in_one_poll_the_newest_taken_wins() {
        let mut p = Preview {
            unsettled: vec![play(1)],
            ..Preview::default()
        };
        p.settle(answers(&[(1, &[Ack::Received, Ack::Playing])]));
        // Plays 2 and 3 are sent before the next poll. CS2 takes 2, and 3
        // fails to load: 2 is what runs, and its files are kept.
        p.unsettled.push(play(2));
        p.unsettled.push(play(3));
        assert_eq!(kept(p.in_force, &p.unsettled, Some(3)), vec![1, 2, 3]);
        p.settle(answers(&[
            (2, &[Ack::Received, Ack::Playing]),
            (3, &[Ack::LoadFailed]),
        ]));
        assert_eq!((p.in_force, shown(&p)), (Some(2), Some(2)));
        assert!(p.unsettled.is_empty());
        assert_eq!(kept(p.in_force, &p.unsettled, Some(3)), vec![2, 3]);
        // 2 taken while 3 hasn't answered yet: 2 runs, 3 still waits (and
        // its files stay), so no look goes out yet.
        p.unsettled.push(play(4));
        p.unsettled.push(play(5));
        p.settle(answers(&[(4, &[Ack::Received])]));
        assert_eq!(shown(&p), Some(4));
        assert_eq!(p.unsettled.iter().map(|x| x.n).collect::<Vec<_>>(), vec![5]);
        assert_eq!(kept(p.in_force, &p.unsettled, Some(5)), vec![4, 5]);
        // An older one that never answered is settled by a newer one taken.
        p.unsettled.push(play(6));
        p.unsettled.push(play(7));
        p.settle(answers(&[(5, &[Ack::Skipped]), (7, &[Ack::Received])]));
        assert_eq!((p.in_force, shown(&p)), (Some(7), Some(7)));
        assert!(p.unsettled.is_empty());
        // 8 never answers and 9 fails to load: 8 was passed over, so neither
        // waits any more and 7 stays in force.
        p.unsettled.push(play(8));
        p.unsettled.push(play(9));
        p.settle(answers(&[(9, &[Ack::LoadFailed])]));
        assert_eq!((p.in_force, shown(&p)), (Some(7), Some(7)));
        assert!(p.unsettled.is_empty());
    }

    #[test]
    fn nothing_is_written_after_quit() {
        let dir = crate::test_dir::TestDir::new("preview-quit");
        let s = Session::create(&dir.join("session")).unwrap();
        let session_dir = s.dir.clone();
        let h = PreviewHandle::default();
        *lock(&h.0.session) = Some(s);
        assert!(matches!(h.send(&Message::Stop), Some(Ok(1))));
        h.close();
        // A Look (or Play, Stop) after Quit would replace it: none is written.
        assert!(h.send(&Message::Stop).is_none());
        assert!(session_dir.join("msg-2.js").is_file(), "Quit is message 2");
        let quit = std::fs::read_to_string(session_dir.join("msg-2.js")).unwrap();
        assert!(quit.contains("quit"), "{quit}");
        assert!(!session_dir.join("msg-3.js").exists());
    }

    #[test]
    fn a_deleted_and_recreated_item_gets_no_look() {
        use sightline_core::Tick;
        let tl = DemoTimeline(Arc::new(sightline_demo::Timeline::default()));
        let o = PreviewOptions::default();
        let mut doc = Document::default();
        let mut shot = PovShot::new("s", 76_561_198_000_000_001, Tick::new(0.0), Tick::new(64.0));
        shot.id = 1;
        doc.shots.push(shot.clone());
        let t = Target {
            kind: Kind::Pov,
            id: 1,
            player: shot.player,
            doc: 0,
            demo: demo_id(&tl),
        };
        let mut gone = false;
        let look = |doc: &Document| current_look(&t, doc, 0, Some(&tl), &o);
        assert!(latched(&mut gone, look(&doc)).is_some());
        // Deleted, then a new shot of the same player takes the free id 1.
        doc.shots.clear();
        assert!(latched(&mut gone, look(&doc)).is_none() && gone);
        doc.shots.push(shot);
        assert!(look(&doc).is_some(), "the new shot matches the old one");
        assert!(latched(&mut gone, look(&doc)).is_none(), "but stays gone");
        // The next Play (or Stop) clears it.
        gone = false;
        assert!(latched(&mut gone, look(&doc)).is_some());
    }

    #[test]
    fn a_closed_preview_is_closed_at_once() {
        let h = PreviewHandle::default();
        assert!(h.close_and_wait(Duration::from_millis(1)));
        *lock(&h.0.stage) = Stage::Open;
        assert!(!h.close_and_wait(Duration::from_millis(1)), "still open");
        assert!(h.0.quit.load(Ordering::SeqCst));
    }

    /// Draw the settings question and click the button that says `button`.
    fn answer(button: Option<&str>) -> Option<bool> {
        use bevy_egui::egui::{self, Event, Modifiers, PointerButton, Shape};
        fn place(s: &Shape, text: &str) -> Option<egui::Pos2> {
            match s {
                Shape::Text(t) if t.galley.text() == text => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                Shape::Vec(v) => v.iter().find_map(|s| place(s, text)),
                _ => None,
            }
        }
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0));
        let mut said = None;
        let mut pass = |events: Vec<Event>| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let q = SettingsQuestion {
                    dir: PathBuf::from("C:/copies/guard-kept-1"),
                    created: 0,
                    files: vec![PathBuf::from("C:/cfg/cs2_video.txt")],
                };
                said = settings_question(ui.ctx(), &q, 7200, false).or(said);
            });
            out.textures_delta.clear();
            out
        };
        pass(Vec::new());
        pass(Vec::new());
        let out = pass(Vec::new());
        let at = button.map_or(egui::pos2(5.0, 5.0), |b| {
            out.shapes
                .iter()
                .find_map(|s| place(&s.shape, b))
                .expect("the button")
        });
        let press = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        pass(vec![Event::PointerMoved(at)]);
        pass(vec![press(true)]);
        pass(vec![press(false)]);
        pass(Vec::new());
        said
    }

    #[test]
    fn the_settings_question_names_what_changed() {
        let f = |n: &str| PathBuf::from("C:/cfg").join(n);
        assert_eq!(settings_in(&[f("cs2_video.txt")]), "video");
        assert_eq!(
            settings_in(&[f("cs2_user_convars_0_slot0.vcfg"), f("cs2_video.txt")]),
            "video, crosshair and other personal"
        );
    }

    #[test]
    fn the_settings_question_takes_only_a_clear_answer() {
        assert_eq!(answer(Some("From before Sightline opened CS2")), Some(true));
        assert_eq!(answer(Some("As they are now")), Some(false));
        // A click beside it is no answer: it stays.
        assert_eq!(answer(None), None);
    }
}
