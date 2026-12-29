//! "Play list" in CS2: which shot is next, and what to send for it.
//!
//! Sightline leads. It sends one ordinary [`Play`](crate::preview::Play) per
//! shot and the next one when CS2 answers `ended`. This module decides; it
//! writes no files, reads no clock and knows no document. The caller hands
//! [`PlayList::step`] the list as it is now, the time and CS2's answers, and
//! carries out the one [`Order`] that comes back. The app and the test
//! program run the same code.
//!
//! Answers come as a set without order or times (`Session::acks`), so a step
//! looks only at which ones are there.
//!
//! **What the owner may still change, and every number nobody has measured
//! yet, is in [`Rules`], [`BEAT_MS`], [`PAUSE_AGAIN_MS`] and [`LOOK_EVERY`].**
//! A cut looks like two single Plays, which is what 0.2.0 ships with: CS2
//! stands still for the jump, up to about a second, then comes the run-up
//! (§27.13).

use std::time::{Duration, SystemTime};

use crate::preview::Ack;

/// How often the script writes its sign of life. ASSUMED: often enough to
/// notice, and rare enough not to cost frames.
pub const BEAT_MS: u32 = 1_000;
/// A `demo_pause` that hasn't taken by then is sent again. Measured: a pause
/// was in effect within 500 ms (research §27.5), with no finer number.
pub const PAUSE_AGAIN_MS: u32 = 500;

/// How often Sightline looks for CS2's answers while a list plays: each cut
/// waits up to this long. ASSUMED: short beside the script's own 100 ms, and
/// long enough to cost nothing.
pub const LOOK_EVERY: Duration = Duration::from_millis(25);

/// Where a list starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartAt {
    First,
    /// At the selected shot, if it is in the list.
    Selected,
}

/// The picks and the assumed numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    /// Pick: always the first shot. "Play from here" is separate.
    pub start: StartAt,
    /// Pick: "Play queue" plays in CS2 too, without the unticked shots.
    pub queue_in_cs2: bool,
    /// Pick: so many shots in a row that CS2 can't show end the list.
    pub misses_in_a_row: u32,
    /// Pick: a message CS2 couldn't read or passed over is sent again this
    /// often.
    pub resends: u32,
    /// ASSUMED: a script that shows signs of life for this long after a Play
    /// without answering it never saw it (it lists its folder every 100 ms).
    pub no_answer: Duration,
    /// ASSUMED: without a sign of life for this long, CS2 "isn't answering".
    pub silent: Duration,
    /// The same while a demo loads, which blocks the script (measured: 5-9 s,
    /// §27.5). The script's own limit is
    /// [`DEMO_TIMEOUT_MS`](crate::preview::DEMO_TIMEOUT_MS); this is a little
    /// more, so its answer comes first.
    pub silent_loading: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            start: StartAt::First,
            queue_in_cs2: true,
            misses_in_a_row: 3,
            resends: 1,
            no_answer: Duration::from_secs(5),
            silent: Duration::from_secs(10),
            silent_loading: Duration::from_millis(crate::preview::DEMO_TIMEOUT_MS as u64)
                + Duration::from_secs(10),
        }
    }
}

/// One shot of the list, as it is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry<K> {
    /// What tells it from every other shot. Ids are reused, so the kind and
    /// the player belong in it.
    pub key: K,
    pub name: String,
    /// In a player's eyes: such a Play must answer `onplayer`. (A follow shot
    /// never does.)
    pub eyes: bool,
    /// Why it can't be played at all, if it can't.
    pub blocked: Option<String>,
}

/// A click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Next,
    Previous,
    /// The shot shown, from its start.
    Again,
    Pause,
    Continue,
    Stop,
}

/// CS2, as Sightline sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cs2 {
    /// Not there yet, or its script hasn't started.
    Starting,
    /// Its script runs `since` then; the last sign of life was `heard`
    /// ([`Pulse`]).
    Up {
        since: Duration,
        heard: Duration,
    },
    Gone,
}

/// What a step looks at. Times count from any fixed moment.
pub struct Now<'a, K> {
    pub time: Duration,
    /// The list in its present order; for a queue, without the unticked.
    pub items: &'a [Entry<K>],
    pub cs2: Cs2,
    /// The answers to a message.
    pub acks: &'a dyn Fn(u64) -> Vec<Ack>,
    /// The newest message of any kind has an answer. The script loads only
    /// the newest one it hasn't seen, so a Hold sent earlier would wipe out
    /// whatever is still waiting.
    pub quiet: bool,
}

/// What to do now.
#[derive(Clone, Debug, PartialEq)]
pub enum Order<K> {
    Nothing,
    /// Send this shot, then call [`PlayList::sent`] or
    /// [`PlayList::refused`].
    Play {
        key: K,
        paused: bool,
        /// Don't load the project's demo over another one.
        keep_other_demo: bool,
    },
    /// Send a Hold, then call [`PlayList::hold_sent`].
    Hold {
        paused: bool,
    },
    /// The last shot is through. The list stays (Previous and Again work).
    /// With `stop`, send a Stop: CS2 is showing something that failed.
    Finished {
        stop: bool,
    },
    /// The list is over; drop it. With `stop`, send a Stop.
    Over {
        why: Over,
        stop: bool,
    },
}

/// Why a list is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Over {
    /// Stop was clicked, or CS2 closed after the last shot.
    Stopped,
    Cs2Closed,
    OtherDemo,
    DemoGone,
    DemoTimeout,
    TooManyMisses,
    /// A message couldn't be read, or was passed over, again and again.
    Unreadable,
    /// CS2 lives but never took the Play in.
    NoAnswer,
}

impl Over {
    /// What to tell the player, if anything.
    pub fn text(self) -> Option<&'static str> {
        Some(match self {
            Over::Stopped => return None,
            Over::Cs2Closed => "CS2 was closed, so the list stopped.",
            Over::OtherDemo => "CS2 has another demo loaded, so the list stopped.",
            Over::DemoGone => "The demo stopped playing in CS2, so the list stopped.",
            Over::DemoTimeout => "The demo didn't load in CS2, so the list stopped.",
            Over::TooManyMisses => "Several shots in a row couldn't be shown, so the list stopped.",
            Over::Unreadable => "CS2 couldn't read Sightline's message, so the list stopped.",
            Over::NoAnswer => "CS2 didn't react to the next shot, so the list stopped.",
        })
    }
}

/// What went wrong with a shot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Never sent: it can't be played.
    Blocked(String),
    /// Sightline couldn't build or send it.
    Refused(String),
    CampathFailed,
    SeekTimeout,
    NoPlayer,
    /// Shown, but the spectator took long to get to the player.
    PlayerSlow,
    /// Shown, but the body it stays on was lost.
    BodyLost,
}

impl Fault {
    /// Was the shot left out (rather than shown with a flaw)?
    pub fn left_out(&self) -> bool {
        !matches!(self, Fault::PlayerSlow | Fault::BodyLost)
    }

    pub fn text(&self) -> &str {
        match self {
            Fault::Blocked(why) | Fault::Refused(why) => why,
            Fault::CampathFailed => "HLAE couldn't load the camera path",
            Fault::SeekTimeout => "the demo didn't reach the shot",
            Fault::NoPlayer => "CS2 never showed the player",
            Fault::PlayerSlow => "the player's view came late",
            Fault::BodyLost => "the body was lost",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    pub name: String,
    pub fault: Fault,
}

/// One line that names the shots with a problem, or `None`.
pub fn report(misses: &[Miss]) -> Option<String> {
    let part = |out: bool, intro: &str| {
        let names: Vec<String> = misses
            .iter()
            .filter(|m| m.fault.left_out() == out)
            .map(|m| format!("{} ({})", m.name, m.fault.text()))
            .collect();
        (!names.is_empty()).then(|| format!("{intro}: {}.", names.join(", ")))
    };
    let parts: Vec<String> = [part(true, "Skipped"), part(false, "Shown with a problem")]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// What the bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doing {
    GoingTo,
    Playing,
    Paused,
    Finished,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown<'a> {
    /// From 1.
    pub at: usize,
    pub total: usize,
    pub name: &'a str,
    pub doing: Doing,
    /// The last shot, but it went wrong.
    pub skipped: bool,
    /// CS2 hasn't shown a sign of life for too long.
    pub silent: bool,
    pub previous: bool,
    pub next: bool,
}

impl Shown<'_> {
    /// The bar's words, as agreed with the CS2 status bar.
    pub fn line(&self) -> String {
        let (at, total, name) = (self.at, self.total, self.name);
        if self.silent {
            return "CS2 isn't answering".into();
        }
        match self.doing {
            Doing::GoingTo => format!("{at}/{total} · Going to {name}…"),
            Doing::Playing => format!("{at}/{total} · Playing {name}"),
            Doing::Paused => format!("{at}/{total} · Paused · {name}"),
            Doing::Finished if self.skipped => format!("{at}/{total} · {name}: skipped"),
            Doing::Finished => format!("{at}/{total} · {name}: ended"),
        }
    }
}

/// When the script last gave a sign of life. It writes one file over and
/// over; what counts is that the file's time changes, never what it says, so
/// two clocks that differ don't matter.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pulse {
    up: Option<(Duration, Duration)>,
    file: Option<SystemTime>,
}

impl Pulse {
    /// `alive`: CS2 is open or starting. `ready`: its script has started.
    /// `file`: `Session::beat`.
    pub fn feel(
        &mut self,
        time: Duration,
        alive: bool,
        ready: bool,
        file: Option<SystemTime>,
    ) -> Cs2 {
        if !alive {
            *self = Self::default();
            return Cs2::Gone;
        }
        if !ready {
            *self = Self::default();
            return Cs2::Starting;
        }
        let (since, heard) = self.up.get_or_insert((time, time));
        if file != self.file {
            self.file = file;
            *heard = time;
        }
        Cs2::Up {
            since: *since,
            heard: *heard,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum At {
    /// To be sent; sent `tries` times before without being taken.
    Due {
        tries: u32,
    },
    Sent {
        n: u64,
        time: Duration,
        tries: u32,
    },
    /// The last shot is through (its message number, if it was sent).
    Finished {
        n: Option<u64>,
        skipped: bool,
    },
    Over,
}

/// A list playing in CS2.
#[derive(Clone, Debug)]
pub struct PlayList<K> {
    rules: Rules,
    now: Entry<K>,
    /// The shots around the current one, as they were when it was last in
    /// the list: if it is deleted, the next one is still known.
    before: Vec<K>,
    after: Vec<K>,
    total: usize,
    at: At,
    /// The Play sent last is on the screen.
    playing: bool,
    silent: bool,
    want_paused: bool,
    /// What CS2 was told last.
    told_paused: bool,
    /// A Hold CS2 hasn't taken yet, and how often it was sent before.
    hold: Option<u64>,
    hold_tries: u32,
    /// The project's demo has been up in this list: from now on another one
    /// is the player's doing.
    loaded: bool,
    in_a_row: u32,
    misses: Vec<Miss>,
}

impl<K: Clone + PartialEq> PlayList<K> {
    /// Start at `from` ("Play from here"), else where the rules say. `None`
    /// if nothing from there on can be played.
    pub fn start(
        rules: Rules,
        items: &[Entry<K>],
        from: Option<&K>,
        selected: Option<&K>,
    ) -> Option<Self> {
        let from = from.or(match rules.start {
            StartAt::First => None,
            StartAt::Selected => selected,
        });
        let first = from
            .and_then(|k| items.iter().position(|e| e.key == *k))
            .unwrap_or(0);
        let mut misses = Vec::new();
        let now = pick(items.get(first..)?.iter(), Some(&mut misses))?;
        let mut list = Self {
            rules,
            now: now.clone(),
            before: Vec::new(),
            after: Vec::new(),
            total: items.len(),
            at: At::Due { tries: 0 },
            playing: false,
            silent: false,
            want_paused: false,
            told_paused: false,
            hold: None,
            hold_tries: 0,
            loaded: false,
            in_a_row: 0,
            misses,
        };
        list.look_around(items);
        Some(list)
    }

    /// Note where the current shot is now, if it is still in the list.
    fn look_around(&mut self, items: &[Entry<K>]) {
        self.total = items.len();
        if let Some(i) = items.iter().position(|e| e.key == self.now.key) {
            self.now = items[i].clone();
            let keys = |s: &[Entry<K>]| s.iter().map(|e| e.key.clone()).collect();
            self.before = keys(&items[..i]);
            self.after = keys(&items[i + 1..]);
        }
    }

    /// The nearest shot that can be played after (or before) the current
    /// one.
    fn neighbour<'a>(
        &self,
        items: &'a [Entry<K>],
        forward: bool,
        misses: Option<&mut Vec<Miss>>,
    ) -> Option<&'a Entry<K>> {
        let find = |k: &K| items.iter().find(|e| e.key == *k);
        if forward {
            pick(self.after.iter().filter_map(find), misses)
        } else {
            pick(self.before.iter().rev().filter_map(find), misses)
        }
    }

    fn go_to(&mut self, to: Entry<K>, items: &[Entry<K>]) {
        self.now = to;
        self.look_around(items);
        self.due(0);
    }

    /// The shot about to be sent is `now`: its key changed since. Anything
    /// already sent is judged by what it was then.
    pub fn becomes(&mut self, now: &Entry<K>, items: &[Entry<K>]) {
        if self.is_due() {
            self.now = now.clone();
            self.look_around(items);
        }
    }

    fn due(&mut self, tries: u32) {
        self.at = At::Due { tries };
        self.playing = false;
        self.hold = None;
        self.hold_tries = 0;
    }

    /// Take a click in. What follows from it comes from the next
    /// [`PlayList::step`], except for a Stop, which is over at once.
    pub fn click(&mut self, click: Click, items: &[Entry<K>]) -> Order<K> {
        if self.at == At::Over {
            return Order::Nothing;
        }
        self.look_around(items);
        match click {
            Click::Next | Click::Previous => {
                let to = self.neighbour(items, click == Click::Next, None).cloned();
                if let Some(to) = to {
                    self.want_paused = false;
                    self.in_a_row = 0;
                    self.go_to(to, items);
                }
            }
            Click::Again => {
                self.want_paused = false;
                self.in_a_row = 0;
                self.due(0);
            }
            Click::Pause => {
                if !matches!(self.at, At::Finished { .. }) {
                    self.want_paused = true;
                }
            }
            Click::Continue => self.want_paused = false,
            Click::Stop => return self.over(Over::Stopped, true),
        }
        Order::Nothing
    }

    fn over(&mut self, why: Over, stop: bool) -> Order<K> {
        self.at = At::Over;
        Order::Over { why, stop }
    }

    /// What to do now.
    pub fn step(&mut self, now: &Now<K>) -> Order<K> {
        if self.at == At::Over {
            return Order::Nothing;
        }
        self.look_around(now.items);
        let (since, heard) = match now.cs2 {
            Cs2::Gone => {
                let finished = matches!(self.at, At::Finished { .. });
                let why = if finished {
                    Over::Stopped
                } else {
                    Over::Cs2Closed
                };
                return self.over(why, false);
            }
            // The first Play is written before CS2 is started, and waits.
            Cs2::Starting => (now.time, now.time),
            Cs2::Up { since, heard } => (since, heard),
        };
        match self.at {
            At::Over => Order::Nothing,
            At::Due { .. } => {
                self.silent = now.time.saturating_sub(heard) > self.rules.silent;
                Order::Play {
                    key: self.now.key.clone(),
                    paused: self.want_paused,
                    keep_other_demo: self.loaded,
                }
            }
            At::Finished { n, .. } => {
                self.silent = now.time.saturating_sub(heard) > self.rules.silent;
                if n.is_some_and(|n| (now.acks)(n).contains(&Ack::OtherDemo)) {
                    return self.over(Over::OtherDemo, false);
                }
                Order::Nothing
            }
            At::Sent { n, time, tries } => {
                let acks = (now.acks)(n);
                let has = |a| acks.contains(&a);
                let loading = has(Ack::LoadingDemo) && !has(Ack::DemoLoaded);
                let limit = if loading {
                    self.rules.silent_loading
                } else {
                    self.rules.silent
                };
                self.silent = now.time.saturating_sub(heard) > limit;
                if has(Ack::LoadFailed) || has(Ack::Skipped) {
                    return self.again(tries, Over::Unreadable);
                }
                if acks.is_empty() {
                    // Counted only up to the last sign of life: a script
                    // blocked by a loading demo isn't ignoring the message.
                    if heard.saturating_sub(time.max(since)) > self.rules.no_answer {
                        return self.again(tries, Over::NoAnswer);
                    }
                    return Order::Nothing;
                }
                self.loaded |= has(Ack::DemoLoaded) || has(Ack::Seeking);
                for (ack, why) in [
                    (Ack::OtherDemo, Over::OtherDemo),
                    (Ack::DemoGone, Over::DemoGone),
                    (Ack::DemoTimeout, Over::DemoTimeout),
                ] {
                    if has(ack) {
                        // Nothing plays for the script any more, and a Stop
                        // would pause the other demo.
                        return self.over(why, false);
                    }
                }
                self.playing = has(Ack::Playing);
                let on_player = has(Ack::OnPlayer);
                let fault = if has(Ack::CampathFailed) {
                    Some(Fault::CampathFailed)
                } else if has(Ack::SeekTimeout) {
                    Some(Fault::SeekTimeout)
                } else if !on_player && (has(Ack::NoPlayer) || self.now.eyes && has(Ack::Ended)) {
                    // A shot shorter than the script's limit ends without
                    // `noplayer`.
                    Some(Fault::NoPlayer)
                } else {
                    None
                };
                if let Some(fault) = fault {
                    self.in_a_row += 1;
                    self.note(fault);
                    if self.in_a_row >= self.rules.misses_in_a_row {
                        return self.over(Over::TooManyMisses, true);
                    }
                    return self.advance(now.items, true);
                }
                // Without `onplayer` it isn't late yet but may never come.
                if has(Ack::PlayerSlow) && on_player {
                    self.note(Fault::PlayerSlow);
                }
                if has(Ack::BodyLost) {
                    self.note(Fault::BodyLost);
                }
                if has(Ack::Ended) {
                    self.in_a_row = 0;
                    if self.want_paused {
                        // Paused at the very end: CS2 stands on the last
                        // picture, and Continue goes on.
                        return Order::Nothing;
                    }
                    return self.advance(now.items, false);
                }
                self.hold(now)
            }
        }
    }

    /// Send the current shot once more, or give up.
    fn again(&mut self, tries: u32, why: Over) -> Order<K> {
        if tries >= self.rules.resends {
            return self.over(why, true);
        }
        self.due(tries + 1);
        Order::Nothing
    }

    fn advance(&mut self, items: &[Entry<K>], failed: bool) -> Order<K> {
        let mut misses = std::mem::take(&mut self.misses);
        let next = self.neighbour(items, true, Some(&mut misses)).cloned();
        self.misses = misses;
        if let Some(next) = next {
            self.go_to(next, items);
            return Order::Nothing;
        }
        let n = match self.at {
            At::Sent { n, .. } => Some(n),
            _ => None,
        };
        self.at = At::Finished { n, skipped: failed };
        self.want_paused = false;
        Order::Finished { stop: failed }
    }

    fn note(&mut self, fault: Fault) {
        let miss = Miss {
            name: self.now.name.clone(),
            fault,
        };
        if !self.misses.contains(&miss) {
            self.misses.push(miss);
        }
    }

    /// Bring CS2's pause in line with what is wanted. The Play has an answer
    /// by now, so a Hold can't wipe it out.
    fn hold(&mut self, now: &Now<K>) -> Order<K> {
        if let Some(n) = self.hold {
            let acks = (now.acks)(n);
            if acks.is_empty() {
                return Order::Nothing;
            }
            self.hold = None;
            if acks.contains(&Ack::LoadFailed) || acks.contains(&Ack::Skipped) {
                // It never got there.
                self.told_paused = !self.told_paused;
                if self.hold_tries > self.rules.resends {
                    return self.over(Over::Unreadable, true);
                }
            } else {
                self.hold_tries = 0;
            }
        }
        if self.want_paused == self.told_paused || !now.quiet {
            return Order::Nothing;
        }
        Order::Hold {
            paused: self.want_paused,
        }
    }

    /// The Play asked for went out as message `n`.
    pub fn sent(&mut self, n: u64, time: Duration) {
        if let At::Due { tries } = self.at {
            self.at = At::Sent { n, time, tries };
            self.told_paused = self.want_paused;
        }
    }

    /// The Play asked for couldn't be built or sent: on to the next shot.
    /// Counts like one that CS2 couldn't show.
    pub fn refused(&mut self, why: String, items: &[Entry<K>]) -> Order<K> {
        if !matches!(self.at, At::Due { .. }) {
            return Order::Nothing;
        }
        self.in_a_row += 1;
        self.note(Fault::Refused(why));
        if self.in_a_row >= self.rules.misses_in_a_row {
            return self.over(Over::TooManyMisses, true);
        }
        self.advance(items, true)
    }

    /// The Hold asked for went out as message `n`.
    pub fn hold_sent(&mut self, n: u64) {
        self.hold = Some(n);
        self.hold_tries += 1;
        self.told_paused = !self.told_paused;
    }

    /// The shot CS2 shows or is going to (for the mark in the list).
    pub fn current(&self) -> &K {
        &self.now.key
    }

    /// Still under way: edits by add-ons wait. Not once the last shot is
    /// through.
    pub fn running(&self) -> bool {
        matches!(self.at, At::Due { .. } | At::Sent { .. })
    }

    /// The next step sends a shot.
    pub fn is_due(&self) -> bool {
        matches!(self.at, At::Due { .. })
    }

    /// A Hold whose answer hasn't been seen yet: its files must stay.
    pub fn waiting_hold(&self) -> Option<u64> {
        self.hold
    }

    /// The shots with a problem so far.
    pub fn misses(&self) -> &[Miss] {
        &self.misses
    }

    /// For the bar, as of the last step.
    pub fn shown(&self, items: &[Entry<K>]) -> Shown<'_> {
        let doing = match self.at {
            At::Finished { .. } | At::Over => Doing::Finished,
            _ if self.want_paused => Doing::Paused,
            _ if self.playing => Doing::Playing,
            _ => Doing::GoingTo,
        };
        Shown {
            // A deleted shot keeps the number it had, as far as there is one.
            at: (self.before.len() + 1).min(self.total.max(1)),
            total: self.total,
            name: &self.now.name,
            doing,
            skipped: matches!(self.at, At::Finished { skipped: true, .. }),
            silent: self.silent && self.at != At::Over,
            previous: self.neighbour(items, false, None).is_some(),
            next: self.neighbour(items, true, None).is_some(),
        }
    }
}

/// The first shot that can be played; the ones passed over go to `misses`.
fn pick<'a, K: 'a>(
    items: impl Iterator<Item = &'a Entry<K>>,
    mut misses: Option<&mut Vec<Miss>>,
) -> Option<&'a Entry<K>> {
    for e in items {
        let Some(why) = &e.blocked else {
            return Some(e);
        };
        if let Some(m) = misses.as_deref_mut() {
            let miss = Miss {
                name: e.name.clone(),
                fault: Fault::Blocked(why.clone()),
            };
            if !m.contains(&miss) {
                m.push(miss);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn path(key: u32) -> Entry<u32> {
        Entry {
            key,
            name: format!("S{key}"),
            eyes: false,
            blocked: None,
        }
    }

    fn eyes(key: u32) -> Entry<u32> {
        Entry {
            eyes: true,
            ..path(key)
        }
    }

    fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Sightline's side as the app does it, with CS2's answers by hand.
    struct Desk {
        list: PlayList<u32>,
        items: Vec<Entry<u32>>,
        acks: BTreeMap<u64, Vec<Ack>>,
        /// Every message: what it was.
        sent: Vec<Order<u32>>,
        time: Duration,
        cs2: Cs2,
        quiet: bool,
    }

    impl Desk {
        fn new(items: Vec<Entry<u32>>) -> Self {
            let list = PlayList::start(Rules::default(), &items, None, None).unwrap();
            let mut d = Desk {
                list,
                items,
                acks: BTreeMap::new(),
                sent: Vec::new(),
                time: secs(100),
                cs2: Cs2::Starting,
                quiet: true,
            };
            assert_eq!(d.step(), d.play(0));
            d.beat(1);
            d
        }

        /// The Play sent as message `i + 1`.
        fn play(&self, i: usize) -> Order<u32> {
            self.sent[i].clone()
        }

        fn number(&self) -> u64 {
            self.sent.len() as u64
        }

        /// Time passes with CS2 alive.
        fn beat(&mut self, s: u64) {
            self.time += secs(s);
            let since = match self.cs2 {
                Cs2::Up { since, .. } => since,
                _ => self.time,
            };
            self.cs2 = Cs2::Up {
                since,
                heard: self.time,
            };
        }

        /// One step; the order is carried out as the app does.
        fn once(&mut self) -> Order<u32> {
            let acks = &self.acks;
            let o = self.list.step(&Now {
                time: self.time,
                items: &self.items,
                cs2: self.cs2,
                acks: &|n| acks.get(&n).cloned().unwrap_or_default(),
                quiet: self.quiet,
            });
            match &o {
                Order::Play { .. } => {
                    self.sent.push(o.clone());
                    self.list.sent(self.sent.len() as u64, self.time);
                }
                Order::Hold { .. } => {
                    self.sent.push(o.clone());
                    self.list.hold_sent(self.sent.len() as u64);
                }
                _ => {}
            }
            o
        }

        /// Steps until something is to be done (going on takes two).
        fn step(&mut self) -> Order<u32> {
            match self.once() {
                Order::Nothing => self.once(),
                o => o,
            }
        }

        /// CS2 answers the newest message.
        fn says(&mut self, acks: &[Ack]) -> Order<u32> {
            let n = self.number();
            self.answers(n, acks)
        }

        fn answers(&mut self, n: u64, acks: &[Ack]) -> Order<u32> {
            self.acks.entry(n).or_default().extend(acks);
            self.step()
        }

        fn click(&mut self, c: Click) -> Order<u32> {
            match self.list.click(c, &self.items) {
                Order::Nothing => self.step(),
                o => o,
            }
        }

        fn keys(&self) -> Vec<u32> {
            self.sent
                .iter()
                .filter_map(|o| match o {
                    Order::Play { key, .. } => Some(*key),
                    _ => None,
                })
                .collect()
        }

        fn line(&self) -> String {
            self.list.shown(&self.items).line()
        }

        fn doing(&self) -> Doing {
            self.list.shown(&self.items).doing
        }
    }

    const UP: [Ack; 3] = [Ack::Received, Ack::Seeking, Ack::Playing];
    const DONE: [Ack; 4] = [Ack::Received, Ack::Seeking, Ack::Playing, Ack::Ended];

    fn played(key: u32) -> Order<u32> {
        Order::Play {
            key,
            paused: false,
            keep_other_demo: true,
        }
    }

    #[test]
    fn shots_play_one_after_the_other_in_list_order() {
        let mut d = Desk::new(vec![path(5), eyes(2), path(9)]);
        // The first may load the demo, the others not over another one.
        assert_eq!(
            d.play(0),
            Order::Play {
                key: 5,
                paused: false,
                keep_other_demo: false
            }
        );
        assert_eq!(d.line(), "1/3 · Going to S5…");
        assert_eq!(d.says(&UP), Order::Nothing);
        assert_eq!(d.line(), "1/3 · Playing S5");
        assert_eq!(d.says(&[Ack::Ended]), played(2));
        assert_eq!(d.line(), "2/3 · Going to S2…");
        assert_eq!(d.says(&[Ack::OnPlayer]), Order::Nothing);
        assert_eq!(d.says(&DONE), played(9));
        assert!(d.list.running());
        assert_eq!(d.says(&DONE), Order::Finished { stop: false });
        // Said once, and the list stays for Previous and Again.
        assert_eq!(d.step(), Order::Nothing);
        assert!(!d.list.running());
        assert_eq!(d.line(), "3/3 · S9: ended");
        assert_eq!(report(d.list.misses()), None);
        assert_eq!(d.click(Click::Next), Order::Nothing);
        assert_eq!(d.click(Click::Pause), Order::Nothing);
        assert_eq!(d.doing(), Doing::Finished);
        assert_eq!(d.click(Click::Previous), played(2));
        assert!(d.list.running());
    }

    #[test]
    fn it_starts_at_the_first_shot_or_from_here() {
        let items = vec![path(1), path(2), path(3)];
        let start = |rules, from: Option<&u32>, sel: Option<&u32>| {
            *PlayList::start(rules, &items, from, sel).unwrap().current()
        };
        assert_eq!(start(Rules::default(), None, Some(&2)), 1);
        assert_eq!(start(Rules::default(), Some(&3), Some(&2)), 3);
        let other = Rules {
            start: StartAt::Selected,
            ..Rules::default()
        };
        assert_eq!(start(other, None, Some(&2)), 2);
        assert!(PlayList::<u32>::start(Rules::default(), &[], None, None).is_none());
    }

    #[test]
    fn a_shot_that_cant_be_played_is_passed_over_and_named() {
        let blocked = |key| Entry {
            blocked: Some("needs more keys".into()),
            ..path(key)
        };
        let mut d = Desk::new(vec![blocked(1), path(2), blocked(3), blocked(4), path(5)]);
        assert_eq!(d.says(&DONE), played(5));
        // Never sent, so they aren't CS2's misses in a row.
        assert_eq!(d.says(&DONE), Order::Finished { stop: false });
        assert_eq!(d.keys(), [2, 5]);
        assert_eq!(
            report(d.list.misses()).unwrap(),
            "Skipped: S1 (needs more keys), S3 (needs more keys), S4 (needs more keys)."
        );
        assert_eq!(d.click(Click::Previous), played(2));
        assert!(!d.list.shown(&d.items).previous);
        let all = [blocked(1), blocked(2)];
        assert!(PlayList::start(Rules::default(), &all, None, None).is_none());
    }

    #[test]
    fn edits_during_the_list_count_from_the_next_shot() {
        let mut d = Desk::new((1..=5).map(path).collect());
        d.says(&UP);
        // Moved, and one put in: what follows is what follows now.
        d.items = vec![path(4), path(1), path(6), path(2), path(3), path(5)];
        assert_eq!(d.step(), Order::Nothing);
        assert_eq!(d.line(), "2/6 · Playing S1");
        assert_eq!(d.says(&[Ack::Ended]), played(6));
        d.says(&UP);
        // The one playing goes: the one that took its place.
        d.items = vec![path(4), path(1), path(2), path(3), path(5)];
        assert_eq!(d.step(), Order::Nothing);
        assert_eq!(d.line(), "3/5 · Playing S6");
        // And that one too, before the cut.
        d.items = vec![path(4), path(1), path(3), path(5)];
        assert_eq!(d.says(&[Ack::Ended]), played(3));
        d.says(&UP);
        // Everything after it goes.
        d.items = vec![path(4)];
        assert_eq!(d.step(), Order::Nothing);
        assert_eq!(d.line(), "1/1 · Playing S3");
        assert_eq!(d.says(&[Ack::Ended]), Order::Finished { stop: false });
        assert_eq!(d.click(Click::Previous), played(4));
        // Even an empty list doesn't trip it.
        d.items.clear();
        assert_eq!(d.says(&DONE), Order::Finished { stop: false });
        assert_eq!(d.line(), "1/0 · S4: ended");
    }

    #[test]
    fn a_renamed_shot_shows_its_new_name() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.items[0].name = "New".into();
        d.says(&UP);
        assert_eq!(d.line(), "1/2 · Playing New");
    }

    #[test]
    fn pause_holds_and_continue_goes_on() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&UP);
        assert_eq!(d.click(Click::Pause), Order::Hold { paused: true });
        assert_eq!(d.line(), "1/2 · Paused · S1");
        assert_eq!(d.step(), Order::Nothing, "sent once");
        assert_eq!(d.says(&[Ack::Received, Ack::Paused]), Order::Nothing);
        assert_eq!(d.click(Click::Continue), Order::Hold { paused: false });
        assert_eq!(d.says(&[Ack::Received, Ack::Resumed]), Order::Nothing);
        assert_eq!(d.line(), "1/2 · Playing S1");
        assert_eq!(d.answers(1, &[Ack::Ended]), played(2));
    }

    #[test]
    fn a_pause_never_wipes_out_a_message_cs2_hasnt_read() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        // The Play has no answer yet.
        assert_eq!(d.click(Click::Pause), Order::Nothing);
        assert_eq!(d.line(), "1/2 · Paused · S1");
        // Now it has, but a look is on its way.
        d.quiet = false;
        assert_eq!(d.says(&[Ack::Received, Ack::Seeking]), Order::Nothing);
        d.quiet = true;
        assert_eq!(d.step(), Order::Hold { paused: true });
        // Continue before the Hold was read: it waits for that, too.
        assert_eq!(d.click(Click::Continue), Order::Nothing);
        assert_eq!(d.says(&[Ack::Received]), Order::Hold { paused: false });
        // Pause and Continue in one go: nothing to send.
        d.says(&[Ack::Received]);
        d.list.click(Click::Pause, &d.items);
        assert_eq!(d.click(Click::Continue), Order::Nothing);
    }

    #[test]
    fn a_pause_at_the_very_end_keeps_the_list_there() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&UP);
        d.list.click(Click::Pause, &d.items);
        assert_eq!(d.says(&[Ack::Ended]), Order::Nothing);
        assert_eq!(d.line(), "1/2 · Paused · S1");
        assert_eq!(d.click(Click::Continue), played(2));
    }

    #[test]
    fn a_shot_missed_while_paused_leads_to_the_next_one_waiting() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&[Ack::Received]);
        d.click(Click::Pause);
        assert_eq!(
            d.answers(1, &[Ack::SeekTimeout]),
            Order::Play {
                key: 2,
                paused: true,
                keep_other_demo: false
            }
        );
        // It went out paused, so no Hold follows.
        assert_eq!(d.says(&UP), Order::Nothing);
        assert_eq!(d.click(Click::Continue), Order::Hold { paused: false });
    }

    #[test]
    fn next_and_previous_play_at_once_and_the_last_click_counts() {
        let mut d = Desk::new((1..=4).map(path).collect());
        assert!(!d.list.shown(&d.items).previous);
        // Three clicks between two updates: one Play.
        for _ in 0..2 {
            d.list.click(Click::Next, &d.items);
        }
        d.click(Click::Next);
        assert_eq!(d.keys(), [1, 4]);
        assert!(!d.list.shown(&d.items).next);
        assert_eq!(d.click(Click::Next), Order::Nothing);
        // A late answer to the first doesn't matter.
        assert_eq!(d.answers(1, &[Ack::Skipped]), Order::Nothing);
        d.says(&UP);
        d.click(Click::Pause);
        d.says(&[Ack::Received]);
        // From a pause, the other shot plays.
        assert_eq!(d.click(Click::Previous), played(3));
        assert_eq!(d.doing(), Doing::GoingTo);
        assert_eq!(d.says(&UP), Order::Nothing);
        assert_eq!(d.click(Click::Again), played(3));
    }

    #[test]
    fn stop_is_over_at_once_and_stays_over() {
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&UP);
        let stop = Order::Over {
            why: Over::Stopped,
            stop: true,
        };
        assert_eq!(d.click(Click::Stop), stop);
        assert_eq!(Over::Stopped.text(), None);
        assert_eq!(d.says(&[Ack::Ended]), Order::Nothing);
        assert_eq!(d.click(Click::Next), Order::Nothing);
        assert_eq!(d.keys(), [1]);
    }

    #[test]
    fn a_shot_cs2_cant_show_is_skipped_and_named() {
        let mut d = Desk::new(vec![path(1), eyes(2), eyes(3), path(4), path(5)]);
        assert_eq!(
            d.says(&[Ack::Seeking, Ack::CampathFailed, Ack::Playing]),
            played(2)
        );
        // Too short for `noplayer`: it ends and never said `onplayer`.
        assert_eq!(d.says(&DONE), played(3));
        // Late, but there. That also ends the row of misses.
        d.says(&[Ack::NoPlayer, Ack::PlayerSlow, Ack::OnPlayer]);
        assert_eq!(d.says(&DONE), played(4));
        assert_eq!(d.says(&[Ack::SeekTimeout]), played(5));
        // The last one fails: CS2 shows something wrong, so it is stopped.
        assert_eq!(
            d.says(&[Ack::CampathFailed]),
            Order::Finished { stop: true }
        );
        assert_eq!(d.list.shown(&d.items).line(), "5/5 · S5: skipped");
        assert_eq!(
            report(d.list.misses()).unwrap(),
            "Skipped: S1 (HLAE couldn't load the camera path), S2 (CS2 never showed the \
             player), S4 (the demo didn't reach the shot), S5 (HLAE couldn't load the camera \
             path). Shown with a problem: S3 (the player's view came late)."
        );
    }

    #[test]
    fn a_player_who_never_came_isnt_late_too() {
        let mut d = Desk::new(vec![eyes(1), path(2)]);
        d.says(&[Ack::PlayerSlow]);
        assert_eq!(d.says(&DONE), played(2));
        let faults: Vec<_> = d.list.misses().iter().map(|m| &m.fault).collect();
        assert_eq!(faults, [&Fault::NoPlayer]);
    }

    #[test]
    fn a_shot_changed_into_another_kind_counts_from_its_next_play() {
        let mut d = Desk::new(vec![eyes(1), path(3)]);
        d.items[0] = path(2);
        let (now, items) = (d.items[0].clone(), d.items.clone());
        // What runs is still the player's view.
        d.list.becomes(&now, &items);
        assert_eq!(d.list.current(), &1);
        assert_eq!(d.list.click(Click::Again, &items), Order::Nothing);
        d.list.becomes(&now, &items);
        assert_eq!(d.list.current(), &2);
        assert!(matches!(d.step(), Order::Play { key: 2, .. }));
        assert_eq!(d.says(&DONE), played(3));
        assert_eq!(d.list.misses(), []);
    }

    #[test]
    fn a_follow_shot_needs_no_onplayer() {
        // The script says `onplayer` only for a player's eyes.
        let mut d = Desk::new(vec![path(1), path(2)]);
        assert_eq!(d.says(&DONE), played(2));
        assert!(d.list.misses().is_empty());
        assert_eq!(d.says(&[Ack::NoPlayer]), Order::Finished { stop: true });
        assert_eq!(d.list.misses()[0].fault, Fault::NoPlayer);
    }

    #[test]
    fn three_misses_in_a_row_end_the_list() {
        let mut d = Desk::new((1..=6).map(path).collect());
        d.says(&[Ack::SeekTimeout]);
        d.says(&[Ack::SeekTimeout]);
        assert_eq!(d.says(&DONE), played(4), "one that works starts over");
        d.says(&[Ack::SeekTimeout]);
        d.says(&[Ack::SeekTimeout]);
        assert_eq!(
            d.says(&[Ack::SeekTimeout]),
            Order::Over {
                why: Over::TooManyMisses,
                stop: true
            }
        );
        // Ones Sightline couldn't build count, too.
        let items: Vec<_> = (1..=4).map(path).collect();
        let mut l = PlayList::start(Rules::default(), &items, None, None).unwrap();
        assert_eq!(l.refused("no".into(), &items), Order::Nothing);
        assert_eq!(l.refused("no".into(), &items), Order::Nothing);
        assert_eq!(*l.current(), 3);
        assert!(matches!(
            l.refused("no".into(), &items),
            Order::Over {
                why: Over::TooManyMisses,
                ..
            }
        ));
    }

    #[test]
    fn a_message_cs2_couldnt_read_is_sent_again_once() {
        for bad in [Ack::LoadFailed, Ack::Skipped] {
            let mut d = Desk::new(vec![path(1), path(2)]);
            assert!(matches!(d.says(&[bad]), Order::Play { key: 1, .. }));
            assert_eq!(
                d.says(&[bad]),
                Order::Over {
                    why: Over::Unreadable,
                    stop: true
                }
            );
            // The next shot has its own second try.
            let mut d = Desk::new(vec![path(1), path(2)]);
            d.says(&[bad]);
            assert_eq!(d.says(&DONE), played(2));
            assert_eq!(d.says(&[bad]), played(2));
        }
        // The same for a Hold.
        let mut d = Desk::new(vec![path(1)]);
        d.says(&UP);
        d.click(Click::Pause);
        assert_eq!(d.says(&[Ack::LoadFailed]), Order::Hold { paused: true });
        assert!(matches!(
            d.says(&[Ack::LoadFailed]),
            Order::Over {
                why: Over::Unreadable,
                ..
            }
        ));
    }

    #[test]
    fn cs2_closing_or_another_demo_ends_it() {
        for (acks, why) in [
            (Ack::OtherDemo, Over::OtherDemo),
            (Ack::DemoGone, Over::DemoGone),
            (Ack::DemoTimeout, Over::DemoTimeout),
        ] {
            let mut d = Desk::new(vec![path(1), path(2)]);
            // No Stop: it would pause the other demo.
            assert_eq!(d.says(&[acks]), Order::Over { why, stop: false });
            assert!(why.text().is_some());
        }
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&UP);
        d.cs2 = Cs2::Gone;
        assert_eq!(
            d.step(),
            Order::Over {
                why: Over::Cs2Closed,
                stop: false
            }
        );
        // After the last shot: another demo is still said, closing isn't.
        let finished = || {
            let mut d = Desk::new(vec![path(1)]);
            d.says(&DONE);
            d
        };
        let mut d = finished();
        assert_eq!(
            d.says(&[Ack::OtherDemo]),
            Order::Over {
                why: Over::OtherDemo,
                stop: false
            }
        );
        let mut d = finished();
        d.cs2 = Cs2::Gone;
        assert_eq!(
            d.step(),
            Order::Over {
                why: Over::Stopped,
                stop: false
            }
        );
    }

    #[test]
    fn only_a_script_that_lives_can_ignore_a_play() {
        let rules = Rules::default();
        let mut d = Desk::new(vec![path(1), path(2)]);
        // Silent: no resend, and the bar says so. It isn't the end.
        d.time += rules.silent + secs(1);
        assert_eq!(d.step(), Order::Nothing);
        assert_eq!(d.line(), "CS2 isn't answering");
        // The first Play may have waited minutes for CS2 to start.
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.cs2 = Cs2::Starting;
        d.time += secs(600);
        assert_eq!(d.step(), Order::Nothing);
        assert!(!d.list.shown(&d.items).silent);
        d.beat(0);
        assert_eq!(d.step(), Order::Nothing);
        // Alive, but no answer.
        d.beat(rules.no_answer.as_secs() + 1);
        assert!(matches!(d.step(), Order::Play { key: 1, .. }));
        d.beat(rules.no_answer.as_secs() + 1);
        assert_eq!(
            d.step(),
            Order::Over {
                why: Over::NoAnswer,
                stop: true
            }
        );
    }

    #[test]
    fn a_loading_demo_may_be_silent_for_longer() {
        let rules = Rules::default();
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&[Ack::Received, Ack::LoadingDemo]);
        d.time += rules.silent + secs(1);
        d.step();
        assert!(!d.list.shown(&d.items).silent);
        d.time += rules.silent_loading;
        d.step();
        assert!(d.list.shown(&d.items).silent);
        // Next while it loads: the script is blocked, so no answer comes for
        // a while, and none is missed.
        let mut d = Desk::new(vec![path(1), path(2)]);
        d.says(&[Ack::Received, Ack::LoadingDemo]);
        assert!(matches!(d.click(Click::Next), Order::Play { key: 2, .. }));
        d.time += secs(9);
        assert_eq!(d.step(), Order::Nothing);
        d.beat(1);
        assert_eq!(d.says(&UP), Order::Nothing);
        assert_eq!(d.keys(), [1, 2]);
    }

    #[test]
    fn the_pulse_counts_changes_and_not_the_clock() {
        let mut p = Pulse::default();
        let t0 = SystemTime::UNIX_EPOCH;
        let up = |since, heard| Cs2::Up {
            since: secs(since),
            heard: secs(heard),
        };
        assert_eq!(p.feel(secs(1), true, false, None), Cs2::Starting);
        assert_eq!(p.feel(secs(5), true, true, None), up(5, 5));
        assert_eq!(p.feel(secs(6), true, true, Some(t0)), up(5, 6));
        assert_eq!(p.feel(secs(9), true, true, Some(t0)), up(5, 6));
        // A clock put back still counts as a sign of life.
        let back = t0 - secs(100);
        assert_eq!(p.feel(secs(10), true, true, Some(back)), up(5, 10));
        assert_eq!(p.feel(secs(11), false, true, Some(back)), Cs2::Gone);
        assert_eq!(p.feel(secs(20), true, true, Some(back)), up(20, 20));
    }
}
