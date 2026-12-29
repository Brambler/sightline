//! A sharing add-on whose other computers are pretend ones: names the player
//! typed, in its data folder. It draws every picture itself and says that
//! they did. Written from the contract alone, with all it has to check before
//! anything may leave the PC.
//!
//! It has a copy of the example renderer's drawing code (`drawing.rs`).
//!
//! `act.json` in its data folder is for the tests: `slow` (milliseconds a
//! picture), `stop_after` (pictures, then it fails), `spoil` and `wait`
//! (frames whose picture is damaged, or never gets a record), `other_code`
//! and `sick`. `here` and `ways` (by a computer's id) are how this PC and the
//! others draw, which is "plain" without them, or null for "not known yet".

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

#[path = "../drawing.rs"]
mod drawing;
use drawing::{picture, sha256, sum};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(data) = std::env::var_os("SIGHTLINE_ADDON_DATA").map(PathBuf::from) else {
        return ExitCode::from(2);
    };
    match args[..] {
        ["setup", what @ ("list" | "undo")] | ["setup", "do", what @ "add"] => setup(&data, what),
        ["share", "look"] => look(&data),
        ["share", "draw", request] => draw(&data, Path::new(request)),
        _ => ExitCode::from(2),
    }
}

fn read(file: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// Written beside its place and renamed, so nobody reads half.
fn write_whole(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = file.with_extension("part");
    fs::write(&part, bytes)?;
    // A reader that has the file open makes this fail for a moment.
    for _ in 0..50 {
        if fs::rename(&part, file).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::rename(&part, file)
}

/// The names of the pretend computers. A computer's id is its place here.
fn computers(data: &Path) -> Vec<String> {
    let all = read(&data.join("computers.json")).unwrap_or_default();
    let all = all.as_array().cloned().unwrap_or_default();
    all.iter()
        .filter_map(|n| Some(n.as_str()?.to_owned()))
        .collect()
}

/// How a computer draws, by its id. A real one finds that out when the player
/// presses its button in the setup, and keeps it.
fn way(act: &Value, id: &str) -> Value {
    let its = match id {
        "this-pc" => act.get("here"),
        _ => act["ways"].get(id),
    };
    its.cloned().unwrap_or("plain".into())
}

fn setup(data: &Path, what: &str) -> ExitCode {
    let file = data.join("computers.json");
    let mut all = computers(data);
    let mut error = None;
    match what {
        "add" => {
            let mut line = String::new();
            let read = std::io::stdin().take(1024).read_to_string(&mut line);
            match line.trim() {
                name if read.is_err() || name.is_empty() => error = Some("Type a name first."),
                _ if all.len() == 8 => error = Some("Eight computers are the most."),
                name => {
                    all.push(name.to_owned());
                    if write_whole(&file, json!(all).to_string().as_bytes()).is_err() {
                        error = Some("The computer couldn't be saved.");
                    }
                }
            }
        }
        "undo" => {
            all.clear();
            let _ = fs::remove_file(&file);
        }
        _ => {}
    }
    let detail = match all.len() {
        0 => "None yet".into(),
        _ => all.join(", "),
    };
    let row = json!({"id": "add", "label": "Pretend computers", "state": if all.is_empty() { "todo" } else { "ok" },
        "detail": detail, "blocks": false, "action": "Add", "ask": "Its name"});
    println!(
        "{}",
        json!({"format": "sightline-setup", "rows": [row], "registered": [], "error": error})
    );
    ExitCode::SUCCESS
}

fn look(data: &Path) -> ExitCode {
    let act = read(&data.join("act.json")).unwrap_or_default();
    if act["sick"] == true {
        eprintln!("The list of your computers can't be read.");
        return ExitCode::FAILURE;
    }
    let all: Vec<Value> = computers(data)
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let id = n.to_string();
            json!({"id": id, "name": name, "state": "ready", "text": "", "way": way(&act, &id)})
        })
        .collect();
    println!(
        "{}",
        json!({"format": "sightline-share-computers", "version": 2, "here": way(&act, "this-pc"),
            "computers": all})
    );
    ExitCode::SUCCESS
}

/// What a request asks for.
struct Asked {
    job: PathBuf,
    job_sha256: String,
    files: Value,
    drawing: String,
    way: String,
    out: PathBuf,
    frames: Vec<u64>,
    /// Ids and names of those that draw, `this-pc` first.
    on: Vec<(String, String)>,
}

/// Every part of the request, or `None` if there is anything in it this
/// program doesn't know.
fn understand(r: &Value, data: &Path) -> Option<Asked> {
    let known = [
        "format",
        "request",
        "job",
        "job_sha256",
        "files",
        "drawing",
        "way",
        "out",
        "frames",
        "on",
    ];
    let only = |v: &Value, known: &[&str]| {
        v.as_object()
            .is_some_and(|o| o.keys().all(|k| known.contains(&k.as_str())))
    };
    if !only(r, &known)
        || r["format"] != "sightline-share-request"
        || r["request"] != 2
        || !only(&r["on"], &["this_pc", "computers"])
    {
        return None;
    }
    let text = |k: &str| Some(r[k].as_str()?.to_owned());
    let names = computers(data);
    let mut on = Vec::new();
    if r["on"]["this_pc"].as_bool()? {
        on.push(("this-pc".into(), "This PC".into()));
    }
    for id in r["on"]["computers"].as_array()? {
        let id = id.as_str()?;
        // One that was removed meanwhile is left out.
        if let Some(name) = id.parse::<usize>().ok().and_then(|n| names.get(n)) {
            on.push((id.to_owned(), name.clone()));
        }
    }
    let frames = r["frames"].as_array()?.iter().map(Value::as_u64);
    Some(Asked {
        job: text("job")?.into(),
        job_sha256: text("job_sha256")?,
        files: r["files"].clone(),
        drawing: text("drawing")?,
        way: text("way")?,
        out: text("out")?.into(),
        frames: frames.collect::<Option<_>>()?,
        on,
    })
}

/// `status.json`, and what goes into it.
struct Status {
    file: PathBuf,
    run: String,
    of: usize,
    done: usize,
    on: Vec<(String, String)>,
}

impl Status {
    fn say(&self, state: &str, text: &str) {
        let at = SystemTime::now().duration_since(UNIX_EPOCH);
        let its = if state == "drawing" {
            "drawing"
        } else {
            "finished"
        };
        let computers: Vec<Value> = self
            .on
            .iter()
            .enumerate()
            .map(|(n, (id, name))| {
                let share = (self.done + self.on.len() - 1 - n) / self.on.len();
                json!({"id": id, "name": name, "state": its, "text": "", "done": share, "seconds": null})
            })
            .collect();
        let doc = json!({"format": "sightline-share-status", "version": 1, "run": self.run,
            "at": at.map_or(0.0, |d| d.as_secs_f64()), "state": state, "text": text, "done": self.done,
            "of": self.of, "left": null, "finish_here": false, "computers": computers});
        let _ = write_whole(&self.file, doc.to_string().as_bytes());
    }
}

fn draw(data: &Path, request: &Path) -> ExitCode {
    let Some(asked) = read(request).and_then(|r| understand(&r, data)) else {
        return ExitCode::from(2);
    };
    let mut status = Status {
        file: asked.out.join("status.json"),
        run: std::env::var("SIGHTLINE_ADDON_RUN").unwrap_or_default(),
        of: asked.frames.len(),
        done: 0,
        on: asked.on.clone(),
    };
    // They were for an earlier run.
    for old in ["cancel", "finish-here"] {
        let _ = fs::remove_file(asked.out.join(old));
    }
    let act = read(&data.join("act.json")).unwrap_or_default();
    let result = check(&asked, &act).and_then(|scene| {
        status.say("drawing", "");
        pictures(&asked, &act, &scene, &mut status)
    });
    let (state, text, code) = match result {
        Ok(true) => ("done", String::new(), ExitCode::SUCCESS),
        Ok(false) => ("cancelled", String::new(), ExitCode::SUCCESS),
        Err(why) => ("failed", why, ExitCode::FAILURE),
    };
    status.say(state, &text);
    let _ = fs::remove_file(asked.out.join("cancel"));
    code
}

/// All that has to be right before anybody is connected to. Returns the
/// scene's values and the job's `frames_id`.
fn check(asked: &Asked, act: &Value) -> Result<(Value, String), String> {
    if asked.on.is_empty() {
        return Err("None of the picked computers is connected any more.".into());
    }
    // One clip, one way. Sightline never asks for anything else.
    let other = asked.on.iter().find(|(id, _)| way(act, id) != asked.way);
    if let Some((_, name)) = other {
        return Err(format!("{name} draws in another way. Nothing was sent."));
    }
    let job = fs::read(asked.job.join("job.json")).map_err(|e| e.to_string())?;
    let doc: Value = serde_json::from_slice(&job).map_err(|e| e.to_string())?;
    let sorted = |v: &Value| {
        let mut all: Vec<String> = v
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        all.sort();
        all
    };
    if sha256(&job) != asked.job_sha256 || sorted(&doc["inputs"]) != sorted(&asked.files) {
        return Err("The job isn't the one it should be. Nothing was sent.".into());
    }
    if doc["way"] != asked.way.as_str() {
        return Err("The job is for another way to draw. Nothing was sent.".into());
    }
    if act["other_code"] == true || asked.drawing != sum() {
        return Err("Example render on and the renderer don't fit together. Update both.".into());
    }
    // Only these would be sent, each from the bytes that were just checked.
    let mut scene = None;
    for f in asked.files.as_array().into_iter().flatten() {
        let path = f["path"].as_str().unwrap_or_default();
        let bytes = fs::read(asked.job.join(path)).map_err(|e| e.to_string())?;
        if f["sha256"] != sha256(&bytes).as_str() || f["size"] != bytes.len() {
            return Err("The job was changed. Nothing was sent.".into());
        }
        if f["path"] == doc["scene"] {
            scene = serde_json::from_slice::<Value>(&bytes).ok();
        }
    }
    let scene = scene.ok_or("The scene can't be read.")?;
    let id = doc["frames_id"].as_str().unwrap_or_default().to_owned();
    Ok((scene["values"].clone(), id))
}

/// Draw what isn't there yet. False when it was cancelled.
fn pictures(
    asked: &Asked,
    act: &Value,
    (values, frames_id): &(Value, String),
    status: &mut Status,
) -> Result<bool, String> {
    let png = picture(values).ok_or("The scene can't be drawn.")?;
    let (frames, records) = (asked.out.join("frames"), asked.out.join("records"));
    for dir in [&frames, &records] {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let is = |k: &str, f: u64| act[k].as_array().is_some_and(|a| a.contains(&json!(f)));
    let mut waits = 0;
    for &f in &asked.frames {
        if asked.out.join("cancel").exists() {
            return Ok(false);
        }
        if act["stop_after"] == status.done {
            return Err("The other computers went away.".into());
        }
        let (file, record) = (
            frames.join(format!("{f:06}.png")),
            records.join(format!("{f:06}.json")),
        );
        if !record.is_file() {
            std::thread::sleep(Duration::from_millis(act["slow"].as_u64().unwrap_or(0)));
            write_whole(&file, &png).map_err(|e| e.to_string())?;
            if is("wait", f) {
                // A real one compares it with another computer's first.
                waits += 1;
            } else {
                let sum = if is("spoil", f) {
                    sha256(b"")
                } else {
                    sha256(&png)
                };
                let doc = json!({"frame": f, "sha256": sum, "frames_id": frames_id,
                    "drawing": asked.drawing, "way": asked.way, "drawn_with": sha256(asked.drawing.as_bytes())});
                write_whole(&record, doc.to_string().as_bytes()).map_err(|e| e.to_string())?;
            }
        }
        status.done += 1;
        status.say("drawing", "");
    }
    match waits {
        0 => Ok(true),
        n => Err(format!(
            "{n} pictures wait to be compared. Pick All to use them."
        )),
    }
}
