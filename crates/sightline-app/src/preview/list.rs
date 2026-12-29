//! Play list in CS2, Sightline's side: it turns the project's list into what
//! [`PlayList`] goes by, hands it CS2's answers and carries out what it says.
//! Which shot is next, and when, is decided there.
//!
//! - One ordinary Play per shot, through [`Deck::play`] like any other, so
//!   versions, looks and marks work as for a single one.
//! - The list is read anew at every step: a shot that is moved, renamed or
//!   deleted while it plays is taken as it is now.
//! - Sightline sleeps while nothing happens (`redraw`), so a thread wakes it
//!   when CS2 answers ([`Waker`]). Otherwise a cut could wait for the next
//!   idle frame.
//! - The buttons in the shot list have no [`Preview`]: they leave the click
//!   in [`Sequence::ask`], and find what to show in [`Sequence::cs2`].

use bevy::winit::{EventLoopProxyWrapper, WinitUserEvent};
use sightline_hlae::play_list::{
    Click, Doing, Entry, LOOK_EVERY, Now, Order, Over, PlayList, Pulse, Rules, report,
};

use super::state::Line;
use super::*;
use crate::project::Item;
use crate::ui::schedule::Sequence;

/// Which shots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Every one.
    List,
    /// Those ticked in the Render workspace.
    Queue,
}

/// What tells a shot from every other. Ids are reused, so the kind and the
/// player belong in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Key {
    id: Id,
    kind: Kind,
    player: u64,
}

/// What the button by the transport shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InCs2 {
    /// CS2 is open or starting, so the list plays there.
    pub open: bool,
    /// So does the queue.
    pub queue_too: bool,
    /// A list is under way: the shot's number, of how many.
    pub playing: Option<(usize, usize)>,
}

/// A list playing in CS2, or one that is through and still shown.
pub(super) struct Listing {
    steps: PlayList<Key>,
    source: Source,
    /// [`PlayList`]'s times count from here.
    began: Instant,
    pulse: Pulse,
    /// The project and the demo it is about, as in [`Which`].
    of: (u64, Option<usize>),
    /// A Play went out, so CS2 is there or was: until then a closed CS2 is
    /// one still to be opened.
    opened: bool,
    /// So many of the problems have been told.
    told: usize,
    pub(super) line: Line,
    at: (usize, usize),
    waker: Option<Waker>,
}

impl Listing {
    fn new(
        steps: PlayList<Key>,
        source: Source,
        items: &[Entry<Key>],
        of: (u64, Option<usize>),
    ) -> Self {
        let (line, at) = shown(&steps, items);
        Self {
            steps,
            source,
            began: Instant::now(),
            pulse: Pulse::default(),
            of,
            opened: false,
            told: 0,
            line,
            at,
            waker: None,
        }
    }

    pub(super) fn running(&self) -> bool {
        self.steps.running()
    }

    /// A shot is about to be sent.
    pub(super) fn is_due(&self) -> bool {
        self.steps.is_due()
    }

    pub(super) fn waiting_hold(&self) -> Option<u64> {
        self.steps.waiting_hold()
    }
}

fn shown(steps: &PlayList<Key>, items: &[Entry<Key>]) -> (Line, (usize, usize)) {
    let s = steps.shown(items);
    let line = Line {
        text: s.line(),
        doing: s.doing,
        silent: s.silent,
        previous: s.previous,
        next: s.next,
    };
    (line, (s.at, s.total))
}

/// The list as it is now. Reasons a shot can't be played are the cheap ones;
/// the others come back from [`Deck::play`].
fn entries(doc: &Document, source: Source) -> Vec<Entry<Key>> {
    let queue = source == Source::Queue;
    (doc.ordered().into_iter())
        .filter_map(|item| match item {
            Item::Path(i) => {
                let p = &doc.paths[i];
                (!queue || !p.left_out).then(|| Entry {
                    key: Key {
                        id: Id::Path(p.id),
                        kind: Kind::Path,
                        player: 0,
                    },
                    name: p.name.clone(),
                    eyes: false,
                    blocked: (!p.can_eval()).then(|| "it needs more keys".into()),
                })
            }
            Item::Shot(i) => {
                let s = &doc.shots[i];
                let kind = shot_kind(s);
                (!queue || !s.left_out).then(|| Entry {
                    key: Key {
                        id: Id::Shot(s.id),
                        kind,
                        player: s.player,
                    },
                    name: s.name.clone(),
                    eyes: kind == Kind::Pov,
                    blocked: (s.account_id().is_none())
                        .then(|| "bots have no SteamID, so CS2 can't watch them".into()),
                })
            }
        })
        .collect()
}

/// The shots whose depth of field a CS2 opened with `has` can't show.
fn other_blur(doc: &Document, items: &[Entry<Key>], has: Option<DepthOfField>) -> Vec<String> {
    (items.iter())
        .filter(|e| e.blocked.is_none())
        .filter(|e| {
            let wanted = find(doc, e.key.id).and_then(|i| i.dof(doc));
            wanted.is_some() && wanted != has
        })
        .map(|e| e.name.clone())
        .collect()
}

const REOPENED: &str = "You've opened another project or demo, so the list stopped.";

/// Wakes Sightline when CS2 has answered something. Ends with the list, and
/// rests (`false`) while no cut can come.
struct Waker(Arc<AtomicBool>);

impl Waker {
    fn start(handle: PreviewHandle, proxy: &EventLoopProxyWrapper) -> Option<Self> {
        let alive = Arc::new(AtomicBool::new(true));
        let list = Arc::downgrade(&alive);
        let proxy = (**proxy).clone();
        std::thread::Builder::new()
            .name("sightline-list-waker".into())
            .spawn(move || {
                let mut had = Vec::new();
                while let Some(awake) = list.upgrade().map(|a| a.load(Ordering::Relaxed)) {
                    if !awake {
                        std::thread::sleep(crate::redraw::IDLE_WAKE);
                        continue;
                    }
                    let dir = lock(&handle.0.session).as_ref().map(|s| s.dir.clone());
                    let now = dir.map(|d| answers_in(&d)).unwrap_or_default();
                    if now != had {
                        had = now;
                        if proxy.send_event(WinitUserEvent::WakeUp).is_err() {
                            return;
                        }
                    }
                    std::thread::sleep(LOOK_EVERY);
                }
            })
            .map_err(|e| warn!("a list in CS2 will cut late: {e}"))
            .ok()?;
        Some(Self(alive))
    }
}

/// The names of the answers in a session's folder.
fn answers_in(dir: &Path) -> Vec<std::ffi::OsString> {
    let mut names: Vec<_> = (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|e| e.file_name())
        .filter(|n| !n.to_string_lossy().starts_with("msg-"))
        .collect();
    names.sort();
    names
}

/// Why a shot wasn't sent.
enum Refused {
    /// This one can't be.
    Shot(String),
    /// None can: CS2 is taken, or the demo went.
    List(String),
}

/// Sends a shot's Play: paused, and keeping another demo.
type SendPlay<'a> = dyn FnMut(&mut Preview, &Key, bool, bool) -> Result<u64, Refused> + 'a;

/// What a step needs of the world, so that tests can stand in for it.
struct Desk<'a> {
    doc: &'a Document,
    /// See [`Listing::of`].
    of: (u64, Option<usize>),
    play: &'a mut SendPlay<'a>,
    /// For the player: a sentence, and whether something went wrong.
    say: &'a mut Vec<(String, bool)>,
}

/// Go on after an order?
enum Then {
    /// There may be more to do at once.
    More,
    Wait,
    End,
}

impl Listing {
    fn items(&self, doc: &Document) -> Vec<Entry<Key>> {
        entries(doc, self.source)
    }

    /// Take a click in. `None`: the list is over.
    fn click(mut self, p: &mut Preview, click: Click, desk: &mut Desk) -> Option<Self> {
        let items = self.items(desk.doc);
        let order = self.steps.click(click, &items);
        match self.carry_out(p, order, &items, desk) {
            Then::End => None,
            _ => Some(self),
        }
    }

    /// Do what there is to do now. `None`: the list is over.
    fn step(mut self, p: &mut Preview, desk: &mut Desk) -> Option<Self> {
        if self.of != desk.of {
            // CS2 plays the shot to its end; the bar says it no longer
            // follows. A paused one would stand there with no Continue.
            self.stop(p, self.line.doing == Doing::Paused, desk);
            desk.say.push((REOPENED.into(), true));
            self.tell(desk.say);
            return None;
        }
        let items = self.items(desk.doc);
        // One shot ends, the next is refused, the one after is sent: all in
        // one frame. A shot is refused at most once, so this ends.
        for _ in 0..items.len() + 2 {
            // Changed from a player's view to a follow shot, or back, it has
            // another key.
            let key = *self.steps.current();
            if self.is_due()
                && !items.iter().any(|e| e.key == key)
                && let Some(now) = items.iter().find(|e| e.key.id == key.id)
            {
                self.steps.becomes(now, &items);
            }
            let session = lock(&p.handle.0.session).clone();
            let session = session.as_ref();
            let up = matches!(p.stage(), Stage::Starting | Stage::Open);
            let time = self.began.elapsed();
            let cs2 = self.pulse.feel(
                time,
                up || !self.opened,
                up && session.is_some_and(Session::ready),
                session.and_then(Session::beat),
            );
            let acks = |n| session.map_or_else(Vec::new, |s| s.acks(n));
            let quiet = !acks(p.newest).is_empty();
            let order = self.steps.step(&Now {
                time,
                items: &items,
                cs2,
                acks: &acks,
                quiet,
            });
            match self.carry_out(p, order, &items, desk) {
                Then::More => {}
                Then::Wait => break,
                Then::End => return None,
            }
        }
        (self.line, self.at) = shown(&self.steps, &items);
        if let Some(w) = &self.waker {
            w.0.store(self.running(), Ordering::Relaxed);
        }
        Some(self)
    }

    fn carry_out(
        &mut self,
        p: &mut Preview,
        order: Order<Key>,
        items: &[Entry<Key>],
        desk: &mut Desk,
    ) -> Then {
        match order {
            Order::Nothing if self.steps.is_due() => Then::More,
            Order::Nothing => Then::Wait,
            Order::Play {
                key,
                paused,
                keep_other_demo,
            } => match (desk.play)(p, &key, paused, keep_other_demo) {
                Ok(n) => {
                    self.opened = true;
                    self.steps.sent(n, self.began.elapsed());
                    Then::Wait
                }
                Err(Refused::Shot(why)) => {
                    let order = self.steps.refused(why, items);
                    self.carry_out(p, order, items, desk)
                }
                Err(Refused::List(why)) => {
                    desk.say.push((why, true));
                    self.tell(desk.say);
                    Then::End
                }
            },
            Order::Hold { paused } => match p.handle.send(&Message::Hold { paused }) {
                Some(Ok(n)) => {
                    p.newest = n;
                    self.steps.hold_sent(n);
                    Then::Wait
                }
                Some(Err(e)) => {
                    let what = if paused { "Pause" } else { "Continue" };
                    let why = format!("Play in CS2: couldn't send {what}: {e:#}");
                    desk.say.push((why, true));
                    Then::End
                }
                // CS2 is closing: the next step says so.
                None => Then::Wait,
            },
            Order::Finished { stop } => {
                self.stop(p, stop, desk);
                self.tell(desk.say);
                Then::Wait
            }
            Order::Over { why, stop } => {
                self.stop(p, stop, desk);
                // The bar says why CS2 didn't open.
                let failed = matches!(p.stage(), Stage::Failed(_));
                if let Some(text) = why.text().filter(|_| !failed) {
                    desk.say.push((text.into(), why != Over::Cs2Closed));
                }
                self.tell(desk.say);
                Then::End
            }
        }
    }

    fn stop(&self, p: &mut Preview, stop: bool, desk: &mut Desk) {
        if stop && let Err(why) = send_stop(p) {
            desk.say.push((why, true));
        }
    }

    /// Name the shots with a problem, each once.
    fn tell(&mut self, say: &mut Vec<(String, bool)>) {
        say.extend(self.leave().map(|text| (text, true)));
    }

    /// The same for a list that ends because something else plays now.
    pub(super) fn leave(&mut self) -> Option<String> {
        let misses = self.steps.misses();
        let text = report(misses.get(self.told..).unwrap_or_default());
        self.told = misses.len();
        text
    }
}

impl Deck<'_> {
    fn of(&self) -> (u64, Option<usize>) {
        (self.project.generation, self.demo.as_deref().map(demo_id))
    }

    /// One shot of a list, as it is now.
    fn play_listed(
        &self,
        p: &mut Preview,
        key: &Key,
        paused: bool,
        keep_other_demo: bool,
    ) -> Result<u64, Refused> {
        self.demo().map_err(Refused::List)?;
        if p.stage() == Stage::Closing {
            return Err(Refused::List(CLOSING.into()));
        }
        let item = find(&self.doc, key.id)
            .ok_or_else(|| Refused::Shot(went(Gone::Deleted).trim_end_matches('.').into()))?;
        // It stands on the last picture until the next shot comes, whatever
        // Settings says about a single one.
        self.play(p, item, Some(AtEnd::Pause), |play| {
            play.paused = paused;
            play.keep_other_demo = keep_other_demo;
        })
        .map_err(|why| {
            let why = why.strip_prefix("Play in CS2: ").unwrap_or(&why);
            Refused::Shot(why.trim_end_matches('.').to_owned())
        })
    }

    /// A list, not sent yet: the next [`step`] does that.
    fn start_list(
        &self,
        p: &Preview,
        source: Source,
        from: Option<Id>,
        selected: Option<Id>,
        say: &mut Vec<(String, bool)>,
    ) -> Option<Listing> {
        if let Err(why) = self.demo() {
            say.push((why, true));
            return None;
        }
        let stage = p.stage();
        if stage == Stage::Closing {
            say.push((CLOSING.into(), true));
            return None;
        }
        let items = entries(&self.doc, source);
        let key_of = |id: Id| items.iter().map(|e| e.key).find(|k| k.id == id);
        let from = match from.map(key_of) {
            Some(None) => {
                say.push(("That shot isn't in the queue.".into(), true));
                return None;
            }
            found => found.flatten(),
        };
        let selected = selected.and_then(key_of);
        let steps = PlayList::start(Rules::default(), &items, from.as_ref(), selected.as_ref());
        let Some(steps) = steps else {
            let what = match source {
                Source::List => "Add a playable path or player shot first.",
                Source::Queue => "Queue a playable shot first.",
            };
            say.push((what.into(), false));
            return None;
        };
        // A new CS2 opens with the first shot's.
        let has = if stage.alive() {
            p.dof
        } else {
            find(&self.doc, steps.current().id).and_then(|i| i.dof(&self.doc))
        };
        let at = (items.iter().position(|e| e.key == *steps.current())).unwrap_or(0);
        let blur = other_blur(&self.doc, &items[at..], has);
        if !blur.is_empty() {
            say.push((
                format!(
                    "Without their depth of field, which is fixed when CS2 starts: {}.",
                    blur.join(", ")
                ),
                false,
            ));
        }
        Some(Listing::new(steps, source, &items, self.of()))
    }
}

/// What a click means for the list that plays.
#[derive(Debug, PartialEq, Eq)]
enum Meant {
    Click(Click),
    Start(Source, Option<Id>),
    /// Not about a list, or something else is to play or CS2 to close:
    /// `requests` does it, and ends the list only if that went through.
    Nothing,
}

fn meant(want: Want, listed: bool) -> Meant {
    match want {
        Want::PlayList(source, from) => Meant::Start(source, from),
        Want::List(click) => Meant::Click(click),
        _ if !listed => Meant::Nothing,
        Want::Stop => Meant::Click(Click::Stop),
        Want::PlayShown(_) => Meant::Click(Click::Again),
        Want::PlaySelected | Want::Close | Want::Restart(_) => Meant::Nothing,
    }
}

/// Take in what was clicked, as far as it is about a list.
pub(super) fn clicks(
    mut preview: ResMut<Preview>,
    deck: Deck,
    sel: Res<Selection>,
    sequence: Option<ResMut<Sequence>>,
    proxy: Option<Res<EventLoopProxyWrapper>>,
    mut toasts: ResMut<Toasts>,
) {
    if let Some(mut s) = sequence.filter(|s| s.ask.is_some()) {
        preview.want = s.ask.take();
    }
    let Some(want) = preview.want else {
        return;
    };
    let p = &mut *preview;
    let mut say = Vec::new();
    match meant(want, p.list.is_some()) {
        Meant::Nothing => {}
        Meant::Start(source, from) => {
            p.want = None;
            let selected = selected(&deck.doc, &sel).map(|i| match i {
                Selected::Path(p) => Id::Path(p.id),
                Selected::Shot(s) => Id::Shot(s.id),
            });
            if let Some(mut list) = deck.start_list(p, source, from, selected, &mut say) {
                list.waker = proxy.and_then(|x| Waker::start(p.handle.clone(), &x));
                if let Some(mut old) = p.list.replace(list) {
                    old.tell(&mut say);
                }
            }
        }
        Meant::Click(click) => {
            p.want = None;
            if let Some(list) = p.list.take() {
                p.list = list.click(p, click, &mut deck.desk(&mut refuse_all, &mut say));
            }
        }
    }
    for (text, error) in say {
        toasts.push(text, error);
    }
}

/// A click sends no Play by itself.
fn refuse_all(_: &mut Preview, _: &Key, _: bool, _: bool) -> Result<u64, Refused> {
    Err(Refused::List("Something went wrong with the list.".into()))
}

impl Deck<'_> {
    fn desk<'a>(
        &'a self,
        play: &'a mut SendPlay<'a>,
        say: &'a mut Vec<(String, bool)>,
    ) -> Desk<'a> {
        Desk {
            doc: &self.doc,
            of: self.of(),
            play,
            say,
        }
    }
}

/// Keep the list going, and tell the shot list's button.
pub(super) fn step(
    mut preview: ResMut<Preview>,
    deck: Deck,
    sequence: Option<ResMut<Sequence>>,
    mut toasts: ResMut<Toasts>,
) {
    if preview.list.is_some() {
        let p = &mut *preview;
        let mut say = Vec::new();
        let mut play =
            |p: &mut Preview, key: &Key, paused, keep| deck.play_listed(p, key, paused, keep);
        if let Some(list) = p.list.take() {
            p.list = list.step(p, &mut deck.desk(&mut play, &mut say));
        }
        for (text, error) in say {
            toasts.push(text, error);
        }
    }
    if let Some(mut s) = sequence {
        let now = InCs2 {
            open: matches!(preview.stage(), Stage::Starting | Stage::Open),
            queue_too: Rules::default().queue_in_cs2,
            playing: (preview.list.as_ref())
                .filter(|l| l.running())
                .map(|l| l.at),
        };
        if s.cs2 != now {
            s.cs2 = now;
        }
    }
}

#[cfg(test)]
#[path = "list_tests.rs"]
mod tests;
