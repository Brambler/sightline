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
//!   gone until the next Play or Stop, and the bar says why ([`Gone`]).
//!   Path and time edits need Play again.
//! - **Play list** ([`list`]): shot after shot, each an ordinary Play, the
//!   next one when CS2 says that the last has ended.
//! - **What the user is told** ([`state`]): each Play keeps the item's
//!   camera as it was at the click, and [`view`] compares it with the
//!   project once a frame. The bar, the marks in the shot list and the
//!   add-on channel all read the one [`Cs2View`] it leaves.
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
//!   field in a session without ReShade, plays without it and the bar
//!   offers Restart CS2 ([`Want::Restart`]; never by itself), which plays
//!   the same item in a new one. Everything that could refuse it is checked
//!   before the open one is closed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use bevy::ecs::system::SystemParam;
use bevy::prelude::{
    App, IntoScheduleConfigs, MessageWriter, Plugin, Query, Real, Res, ResMut, Resource, Startup,
    Time, Update, Window, With, info, warn,
};
use bevy::window::PrimaryWindow;
use sightline_core::visuals::DepthOfField;
use sightline_core::{CameraPath, PovShot, Tick, TickRate};
use sightline_hlae::guard::{
    KeptSettings, RECORD, Recovery, Waited, clear_pending, default_pending_dir, note_convars_back,
    own_pending, pending_stamp, put_kept_back, recover_then_persist, touch_pending, wait_tick,
};
use sightline_hlae::launch::{InstallPaths, Installs, cs2_pids, cs2_running, launch_with, quiet};
use sightline_hlae::preview::{
    Ack, AtEnd, LiveLook, Message, Play, PreviewOptions, Session, live_path, live_shot,
    new_session_dir, play_path, play_shot, remove_stale_sessions, sessions_root,
};
use sightline_hlae::update::{check_min_version, is_too_old};

use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor::{ProjectState, Selection};
use crate::files::AppCommand;
use crate::menu::Toasts;
use crate::project::Document;
use crate::settings::UserSettingsFile;

mod bar;
mod list;
#[cfg(test)]
mod session_tests;
mod state;

pub use bar::panel;
pub(crate) use list::InCs2;
pub use list::Source;
#[cfg(test)]
pub use state::Mark;
pub use state::{Blocked, Cs2View, Id, Stage};
use state::{Camera, Facts, Gone, Left, Note, Shown, Versions, cs2_view, has_played, problem_text};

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
        app.init_resource::<Preview>().add_systems(
            Update,
            (list::clicks, requests, list::step, live_look, status, view).chain(),
        );
        if !self.quiet {
            app.add_systems(Startup, recover_at_start);
        }
        if self.play_at_start {
            app.insert_resource(PlayAtStart(true))
                .add_systems(Update, play_at_start.before(list::clicks));
        }
    }
}

#[derive(Default)]
struct Shared {
    stage: Mutex<Stage>,
    session: Mutex<Option<Session>>,
    /// Quit was asked for.
    quit: AtomicBool,
    /// The last launch was refused because HLAE is older than
    /// `update::MIN_VERSION`: the bar offers "Update HLAE".
    hlae_too_old: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `record` needs to close the preview before a render.
#[derive(Clone, Default)]
pub struct PreviewHandle(Arc<Shared>);

impl PreviewHandle {
    /// Closing from the click on: the session's thread notices a moment
    /// later.
    pub fn stage(&self) -> Stage {
        match lock(&self.0.stage).clone() {
            Stage::Open if self.0.quit.load(Ordering::SeqCst) => Stage::Closing,
            stage => stage,
        }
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
    /// This item, whatever is selected: Play again.
    PlayShown(Which),
    Stop,
    Close,
    /// Close CS2, then Play this item in a new one (its depth of field
    /// changed).
    Restart(Which),
    /// These one after the other, from this one or from the start.
    PlayList(Source, Option<Id>),
    /// For the list that plays.
    List(sightline_hlae::play_list::Click),
}

/// An item of the project that was open when it was picked. Another project
/// reuses ids, and another demo is another match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Which {
    pub id: Id,
    /// `ProjectState::generation`.
    pub doc: u64,
    /// [`demo_id`].
    pub demo: usize,
}

impl Which {
    /// Why it can't be played any more, if it can't.
    fn gone(&self, doc: &Document, generation: u64, demo: Option<&DemoTimeline>) -> Option<Gone> {
        if self.doc != generation || demo.map(demo_id) != Some(self.demo) {
            return Some(Gone::Reopened);
        }
        find(doc, self.id).is_none().then_some(Gone::Deleted)
    }
}

/// Restart CS2 was clicked: what to play once CS2 has closed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Replay {
    which: Which,
    /// It went while CS2 was closing (latched: its id may be reused).
    gone: Option<Gone>,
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
/// for a shot, its player. A shot keeps its id when it becomes another kind
/// or gets another player, so those must match too.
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
    /// What CS2 does at its end, when that isn't what Settings says: a
    /// Look must carry the same as the Play did.
    at_end: Option<AtEnd>,
}

impl Target {
    fn which(&self) -> Which {
        Which {
            id: match self.kind {
                Kind::Path => Id::Path(self.id),
                Kind::Pov | Kind::Follow => Id::Shot(self.id),
            },
            doc: self.doc,
            demo: self.demo,
        }
    }
}

/// The address `Target::demo` compares.
pub(crate) fn demo_id(demo: &DemoTimeline) -> usize {
    Arc::as_ptr(&demo.0) as usize
}

/// A Play or Stop sent but not settled yet ([`Preview::settle`]).
#[derive(Clone, Debug)]
struct Next {
    n: u64,
    /// `None` for a Stop.
    play: Option<Sent>,
    /// Its target went while CS2 hadn't answered yet (latched like
    /// [`Preview::gone`], which it becomes once taken).
    gone: Option<Gone>,
}

/// A Play as it was sent.
#[derive(Clone, Debug)]
struct Sent {
    target: Target,
    look: LiveLook,
    camera: Camera,
    name: String,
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
/// (`play_n`, whose answer may be that it couldn't be loaded).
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

/// Add-ons [`Preview::note_blocked`] keeps apart; more than anybody installs.
const MAX_BLOCKED: usize = 64;

#[derive(Resource, Default)]
pub struct Preview {
    handle: PreviewHandle,
    pub want: Option<Want>,
    /// What CS2 plays now (a Play it has taken), for live looks.
    target: Option<Target>,
    /// Its name and camera, as CS2 has them.
    has: Option<(String, Camera)>,
    /// CS2's answers to it.
    acks: Vec<Ack>,
    /// The script in CS2 has started.
    ready: bool,
    /// The last message that wasn't a Look.
    play_n: Option<u64>,
    /// Plays and Stops sent and not settled yet, oldest first; one becomes
    /// `target` and `in_force` only once CS2 has taken it ([`Taken`]).
    unsettled: Vec<Next>,
    /// The Play or Stop CS2 runs now: its files are kept (`Session::prune`).
    in_force: Option<u64>,
    /// The last look sent.
    sent: Option<LiveLook>,
    /// Its message, until CS2 has answered it; `None` for the Play's own.
    look_n: Option<u64>,
    /// CS2 couldn't load it, so it shows an older one.
    look_failed: bool,
    /// A look not sent yet, and when it last changed (the debounce restarts
    /// with each change).
    pending_look: Option<(LiveLook, Instant)>,
    /// The playing item is no longer in the document, is another item now,
    /// or the demo changed (it still plays in CS2 until Stop). Stays set
    /// until the next Play or Stop.
    gone: Option<Gone>,
    /// The newest message sent (Play, Stop or Look).
    newest: u64,
    /// Files of messages before this one were removed (`Session::prune`).
    pruned: u64,
    /// The Play or Stop CS2 couldn't load, toasted once.
    said: Option<u64>,
    /// Ask to exit again once CS2 has closed (`AppCommand::FinishExit`,
    /// which runs the exit checks again). Cleared when the session fails.
    pub exit_after: bool,
    last_poll: Option<Instant>,
    /// The depth of field this CS2 was launched with (ReShade loaded), if
    /// any.
    dof: Option<DepthOfField>,
    /// What plays wants depth of field this CS2 can't show.
    restart: bool,
    /// Play this once CS2 has closed ([`Want::Restart`]).
    replay: Option<Replay>,
    /// From Restart CS2 until the new CS2 is ready, or closes before that.
    restarting: bool,
    /// Why Restart CS2 left CS2 closed.
    not_restarted: Option<String>,
    /// The user closed the bar that says CS2 didn't open.
    dismissed: bool,
    versions: Versions,
    /// Play list or Play queue in CS2.
    list: Option<list::Listing>,
    /// What add-ons were refused because of this CS2, one for each add-on.
    blocked: Vec<Blocked>,
    /// How long what × hides now ([`Cs2View::cross`]) has been in the bar.
    cross_for: Duration,
    view: Cs2View,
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

    /// An item as it is now is about to go to CS2, but hasn't yet:
    /// one of the Play buttons or Restart was clicked, or CS2 is closing to
    /// open again.
    /// Every step from the click to [`Stage::Starting`] is covered, so
    /// nobody else can change what CS2 opens.
    pub fn replaying(&self) -> bool {
        self.replay.is_some()
            || matches!(
                self.want,
                Some(
                    Want::Restart(_)
                        | Want::PlayShown(_)
                        | Want::PlaySelected
                        | Want::PlayList(..)
                        | Want::List(_)
                )
            )
            || self.list.as_ref().is_some_and(list::Listing::is_due)
    }

    /// What the bar and the shot list show.
    pub fn view(&self) -> &Cs2View {
        &self.view
    }

    /// The same for the add-on channel; `None` when no CS2 of ours is there.
    pub fn for_add_ons(&self) -> Option<sightline_remote::Cs2Info> {
        use sightline_remote::{Cs2Edits, Cs2Info, Cs2Stage, Item};
        let stage = self.stage();
        // Close may be clicked while CS2 still starts: the stage stays
        // `Starting` until it has.
        let closing = match stage {
            Stage::Closing => true,
            Stage::Starting | Stage::Open => self.handle.0.quit.load(Ordering::SeqCst),
            Stage::Off | Stage::Failed(_) => false,
        };
        let stage = match (stage, &self.view.left) {
            // Between the two CS2s of a Restart none is open.
            (_, Left::Restarting) => Cs2Stage::Restarting,
            _ if closing => Cs2Stage::Closing,
            (Stage::Closing, _) => Cs2Stage::Closing,
            (Stage::Starting, _) => Cs2Stage::Starting,
            (Stage::Open, _) if !self.ready => Cs2Stage::Starting,
            (Stage::Open, _) => Cs2Stage::Open,
            (Stage::Off | Stage::Failed(_), _) => return None,
        };
        let list = self.list.as_ref().is_some_and(list::Listing::running);
        Some(Cs2Info {
            stage,
            shows: self.view.showing.map(|id| match id {
                Id::Path(id) => Item::Path(id),
                Id::Shot(id) => Item::Shot(id),
            }),
            older: self.view.older,
            restart: self.view.restart,
            list,
            edits: if closing || list {
                Cs2Edits::AllRefused
            } else {
                Cs2Edits::ShownRefused
            },
        })
    }

    /// What CS2 plays, for Play again and Restart. `None` once that item is
    /// gone: another one may have its id.
    pub fn shown(&self) -> Option<Which> {
        let gone = matches!(self.gone, Some(Gone::Deleted | Gone::Reopened));
        let target = self.target.as_ref().filter(|_| !gone);
        target.map(Target::which)
    }

    /// An add-on's edit was refused because of CS2, `on` being the item it
    /// shows if that is why. `add_on` is its install: only after a quiet minute
    /// does trying again, whatever the reason, give it new time in the bar, and
    /// × stays.
    pub fn note_blocked(&mut self, add_on: &str, name: &str, what: String, on: Option<Id>) {
        let mut b = match self.blocked.iter().position(|b| b.add_on == add_on) {
            Some(i) => self.blocked.remove(i),
            None if self.blocked.len() >= MAX_BLOCKED => return,
            None => Blocked {
                add_on: add_on.to_owned(),
                who: crate::remote::text::the_add_on(name),
                what: String::new(),
                on: None,
                seen: Duration::ZERO,
                quiet: Duration::ZERO,
                hidden: false,
                over: false,
            },
        };
        b.what = what;
        b.on = on;
        b.over = false;
        if b.quiet >= state::BLOCKED_AGAIN {
            b.seen = Duration::ZERO;
        }
        b.quiet = Duration::ZERO;
        // The last one is the one that tried last.
        self.blocked.push(b);
    }

    /// The blocked edit to show: one after the other while they have time
    /// left, so no add-on can keep another one's from the user. Then the one
    /// that tried last, but never so briefly that × can't be used.
    fn blocked(&self) -> Option<&Blocked> {
        let mut all = self.blocked.iter().filter(|b| !b.hidden && !b.over);
        let has_time = |b: &&Blocked| b.seen < state::BLOCKED_FIRST;
        let now = self.view.cross();
        let now = all.clone().find(|b| Some(b.add_on.as_str()) == now);
        now.filter(has_time)
            .or_else(|| all.clone().find(has_time))
            .or_else(|| now.filter(|_| self.cross_for < state::BLOCKED_LEAST))
            .or_else(|| all.next_back())
    }

    /// Restart closed CS2, and the new one can't start after all. The bar puts
    /// "Couldn't restart CS2:" before `why`, so a toast's own start goes.
    fn restart_failed(&mut self, why: &str) {
        self.restarting = false;
        self.dismissed = false;
        let why = why.strip_prefix("Play in CS2: ").unwrap_or(why);
        self.not_restarted = Some(why.to_owned());
    }

    /// What CS2 plays, and what it may play once it has answered.
    fn targets(&self) -> impl Iterator<Item = &Target> {
        let plays = self.unsettled.iter().filter_map(|x| x.play.as_ref());
        self.target.iter().chain(plays.map(|p| &p.target))
    }

    /// What an add-on's edit has to leave alone ([`OnAir::touched`]).
    pub fn on_air<'a>(
        &'a self,
        generation: u64,
        demo: Option<&'a DemoTimeline>,
        options: &'a PreviewOptions,
    ) -> OnAir<'a> {
        let targets = if self.alive() {
            self.targets().filter(|t| t.doc == generation).collect()
        } else {
            Vec::new()
        };
        OnAir {
            targets,
            generation,
            demo,
            options,
        }
    }

    /// The notes about items CS2 no longer shows go. What the add-ons have had
    /// of the bar stays counted, or another item would give them a new start.
    fn end_old_refusals(&mut self, generation: u64) {
        let ours = self.targets().filter(|t| t.doc == generation);
        let shown: Vec<Id> = ours.map(|t| t.which().id).collect();
        for b in &mut self.blocked {
            b.over |= b.on.is_some_and(|id| !shown.contains(&id));
        }
    }

    /// × on the bar: hides what is on screen, so what this add-on tries while
    /// this CS2 is there, or that CS2 didn't open. Not what has only just come:
    /// that click was meant for what was there before.
    pub fn dismiss(&mut self) {
        if self.cross_for < state::CROSS_AFTER {
            return;
        }
        match self.view.cross() {
            Some("") => self.dismissed = true,
            Some(add_on) => {
                if let Some(b) = self.blocked.iter_mut().find(|b| b.add_on == add_on) {
                    b.hidden = true;
                }
            }
            None => {}
        }
    }

    /// The last launch was refused because HLAE is too old.
    pub fn hlae_too_old(&self) -> bool {
        self.handle.0.hlae_too_old.load(Ordering::SeqCst)
    }

    /// Nothing plays, and nothing is on its way to CS2.
    fn forget_play(&mut self) {
        self.target = None;
        self.has = None;
        self.acks.clear();
        self.unsettled.clear();
        self.in_force = None;
        self.sent = None;
        self.look_n = None;
        self.look_failed = false;
        self.pending_look = None;
        self.gone = None;
        self.restart = false;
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
        self.look_n = None;
        self.look_failed = false;
        self.acks.clear();
        self.gone = x.gone;
        match x.play {
            Some(p) => {
                self.target = Some(p.target);
                self.has = Some((p.name, p.camera));
                self.sent = Some(p.look);
            }
            None => {
                self.target = None;
                self.has = None;
                self.gone = None;
            }
        }
    }

    /// Note which version CS2 has, by its answers to the Play in force and
    /// to the newest Look.
    fn note_versions(&mut self, acks_of: impl Fn(u64) -> Vec<Ack>) {
        let (Some(n), Some(target), Some((_, has))) = (self.in_force, &self.target, &mut self.has)
        else {
            return;
        };
        let before = has_played(&self.acks);
        self.acks = acks_of(n);
        let now = has_played(&self.acks);
        let mut new = now && !before;
        if let Some(look) = self.look_n {
            let acks = acks_of(look);
            if acks.contains(&Ack::LoadFailed) {
                self.look_failed = true;
            } else if acks.contains(&Ack::LookApplied)
                && let Some(sent) = &self.sent
            {
                has.take_live(sent.fov, sent.follow);
                new |= now;
            }
            if !acks.is_empty() {
                self.look_n = None;
            }
        }
        // Another item may have its id by now.
        if new && self.gone.is_none() {
            self.versions.played(target.which().id, has);
        }
    }
}

/// Set by a recovery thread while it waits to put an earlier session's
/// settings back; no new CS2 is started meanwhile.
static RECOVERING: AtomicBool = AtomicBool::new(false);

pub fn recovering() -> bool {
    RECOVERING.load(Ordering::SeqCst)
}

impl Preview {
    /// The player hasn't said yet which of CS2's settings they want: a start
    /// now would take the wrong ones for theirs.
    pub fn asks_about_settings(&self) -> bool {
        !self.settings_questions.is_empty() || self.settings_worker.is_some()
    }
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

/// How many waiters for this Sightline's own copy run ([`start_waiter`]).
static PUTTING_BACK: AtomicUsize = AtomicUsize::new(0);

/// The settings of a CS2 this Sightline started aren't back yet: it is still
/// open, or the first try failed. A headless render doesn't quit before they
/// are back, or can't be put back for now ([`RECOVERY_TRIES`]).
pub fn putting_back() -> bool {
    PUTTING_BACK.load(Ordering::SeqCst) > 0
}

/// How a waiter ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaiterEnd {
    PutBack,
    /// Some files hold changes nobody can tell the origin of, so they were
    /// left alone and the copy was kept ([`Recovery::kept_dir`]).
    LeftAlone,
    /// The copy was gone, or another Sightline's.
    TakenOver,
}

/// How the last waiter for this Sightline's own copy ended.
static WAITER_END: Mutex<Option<WaiterEnd>> = Mutex::new(None);

pub fn waiter_end() -> Option<WaiterEnd> {
    *lock(&WAITER_END)
}

/// Have this Sightline's copy of CS2's settings put back once no CS2 runs:
/// HLAE failed after it had started one, or a CS2 couldn't be closed.
/// Nothing to do when there is none, or only another Sightline's. Nothing is
/// ended here.
pub fn put_back_when_closed() {
    start_waiter(default_pending_dir(), cs2_pids);
}

/// A session's CS2 has closed: put its settings back, drop the copy and let
/// other Sightlines at it. If that fails (Steam's sync may hold a file just
/// now), the waiter goes on trying and tells the player should it keep
/// failing, so the error is only for the log and the render's report.
/// `convars`: see [`SettingsGuard::restore`].
pub fn settings_back(kept: KeptSettings, convars: bool) -> anyhow::Result<Vec<PathBuf>> {
    settings_back_in(kept, convars, default_pending_dir(), cs2_pids)
}

fn settings_back_in(
    kept: KeptSettings,
    convars: bool,
    pending: PathBuf,
    cs2: fn() -> anyhow::Result<Vec<u32>>,
) -> anyhow::Result<Vec<PathBuf>> {
    // For the waiter, or the next start. A setting the player changed in that
    // CS2 stays, as it does when the first try works.
    if !convars && let Err(e) = note_convars_back(&pending) {
        warn!("could not note which of CS2's settings are back: {e:#}");
    }
    let restored = kept.restore(convars);
    match &restored {
        Ok(files) => {
            for p in files {
                info!("put back {}", p.display());
            }
            if let Err(e) = clear_pending(&pending) {
                warn!("could not remove {}: {e:#}", pending.display());
            }
        }
        Err(e) => warn!("could not put CS2's settings back yet: {e:#}"),
    }
    drop(kept);
    // Nothing to do once the copy is gone.
    start_waiter(pending, cs2);
    restored
}

fn start_waiter(dir: PathBuf, cs2: fn() -> anyhow::Result<Vec<u32>>) {
    let Some(stamp) = own_pending(&dir) else {
        return;
    };
    PUTTING_BACK.fetch_add(1, Ordering::SeqCst);
    let spawned = std::thread::Builder::new()
        .name("sightline-guard-wait".into())
        .spawn(move || {
            // Once, whether it ends or only slows down.
            let waited_for = AtomicBool::new(true);
            let done = || {
                if waited_for.swap(false, Ordering::SeqCst) {
                    PUTTING_BACK.fetch_sub(1, Ordering::SeqCst);
                }
            };
            let end = wait_and_put_back(&dir, Some(stamp), cs2, |look| {
                if look == Look::Failing {
                    done();
                }
            });
            *lock(&WAITER_END) = Some(end);
            done();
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
/// is a later session's. A copy another open Sightline looks after is left
/// to it. Only the first look holds Plays, renders and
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
            wait_and_put_back(&dir, None, cs2_pids, |_| done());
            done();
        });
    if spawned.is_err() {
        RECOVERING.store(false, Ordering::SeqCst);
    }
}

/// After this many failures in a row the waiter tells the player and looks
/// only every [`RECOVERY_SLOW`]. Fewer pass by themselves: Steam's sync can
/// hold a file just as CS2 quits.
const RECOVERY_TRIES: u32 = 5;

/// How often a waiter that keeps failing tries again. Well under
/// `guard::RECOVER_SLACK_SECS`, so a CS2 still open stays noted once it can
/// be again.
const RECOVERY_SLOW: Duration = Duration::from_secs(30);

/// How the waiter's last look went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Fine,
    /// [`RECOVERY_TRIES`] or more failed in a row.
    Failing,
}

/// The waiter: put the copy in `dir` back once no CS2 runs, and say what
/// happened in [`RECOVERY_NOTES`]. `stamp`: the copy it is for, or the one
/// that is there. `looked` runs after each look.
///
/// **It never gives up while Sightline is open.** Nobody else would note a
/// CS2 that still runs, or the player's own started later, so what is put
/// back at the next start could be the wrong version.
fn wait_and_put_back(
    dir: &std::path::Path,
    stamp: Option<u64>,
    cs2: fn() -> anyhow::Result<Vec<u32>>,
    looked: impl Fn(Look),
) -> WaiterEnd {
    let note = |r| match r {
        Recovered::Done(r) => note_recovery(Some(r)),
        r => lock(&RECOVERY_NOTES).push(r),
    };
    wait_loop(dir, stamp, cs2, std::thread::sleep, looked, note)
}

/// [`wait_and_put_back`] with what it looks at, how it sleeps and where its
/// notes go.
fn wait_loop(
    dir: &std::path::Path,
    mut stamp: Option<u64>,
    cs2: impl Fn() -> anyhow::Result<Vec<u32>>,
    sleep: impl Fn(Duration),
    looked: impl Fn(Look),
    note: impl Fn(Recovered),
) -> WaiterEnd {
    let mut told_running = false;
    let mut told_busy = false;
    let mut told_cant = false;
    let mut told_failed = false;
    let mut touch_failed = false;
    let mut errors = 0;
    loop {
        let step = match stamp.map_or_else(|| pending_stamp(dir), |s| Ok(Some(s))) {
            Ok(None) => return WaiterEnd::TakenOver,
            Ok(Some(s)) => {
                stamp = Some(s);
                wait_tick(dir, s, &cs2)
            }
            Err(e) => Err(e),
        };
        errors = if step.is_err() { errors + 1 } else { 0 };
        let look = if errors >= RECOVERY_TRIES {
            Look::Failing
        } else {
            Look::Fine
        };
        let mut waits = false;
        match step {
            Ok(Waited::Stopped) => return WaiterEnd::TakenOver,
            Ok(Waited::Recovered(r)) => {
                let end = if r.kept_dir.is_some() {
                    WaiterEnd::LeftAlone
                } else {
                    WaiterEnd::PutBack
                };
                note(Recovered::Done(r));
                return end;
            }
            Ok(Waited::Busy) => {
                if !std::mem::replace(&mut told_busy, true) {
                    info!("another Sightline looks after CS2's settings");
                }
            }
            // Goes on: the next look tries again.
            Ok(Waited::TouchFailed(why)) => {
                if !std::mem::replace(&mut touch_failed, true) {
                    warn!("could not note that CS2 still runs: {why}");
                }
                waits = true;
            }
            Ok(Waited::Touched | Waited::Waiting) => waits = true,
            Ok(Waited::CantTell) => {
                if !std::mem::replace(&mut told_cant, true) {
                    warn!("can't tell whether CS2 runs; its settings wait");
                }
            }
            Err(e) if look == Look::Failing && !std::mem::replace(&mut told_failed, true) => {
                warn!("could not put back CS2's settings from an earlier session: {e:#}");
                note(Recovered::Failed(format!("{e:#}")));
            }
            Err(_) => {}
        }
        if waits && !std::mem::replace(&mut told_running, true) {
            info!("an earlier session's CS2 settings wait until CS2 closes");
            note(Recovered::Cs2Running);
        }
        looked(look);
        sleep(if look == Look::Failing {
            RECOVERY_SLOW
        } else {
            RECOVERY_POLL
        });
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
                put_kept_back(&dir, &files, &default_pending_dir(), cs2_running)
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

/// An item to play.
#[derive(Clone, Copy)]
pub(crate) enum Selected<'a> {
    Path(&'a CameraPath),
    Shot(&'a PovShot),
}

impl<'a> Selected<'a> {
    fn name(self) -> &'a str {
        match self {
            Selected::Path(p) => &p.name,
            Selected::Shot(s) => &s.name,
        }
    }

    fn camera(&self) -> Camera {
        match self {
            Selected::Path(p) => Camera::of_path(p),
            Selected::Shot(s) => Camera::of_shot(s),
        }
    }

    /// The depth of field it asks for; `None` when off.
    fn dof(&self, doc: &Document) -> Option<DepthOfField> {
        let render = &doc.render;
        dof_of(&match self {
            Selected::Path(p) => render
                .visuals_of(p.visuals.as_ref(), sightline_core::visuals::TakeKind::Path)
                .into_owned(),
            Selected::Shot(s) => render
                .visuals_of(s.visuals.as_ref(), s.take_kind())
                .into_owned(),
        })
    }
}

fn find(doc: &Document, id: Id) -> Option<Selected<'_>> {
    match id {
        Id::Path(id) => (doc.paths.iter().find(|p| p.id == id)).map(Selected::Path),
        Id::Shot(id) => (doc.shots.iter().find(|s| s.id == id)).map(Selected::Shot),
    }
}

/// An item's name, for the user.
pub fn name_of(doc: &Document, id: Id) -> Option<&str> {
    find(doc, id).map(Selected::name)
}

/// What CS2 shows, or may show soon. An add-on's edit has to leave all of it
/// alone: the app sends CS2 the look as the project changes ([`live_look`]), and
/// the camera with the next click.
pub struct OnAir<'a> {
    targets: Vec<&'a Target>,
    generation: u64,
    demo: Option<&'a DemoTimeline>,
    options: &'a PreviewOptions,
}

impl OnAir<'_> {
    /// The item CS2 shows that differs between two states of the project: the
    /// item itself, or the project's look or player names as they reach it.
    pub fn touched(&self, before: &Document, after: &Document) -> Option<Id> {
        let changed = |t: &&&Target| !self.same(t, before, after);
        self.targets.iter().find(changed).map(|t| t.which().id)
    }

    fn same(&self, t: &Target, before: &Document, after: &Document) -> bool {
        let id = t.which().id;
        let (a, b) = (find(before, id), find(after, id));
        let item = match (a, b) {
            (Some(Selected::Path(a)), Some(Selected::Path(b))) => a == b,
            (Some(Selected::Shot(a)), Some(Selected::Shot(b))) => a == b,
            (None, None) => true,
            _ => false,
        };
        let look = |doc| current_look(t, doc, self.generation, self.demo, self.options);
        item && a.and_then(|x| x.dof(before)) == b.and_then(|x| x.dof(after))
            && look(before) == look(after)
    }
}

/// Every item's id and camera.
fn cameras(doc: &Document) -> Vec<(Id, Camera)> {
    let paths = (doc.paths.iter()).map(|p| (Id::Path(p.id), Camera::of_path(p)));
    let shots = (doc.shots.iter()).map(|s| (Id::Shot(s.id), Camera::of_shot(s)));
    paths.chain(shots).collect()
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
    // Who has CS2.
    others: Option<&'static str>,
) -> Option<&'static str> {
    if !demo_ready {
        return Some("Open a demo first");
    }
    if others.is_some() {
        return others;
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

#[cfg(test)]
impl Preview {
    /// As with a CS2 at `stage`; none is there.
    pub(crate) fn at_for_tests(stage: Stage) -> Self {
        let p = Self::default();
        *lock(&p.handle.0.stage) = stage;
        p
    }

    /// CS2 is open and plays this item.
    pub(crate) fn playing_for_tests(id: Id) -> Self {
        let (kind, id) = match id {
            Id::Path(id) => (Kind::Path, id),
            Id::Shot(id) => (Kind::Pov, id),
        };
        Self {
            target: Some(Target {
                kind,
                id,
                player: 0,
                doc: 0,
                demo: 1,
                at_end: None,
            }),
            ready: true,
            ..Self::at_for_tests(Stage::Open)
        }
    }
}

/// What sending a Play goes by, beside [`Preview`].
#[derive(SystemParam)]
pub(crate) struct Deck<'w> {
    cfg: Res<'w, AppConfig>,
    status: Res<'w, DemoStatus>,
    demo: Option<Res<'w, DemoTimeline>>,
    doc: Res<'w, Document>,
    project: Res<'w, ProjectState>,
    user: Res<'w, UserSettingsFile>,
    rec: Res<'w, crate::record::Recorder>,
    capture: Res<'w, crate::bodies::CaptureJob>,
    reshade: Option<Res<'w, crate::reshade_setup::ReShadeSetup>>,
}

/// The demo a Play is about.
struct DemoFacts<'a> {
    file: &'a Path,
    id: usize,
    rate: TickRate,
    range: (Tick, Tick),
}

const CLOSING: &str = "CS2 is closing; Play again once it has.";
const NEEDS_RESHADE: &str = "Depth of field needs ReShade: install it in the HLAE window (Help > \
                             Install or update HLAE).";

impl Deck<'_> {
    /// Nobody else has CS2, and there is a demo it can play. The error is
    /// for the player, as everywhere here.
    fn demo(&self) -> Result<DemoFacts<'_>, String> {
        let users = crate::cs2::Users {
            render: Some(&self.rec),
            // It is the one that asks.
            play: None,
            capture: Some(&self.capture),
        };
        if let Some(why) = users.refusal() {
            return Err(why);
        }
        let (DemoStatus::Ready { path, .. }, Some(demo)) = (&*self.status, &self.demo) else {
            return Err("Open a demo first.".into());
        };
        if let Some(why) = self.status.recording_refusal() {
            return Err(why.into());
        }
        let Some(range) = demo.0.tick_range() else {
            return Err("The demo has no ticks to play.".into());
        };
        Ok(DemoFacts {
            file: path,
            id: demo_id(demo),
            rate: demo.0.tick_rate(),
            range,
        })
    }

    /// Still being checked counts as there: the session refuses a missing
    /// one.
    fn has_reshade(&self) -> bool {
        !self
            .reshade
            .as_ref()
            .is_some_and(|r| matches!(r.status(), crate::reshade_setup::Status::Missing(_)))
    }

    /// The Play of an item, a path's keys in `campath`, and its look.
    fn build(
        &self,
        item: Selected,
        demo: &DemoFacts,
        campath: String,
    ) -> anyhow::Result<(Play, LiveLook)> {
        let (render, names) = (&self.doc.render, &self.doc.names);
        let options = &self.user.settings.preview;
        let (rate, range) = (demo.rate, demo.range);
        Ok(match item {
            Selected::Path(p) => (
                play_path(p, campath, rate, demo.file, range, render, options, names)?,
                live_path(p, render, options, names),
            ),
            Selected::Shot(s) => (
                play_shot(s, rate, demo.file, range, render, options, names)?,
                live_shot(s, render, options, names),
            ),
        })
    }

    /// Would a new CS2 play it? Everything that can be known beforehand.
    fn check(&self, item: Selected) -> Result<(), String> {
        let demo = self.demo()?;
        if item.dof(&self.doc).is_some() && !self.has_reshade() {
            return Err(NEEDS_RESHADE.into());
        }
        self.build(item, &demo, String::new())
            .map(drop)
            .map_err(|e| format!("Play in CS2: {e:#}"))
    }

    /// Send a Play of `item`, opening CS2 if it isn't. `change` may alter
    /// the message just before it goes; what CS2 does at the item's end is
    /// `at_end` instead, because its Looks carry that too. The message's
    /// number, or why nothing was sent.
    pub(crate) fn play(
        &self,
        preview: &mut Preview,
        item: Selected,
        at_end: Option<AtEnd>,
        change: impl FnOnce(&mut Play),
    ) -> Result<u64, String> {
        let demo = self.demo()?;
        let stage = preview.stage();
        if stage == Stage::Closing {
            return Err(CLOSING.into());
        }
        // A new session if none is open. The Play is built and checked before
        // CS2 is started, so a Play that can't be sent never launches it.
        let fresh = !stage.alive();
        // Depth of field: a new CS2 loads ReShade with this Play's values; an
        // open one shows them only if it was launched with the same.
        let wanted = item.dof(&self.doc);
        if fresh && wanted.is_some() && !self.has_reshade() {
            return Err(NEEDS_RESHADE.into());
        }
        let handle = preview.handle.clone();
        let dir = new_session_dir(&sessions_root());
        let mut new_session = None;
        let mut guard = lock(&handle.0.session);
        let session = if fresh {
            match Session::create(&dir) {
                Ok(s) => new_session.insert(s),
                Err(e) => return Err(format!("Play in CS2: {e:#}")),
            }
        } else {
            // Nothing goes after Quit (see `PreviewHandle::send`); the lock is
            // held, so the flag can't change under us.
            match guard.as_mut() {
                Some(s) if !handle.0.quit.load(Ordering::SeqCst) => s,
                _ => return Err(CLOSING.into()),
            }
        };
        let session_dof = if fresh { wanted } else { preview.dof };
        let built = match item {
            Selected::Path(p) => session.write_campath(p, demo.rate),
            Selected::Shot(_) => Ok(String::new()),
        }
        .and_then(|campath| self.build(item, &demo, campath));
        let sent = built.and_then(|(mut play, mut look)| {
            reshade_look(&mut play.look, session_dof, wanted);
            reshade_look(&mut look.look, session_dof, wanted);
            play.at_end = at_end.unwrap_or(play.at_end);
            look.at_end = at_end.unwrap_or(look.at_end);
            let name = play.name.clone();
            change(&mut play);
            let n = session.send(&Message::Play(Box::new(play)))?;
            Ok((n, look, name))
        });
        let (n, look, name) = match sent {
            Ok(sent) => sent,
            Err(e) => {
                drop(guard);
                if fresh {
                    // The folder was made for this launch only, a moment ago.
                    let _ = std::fs::remove_dir_all(&dir);
                }
                return Err(format!("Play in CS2: {e:#}"));
            }
        };
        if let Some(s) = new_session {
            *guard = Some(s.clone());
            drop(guard);
            // Message numbers start again at 1 in a new session.
            preview.forget_play();
            preview.pruned = 0;
            preview.said = None;
            preview.ready = false;
            preview.dof = wanted;
            preview.not_restarted = None;
            preview.dismissed = false;
            preview.blocked.clear();
            preview.versions.clear();
            handle.0.quit.store(false, Ordering::SeqCst);
            handle.0.hlae_too_old.store(false, Ordering::SeqCst);
            *lock(&handle.0.stage) = Stage::Starting;
            let installs = self.cfg.0.installs.clone();
            let opts = self.user.settings.preview.clone();
            let thread = handle.clone();
            let spawned = std::thread::Builder::new()
                .name("sightline-preview".into())
                .spawn(move || run_session(&thread, &installs, s, &opts, wanted));
            if let Err(e) = spawned {
                *lock(&handle.0.session) = None;
                *lock(&handle.0.stage) = Stage::Off;
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("Play in CS2: could not start its thread: {e}"));
            }
        } else {
            drop(guard);
        }
        preview.play_n = Some(n);
        preview.newest = n;
        // It becomes the target once CS2 has taken it (`Preview::settle`);
        // until then CS2 plays the one before.
        let (kind, id, player) = match item {
            Selected::Path(p) => (Kind::Path, p.id, 0),
            Selected::Shot(s) => (shot_kind(s), s.id, s.player),
        };
        preview.unsettled.push(Next {
            n,
            play: Some(Sent {
                target: Target {
                    kind,
                    id,
                    player,
                    doc: self.project.generation,
                    demo: demo.id,
                    at_end,
                },
                look,
                camera: item.camera(),
                name,
            }),
            gone: None,
        });
        Ok(n)
    }
}

/// What plays stays until CS2 has taken the Stop ([`Preview::settle`]).
fn send_stop(preview: &mut Preview) -> Result<(), String> {
    match preview.handle.send(&Message::Stop) {
        Some(Ok(n)) => {
            preview.play_n = Some(n);
            preview.newest = n;
            preview.unsettled.push(Next {
                n,
                play: None,
                gone: None,
            });
            Ok(())
        }
        Some(Err(e)) => Err(format!("Play in CS2: couldn't send Stop: {e:#}")),
        None => Ok(()),
    }
}

/// Do what was clicked.
pub(crate) fn requests(
    mut preview: ResMut<Preview>,
    deck: Deck,
    sel: Res<Selection>,
    mut toasts: ResMut<Toasts>,
) {
    let Some(want) = preview.want.take() else {
        return;
    };
    let preview = &mut *preview;
    let item =
        |which: Which| match which.gone(&deck.doc, deck.project.generation, deck.demo.as_deref()) {
            Some(why) => Err(went(why).to_owned()),
            None => find(&deck.doc, which.id).ok_or_else(|| went(Gone::Deleted).to_owned()),
        };
    let done = match want {
        Want::Restart(which) => {
            // Nothing is closed for an item the new CS2 couldn't play.
            item(which).and_then(|i| deck.check(i)).map(|()| {
                preview.handle.close();
                preview.replay = Some(Replay { which, gone: None });
                preview.restarting = true;
            })
        }
        Want::Close => {
            preview.handle.close();
            preview.forget_play();
            preview.replay = None;
            preview.restarting = false;
            Ok(())
        }
        Want::Stop => send_stop(preview),
        // `list::clicks` has taken them.
        Want::PlayList(..) | Want::List(_) => Ok(()),
        Want::PlaySelected | Want::PlayShown(_) => {
            let item = match want {
                Want::PlayShown(which) => item(which),
                _ => selected(&deck.doc, &sel)
                    .ok_or_else(|| "Select a POV shot or add a camera path.".into()),
            };
            // Why there is no demo or CS2 isn't free comes first.
            deck.demo()
                .and(item)
                .and_then(|i| deck.play(preview, i, None, |_| ()))
                .map(drop)
        }
    };
    let Err(why) = done else {
        // A list's own clicks don't get here (`list::clicks`): something else
        // plays now, or CS2 closes.
        if let Some(text) = preview.list.take().and_then(|mut l| l.leave()) {
            toasts.push(text, true);
        }
        return;
    };
    if preview.restarting && preview.replay.is_none() && !preview.alive() {
        preview.restart_failed(&why);
    } else if matches!(want, Want::Restart(_)) {
        // CS2 stays open and goes on with what it plays, a list too.
        let why = why.strip_prefix("Play in CS2: ").unwrap_or(&why);
        toasts.push(format!("Couldn't restart CS2: {why}"), true);
    } else {
        toasts.push(why, true);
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

/// The look the playing target has now, or why CS2 can't follow it any more:
/// it isn't in the same document and demo, or is another kind of item now
/// (or another player's).
fn current_look(
    target: &Target,
    doc: &Document,
    generation: u64,
    demo: Option<&DemoTimeline>,
    options: &PreviewOptions,
) -> Result<LiveLook, Gone> {
    let which = target.which();
    if let Some(why) = which.gone(doc, generation, demo) {
        return Err(why);
    }
    let render = &doc.render;
    let mut look = match find(doc, which.id).filter(|_| target.id != 0) {
        Some(Selected::Path(p)) => live_path(p, render, options, &doc.names),
        Some(Selected::Shot(s)) if shot_kind(s) == target.kind && s.player == target.player => {
            live_shot(s, render, options, &doc.names)
        }
        Some(Selected::Shot(_)) => return Err(Gone::Retyped),
        None => return Err(Gone::Deleted),
    };
    look.at_end = target.at_end.unwrap_or(look.at_end);
    Ok(look)
}

/// The look to keep in step with: `now`, until the first time there is none
/// (the target went). From then on `None`, even if an item with its id
/// comes back, until the next Play or Stop clears `gone`.
fn latched(gone: &mut Option<Gone>, now: Result<LiveLook, Gone>) -> Option<LiveLook> {
    if gone.is_none() {
        *gone = now.as_ref().err().copied();
    }
    now.ok().filter(|_| gone.is_none())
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
    let now = |t: &Target| current_look(t, &doc, project.generation, demo.as_deref(), options);
    for x in &mut preview.unsettled {
        if let Some(p) = &x.play {
            latched(&mut x.gone, now(&p.target));
        }
    }
    if let Some(r) = &mut preview.replay
        && r.gone.is_none()
    {
        r.gone = r.which.gone(&doc, project.generation, demo.as_deref());
    }
    let Some(target) = preview.target.clone() else {
        preview.restart = false;
        return;
    };
    let wanted = find(&doc, target.which().id).and_then(|i| i.dof(&doc));
    preview.restart = wanted.is_some() && wanted != preview.dof;
    let session_dof = preview.dof;
    let found = now(&target).map(|mut l| {
        reshade_look(&mut l.look, session_dof, wanted);
        l
    });
    let Some(now) = latched(&mut preview.gone, found) else {
        // Still playing in CS2 (Stop stays available); the bar says so.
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
    // The script loads only the newest message, so one more now could make
    // it skip one it hasn't seen (another Look, or a message to a list).
    let seen = lock(&preview.handle.0.session)
        .as_ref()
        .is_some_and(|s| !s.acks(preview.newest).is_empty());
    if !seen {
        // Looked at again after another debounce, not every frame.
        preview.pending_look = Some((now, Instant::now()));
        return;
    }
    match preview.handle.send(&Message::Look(Box::new(now.clone()))) {
        Some(Ok(n)) => {
            preview.sent = Some(now);
            preview.look_n = Some(n);
            preview.look_failed = false;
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
    /// CS2 never opened: stay open (the bar says why).
    Cancel,
}

fn after_close(stage: &Stage, exit_after: bool) -> AfterClose {
    match stage {
        _ if !exit_after || stage.alive() => AfterClose::Nothing,
        Stage::Failed(_) => AfterClose::Cancel,
        _ => AfterClose::Exit,
    }
}

/// CS2's answers, a toast for a message it couldn't load, the guard's
/// outcome, and exiting or playing again once CS2 has closed.
pub(crate) fn status(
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
    // From any launch: a render, Play in CS2, Test look, a body
    // capture or a recording for an add-on.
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
                    format!(
                        "CS2's settings from before aren't back yet: {}. Sightline keeps trying \
                         while it is open, and at its next start.",
                        crate::log_file::redact_accounts(&e)
                    ),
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
    let stage = preview.stage();
    if !stage.alive() {
        preview.forget_play();
        preview.ready = false;
        preview.blocked.clear();
        // Restart: CS2 has closed and its settings are back.
        // Not while Sightline is closing: that would start CS2 again.
        if let Some(r) = preview.replay.take()
            && stage == Stage::Off
            && !preview.exit_after
        {
            match r.gone {
                None => preview.want = Some(Want::PlayShown(r.which)),
                Some(why) => preview.not_restarted = Some(went(why).to_owned()),
            }
        }
        if preview.want.is_none() {
            preview.restarting = false;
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
    let play_n = preview.play_n;
    let handle = preview.handle.clone();
    let session = lock(&handle.0.session);
    preview.ready = session.as_ref().is_some_and(Session::ready);
    let acks_of = |n| session.as_ref().map_or_else(Vec::new, |s| s.acks(n));
    let failed = play_n.filter(|n| acks_of(*n).contains(&Ack::LoadFailed));
    preview.settle(acks_of);
    preview.note_versions(acks_of);
    // Once the newest message has an answer CS2 has listed every earlier
    // one: their files can go, but those of the Play CS2 runs and of the
    // last Play or Stop sent ([`kept`]).
    let newest = preview.newest;
    if let Some(s) = session.as_ref()
        && preview.pruned < newest
        && !s.acks(newest).is_empty()
    {
        let mut keep = kept(preview.in_force, &preview.unsettled, play_n);
        // The list still looks for its answer.
        keep.extend(preview.list.as_ref().and_then(list::Listing::waiting_hold));
        s.prune(newest, &keep);
        preview.pruned = newest;
    }
    drop(session);
    // The one problem the bar has no place for: what played before goes on.
    if failed.is_some() && failed != preview.said {
        preview.said = failed;
        toasts.push(
            format!("Play in CS2: {}", problem_text(Ack::LoadFailed)),
            true,
        );
    }
}

/// Why Restart CS2 had nothing to play.
fn went(why: Gone) -> &'static str {
    match why {
        Gone::Reopened => "another project or demo was opened.",
        Gone::Deleted | Gone::Retyped => "the item was deleted.",
    }
}

/// Work out what the bar, the marks and the add-on channel show
/// ([`Preview::view`]).
pub(crate) fn view(
    mut preview: ResMut<Preview>,
    doc: Res<Document>,
    project: Res<ProjectState>,
    demo: Option<Res<DemoTimeline>>,
    time: Res<Time<Real>>,
    window: Query<&Window, With<PrimaryWindow>>,
) {
    let p = &mut *preview;
    let stage = p.stage();
    let up = matches!(stage, Stage::Starting | Stage::Open);
    // While the old CS2 closes for the restart, `replay` is still there.
    let new_closes = stage == Stage::Closing && p.replay.is_none();
    if matches!(stage, Stage::Failed(_)) || (stage == Stage::Open && p.ready) || new_closes {
        p.restarting = false;
    }
    let items = if up { cameras(&doc) } else { Vec::new() };
    if up && let Some(demo) = &demo {
        p.versions
            .follow((project.generation, demo_id(demo)), &items);
    }
    p.end_old_refusals(project.generation);
    if let Some(add_on) = p.view.note.as_ref().and_then(Note::refused)
        && let Some(b) = p.blocked.iter_mut().find(|b| b.add_on == add_on)
        && window.single().is_ok_and(|w| w.focused)
    {
        b.seen += time.delta();
    }
    for b in &mut p.blocked {
        b.quiet += time.delta();
    }
    let view = cs2_view(&p.facts(&stage, &doc, &items));
    if view.cross() == p.view.cross() {
        p.cross_for += time.delta();
    } else {
        p.cross_for = Duration::ZERO;
    }
    p.view = view;
}

impl Preview {
    fn facts<'a>(
        &'a self,
        stage: &'a Stage,
        doc: &'a Document,
        items: &'a [(Id, Camera)],
    ) -> Facts<'a> {
        let shown = (self.target.as_ref().zip(self.has.as_ref())).map(|(t, (name, has))| {
            let id = t.which().id;
            // Renamed since: as the shot list has it now.
            let now = find(doc, id).filter(|_| self.gone.is_none());
            Shown {
                id,
                name: now.map_or(name, Selected::name),
                acks: &self.acks,
                has,
                gone: self.gone,
                look_failed: self.look_failed,
                restart: self.restart,
            }
        });
        Facts {
            stage,
            ready: self.ready,
            restarting: self.restarting,
            not_restarted: self.not_restarted.as_deref(),
            dismissed: self.dismissed,
            next: (self.unsettled.last())
                .and_then(|x| x.play.as_ref())
                .map(|p| p.name.as_str()),
            shown,
            list: self.list.as_ref().map(|l| &l.line),
            items,
            versions: &self.versions,
            blocked: self.blocked(),
        }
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
        drop(guard);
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
    // Before `Off`: the next launch, here or in another Sightline, may come.
    // A failure is the waiter's from here on, notice included.
    if let Ok(files) = settings_back(guard, true)
        && !files.is_empty()
    {
        info!(
            "put back {} CS2 settings file(s) after the preview",
            files.len()
        );
    }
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

/// The toolbar's Play in CS2 button.
pub fn toolbar_buttons(ui: &mut bevy_egui::egui::Ui, preview: &mut Preview, blocker: Option<&str>) {
    use bevy_egui::egui;
    let button =
        egui::Button::new("Play in CS2").min_size(egui::vec2(0.0, crate::theme::BUTTON_HEIGHT));
    let enabled = blocker.is_none() && preview.stage() != Stage::Closing;
    if ui
        .add_enabled(enabled, button)
        .on_hover_text(
            "Show the selected POV shot, or the active path, in CS2 with its look. \
             CS2 stays open: Play again at any time.",
        )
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
    fn replaying_covers_every_step_of_a_relaunch() {
        let mut p = Preview::default();
        assert!(!p.replaying());
        let which = target(1).which();
        p.want = Some(Want::Restart(which)); // the click
        assert!(p.replaying());
        let replay = Replay { which, gone: None };
        (p.want, p.replay) = (None, Some(replay)); // CS2 is closing
        assert!(p.replaying());
        (p.want, p.replay) = (Some(Want::PlayShown(which)), None); // it has closed
        assert!(p.replaying());
        p.want = Some(Want::PlaySelected);
        assert!(p.replaying());
        for want in [Want::Stop, Want::Close] {
            p.want = Some(want);
            assert!(!p.replaying());
        }
    }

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
            at_end: None,
        };
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_ok());
        // Reordered or renamed: still found.
        doc.shots[0].name = "renamed".into();
        doc.shots.insert(0, new(8));
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_ok());
        // Another project, another demo, or deleted: gone.
        assert_eq!(
            current_look(&t, &doc, 4, Some(&tl), &o).err(),
            Some(Gone::Reopened)
        );
        assert_eq!(
            current_look(&t, &doc, 3, Some(&other), &o).err(),
            Some(Gone::Reopened)
        );
        // Made a follow shot, or another player's: not what CS2 shows.
        doc.shots[1].follow = Some(sightline_core::FollowCamera::default());
        assert_eq!(
            current_look(&t, &doc, 3, Some(&tl), &o).err(),
            Some(Gone::Retyped)
        );
        doc.shots[1].follow = None;
        doc.shots[1].player += 1;
        assert_eq!(
            current_look(&t, &doc, 3, Some(&tl), &o).err(),
            Some(Gone::Retyped)
        );
        doc.shots[1].player -= 1;
        assert!(current_look(&t, &doc, 3, Some(&tl), &o).is_ok());
        doc.shots.retain(|s| s.id != 7);
        assert_eq!(
            current_look(&t, &doc, 3, Some(&tl), &o).err(),
            Some(Gone::Deleted)
        );
    }

    fn target(id: u32) -> Target {
        Target {
            kind: Kind::Path,
            id,
            player: 0,
            doc: 0,
            demo: 1,
            at_end: None,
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
            play: Some(Sent {
                target: target(n as u32),
                look,
                camera: Camera::of_path(&CameraPath::new("p")),
                name: "p".into(),
            }),
            gone: None,
        }
    }

    fn stop(n: u64) -> Next {
        Next {
            n,
            play: None,
            gone: None,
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
        gone.gone = Some(Gone::Deleted);
        p.unsettled.push(gone);
        p.settle(answers(&[(4, &[Ack::Received])]));
        assert_eq!((p.gone, p.in_force), (Some(Gone::Deleted), Some(4)));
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
        assert!(p.playing() && p.unsettled.is_empty() && p.gone.is_none());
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
            at_end: None,
        };
        let mut gone = None;
        let look = |doc: &Document| current_look(&t, doc, 0, Some(&tl), &o);
        assert!(latched(&mut gone, look(&doc)).is_some());
        // Deleted, then a new shot of the same player takes the free id 1.
        doc.shots.clear();
        assert!(latched(&mut gone, look(&doc)).is_none() && gone == Some(Gone::Deleted));
        doc.shots.push(shot);
        assert!(look(&doc).is_ok(), "the new shot matches the old one");
        assert!(latched(&mut gone, look(&doc)).is_none(), "but stays gone");
        // The next Play (or Stop) clears it.
        gone = None;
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

    /// Five failures: the player is told once, and it goes on, slower, until
    /// the settings are back.
    #[test]
    fn a_waiter_that_keeps_failing_slows_down_and_still_puts_the_settings_back() {
        use super::{Look, RECOVERY_POLL, RECOVERY_SLOW, Recovered, wait_loop};
        use sightline_hlae::guard::{SettingsGuard, VIDEO};
        use std::cell::RefCell;
        let root = crate::test_dir::TestDir::new("preview-waiter");
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let video = cfg.join(VIDEO);
        std::fs::write(&video, "user video").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&steam)
            .unwrap()
            .persist(&pending, "render", None)
            .unwrap();
        // A folder in the file's place: neither read nor written over.
        std::fs::remove_file(&video).unwrap();
        std::fs::create_dir(&video).unwrap();

        let slept = RefCell::new(Vec::new());
        let looks = RefCell::new(Vec::new());
        let notes = RefCell::new(Vec::new());
        wait_loop(
            &pending,
            None,
            || Ok(Vec::new()),
            |d| {
                slept.borrow_mut().push(d);
                assert!(slept.borrow().len() < 8, "never put back");
                if slept.borrow().len() == 7 {
                    std::fs::remove_dir(&video).unwrap();
                    std::fs::write(&video, "cs2 video").unwrap();
                }
            },
            |l| looks.borrow_mut().push(l),
            |n| notes.borrow_mut().push(n),
        );
        assert_eq!(slept.borrow()[..4], [RECOVERY_POLL; 4]);
        assert_eq!(slept.borrow()[4..], [RECOVERY_SLOW; 3]);
        assert_eq!(looks.borrow()[..4], [Look::Fine; 4]);
        assert_eq!(looks.borrow()[4..], [Look::Failing; 3]);
        let notes = notes.into_inner();
        let [Recovered::Failed(why), Recovered::Done(r)] = &notes[..] else {
            panic!("{} notes", notes.len())
        };
        assert!(why.contains(VIDEO), "{why}");
        assert_eq!(r.restored, vec![video.clone()]);
        assert_eq!(std::fs::read_to_string(&video).unwrap(), "user video");
        assert!(!pending.exists());
    }

    /// Steam's sync holds a file just as CS2 has closed: the first try fails,
    /// and the settings still come back while Sightline is open.
    #[cfg(windows)]
    #[test]
    fn a_first_try_that_fails_after_a_session_is_not_the_last() {
        use super::settings_back_in;
        use sightline_hlae::guard::{VIDEO, recover_and_persist_if_closed};
        use std::os::windows::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};
        let root = crate::test_dir::TestDir::new("preview-first-try");
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let video = cfg.join(VIDEO);
        std::fs::write(&video, "user video").unwrap();
        let pending = root.join("guard");
        let kept =
            recover_and_persist_if_closed(&pending, &steam, "render", || false, |_| ()).unwrap();
        std::fs::write(&video, "cs2 video").unwrap();
        // Shared for reading only, so it can't be replaced.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&video)
            .unwrap();
        assert!(settings_back_in(kept, true, pending.clone(), || Ok(Vec::new())).is_err());
        assert!(pending.join(super::RECORD).is_file(), "the copy stays");
        drop(held);
        let began = Instant::now();
        while pending.exists() && began.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&video).unwrap(), "user video");
        assert!(!pending.exists());
    }

    /// Two ways a waiter ends that a headless render must tell apart.
    #[test]
    fn a_waiter_says_whether_the_files_are_back_or_were_left_alone() {
        use super::{WaiterEnd, wait_loop};
        use sightline_hlae::guard::{SettingsGuard, VIDEO, note_other_cs2, pending_stamp};
        let root = crate::test_dir::TestDir::new("preview-waiter-end");
        let steam = root.join("steam");
        let cfg = steam.join("userdata/1/730/local/cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let video = cfg.join(VIDEO);
        let pending = root.join("guard");
        for (other_cs2, end, text) in [
            (false, WaiterEnd::PutBack, "user video"),
            (true, WaiterEnd::LeftAlone, "cs2 video"),
        ] {
            std::fs::write(&video, "user video").unwrap();
            let guard = SettingsGuard::snapshot(&steam).unwrap();
            guard.persist(&pending, "render", None).unwrap();
            if other_cs2 {
                note_other_cs2(&pending).unwrap();
            }
            std::fs::write(&video, "cs2 video").unwrap();
            let stamp = pending_stamp(&pending).unwrap();
            let run = || wait_loop(&pending, stamp, || Ok(Vec::new()), |_| (), |_| (), |_| ());
            assert_eq!(run(), end);
            assert_eq!(std::fs::read_to_string(&video).unwrap(), text);
            assert_eq!(run(), WaiterEnd::TakenOver, "nothing left to do");
        }
    }
}
