//! A renderer add-on that writes one small picture per frame, a PNG it makes
//! itself (<https://www.w3.org/TR/png-3/>), so it needs nothing. Written from
//! docs/addons.md, with one of everything a renderer can have.
//!
//! Its setup row asks the player to press Start once, which it remembers in
//! its data folder. `SIGHTLINE_EXAMPLE_SLOW` (milliseconds a frame) is for
//! the tests.
//!
//! What it draws from is `scene.blend`, a stand-in for a real scene: the
//! values as text. Other computers can draw from it too (`pack`, `collect`).
//! It is made from `base.json`, which stands for what a real renderer
//! prepares once for a shot (`anew`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

#[path = "../drawing.rs"]
mod drawing;
use drawing::{picture, sha256, sum};

const ID: &str = "example-renderer";
const VERSION: &str = "0.1.0";
/// The way this PC draws. Pictures drawn in another way look different, or so
/// this example pretends, and are never in one version with these.
const HERE: &str = "plain";
const GUIDE: &str = "Each folder in `versions` is one try at the shot in `shot`, with its \
                     pictures in `frames`.\n";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["setup", what] => setup(what, ""),
        ["setup", "do", row] => setup("do", row),
        ["render", "run", request] => run(Path::new(request)),
        ["render", "action", id, folder, version, ref more @ ..] => {
            action(id, Path::new(folder), version, more)
        }
        ["window", folder] => {
            window(Path::new(folder));
            ExitCode::SUCCESS
        }
        _ => ExitCode::from(2),
    }
}

fn setup(what: &str, row: &str) -> ExitCode {
    let Some(data) = std::env::var_os("SIGHTLINE_ADDON_DATA").map(PathBuf::from) else {
        return ExitCode::from(2);
    };
    let file = data.join("ready.txt");
    match (what, row) {
        ("list", _) => {}
        ("do", "ready") => drop(fs::write(&file, "yes")),
        ("undo", _) => drop(fs::remove_file(&file)),
        _ => return ExitCode::from(2),
    }
    let row = if file.is_file() {
        json!({"id": "ready", "label": "Picture maker", "state": "ok", "detail": "Ready to render"})
    } else {
        json!({"id": "ready", "label": "Picture maker", "state": "todo", "detail": "Not started yet", "action": "Start"})
    };
    println!(
        "{}",
        json!({"format": "sightline-setup", "rows": [row], "registered": []})
    );
    ExitCode::SUCCESS
}

/// Written beside its place and renamed, so Sightline never reads half.
fn write_whole(file: &Path, v: &Value) -> std::io::Result<()> {
    let part = file.with_extension("part");
    fs::write(&part, v.to_string())?;
    // A reader that has the file open makes this fail for a moment.
    for _ in 0..50 {
        if fs::rename(&part, file).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::rename(&part, file)
}

fn read(file: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// `{group: {setting: value}}`, with a value for every setting.
type Values = BTreeMap<String, BTreeMap<String, Value>>;

/// What a version is made with, in its `made.json`. It holds the values
/// themselves, so the version can be finished after a look was removed.
struct Look {
    values: Values,
    /// For the receipt: `{kind: {id, label}}`.
    names: Value,
}

/// What a request asks for.
struct Asked {
    folder: PathBuf,
    task: Task,
    /// Prepare the shot again.
    anew: bool,
}

enum Task {
    Make(Look),
    Preview(Look),
    /// As that version was made.
    Finish(String),
    /// A job for other computers: of a new version, or of one that is there.
    Pack {
        of: Result<String, Look>,
        into: PathBuf,
        way: String,
    },
    /// Pictures that came back.
    Collect {
        version: String,
        from: PathBuf,
    },
}

impl Task {
    /// The look of a new version.
    fn look(&self) -> Option<&Look> {
        match self {
            Task::Make(look) | Task::Preview(look) | Task::Pack { of: Err(look), .. } => Some(look),
            _ => None,
        }
    }

    /// The version it goes on with.
    fn version(&self) -> Option<&String> {
        match self {
            Task::Finish(v) | Task::Pack { of: Ok(v), .. } | Task::Collect { version: v, .. } => {
                Some(v)
            }
            _ => None,
        }
    }
}

/// One worker per folder, however it was started: whoever holds this file.
fn take(folder: &Path) -> Option<fs::File> {
    let lock = fs::File::create(folder.join("working")).ok()?;
    lock.try_lock().ok().map(|()| lock)
}

fn only(v: &Value, known: &[&str]) -> bool {
    v.is_null()
        || v.as_object()
            .is_some_and(|o| o.keys().all(|k| known.contains(&k.as_str())))
}

/// Every part of the request, or `None` if there is anything in it this
/// program doesn't know: an option must never be left out without a word.
fn understand(r: &Value) -> Option<Asked> {
    let known = [
        "format", "request", "task", "folder", "look", "quality", "settings", "paths", "anew",
    ];
    if !(r.is_object() && only(r, &known))
        || r["format"] != "sightline-render-request"
        || r["request"] != 1
        || !only(&r["paths"], &["game", "models", "source2viewer"])
    {
        return None;
    }
    let empty = |v: &Value| v.is_null() || v.as_object().is_some_and(|o| o.is_empty());
    let unasked = empty(&r["look"]) && empty(&r["settings"]) && r["quality"].is_null();
    let full = |v: &Value| Some(PathBuf::from(v.as_str()?)).filter(|p| p.is_absolute());
    let task = match &r["task"] {
        Value::String(t) if t == "make" => Task::Make(look(r)?),
        Value::String(t) if t == "preview" => Task::Preview(look(r)?),
        t if t.is_object() && only(t, &["finish"]) && only(&t["finish"], &["version"]) => {
            unasked.then_some(())?;
            Task::Finish(plain(t["finish"]["version"].as_str()?)?)
        }
        t if t.is_object()
            && only(t, &["pack"])
            && only(&t["pack"], &["version", "into", "way"]) =>
        {
            let of = match &t["pack"]["version"] {
                Value::Null => Err(look(r)?),
                v => {
                    unasked.then_some(())?;
                    Ok(plain(v.as_str()?)?)
                }
            };
            let into = full(&t["pack"]["into"])?;
            let way = t["pack"]["way"].as_str()?.to_owned();
            Task::Pack { of, into, way }
        }
        t if t.is_object()
            && only(t, &["collect"])
            && only(&t["collect"], &["version", "from"]) =>
        {
            unasked.then_some(())?;
            Task::Collect {
                version: plain(t["collect"]["version"].as_str()?)?,
                from: full(&t["collect"]["from"])?,
            }
        }
        _ => return None,
    };
    let anew = match &r["anew"] {
        Value::Null => false,
        // Only a new version can be prepared again.
        Value::Bool(true) if task.look().is_some() => true,
        _ => return None,
    };
    let folder = PathBuf::from(r["folder"].as_str()?);
    folder.is_absolute().then_some(Asked { folder, task, anew })
}

/// What is made once from the shot, for all of its versions.
const BASE: &str = "base.json";

/// What a version is drawn from, in its folder. It has this name in every
/// add-on whose scenes can go to other computers.
const BLEND: &str = "scene.blend";

fn defaults(settings: &Value) -> Option<Values> {
    let mut values = Values::new();
    for g in settings["groups"].as_array()? {
        for s in g["settings"].as_array()? {
            let group = values.entry(g["id"].as_str()?.into()).or_default();
            group.insert(s["id"].as_str()?.into(), s["default"].clone());
        }
    }
    Some(values)
}

/// What a version says it was made with. Its folder can come from somebody
/// else, so its values are checked like a request's.
fn made_with(made: &Value) -> Option<Value> {
    let settings = read(&shipped()?.join("settings.json"))?;
    let mut values = defaults(&settings)?;
    put(&settings, &mut values, &made["values"])?;
    Some(json!({"values": values, "names": made["names"]}))
}

/// The values a request asks for: the player's own, else the quality's, else
/// the preset's, else the default.
fn look(r: &Value) -> Option<Look> {
    let settings = read(&shipped()?.join("settings.json"))?;
    let mut values = defaults(&settings)?;
    let mut names = json!({});
    let kinds = settings["kinds"].as_array()?;
    let kinds: Vec<_> = kinds.iter().filter_map(|k| k["id"].as_str()).collect();
    if !only(&r["look"], &kinds) {
        return None;
    }
    for kind in kinds {
        let Some(id) = r["look"].get(kind) else {
            continue;
        };
        let id = plain(id.as_str()?)?;
        let p = preset(kind, &id)?;
        names[kind] = json!({"id": id, "label": p["label"]});
        put(&settings, &mut values, &p["settings"])?;
    }
    if !r["quality"].is_null() {
        let all = settings["qualities"].as_array()?;
        let q = all.iter().find(|q| q["id"] == r["quality"])?;
        put(&settings, &mut values, &q["settings"])?;
    }
    if !r["settings"].is_null() {
        put(&settings, &mut values, &r["settings"])?;
    }
    Some(Look { values, names })
}

/// Put `from` over `values`, if all of it fits.
fn put(settings: &Value, values: &mut Values, from: &Value) -> Option<()> {
    for (g, all) in from.as_object()? {
        for (id, v) in all.as_object()? {
            let groups = settings["groups"].as_array()?;
            let group = groups.iter().find(|x| x["id"] == g.as_str())?;
            let all = group["settings"].as_array()?;
            let s = all.iter().find(|x| x["id"] == id.as_str())?;
            fits(s, v).then_some(())?;
            values.get_mut(g)?.insert(id.clone(), v.clone());
        }
    }
    Some(())
}

/// Whether a setting can have this value. The same rule as Sightline's.
fn fits(s: &Value, v: &Value) -> bool {
    let between = |v: &Value| {
        let (Some(n), Some(min), Some(max)) = (v.as_f64(), s["min"].as_f64(), s["max"].as_f64())
        else {
            return false;
        };
        (min..=max).contains(&n)
    };
    match s["type"].as_str() {
        Some("number") => between(v),
        Some("int") => between(v) && v.as_f64().is_some_and(|n| n.fract() == 0.0),
        Some("bool") => v.is_boolean(),
        Some("choice") => {
            let all = s["options"].as_array();
            v.is_string() && all.is_some_and(|all| all.iter().any(|o| o[0] == *v))
        }
        Some("colour") => v.as_array().is_some_and(|c| {
            let part = |x: &Value| x.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x));
            c.len() == 3 && c.iter().all(part)
        }),
        _ => false,
    }
}

/// A name that stays in its folder.
fn plain(name: &str) -> Option<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    (!name.is_empty() && name.chars().all(ok)).then(|| name.to_owned())
}

/// The program's own folder.
fn shipped() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

/// A preset that came with the program, or one of the player's own.
fn preset(kind: &str, id: &str) -> Option<Value> {
    let own = std::env::var_os("SIGHTLINE_ADDON_DATA").map(PathBuf::from);
    let file = format!("presets/{kind}/{id}.json");
    let places = [shipped(), own];
    places
        .into_iter()
        .flatten()
        .find_map(|d| read(&d.join(&file)))
}

/// The two buttons for a finished version.
fn action(id: &str, folder: &Path, version: &str, more: &[&str]) -> ExitCode {
    let Some(version) = plain(version) else {
        return ExitCode::from(2);
    };
    let Some(_busy) = take(folder) else {
        return ExitCode::from(5);
    };
    let dir = folder.join("versions").join(version);
    let done = match (id, more) {
        ("note", []) => fs::write(dir.join("note.txt"), "Looked at.").map_err(|e| e.to_string()),
        ("save", [name, id, into]) => {
            let parts = (
                name.strip_prefix("--name="),
                id.strip_prefix("--id="),
                into.strip_prefix("--into="),
            );
            let (Some(name), Some(id), Some(into)) = parts else {
                return ExitCode::from(2);
            };
            save(&dir, name, id, Path::new(into))
        }
        _ => return ExitCode::from(2),
    };
    let (status, message, code) = match done {
        Ok(()) => ("done", String::new(), ExitCode::SUCCESS),
        Err(e) => ("failed", e, ExitCode::FAILURE),
    };
    let run = std::env::var("SIGHTLINE_ADDON_RUN").unwrap_or_default();
    let p = json!({"status": status, "message": message, "run": run});
    let _ = write_whole(&folder.join("progress.json"), &p);
    if folder.join("open-a-window").is_file() {
        // For the tests: something opened for the player. As the very last
        // step. This program should end now, and the test wants one that
        // doesn't. It also hands its handles on, which stable Rust can't
        // leave out: the render folder stays taken until the window closes.
        // A real one shouldn't (docs/addons.md).
        let me = std::env::current_exe().map(Command::new);
        let opened = me.and_then(|mut c| {
            c.arg("window").arg(folder).stdin(Stdio::null());
            c.spawn()
        });
        if opened.is_ok() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    code
}

/// Stands for a program with the player's work in it: it says that it is open
/// and, when asked to close, that it did.
fn window(folder: &Path) {
    let _ = fs::write(folder.join("window-open"), "");
    for _ in 0..600 {
        if folder.join("window-close").is_file() {
            let _ = fs::write(folder.join("window-closed"), "");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Make a look of the player's from a version: a tint, the frame that goes
/// with it, and a file of its own. Only into `into`, and the names are the
/// ones Sightline gave.
fn save(dir: &Path, name: &str, id: &str, into: &Path) -> Result<(), String> {
    let made = read(&dir.join("made.json")).ok_or("This version has no look to save.")?;
    let v = &made["values"]["picture"];
    let frame = format!("{id}-frame");
    let file = format!("{id}.txt");
    let tint = json!({"label": name, "about": "Saved from a version.", "with": {"frame": frame}, "file": file,
        "settings": {"picture": {"grey": v["grey"], "colour": v["colour"], "pattern": v["pattern"]}}});
    let border =
        json!({"label": name, "made_for": id, "settings": {"picture": {"border": v["border"]}}});
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(into.join("tint"))?;
        fs::create_dir_all(into.join("frame"))?;
        fs::write(into.join("tint").join(&file), "Belongs to this look.")?;
        write_whole(&into.join(format!("frame/{frame}.json")), &border)?;
        write_whole(&into.join(format!("tint/{id}.json")), &tint)
    };
    write().map_err(|e| e.to_string())
}

fn run(request: &Path) -> ExitCode {
    let Some(asked) = read(request).as_ref().and_then(understand) else {
        return ExitCode::from(2);
    };
    let folder = asked.folder.clone();
    let Some(_busy) = take(&folder) else {
        return ExitCode::from(5);
    };
    // Sightline knows its run's progress by this.
    let id = std::env::var("SIGHTLINE_ADDON_RUN").unwrap_or_default();
    let _ = fs::remove_file(folder.join("cancel"));
    let mut progress = json!({"status": "working", "step": "Reading the shot", "message": "", "run": id,
                              "done": 0, "total": 0});
    let say = |p: &Value| write_whole(&folder.join("progress.json"), p);
    let _ = say(&progress);
    let result = prepare(&asked).and_then(|()| render(&asked, &mut progress, &say));
    let (status, message, code) = match result {
        Ok(Some(words)) => ("done", words, ExitCode::SUCCESS),
        Ok(None) => ("cancelled", "Stopped.".into(), ExitCode::SUCCESS),
        Err(e) => ("failed", e, ExitCode::FAILURE),
    };
    progress["status"] = status.into();
    progress["message"] = message.into();
    let _ = say(&progress);
    let _ = fs::remove_file(folder.join("cancel"));
    code
}

/// A version on the disk.
struct Version<'a> {
    dir: PathBuf,
    of: u64,
    names: &'a Value,
    /// The finished frames, also those from before.
    there: BTreeSet<u64>,
}

impl Version<'_> {
    fn frame(f: u64) -> String {
        format!("frames/{f:05}.png")
    }

    /// Only for one that other computers drew: with what.
    fn record(f: u64) -> String {
        format!("records/{f:05}.json")
    }

    /// The way its pictures are drawn. It has one from its first picture on.
    fn way(&self) -> String {
        let way = read(&self.dir.join("way.json"));
        let way = way.as_ref().and_then(|w| w["way"].as_str());
        way.unwrap_or(HERE).to_owned()
    }

    /// Whether `task` can go on with this version, which takes the way that
    /// is wanted now if it has no picture yet.
    fn settle_way(&self, task: &Task) -> Result<(), String> {
        let wanted = match task {
            Task::Pack { way, .. } => way,
            Task::Collect { .. } => return Ok(()),
            // Only the clip is made then.
            _ if self.there.len() as u64 == self.of => return Ok(()),
            _ => HERE,
        };
        if self.there.is_empty() {
            let way = json!({"way": wanted});
            return write_whole(&self.dir.join("way.json"), &way).map_err(|e| e.to_string());
        }
        match self.way() == wanted {
            true => Ok(()),
            false => Err(
                "This version was begun on another kind of computer. Go on with it \
                          there, or make a new version."
                    .into(),
            ),
        }
    }

    /// Say what is there now.
    fn receipt(&self, status: &str) -> Result<(), String> {
        let mut r = json!({"format": "sightline-render-receipt", "version": 2, "status": status,
            "producer": {"id": ID, "version": VERSION}, "frames": {"done": self.there.len(), "of": self.of},
            "look": self.names});
        if self.dir.join(BLEND).is_file() {
            // Whole, or not there at all.
            r["scene"] = BLEND.into();
        }
        if let Some(f) = self.there.last() {
            r["picture"] = Self::frame(*f).into();
        }
        write_whole(&self.dir.join("receipt.json"), &r).map_err(|e| e.to_string())
    }
}

/// Make what all versions of the shot share, if it isn't there or is wanted
/// again.
fn prepare(asked: &Asked) -> Result<(), String> {
    let base = asked.folder.join(BASE);
    let made = read(&base).and_then(|b| b["made"].as_u64());
    if made.is_none() || asked.anew {
        // Which time it is stands for what would be different now.
        let new = json!({"made": made.unwrap_or(0) + 1});
        write_whole(&base, &new).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// What it did, or `None` when it was asked to stop.
fn render(
    asked: &Asked,
    progress: &mut Value,
    say: &dyn Fn(&Value) -> std::io::Result<()>,
) -> Result<Option<String>, String> {
    let Asked { folder, task, .. } = asked;
    let shot = read(&folder.join("shot/shot.json")).ok_or("There is no shot in the folder.")?;
    if shot["format"] != "sightline-shot" || shot["version"] != 1 {
        return Err("This shot needs a newer Example renderer.".into());
    }
    let of = shot["time"]["frames"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("The shot has no frames.")?;
    let camera = fs::read_to_string(folder.join("shot/camera.csv")).map_err(|e| e.to_string())?;
    if camera.lines().count() as u64 != of + 1 {
        return Err("The camera doesn't have one line for each frame.".into());
    }
    // For an assistant, or whoever opens the folder. Not over the player's own.
    let guide = folder.join("START_HERE.md");
    if !guide.exists() {
        fs::write(guide, GUIDE).map_err(|e| e.to_string())?;
    }
    let version = task.version().cloned().unwrap_or_else(|| next(folder));
    let dir = folder.join("versions").join(&version);
    let made = match task.look() {
        Some(look) => {
            fs::create_dir_all(dir.join("frames")).map_err(|e| e.to_string())?;
            let made = json!({"values": look.values, "names": look.names});
            write_whole(&dir.join("made.json"), &made).map_err(|e| e.to_string())?;
            made
        }
        None => read(&dir.join("made.json"))
            .and_then(|made| made_with(&made))
            .ok_or(format!(
                "Version {version} doesn't say what it was made with."
            ))?,
    };
    if !dir.join(BLEND).is_file() {
        let base = read(&folder.join(BASE)).unwrap_or_default();
        let scene = json!({"values": made["values"], "frames": of, "base": base["made"]});
        write_whole(&dir.join(BLEND), &scene).map_err(|e| e.to_string())?;
    }
    let there = |f: &u64| dir.join(Version::frame(*f)).is_file();
    let mut v = Version {
        there: (1..=of).filter(there).collect(),
        dir,
        of,
        names: &made["names"],
    };
    v.settle_way(task)?;
    // From here on it can be finished, whatever happens.
    let done = read(&v.dir.join("receipt.json")).is_some_and(|r| r["status"] == "done");
    if !(done && matches!(task, Task::Collect { .. })) {
        v.receipt("partial")?;
    }
    progress["version"] = version.clone().into();
    match task {
        Task::Pack { into, .. } => return pack(&v, &shot, &made["values"], into).map(Some),
        // It has its clip already.
        Task::Collect { .. } if done => return Ok(Some(String::new())),
        Task::Collect { from, .. } => return collect(&mut v, &made["values"], from).map(Some),
        _ => {}
    }
    let quick = matches!(task, Task::Preview(_));
    let which: Vec<u64> = (1..=of).filter(|f| !quick || [1, of].contains(f)).collect();
    let slow = std::env::var("SIGHTLINE_EXAMPLE_SLOW")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let png = picture(&made["values"]).ok_or("The version's settings can't be read.")?;
    let check = made["values"]["quality"]["check"] == true;
    progress["step"] = "Rendering".into();
    progress["total"] = which.len().into();
    let mut done = 0;
    for &f in &which {
        if folder.join("cancel").exists() {
            break;
        }
        let name = Version::frame(f);
        let file = v.dir.join(&name);
        if !v.there.contains(&f) {
            // Whole or not at all: a frame that is there counts as done.
            let part = v.dir.join("frames/part");
            fs::write(&part, &png).map_err(|e| e.to_string())?;
            if check && fs::read(&part).ok().as_ref() != Some(&png) {
                return Err(format!("Frame {f} couldn't be written."));
            }
            fs::rename(&part, &file).map_err(|e| e.to_string())?;
            v.there.insert(f);
            std::thread::sleep(Duration::from_millis(slow));
        }
        done += 1;
        if done % 100 == 0 {
            v.receipt("partial")?;
        }
        progress["done"] = done.into();
        progress["latest"] = format!("versions/{version}/{name}").into();
        let _ = say(progress);
    }
    let whole = done == which.len() as u64;
    v.receipt(match (whole, quick) {
        (false, _) => "partial",
        (true, true) => "preview",
        (true, false) => "done",
    })?;
    Ok(whole.then(|| format!("Wrote {done} frames.")))
}

/// Stands for everything a version's pictures depend on.
fn frames_id(v: &Version) -> Result<String, String> {
    let mut all = fs::read(v.dir.join(BLEND)).map_err(|e| e.to_string())?;
    all.extend(v.way().as_bytes());
    Ok(sha256(&all))
}

/// The size of the pictures these values give.
fn size_of(values: &Value) -> Option<[u64; 2]> {
    let n = values["quality"]["size"].as_u64()?;
    Some([16 * n, 9 * n])
}

/// The frames that are missing, or were drawn by other computers with other
/// code than today's.
fn missing(v: &Version) -> Vec<u64> {
    let old = |f: &u64| {
        read(&v.dir.join(Version::record(*f))).is_some_and(|r| r["drawing"] != sum().as_str())
    };
    (1..=v.of)
        .filter(|f| !v.there.contains(f) || old(f))
        .collect()
}

/// A job for other computers: the scene and the one picture beside it.
fn pack(v: &Version, shot: &Value, values: &Value, into: &Path) -> Result<String, String> {
    let number = v
        .dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let number = number.split('-').next().unwrap_or_default();
    let scene = format!("inputs/versions/{number}/{BLEND}");
    let wall = "inputs/base/wall.png";
    let (id, way) = (frames_id(v)?, v.way());
    let write = || -> std::io::Result<()> {
        let job = into.join("job");
        for p in [&scene, wall] {
            fs::create_dir_all(job.join(p).parent().unwrap_or(&job))?;
        }
        fs::copy(v.dir.join(BLEND), job.join(&scene))?;
        fs::write(job.join(wall), picture(values).unwrap_or_default())?;
        let mut inputs = Vec::new();
        for p in [&scene, wall] {
            let bytes = fs::read(job.join(p))?;
            inputs.push(json!({"path": p, "size": bytes.len(), "sha256": sha256(&bytes)}));
        }
        let all: Vec<u64> = (1..=v.of).collect();
        // The same bytes each time, or pictures from before aren't found.
        let doc = json!({"format": "sightline-render-job", "version": 2, "blender": "5.3.1",
            "engine": "cycles", "way": way, "scene": scene, "frames_id": id, "frames": all,
            "fps": shot["time"]["fps"], "size": size_of(values), "inputs": inputs});
        fs::write(job.join("job.json"), doc.to_string())?;
        let packed = json!({"format": "sightline-share-packed", "version": 2, "drawing": sum(),
            "way": way, "missing": missing(v)});
        fs::write(into.join("packed.json"), packed.to_string())
    };
    write().map_err(|e| e.to_string())?;
    Ok("Packed.".into())
}

/// Take in the pictures that fit. They come from other computers, so each is
/// checked like any foreign file.
fn collect(v: &mut Version, values: &Value, from: &Path) -> Result<String, String> {
    let (id, drawing) = (frames_id(v)?, sum());
    let [w, h] = size_of(values).ok_or("The version's settings can't be read.")?;
    let head = [
        &b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR"[..],
        &(w as u32).to_be_bytes(),
        &(h as u32).to_be_bytes(),
    ]
    .concat();
    fs::create_dir_all(v.dir.join("records")).map_err(|e| e.to_string())?;
    let (mut taken, mut left) = (0, 0);
    for f in 1..=v.of {
        let Some(record) = read(&from.join(format!("records/{f:06}.json"))) else {
            continue;
        };
        let png = fs::read(from.join(format!("frames/{f:06}.png"))).map_err(|e| e.to_string())?;
        let fits = record["frame"] == f
            && record["frames_id"] == id.as_str()
            && record["drawing"] == drawing.as_str()
            && record["way"] == v.way().as_str()
            && record["sha256"] == sha256(&png).as_str()
            && png.starts_with(&head)
            && missing(v).contains(&f);
        if !fits {
            left += 1;
            continue;
        }
        // Never two kinds of such pictures in one version.
        for old in 1..=v.of {
            let its = v.dir.join(Version::record(old));
            if read(&its).is_some_and(|r| r["drawn_with"] != record["drawn_with"]) {
                fs::remove_file(v.dir.join(Version::frame(old))).map_err(|e| e.to_string())?;
                fs::remove_file(its).map_err(|e| e.to_string())?;
                v.there.remove(&old);
            }
        }
        let write = || -> std::io::Result<()> {
            // Without a record it would count as drawn here.
            write_whole(&v.dir.join(Version::record(f)), &record)?;
            let part = v.dir.join("frames/part");
            fs::write(&part, &png)?;
            fs::rename(&part, v.dir.join(Version::frame(f)))
        };
        write().map_err(|e| e.to_string())?;
        v.there.insert(f);
        taken += 1;
    }
    // Never "done": the clip isn't made yet.
    v.receipt("partial")?;
    Ok(match left {
        0 => format!("Took in {taken} pictures."),
        n => format!("Took in {taken} pictures, and {n} didn't fit."),
    })
}

/// `001-example`, `002-example`, …
fn next(folder: &Path) -> String {
    let n = (1..).find(|n| !folder.join(format!("versions/{n:03}-example")).exists());
    format!("{:03}-example", n.unwrap_or(1))
}
