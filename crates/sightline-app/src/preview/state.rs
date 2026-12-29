//! What the CS2 bar, the marks in the shot list and the add-on channel's
//! status say about Play in CS2, worked out in one place ([`cs2_view`]) so
//! that they always agree. No Bevy and no egui here.
//!
//! - **Out of date** is never a matter of time: a Play's [`Camera`] is kept
//!   as it was at the click, and compared with the project's.
//! - The look, names, order and folders don't count: CS2 gets the look and
//!   the custom names by itself, and the rest never reaches it. A shot's FOV
//!   and follow camera go live too, so for the shot on screen they count
//!   only when CS2 couldn't take them ([`Shown::look_failed`]).
//! - "Playing X" says that CS2 answered `playing`, no more.

use std::collections::HashMap;
use std::time::Duration;

use sightline_core::{CameraPath, FollowCamera, PovShot};
use sightline_hlae::play_list::Doing;
use sightline_hlae::preview::Ack;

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

/// An item of the project by its id. Ids are unique within paths and within
/// shots; a POV shot made a follow shot is still the same item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Path(u32),
    Shot(u32),
}

impl Id {
    /// 0: `Document::tidy` hasn't given it one yet.
    fn given(self) -> bool {
        !matches!(self, Id::Path(0) | Id::Shot(0))
    }
}

/// What a Play sends of an item, but for its look: where the camera is and
/// when. A path's `hold` isn't in it (`write_campath` always sets it).
#[derive(Clone, Debug, PartialEq)]
pub enum Camera {
    /// The path without its name, look and marks.
    Path(Box<CameraPath>),
    Shot {
        player: u64,
        start: f64,
        end: f64,
        fov: Option<f64>,
        follow: Option<FollowCamera>,
    },
}

impl Camera {
    pub fn of_path(p: &CameraPath) -> Camera {
        let mut only = CameraPath::new("");
        only.position_interp = p.position_interp;
        only.rotation_interp = p.rotation_interp;
        only.fov_interp = p.fov_interp;
        for k in p.keys() {
            only.insert(*k);
        }
        Camera::Path(Box::new(only))
    }

    /// `play_shot` normalises the shot before it sends it, so both sides of
    /// a comparison come through here.
    pub fn of_shot(s: &PovShot) -> Camera {
        let mut s = s.clone();
        s.normalize();
        Camera::Shot {
            player: s.player,
            start: s.start.0,
            end: s.end.0,
            fov: s.fov,
            follow: s.follow,
        }
    }

    /// Does `now` differ in something CS2 gets only with a Play?
    fn needs_play(&self, now: &Camera) -> bool {
        match (self, now) {
            (
                Camera::Shot {
                    player,
                    start,
                    end,
                    follow,
                    ..
                },
                Camera::Shot {
                    player: p,
                    start: s,
                    end: e,
                    follow: f,
                    ..
                },
            ) => (player, start, end, follow.is_some()) != (p, s, e, f.is_some()),
            _ => self != now,
        }
    }

    /// CS2 applied a Look with this FOV and follow camera.
    pub fn take_live(&mut self, new_fov: Option<f64>, new_follow: Option<FollowCamera>) {
        if let Camera::Shot { fov, follow, .. } = self {
            *fov = new_fov;
            *follow = new_follow.map(|mut f| {
                f.normalize();
                f
            });
        }
    }
}

/// Which versions CS2 has had since it opened.
#[derive(Debug, Default)]
pub struct Versions {
    /// The project and the demo these are about: `ProjectState::generation`
    /// and the timeline's address.
    of: Option<(u64, usize)>,
    /// Every item when CS2 opened, or when the project or the demo was.
    baseline: HashMap<Id, Camera>,
    /// Items CS2 has played, as it has them.
    played: HashMap<Id, Camera>,
}

impl Versions {
    /// A new CS2: it has had nothing yet.
    pub fn clear(&mut self) {
        *self = Versions::default();
    }

    /// Take a new baseline if CS2 has just opened or another project or demo
    /// was. Waits until every item has its id: a project from before format
    /// 5 gets them a moment after it opened, and every row would be new.
    pub fn follow(&mut self, of: (u64, usize), items: &[(Id, Camera)]) {
        if self.of == Some(of) {
            return;
        }
        self.clear();
        if items.iter().all(|(id, _)| id.given()) {
            self.of = Some(of);
            self.baseline = items.iter().cloned().collect();
        }
    }

    /// CS2 plays `id` as `camera`.
    pub fn played(&mut self, id: Id, camera: &Camera) {
        self.played.insert(id, camera.clone());
    }

    fn mark(&self, id: Id, now: &Camera, goes_live: bool) -> Option<Mark> {
        self.of?;
        if let Some(had) = self.played.get(&id) {
            let changed = if goes_live {
                had.needs_play(now)
            } else {
                had != now
            };
            return changed.then_some(Mark::Changed);
        }
        match self.baseline.get(&id) {
            Some(had) => (had != now).then_some(Mark::Changed),
            None => Some(Mark::New),
        }
    }
}

/// The amber dot of a row in the shot list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    New,
    Changed,
}

impl Mark {
    pub fn tip(self) -> &'static str {
        match self {
            Mark::New => "New since CS2 opened",
            Mark::Changed => "Changed since CS2 last had it",
        }
    }
}

/// Why CS2 no longer follows the item it plays. Stays until the next Play or
/// Stop, also when the item comes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    Deleted,
    /// Another project or demo was opened, or the same one again.
    Reopened,
    /// Another player or another kind of shot now.
    Retyped,
}

/// What an add-on was refused because of CS2: its newest try.
#[derive(Clone, Debug, PartialEq)]
pub struct Blocked {
    /// Its install, which it can't change.
    pub add_on: String,
    /// `The add-on "NAME"`.
    pub who: String,
    /// "add a path", "make 3 changes".
    pub what: String,
    /// The item CS2 shows that it would have changed; `None` when every edit
    /// is refused.
    pub on: Option<Id>,
    /// How long this add-on's notes have shown with Sightline's window in
    /// front, whatever it tried.
    pub seen: Duration,
    /// Since its newest try.
    pub quiet: Duration,
    /// The user clicked ×.
    pub hidden: bool,
    /// CS2 no longer shows `on`; the add-on's next try shows again.
    pub over: bool,
}

/// After this long an add-on's notes make room for another note.
pub const BLOCKED_FIRST: Duration = Duration::from_secs(10);

/// An add-on that tried nothing for this long gets that time again.
pub const BLOCKED_AGAIN: Duration = Duration::from_secs(60);

/// A blocked edit shows at least this long before another add-on's takes its
/// place, so that add-ons taking turns can't keep × from working.
pub const BLOCKED_LEAST: Duration = Duration::from_secs(2);

/// × does nothing before what it hides has shown this long.
pub const CROSS_AFTER: Duration = Duration::from_millis(500);

/// What CS2 runs now: the newest Play it has taken.
#[derive(Clone, Copy, Debug)]
pub struct Shown<'a> {
    pub id: Id,
    pub name: &'a str,
    pub acks: &'a [Ack],
    /// The item as CS2 has it.
    pub has: &'a Camera,
    pub gone: Option<Gone>,
    /// The newest Look couldn't be loaded.
    pub look_failed: bool,
    /// It wants depth of field this CS2 can't show.
    pub restart: bool,
}

/// What the bar shows of a list playing in CS2.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// "3/8 · Playing Mid".
    pub text: String,
    pub doing: Doing,
    /// CS2 gives no sign of life.
    pub silent: bool,
    /// There is one before, and one after.
    pub previous: bool,
    pub next: bool,
}

/// Everything [`cs2_view`] goes by.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    pub stage: &'a Stage,
    /// The script in CS2 has answered.
    pub ready: bool,
    /// Restart CS2 was clicked and the new CS2 isn't ready yet.
    pub restarting: bool,
    /// Why Restart CS2 left CS2 closed.
    pub not_restarted: Option<&'a str>,
    /// The user closed the message about a CS2 that didn't open.
    pub dismissed: bool,
    /// The newest Play, if CS2 hasn't answered it yet: its name.
    pub next: Option<&'a str>,
    pub shown: Option<Shown<'a>>,
    /// Play list or Play queue in CS2.
    pub list: Option<&'a Line>,
    /// The project's items as they are now.
    pub items: &'a [(Id, Camera)],
    pub versions: &'a Versions,
    pub blocked: Option<&'a Blocked>,
}

/// The bar's left part: what CS2 does.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Left {
    /// No bar.
    #[default]
    Closed,
    Starting,
    Loading,
    Open,
    Going(String),
    Playing(String),
    /// It plays, but something is wrong: the name and what.
    Trouble(String, &'static str),
    Ended(String),
    /// A list plays: what it does, and what's wrong with the shot.
    List(Line, Option<&'static str>),
    /// It doesn't play: the whole sentence.
    Problem(String),
    Restarting,
    Closing,
    /// CS2 didn't open: the whole sentence.
    Failed(String),
}

impl Left {
    pub fn text(&self) -> String {
        match self {
            Left::Closed => String::new(),
            Left::Starting => "CS2 is starting…".into(),
            Left::Loading => "Loading the demo in CS2…".into(),
            Left::Open => "CS2 is open".into(),
            Left::Going(x) => format!("Going to {x}…"),
            Left::Playing(x) => format!("Playing {x}"),
            Left::Trouble(x, why) => format!("Playing {x}: {why}"),
            Left::Ended(x) => format!("{x} ended"),
            Left::List(l, None) => l.text.clone(),
            Left::List(l, Some(why)) => format!("{}: {why}", l.text),
            Left::Problem(text) | Left::Failed(text) => text.clone(),
            Left::Restarting => "CS2 is restarting…".into(),
            Left::Closing => "CS2 is closing…".into(),
        }
    }

    /// Does CS2 show the item?
    fn on_screen(&self) -> bool {
        matches!(self, Left::Playing(_) | Left::Trouble(..) | Left::Ended(_))
    }
}

/// The bar's middle: at most one.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// Close CS2 is highlighted; × hides this add-on's notes.
    Blocked {
        /// [`Blocked::add_on`].
        add_on: String,
        text: String,
    },
    /// The same over what CS2 shows: Stop is highlighted.
    ShownBlocked {
        add_on: String,
        text: String,
    },
    /// With Restart CS2.
    Restart,
    NotFollowed(Gone),
    /// With Play again.
    Older,
    /// With Play again.
    OtherDemo,
}

impl Note {
    /// The add-on whose edit was refused; × hides its notes.
    pub fn refused(&self) -> Option<&str> {
        match self {
            Note::Blocked { add_on, .. } | Note::ShownBlocked { add_on, .. } => Some(add_on),
            _ => None,
        }
    }

    pub fn text(&self) -> &str {
        match self {
            Note::Blocked { text, .. } | Note::ShownBlocked { text, .. } => text,
            Note::Restart => "This shot's depth of field needs a CS2 restart.",
            Note::NotFollowed(Gone::Reopened) => {
                "You've opened a project or demo since, so CS2 no longer follows."
            }
            Note::NotFollowed(_) => "This one was deleted, so CS2 no longer follows it.",
            Note::Older => "Changed since. CS2 still shows the older version.",
            Note::OtherDemo => problem_text(Ack::OtherDemo),
        }
    }
}

/// What the bar, the marks and the add-on channel show.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cs2View {
    pub left: Left,
    pub note: Option<Note>,
    /// The item CS2 shows: ▶ in the list.
    pub showing: Option<Id>,
    /// CS2 shows an older version of it, whatever the note says.
    pub older: bool,
    /// It needs a CS2 restart, whatever the note says.
    pub restart: bool,
    pub marks: HashMap<Id, Mark>,
}

impl Cs2View {
    /// What × hides: the note of this add-on ([`Blocked::add_on`]), or, as
    /// "", that CS2 didn't open.
    pub fn cross(&self) -> Option<&str> {
        if matches!(self.left, Left::Failed(_)) {
            return Some("");
        }
        self.note.as_ref().and_then(Note::refused)
    }
}

pub fn cs2_view(f: &Facts) -> Cs2View {
    let open = *f.stage == Stage::Open && f.ready;
    let shown = f.shown.filter(|_| open);
    let doing = shown.map(|s| doing(s.name, s.acks));
    // CS2 shows it, and it is still the user's item.
    let on = shown.filter(|s| {
        doing.as_ref().is_some_and(Left::on_screen)
            && !matches!(s.gone, Some(Gone::Deleted | Gone::Reopened))
    });
    // The next Play is on its way: what is on screen now is on its way out.
    let staying = on.filter(|_| f.next.is_none());
    let restart = staying.is_some_and(|s| s.restart && s.gone.is_none());
    let older = staying.is_some_and(|s| {
        s.look_failed
            || s.gone == Some(Gone::Retyped)
            || f.items
                .iter()
                .any(|(id, now)| *id == s.id && s.has.needs_play(now))
    });
    let left = match f.stage {
        Stage::Failed(_) if f.dismissed => Left::Closed,
        Stage::Failed(why) => Left::Failed(format!("Couldn't open CS2: {why}")),
        _ if f.restarting && !open => Left::Restarting,
        Stage::Off => match f.not_restarted {
            Some(why) if !f.dismissed => Left::Failed(format!("Couldn't restart CS2: {why}")),
            _ => Left::Closed,
        },
        Stage::Closing => Left::Closing,
        Stage::Starting | Stage::Open if !open => Left::Starting,
        _ if f.list.is_some() => in_list(f.list, f.next, doing.as_ref()),
        _ => match (f.next, doing.clone()) {
            (Some(name), _) => Left::Going(name.to_owned()),
            (None, Some(left)) => left,
            (None, None) => Left::Open,
        },
    };
    let up = matches!(f.stage, Stage::Starting | Stage::Open);
    let other = if restart {
        Some(Note::Restart)
    } else if let Some(why @ (Gone::Deleted | Gone::Reopened)) = shown
        .filter(|_| f.next.is_none() && doing.as_ref().is_some_and(Left::on_screen))
        .and_then(|s| s.gone)
    {
        Some(Note::NotFollowed(why))
    } else if f.next.is_none() && shown.is_some_and(|s| s.acks.contains(&Ack::OtherDemo)) {
        Some(Note::OtherDemo)
    } else {
        older.then_some(Note::Older)
    };
    let blocked = f.blocked.filter(|_| up).map(|b| {
        let add_on = b.add_on.clone();
        let text = |doing| format!("{} couldn't {} while CS2 is {doing}.", b.who, b.what);
        let note = match b.on {
            Some(_) => Note::ShownBlocked {
                add_on,
                text: text("showing it"),
            },
            None => Note::Blocked {
                add_on,
                text: text("open"),
            },
        };
        (b.seen < BLOCKED_FIRST, note)
    });
    let note = match (blocked, other) {
        (Some((true, b)), _) => Some(b),
        (_, Some(o)) => Some(o),
        (Some((false, b)), None) => Some(b),
        (None, None) => None,
    };
    let marks = if up {
        f.items
            .iter()
            .filter_map(|(id, now)| {
                // Its FOV and follow camera are on their way to CS2.
                let live = on.is_some_and(|s| s.id == *id && !s.look_failed && s.gone.is_none());
                f.versions.mark(*id, now, live).map(|m| (*id, m))
            })
            .collect()
    } else {
        HashMap::new()
    };
    Cs2View {
        left,
        note,
        showing: on.map(|s| s.id),
        older,
        restart,
        marks,
    }
}

/// The same while a list plays: its own line, and what is wrong with the
/// shot CS2 shows.
fn in_list(list: Option<&Line>, next: Option<&str>, doing: Option<&Left>) -> Left {
    let Some(line) = list else {
        return Left::Open;
    };
    match doing.filter(|_| next.is_none() && !line.silent) {
        // The first shot: the demo takes its time.
        Some(Left::Loading) if line.doing == Doing::GoingTo => Left::List(
            Line {
                text: Left::Loading.text(),
                ..line.clone()
            },
            None,
        ),
        Some(Left::Trouble(_, why)) => Left::List(line.clone(), Some(why)),
        _ => Left::List(line.clone(), None),
    }
}

/// What a Play CS2 has taken does, by its answers. They come without an
/// order, each word once.
fn doing(name: &str, acks: &[Ack]) -> Left {
    let has = |a: Ack| acks.contains(&a);
    let name = name.to_owned();
    // The note says why nothing plays.
    if has(Ack::OtherDemo) {
        return Left::Open;
    }
    if has(Ack::DemoGone) {
        return Left::Problem(format!("{name} stopped: {}", problem_text(Ack::DemoGone)));
    }
    // `campathfailed` is followed by `playing`: CS2 plays without the path.
    for a in [Ack::DemoTimeout, Ack::SeekTimeout, Ack::CampathFailed] {
        if has(a) {
            return Left::Problem(format!("Couldn't play {name}: {}", problem_text(a)));
        }
    }
    if has(Ack::Ended) {
        return Left::Ended(name);
    }
    if has(Ack::BodyLost) {
        return Left::Trouble(name, problem_text(Ack::BodyLost));
    }
    if !has(Ack::OnPlayer) {
        for a in [Ack::NoPlayer, Ack::PlayerSlow] {
            if has(a) {
                return Left::Trouble(name, problem_text(a));
            }
        }
    }
    if has(Ack::Playing) || has(Ack::Looped) {
        Left::Playing(name)
    } else if has(Ack::LoadingDemo) && !has(Ack::DemoLoaded) && !has(Ack::Seeking) {
        Left::Loading
    } else {
        Left::Going(name)
    }
}

/// Has CS2 the item as it was sent? (`campathfailed` comes before `playing`.)
pub fn has_played(acks: &[Ack]) -> bool {
    acks.contains(&Ack::Playing) && !acks.contains(&Ack::CampathFailed)
}

pub fn problem_text(a: Ack) -> &'static str {
    match a {
        Ack::LoadFailed => "CS2 couldn't read the message.",
        Ack::NoPlayer => "that player isn't in the demo here.",
        Ack::PlayerSlow => "the spectator hasn't reached the player yet.",
        Ack::CampathFailed => "HLAE couldn't load the camera path.",
        Ack::DemoTimeout => "the demo didn't load within 2 minutes.",
        Ack::SeekTimeout => "the demo didn't reach the shot.",
        Ack::DemoGone => "the demo stopped playing.",
        Ack::OtherDemo => "CS2 has another demo loaded.",
        Ack::BodyLost => "the body was lost in CS2; the camera holds its last view.",
        _ => "something went wrong.",
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
