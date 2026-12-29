//! The add-on channel's socket side (research §28, threat model §28.5).
//! Plain std and ring, no Bevy types: Bevy only sees [`Job`]s through
//! [`Jobs`], so no socket call can block a frame.
//!
//! - **Listener.** `127.0.0.1`, a port the OS picks, non-blocking, polled
//!   with a stop flag. Every connection gets its own thread from the hello
//!   to the end of its session, at most [`Limits::max_pending`] of them
//!   before hello; more are closed at once.
//! - **Sockets are non-blocking** and every wait is against an absolute
//!   deadline. Windows leaves a socket in an indeterminate state after a
//!   `SO_RCVTIMEO`/`SO_SNDTIMEO` timeout (Winsock `setsockopt` docs), and a
//!   per-call timeout never fires on a client that drips one byte at a time.
//! - **Hello.** The first line must be a hello. The client proves it
//!   knows the token (`sightline_remote::proof`: an HMAC over its nonce,
//!   compared in constant time; the token itself is never sent) before
//!   anything else is answered, and the answer proves the same of Sightline.
//!   Before a good hello every reply is a fixed string and nothing the
//!   client sent is echoed back except its numeric id.
//! - **One client.** The slot is claimed only after a good hello; a second
//!   good hello gets `busy`. Slot, pending count and live count are released
//!   by drop guards, so a panic or any early return frees them.
//! - **Who.** After a good hello and before it is answered, the OS is
//!   asked which program owns the client's end of the socket
//!   ([`super::trust::verify`], twice at most, within [`Limits::verify`]).
//!   Only an installed add-on that is on is let in; anything else gets one
//!   refusal that says why, and nothing more. Every request asks the list
//!   again ([`Shared::still`]). The hello's `client` name is not used.
//! - **Jobs.** A request goes to Bevy as a [`Job`] on a bounded queue. Bevy
//!   must [`Job::take`] it before doing anything; a session that stops
//!   waiting marks it abandoned first, so a request answered with a refusal
//!   is never done later ("nothing changed" stays true).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use bevy::log::{info, warn};
use ring::rand::{SecureRandom, SystemRandom};
use sightline_addons::live::Live;
use sightline_remote::{
    Envelope, FEATURES, Guard, Outcome, PROTOCOL, Probe, Refusal, RefusalKind, Reply, Request,
    Response, Token,
    proof::{self, Side},
};

use super::live::Programs;
use super::text::hex;
use super::trust::{self, Evidence, Shut, Verified};

/// Every cap and timeout, in one place so tests can shrink them.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Longest request line, newline included.
    pub max_line: usize,
    /// From accept to a good hello.
    pub hello: Duration,
    /// An authenticated client that sends nothing for this long is closed.
    pub idle: Duration,
    /// To write one reply line.
    pub write: Duration,
    /// For Bevy to take a job before the session gives up on it.
    pub take: Duration,
    /// For Bevy to finish a job it took (a contact sheet renders many
    /// frames, and an unfocused window draws 4 a second).
    pub work: Duration,
    /// Connections before hello.
    pub max_pending: usize,
    /// Failed hellos a minute that are answered and logged; past it they
    /// are closed without a word. A good token is never refused.
    pub failed_hellos_per_minute: usize,
    pub requests_per_second: usize,
    pub pictures_per_minute: usize,
    /// Jobs waiting for Bevy.
    pub queue: usize,
    /// Longest sleep between polls of a socket or the listener.
    pub poll: Duration,
    /// On close, how long to read and drop what the client still sends,
    /// so the last reply (often a refusal) isn't lost to a reset: closing a
    /// socket with unread data sends RST, which can discard data the
    /// client hasn't read yet. At most [`LINGER_BYTES`] are read.
    pub linger: Duration,
    /// Finding out which program connected, a second try included. The
    /// add-on waits 10 s for its hello reply.
    pub verify: Duration,
    /// A request reads the list of add-ons from the disk again once it is
    /// this old: another Sightline may have changed it.
    pub relist: Duration,
}

/// The most a closing connection reads and drops (see [`Limits::linger`]).
const LINGER_BYTES: usize = 256 * 1024;

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_line: sightline_remote::MAX_REQUEST,
            hello: Duration::from_secs(5),
            idle: Duration::from_secs(10 * 60),
            write: Duration::from_secs(10),
            take: Duration::from_secs(10),
            work: Duration::from_secs(180),
            max_pending: 4,
            failed_hellos_per_minute: 5,
            requests_per_second: 20,
            pictures_per_minute: 30,
            queue: 2,
            poll: Duration::from_millis(100),
            linger: Duration::from_millis(250),
            verify: Duration::from_secs(8),
            relist: Duration::from_secs(1),
        }
    }
}

/// Fixed refusal texts. Before hello, nothing else is ever sent.
const NOT_HELLO: &str = "the first request must be a hello";
const BAD_TOKEN: &str = "wrong or missing proof of the token";
const TOO_LONG: &str = "request line is too long";
const NOT_UTF8: &str = "request line isn't UTF-8";
const SECOND_CLIENT: &str = "another add-on is connected";
const TOO_MANY: &str = "too many requests; slow down";
const TOO_MANY_PICTURES: &str = "too many pictures; wait a moment";
const NOT_TAKEN: &str = "Sightline didn't pick the request up in time; nothing changed";
const QUEUE_FULL: &str = "Sightline is still busy with earlier requests; nothing changed";
const DROPPED: &str = "Sightline dropped the request";
const TIMED_OUT: &str = "Sightline took too long to answer";
const CUT_OFF: &str =
    "disconnected while Sightline was working on the request; it may have been done";
/// The codes of the refusals that need their own next step.
const ANOTHER_CLIENT: &str = "another_client";
const MAY_HAVE_BEEN_DONE: &str = "may_have_been_done";
const AGAIN_HELLO: &str = "already said hello";

/// The connected client, for the status chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientInfo {
    /// The installed program the OS showed on the other end. Never from
    /// anything the client sent.
    pub who: Verified,
    pub since: Instant,
}

/// Installs whose program was turned away for something the user can put
/// right, and hasn't been let in since.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Turned {
    /// It was started before the update, or an older copy still runs. For
    /// [`TURNED_FOR`] after it last tried: the app may never come back.
    pub restart: Vec<String>,
    /// Its file isn't what was installed.
    pub changed: Vec<String>,
}

/// How long "Restart the app that uses it" stays without another try.
const TURNED_FOR: Duration = Duration::from_secs(10 * 60);

/// Who was turned away, and when last.
#[derive(Debug, Default)]
struct Away(Vec<(Shut, String, Instant)>);

impl Away {
    fn note(&mut self, shut: &Shut) {
        if let Shut::OldCopyRuns(i) | Shut::RestartNeeded(i) | Shut::Changed(i) = shut {
            let install = i.clone();
            self.let_in(&install);
            self.0.push((shut.clone(), install, Instant::now()));
        }
    }

    fn let_in(&mut self, install: &str) {
        self.0.retain(|(_, i, _)| i != install);
    }

    fn shown(&self) -> Turned {
        let mut t = Turned::default();
        for (shut, install, when) in &self.0 {
            if matches!(shut, Shut::Changed(_)) {
                t.changed.push(install.clone());
            } else if when.elapsed() < TURNED_FOR {
                t.restart.push(install.clone());
            }
        }
        t
    }
}

const PENDING: u8 = 0;
const TAKEN: u8 = 1;
const ABANDONED: u8 = 2;

/// A request waiting for Bevy. Take it before doing anything.
#[derive(Debug)]
pub struct Job {
    connection: Arc<AtomicBool>,
    who: Verified,
    state: Arc<AtomicU8>,
    guard: Option<Guard>,
    request: Request,
    reply: SyncSender<Outcome>,
}

impl Job {
    /// The job, if its session is still waiting; `None` if it gave up (the
    /// client was told nothing changed, so don't do it).
    pub fn take(self) -> Option<TakenJob> {
        // Disconnect invalidates the lease immediately. Don't let an edit
        // through while the socket thread is still waiting on recv_timeout.
        if !self.connection.load(Ordering::Acquire) {
            let _ = self
                .reply
                .try_send(Outcome::Err(Refusal::new(RefusalKind::Busy, NOT_TAKEN)));
            return None;
        }
        self.state
            .compare_exchange(PENDING, TAKEN, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(TakenJob {
            connection: self.connection,
            who: self.who,
            guard: self.guard,
            request: self.request,
            reply: self.reply,
        })
    }
}

/// A job Bevy is doing. Dropping it without [`TakenJob::finish`] answers
/// the client with an internal error.
#[derive(Debug)]
pub struct TakenJob {
    /// One identity per authenticated connection. Invalidation survives a
    /// reconnect, even with the same token, name and document guard.
    pub connection: Arc<AtomicBool>,
    /// The connection's program, fixed at hello. What it may do comes from
    /// [`trust::find`] with the list at the time of the request, so an add-on
    /// that went or a switch turned off counts at once.
    pub who: Verified,
    /// As the client sent it; Bevy checks it (the channel can't know the
    /// document's revision).
    pub guard: Option<Guard>,
    pub request: Request,
    reply: SyncSender<Outcome>,
}

impl TakenJob {
    /// A status request nobody sent, and where its answer comes out.
    #[cfg(test)]
    pub fn test() -> (Self, Receiver<Outcome>) {
        let (reply, answer) = mpsc::sync_channel(1);
        let job = Self {
            connection: Arc::new(AtomicBool::new(true)),
            who: Verified::test("test"),
            guard: None,
            request: Request::Status { detail: false },
            reply,
        };
        (job, answer)
    }

    pub fn finish(self, outcome: Outcome) {
        // Capacity 1 and one send, so this never blocks; the session may
        // have gone, which is fine.
        let _ = self.reply.try_send(outcome);
    }
}

/// Bevy's end of the queue.
pub struct Jobs(Receiver<Job>);

/// The client's end in a test: requests as an installed add-on sends them.
#[cfg(test)]
pub struct TestJobs(SyncSender<Job>, pub Verified, Arc<AtomicBool>);

#[cfg(test)]
impl TestJobs {
    /// Send a request; its answer comes out of the receiver.
    pub fn send(&self, request: Request, guard: Option<Guard>) -> Receiver<Outcome> {
        let (reply, answer) = mpsc::sync_channel(1);
        let job = Job {
            connection: self.2.clone(),
            who: self.1.clone(),
            state: Arc::new(AtomicU8::new(PENDING)),
            guard,
            request,
            reply,
        };
        assert!(self.0.try_send(job).is_ok());
        answer
    }

    /// The connection is gone.
    pub fn hang_up(&self) {
        self.2.store(false, Ordering::Release);
    }
}

impl Jobs {
    #[cfg(test)]
    pub fn test(who: Verified) -> (TestJobs, Self) {
        let (tx, rx) = mpsc::sync_channel(8);
        (TestJobs(tx, who, Arc::new(AtomicBool::new(true))), Self(rx))
    }

    pub fn try_next(&self) -> Option<Job> {
        self.0.try_recv().ok()
    }

    #[cfg(test)]
    fn next_within(&self, wait: Duration) -> Option<Job> {
        self.0.recv_timeout(wait).ok()
    }
}

/// What the channel and its connection threads share.
struct Shared {
    limits: Limits,
    app_version: String,
    token: Token,
    jobs: SyncSender<Job>,
    stop: AtomicBool,
    /// Bumped by [`Channel::disconnect`]; a session that sees it change
    /// ends.
    kicks: AtomicU64,
    /// Connections before hello.
    pending: AtomicUsize,
    /// Connection threads alive.
    live: AtomicUsize,
    slot: AtomicBool,
    client: Mutex<Option<ClientInfo>>,
    connection: Mutex<Arc<AtomicBool>>,
    failures: Mutex<Window>,
    failed_total: AtomicU64,
    /// Requests and pictures, over every connection: an add-on lets go of its
    /// connection when idle, so coming back must not start them over.
    requests: Mutex<Window>,
    pictures: Mutex<Window>,
    panics: AtomicU64,
    /// The accept loop ended on its own (a panic or a listener error).
    failed: AtomicBool,
    /// The add-ons that may connect.
    programs: Arc<dyn Programs>,
    /// When the list was last read from the disk.
    read: Mutex<Option<Instant>>,
    away: Mutex<Away>,
    evidence: Arc<dyn Evidence>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn connection(&self) -> Arc<AtomicBool> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn set_client(&self, info: Option<ClientInfo>) {
        let mut current = self
            .connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        current.store(false, Ordering::Release);
        if info.is_some() {
            *current = Arc::new(AtomicBool::new(!self.stopped()));
        }
        *self.client.lock().unwrap_or_else(PoisonError::into_inner) = info;
    }

    /// The list, read from the disk just now.
    fn fresh(&self) -> Result<Arc<Live>, Shut> {
        let live = self.programs.fresh().map_err(|e| {
            warn!("add-on channel: the list of add-ons couldn't be read: {e:#}");
            Shut::Failed(trust::Why::NoList)
        })?;
        *self.read.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        Ok(live)
    }

    /// May a program that was let in still be here?
    fn still(&self, who: &Verified) -> Result<(), Shut> {
        let read = *self.read.lock().unwrap_or_else(PoisonError::into_inner);
        let live = match read {
            Some(t) if t.elapsed() < self.limits.relist => self.programs.now(),
            _ => self.fresh()?,
        };
        trust::find(&live, who).map(|_| ())
    }
}

/// 256 random bits as 64 lowercase hex digits.
fn new_token(rng: &SystemRandom) -> io::Result<Token> {
    let mut bytes = [0u8; 32];
    rng.fill(&mut bytes)
        .map_err(|_| io::Error::other("no random numbers for the add-on token"))?;
    Ok(Token(hex(&bytes)))
}

/// Events in a sliding window.
#[derive(Debug)]
struct Window {
    times: VecDeque<Instant>,
    cap: usize,
    span: Duration,
}

impl Window {
    fn new(cap: usize, span: Duration) -> Self {
        Self {
            times: VecDeque::with_capacity(cap + 1),
            cap,
            span,
        }
    }

    fn prune(&mut self, now: Instant) {
        while self
            .times
            .front()
            .is_some_and(|&t| now.duration_since(t) >= self.span)
        {
            self.times.pop_front();
        }
    }

    /// Room for one more? If so it is counted.
    fn allow(&mut self, now: Instant) -> bool {
        self.prune(now);
        if self.times.len() >= self.cap {
            return false;
        }
        self.times.push_back(now);
        true
    }

    /// Counts one, whether or not it fits; `true` if it was within the cap.
    /// Kept to `cap + 1` entries, so a flood holds it over the cap without
    /// growing it.
    fn note(&mut self, now: Instant) -> bool {
        self.prune(now);
        self.times.push_back(now);
        while self.times.len() > self.cap + 1 {
            self.times.pop_front();
        }
        self.times.len() <= self.cap
    }
}

/// The running listener. Dropping it stops it.
pub struct Channel {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    port: u16,
    token: Token,
}

impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channel")
            .field("port", &self.port)
            .field("token", &self.token)
            .finish_non_exhaustive()
    }
}

impl Channel {
    /// Listens on `127.0.0.1` on a port the OS picks, with a new token.
    pub fn start(
        limits: Limits,
        app_version: &str,
        programs: Arc<dyn Programs>,
    ) -> io::Result<(Self, Jobs)> {
        Self::start_with(limits, app_version, programs, trust::system())
    }

    /// [`Channel::start`] with the given OS evidence (fakes in tests).
    pub fn start_with(
        limits: Limits,
        app_version: &str,
        programs: Arc<dyn Programs>,
        evidence: Arc<dyn Evidence>,
    ) -> io::Result<(Self, Jobs)> {
        let rng = SystemRandom::new();
        let token = new_token(&rng)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (jobs_tx, jobs_rx) = mpsc::sync_channel(limits.queue.max(1));
        let shared = Arc::new(Shared {
            limits,
            app_version: app_version.to_string(),
            token: token.clone(),
            jobs: jobs_tx,
            stop: AtomicBool::new(false),
            kicks: AtomicU64::new(0),
            pending: AtomicUsize::new(0),
            live: AtomicUsize::new(0),
            slot: AtomicBool::new(false),
            client: Mutex::new(None),
            connection: Mutex::default(),
            failures: Mutex::new(Window::new(
                limits.failed_hellos_per_minute,
                Duration::from_secs(60),
            )),
            failed_total: AtomicU64::new(0),
            requests: Mutex::new(Window::new(
                limits.requests_per_second,
                Duration::from_secs(1),
            )),
            pictures: Mutex::new(Window::new(
                limits.pictures_per_minute,
                Duration::from_secs(60),
            )),
            panics: AtomicU64::new(0),
            failed: AtomicBool::new(false),
            programs,
            read: Mutex::default(),
            away: Mutex::default(),
            evidence,
        });
        let accept = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("sightline-remote-accept".into())
                .spawn(move || {
                    let run = catch_unwind(AssertUnwindSafe(|| accept_loop(&listener, &shared)));
                    if run.is_err() {
                        shared.panics.fetch_add(1, Ordering::Relaxed);
                        shared.failed.store(true, Ordering::Release);
                        warn!("add-on channel: the listener thread panicked; it has stopped");
                    }
                })?
        };
        info!("add-on channel listening on 127.0.0.1:{port}");
        Ok((
            Self {
                shared,
                accept: Some(accept),
                port,
                token,
            },
            Jobs(jobs_rx),
        ))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// For the discovery file only. Never log or show it.
    pub fn token(&self) -> &Token {
        &self.token
    }

    /// Installs whose program was turned away and hasn't been let in since.
    pub fn turned(&self) -> Turned {
        let away = self.shared.away.lock();
        away.unwrap_or_else(PoisonError::into_inner).shown()
    }

    pub fn client(&self) -> Option<ClientInfo> {
        self.shared
            .client
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Ends the connected client's session, if any. A client that connects
    /// afterwards is let in.
    pub fn disconnect(&self) {
        self.shared.kicks.fetch_add(1, Ordering::AcqRel);
        self.shared.connection().store(false, Ordering::Release);
    }

    /// Hellos refused since start (wrong token, not a hello, …).
    pub fn failed_hellos(&self) -> u64 {
        self.shared.failed_total.load(Ordering::Relaxed)
    }

    /// The listener stopped on its own; the chip says so.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
            || self.accept.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Connection threads still running.
    pub fn live(&self) -> usize {
        self.shared.live.load(Ordering::Acquire)
    }

    pub fn panics(&self) -> u64 {
        self.shared.panics.load(Ordering::Relaxed)
    }

    /// Stops accepting and tells every connection thread to end (each
    /// notices within [`Limits::poll`]); waits for the accept thread.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.connection().store(false, Ordering::Release);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Doubling sleep between polls, from 1 ms up to `cap`.
struct Backoff {
    next: Duration,
    cap: Duration,
}

impl Backoff {
    fn new(cap: Duration) -> Self {
        Self {
            next: Duration::from_millis(1),
            cap,
        }
    }

    fn reset(&mut self) {
        self.next = Duration::from_millis(1);
    }

    /// Sleeps, never past `deadline`.
    fn wait(&mut self, deadline: Option<Instant>) {
        let mut d = self.next.min(self.cap);
        if let Some(deadline) = deadline {
            d = d.min(deadline.saturating_duration_since(Instant::now()));
        }
        thread::sleep(d);
        self.next = (self.next * 2).min(self.cap);
    }
}

fn accept_loop(listener: &TcpListener, shared: &Arc<Shared>) {
    let mut backoff = Backoff::new(shared.limits.poll);
    let mut errors = 0u32;
    while !shared.stopped() {
        match listener.accept() {
            Ok((stream, peer)) => {
                backoff.reset();
                errors = 0;
                if peer.ip().is_loopback() {
                    admit(stream, shared);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => backoff.wait(None),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                // ECONNRESET and friends on a single accept are normal; a
                // listener that keeps failing is broken.
                errors += 1;
                if errors > 50 {
                    warn!("add-on channel: the listener keeps failing ({e}); it has stopped");
                    shared.failed.store(true, Ordering::Release);
                    return;
                }
                thread::sleep(shared.limits.poll);
            }
        }
    }
}

/// Counts a thread in `Shared::live` while it exists.
struct LiveGuard(Arc<Shared>);

impl Drop for LiveGuard {
    fn drop(&mut self) {
        self.0.live.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Holds one of the [`Limits::max_pending`] places until dropped.
struct PendingGuard(Option<Arc<Shared>>);

impl PendingGuard {
    fn release(&mut self) {
        if let Some(shared) = self.0.take() {
            shared.pending.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        self.release();
    }
}

/// Holds the client slot until dropped.
struct SlotGuard(Arc<Shared>);

impl Drop for SlotGuard {
    fn drop(&mut self) {
        self.0.set_client(None);
        self.0.slot.store(false, Ordering::Release);
    }
}

fn admit(stream: TcpStream, shared: &Arc<Shared>) {
    let accepted = SystemTime::now();
    let max = shared.limits.max_pending;
    let claimed = shared
        .pending
        .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < max).then_some(n + 1)
        })
        .is_ok();
    if !claimed {
        // Too many connections before hello: closed at once, unanswered.
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    let pending = PendingGuard(Some(shared.clone()));
    // Accepted sockets may inherit the listener's non-blocking mode or not;
    // set it either way. Without it a read could block past every deadline.
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let _ = stream.set_nodelay(true);
    shared.live.fetch_add(1, Ordering::AcqRel);
    let live = LiveGuard(shared.clone());
    let thread_shared = shared.clone();
    let spawned = thread::Builder::new()
        .name("sightline-remote-conn".into())
        .spawn(move || {
            let _live = live;
            let shared = thread_shared;
            let run = catch_unwind(AssertUnwindSafe(|| {
                serve(stream, &shared, pending, accepted)
            }));
            if run.is_err() {
                shared.panics.fetch_add(1, Ordering::Relaxed);
                warn!("add-on channel: a connection's thread panicked; it was closed");
            }
        });
    // If the thread didn't start, the closure (and its guards) was dropped.
    if spawned.is_err() {
        warn!("add-on channel: couldn't start a connection thread");
    }
}

/// How a read ended without a line.
#[derive(Debug, PartialEq, Eq)]
enum ReadEnd {
    Eof,
    TooLong,
    Deadline,
    Cancelled,
    Failed,
}

/// A connection: its socket and the bytes read past the last line.
struct Conn<'a> {
    stream: TcpStream,
    buf: Vec<u8>,
    /// Bytes of `buf` already searched for a newline.
    scanned: usize,
    shared: &'a Shared,
    /// The kick count when the session started; `None` before hello.
    kicks: Option<u64>,
}

impl Conn<'_> {
    fn cancelled(&self) -> bool {
        self.shared.stopped()
            || self
                .kicks
                .is_some_and(|k| self.shared.kicks.load(Ordering::Acquire) != k)
    }

    /// The next line, without its `\n` (and a `\r` before it). The buffer
    /// never holds more than `max_line` bytes.
    fn read_line(&mut self, deadline: Instant) -> Result<Vec<u8>, ReadEnd> {
        let max = self.shared.limits.max_line.max(1);
        let mut backoff = Backoff::new(self.shared.limits.poll);
        let mut chunk = [0u8; 8192];
        loop {
            if let Some(at) = self.buf[self.scanned..].iter().position(|&b| b == b'\n') {
                let end = self.scanned + at;
                if end + 1 > max {
                    return Err(ReadEnd::TooLong);
                }
                let mut line: Vec<u8> = self.buf.drain(..=end).collect();
                self.scanned = 0;
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(line);
            }
            self.scanned = self.buf.len();
            if self.buf.len() >= max {
                return Err(ReadEnd::TooLong);
            }
            if self.cancelled() {
                return Err(ReadEnd::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(ReadEnd::Deadline);
            }
            let room = (max - self.buf.len()).min(chunk.len());
            match self.stream.read(&mut chunk[..room]) {
                Ok(0) => return Err(ReadEnd::Eof),
                Ok(n) => {
                    self.buf.extend_from_slice(&chunk[..n]);
                    backoff.reset();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    backoff.wait(Some(deadline));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Err(ReadEnd::Failed),
            }
        }
    }

    /// Writes one reply line within [`Limits::write`]. `false` if the
    /// connection should close (a slow reader, an error, a stop).
    fn write_reply(&mut self, reply: &Reply) -> bool {
        let Ok(mut line) = serde_json::to_vec(reply) else {
            return false;
        };
        line.push(b'\n');
        let deadline = Instant::now() + self.shared.limits.write;
        let mut backoff = Backoff::new(self.shared.limits.poll);
        let mut sent = 0;
        while sent < line.len() {
            if self.shared.stopped() {
                return false;
            }
            match self.stream.write(&line[sent..]) {
                Ok(0) => return false,
                Ok(n) => {
                    sent += n;
                    backoff.reset();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    // A reader that has stalled doesn't hold up a
                    // disconnect for the whole write deadline.
                    if Instant::now() >= deadline || self.cancelled() {
                        return false;
                    }
                    backoff.wait(Some(deadline));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
        true
    }

    fn refuse(&mut self, id: Option<u64>, kind: RefusalKind, message: &str) -> bool {
        self.write_reply(&Reply::err(id, kind, message))
    }
}

impl Drop for Conn<'_> {
    fn drop(&mut self) {
        // Send FIN after the last reply, then drain what the client still
        // sends for a moment, so the reply isn't reset away (`linger`).
        // Before hello this runs inside the pending place, so it can't be
        // used to hold one longer than `linger`.
        let _ = self.stream.shutdown(Shutdown::Write);
        let end = Instant::now() + self.shared.limits.linger;
        let mut sink = [0u8; 8192];
        let mut drained = 0;
        while !self.shared.stopped() && drained < LINGER_BYTES && Instant::now() < end {
            match self.stream.read(&mut sink) {
                Ok(0) => break,
                Ok(n) => drained += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// One connection, from accept to close.
fn serve(stream: TcpStream, shared: &Arc<Shared>, mut pending: PendingGuard, accepted: SystemTime) {
    let mut conn = Conn {
        stream,
        buf: Vec::new(),
        scanned: 0,
        shared,
        kicks: None,
    };
    let Some((slot, who)) = handshake(&mut conn, shared, accepted) else {
        return;
    };
    pending.release();
    session(&mut conn, shared, &who);
    drop(slot);
}

/// Counts a failed hello; `true` if it should still be answered.
fn failed_hello(shared: &Shared) -> bool {
    let n = shared.failed_total.fetch_add(1, Ordering::Relaxed) + 1;
    let within = shared
        .failures
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .note(Instant::now());
    if within {
        // Says what kind of failure only, never what was sent.
        info!("add-on channel: refused a connection without a good hello ({n} so far)");
    }
    within
}

/// Reads and checks the hello. On success the client holds the slot.
fn handshake(
    conn: &mut Conn<'_>,
    shared: &Arc<Shared>,
    accepted: SystemTime,
) -> Option<(SlotGuard, Verified)> {
    let deadline = Instant::now() + shared.limits.hello;
    let line = loop {
        match conn.read_line(deadline) {
            // Blank lines before hello are skipped, within the deadline.
            Ok(line) if line.iter().all(u8::is_ascii_whitespace) => {}
            Ok(line) => break line,
            Err(ReadEnd::TooLong) => {
                if failed_hello(shared) {
                    conn.refuse(None, RefusalKind::Unauthorized, TOO_LONG);
                }
                return None;
            }
            // Gone, silent past the deadline, or stopping: just close.
            Err(_) => return None,
        }
    };
    let probe = std::str::from_utf8(&line)
        .ok()
        .and_then(|text| serde_json::from_str::<Probe>(text).ok());
    let Some(probe) = probe else {
        if failed_hello(shared) {
            let message = if std::str::from_utf8(&line).is_err() {
                NOT_UTF8
            } else {
                NOT_HELLO
            };
            conn.refuse(None, RefusalKind::Unauthorized, message);
        }
        return None;
    };
    let id = probe.id;
    let req = probe.req.unwrap_or_default();
    if req.cmd.as_deref() != Some("hello") {
        if failed_hello(shared) {
            conn.refuse(id, RefusalKind::Unauthorized, NOT_HELLO);
        }
        return None;
    }
    // The token's proof first, so a caller without it learns nothing, not
    // even the protocol version.
    let nonce = req.nonce.unwrap_or_default();
    let proof = req.proof.unwrap_or_default();
    if !proof::verify(&shared.token, Side::Client, &nonce, &proof) {
        if failed_hello(shared) {
            conn.refuse(id, RefusalKind::Unauthorized, BAD_TOKEN);
        }
        return None;
    }
    if req.protocol != Some(u64::from(PROTOCOL)) {
        let message =
            format!("Sightline speaks protocol {PROTOCOL}; update the add-on or Sightline");
        conn.refuse(id, RefusalKind::Protocol, &message);
        return None;
    }
    // Authenticated: from here a parse error may say what was wrong.
    let envelope = match serde_json::from_slice::<Envelope>(&line) {
        Ok(e) => e,
        Err(e) => {
            conn.refuse(id, RefusalKind::BadRequest, &parse_error(&e));
            return None;
        }
    };
    // The hello's `client` name is never trusted or shown.
    let Request::Hello {
        client: _client, ..
    } = envelope.req
    else {
        conn.refuse(id, RefusalKind::Unauthorized, NOT_HELLO);
        return None;
    };
    #[cfg(test)]
    if _client.as_deref() == Some(tests::PANIC_CLIENT) {
        panic!("test panic in the handshake");
    }
    if shared
        .slot
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        conn.write_reply(&Reply {
            id: Some(envelope.id),
            result: Outcome::Err(Refusal::coded(
                RefusalKind::Busy,
                ANOTHER_CLIENT,
                SECOND_CLIENT,
            )),
        });
        return None;
    }
    let slot = SlotGuard(shared.clone());
    let who = who(conn, shared, accepted);
    if shared.stopped() {
        return None;
    }
    {
        let away = shared.away.lock();
        let mut away = away.unwrap_or_else(PoisonError::into_inner);
        match &who {
            Ok(v) => away.let_in(&v.install),
            Err(shut) => away.note(shut),
        }
    }
    let who = match who {
        Ok(v) => v,
        // Without Sightline's proof: it is told nothing else.
        Err(shut) => {
            info!("add-on channel: a program wasn't let in ({})", shut.why());
            conn.write_reply(&Reply {
                id: Some(envelope.id),
                result: Outcome::Err(shut.refusal()),
            });
            return None;
        }
    };
    conn.kicks = Some(shared.kicks.load(Ordering::Acquire));
    shared.set_client(Some(ClientInfo {
        who: who.clone(),
        since: Instant::now(),
    }));
    let hello = Reply::ok(
        Some(envelope.id),
        Response::Hello {
            app_version: shared.app_version.clone(),
            protocol: PROTOCOL,
            proof: proof::sign(&shared.token, Side::Server, &nonce),
            features: FEATURES.map(str::to_owned).to_vec(),
        },
    );
    if !conn.write_reply(&hello) {
        return None;
    }
    info!("add-on channel: an add-on connected");
    Some((slot, who))
}

/// Which installed program is on the other end. A check that fails (the PC may
/// be busy) is made once more; an answer is final.
fn who(conn: &Conn<'_>, shared: &Shared, accepted: SystemTime) -> Result<Verified, Shut> {
    let began = Instant::now();
    let all = shared.limits.verify;
    let once = |deadline| {
        let live = shared.fresh()?;
        let (Ok(client), Ok(server)) = (conn.stream.peer_addr(), conn.stream.local_addr()) else {
            return Err(Shut::Failed(trust::Why::NoOwner));
        };
        trust::verify(&*shared.evidence, &live, client, server, accepted, deadline)
    };
    let mut last = Shut::Failed(trust::Why::Deadline);
    for deadline in [began + all / 2, began + all] {
        if shared.stopped() || Instant::now() >= deadline {
            break;
        }
        // A panic in the evidence turns the client away, and frees its place.
        last = match catch_unwind(AssertUnwindSafe(|| once(deadline))) {
            Ok(Err(e @ Shut::Failed(_))) => e,
            Ok(r) => return r,
            Err(_) => {
                shared.panics.fetch_add(1, Ordering::Relaxed);
                warn!("add-on channel: checking an add-on's program panicked");
                Shut::Failed(trust::Why::Unreadable)
            }
        };
    }
    Err(last)
}

/// A serde error for the client: its message (which can quote the client's
/// own input back), cut short.
fn parse_error(e: &serde_json::Error) -> String {
    let mut text: String = e.to_string().chars().take(200).collect();
    text.insert_str(0, "couldn't read the request: ");
    text
}

/// An authenticated client's requests, one at a time.
fn session(conn: &mut Conn<'_>, shared: &Arc<Shared>, who: &Verified) {
    let idle = shared.limits.idle;
    let allow = |window: &Mutex<Window>, now| {
        let mut window = window.lock().unwrap_or_else(PoisonError::into_inner);
        window.allow(now)
    };
    let mut last = Instant::now();
    loop {
        let line = match conn.read_line(last + idle) {
            Ok(line) => line,
            Err(ReadEnd::TooLong) => {
                // The rest of the line is still coming; there is no telling
                // where the next one starts, so close.
                conn.refuse(None, RefusalKind::BadRequest, TOO_LONG);
                break;
            }
            Err(_) => break,
        };
        last = Instant::now();
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            if !conn.refuse(None, RefusalKind::BadRequest, NOT_UTF8) {
                break;
            }
            continue;
        };
        let id = serde_json::from_str::<Probe>(text).ok().and_then(|p| p.id);
        if !allow(&shared.requests, last) {
            if !conn.refuse(id, RefusalKind::RateLimited, TOO_MANY) {
                break;
            }
            continue;
        }
        let envelope = match serde_json::from_str::<Envelope>(text) {
            Ok(e) => e,
            Err(e) => {
                if !conn.refuse(id, RefusalKind::BadRequest, &parse_error(&e)) {
                    break;
                }
                continue;
            }
        };
        let id = Some(envelope.id);
        if matches!(envelope.req, Request::Hello { .. }) {
            if !conn.refuse(id, RefusalKind::BadRequest, AGAIN_HELLO) {
                break;
            }
            continue;
        }
        if envelope.req.is_picture() && !allow(&shared.pictures, last) {
            if !conn.refuse(id, RefusalKind::RateLimited, TOO_MANY_PICTURES) {
                break;
            }
            continue;
        }
        // Another Sightline, an update or a switch may have ended its welcome.
        if let Err(shut) = shared.still(who) {
            info!("add-on channel: an add-on was let go ({})", shut.why());
            conn.write_reply(&Reply {
                id,
                result: Outcome::Err(shut.refusal()),
            });
            break;
        }
        let (reply, close) = run_job(conn, shared, who, envelope.guard, envelope.req);
        if !conn.write_reply(&Reply { id, result: reply }) || close {
            break;
        }
        // Time spent waiting for Bevy isn't idleness.
        last = Instant::now();
    }
}

/// Hands a request to Bevy and waits for its answer. The `bool` says the
/// connection must close afterwards (the job's fate is unknown).
fn run_job(
    conn: &Conn<'_>,
    shared: &Shared,
    who: &Verified,
    guard: Option<Guard>,
    request: Request,
) -> (Outcome, bool) {
    let refusal = |kind, message: &str| Outcome::Err(Refusal::new(kind, message));
    let unknown = |message: &str| {
        Outcome::Err(Refusal::coded(
            RefusalKind::Internal,
            MAY_HAVE_BEEN_DONE,
            message,
        ))
    };
    let state = Arc::new(AtomicU8::new(PENDING));
    let (tx, rx) = mpsc::sync_channel(1);
    let job = Job {
        connection: shared.connection(),
        who: who.clone(),
        state: state.clone(),
        guard,
        request,
        reply: tx,
    };
    match shared.jobs.try_send(job) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => return (refusal(RefusalKind::Busy, QUEUE_FULL), false),
        Err(TrySendError::Disconnected(_)) => {
            return (refusal(RefusalKind::Internal, DROPPED), true);
        }
    }
    let abandon = || {
        state
            .compare_exchange(PENDING, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    };
    let started = Instant::now();
    let poll = shared.limits.poll.max(Duration::from_millis(1));
    loop {
        match rx.recv_timeout(poll) {
            Ok(outcome) => return (outcome, false),
            Err(RecvTimeoutError::Disconnected) => {
                return (unknown(DROPPED), false);
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if conn.cancelled() {
            // Only a job never taken is known not to have been done.
            let reply = if abandon() {
                refusal(RefusalKind::Busy, NOT_TAKEN)
            } else {
                unknown(CUT_OFF)
            };
            return (reply, true);
        }
        let waited = started.elapsed();
        if waited >= shared.limits.take && abandon() {
            return (refusal(RefusalKind::Busy, NOT_TAKEN), false);
        }
        if waited >= shared.limits.take + shared.limits.work {
            return (unknown(TIMED_OUT), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::live::{TestList, test_program};
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::SocketAddr;
    use std::sync::atomic::AtomicBool;

    pub(super) const PANIC_CLIENT: &str = "__test_panic__";

    fn fast() -> Limits {
        Limits {
            max_line: 1024,
            hello: Duration::from_millis(400),
            idle: Duration::from_millis(600),
            write: Duration::from_millis(400),
            take: Duration::from_millis(300),
            work: Duration::from_millis(1500),
            // Each closing connection keeps its place while it lingers, so
            // tests that connect many times in a row on a busy machine need
            // room; the cap itself is tested with 3.
            max_pending: 16,
            failed_hellos_per_minute: 3,
            requests_per_second: 20,
            pictures_per_minute: 5,
            queue: 2,
            poll: Duration::from_millis(5),
            linger: Duration::from_millis(250),
            verify: Duration::from_millis(300),
            relist: Duration::from_millis(50),
        }
    }

    /// A channel and a fake app that answers every job.
    struct Rig {
        channel: Channel,
        app_stop: Arc<AtomicBool>,
        app: Option<JoinHandle<()>>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.app_stop.store(true, Ordering::Release);
            if let Some(app) = self.app.take() {
                let _ = app.join();
            }
        }
    }

    /// What the fake app does with a job.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum App {
        /// Answers: a 4 MB image for captures, else a small hello.
        Answer,
        /// Never takes anything.
        Asleep,
        /// Takes jobs and drops them unanswered.
        Drops,
    }

    fn rig(limits: Limits, app: App) -> Rig {
        rig_with(limits, app, TestList::new(vec![test_program(INSTALL)]))
    }

    fn rig_with(limits: Limits, app: App, list: Arc<TestList>) -> Rig {
        let (channel, jobs) = Channel::start_with(limits, "9.9.9", list, Arc::new(os())).unwrap();
        let app_stop = Arc::new(AtomicBool::new(false));
        let stop = app_stop.clone();
        let app = thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                if app == App::Asleep {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let Some(job) = jobs.next_within(Duration::from_millis(5)) else {
                    continue;
                };
                let Some(job) = job.take() else { continue };
                if app == App::Drops {
                    drop(job);
                    continue;
                }
                let response = if job.request.is_picture() {
                    Response::Image(sightline_remote::Image {
                        png_base64: "A".repeat(4 << 20),
                        width: 1,
                        height: 1,
                        guard: job.guard.clone().unwrap_or(Guard {
                            session: String::new(),
                            revision: 0,
                        }),
                        camera: sightline_remote::CameraSpec::Current,
                        draft: false,
                        ticks: vec![0.0],
                        caption: String::new(),
                        fall: None,
                    })
                } else {
                    Response::Hello {
                        app_version: job.request.name().into(),
                        protocol: 0,
                        proof: String::new(),
                        features: Vec::new(),
                    }
                };
                job.finish(Outcome::Ok(response));
            }
            // Keep the receiver alive until the rig goes.
            drop(jobs);
        });
        Rig {
            channel,
            app_stop,
            app: Some(app),
        }
    }

    fn addr(channel: &Channel) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, channel.port()))
    }

    struct Client {
        reader: BufReader<TcpStream>,
        stream: TcpStream,
    }

    impl Client {
        fn connect(channel: &Channel) -> Self {
            let stream = TcpStream::connect(addr(channel)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            Self {
                reader: BufReader::new(stream.try_clone().unwrap()),
                stream,
            }
        }

        fn send(&mut self, bytes: &[u8]) {
            // A closed connection is fine here; recv says what happened.
            let _ = self.stream.write_all(bytes);
        }

        fn line(&mut self, line: &str) {
            self.send(format!("{line}\n").as_bytes());
        }

        /// The next reply, or `None` once the server closed.
        fn recv(&mut self) -> Option<Reply> {
            let mut text = String::new();
            match self.reader.read_line(&mut text) {
                Ok(0) => None,
                Ok(_) => Some(serde_json::from_str(&text).expect("a reply line")),
                Err(e) if is_reset(&e) => None,
                Err(e) => panic!("no reply and no close: {e}"),
            }
        }

        /// The raw next line, for checking what's in it.
        fn recv_raw(&mut self) -> Option<String> {
            let mut text = String::new();
            match self.reader.read_line(&mut text) {
                Ok(0) => None,
                Ok(_) => Some(text),
                Err(e) if is_reset(&e) => None,
                Err(e) => panic!("no reply and no close: {e}"),
            }
        }

        fn closed(&mut self) -> bool {
            self.recv_raw().is_none()
        }

        fn hello(&mut self, channel: &Channel) -> Reply {
            self.line(&hello_line(&channel.token().0, 2, "test"));
            self.recv().expect("a hello reply")
        }

        fn status(&mut self, id: u64) -> Option<Reply> {
            self.line(&format!(r#"{{"id":{id},"req":{{"cmd":"status"}}}}"#));
            self.recv()
        }
    }

    /// A hello as an add-on that has `token` writes it.
    fn hello_line(token: &str, protocol: u32, client: &str) -> String {
        let nonce = proof::nonce().unwrap();
        let proof = proof::sign(&Token(token.into()), Side::Client, &nonce);
        serde_json::json!({"id": 1, "req": {
            "cmd": "hello", "nonce": nonce, "proof": proof,
            "protocol": protocol, "client": client,
        }})
        .to_string()
    }

    fn is_reset(e: &io::Error) -> bool {
        matches!(
            e.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
        )
    }

    fn kind(reply: &Reply) -> Option<RefusalKind> {
        match &reply.result {
            Outcome::Err(r) => Some(r.kind),
            Outcome::Ok(_) => None,
        }
    }

    fn is_ok(reply: &Reply) -> bool {
        matches!(reply.result, Outcome::Ok(_))
    }

    /// Waits for a condition, panicking after 5 s.
    fn eventually(what: &str, mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !f() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn good_client(rig: &Rig) -> Client {
        let mut c = Client::connect(&rig.channel);
        assert!(is_ok(&c.hello(&rig.channel)));
        c
    }

    #[test]
    fn hello_then_requests() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        let hello = c.hello(&rig.channel);
        assert_eq!(hello.id, Some(1));
        let Outcome::Ok(Response::Hello {
            app_version,
            protocol,
            features,
            ..
        }) = hello.result
        else {
            panic!("{hello:?}");
        };
        assert_eq!((app_version.as_str(), protocol), ("9.9.9", PROTOCOL));
        assert_eq!(features, FEATURES);
        let r = c.status(7).unwrap();
        assert_eq!(r.id, Some(7));
        assert!(
            matches!(r.result, Outcome::Ok(Response::Hello { ref app_version, .. }) if app_version == "status")
        );
        let info = rig.channel.client().unwrap();
        assert_eq!(info.who.install, INSTALL);
        // Pipelined requests are answered in order.
        c.send(b"{\"id\":8,\"req\":{\"cmd\":\"undo\"}}\n{\"id\":9,\"req\":{\"cmd\":\"redo\"}}\n");
        assert_eq!(c.recv().unwrap().id, Some(8));
        assert_eq!(c.recv().unwrap().id, Some(9));
    }

    #[test]
    fn the_guard_reaches_bevy_as_sent() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        c.hello(&rig.channel);
        let session = "0123456789abcdef0123456789abcdef";
        c.line(&format!(
            r#"{{"id":2,"guard":{{"session":"{session}","revision":41}},"req":{{"cmd":"picture"}}}}"#
        ));
        let r = c.recv().unwrap();
        let Outcome::Ok(Response::Image(image)) = r.result else {
            panic!("{r:?}");
        };
        assert_eq!(
            image.guard,
            Guard {
                session: session.into(),
                revision: 41
            }
        );
        // A malformed guard is the channel's to refuse; Bevy never sees it.
        c.line(r#"{"id":3,"guard":{"session":"x","revision":"1"},"req":{"cmd":"undo"}}"#);
        let r = c.recv().unwrap();
        assert_eq!((r.id, kind(&r)), (Some(3), Some(RefusalKind::BadRequest)));
    }

    /// Sightline shows it knows the token too, for this hello's nonce.
    #[test]
    fn the_answer_proves_it_is_sightline() {
        let rig = rig(fast(), App::Answer);
        let token = rig.channel.token().clone();
        let line = hello_line(&token.0, 2, "test");
        let sent: serde_json::Value = serde_json::from_str(&line).unwrap();
        let nonce = sent["req"]["nonce"].as_str().unwrap();
        let mut c = Client::connect(&rig.channel);
        c.line(&line);
        let raw = c.recv_raw().unwrap();
        assert!(!raw.contains(&token.0) && !line.contains(&token.0));
        let Outcome::Ok(Response::Hello { proof, .. }) =
            serde_json::from_str::<Reply>(&raw).unwrap().result
        else {
            panic!("{raw}");
        };
        assert!(proof::verify(&token, Side::Server, nonce, &proof));
    }

    #[test]
    fn crlf_and_blank_lines_are_fine() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        let hello = hello_line(&rig.channel.token().0, 2, "test");
        c.send(format!("\r\n\n  \r\n{hello}\r\n").as_bytes());
        assert!(is_ok(&c.recv().unwrap()));
        c.send(b"\n\r\n{\"id\":2,\"req\":{\"cmd\":\"status\"}}\r\n");
        assert_eq!(c.recv().unwrap().id, Some(2));
    }

    #[test]
    fn bad_tokens_are_refused_and_closed() {
        let rig = rig(
            Limits {
                failed_hellos_per_minute: 100,
                ..fast()
            },
            App::Answer,
        );
        let real = rig.channel.token().0.clone();
        let wrong = format!("{}0", &real[..63])
            .replace(&real[63..], if real.ends_with('0') { "1" } else { "0" });
        let cases = [
            hello_line(&wrong, 2, "x"),
            hello_line(&real[..32], 2, "x"),
            hello_line(&format!("{real}x"), 2, "x"),
            hello_line(&real.to_uppercase(), 2, "x"),
            hello_line("", 2, "x"),
            // The token itself proves nothing: it is never sent.
            format!(r#"{{"id":1,"req":{{"cmd":"hello","token":"{real}","protocol":2}}}}"#),
            format!(
                r#"{{"id":1,"req":{{"cmd":"hello","nonce":"{real}","proof":"{real}","protocol":2}}}}"#
            ),
            // Sightline's own proof isn't a client's.
            {
                let nonce = proof::nonce().unwrap();
                let p = proof::sign(&Token(real.clone()), Side::Server, &nonce);
                format!(
                    r#"{{"id":1,"req":{{"cmd":"hello","nonce":"{nonce}","proof":"{p}","protocol":2}}}}"#
                )
            },
            r#"{"id":1,"req":{"cmd":"hello","protocol":2}}"#.to_string(),
            r#"{"id":1,"req":{"cmd":"hello","nonce":1,"proof":2,"protocol":2}}"#.to_string(),
            r#"{"id":1,"req":{"cmd":"hello","nonce":null,"proof":null,"protocol":2}}"#.to_string(),
            // A newer protocol without the token learns nothing about ours.
            hello_line(&wrong, 3, "x"),
        ];
        for line in cases {
            let mut c = Client::connect(&rig.channel);
            c.line(&line);
            let raw = c.recv_raw().expect("a refusal");
            assert!(!raw.contains(&real), "the token was echoed");
            let reply: Reply = serde_json::from_str(&raw).unwrap();
            assert_eq!(kind(&reply), Some(RefusalKind::Unauthorized), "{line}");
            assert!(c.closed(), "{line}");
        }
        assert!(rig.channel.client().is_none());
        // The real one still works.
        good_client(&rig);
    }

    #[test]
    fn wrong_first_requests_are_refused() {
        let rig = rig(
            Limits {
                failed_hellos_per_minute: 100,
                ..fast()
            },
            App::Answer,
        );
        for line in [
            r#"{"id":4,"req":{"cmd":"status"}}"#,
            r#"{"id":4,"req":{"cmd":"key_delete","path":0,"keys":[0]}}"#,
            r#"{"id":4}"#,
            r#"[1,2,3]"#,
            r#""hello""#,
            "GET / HTTP/1.1",
            "OPTIONS /x HTTP/1.1",
            "not json at all",
        ] {
            let mut c = Client::connect(&rig.channel);
            c.line(line);
            let reply = c.recv().expect("a refusal");
            assert_eq!(kind(&reply), Some(RefusalKind::Unauthorized), "{line}");
            if let Outcome::Err(r) = &reply.result {
                assert_eq!(r.message, NOT_HELLO, "{line}");
            }
            assert!(c.closed(), "{line}");
        }
    }

    #[test]
    fn an_http_request_gets_no_job_and_a_good_client_follows() {
        let rig = rig(fast(), App::Asleep);
        let mut c = Client::connect(&rig.channel);
        c.send(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: http://evil.example\r\n\r\n");
        assert!(c.recv().is_some());
        assert!(c.closed());
        let mut c = Client::connect(&rig.channel);
        assert!(is_ok(&c.hello(&rig.channel)));
    }

    #[test]
    fn a_newer_protocol_with_the_token_is_told_so() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        let line = hello_line(&rig.channel.token().0, 3, "x");
        c.line(&line.replace(r#""id":1"#, r#""id":3,"caps":["x"]"#));
        let r = c.recv().unwrap();
        assert_eq!(r.id, Some(3));
        assert_eq!(kind(&r), Some(RefusalKind::Protocol));
        assert!(c.closed());
        assert!(rig.channel.client().is_none());
    }

    #[test]
    fn non_utf8_before_and_after_hello() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        c.send(b"{\"id\":1,\xff\xfe}\n");
        let r = c.recv().unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Unauthorized));
        assert!(c.closed());

        let mut c = good_client(&rig);
        c.send(b"\xc3\x28\x80\n");
        assert_eq!(kind(&c.recv().unwrap()), Some(RefusalKind::BadRequest));
        // The connection is still usable: the line boundary was clear.
        assert!(is_ok(&c.status(2).unwrap()));
    }

    #[test]
    fn oversized_lines_close_without_buffering() {
        let rig = rig(fast(), App::Answer);
        // Before hello.
        let mut c = Client::connect(&rig.channel);
        c.send(&vec![b'a'; 4096]);
        let r = c.recv().unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Unauthorized));
        assert!(c.closed());
        // After hello, with the newline only past the cap.
        let mut c = good_client(&rig);
        let mut long =
            br#"{"id":2,"req":{"cmd":"edit","changes":[{"do":"path_new","name":""#.to_vec();
        long.extend(vec![b'x'; 2000]);
        long.extend(b"\"}}\n");
        c.send(&long);
        let r = c.recv().unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::BadRequest));
        assert!(c.closed());
        // The slot came free.
        eventually("the slot to free", || rig.channel.client().is_none());
        good_client(&rig);
    }

    #[test]
    fn a_line_exactly_at_the_cap_is_read() {
        let rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        let head = r#"{"id":5,"req":{"cmd":"status"}}"#;
        // max_line counts the newline: pad with spaces before it.
        let mut line = head.as_bytes().to_vec();
        line.resize(fast().max_line - 1, b' ');
        line.push(b'\n');
        c.send(&line);
        assert_eq!(c.recv().unwrap().id, Some(5));
        let mut line = head.as_bytes().to_vec();
        line.resize(fast().max_line, b' ');
        line.push(b'\n');
        c.send(&line);
        assert_eq!(kind(&c.recv().unwrap()), Some(RefusalKind::BadRequest));
        assert!(c.closed());
    }

    #[test]
    fn partial_lines_then_eof_or_silence() {
        let rig = rig(fast(), App::Answer);
        // Partial hello then EOF.
        let mut c = Client::connect(&rig.channel);
        c.send(br#"{"id":1,"req":{"cmd":"hel"#);
        c.stream.shutdown(Shutdown::Write).unwrap();
        assert!(c.closed());
        // Partial hello then silence: closed at the hello deadline.
        let started = Instant::now();
        let mut c = Client::connect(&rig.channel);
        c.send(br#"{"id":1,"req":{"cmd":"hel"#);
        assert!(c.closed());
        assert!(started.elapsed() >= fast().hello - Duration::from_millis(50));
        // After hello: partial request then EOF frees the slot.
        let mut c = good_client(&rig);
        c.send(br#"{"id":2,"req":{"cmd":"sta"#);
        c.stream.shutdown(Shutdown::Write).unwrap();
        assert!(c.closed());
        eventually("the slot to free", || rig.channel.client().is_none());
        good_client(&rig);
    }

    #[test]
    fn a_dripping_client_hits_the_hello_deadline() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        let started = Instant::now();
        let mut closed_early = false;
        for b in b"{\"id\":1,\"req\":{\"cmd\":\"hello\",\"nonce\":\"0000000000000000\"" {
            if c.stream.write_all(&[*b]).is_err() {
                closed_early = true;
                break;
            }
            thread::sleep(Duration::from_millis(30));
            if started.elapsed() > fast().hello * 3 {
                break;
            }
        }
        assert!(closed_early || c.closed());
        assert!(started.elapsed() < fast().hello * 3);
    }

    #[test]
    fn idle_sessions_are_closed() {
        let rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        assert!(is_ok(&c.status(2).unwrap()));
        let started = Instant::now();
        assert!(c.closed());
        assert!(started.elapsed() >= fast().idle - Duration::from_millis(50));
        eventually("the slot to free", || rig.channel.client().is_none());
    }

    #[test]
    fn deep_nesting_and_huge_numbers_are_bad_requests() {
        let rig = rig(
            Limits {
                max_line: 256 * 1024,
                ..fast()
            },
            App::Answer,
        );
        let mut c = good_client(&rig);
        let deep = format!(
            r#"{{"id":2,"req":{{"cmd":"key_delete","path":0,"keys":{}}}}}"#,
            "[".repeat(100_000)
        );
        c.line(&deep);
        let r = c.recv().unwrap();
        assert_eq!(r.id, None);
        assert_eq!(kind(&r), Some(RefusalKind::BadRequest));
        // The probe doesn't read the tick, so the id still comes back.
        c.line(r#"{"id":3,"req":{"cmd":"seek","tick":1e999}}"#);
        let r = c.recv().unwrap();
        assert_eq!((r.id, kind(&r)), (Some(3), Some(RefusalKind::BadRequest)));
        c.line(r#"{"id":4,"req":{"cmd":"seek","tick":"soon"}}"#);
        let r = c.recv().unwrap();
        assert_eq!((r.id, kind(&r)), (Some(4), Some(RefusalKind::BadRequest)));
        c.line(r#"{"id":5,"req":{"cmd":"console","line":"quit"}}"#);
        assert_eq!(kind(&c.recv().unwrap()), Some(RefusalKind::BadRequest));
        c.line(r#"{"id":6,"req":{"cmd":"hello","nonce":"x","proof":"x","protocol":2}}"#);
        assert_eq!(kind(&c.recv().unwrap()), Some(RefusalKind::BadRequest));
        assert!(is_ok(&c.status(7).unwrap()));
    }

    #[test]
    fn a_second_client_is_busy_until_the_first_leaves() {
        let rig = rig(fast(), App::Answer);
        let mut first = good_client(&rig);
        let mut second = Client::connect(&rig.channel);
        let r = second.hello(&rig.channel);
        assert_eq!(kind(&r), Some(RefusalKind::Busy));
        assert!(second.closed());
        assert!(is_ok(&first.status(2).unwrap()));
        drop(first);
        eventually("the slot to free", || rig.channel.client().is_none());
        good_client(&rig);
    }

    #[test]
    fn silent_connections_cannot_lock_out_the_add_on_for_long() {
        let limits = Limits {
            max_pending: 3,
            ..fast()
        };
        let rig = rig(limits, App::Answer);
        let silent: Vec<TcpStream> = (0..limits.max_pending)
            .map(|_| TcpStream::connect(addr(&rig.channel)).unwrap())
            .collect();
        eventually("the pending places to fill", || {
            rig.channel.shared.pending.load(Ordering::Acquire) == limits.max_pending
        });
        // One more is closed at once.
        let mut extra = Client::connect(&rig.channel);
        assert!(extra.closed());
        // Once the silent ones hit the hello deadline, the add-on gets in.
        eventually("the silent ones to time out", || {
            rig.channel.shared.pending.load(Ordering::Acquire) == 0
        });
        good_client(&rig);
        drop(silent);
    }

    #[test]
    fn the_failed_hello_cap_never_refuses_the_real_token() {
        let limits = fast();
        let rig = rig(limits, App::Answer);
        let mut answered = 0;
        for _ in 0..limits.failed_hellos_per_minute + 4 {
            let mut c = Client::connect(&rig.channel);
            c.line(r#"{"id":1,"req":{"cmd":"hello","nonce":"x","proof":"guess","protocol":2}}"#);
            if c.recv().is_some() {
                answered += 1;
            }
        }
        assert_eq!(answered, limits.failed_hellos_per_minute);
        assert_eq!(
            rig.channel.failed_hellos(),
            (limits.failed_hellos_per_minute + 4) as u64
        );
        good_client(&rig);
    }

    #[test]
    fn a_slow_reader_is_dropped() {
        let rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        // A capture's reply is 4 MB; never read it.
        c.line(r#"{"id":2,"req":{"cmd":"picture"}}"#);
        eventually("the slow reader to be dropped", || {
            rig.channel.client().is_none()
        });
        good_client(&rig);
    }

    #[test]
    fn a_fast_reader_gets_large_replies() {
        let rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        c.line(r#"{"id":2,"req":{"cmd":"picture"}}"#);
        let r = c.recv().unwrap();
        assert!(
            matches!(r.result, Outcome::Ok(Response::Image(ref i)) if i.png_base64.len() == 4 << 20)
        );
    }

    #[test]
    fn requests_and_captures_are_rate_capped() {
        let limits = Limits {
            idle: Duration::from_secs(5),
            ..fast()
        };
        let rig = rig(limits, App::Answer);
        let mut c = good_client(&rig);
        let mut batch = String::new();
        for id in 0..limits.requests_per_second + 10 {
            batch.push_str(&format!("{{\"id\":{id},\"req\":{{\"cmd\":\"status\"}}}}\n"));
        }
        c.send(batch.as_bytes());
        let mut limited = 0;
        for id in 0..limits.requests_per_second + 10 {
            let r = c.recv().unwrap();
            assert_eq!(r.id, Some(id as u64));
            if kind(&r) == Some(RefusalKind::RateLimited) {
                limited += 1;
            }
        }
        assert!(limited >= 10, "{limited}");
        thread::sleep(Duration::from_millis(1100));
        for id in 0..limits.pictures_per_minute + 2 {
            c.line(&format!(r#"{{"id":{id},"req":{{"cmd":"picture"}}}}"#));
            let r = c.recv().unwrap();
            let refused = kind(&r) == Some(RefusalKind::RateLimited);
            assert_eq!(refused, id >= limits.pictures_per_minute, "{id}");
        }
        // Connecting again doesn't start the count over.
        drop(c);
        eventually("the slot to free", || rig.channel.client().is_none());
        let mut c = good_client(&rig);
        c.line(r#"{"id":1,"req":{"cmd":"picture"}}"#);
        assert_eq!(kind(&c.recv().unwrap()), Some(RefusalKind::RateLimited));
    }

    #[test]
    fn a_job_the_app_never_takes_is_abandoned_not_done_later() {
        let (channel, jobs) = open(fast());
        let mut c = Client::connect(&channel);
        assert!(is_ok(&c.hello(&channel)));
        let r = c.status(2).unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Busy));
        // The job is still queued, but taking it now gives nothing.
        let job = jobs.try_next().expect("the queued job");
        assert!(job.take().is_none());
        // Abandoned jobs fill the queue (2); the next is refused at once.
        assert_eq!(kind(&c.status(3).unwrap()), Some(RefusalKind::Busy));
        assert_eq!(kind(&c.status(4).unwrap()), Some(RefusalKind::Busy));
        let started = Instant::now();
        let r = c.status(5).unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Busy));
        assert!(started.elapsed() < fast().take);
        // Draining the dead jobs lets requests through again.
        while jobs.try_next().is_some() {}
        // Don't count the OS scheduling the new responder against the
        // deliberately short take deadline on a busy build machine.
        let (ready, started) = std::sync::mpsc::sync_channel(0);
        let answer = thread::spawn(move || {
            ready.send(()).unwrap();
            let job = jobs.next_within(Duration::from_secs(5)).unwrap();
            job.take().unwrap().finish(Outcome::Ok(Response::Hello {
                app_version: "x".into(),
                protocol: 0,
                proof: String::new(),
                features: Vec::new(),
            }));
            jobs
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(is_ok(&c.status(6).unwrap()));
        drop(answer.join().unwrap());
    }

    /// A channel and its queue, with a client past hello.
    fn bare() -> (Channel, Jobs, Client) {
        let (channel, jobs) = open(fast());
        let mut c = Client::connect(&channel);
        assert!(is_ok(&c.hello(&channel)));
        (channel, jobs, c)
    }

    #[test]
    fn a_kick_before_the_job_is_taken_abandons_it() {
        let (channel, jobs, mut c) = bare();
        c.line(r#"{"id":2,"req":{"cmd":"undo"}}"#);
        let job = jobs
            .next_within(Duration::from_secs(5))
            .expect("the queued job");
        channel.disconnect();
        assert!(job.take().is_none());
        let r = c.recv().unwrap();
        assert_eq!((r.id, kind(&r)), (Some(2), Some(RefusalKind::Busy)));
        assert!(c.closed());
        eventually("the slot to free", || channel.client().is_none());
    }

    #[test]
    fn a_kick_after_the_job_is_taken_never_says_nothing_changed() {
        let (channel, jobs, mut c) = bare();
        c.line(r#"{"id":2,"req":{"cmd":"undo"}}"#);
        let taken = jobs
            .next_within(Duration::from_secs(5))
            .and_then(Job::take)
            .expect("a job");
        channel.disconnect();
        let r = c.recv().unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Internal));
        if let Outcome::Err(e) = &r.result {
            assert_eq!(e.message, CUT_OFF);
        }
        assert!(c.closed());
        // Finishing after the session went is harmless.
        taken.finish(Outcome::Ok(Response::Hello {
            app_version: String::new(),
            protocol: 0,
            proof: String::new(),
            features: Vec::new(),
        }));
        eventually("the slot to free", || channel.client().is_none());
    }

    #[test]
    fn a_job_that_never_finishes_times_out() {
        let (channel, jobs, mut c) = bare();
        c.line(r#"{"id":2,"req":{"cmd":"undo"}}"#);
        let _held = jobs
            .next_within(Duration::from_secs(5))
            .and_then(Job::take)
            .expect("a job");
        let started = Instant::now();
        let r = c.recv().unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Internal));
        assert!(started.elapsed() >= fast().work);
        assert!(c.closed());
        eventually("the slot to free", || channel.client().is_none());
    }

    #[test]
    fn stop_ends_a_session_waiting_on_a_job() {
        let (mut channel, jobs, mut c) = bare();
        c.line(r#"{"id":2,"req":{"cmd":"undo"}}"#);
        let _held = jobs
            .next_within(Duration::from_secs(5))
            .and_then(Job::take)
            .expect("a job");
        assert!(_held.connection.load(Ordering::Acquire));
        channel.stop();
        assert!(!_held.connection.load(Ordering::Acquire));
        eventually("the connection thread to end", || channel.live() == 0);
        // The reply may or may not have made it before the stop; either
        // way the connection ends.
        while c.recv_raw().is_some() {}
    }

    #[test]
    fn a_dropped_job_is_an_internal_error() {
        let rig = rig(fast(), App::Drops);
        let mut c = good_client(&rig);
        let r = c.status(2).unwrap();
        assert_eq!(kind(&r), Some(RefusalKind::Internal));
        // The connection carries on.
        assert_eq!(kind(&c.status(3).unwrap()), Some(RefusalKind::Internal));
    }

    #[test]
    fn disconnect_ends_the_session_and_doesnt_stick() {
        let rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        let original = rig.channel.shared.connection();
        assert!(original.load(Ordering::Acquire));
        rig.channel.disconnect();
        assert!(!original.load(Ordering::Acquire));
        assert!(c.closed());
        eventually("the slot to free", || rig.channel.client().is_none());
        // Kicking with nobody connected doesn't stop the next client.
        rig.channel.disconnect();
        let mut c = good_client(&rig);
        assert!(is_ok(&c.status(2).unwrap()));
    }

    #[test]
    fn stop_ends_every_thread() {
        let mut rig = rig(fast(), App::Answer);
        let mut c = good_client(&rig);
        let _silent = TcpStream::connect(addr(&rig.channel)).unwrap();
        eventually("both connections to start", || rig.channel.live() == 2);
        rig.channel.stop();
        assert!(c.closed());
        eventually("the connection threads to end", || rig.channel.live() == 0);
        assert!(TcpStream::connect(addr(&rig.channel)).is_err());
        assert_eq!(rig.channel.panics(), 0);
    }

    #[test]
    fn a_panic_on_a_connection_thread_is_contained() {
        let rig = rig(fast(), App::Answer);
        let mut c = Client::connect(&rig.channel);
        c.line(&hello_line(&rig.channel.token().0, 2, PANIC_CLIENT));
        assert!(c.closed());
        eventually("the panic to be counted", || rig.channel.panics() == 1);
        eventually("the thread to end", || rig.channel.live() == 0);
        assert_eq!(rig.channel.shared.pending.load(Ordering::Acquire), 0);
        assert!(!rig.channel.failed());
        good_client(&rig);
    }

    /// OS evidence from a script: records the addresses asked about.
    struct FakeOs {
        asked: Mutex<Vec<(SocketAddr, SocketAddr)>>,
        facts: Mutex<trust::ProcessFacts>,
        slow: Duration,
        /// This many looks at the process fail first.
        fails: AtomicUsize,
    }

    const PROGRAM: &str = r"c:\addons\A\LIVE.exe";
    const INSTALL: &str = "0123456789abcdef0123456789abcdef";

    impl Evidence for FakeOs {
        fn socket_owner(
            &self,
            client: SocketAddr,
            server: SocketAddr,
            _: Instant,
        ) -> Result<u32, trust::Why> {
            self.asked.lock().unwrap().push((client, server));
            Ok(4242)
        }
        fn process(&self, _: u32, _: Instant) -> Result<trust::ProcessFacts, trust::Why> {
            thread::sleep(self.slow);
            let fails = |n: usize| n.checked_sub(1);
            let fail = (self.fails).try_update(Ordering::SeqCst, Ordering::SeqCst, fails);
            match fail {
                Ok(_) => Err(trust::Why::NoProcess),
                Err(_) => Ok(self.facts.lock().unwrap().clone()),
            }
        }
        fn hash(&self, _: &std::path::Path) -> Result<(String, u64), trust::Why> {
            Ok(("a".repeat(64), 10))
        }
        fn key(&self, p: &std::path::Path) -> String {
            p.to_string_lossy().to_lowercase()
        }
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// The installed program, started after its install.
    fn os() -> FakeOs {
        FakeOs {
            asked: Mutex::default(),
            facts: Mutex::new(trust::ProcessFacts {
                path: PROGRAM.into(),
                created: at(1500),
            }),
            slow: Duration::ZERO,
            fails: AtomicUsize::new(0),
        }
    }

    /// A channel, one installed add-on, and that add-on as whoever connects.
    fn open(limits: Limits) -> (Channel, Jobs) {
        let (channel, jobs, ..) = open_with(limits, os());
        (channel, jobs)
    }

    fn open_with(limits: Limits, os: FakeOs) -> (Channel, Jobs, Arc<FakeOs>, Arc<TestList>) {
        let list = TestList::new(vec![test_program(INSTALL)]);
        let os = Arc::new(os);
        let (channel, jobs) =
            Channel::start_with(limits, "9.9.9", list.clone(), os.clone()).unwrap();
        (channel, jobs, os, list)
    }

    fn code(reply: &Reply) -> &str {
        match &reply.result {
            Outcome::Err(r) => &r.code,
            Outcome::Ok(_) => "",
        }
    }

    /// Says hello as `name`, then sends one request; who it was done for.
    fn who_of_job(channel: &Channel, jobs: &Jobs, name: &str) -> String {
        let mut c = Client::connect(channel);
        c.line(&hello_line(&channel.token().0, 2, name));
        assert!(is_ok(&c.recv().unwrap()));
        c.line(r#"{"id":2,"req":{"cmd":"status"}}"#);
        let job = jobs.next_within(Duration::from_secs(5)).expect("a job");
        let taken = job.take().expect("taken");
        let who = taken.who.clone();
        assert_eq!(who, channel.client().unwrap().who);
        taken.finish(Outcome::Ok(Response::Hello {
            app_version: "x".into(),
            protocol: PROTOCOL,
            proof: String::new(),
            features: FEATURES.map(str::to_owned).to_vec(),
        }));
        assert!(is_ok(&c.recv().unwrap()));
        who.install
    }

    #[test]
    fn the_os_decides_who_connected_not_the_hello() {
        let (channel, jobs, os, _) = open_with(fast(), os());
        assert_eq!(who_of_job(&channel, &jobs, "anything at all"), INSTALL);
        // Asked about this connection: its own end and the listener.
        let asked = os.asked.lock().unwrap().clone();
        assert!(!asked.is_empty());
        for (client, server) in asked {
            assert_eq!(server, addr(&channel));
            assert!(client.ip().is_loopback() && client.port() != server.port());
        }
    }

    /// An add-on lets go when idle and comes back for its next request: it is
    /// checked again, and the user has nothing to approve.
    #[test]
    fn coming_back_is_checked_again() {
        let (channel, jobs, os, list) = open_with(fast(), os());
        who_of_job(&channel, &jobs, "x");
        let asked = os.asked.lock().unwrap().len();
        for _ in 0..3 {
            eventually("the slot to free", || channel.client().is_none());
            who_of_job(&channel, &jobs, "x");
        }
        assert_eq!(os.asked.lock().unwrap().len(), asked * 4);
        // The list was read at each connection.
        assert!(list.read.load(Ordering::Relaxed) >= 4);
    }

    /// One refusal without Sightline's proof, then the connection ends and
    /// the place is free.
    #[test]
    fn who_isnt_let_in_hears_why_and_nothing_else() {
        type Set = fn(&FakeOs, &TestList);
        let cases: [(&str, Set); 6] = [
            ("not_installed", |os, _| {
                os.facts.lock().unwrap().path = r"C:\Other\live.exe".into();
            }),
            ("restart_needed", |os, _| {
                os.facts.lock().unwrap().created = at(1000);
            }),
            ("restart_needed", |os, _| {
                os.facts.lock().unwrap().created = SystemTime::now() + Duration::from_secs(900);
            }),
            ("old_copy_runs", |_, l| {
                l.set(|l| l.programs[0].old_runs = true);
            }),
            ("changed", |_, l| {
                l.set(|l| l.programs[0].sha256 = "b".repeat(64));
            }),
            ("not_checked", |_, l| {
                l.set(|l| l.unchecked = vec![l.programs.remove(0).program]);
            }),
        ];
        for (says, set) in cases {
            let (channel, jobs, os, list) = open_with(fast(), os());
            set(&os, &list);
            let mut c = Client::connect(&channel);
            // Whatever it calls itself.
            c.line(&hello_line(&channel.token().0, 2, "live.exe"));
            c.line(r#"{"id":2,"req":{"cmd":"status"}}"#);
            let text = c.recv_raw().unwrap();
            assert!(!text.contains("proof") && !text.contains("9.9.9"), "{text}");
            assert_eq!(code(&serde_json::from_str(&text).unwrap()), says);
            assert!(c.closed());
            assert!(jobs.try_next().is_none());
            eventually("the slot to free", || channel.client().is_none());
            let turned = channel.turned();
            let restart = ["restart_needed", "old_copy_runs"].contains(&says);
            assert_eq!(turned.restart.len(), usize::from(restart), "{says}");
            assert_eq!(turned.changed.len(), usize::from(says == "changed"));
        }
    }

    /// Restarted, it is let in, and the page has nothing left to say.
    #[test]
    fn after_a_restart_it_is_let_in() {
        let (channel, jobs, os, _) = open_with(fast(), os());
        os.facts.lock().unwrap().created = at(999);
        let mut c = Client::connect(&channel);
        assert_eq!(code(&c.hello(&channel)), "restart_needed");
        assert!(c.closed());
        assert_eq!(channel.turned().restart, [INSTALL]);
        os.facts.lock().unwrap().created = at(1500);
        eventually("the slot to free", || {
            !channel.shared.slot.load(Ordering::Acquire)
        });
        who_of_job(&channel, &jobs, "x");
        assert_eq!(channel.turned(), Turned::default());
    }

    /// One check that fails is made again before anybody hears of it.
    #[test]
    fn a_failed_check_is_made_twice() {
        let (channel, jobs, os, _) = open_with(fast(), os());
        os.fails.store(1, Ordering::SeqCst);
        who_of_job(&channel, &jobs, "x");
        eventually("the slot to free", || channel.client().is_none());
        os.fails.store(2, Ordering::SeqCst);
        let mut c = Client::connect(&channel);
        let r = c.hello(&channel);
        assert_eq!(
            (kind(&r), code(&r)),
            (Some(RefusalKind::Internal), "not_checked")
        );
    }

    /// Both tries together end in time for the add-on, which waits 10 s.
    #[test]
    fn a_slow_check_ends_in_time() {
        let real = Limits::default().verify;
        assert!(real <= Duration::from_secs(8));
        let slow = FakeOs {
            slow: Duration::from_millis(400),
            ..os()
        };
        // `fast().verify` is 300 ms.
        let (channel, ..) = open_with(fast(), slow);
        let mut c = Client::connect(&channel);
        let began = Instant::now();
        assert_eq!(code(&c.hello(&channel)), "not_checked");
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    /// Every request asks the list again: another Sightline or an update may
    /// have changed it.
    #[test]
    fn an_open_connection_ends_when_its_add_on_goes() {
        type Set = fn(&TestList);
        let cases: [(&str, Set); 5] = [
            ("not_installed", |l| l.set(|l| l.programs.clear())),
            ("not_installed", |l| {
                l.set(|l| l.programs[0].install = "f".repeat(32));
            }),
            ("old_copy_runs", |l| {
                l.set(|l| l.programs[0].old_runs = true);
            }),
            // Only on the disk: another Sightline did it.
            ("not_installed", |l| l.disk.lock().unwrap().programs.clear()),
            ("not_checked", |l| l.broken.store(true, Ordering::Relaxed)),
        ];
        for (says, set) in cases {
            let limits = Limits {
                relist: Duration::ZERO,
                ..fast()
            };
            let (channel, jobs, _, list) = open_with(limits, os());
            let mut c = Client::connect(&channel);
            assert!(is_ok(&c.hello(&channel)));
            set(&list);
            assert_eq!(code(&c.status(2).unwrap()), says);
            assert!(c.closed());
            assert!(jobs.try_next().is_none(), "nothing reached the app");
        }
    }

    /// A list read less than [`Limits::relist`] ago is taken from memory.
    #[test]
    fn the_disk_is_read_at_most_once_a_second() {
        let limits = Limits {
            relist: Duration::from_secs(60),
            ..fast()
        };
        let list = TestList::new(vec![test_program(INSTALL)]);
        let rig = rig_with(limits, App::Answer, list.clone());
        let mut c = good_client(&rig);
        let read = list.read.load(Ordering::Relaxed);
        for id in 2..6 {
            assert!(is_ok(&c.status(id).unwrap()));
        }
        assert_eq!(list.read.load(Ordering::Relaxed), read);
        // What the page changes is in memory at once.
        list.set(|l| l.programs.clear());
        assert_eq!(code(&c.status(7).unwrap()), "not_installed");
    }

    #[test]
    fn the_token_is_hex_and_never_in_debug() {
        let rig = rig(fast(), App::Answer);
        let token = &rig.channel.token().0;
        assert_eq!(token.len(), sightline_remote::TOKEN_HEX_LEN);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(!format!("{:?}", rig.channel).contains(token.as_str()));
        let (other, _jobs) = open(fast());
        assert_ne!(other.token(), rig.channel.token());
    }

    #[test]
    fn windows_count_and_forget() {
        let t0 = Instant::now();
        let mut w = Window::new(2, Duration::from_secs(1));
        assert!(w.allow(t0));
        assert!(w.allow(t0));
        assert!(!w.allow(t0));
        assert!(w.allow(t0 + Duration::from_secs(1)));
        let mut w = Window::new(2, Duration::from_secs(60));
        assert!(w.note(t0));
        assert!(w.note(t0));
        for _ in 0..100 {
            assert!(!w.note(t0));
        }
        assert_eq!(w.times.len(), 3);
        assert!(w.note(t0 + Duration::from_secs(60)));
    }
}
