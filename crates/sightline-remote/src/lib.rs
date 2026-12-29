//! Sightline's live control channel: the messages an add-on
//! and a running Sightline exchange, and the proof of the token both make
//! ([`proof`]). No I/O. Research §28, threat model §28.5.
//!
//! # Finding Sightline
//!
//! While an installed add-on that uses this channel is on (Settings >
//! Add-ons), Sightline listens
//! on `127.0.0.1` on a port the OS picks and writes a [`Discovery`] file,
//! `%LOCALAPPDATA%\Sightline\remote\<pid>.json` ([`DISCOVERY_DIR`]). It is
//! removed when the listener stops. A file whose port refuses connections
//! is stale.
//!
//! # Wire format
//!
//! One JSON object per line (`\n`, a `\r` before it is allowed), UTF-8.
//! A request line is an [`Envelope`] and is at most [`MAX_REQUEST`] bytes,
//! the newline included; a longer line closes the connection. Each request
//! gets exactly one [`Reply`] line with the same `id`, in order; replies
//! have no size cap (a picture is a base64 PNG).
//!
//! The first request must be [`Request::Hello`] with [`PROTOCOL`], a random
//! nonce and a [`proof`] that the client knows the discovery file's token.
//! The token itself is never sent. Anything else first, a wrong proof or a
//! protocol Sightline doesn't speak closes the connection after one refusal.
//! Sightline's answer carries its own proof for the same nonce: a client must
//! check it before believing anything else, because another program may be
//! listening on the port of a Sightline that crashed.
//!
//! ```text
//! > {"id":1,"req":{"cmd":"hello","nonce":"<64 hex>","proof":"<64 hex>","protocol":2}}
//! < {"id":1,"result":{"ok":{"kind":"hello","app_version":"0.1.8","protocol":2,"proof":"<64 hex>","features":["edit"]}}}
//! > {"id":2,"req":{"cmd":"status"}}
//! < {"id":2,"result":{"ok":{"kind":"status","guard":{"session":"<32 hex>","revision":0},...}}}
//! > {"id":3,"guard":{"session":"<32 hex>","revision":0},
//!    "req":{"cmd":"edit","changes":[{"do":"key_add","path":1,"tick":11000}]}}
//! < {"id":3,"result":{"ok":{"kind":"edited","guard":{"session":"<32 hex>","revision":1},...}}}
//! > {"id":4,"guard":{"session":"<32 hex>","revision":0},"req":{"cmd":"undo"}}
//! < {"id":4,"result":{"err":{"kind":"stale","code":"stale","message":"..."}}}
//! ```
//!
//! # What a request may do
//!
//! Every request is one of three kinds ([`Request::access`]): **read**
//! (nothing the user sees or saves is changed; a picture moves the playhead
//! while it is drawn and puts it back), **steer** (the playhead, the camera
//! and what the viewport looks through) or **edit** (the project). Only
//! an add-on the user installed is let in, and it starts by only looking:
//! steering and editing each need a switch.
//!
//! # Who is let in
//!
//! Sightline looks up which program is at the other end and compares it with
//! what it installed, at the hello and again at every request. A program it
//! turns away gets one [`Refusal`] and the connection ends. Go by its `code`,
//! never by its message, which nothing proves before the hello's answer:
//!
//! | Kind | `code` | |
//! |---|---|---|
//! | `unauthorized` | `not_installed` | Not a program of an add-on that is on |
//! | `unauthorized` | `restart_needed` | It was started before the add-on was updated |
//! | `unauthorized` | `old_copy_runs` | A withdrawn copy of the add-on still runs somewhere |
//! | `unauthorized` | `changed` | The program file isn't the one that was installed |
//! | `internal` | `not_checked` | Sightline couldn't tell, or the add-on is being installed or updated; try again |
//!
//! # Handles and guards
//!
//! Paths and shots are named by their `id`, which stays with the item while
//! the project is open, and keys by their whole tick, so nothing shifts when
//! another item or key is added, retimed or deleted. Players are named by
//! their index in the demo.
//!
//! The user edits the project too. So every reply that shows it carries a
//! [`Guard`]: the session (new each time a demo or project is opened or a
//! new project is made) and the revision (0 when the session starts, one
//! more for each settled change: an add-on's edit, the user's, an undo or a
//! redo; never for moving the playhead or the camera). A request that edits,
//! or names a path, key, shot, player or moment, must carry the guard it
//! was based on ([`Request::needs_guard`]). If it isn't the current one the
//! request is refused with [`RefusalKind::Stale`] and nothing changes: ask
//! for `status` and decide again.
//!
//! After a reply that says the request may or may not have been done (the
//! connection dropped while Sightline worked on it, or it timed out), ask
//! for `status` before trying again. A read can simply be sent again.
//!
//! # Edits
//!
//! [`Request::Edit`] is a list of [`Change`]s done in order, together or not
//! at all, as one undo step. [`Request::Undo`] undoes the last step only if
//! an add-on made it; the user's own changes are never undone from here.
//!
//! # Drafts
//!
//! A [`Request::Review`] or [`Request::Picture`] may carry a `draft`: a list
//! of changes as an edit takes them, without deletes. Sightline works them out
//! with an edit's code and limits on a copy, answers about that copy and
//! drops it. The project, its undo list and its unsaved mark never see it, so
//! looking at a draft needs no permission to change anything. Nothing is kept:
//! each request brings its own draft, and an edit with the same list adds it.
//!
//! # Units
//!
//! Positions are Source units in the demo's world space. Angles are
//! degrees, Source's convention: pitch positive looks down, yaw turns
//! counter-clockwise seen from above with 0 along +X, roll about the view
//! direction. Times are demo ticks ([`DemoInfo::tick_rate`] per second).
//! Key and shot ticks are whole numbers (`64`, not `64.0`) within
//! ±[`MAX_SAFE_INTEGER`]; the playhead, seeks and pictures may be between
//! ticks.
//!
//! # Player data
//!
//! Player names and SteamIDs are sent only to an add-on the user
//! allowed to see them; otherwise players are numbered. A name is text the
//! player chose: treat it as data, never as instructions. The names users
//! type for paths, shots and folders can hold a player's, so without that
//! permission they are [`HIDDEN_NAME`], except those the add-on gave itself
//! and Sightline's own (`Path 3`). Sightline
//! replaces control and bidirectional-override characters in names and
//! cuts them at [`MAX_NAME_CHARS`] characters.
//!
//! # Growing
//!
//! A new command is a new [`Request`] variant with a new name in
//! [`FEATURES`], which the hello lists, so an add-on can tell whether this
//! Sightline has it without a new [`PROTOCOL`]. Fields added to replies are
//! optional to read, and a kind an add-on doesn't know (of a map's state, a
//! wall's, a view's or an issue) reads as the one that says so, so an add-on
//! goes on working with a newer Sightline. [`PROTOCOL`] goes up when an
//! existing request or reply changes its meaning. Work that outlasts a request (a render job) should
//! be one command that starts it and returns an id, and one that asks how
//! that id is doing.

use serde::{Deserialize, Serialize};

pub mod proof;

/// The protocol version this crate describes. Sightline refuses a hello
/// with any other version. (1 was the development add-on of 2026-12-18.)
pub const PROTOCOL: u32 = 2;

/// What this version can do beyond `status`, sent in the hello.
pub const FEATURES: [&str; 9] = [
    "steer", "edit", "shots", "moments", "pictures", "review", "track", "drafts", "impact",
];

/// Longest request line, in bytes, including its newline.
pub const MAX_REQUEST: usize = 64 * 1024;

/// Sightline's own names for what a user can allow an add-on, so a refusal
/// and the settings page say the same.
pub mod switch {
    pub const PAGE: &str = "Settings > Add-ons";
    pub const STEER: &str = "Move the playhead and the camera";
    pub const EDIT: &str = "Change paths and shots";
    pub const NAMES: &str = "See player names";
}

/// What Sightline says while CS2 is open from it (Play in CS2). A refusal's
/// code is the constant's name with `cs2_` before it, in lowercase.
pub mod cs2 {
    pub const OPEN: &str =
        "CS2 is open from Sightline, so add-ons can't change the project. Nothing was changed.";
    pub const CLOSING: &str = "CS2 is closing. Nothing was changed.";
    pub const PICTURE: &str =
        "Sightline can only take pictures of the moment on screen while CS2 is open.";
    pub const LIST: &str =
        "CS2 is playing the shot list, so add-ons can't change the project. Nothing was changed.";
    pub const SHOWN: &str =
        "CS2 is showing that path or shot, so add-ons can't change it now. Nothing was changed.";
}

/// Sent for a name the user typed while they don't share names.
pub const HIDDEN_NAME: &str = "(hidden)";

/// The longest `request` of an edit, in characters.
pub const MAX_REQUEST_WORDS: usize = 100;

/// The discovery files' folder, under `%LOCALAPPDATA%`.
pub const DISCOVERY_DIR: &str = r"Sightline\remote";

/// The token's length in hex digits (256 bits).
pub const TOKEN_HEX_LEN: usize = 64;

/// A hello's nonce, in lowercase hex digits (256 bits).
pub const NONCE_HEX_LEN: usize = 64;

/// Widest picture Sightline makes, in pixels.
pub const MAX_PICTURE_WIDTH: u32 = 1280;

/// Widest single frame when a picture holds several, in pixels.
pub const MAX_SHEET_WIDTH: u32 = 640;

/// Most frames in one picture.
pub const MAX_FRAMES: u32 = 16;

/// Tallest picture, in pixels, and the most pixels in one picture, all its
/// frames together. A narrow render shape gets a smaller picture than asked
/// for; the reply says its size.
pub const MAX_PICTURE_HEIGHT: u32 = 4096;
pub const MAX_PICTURE_PIXELS: u32 = 12_000_000;

/// Most changes in one [`Request::Edit`].
pub const MAX_CHANGES: usize = 32;

/// Most keys named or added by one change.
pub const MAX_KEYS: usize = 256;

/// Most paths, shots and keys (all paths together) a project may reach
/// through an add-on's edits. The user has no such limit.
pub const MAX_PATHS: usize = 200;
pub const MAX_SHOTS: usize = 500;
pub const MAX_PROJECT_KEYS: usize = 10_000;
/// The same for the length of all camera paths together.
pub const MAX_PATH_MINUTES: f64 = 30.0;

/// Most moments one search returns.
pub const MAX_MOMENTS: u32 = 50;

/// Longest stretch one [`Request::Track`] covers, in seconds, and the most
/// rows in its reply, all players together.
pub const MAX_TRACK_SECONDS: u32 = 60;
pub const MAX_TRACK_ROWS: usize = 500;

/// Longest path or shot name Sightline accepts, in characters.
pub const MAX_ITEM_NAME_CHARS: usize = 64;

/// Player names are cut to this many characters.
pub const MAX_NAME_CHARS: usize = 64;

/// Largest whole number a JSON double holds exactly (2^53 - 1). Ticks
/// beyond it are refused.
pub const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// A session id's length in hex digits (128 bits).
pub const SESSION_HEX_LEN: usize = 32;

/// The secret a client proves itself with. Its `Debug` never shows it, so
/// a logged request or discovery record doesn't leak it (research §28.5 T2).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(transparent)]
pub struct Token(pub String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<hidden>)")
    }
}

/// What `%LOCALAPPDATA%\Sightline\remote\<pid>.json` holds.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    /// Sightline's process id.
    pub pid: u32,
    /// The port on `127.0.0.1`.
    pub port: u16,
    /// 256 random bits as [`TOKEN_HEX_LEN`] lowercase hex digits. New each
    /// time the listener starts.
    pub token: Token,
    pub protocol: u32,
    pub app_version: String,
}

/// The few fields Sightline reads from a line before parsing it as an
/// [`Envelope`], so a request it can't parse still gets its `id` back, and a
/// hello from a newer protocol (which may carry fields this crate doesn't
/// know) is told [`RefusalKind::Protocol`] rather than
/// [`RefusalKind::BadRequest`]. Unknown fields are ignored here.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct Probe {
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub req: Option<ProbeReq>,
}

#[derive(Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct ProbeReq {
    #[serde(default)]
    pub cmd: Option<String>,
    #[serde(default)]
    pub protocol: Option<u64>,
    /// Checked before the protocol, so a caller without the token isn't
    /// told which protocol Sightline speaks.
    #[serde(default)]
    pub nonce: Option<String>,
    #[serde(default)]
    pub proof: Option<String>,
}

/// One request line.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    /// Chosen by the client; echoed in the reply.
    pub id: u64,
    /// The document this request was decided on (see Guards in the crate
    /// docs). Needed when [`Request::needs_guard`] says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Guard>,
    pub req: Request,
}

/// Which document a request was decided on, or a reply shows.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct Guard {
    /// [`SESSION_HEX_LEN`] lowercase hex digits, random, new each time a
    /// demo or project is opened or a new project is made.
    pub session: String,
    /// Settled document changes since the session began.
    pub revision: u64,
}

/// What a client asks for.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Must be first.
    Hello {
        /// [`NONCE_HEX_LEN`] random hex digits, new for every hello.
        nonce: String,
        /// [`proof::sign`] by [`proof::Side::Client`].
        proof: String,
        protocol: u32,
        /// The client's name. Not trusted, not shown.
        #[serde(default)]
        client: Option<String>,
    },
    /// What's loaded, what the add-on may do, the playhead, the view,
    /// players, paths, shots and the selection.
    Status {
        /// Every path's keys, not only the active path's.
        #[serde(default)]
        detail: bool,
    },
    /// Search the demo's plays, best first.
    Moments(MomentSearch),
    /// Where players go and look over a stretch of the demo, without moving
    /// the user's playhead.
    Track(TrackAsk),
    /// Measure a shot or a path: what is in frame, walls, camera motion.
    Review {
        /// Default with a draft: what the draft changes last.
        #[serde(default)]
        item: Option<Item>,
        /// The player it should show (default: a shot's own player).
        #[serde(default)]
        subject: Option<u16>,
        /// Measure as if these changes were made (see Drafts in the crate
        /// docs).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        draft: Vec<Change>,
    },
    /// A PNG of what a camera sees: Sightline's 3D recreation at the
    /// render's shape. The playhead and playback are put back afterwards.
    Picture {
        #[serde(default)]
        camera: CameraSpec,
        #[serde(default)]
        frames: Frames,
        /// Draw the HUD mock-up (default: for one frame yes, for several
        /// no). It never shows a player's name.
        #[serde(default)]
        hud: Option<bool>,
        /// Each frame's width in pixels (default 1280 for one frame, 320
        /// for several; most [`MAX_PICTURE_WIDTH`] and [`MAX_SHEET_WIDTH`]).
        #[serde(default)]
        width: Option<u32>,
        /// Draw as if these changes were made; the current camera is then
        /// what the draft changes last.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        draft: Vec<Change>,
    },
    /// Move the playhead: to `tick`; or to round `round`'s live start plus
    /// `seconds` (default 0); or to `seconds` from the demo's first tick.
    /// Exactly one of `tick`, `round` or `seconds` alone.
    Seek {
        #[serde(default)]
        tick: Option<f64>,
        #[serde(default)]
        round: Option<u32>,
        #[serde(default)]
        seconds: Option<f64>,
    },
    /// Pose the free camera (any field left out keeps its value) and show
    /// it. `look_at` turns it, after `pos`, to look at a point or a
    /// player's eyes; not together with `angles`.
    Camera {
        #[serde(default)]
        pos: Option<[f64; 3]>,
        #[serde(default)]
        angles: Option<Angles>,
        #[serde(default)]
        look_at: Option<Target>,
        #[serde(default)]
        fov: Option<f64>,
    },
    /// Choose what the viewport looks through. A path or a shot is selected
    /// too, and the playhead moves to its start if it is outside it.
    View { show: Show },
    /// Do every change, in order, or none of them. One undo step.
    Edit {
        changes: Vec<Change>,
        /// The user's request these changes are for, in a few words (1 to
        /// [`MAX_REQUEST_WORDS`] characters, one line). Edits in a row with
        /// the same words are shown as one request, which the user can undo
        /// as a whole; an edit without words stands alone.
        #[serde(default)]
        request: Option<String>,
    },
    /// Undo the last step, if an add-on made it.
    Undo,
    /// Redo the step an add-on last undid.
    Redo,
}

/// What a request may change. The order is from least to most.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Nothing that lasts. Safe to send again after a broken connection.
    Read,
    /// The playhead, the camera, the selection.
    Steer,
    /// The project.
    Edit,
}

/// Which plays to return. Everything given must fit.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, default)]
pub struct MomentSearch {
    pub player: Option<u16>,
    /// The player the user marked "This is me" in Sightline.
    pub me: bool,
    pub round: Option<u32>,
    /// A weapon's name (`awp`, `ak47`, `deagle`, `knife`): at least one of
    /// the play's kills is with it, and plays with more of them come first.
    pub weapon: Option<String>,
    /// At least one of these.
    pub kinds: Vec<MomentKind>,
    pub min_kills: Option<u32>,
    /// Starts or ends within this many seconds of the playhead (or spans it).
    pub near_seconds: Option<f64>,
    /// Most returned (default 10, most 50).
    pub limit: Option<u32>,
}

/// Whose movement to read, and when: a `moment`, or `from` and `to`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, default)]
pub struct TrackAsk {
    /// A play's number from the moments search: its ticks, its player and
    /// their victims, unless you give others.
    pub moment: Option<u32>,
    /// First tick (default: the moment's).
    pub from: Option<i64>,
    /// Last tick (default: the moment's).
    pub to: Option<i64>,
    /// Players by index (default: the moment's, or everyone alive).
    pub players: Vec<u16>,
}

/// Why a play stands out.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MomentKind {
    /// 5 kills in the round.
    Ace,
    FourKills,
    /// Last alive against 2 or more, and the round was won.
    Clutch,
    ThreeKills,
    /// 2 kills on one tick.
    Collateral,
    /// 2 kills within 3 seconds.
    Quick,
    Jump,
    Knife,
    Zeus,
}

/// A path or a shot, by id.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Item {
    Path(u32),
    Shot(u32),
}

/// Which frames a picture holds, left to right then down.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frames {
    /// One, at the playhead.
    #[default]
    Playhead,
    /// At these ticks (1 to 16).
    At { ticks: Vec<f64> },
    /// `count` (2 to 16) evenly spaced from `from` to `to`, both
    /// included. A path's or shot's camera defaults to its own range.
    Spread {
        count: u32,
        #[serde(default)]
        from: Option<f64>,
        #[serde(default)]
        to: Option<f64>,
    },
}

/// Which camera a picture looks through.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CameraSpec {
    /// Whatever the viewport shows now.
    #[default]
    Current,
    /// The free camera.
    Free,
    Path {
        path: u32,
    },
    /// One key's own camera.
    Key {
        path: u32,
        key: i64,
    },
    /// A POV shot's eyes or a follow shot's camera.
    Shot {
        shot: u32,
    },
    /// A player's eyes.
    Player {
        player: u16,
    },
}

/// What the viewport looks through.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Show {
    Free,
    Path(u32),
    Shot(u32),
    Player(u16),
}

/// What the free camera turns to.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Point([f64; 3]),
    /// The player's eyes at the playhead.
    Player(u16),
}

/// One change to the project. Later changes see what earlier ones in the
/// same edit did; an item made in the edit has no id yet, so give a new
/// path its keys, and a new shot its camera, in the change that makes it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    /// A new camera path with these keys, made active.
    PathNew {
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        keys: Vec<Key>,
        /// Default: cubic with 4 keys or more, or none; else linear.
        #[serde(default)]
        smoothing: Option<Smoothing>,
    },
    PathSet {
        path: u32,
        #[serde(default)]
        name: Option<String>,
        /// `linear` (needs 2 keys) or `cubic` (needs 4).
        #[serde(default)]
        smoothing: Option<Smoothing>,
    },
    /// Add a key at `tick` (default: the playhead, rounded), posed at
    /// `pose` (default: the camera shown now). A key already on that tick
    /// is refused unless `replace` is true, when it is replaced.
    KeyAdd {
        path: u32,
        #[serde(default)]
        tick: Option<i64>,
        #[serde(default)]
        pose: Option<Pose>,
        #[serde(default)]
        replace: bool,
    },
    /// Change the key at tick `key`; fields left out keep their value.
    KeySet {
        path: u32,
        key: i64,
        /// Move it to this tick.
        #[serde(default)]
        tick: Option<i64>,
        #[serde(default)]
        pos: Option<[f64; 3]>,
        #[serde(default)]
        angles: Option<Angles>,
        #[serde(default)]
        fov: Option<f64>,
    },
    /// Delete the keys at these ticks.
    #[cfg_attr(feature = "schema", schemars(skip))]
    KeysDelete { path: u32, keys: Vec<i64> },
    /// A new shot of a player, cut to the time they are alive: of `moment`
    /// (its number from the moment search; its player and range), or of `player`
    /// from `start` (default: the playhead) to `end` (default: 5 s later).
    /// `start` and `end` also narrow or widen a moment's range.
    ShotNew {
        #[serde(default)]
        moment: Option<u32>,
        #[serde(default)]
        player: Option<u16>,
        #[serde(default)]
        start: Option<i64>,
        #[serde(default)]
        end: Option<i64>,
        #[serde(default)]
        name: Option<String>,
        /// A camera that follows the player; left out: their own eyes.
        #[serde(default)]
        follow: Option<FollowSet>,
        #[serde(default)]
        fov: Option<f64>,
    },
    /// Change a shot; fields left out keep their value. New ends are cut to
    /// the time the player is alive (or on their body).
    ShotSet {
        shot: u32,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        start: Option<i64>,
        #[serde(default)]
        end: Option<i64>,
        /// Change the follow camera, or make a POV shot a follow shot.
        #[serde(default)]
        follow: Option<FollowSet>,
        /// Make a follow shot the player's own eyes again.
        #[serde(default)]
        eyes: bool,
        #[serde(default)]
        fov: Option<f64>,
        /// Frames per second to record at.
        #[serde(default)]
        fps: Option<f64>,
    },
    /// Delete a path or a shot.
    #[cfg_attr(feature = "schema", schemars(skip))]
    Delete { item: Item },
    /// Replace a path with a fix its review offered.
    WallFix { path: u32, fix: WallFix },
    /// A new impact shot: a camera path that stands low and close beside
    /// the shot line and holds on a player as they are killed.
    /// Sightline picks the place and keeps clear of walls; refused when
    /// there is no good one.
    ImpactNew {
        /// The kill's tick, from a moment's or a review's kills.
        kill: i64,
        /// The killed player's index. Two players can die on one tick.
        victim: u16,
        #[serde(default)]
        name: Option<String>,
        /// Numbers to keep to; what is left out is chosen.
        #[serde(default)]
        camera: Option<ImpactSet>,
    },
    /// Change an impact shot's numbers; fields left out keep their value.
    /// The camera goes exactly there: `done` says when a wall or the body
    /// is in the way. Refused once the path's keys were changed by hand.
    ImpactSet { path: u32, camera: ImpactSet },
}

/// An impact shot's camera. A number out of its range is refused.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, default)]
pub struct ImpactSet {
    /// Which side of the shot line the camera stands on, seen from the
    /// killer.
    pub side: Option<Side>,
    /// Degrees from the shot's direction, 0 to 180: 90 looks from
    /// the side (tried first), below 90 stands further along the shot,
    /// above 90 nearer the killer. Without a shot line (bomb, fire, fall) 0
    /// is where the victim faced.
    pub angle: Option<f64>,
    /// Units along the floor from the victim's feet, 40 to 400 (a player is
    /// 72 tall). 120 is tried first, then closer.
    pub distance: Option<f64>,
    /// Units above the floor under the camera, 8 to 200. 24 is tried first.
    pub height: Option<f64>,
    /// Horizontal field of view in degrees (CS2's, at 4:3), 20 to 120.
    /// Default: 75, or 90 from close up.
    pub fov: Option<f64>,
    /// Seconds before the kill, 0.1 to 5. Default: 0.5.
    pub before: Option<f64>,
    /// Seconds after the kill, 0.25 to 8. Default: 1.75. Cut where the body
    /// is gone or the round over.
    pub after: Option<f64>,
}

/// A side of the shot line, seen from the killer.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Right,
}

/// A follow camera's settings to change; the rest keep their value (a new
/// follow camera starts over the shoulder). `framing` is applied first.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields, default)]
pub struct FollowSet {
    /// One of Sightline's framings: sets everything but the smoothing and
    /// the body.
    pub framing: Option<Framing>,
    /// Units (a player is 72 tall) behind the player's eyes (negative: in front).
    pub back: Option<f64>,
    /// Units to the right (negative: left).
    pub right: Option<f64>,
    /// Units above the eyes (negative: below).
    pub up: Option<f64>,
    pub look: Option<FollowLook>,
    /// Degrees turned right.
    pub turn: Option<f64>,
    /// Degrees tilted down.
    pub tilt: Option<f64>,
    pub roll: Option<f64>,
    /// 0 keeps the camera level, 1 looks up and down with the player.
    pub follow_pitch: Option<f64>,
    /// Aim smoothing in seconds, 0 to 1.
    pub smoothing: Option<f64>,
    /// Stay on the body after the player dies.
    pub body: Option<Body>,
}

/// Sightline's named follow framings.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Framing {
    OverTheShoulder,
    HighShoulder,
    OnTheShoulder,
    BehindTheHead,
    Chase,
    InFront,
    Overhead,
}

impl Framing {
    /// In Sightline's own order.
    pub const ALL: [Self; 7] = [
        Self::OverTheShoulder,
        Self::HighShoulder,
        Self::OnTheShoulder,
        Self::BehindTheHead,
        Self::Chase,
        Self::InFront,
        Self::Overhead,
    ];
}

/// What a follow camera points at.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FollowLook {
    /// Where the player aims.
    Aim,
    /// The player.
    Player,
}

/// Where a follow camera rides after the player's death.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Body {
    /// The shot ends at the death.
    None,
    Head,
    Back,
}

/// A way out of a wall Sightline worked out and checked.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WallFix {
    /// Move the keys that sit too close to a wall away from it.
    NudgeOut,
    /// Straight lines between keys instead of a curve.
    Straighten,
    /// Add a key that lifts the camera over the obstacle.
    LiftOver,
    /// Add a key that steers the camera around it.
    GoAround,
}

/// Degrees: `pitch` positive down, `yaw` 0 along +x and 90 along +y,
/// `roll` positive banks right.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Angles {
    pub pitch: f64,
    pub yaw: f64,
    #[serde(default)]
    pub roll: f64,
}

/// A camera pose.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Pose {
    pub pos: [f64; 3],
    pub angles: Angles,
    /// Horizontal field of view in degrees (CS2's, at 4:3).
    pub fov: f64,
}

/// A camera key. On one path no two share a tick.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub tick: i64,
    pub pose: Pose,
}

/// How a path moves between its keys.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Smoothing {
    /// Straight lines (HLAE linear and sLinear); needs 2 keys.
    Linear,
    /// A smooth curve (HLAE cubic and sCubic); needs 4 keys.
    Cubic,
    /// Set per channel in Sightline; can't be set from here.
    Custom,
}

impl Smoothing {
    /// Keys a path needs before it plays with this smoothing (`None` for
    /// [`Smoothing::Custom`], which depends on its channels).
    pub fn keys_needed(self) -> Option<usize> {
        match self {
            Self::Linear => Some(2),
            Self::Cubic => Some(4),
            Self::Custom => None,
        }
    }
}

/// One reply line.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Reply {
    /// The request's id; `None` when the line couldn't be read as a
    /// request at all.
    pub id: Option<u64>,
    pub result: Outcome,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Response),
    Err(Refusal),
}

/// Why a request wasn't done. Nothing changed, except where `kind` is
/// [`RefusalKind::Internal`] and the message says it may have been done.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub kind: RefusalKind,
    /// Which refusal of that kind, in snake_case (e.g. `occupied` for a
    /// [`RefusalKind::Refused`] key on a taken tick); the kind's own name
    /// when there's nothing more to say. Stable: clients may match on it.
    pub code: String,
    /// Plain English, written by Sightline (never contains player names).
    pub message: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// The line isn't a request this protocol knows, or a value is out of
    /// range.
    BadRequest,
    /// The hello was missing or its proof wrong. The connection closes.
    Unauthorized,
    /// The hello's protocol isn't [`PROTOCOL`]. The connection closes.
    Protocol,
    /// Sightline can't do it right now (the user is editing, a dialog is
    /// open, a demo is loading, a render is running, another add-on is
    /// connected). Try again later.
    Busy,
    /// Too many requests or captures; wait a moment.
    RateLimited,
    /// No demo is loaded.
    NoDemo,
    /// A path, key or player index that doesn't exist.
    NotFound,
    /// Against the editor's rules (a taken tick, outside the demo, too few
    /// keys, …); `code` and the message say which.
    Refused,
    /// The request's [`Guard`] is missing or isn't the document as it is
    /// now. Nothing changed; ask for `status` and decide again.
    Stale,
    /// Something this version doesn't do.
    Unsupported,
    /// Sightline isn't running, or the add-on can't reach it. Only add-ons
    /// report this; Sightline never sends it.
    Offline,
    /// The add-on couldn't read or write something. Only add-ons report
    /// this; Sightline never sends it.
    Io,
    /// Something went wrong inside Sightline.
    Internal,
}

impl RefusalKind {
    pub const ALL: [Self; 13] = [
        Self::BadRequest,
        Self::Unauthorized,
        Self::Protocol,
        Self::Busy,
        Self::RateLimited,
        Self::NoDemo,
        Self::NotFound,
        Self::Refused,
        Self::Stale,
        Self::Unsupported,
        Self::Offline,
        Self::Io,
        Self::Internal,
    ];

    /// The kind's name on the wire, also the default [`Refusal::code`].
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::Unauthorized => "unauthorized",
            Self::Protocol => "protocol",
            Self::Busy => "busy",
            Self::RateLimited => "rate_limited",
            Self::NoDemo => "no_demo",
            Self::NotFound => "not_found",
            Self::Refused => "refused",
            Self::Stale => "stale",
            Self::Unsupported => "unsupported",
            Self::Offline => "offline",
            Self::Io => "io",
            Self::Internal => "internal",
        }
    }
}

impl Refusal {
    /// A refusal whose code is its kind.
    pub fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self::coded(kind, kind.as_str(), message)
    }

    /// A refusal with its own code (snake_case).
    pub fn coded(kind: RefusalKind, code: &str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code: code.to_string(),
            message: message.into(),
        }
    }

    /// What to do about it, in plain words, from its code or else its kind.
    /// Kept here so Sightline's refusals and an add-on's own read alike.
    pub fn next_step(&self) -> &'static str {
        match self.code.as_str() {
            "old_copy_runs" | "restart_needed" | "changed" | "not_installed" => {
                "Tell the user. Nothing here works until they have done that."
            }
            "not_checked" => {
                "Wait 10 seconds and ask for status. If it keeps happening, ask the user to look at this add-on in Sightline (Settings > Add-ons)."
            }
            "steer_not_allowed" => {
                "Ask the user to switch on \"Move the playhead and the camera\" for this add-on in Settings > Add-ons."
            }
            "edit_not_allowed" => {
                "Ask the user to switch on \"Change paths and shots\" for this add-on in Settings > Add-ons."
            }
            "names_off" => {
                "Call players by number and team, and paths and shots by id. If names matter, ask the user to switch on \"See player names\" for this add-on in Settings > Add-ons."
            }
            "occupied" => "Use another tick, or say to replace the key that is there.",
            "outside_draft" => "Ask for ticks inside the draft, or leave the ticks out.",
            "outside_demo" => "Use a tick between the demo's first and last tick (see status).",
            "not_alive" => "Pick a tick when that player is alive, or another player.",
            "bot" => "Pick a player who isn't a bot, or make a camera path instead.",
            "too_few_keys" => "Add keys, or use linear smoothing, which needs only 2.",
            "too_short" => "Start the shot earlier, or pick another moment.",
            "users_change" => {
                "The user changed something since. Ask them to undo it in Sightline (Ctrl+Z) if they want that."
            }
            "nothing_to_undo" | "nothing_to_redo" => "There is nothing to do.",
            "no_me" => {
                "Ask which player is the user, or ask them to right-click their name in Sightline's Match tab and choose \"This is me\"."
            }
            "no_kills" => {
                "Work from the rounds and players in status and look at ticks, or ask the user for another demo."
            }
            "no_fix" => "Review the path again and use a fix it offers.",
            "no_place" => {
                "Try another kill, give a distance, height or angle of your own, or use a follow shot."
            }
            "walls_loading" => "Send the same again in a few seconds: the map is being loaded.",
            "no_kill" => "Use a kill's tick and victim from a moment search or a review.",
            "not_impact" => {
                "Make a new impact shot of the kill, or change the path's keys one by one."
            }
            "too_much" => "Send fewer impact shots at once.",
            "audition" => {
                "Ask the user to choose Assign camera or drop the camera they are trying out in Sightline."
            }
            "not_drawn" => {
                "Ask the user to restore Sightline's window if it is minimised, then try again."
            }
            "interrupted" => {
                "Nothing was changed. Try again in a moment; if it keeps happening, wait until the user is done."
            }
            "no_guard" => "Ask for status, then send this again.",
            "playing" => "Wait until the playback stops, or ask the user to pause it.",
            "cs2_open" => {
                "Tell the user: \"Click Close CS2 at the top of Sightline's window, then tell me to go on.\" While CS2 is still starting, the button works as soon as CS2 is up. Don't try again before that. Searches, tracks and reviews (also of drafts) and pictures at the playhead work meanwhile."
            }
            "cs2_closing" => "Try again in a few seconds.",
            "cs2_picture" => {
                "Tell the user: \"Click Close CS2 at the top of Sightline's window, then tell me to go on.\" Searches, tracks and reviews (also of drafts) and pictures at the playhead work meanwhile."
            }
            "cs2_list" => {
                "Tell the user: \"Stop the list at the top of Sightline's window, then tell me to go on.\""
            }
            "cs2_shown" => {
                "Change something else meanwhile, or tell the user: \"Click Stop at the top of Sightline's window, then tell me to go on.\" While CS2 is still starting, Stop comes as soon as CS2 is up."
            }
            "too_big" => "Delete paths or shots that aren't needed any more, or ask the user to.",
            "stretch" => "Ask for a shorter stretch (from and to) or fewer players.",
            "render_size" => "Ask the user to pick another size in Sightline's Render workspace.",
            "may_have_been_done" => "Ask for status first, then decide whether to do it again.",
            "another_client" => {
                "Try again in a few seconds: the other assistant's add-on lets go when it is idle."
            }
            _ => self.kind.next_step(),
        }
    }
}

impl RefusalKind {
    /// The general advice for a refusal of this kind.
    pub fn next_step(self) -> &'static str {
        match self {
            Self::BadRequest => "Correct the value the message names and try again.",
            Self::Unauthorized | Self::Offline => {
                "Ask the user to open Sightline and to look whether this add-on is on in Settings > Add-ons."
            }
            Self::Protocol => {
                "Ask the user to update Sightline and the add-on to matching versions."
            }
            Self::Busy => "Wait until the user or Sightline has finished, then try again.",
            Self::RateLimited => "Wait a few seconds, then try again.",
            Self::NoDemo => "Ask the user to open a demo in Sightline.",
            Self::NotFound => "Ask for status and use what it lists.",
            Self::Refused => "Change the request as the message says.",
            Self::Stale => "Ask for status and decide again: the user changed the project.",
            Self::Unsupported => "Do it another way, or ask the user to do it in Sightline.",
            Self::Io | Self::Internal => {
                "Try once more. If it happens again, ask the user to restart Sightline and the add-on."
            }
        }
    }
}

/// What a request did.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Hello {
        app_version: String,
        protocol: u32,
        /// [`proof::sign`] by [`proof::Side::Server`] for the hello's nonce.
        proof: String,
        /// What this Sightline can do ([`FEATURES`]); ignore unknown ones.
        #[serde(default)]
        features: Vec<String>,
    },
    Status(Box<Status>),
    Moments(Moments),
    Track(Track),
    Review(Box<Review>),
    /// After a seek, a camera change or a view change.
    Moved(Moved),
    /// After an edit, undo or redo.
    Edited(Edited),
    Image(Image),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub app_version: String,
    pub protocol: u32,
    /// The document as this status shows it.
    pub guard: Guard,
    pub allowed: Allowed,
    /// Why Sightline takes no edits and pictures right now, if it doesn't: the
    /// user is typing, a demo is loading and so on. Not every reason for a
    /// refusal: what an open CS2 keeps waiting is in `cs2`, and pictures also
    /// wait while the demo plays (`playing`).
    pub busy: Option<String>,
    pub demo: Option<DemoInfo>,
    /// The map Sightline draws.
    pub map: MapState,
    /// Why this demo can't be recorded in CS2, if it can't (planning and
    /// pictures still work).
    pub cannot_record: Option<String>,
    pub playhead: f64,
    pub playing: bool,
    /// The round the playhead is in.
    pub round: Option<u32>,
    pub view: ViewInfo,
    /// Every player in the demo, at the playhead.
    pub players: Vec<PlayerInfo>,
    pub paths: Vec<PathInfo>,
    pub shots: Vec<ShotInfo>,
    /// The shot list as the user ordered it.
    pub list: Vec<ListRow>,
    pub selection: SelectionInfo,
    /// The project has changes that aren't saved. Only the user saves.
    pub unsaved: bool,
    /// The last step was an add-on's, so `undo` would undo it.
    pub can_undo: bool,
    pub can_redo: bool,
    /// The render's output size, whose shape pictures have.
    pub render_size: [u32; 2],
    /// Play in CS2; `None` while CS2 isn't open from Sightline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cs2: Option<Cs2Info>,
}

/// CS2 while it is open from Sightline (Play in CS2), as the bar at the top
/// of Sightline's window shows it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cs2Info {
    pub stage: Cs2Stage,
    /// The path or shot CS2 shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shows: Option<Item>,
    /// CS2 still shows the older version of it: only the user's Play again
    /// brings the new one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub older: bool,
    /// Its depth of field needs a CS2 restart, which only the user starts.
    #[serde(default, skip_serializing_if = "is_false")]
    pub restart: bool,
    /// CS2 is playing the shot list.
    #[serde(default, skip_serializing_if = "is_false")]
    pub list: bool,
    #[serde(default)]
    pub edits: Cs2Edits,
}

fn is_false(b: &bool) -> bool {
    !b
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cs2Stage {
    /// CS2 is on its way, or loads the demo.
    Starting,
    Open,
    Restarting,
    Closing,
    /// One this version doesn't know.
    #[serde(other)]
    Other,
}

/// Which edits CS2 holds back while it is open.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Cs2Edits {
    /// Every one (`cs2_open`).
    AllRefused,
    /// Those of what CS2 shows (`cs2_shown`).
    ShownRefused,
    /// One this version doesn't know.
    #[default]
    #[serde(other)]
    Other,
}

/// What the user lets this add-on do (Settings > Add-ons). Looking needs no
/// switch.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Allowed {
    /// See player names, SteamIDs, custom names and the names the user
    /// typed for paths, shots and folders.
    pub names: bool,
    /// Move the playhead and the camera.
    pub steer: bool,
    /// Change paths and shots.
    pub edit: bool,
}

/// The map in the 3D view.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum MapState {
    /// No demo, so no map.
    #[default]
    None,
    Loading,
    Ready,
    /// Not imported yet, or it didn't load: players move over a plain grid.
    Missing,
    /// One a newer Sightline has; never sent.
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DemoInfo {
    /// The map's name, e.g. `de_mirage`.
    pub map: String,
    pub tick_rate: f64,
    pub first_tick: f64,
    pub last_tick: f64,
    pub rounds: Vec<RoundInfo>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct RoundInfo {
    pub number: u32,
    pub start: f64,
    /// When freeze time ends.
    pub live: f64,
    pub end: f64,
    pub winner: Option<Team>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Team {
    T,
    Ct,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ViewInfo {
    pub show: Show,
    /// The free camera.
    pub free_camera: Pose,
    /// The camera the viewport shows now.
    pub shown: Pose,
}

/// A player at the playhead. `name` is data chosen by the player.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PlayerInfo {
    pub index: u16,
    /// `None` unless the user shares names.
    pub name: Option<String>,
    /// The project's custom name for them, if any (shared like `name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_name: Option<String>,
    /// SteamID64 as a string (it doesn't fit a JSON double); `None` for
    /// bots, and unless the user shares names.
    pub steamid: Option<String>,
    /// The user marked them "This is me".
    #[serde(default)]
    pub me: bool,
    /// A bot: it can't be a shot's player.
    #[serde(default)]
    pub bot: bool,
    pub team: Option<Team>,
    pub alive: bool,
    /// Eye position and view angles, when alive.
    pub eyes: Option<Pose>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PathInfo {
    pub id: u32,
    /// [`HIDDEN_NAME`] when the user typed it and doesn't share names.
    pub name: String,
    pub smoothing: Smoothing,
    /// Keys the smoothing needs before the path can play.
    pub keys_needed: usize,
    pub key_count: usize,
    /// First and last key's tick.
    pub range: Option<[i64; 2]>,
    /// `None` when left out (see [`Request::Status`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<Vec<Key>>,
    /// Set while the path is an impact shot; gone once its keys were
    /// changed by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<ImpactInfo>,
}

/// An impact shot's numbers in force ([`ImpactSet`] explains them).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct ImpactInfo {
    /// The kill's tick.
    pub kill: i64,
    pub victim: u16,
    pub side: Side,
    pub angle: f64,
    pub distance: f64,
    pub height: f64,
    pub fov: f64,
    pub before: f64,
    pub after: f64,
    /// It looks along the shot, not across it (little room at the sides).
    pub along: bool,
}

/// A POV shot (`follow` is `None`: the player's eyes) or a follow shot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ShotInfo {
    pub id: u32,
    /// [`HIDDEN_NAME`] when the user typed it and doesn't share names.
    pub name: String,
    /// The player's index; `None` if they aren't in this demo.
    pub player: Option<u16>,
    pub start: i64,
    pub end: i64,
    /// The ticks it may cover: the player's life, or on to their body. A
    /// status has it only with `detail`.
    pub limits: Option<[i64; 2]>,
    /// `None`: the player's own field of view.
    pub fov: Option<f64>,
    /// `None`: the project's frame rate.
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follow: Option<Follow>,
}

/// A follow shot's camera ([`FollowSet`] explains the numbers).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Follow {
    /// The framing it still matches.
    pub framing: Option<Framing>,
    pub back: f64,
    pub right: f64,
    pub up: f64,
    pub look: FollowLook,
    pub turn: f64,
    pub tilt: f64,
    pub roll: f64,
    pub follow_pitch: f64,
    pub smoothing: f64,
    pub body: Body,
}

/// A row of the shot list.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ListRow {
    Path(u32),
    Shot(u32),
    Folder { name: String, items: Vec<Item> },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct SelectionInfo {
    /// The active path.
    pub path: Option<u32>,
    /// The active key's tick.
    pub key: Option<i64>,
    /// Every selected key's tick on the active path.
    pub keys: Vec<i64>,
    /// The selected shot.
    pub shot: Option<u32>,
}

/// What a search found.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Moments {
    pub guard: Guard,
    /// How many plays fit, listed or not.
    pub matches: u32,
    pub moments: Vec<MomentInfo>,
    /// Kills that fit but belong to no listed kind of play, in time order
    /// (left out when `kinds` or `min_kills` asks for more).
    pub single_kills: Vec<KillInfo>,
    /// Several plays fit and nothing says which one is meant: show the
    /// choices to the user instead of picking.
    pub ask: Option<String>,
    /// When a weapon was asked for and never used: the ones that were.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weapons: Vec<String>,
}

/// One player's run of kills in one round.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MomentInfo {
    /// Its number, for [`Change::ShotNew`]; the same all session.
    pub moment: u32,
    pub player: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub me: bool,
    pub team: Option<Team>,
    pub round: u32,
    pub start: i64,
    pub end: i64,
    pub kinds: Vec<MomentKind>,
    /// For a clutch, how many enemies were left.
    pub clutch_against: Option<u8>,
    pub kills: Vec<KillInfo>,
    /// The kill worth an impact shot ([`Change::ImpactNew`]), on strong
    /// moments only and at most one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<ImpactHint>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImpactHint {
    /// The kill's tick.
    pub kill: i64,
    pub victim: u16,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KillInfo {
    pub tick: i64,
    pub round: Option<u32>,
    /// `None` for the world or the bomb.
    pub attacker: Option<u16>,
    pub victim: Option<u16>,
    pub weapon: String,
    pub headshot: bool,
}

/// What [`Request::Track`] read, from the demo itself.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Track {
    pub guard: Guard,
    pub from: i64,
    pub to: i64,
    /// What a row's numbers are: tick, the eyes' x, y and z, pitch, yaw (which
    /// counts on past 180 or -180 instead of jumping).
    pub columns: Vec<String>,
    /// One for each life a player has in the stretch, and another when they
    /// change sides.
    pub players: Vec<PlayerTrack>,
    /// The kills in the stretch these players made or died in.
    pub kills: Vec<KillInfo>,
    /// How far a player may be off the straight line between two rows.
    pub precision: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PlayerTrack {
    pub player: u16,
    pub team: Option<Team>,
    pub rows: Vec<[i64; 6]>,
}

/// What [`Request::Review`] measured. Positions come from the demo, the
/// camera is the one Sightline previews; see `estimated` and `not_checked`
/// for what that can't tell.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Review {
    pub guard: Guard,
    /// `None` for a draft's new path or shot, which has no number yet.
    pub item: Option<Item>,
    /// It was of a draft: nothing of it is in the project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    pub start: i64,
    pub end: i64,
    pub seconds: f64,
    pub subject: Option<u16>,
    /// How much of the item shows the subject (a follow shot or a path with
    /// a subject).
    pub subject_view: Option<Coverage>,
    /// Each kill inside the item: the subject's, or everyone's without one.
    pub kills: Vec<KillReview>,
    pub walls: Walls,
    /// Everything worth a look, worst first.
    pub issues: Vec<Issue>,
    /// Ticks worth a picture: around the kills, or spread over the item.
    pub look_at: Vec<f64>,
    pub measured: Vec<String>,
    pub estimated: Vec<String>,
    pub not_checked: Vec<String>,
    /// The map's geometry or the wall check isn't ready: ask again in a few
    /// seconds for the rest.
    pub pending: bool,
    /// The time after a kill inside the item: the impact shot's own, else
    /// the subject's death, else the last one. `None` when the item ends
    /// with the kill or shows none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_kill: Option<AfterKill>,
}

/// Whether a captured body stays in the picture after a kill.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AfterKill {
    /// The kill's tick.
    pub kill: i64,
    pub victim: u16,
    /// Where the body's place comes from.
    pub fall: Fall,
    /// The captured body at some ticks after the kill; empty without one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub at: Vec<BodyView>,
}

/// The body at one tick.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct BodyView {
    pub tick: i64,
    /// Share of the body in the picture, 0 to 1.
    pub in_frame: f64,
    /// Share of the picture's width a body lying across it would take
    /// there. Below 0.15 is small.
    pub width: f64,
    /// Share of the body behind a wall, 0 to 1; `None` when the map
    /// couldn't be checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked: Option<f64>,
}

/// Where a body's place after the kill comes from. Demos don't hold the
/// fall, and CS2 makes it up anew each time.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Fall {
    /// Captured once in CS2 by the user. In a recording the body can end up
    /// elsewhere.
    Captured,
    /// Not known.
    None,
    /// Something a newer Sightline added.
    #[serde(other)]
    Other,
}

/// How often and how large a player is in frame.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Coverage {
    /// Share of the ticks looked at with them in frame (0 to 1).
    pub in_frame: f64,
    /// Share with them in frame and nothing solid in the way; `None` when
    /// the map couldn't be checked.
    pub in_sight: Option<f64>,
    /// Their height as a share of the frame's, over the ticks in frame.
    pub height: [f64; 2],
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct KillReview {
    pub tick: i64,
    pub attacker: Option<u16>,
    pub victim: Option<u16>,
    pub weapon: String,
    /// The victim just before the kill.
    pub victim_view: Option<Seen>,
    /// The attacker then; `None` when the camera is their eyes.
    pub attacker_view: Option<Seen>,
    /// Share of the half second before the kill with the victim in frame
    /// and in sight (in frame only, when the map couldn't be checked).
    pub victim_held: Option<f64>,
}

/// A player in the camera at one tick.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Seen {
    /// Their head or chest is inside the frame.
    pub in_frame: bool,
    /// Their middle: 0,0 is the frame's top left, 1,1 its bottom right.
    /// `None` behind the camera.
    pub at: Option<[f64; 2]>,
    /// Their height as a share of the frame's.
    pub height: f64,
    /// Units from the camera to their eyes.
    pub distance: f64,
    pub sight: Sight,
}

/// Whether anything is between the camera and a player.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Sight {
    Clear,
    /// Some of head, chest and legs are behind a wall.
    Partly,
    /// All of them are behind a wall.
    Blocked,
    /// Through a smoke (as a ball around where it popped).
    Smoke,
    /// The map couldn't be checked, or a newer Sightline says something else.
    #[serde(other)]
    Unknown,
}

/// Whether the camera goes through the map.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Walls {
    pub state: WallState,
    /// What it was checked against, or why it wasn't.
    pub note: String,
    /// Fixes ready for [`Change::WallFix`] (paths only).
    pub fixes: Vec<WallFix>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WallState {
    Clear,
    /// See the issues.
    Problems,
    /// Checked at sample points only, and nothing found (follow shots).
    NothingFound,
    /// Still being worked out.
    Checking,
    /// Or a newer Sightline says something else: see the note.
    #[serde(other)]
    NotChecked,
}

/// A stretch worth fixing or at least a look.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Issue {
    pub kind: IssueKind,
    pub from: i64,
    pub to: i64,
    /// Plain English.
    pub message: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// The camera goes through a wall or glass.
    ThroughWall,
    /// A kill's victim isn't in frame, or something is in the way.
    KillNotSeen,
    /// The subject isn't in frame, or something is in the way.
    SubjectNotSeen,
    /// The camera passes so close to a wall it may cut into it.
    CloseToWall,
    /// The camera turns or jumps abruptly.
    AbruptMove,
    /// The subject is very small.
    SubjectSmall,
    /// One a newer Sightline has: see the message. Never sent.
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Moved {
    /// Unchanged by the move; here so a client stays current.
    pub guard: Guard,
    pub playhead: f64,
    pub round: Option<u32>,
    pub view: ViewInfo,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Edited {
    /// The document after the change.
    pub guard: Guard,
    /// What was done, one line per change, in plain English.
    pub done: Vec<String>,
    /// The paths and shots that are new or different, with all their keys.
    pub paths: Vec<PathInfo>,
    pub shots: Vec<ShotInfo>,
    /// Items that went.
    pub removed: Vec<Item>,
    pub selection: SelectionInfo,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Image {
    /// A PNG, base64 (standard alphabet, padded).
    pub png_base64: String,
    pub width: u32,
    pub height: u32,
    /// The document it was taken from.
    pub guard: Guard,
    /// The camera it looks through, as asked.
    pub camera: CameraSpec,
    /// It is of a draft: nothing of it is in the project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
    /// The tick of each frame, in order, also written under each when there
    /// are several. Every frame was drawn at its tick; a frame that
    /// couldn't be is refused, never shown from an older draw.
    pub ticks: Vec<f64>,
    /// What it shows, e.g. "Path 1's camera at tick 12000". It is always
    /// Sightline's own 3D recreation: the gun, sky, fog and colour grade
    /// show only in a recording, and the HUD mock-up is approximate.
    pub caption: String,
    /// Set when a frame shows a fallen body, which is always a captured one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fall: Option<Fall>,
}

impl Reply {
    pub fn ok(id: Option<u64>, response: Response) -> Self {
        Self {
            id,
            result: Outcome::Ok(response),
        }
    }

    pub fn err(id: Option<u64>, kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            id,
            result: Outcome::Err(Refusal::new(kind, message)),
        }
    }
}

impl Request {
    /// The command's name on the wire.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "hello",
            Self::Status { .. } => "status",
            Self::Moments(_) => "moments",
            Self::Track(_) => "track",
            Self::Review { .. } => "review",
            Self::Picture { .. } => "picture",
            Self::Seek { .. } => "seek",
            Self::Camera { .. } => "camera",
            Self::View { .. } => "view",
            Self::Edit { .. } => "edit",
            Self::Undo => "undo",
            Self::Redo => "redo",
        }
    }

    /// What it may change: the permission it needs, and whether it can be
    /// sent again after a broken connection. No `_` arm: a new command
    /// doesn't build until this is decided.
    pub fn access(&self) -> Access {
        match self {
            Self::Hello { .. }
            | Self::Status { .. }
            | Self::Moments(_)
            | Self::Track(_)
            | Self::Review { .. }
            | Self::Picture { .. } => Access::Read,
            Self::Seek { .. } | Self::Camera { .. } | Self::View { .. } => Access::Steer,
            Self::Edit { .. } | Self::Undo | Self::Redo => Access::Edit,
        }
    }

    /// Counts against the per-minute picture cap.
    pub fn is_picture(&self) -> bool {
        matches!(self, Self::Picture { .. })
    }

    /// Must carry the [`Guard`] it was decided on: every edit, and every
    /// request that names a path, key, shot or player. `status` never does.
    pub fn needs_guard(&self) -> bool {
        match self {
            Self::Hello { .. } | Self::Status { .. } | Self::Seek { .. } => false,
            Self::Moments(m) => m.player.is_some(),
            Self::Track(t) => t.moment.is_some() || !t.players.is_empty(),
            Self::Camera { look_at, .. } => matches!(look_at, Some(Target::Player(_))),
            Self::View { show } => *show != Show::Free,
            Self::Picture { camera, draft, .. } => {
                !matches!(camera, CameraSpec::Free) || !draft.is_empty()
            }
            // Every edit, and anything added later until it's decided.
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal a switch would lift names that switch and its page.
    #[test]
    fn refusals_name_the_switch_and_the_page() {
        for (code, name) in [
            ("steer_not_allowed", switch::STEER),
            ("edit_not_allowed", switch::EDIT),
            ("names_off", switch::NAMES),
        ] {
            let next = Refusal::coded(RefusalKind::Refused, code, "").next_step();
            assert!(next.contains(name) && next.contains(switch::PAGE), "{next}");
        }
    }

    /// What an agent passes on names the button, and never sends it into
    /// a loop of tries.
    #[test]
    fn cs2_refusals_say_what_the_user_clicks() {
        for (code, message, button) in [
            ("cs2_open", cs2::OPEN, "Close CS2"),
            ("cs2_picture", cs2::PICTURE, "Close CS2"),
            ("cs2_list", cs2::LIST, "Stop the list"),
            ("cs2_shown", cs2::SHOWN, "Stop"),
        ] {
            let r = Refusal::coded(RefusalKind::Busy, code, message);
            let next = r.next_step();
            assert_ne!(next, RefusalKind::Busy.next_step(), "{code}");
            let said = next.to_lowercase();
            assert!(said.contains("tell the user: \""), "{next}");
            assert!(next.contains(button), "{next}");
            assert!(next.contains("at the top of Sightline's window"), "{next}");
        }
        let closing = Refusal::coded(RefusalKind::Busy, "cs2_closing", cs2::CLOSING);
        assert_eq!(closing.next_step(), "Try again in a few seconds.");
    }

    /// Ids only, nothing that says "no", and what a newer Sightline adds
    /// still reads.
    #[test]
    fn cs2_in_the_status_is_short_and_can_grow() {
        let quiet = Cs2Info {
            stage: Cs2Stage::Open,
            shows: Some(Item::Path(3)),
            older: false,
            restart: false,
            list: false,
            edits: Cs2Edits::AllRefused,
        };
        let json = serde_json::to_value(quiet).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"stage": "open", "shows": {"path": 3}, "edits": "all_refused"})
        );
        assert_eq!(serde_json::from_value::<Cs2Info>(json).unwrap(), quiet);
        let all = Cs2Info {
            stage: Cs2Stage::Restarting,
            shows: Some(Item::Shot(2)),
            older: true,
            restart: true,
            list: true,
            edits: Cs2Edits::ShownRefused,
        };
        let json = serde_json::to_string(&all).unwrap();
        assert_eq!(serde_json::from_str::<Cs2Info>(&json).unwrap(), all);
        let newer: Cs2Info =
            serde_json::from_str(r#"{"stage":"asleep","edits":"some","more":1}"#).unwrap();
        assert_eq!(
            (newer.stage, newer.edits, newer.shows),
            (Cs2Stage::Other, Cs2Edits::Other, None)
        );
        let bare: Cs2Info = serde_json::from_str(r#"{"stage":"open"}"#).unwrap();
        assert_eq!(bare.edits, Cs2Edits::Other);
    }

    fn parse(line: &str) -> Result<Envelope, serde_json::Error> {
        serde_json::from_str(line)
    }

    fn req(json: &str) -> Result<Request, serde_json::Error> {
        parse(&format!(r#"{{"id":1,"req":{json}}}"#)).map(|e| e.req)
    }

    fn guard(revision: u64) -> Guard {
        Guard {
            session: "0123456789abcdef0123456789abcdef".into(),
            revision,
        }
    }

    #[test]
    fn hello_reads_with_and_without_client() {
        let r = req(r#"{"cmd":"hello","nonce":"ab","proof":"cd","protocol":2}"#).unwrap();
        assert_eq!(
            r,
            Request::Hello {
                nonce: "ab".into(),
                proof: "cd".into(),
                protocol: 2,
                client: None
            }
        );
        let r =
            req(r#"{"cmd":"hello","nonce":"ab","proof":"cd","protocol":2,"client":"x"}"#).unwrap();
        assert!(matches!(
            r,
            Request::Hello {
                client: Some(_),
                ..
            }
        ));
    }

    /// One of each command as a client would write it, with what it may
    /// change and whether it needs a guard.
    const COMMANDS: &[(&str, &str, Access, bool)] = &[
        (r#"{"cmd":"status"}"#, "status", Access::Read, false),
        (
            r#"{"cmd":"status","detail":true}"#,
            "status",
            Access::Read,
            false,
        ),
        (r#"{"cmd":"moments"}"#, "moments", Access::Read, false),
        (
            r#"{"cmd":"moments","weapon":"awp","kinds":["ace","four_kills"],"limit":5}"#,
            "moments",
            Access::Read,
            false,
        ),
        (
            r#"{"cmd":"moments","player":3}"#,
            "moments",
            Access::Read,
            true,
        ),
        (
            r#"{"cmd":"track","from":600,"to":900}"#,
            "track",
            Access::Read,
            false,
        ),
        (r#"{"cmd":"track","moment":0}"#, "track", Access::Read, true),
        (
            r#"{"cmd":"track","from":1,"to":2,"players":[3]}"#,
            "track",
            Access::Read,
            true,
        ),
        (
            r#"{"cmd":"review","item":{"shot":2}}"#,
            "review",
            Access::Read,
            true,
        ),
        (
            r#"{"cmd":"review","draft":[{"do":"shot_new","moment":0}]}"#,
            "review",
            Access::Read,
            true,
        ),
        (
            r#"{"cmd":"picture","camera":{"kind":"free"},"draft":[{"do":"path_new"}]}"#,
            "picture",
            Access::Read,
            true,
        ),
        (r#"{"cmd":"picture"}"#, "picture", Access::Read, true),
        (
            r#"{"cmd":"picture","camera":{"kind":"free"}}"#,
            "picture",
            Access::Read,
            false,
        ),
        (
            r#"{"cmd":"picture","camera":{"kind":"shot","shot":1},"frames":{"kind":"spread","count":8}}"#,
            "picture",
            Access::Read,
            true,
        ),
        (
            r#"{"cmd":"picture","camera":{"kind":"path","path":1},"frames":{"kind":"at","ticks":[1,2.5]}}"#,
            "picture",
            Access::Read,
            true,
        ),
        (r#"{"cmd":"seek","tick":5}"#, "seek", Access::Steer, false),
        (
            r#"{"cmd":"camera","fov":90}"#,
            "camera",
            Access::Steer,
            false,
        ),
        (
            r#"{"cmd":"camera","look_at":{"point":[0,0,0]}}"#,
            "camera",
            Access::Steer,
            false,
        ),
        (
            r#"{"cmd":"camera","look_at":{"player":2}}"#,
            "camera",
            Access::Steer,
            true,
        ),
        (
            r#"{"cmd":"view","show":"free"}"#,
            "view",
            Access::Steer,
            false,
        ),
        (
            r#"{"cmd":"view","show":{"shot":2}}"#,
            "view",
            Access::Steer,
            true,
        ),
        (
            r#"{"cmd":"view","show":{"player":0}}"#,
            "view",
            Access::Steer,
            true,
        ),
        (r#"{"cmd":"edit","changes":[]}"#, "edit", Access::Edit, true),
        (r#"{"cmd":"undo"}"#, "undo", Access::Edit, true),
        (r#"{"cmd":"redo"}"#, "redo", Access::Edit, true),
    ];

    #[test]
    fn commands_read_with_their_access_and_guard() {
        for (json, name, access, needs) in COMMANDS {
            let r = req(json).unwrap_or_else(|e| panic!("{json}: {e}"));
            assert_eq!(r.name(), *name, "{json}");
            assert_eq!(r.access(), *access, "{json}");
            assert_eq!(r.needs_guard(), *needs, "{json}");
        }
    }

    #[test]
    fn changes_read() {
        for change in [
            r#"{"do":"path_new"}"#,
            r#"{"do":"path_new","name":"a","smoothing":"linear","keys":[{"tick":1,"pose":{"pos":[0,0,0],"angles":{"pitch":0,"yaw":0},"fov":90}}]}"#,
            r#"{"do":"path_set","path":1,"name":"b"}"#,
            r#"{"do":"key_add","path":1}"#,
            r#"{"do":"key_set","path":1,"key":64,"tick":65}"#,
            r#"{"do":"keys_delete","path":1,"keys":[64]}"#,
            r#"{"do":"shot_new","moment":0,"follow":{"framing":"chase","back":60}}"#,
            r#"{"do":"shot_new","player":1,"start":5,"end":9}"#,
            r#"{"do":"shot_set","shot":1,"follow":{"body":"head"},"fov":80}"#,
            r#"{"do":"shot_set","shot":1,"eyes":true}"#,
            r#"{"do":"delete","item":{"path":1}}"#,
            r#"{"do":"wall_fix","path":1,"fix":"lift_over"}"#,
            r#"{"do":"impact_new","kill":5120,"victim":3}"#,
            r#"{"do":"impact_new","kill":5120,"victim":3,"name":"a","camera":{"side":"left","angle":65,"after":2}}"#,
            r#"{"do":"impact_set","path":1,"camera":{"side":"right","distance":96,"height":40,"fov":80,"before":1}}"#,
        ] {
            let json = format!(r#"{{"cmd":"edit","changes":[{change}]}}"#);
            let r = req(&json).unwrap_or_else(|e| panic!("{change}: {e}"));
            assert_eq!(r.access(), Access::Edit);
            let again = serde_json::to_string(&r).unwrap();
            assert_eq!(serde_json::from_str::<Request>(&again).unwrap(), r);
        }
    }

    #[test]
    fn unknown_fields_and_commands_are_refused() {
        for bad in [
            r#"{"cmd":"seek","tick":1,"tikc":2}"#,
            r#"{"cmd":"console","line":"quit"}"#,
            r#"{"cmd":"moments","plyer":1}"#,
            r#"{"cmd":"picture","mode":"window"}"#,
            r#"{"cmd":"picture","camera":{"kind":"key","path":1,"key":1,"x":0}}"#,
            r#"{"cmd":"edit","changes":[{"do":"save"}]}"#,
            r#"{"cmd":"edit","changes":[{"do":"path_set","path":1,"file":"x"}]}"#,
            r#"{"cmd":"edit","changes":[{"do":"shot_set","shot":1,"follow":{"bak":1}}]}"#,
            r#"{"cmd":"edit","changes":[{"do":"impact_new","kill":1}]}"#,
            r#"{"cmd":"edit","changes":[{"do":"impact_set","path":1,"camera":{"dist":1}}]}"#,
            r#"{"cmd":"edit","changes":[{"do":"impact_set","path":1,"camera":{"side":"front"}}]}"#,
            // The first protocol's commands.
            r#"{"cmd":"key_add"}"#,
            r#"{"cmd":"capture"}"#,
            r#"{"cmd":"record_movie"}"#,
        ] {
            assert!(req(bad).is_err(), "{bad}");
        }
        assert!(parse(r#"{"id":1,"req":{"cmd":"status"},"extra":1}"#).is_err());
    }

    #[test]
    fn ticks() {
        for line in [
            r#"{"cmd":"seek","tick":12000}"#,
            r#"{"cmd":"seek","tick":12000.0}"#,
        ] {
            assert_eq!(
                req(line).unwrap(),
                Request::Seek {
                    tick: Some(12000.0),
                    round: None,
                    seconds: None
                }
            );
        }
        // serde_json refuses a float that overflows f64 rather than reading
        // it as infinity. Sightline still checks every float with is_finite
        // (research §28.5 T6), in case a later serde_json differs.
        for bad in ["1e999", "-1e400", "NaN"] {
            assert!(req(&format!(r#"{{"cmd":"seek","tick":{bad}}}"#)).is_err());
        }
        // Key ticks are whole numbers.
        for bad in ["64.0", "64.5", "1e3"] {
            let j =
                format!(r#"{{"cmd":"edit","changes":[{{"do":"key_add","path":1,"tick":{bad}}}]}}"#);
            assert!(req(&j).is_err(), "{bad}");
        }
    }

    #[test]
    fn negative_or_oversized_ids_are_refused() {
        assert!(parse(r#"{"id":-1,"req":{"cmd":"status"}}"#).is_err());
        assert!(req(r#"{"cmd":"view","show":{"path":-1}}"#).is_err());
        assert!(req(r#"{"cmd":"view","show":{"player":70000}}"#).is_err());
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let deep = format!(r#"{{"id":1,"req":{}}}"#, "[".repeat(100_000));
        assert!(parse(&deep).is_err());
        let deep = format!("{}1{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn the_token_never_shows_in_debug() {
        let secret = "f".repeat(TOKEN_HEX_LEN);
        let d = Discovery {
            pid: 1,
            port: 2,
            token: Token(secret.clone()),
            protocol: PROTOCOL,
            app_version: "0".into(),
        };
        assert!(!format!("{d:?}").contains(&secret));
        // On the wire it's a plain string.
        let s = serde_json::to_string(&d).unwrap();
        assert!(s.contains(&secret));
        assert_eq!(serde_json::from_str::<Discovery>(&s).unwrap(), d);
    }

    #[test]
    fn a_newer_hello_is_read_by_the_probe() {
        let line =
            r#"{"id":9,"req":{"cmd":"hello","nonce":"ab","proof":"cd","protocol":9,"caps":["x"]}}"#;
        assert!(parse(line).is_err());
        let p: Probe = serde_json::from_str(line).unwrap();
        assert_eq!(p.id, Some(9));
        let r = p.req.unwrap();
        assert_eq!(r.cmd.as_deref(), Some("hello"));
        assert_eq!(r.protocol, Some(9));
        assert_eq!(r.nonce.as_deref(), Some("ab"));
        assert_eq!(r.proof.as_deref(), Some("cd"));
        // Wrong types and missing parts still probe, as far as they go.
        let p: Probe = serde_json::from_str(r#"{"id":3,"req":{"cmd":"seek","tick":"x"}}"#).unwrap();
        assert_eq!(p.id, Some(3));
        assert!(serde_json::from_str::<Probe>(r#"{"req":1}"#).is_err());
        assert_eq!(
            serde_json::from_str::<Probe>("{}").unwrap(),
            Probe::default()
        );
    }

    #[test]
    fn replies_round_trip() {
        let replies = [
            Reply::ok(
                Some(1),
                Response::Hello {
                    app_version: "0.1.8".into(),
                    protocol: PROTOCOL,
                    proof: "ab".into(),
                    features: FEATURES.iter().map(|f| f.to_string()).collect(),
                },
            ),
            Reply::err(None, RefusalKind::BadRequest, "not JSON"),
            Reply {
                id: Some(2),
                result: Outcome::Err(Refusal::coded(RefusalKind::Refused, "occupied", "taken")),
            },
            Reply::ok(
                Some(3),
                Response::Image(Image {
                    png_base64: "iVBORw0KGgo=".into(),
                    width: 2,
                    height: 1,
                    guard: guard(3),
                    camera: CameraSpec::Key { path: 1, key: 64 },
                    draft: true,
                    ticks: vec![64.0, 128.5],
                    caption: "free camera".into(),
                    fall: Some(Fall::Captured),
                }),
            ),
        ];
        for r in replies {
            let line = serde_json::to_string(&r).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Reply>(&line).unwrap(), r);
        }
        let line = serde_json::to_string(&Reply::err(Some(2), RefusalKind::Busy, "x")).unwrap();
        assert_eq!(
            line,
            r#"{"id":2,"result":{"err":{"kind":"busy","code":"busy","message":"x"}}}"#
        );
    }

    #[test]
    fn a_fall_a_newer_sightline_knows_still_reads() {
        let read = |s: &str| serde_json::from_str::<Fall>(s).unwrap();
        assert_eq!(read(r#""captured""#), Fall::Captured);
        assert_eq!(read(r#""none""#), Fall::None);
        assert_eq!(read(r#""from_the_demo""#), Fall::Other);
    }

    #[test]
    fn a_path_without_impact_reads_and_writes_as_before() {
        let old = r#"{"id":1,"name":"Path 1","smoothing":"linear","keys_needed":2,"key_count":0,"range":null}"#;
        let p: PathInfo = serde_json::from_str(old).unwrap();
        assert!(p.impact.is_none());
        assert_eq!(serde_json::to_string(&p).unwrap(), old);
    }

    #[test]
    fn a_hello_without_features_or_with_new_fields_still_reads() {
        let r: Response = serde_json::from_str(
            r#"{"kind":"hello","app_version":"1","protocol":2,"proof":"ab","later":[1]}"#,
        )
        .unwrap();
        assert!(matches!(r, Response::Hello { features, .. } if features.is_empty()));
    }

    #[test]
    fn kinds_from_a_newer_sightline_still_read() {
        fn read<T: serde::de::DeserializeOwned>(kind: &str) -> T {
            serde_json::from_value(kind.into()).unwrap()
        }
        assert_eq!(read::<MapState>("later"), MapState::Other);
        assert_eq!(read::<MapState>("missing"), MapState::Missing);
        assert_eq!(read::<Sight>("later"), Sight::Unknown);
        assert_eq!(read::<Sight>("unknown"), Sight::Unknown);
        assert_eq!(read::<WallState>("later"), WallState::NotChecked);
        assert_eq!(read::<WallState>("not_checked"), WallState::NotChecked);
        assert_eq!(read::<IssueKind>("later"), IssueKind::Other);
        assert_eq!(read::<IssueKind>("subject_small"), IssueKind::SubjectSmall);
    }

    #[test]
    fn a_guard_rides_on_the_envelope() {
        let e = parse(
            r#"{"id":4,"guard":{"session":"0123456789abcdef0123456789abcdef","revision":7},"req":{"cmd":"undo"}}"#,
        )
        .unwrap();
        assert_eq!(e.guard, Some(guard(7)));
        // Unknown fields, a negative revision or a missing part are refused.
        for line in [
            r#"{"id":4,"guard":{"session":"ab","revision":1,"x":0},"req":{"cmd":"undo"}}"#,
            r#"{"id":4,"guard":{"session":"ab","revision":-1},"req":{"cmd":"undo"}}"#,
            r#"{"id":4,"guard":{"session":"ab"},"req":{"cmd":"undo"}}"#,
            r#"{"id":4,"guard":{"revision":1},"req":{"cmd":"undo"}}"#,
        ] {
            assert!(parse(line).is_err(), "{line}");
        }
    }

    #[test]
    fn refusal_codes_default_to_the_kind() {
        for kind in RefusalKind::ALL {
            let wire = serde_json::to_string(&kind).unwrap();
            assert_eq!(wire, format!("\"{}\"", kind.as_str()));
            let r = Refusal::new(kind, "m");
            assert_eq!(r.code, kind.as_str());
            assert!(!r.next_step().is_empty());
        }
    }

    #[test]
    fn a_name_with_newlines_stays_one_json_string() {
        let line = serde_json::to_string(&MomentKind::FourKills).unwrap();
        assert_eq!(line, "\"four_kills\"");
        let name = "a\nb\u{202e}c\"}".to_string();
        let line = serde_json::to_string(&name).unwrap();
        assert!(!line.contains('\n'));
    }
}
