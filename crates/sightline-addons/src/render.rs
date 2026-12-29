//! The renderer socket, version 1: how Sightline asks an add-on to render a
//! shot, follows it and reads what came out. `docs/addons.md` has the
//! written contract; `fixtures/addons/` has samples both sides test against.
//!
//! Everything but the start goes through files in the render folder, so the
//! add-on's standard output is never read and the folder can be worked on
//! elsewhere.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::fetch::CANCELLED;
use crate::install::{Addons, Held, Installed, unique};
use crate::look::{Picked, limit};
use crate::manifest::{Action, Renderer};
use crate::read::{self, Cant};
use crate::run::{Rules, end, work};
use crate::text::{check_id, check_path, clean};

pub const PROGRESS: &str = "progress.json";
pub const CANCEL: &str = "cancel";
pub const RECEIPT: &str = "receipt.json";
/// Open for as long as a run is at work in the folder. The program gets it as
/// its standard input, opened so that nobody else can open it: Windows
/// closes it when the program ends, and not when Sightline does.
pub(crate) const LOCK: &str = "sightline.lock";
pub(crate) const BUSY_WORDS: &str = "Another render is working in this folder.";
const REQUEST_FORMAT: &str = "sightline-render-request";
const RECEIPT_FORMAT: &str = "sightline-render-receipt";
/// The receipt this Sightline reads. (Version 1 was a renderer's own
/// before there was a contract.)
const RECEIPT_VERSION: u32 = 2;
/// The exit code for "another program is working in this folder".
pub const BUSY: i32 = 5;
pub(crate) const MAX_JSON: u64 = 1024 * 1024;

/// What the program is asked, in a file of its own for each run
/// (`request-….json`). The add-on refuses a field it doesn't know: a newer or
/// misspelt option must never be left out without a word.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub format: String,
    pub request: u32,
    pub task: Task,
    /// The render folder; `shot\` is in it.
    pub folder: PathBuf,
    /// One preset per kind: `{"tint": "sunset"}`.
    #[serde(default)]
    pub look: BTreeMap<String, String>,
    #[serde(default)]
    pub quality: Option<String>,
    /// What differs from the presets: `{group: {setting: value}}`.
    #[serde(default)]
    pub settings: BTreeMap<String, BTreeMap<String, Value>>,
    #[serde(default)]
    pub paths: Paths,
    /// Make the shot's scene again from the start, for a new version. Older
    /// versions stay as they are. Only ever sent to an add-on that
    /// [can](Renderer::prepares_again).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anew: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Task {
    /// A new version of the shot, rendered whole.
    Make,
    /// A new version, only a few quick frames of it.
    Preview,
    /// The frames an existing version still lacks.
    Finish { version: String },
    /// Copy what other computers need to draw a version into `into`. `None`
    /// makes a new version first ([`crate::share`]).
    Pack {
        version: Option<String>,
        into: PathBuf,
        /// The way it will be drawn ([`crate::share::On::way`]).
        way: String,
    },
    /// Take the pictures in `from`, which came back, into a version.
    Collect { version: String, from: PathBuf },
}

impl Task {
    /// The version it is for, if that is there already.
    pub fn version(&self) -> Option<&str> {
        match self {
            Task::Make | Task::Preview => None,
            Task::Finish { version } | Task::Collect { version, .. } => Some(version),
            Task::Pack { version, .. } => version.as_deref(),
        }
    }
}

/// Where things are on this PC, when Sightline knows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Paths {
    /// CS2's `game\csgo`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<PathBuf>,
    /// Sightline's exported player models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<PathBuf>,
    /// Source2Viewer-CLI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source2viewer: Option<PathBuf>,
}

impl Paths {
    /// Those that `r` asked for, and nothing else about this PC. Always full
    /// paths: the settings may hold one that starts at Sightline's folder,
    /// and the add-on runs in another.
    fn only(&self, r: &Renderer) -> Result<Paths> {
        let of = |name: &str, path: &Option<PathBuf>, what: &str| match path {
            _ if !r.needs(name) => Ok(None),
            None => bail!("{} needs {what}.", r.label),
            Some(p) => std::path::absolute(p)
                .map(Some)
                .with_context(|| format!("the path of {what}")),
        };
        Ok(Paths {
            game: of("game", &self.game, "CS2")?,
            models: of("models", &self.models, "Sightline's player models")?,
            source2viewer: of("source2viewer", &self.source2viewer, "Source2Viewer-CLI")?,
        })
    }
}

impl Request {
    pub fn new(folder: &Path, task: Task) -> Request {
        Request {
            format: REQUEST_FORMAT.into(),
            request: 1,
            task,
            folder: folder.to_path_buf(),
            look: BTreeMap::new(),
            quality: None,
            settings: BTreeMap::new(),
            paths: Paths::default(),
            anew: false,
        }
    }
}

/// `progress.json`. Unknown fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Progress {
    /// `working`, `done`, `failed` or `cancelled`.
    pub status: String,
    pub step: String,
    pub message: String,
    /// The id this run was given; with another one the file is another
    /// run's.
    pub run: String,
    /// Frames.
    pub done: u64,
    pub total: u64,
    pub seconds_left: Option<f64>,
    /// The newest finished picture, inside the render folder.
    pub latest: Option<String>,
    /// The version's folder name, once it has one.
    pub version: Option<String>,
}

impl Progress {
    fn read(folder: &Path) -> Option<Progress> {
        let mut p: Progress =
            serde_json::from_slice(&read::small(&folder.join(PROGRESS), MAX_JSON).ok()?).ok()?;
        p.step = clean(&p.step, 80);
        p.message = clean(&p.message, 300);
        p.done = p.done.min(p.total);
        p.seconds_left = p.seconds_left.filter(|s| s.is_finite() && *s >= 0.0);
        p.latest = p.latest.filter(|l| check_path(l).is_ok());
        p.version = p.version.filter(|v| version_ok(v));
        Some(p)
    }
}

/// A version's folder name is one plain name.
pub(crate) fn version_ok(v: &str) -> bool {
    !v.contains('/') && check_path(v).is_ok()
}

/// `versions\<version>\receipt.json`: what a version holds. The one place
/// Sightline learns that from; it never counts files.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Receipt {
    format: String,
    /// The receipt's own version.
    version: u32,
    pub status: Outcome,
    pub producer: Producer,
    pub frames: Frames,
    /// The picture that shows it best, inside the version's folder.
    #[serde(default)]
    pub picture: Option<String>,
    #[serde(default)]
    pub clip: Option<String>,
    /// [`SCENE`], once that file is written whole. Anything else says
    /// nothing.
    #[serde(default, deserialize_with = "scene")]
    pub scene: bool,
    /// Only for the screen.
    #[serde(skip)]
    pub about: About,
}

/// The file a version is drawn from, in the version's folder.
pub const SCENE: &str = "scene.blend";

fn scene<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(Value::deserialize(d)?.as_str() == Some(SCENE))
}

/// What a receipt says about its version for the player to read. Text that is
/// too long is cut and what doesn't fit is left out: none of it makes a
/// finished render unreadable.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub name: String,
    pub by: String,
    pub note: String,
    /// The presets it was made with, by kind.
    pub look: BTreeMap<String, Picked>,
    /// The actions that fit it now; `None` means all of them.
    pub actions: Option<BTreeSet<String>>,
}

impl About {
    fn read(v: &Value) -> About {
        let text = |v: &Value, max| clean(v.as_str().unwrap_or_default(), max);
        let look = v["look"].as_object().into_iter().flatten();
        let look = look.filter_map(|(kind, p)| {
            check_id("a kind", kind).ok()?;
            let id = text(&p["id"], limit::PRESET_ID);
            let label = text(&p["label"], limit::LABEL);
            (!id.is_empty()).then(|| (kind.clone(), Picked { id, label }))
        });
        let actions = v["actions"].as_array().map(|a| {
            let ids = a.iter().filter_map(Value::as_str);
            let ids = ids.filter(|id| check_id("an action", id).is_ok());
            ids.take(20).map(str::to_owned).collect()
        });
        About {
            name: text(&v["name"], 60),
            by: text(&v["by"], 40),
            note: text(&v["note"], 300),
            look: look.take(limit::KINDS).collect(),
            actions,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// Every frame.
    Done,
    /// Some of them; `finish` makes the rest.
    Partial,
    /// Only quick frames to look at.
    Preview,
}

/// The add-on that made it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Producer {
    pub id: String,
    pub version: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct Frames {
    pub done: u64,
    pub of: u64,
}

impl Receipt {
    pub fn parse(bytes: &[u8]) -> Result<Receipt> {
        #[derive(Deserialize)]
        struct Head {
            format: String,
            version: u32,
        }
        let head: Head = serde_json::from_slice(bytes).context("reading the receipt")?;
        ensure!(
            head.format == RECEIPT_FORMAT,
            "that isn't a render's receipt"
        );
        ensure!(
            head.version == RECEIPT_VERSION,
            "receipt version {}, not {RECEIPT_VERSION}",
            head.version
        );
        let all: Value = serde_json::from_slice(bytes).context("reading the receipt")?;
        let mut r: Receipt = serde_json::from_slice(bytes).context("reading the receipt")?;
        r.about = About::read(&all);
        r.producer.id = clean(&r.producer.id, 40);
        r.producer.version = clean(&r.producer.version, 20);
        ensure!(
            r.frames.done <= r.frames.of,
            "the receipt has more frames than the shot"
        );
        ensure!(
            (r.status == Outcome::Done) <= (r.frames.done == r.frames.of),
            "the receipt says done, with frames missing"
        );
        for p in [&r.picture, &r.clip].into_iter().flatten() {
            check_path(p)?;
        }
        Ok(r)
    }
}

/// The receipt of one version of a render.
pub fn receipt(folder: &Path, version: &str) -> Result<Receipt> {
    let bytes = version_dir(folder, version)
        .and_then(|dir| read::small(&dir.join(RECEIPT), MAX_JSON))
        .map_err(|e| anyhow!("its receipt: {}", e.why()))?;
    Receipt::parse(&bytes)
}

/// The folder of a version, if nothing below the render folder is a link.
pub(crate) fn version_dir(folder: &Path, version: &str) -> Result<PathBuf, Cant> {
    if !version_ok(version) {
        return Err(Cant::Bad("that isn't a version's name".into()));
    }
    read::below(&read::below(folder, "versions")?, version)
}

/// An add-on's program at work in a render folder.
#[derive(Debug)]
pub struct Run {
    child: Child,
    folder: PathBuf,
    id: String,
    request: Option<PathBuf>,
    cancel: bool,
    /// The folder stays this run's until [`Run::poll`] has read how it ended:
    /// the next one writes over `progress.json`.
    lock: Option<File>,
    /// The add-on's files stay where they are until then too.
    turn: Option<Held>,
    pub progress: Progress,
}

/// Start `request`, which is written to a file of its own in its folder: a
/// program that somebody else started there may still go by another one.
pub fn start(a: &Addons, i: &Installed, rules: &Rules, request: &Request) -> Result<Run> {
    ensure!(
        i.manifest.has("renderer"),
        "{} doesn't render.",
        i.manifest.name
    );
    ensure!(
        request.folder.is_absolute(),
        "the render folder has to be a full path"
    );
    let needs = i.manifest.renderer.as_ref().context("no renderer")?;
    if let Task::Pack { into: dir, .. } | Task::Collect { from: dir, .. } = &request.task {
        ensure!(
            needs.shares() && rules.sockets.has("share", 2),
            "{} can't hand a render to other computers.",
            i.manifest.name
        );
        ensure!(dir.is_absolute(), "the job's folder has to be a full path");
    }
    ensure!(
        !request.anew || needs.prepares_again() && request.task.version().is_none(),
        "that can't be prepared again"
    );
    if let Some(version) = request.task.version() {
        ensure!(version_ok(version), "that isn't a version's name");
        ensure!(
            request.look.is_empty() && request.quality.is_none() && request.settings.is_empty(),
            "a version is finished as it was made"
        );
    }
    let request = &Request {
        paths: request.paths.only(needs)?,
        ..request.clone()
    };
    let id = unique("run");
    let name = id.replacen("run", "request", 1) + ".json";
    let file = request.folder.join(name);
    let args = [OsStr::new("render"), OsStr::new("run"), file.as_os_str()];
    let run = Run::new(a, i, rules, &args, &request.folder, id, || {
        fs::write(&file, serde_json::to_vec_pretty(request)?)
            .with_context(|| format!("writing {}", file.display()))
    });
    match run {
        Ok(run) => Ok(Run {
            request: Some(file),
            ..run
        }),
        Err(e) => {
            let _ = fs::remove_file(file);
            Err(e)
        }
    }
}

/// Run one of the manifest's `actions` on a version. It may report through
/// `progress.json` as a render does.
pub fn action(
    a: &Addons,
    i: &Installed,
    rules: &Rules,
    id: &str,
    folder: &Path,
    version: &str,
) -> Result<Run> {
    ensure!(
        find_action(i, id)?.makes.is_none(),
        "That action makes a look, which needs a name."
    );
    act(a, i, rules, id, folder, version, &[])
}

/// The manifest's action `id`.
pub(crate) fn find_action<'a>(i: &'a Installed, id: &str) -> Result<&'a Action> {
    let mut all = i.manifest.renderer.iter().flat_map(|r| &r.actions);
    all.find(|x| x.id == id)
        .with_context(|| format!("{} has no such action.", i.manifest.name))
}

/// Start an action, with `more` behind its usual arguments.
pub(crate) fn act(
    a: &Addons,
    i: &Installed,
    rules: &Rules,
    id: &str,
    folder: &Path,
    version: &str,
    more: &[&OsStr],
) -> Result<Run> {
    ensure!(version_ok(version), "that isn't a version's name");
    let mut args = vec![
        OsStr::new("render"),
        OsStr::new("action"),
        OsStr::new(id),
        folder.as_os_str(),
        OsStr::new(version),
    ];
    args.extend(more);
    Run::new(a, i, rules, &args, folder, unique("run"), || Ok(()))
}

/// Open the folder's [`LOCK`], or say that a run is at work in it.
fn take_folder(folder: &Path) -> Result<File> {
    alone(&folder.join(LOCK))?.context(BUSY_WORDS)
}

/// Open `file`, made if it isn't there, so that nobody else can open it.
/// `None`: somebody has it open.
pub(crate) fn alone(file: &Path) -> Result<Option<File>> {
    let mut o = File::options();
    o.create(true).truncate(false).read(true).write(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
    // A virus scanner may look at it for a moment.
    let mut tries = 0;
    loop {
        match o.open(file) {
            // ERROR_SHARING_VIOLATION
            Err(e) if e.raw_os_error() == Some(32) => {
                if tries == 10 {
                    return Ok(None);
                }
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => {
                let other = other.with_context(|| format!("opening {}", file.display()));
                return other.map(Some);
            }
        }
    }
}

impl Run {
    fn new(
        a: &Addons,
        i: &Installed,
        rules: &Rules,
        args: &[&OsStr],
        folder: &Path,
        id: String,
        prepare: impl FnOnce() -> Result<()>,
    ) -> Result<Run> {
        let turn = a.run_turn(&i.key)?;
        let lock = take_folder(folder)?;
        // Another handle on the same opened file; it is free again once both
        // are closed.
        let ours = lock.try_clone().context("keeping the render folder")?;
        Ok(Run {
            child: work(rules, a, i, args, folder, &id, || {
                prepare()?;
                Ok(Stdio::from(lock))
            })?,
            folder: folder.to_path_buf(),
            id,
            request: None,
            cancel: false,
            lock: Some(ours),
            turn: Some(turn),
            progress: Progress::default(),
        })
    }

    /// What it calls itself in `progress.json` ([`RUN_VAR`]).
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Ask it to stop. It is cancelled once [`Run::poll`] says so: the
    /// program has ended by itself. Finished frames stay.
    pub fn cancel(&mut self) {
        self.cancel = true;
    }

    /// How it stands: `None` while it works, else how it ended. Call it a
    /// few times a second.
    pub fn poll(&mut self) -> Option<Result<String>> {
        // First the exit, then the file: what is read after the program
        // ended is its last word.
        let exit = self.child.try_wait();
        if let Some(p) = Progress::read(&self.folder).filter(|p| p.run == self.id) {
            self.progress = p;
        }
        match exit {
            Ok(None) => {
                // Only once it is working, because it clears an old `cancel`
                // as it starts; and again if that was this one.
                let file = self.folder.join(CANCEL);
                if self.cancel && self.progress.status == "working" && !file.exists() {
                    // Never through a link somebody left there.
                    let _ = fs::File::create_new(file);
                }
                None
            }
            Ok(Some(status)) => {
                // It may have ended just as it was asked again. Before the
                // lock goes: afterwards the folder may be another run's.
                if self.cancel {
                    let _ = fs::remove_file(self.folder.join(CANCEL));
                }
                self.lock = None;
                self.turn = None;
                if let Some(request) = self.request.take() {
                    let _ = fs::remove_file(request);
                }
                Some(ended(&self.progress, status.code()))
            }
            Err(e) => Some(Err(e).context("following the add-on")),
        }
    }

    /// End it now, for one that doesn't stop when asked, with everything it
    /// started. But once it says that it is done, only the program itself: a
    /// window it opened for the player may hold unsaved work.
    pub fn force(&mut self) {
        let now = Progress::read(&self.folder).filter(|p| p.run == self.id);
        if now.as_ref().unwrap_or(&self.progress).status == "done" {
            let _ = self.child.kill();
            let _ = self.child.wait();
        } else {
            end(&mut self.child);
        }
    }
}

/// What an add-on itself says went wrong. It is for the player, with the
/// add-on's name before it, and not for the log: it can hold a player's name.
#[derive(Debug)]
pub struct Said(pub String);

impl fmt::Display for Said {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Said {}

/// What a program that has ended means. `status` counts; the exit code is
/// for one that never wrote its own `progress.json`. Except [`BUSY`]: then
/// what is there is another program's.
pub(crate) fn ended(p: &Progress, code: Option<i32>) -> Result<String> {
    match (p.status.as_str(), code) {
        (_, Some(BUSY)) => bail!(BUSY_WORDS),
        ("done", _) => Ok(p.message.clone()),
        ("cancelled", _) => bail!(CANCELLED),
        ("failed", _) if p.message.is_empty() => bail!("The render failed."),
        ("failed", _) => Err(Said(p.message.clone()).into()),
        ("working", _) => bail!("The add-on stopped before it was done."),
        (_, Some(0)) => Ok(String::new()),
        (_, code) => bail!(
            "The add-on closed before it began{}.",
            code.map_or(String::new(), |c| format!(" (code {c})"))
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receipt_is_the_only_word_on_what_is_done() {
        let r = |status: &str, done: u64, more: &str| {
            Receipt::parse(
                format!(
                    r#"{{"format":"sightline-render-receipt","version":2,"status":"{status}","new":1,
                    "producer":{{"id":"x","version":"1.0"}},"frames":{{"done":{done},"of":4}}{more}}}"#
                )
                .as_bytes(),
            )
        };
        assert_eq!(r("done", 4, "").unwrap().status, Outcome::Done);
        assert_eq!(
            r("partial", 2, r#","picture":"frames/0002.exr""#)
                .unwrap()
                .frames,
            Frames { done: 2, of: 4 }
        );
        assert!(r("done", 3, "").is_err());
        assert!(r("partial", 5, "").is_err());
        assert!(r("cooking", 1, "").is_err());
        assert!(r("done", 4, r#","clip":"../../x.mp4""#).is_err());
        assert!(r("done", 4, r#","picture":"C:/x.png""#).is_err());
        assert!(
            Receipt::parse(br#"{"format":"sightline-render-receipt","version":1,"status":"done"}"#)
                .is_err()
        );
    }

    #[test]
    fn what_a_receipt_says_is_cut_and_never_stops_it() {
        let of = |more: &str| {
            let doc = format!(
                r#"{{"format":"sightline-render-receipt","version":2,"status":"partial",
                "producer":{{"id":"x","version":"1.0"}},"frames":{{"done":0,"of":4}}{more}}}"#
            );
            Receipt::parse(doc.as_bytes()).unwrap().about
        };
        assert_eq!(of(""), About::default());
        assert_eq!(
            of(r#","name":5,"by":["a"],"note":{},"look":[1],"actions":"all""#),
            About::default()
        );
        let long = "n".repeat(500);
        let a = of(&format!(
            r#","name":"{long}","by":"a\u202eb","note":"{long}","look":{{"mood":{{"id":"night","label":"{long}"}},
            "../x":{{"id":"a"}},"camera":{{"label":"no id"}},"material":7}},"actions":["edit","../x",3]"#
        ));
        assert_eq!(a.name.chars().count(), 61);
        assert_eq!((a.by.as_str(), a.note.chars().count()), ("ab", 301));
        assert_eq!(a.look.keys().collect::<Vec<_>>(), ["mood"]);
        assert_eq!(a.look["mood"].label.chars().count(), 41);
        assert_eq!(a.actions, Some(["edit".to_owned()].into()));
        assert_eq!(of(r#","actions":[]"#).actions, Some(BTreeSet::new()));
    }

    #[test]
    fn how_a_run_ended() {
        let p = |s: &str| Progress {
            status: s.into(),
            message: "Words.".into(),
            ..Progress::default()
        };
        let said = |s: &str, c| ended(&p(s), c).map_err(|e| e.to_string());
        assert_eq!(said("done", Some(1)), Ok("Words.".into()));
        assert_eq!(said("cancelled", Some(0)), Err(CANCELLED.into()));
        assert_eq!(said("failed", Some(0)), Err("Words.".into()));
        assert!(said("", Some(5)).unwrap_err().contains("Another render"));
        assert!(said("working", Some(0)).is_err());
        assert!(said("", Some(3)).unwrap_err().contains("code 3"));
    }

    #[test]
    fn paths_in_a_request_are_full_ones() {
        let r: Renderer = serde_json::from_str(
            r#"{"label":"X","settings":"settings.json","paths":["models","game"]}"#,
        )
        .unwrap();
        // As a player may write them in `sightline.local.ron`.
        let typed = Paths {
            game: Some("C:/Steam/game/csgo".into()),
            models: Some("models".into()),
            source2viewer: Some("tools/cli.exe".into()),
        };
        let sent = typed.only(&r).unwrap();
        let here = std::env::current_dir().unwrap();
        assert_eq!(sent.models, Some(here.join("models")));
        assert_eq!(sent.game, Some(r"C:\Steam\game\csgo".into()));
        assert_eq!(sent.source2viewer, None);
        let none = Paths {
            models: None,
            ..typed
        };
        assert!(none.only(&r).is_err());
    }

    #[test]
    fn a_request_with_an_unknown_field_is_refused() {
        let r = Request::new(
            Path::new("C:/r"),
            Task::Finish {
                version: "001-a".into(),
            },
        );
        let mut v = serde_json::to_value(&r).unwrap();
        assert_eq!(serde_json::from_value::<Request>(v.clone()).unwrap(), r);
        v["qualty"] = "best".into();
        assert!(serde_json::from_value::<Request>(v).is_err());
    }
}
