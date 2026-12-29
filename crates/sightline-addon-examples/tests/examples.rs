//! Both examples packed, installed, set up, used, updated and removed for
//! real, in folders of the test's own. Nothing here touches Sightline's own
//! folders or another program's settings: the "other app" the live example
//! registers with is a file in its own data folder.
#![cfg(windows)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::Result;
use ring::{digest, hmac};
use serde_json::{Value, json};
use sightline_addons::catalog::{Catalog, Release};
use sightline_addons::fetch::CANCELLED;
use sightline_addons::github::StandIn;
use sightline_addons::install::{Addons, Done, Installed, Origin, Package, Problem, Staged};
use sightline_addons::key::{Key, Repo};
use sightline_addons::look::{Choice, Looks, Type};
use sightline_addons::manifest::{OFFERED, SOCKETS};
use sightline_addons::render::{self, Outcome, Progress, Receipt, Request, Run, Task};
use sightline_addons::renders;
use sightline_addons::run::Rules;
use sightline_addons::setup::{self, Outside, Reply, RowState, Stuck, Typed};
use sightline_addons::share::{self, Draw, Follow, On, Site, Step, Where};

const HERE: &str = env!("CARGO_MANIFEST_DIR");

struct TestDir(PathBuf);

impl TestDir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!(
            "sightline-addon-examples-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        // A program that just ended can hold its file for a moment.
        for _ in 0..50 {
            if fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn fixtures() -> PathBuf {
    Path::new(HERE).join("../../fixtures/addons")
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

struct World {
    dir: TestDir,
    versions: BTreeMap<&'static str, Vec<Value>>,
    stopped: Value,
}

const NAMES: [(&str, &str); 3] = [
    ("example-renderer", env!("CARGO_BIN_EXE_example-renderer")),
    ("example-live", env!("CARGO_BIN_EXE_example-live")),
    ("example-share", env!("CARGO_BIN_EXE_example-share")),
];

impl World {
    fn new(name: &str) -> World {
        let mut w = World {
            dir: TestDir::new(name),
            versions: BTreeMap::new(),
            stopped: json!([]),
        };
        for (id, _) in NAMES {
            w.pack(id, "0.1.0");
        }
        w
    }

    /// Pack an example with Windows' `tar`, as docs/addons.md says to.
    fn pack(&mut self, id: &'static str, version: &str) {
        let build = self.dir.0.join(format!("build-{id}-{version}"));
        copy(&Path::new(HERE).join(id), &build);
        let exe = NAMES.iter().find(|n| n.0 == id).unwrap().1;
        fs::copy(exe, build.join(format!("{id}.exe"))).unwrap();
        let mut m: Value =
            serde_json::from_slice(&fs::read(build.join("addon.json")).unwrap()).unwrap();
        m["version"] = version.into();
        fs::write(build.join("addon.json"), m.to_string()).unwrap();
        let file = format!("{id}-{version}.sightline-addon.zip");
        let mut names: Vec<_> = fs::read_dir(&build)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        names.sort();
        let tar = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/tar.exe");
        let zip = self.dir.0.join(&file);
        let ok = Command::new(tar)
            .current_dir(&build)
            .args(["-a", "-c", "-f"])
            .arg(&zip)
            .args(names)
            .status();
        assert!(ok.unwrap().success());
        let bytes = fs::read(&zip).unwrap();
        let sha: String = digest::digest(&digest::SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.versions.entry(id).or_default().push(
            json!({"version": version, "package": file, "size": bytes.len(),
            "sha256": sha, "uses": m["uses"], "asks": m["live"].get("asks").unwrap_or(&json!([]))}),
        );
    }

    fn catalog(&self) -> Catalog {
        Catalog::parse(self.list().to_string().as_bytes(), &self.dir.0).unwrap()
    }

    /// The list, as its file holds it.
    fn list(&self) -> Value {
        let entry = |id: &str| {
            let m = fs::read(Path::new(HERE).join(id).join("addon.json")).unwrap();
            let m: Value = serde_json::from_slice(&m).unwrap();
            json!({"id": id, "name": m["name"], "publisher": m["publisher"], "about": m["about"], "versions": self.versions[id]})
        };
        json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "stopped": self.stopped,
            "addons": NAMES.map(|(id, _)| entry(id))})
    }

    fn addons(&self) -> Addons {
        Addons::new(self.dir.0.join("addons"), None)
    }

    fn stage(&self, id: &str) -> Result<Staged> {
        let c = self.catalog();
        let e = c.entry(id).unwrap();
        let best: &Release = c.pick(e, &SOCKETS).best.unwrap();
        let web = StandIn(PathBuf::new());
        self.addons().stage(
            &Package::listed(&c, e, best)?,
            &c,
            &SOCKETS,
            &web,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
    }

    fn install(&self, id: &str) -> Done {
        self.stage(id).unwrap().commit(&self.catalog()).unwrap()
    }

    /// A render folder with the sample shot.
    fn shot(&self, name: &str) -> PathBuf {
        let folder = self.dir.0.join(name);
        copy(&fixtures().join("shot"), &folder.join("shot"));
        folder
    }
}

fn key(id: &str) -> Key {
    Key::listed(id).unwrap()
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "{what} took too long");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn finish(run: &mut Run) -> Result<String> {
    until("the render", || run.poll())
}

#[test]
fn the_renderer_from_install_to_removal() {
    let mut w = World::new("renderer");
    let a = w.addons();
    let i: Installed = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };

    // Set up: a row with a button, then without.
    let row = |r: &Reply| (r.rows[0].state, r.rows[0].action.clone());
    assert_eq!(
        row(&setup::list(&a, &i, &rules).unwrap()),
        (RowState::Todo, Some("Start".into()))
    );
    assert_eq!(
        row(&setup::act(&a, &i, &rules, "ready").unwrap()),
        (RowState::Ok, None)
    );
    assert_eq!(
        row(&setup::list(&a, &i, &rules).unwrap()),
        (RowState::Ok, None)
    );
    assert!(
        a.check(&i.key).is_ok(),
        "using it changes nothing in its folder"
    );

    // Render.
    let folder = w.shot("render");
    let mut request = Request::new(&folder, Task::Make);
    request.look.insert("tint".into(), "dark".into());
    request.quality = Some("good".into());
    let mut run = render::start(&a, &i, &rules, &request).unwrap();
    assert_eq!(finish(&mut run).unwrap(), "Wrote 4 frames.");
    assert_eq!((run.progress.done, run.progress.total), (4, 4));
    let version = run.progress.version.clone().unwrap();
    let r = render::receipt(&folder, &version).unwrap();
    assert_eq!(
        (r.status, r.frames.done, r.producer.id.as_str()),
        (Outcome::Done, 4, "example-renderer")
    );
    let picture = fs::read(
        folder
            .join("versions")
            .join(&version)
            .join(r.picture.as_ref().unwrap()),
    )
    .unwrap();
    // One row of it: 16 px at the quality's size of 4, 3 bytes each.
    let dark = |b: &[u8]| b.iter().all(|b| *b == 25);
    assert!(picture.windows(16 * 4 * 3).any(dark), "the dark preset");
    assert_eq!(
        renders::picture(&folder, &version, "frames/00004.png")
            .unwrap()
            .size,
        [64, 36]
    );
    let said = &r.about.look["tint"];
    assert_eq!((said.id.as_str(), said.label.as_str()), ("dark", "Dark"));
    // An action on it.
    let mut run = render::action(&a, &i, &rules, "note", &folder, &version).unwrap();
    finish(&mut run).unwrap();
    assert!(
        folder
            .join("versions")
            .join(&version)
            .join("note.txt")
            .is_file()
    );
    assert!(render::action(&a, &i, &rules, "format", &folder, &version).is_err());
    assert!(render::action(&a, &i, &rules, "note", &folder, "../../x").is_err());
    // A quick look is a version of its own.
    let mut run = render::start(&a, &i, &rules, &Request::new(&folder, Task::Preview)).unwrap();
    finish(&mut run).unwrap();
    let r = render::receipt(&folder, run.progress.version.as_ref().unwrap()).unwrap();
    assert_eq!(
        (r.status, r.frames.done, r.frames.of),
        (Outcome::Preview, 2, 4)
    );

    // A changed program isn't started, an unchanged one is.
    let exe = i.program();
    let good = fs::read(&exe).unwrap();
    fs::write(&exe, [&good[..], b"x"].concat()).unwrap();
    let e = render::start(&a, &i, &rules, &request)
        .unwrap_err()
        .to_string();
    assert!(e.contains("Repair"), "{e}");
    fs::write(&exe, &good).unwrap();
    fs::write(i.dir.join("helper.dll"), "x").unwrap();
    assert!(
        setup::list(&a, &i, &rules)
            .unwrap_err()
            .to_string()
            .contains("helper.dll was added")
    );
    fs::remove_file(i.dir.join("helper.dll")).unwrap();
    assert!(setup::list(&a, &i, &rules).is_ok());

    // Stopped: off at once.
    w.stopped = json!([{"id": "example-renderer", "reason": "It wrote over frames."}]);
    let c = w.catalog();
    let stopped = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    for e in [
        render::start(&a, &i, &stopped, &request).unwrap_err(),
        setup::list(&a, &i, &stopped).unwrap_err(),
    ] {
        assert!(e.to_string().contains("It wrote over frames."));
    }
    // Removed, without running it once more: the renders stay.
    a.remove(&i.key, Some(&stopped), true, None).unwrap();
    assert_eq!(a.check(&i.key), Err(Problem::Missing));
    assert!(
        folder
            .join("versions")
            .join(&version)
            .join("receipt.json")
            .is_file()
    );
}

#[test]
fn a_running_program_is_cancelled_updated_and_removed_under() {
    let mut w = World::new("running");
    let a = w.addons();
    let first = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    // Its frames take a while, but only in this test's own children: 100 s in
    // all, so one still runs however busy this PC is.
    let slow = |folder: &Path| {
        many_frames(folder, 400);
        fs::write(
            folder.join("request.json"),
            serde_json::to_vec(&Request::new(folder, Task::Make)).unwrap(),
        )
        .unwrap();
        let program = a.check(&key("example-renderer")).unwrap().program();
        let child = Command::new(program)
            .args(["render", "run"])
            .arg(folder.join("request.json"))
            .env("SIGHTLINE_EXAMPLE_SLOW", "250")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        until("the first frame", || {
            let p: Value =
                serde_json::from_slice(&fs::read(folder.join("progress.json")).ok()?).ok()?;
            (p["done"].as_u64()? > 0).then_some(())
        });
        child
    };
    let mut child = slow(&folder);

    // The folder is busy for a second one, which changes nothing of the
    // first one's.
    let asked = fs::read(folder.join("request.json")).unwrap();
    let names = |d: &Path| {
        let all = fs::read_dir(d).unwrap().flatten();
        let mut n: Vec<_> = all.map(|e| e.file_name()).collect();
        n.retain(|n| n != "sightline.lock" && n != "progress.part");
        n.sort();
        n
    };
    let there = names(&folder);
    let mut second = render::start(&a, &first, &rules, &Request::new(&folder, Task::Make)).unwrap();
    assert!(
        finish(&mut second)
            .unwrap_err()
            .to_string()
            .contains("Another render"),
        "the first one's progress isn't its own"
    );
    assert_eq!(fs::read(folder.join("request.json")).unwrap(), asked);
    assert_eq!(names(&folder), there);

    // Update it while it runs: the new one is in place, the old one works on.
    w.pack("example-renderer", "0.2.0");
    let done = w.install("example-renderer");
    assert!(done.old_still_runs);
    assert_eq!(done.installed.manifest.version.to_string(), "0.2.0");
    assert_eq!(
        done.installed.program(),
        first.program(),
        "the same address, so other apps find it"
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "the old one still runs"
    );
    a.sweep();
    assert!(a.check(&first.key).is_ok(), "a sweep doesn't mind it");
    // It is in the trash, and can't be deleted while it runs: none of it is.
    let trash = a.trash().unwrap();
    let e = a.empty(&trash).unwrap_err().to_string();
    assert!(e.contains("still running"), "{e}");
    assert_eq!(a.trash().unwrap(), trash);
    let other = w.shot("other");
    let i = done.installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    finish(&mut render::start(&a, &i, &rules, &Request::new(&other, Task::Make)).unwrap()).unwrap();

    // Cancel the old one the way Sightline does: finished frames stay.
    fs::write(folder.join("cancel"), "").unwrap();
    assert!(until("the cancel", || child.try_wait().unwrap()).success());
    let p: Value =
        serde_json::from_slice(&fs::read(folder.join("progress.json")).unwrap()).unwrap();
    assert_eq!(p["status"], "cancelled");
    let version = p["version"].as_str().unwrap();
    let r = render::receipt(&folder, version).unwrap();
    assert_eq!(r.status, Outcome::Partial);
    assert!((1..400).contains(&r.frames.done));
    // And finish it.
    let task = Task::Finish {
        version: version.to_owned(),
    };
    finish(&mut render::start(&a, &i, &rules, &Request::new(&folder, task)).unwrap()).unwrap();
    assert_eq!(
        render::receipt(&folder, version).unwrap().status,
        Outcome::Done
    );
    // Now the old copy can go.
    until("Empty", || a.empty(&a.trash().unwrap()).ok());
    assert!(fs::read_dir(a.trash_dir()).unwrap().next().is_none());

    // Remove it while it runs.
    let last = w.shot("last");
    let mut child = slow(&last);
    a.remove(&i.key, Some(&rules), true, None).unwrap();
    assert_eq!(a.check(&i.key), Err(Problem::Missing));
    assert!(child.try_wait().unwrap().is_none());
    assert!(a.empty(&a.trash().unwrap()).is_err());
    a.sweep();
    assert_eq!(a.check(&i.key), Err(Problem::Missing));
    child.kill().unwrap();
    child.wait().unwrap();
    until("Empty", || a.empty(&a.trash().unwrap()).ok());
    assert_eq!(a.scan(), []);
}

#[test]
fn sightline_cancels_a_run_it_started() {
    let w = World::new("cancel");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    // Many frames, so there is time to stop it.
    let folder = w.shot("render");
    many_frames(&folder, 20_000);
    // One left over from earlier doesn't stop it.
    fs::write(folder.join("cancel"), "").unwrap();
    let mut run = render::start(&a, &i, &rules, &Request::new(&folder, Task::Make)).unwrap();
    until("a frame", || {
        assert!(run.poll().is_none());
        (run.progress.done > 0).then_some(())
    });
    run.cancel();
    let file = folder.join("cancel");
    // It works, so this asks it.
    assert!(run.poll().is_none());
    // Asked again just as it ends: that one doesn't stay behind either.
    until("the answer", || (!file.exists()).then_some(()));
    fs::write(&file, "").unwrap();
    assert_eq!(finish(&mut run).unwrap_err().to_string(), CANCELLED);
    assert!(!file.exists());
    let r = render::receipt(&folder, run.progress.version.as_ref().unwrap()).unwrap();
    assert_eq!(r.status, Outcome::Partial);
}

/// The Sightline that started a render is gone, for real: the folder stays
/// the render's until that has ended.
#[test]
fn a_render_keeps_its_folder_when_its_sightline_dies() {
    let c = World::new("orphan-list").catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    if let Some(dir) = std::env::var_os("SIGHTLINE_TEST_START") {
        let dir = PathBuf::from(dir);
        let a = Addons::new(dir.join("addons"), None);
        let i = a.check(&key("example-renderer")).unwrap();
        let request = Request::new(&dir.join("render"), Task::Make);
        let mut run = render::start(&a, &i, &rules, &request).unwrap();
        until("a frame", || {
            run.poll();
            (run.progress.done > 0).then_some(())
        });
        std::process::exit(0);
    }
    let w = World::new("orphan");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let folder = w.shot("render");
    many_frames(&folder, 20_000);
    let other = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_render_keeps_its_folder_when_its_sightline_dies",
        ])
        .env("SIGHTLINE_TEST_START", &w.dir.0)
        .stdout(Stdio::null())
        .status();
    assert!(other.unwrap().success());
    let again = || render::start(&a, &i, &rules, &Request::new(&folder, Task::Preview));
    let e = again().unwrap_err();
    assert!(e.to_string().contains("Another render"), "{e:#}");
    fs::write(folder.join("cancel"), "").unwrap();
    let mut run = until("its end", || again().ok());
    finish(&mut run).unwrap();
}

/// So many that there is time to look at a run.
fn many_frames(folder: &Path, n: usize) {
    let file = folder.join("shot/shot.json");
    let mut shot: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    shot["time"]["frames"] = n.into();
    fs::write(file, shot.to_string()).unwrap();
    fs::write(folder.join("shot/camera.csv"), "x\n".repeat(n + 1)).unwrap();
}

/// Another Sightline is another process: one holds an install open while
/// this one tries.
#[test]
fn another_process_holds_the_add_on() {
    if let Some(dir) = std::env::var_os("SIGHTLINE_TEST_HOLD") {
        // The other process. Holds the lock until its input closes.
        let dir = PathBuf::from(dir);
        let c = Catalog::read(&dir.join("catalog.json")).unwrap();
        let e = c.entry("example-live").unwrap();
        let p = Package::listed(&c, e, &e.versions[0]).unwrap();
        let a = Addons::new(dir.join("addons"), None);
        let web = StandIn(PathBuf::new());
        let _staged = a
            .stage(
                &p,
                &c,
                &SOCKETS,
                &web,
                &AtomicBool::new(false),
                &mut |_, _| {},
            )
            .unwrap();
        fs::write(dir.join("held"), "").unwrap();
        let _ = std::io::stdin().read_line(&mut String::new());
        // Gone without tidying up, as in a crash.
        std::process::exit(0);
    }
    let w = World::new("process");
    let c = json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "addons": [{"id": "example-live",
        "name": "Example live client", "publisher": "Sightline",
        "about": "Prints what the running Sightline has open. Shows how a live client connects.",
        "versions": w.versions["example-live"]}]});
    fs::write(w.dir.0.join("catalog.json"), c.to_string()).unwrap();
    let mut other = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "another_process_holds_the_add_on"])
        .env("SIGHTLINE_TEST_HOLD", &w.dir.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    until("the other process", || {
        w.dir.0.join("held").exists().then_some(())
    });
    let e = w.stage("example-live").unwrap_err();
    assert!(
        e.to_string().contains("here or in another Sightline"),
        "{e:#}"
    );
    let a = w.addons();
    a.sweep();
    assert!(
        a.root().join(".work/example-live").exists(),
        "its work is left alone"
    );
    // It crashes; Windows lets go of the lock and the next start tidies up.
    drop(other.stdin.take());
    other.wait().unwrap();
    a.sweep();
    assert!(!a.root().join(".work/example-live").exists());
    w.install("example-live");
}

/// A stand-in for Sightline's side of the live channel, as docs/addons.md
/// describes it: one client, `hello` then `status`.
fn stand_in(local: &Path, honest: bool) -> std::thread::JoinHandle<()> {
    answers(local, honest, false)
}

fn answers(local: &Path, honest: bool, refuses: bool) -> std::thread::JoinHandle<()> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let token = "5".repeat(64);
    let dir = local.join("Sightline/remote");
    fs::create_dir_all(&dir).unwrap();
    let port = listener.local_addr().unwrap().port();
    let found =
        json!({"pid": 1, "port": port, "token": token, "protocol": 2, "app_version": "0.2.0"});
    fs::write(dir.join("1.json"), found.to_string()).unwrap();
    std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut lines = BufReader::new(stream);
        let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
        let sign = |side: &str, nonce: &str| -> String {
            let s = hmac::sign(&key, format!("sightline {side} {nonce}").as_bytes());
            s.as_ref().iter().map(|b| format!("{b:02x}")).collect()
        };
        loop {
            let mut line = String::new();
            if lines.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let v: Value = serde_json::from_str(&line).unwrap();
            let r = &v["req"];
            let ok = if r["cmd"] == "hello" {
                let nonce = r["nonce"].as_str().unwrap();
                assert_eq!((nonce.len(), &r["protocol"]), (64, &json!(2)));
                assert_eq!(r["proof"], sign("client", nonce));
                let proof = if honest {
                    sign("server", nonce)
                } else {
                    "0".repeat(64)
                };
                json!({"kind": "hello", "app_version": "0.2.0", "protocol": 2, "proof": proof, "features": []})
            } else {
                assert!(honest, "a client goes on only if the proof is right");
                assert_eq!(r["cmd"], "status");
                json!({"kind": "status", "playhead": 12000})
            };
            let result = if refuses {
                json!({"err": {"kind": "unauthorized", "code": "restart_needed", "message": "Anybody's words"}})
            } else {
                json!({"ok": ok})
            };
            let answer = json!({"id": v["id"], "result": result}).to_string() + "\n";
            lines.get_mut().write_all(answer.as_bytes()).unwrap();
        }
    })
}

#[test]
fn the_live_client_from_install_to_removal() {
    let mut w = World::new("live");
    let a = w.addons();
    let done = w.install("example-live");
    let i = done.installed;
    assert_eq!(i.manifest.asks(), ["move", "edit", "names"]);
    assert!(
        a.state(&i.key).allowed.is_empty(),
        "it starts by only looking"
    );
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };

    // Connect it to its pretend app, which then starts it.
    assert_eq!(
        setup::list(&a, &i, &rules).unwrap().rows[0]
            .action
            .as_deref(),
        Some("Connect")
    );
    let r = setup::act(&a, &i, &rules, "app").unwrap();
    assert_eq!(r.rows[0].state, RowState::Ok);
    // What the player types reaches its standard input as they typed it, and
    // isn't in anything Sightline saves.
    assert_eq!(r.rows[1].ask.as_deref(), Some("A name"));
    let e = setup::act(&a, &i, &rules, "name").unwrap_err();
    assert_eq!(e.to_string(), "Example live client: Type a name first.");
    let typed = Typed::new(" Zoë's \"name\" & 100% ").unwrap();
    let r = setup::act_with(&a, &i, &rules, "name", Some(&typed)).unwrap();
    assert_eq!(r.rows[1].detail, "Zoë's \"name\" & 100%");
    let kept = a.data_dir(&i.key).join("name.txt");
    assert_eq!(fs::read_to_string(&kept).unwrap(), "Zoë's \"name\" & 100%");
    // One that never reads it isn't in the way.
    setup::act_with(&a, &i, &rules, "app", Some(&typed)).unwrap();
    fs::remove_file(kept).unwrap();
    assert!(!mentions(a.root(), "Zoë"));
    assert_eq!(Some(a.state(&i.key).registered), r.registered);
    let app: Value =
        serde_json::from_slice(&fs::read(a.data_dir(&i.key).join("example-app.json")).unwrap())
            .unwrap();
    let ask = |local: &Path| {
        let o = Command::new(app["command"].as_str().unwrap())
            .arg("status")
            .env("LOCALAPPDATA", local)
            .output()
            .unwrap();
        (
            o.status.success(),
            String::from_utf8(o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        )
    };
    let local = w.dir.0.join("local");
    let (ok, _, said) = ask(&local);
    assert!(!ok && said.contains("isn't running"), "{said}");
    let sightline = stand_in(&local, true);
    let (ok, said, _) = ask(&local);
    assert!(ok && said.contains("\"playhead\":12000"), "{said}");
    sightline.join().unwrap();
    let impostor = stand_in(&local, false);
    assert!(ask(&local).2.contains("isn't Sightline"));
    impostor.join().unwrap();
    // A refusal proves nothing about who sent it: only its code counts.
    let refuses = answers(&local, true, true);
    let said = ask(&local).2;
    assert!(
        said.contains("Restart the app") && !said.contains("Anybody"),
        "{said}"
    );
    refuses.join().unwrap();

    // An update keeps the entry working.
    w.pack("example-live", "0.1.1");
    let i = w.install("example-live").installed;
    assert_eq!(Path::new(app["command"].as_str().unwrap()), i.program());
    assert_eq!(a.state(&i.key).registered.len(), 1);

    // It can't tell what is there just now: the list from before stays.
    let entry = a.data_dir(&i.key).join("example-app.json");
    let aside = entry.with_extension("aside");
    fs::rename(&entry, &aside).unwrap();
    fs::create_dir(&entry).unwrap();
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let r = setup::list(&a, &i, &rules).unwrap();
    assert_eq!((r.registered, r.rows[0].state), (None, RowState::Todo));
    assert_eq!(a.state(&i.key).registered.len(), 1);
    fs::remove_dir(&entry).unwrap();
    fs::rename(&aside, &entry).unwrap();

    // Its folder can't be moved, so the removal fails, and what it set up
    // in the other app is still there: its program wasn't asked to undo it.
    let before = fs::read(&entry).unwrap();
    let held = std::os::windows::fs::OpenOptionsExt::share_mode(&mut fs::File::options(), 1)
        .read(true)
        .open(i.dir.join("addon.json"))
        .unwrap();
    let e = a.remove(&i.key, Some(&rules), true, None).unwrap_err();
    assert!(e.to_string().contains("Close it"), "{e:#}");
    drop(held);
    assert_eq!(fs::read(&entry).unwrap(), before);
    assert_eq!(a.state(&i.key).registered.len(), 1);
    assert!(a.check(&i.key).is_ok());

    // Removed by its own program: nothing is left in the other app.
    let r = a.remove(&i.key, Some(&rules), true, None).unwrap();
    assert_eq!((r.left, r.kept, r.undo_failed), (vec![], vec![], None));

    // The other app holds on to it: it is removed, and the player hears why
    // something is left.
    let i = w.install("example-live").installed;
    setup::act(&a, &i, &rules, "app").unwrap();
    let held = std::os::windows::fs::OpenOptionsExt::share_mode(&mut fs::File::options(), 1)
        .read(true)
        .open(&entry)
        .unwrap();
    let r = a.remove(&i.key, Some(&rules), true, None).unwrap();
    assert!(
        r.undo_failed
            .unwrap()
            .contains("Not everything was taken out.")
    );
    assert_eq!(r.left.len(), 1);
    drop(held);
    fs::remove_file(&entry).unwrap();

    // Stopped or changed, it isn't run, and what it left is named.
    for how in ["stopped", "changed"] {
        w.stopped = json!([]);
        let i = w.install("example-live").installed;
        let c = w.catalog();
        setup::act(
            &a,
            &i,
            &Rules {
                sockets: &SOCKETS,
                list: &|| Some(Arc::new(c.clone())),
            },
            "app",
        )
        .unwrap();
        if how == "stopped" {
            w.stopped = json!([{"id": "example-live", "reason": "Bad."}]);
        } else {
            fs::write(i.dir.join("x.dll"), "x").unwrap();
        }
        let c = w.catalog();
        let rules = Rules {
            sockets: &SOCKETS,
            list: &|| Some(Arc::new(c.clone())),
        };
        // The question before it says so, and so does the answer.
        let Outside { registered, stuck } = setup::outside(&a, &i.key, &rules).unwrap();
        assert_eq!(registered[0].app, "Example app");
        let stuck = stuck.unwrap();
        assert_eq!(stuck == Stuck::Changed, how == "changed", "{stuck}");
        let r = a.remove(&i.key, Some(&rules), true, None).unwrap();
        assert_eq!(r.undo_failed, Some(stuck.to_string()), "{how}");
        assert_eq!(r.left[0].app, "Example app", "{how}");
        assert!(
            r.kept[0].join("example-app.json").exists(),
            "{how}: it wasn't run"
        );
        assert!(!i.dir.exists());
        // The added file went with it, and is named.
        let changed: &[&str] = if how == "changed" {
            &["addon/x.dll"]
        } else {
            &[]
        };
        assert_eq!(r.trash.unwrap().changed, changed);
        fs::remove_dir_all(a.data_dir(&i.key)).unwrap();
    }
}

/// Whether a file below `dir` holds `text`.
fn mentions(dir: &Path, text: &str) -> bool {
    fs::read_dir(dir).unwrap().flatten().any(|e| {
        let p = e.path();
        if p.is_dir() {
            return mentions(&p, text);
        }
        let bytes = fs::read(&p).unwrap_or_default();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    })
}

/// The samples in fixtures/addons are what both sides read and write.
#[test]
fn the_samples_match_the_formats() {
    let read = |n: &str| fs::read(fixtures().join(n)).unwrap();
    let value = |n: &str| serde_json::from_slice::<Value>(&read(n)).unwrap();
    // Requests: read, and written back the same.
    let r: Request = serde_json::from_slice(&read("request.json")).unwrap();
    assert_eq!(r.task, Task::Make);
    assert_eq!(serde_json::to_value(&r).unwrap(), value("request.json"));
    let r: Request = serde_json::from_slice(&read("request-finish.json")).unwrap();
    assert_eq!(
        r.task,
        Task::Finish {
            version: "001-example".into()
        }
    );
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        value("request-finish.json")
    );
    for (file, task) in [
        (
            "request-pack.json",
            Task::Pack {
                version: None,
                into: r"C:\Work\part-1f0c\into".into(),
                way: "cuda".into(),
            },
        ),
        (
            "request-collect.json",
            Task::Collect {
                version: "001-example".into(),
                from: r"C:\Work\part-77aa\from".into(),
            },
        ),
    ] {
        let r: Request = serde_json::from_slice(&read(file)).unwrap();
        assert_eq!(r.task, task);
        assert_eq!(serde_json::to_value(&r).unwrap(), value(file));
    }
    let r: Request = serde_json::from_slice(&read("request-anew.json")).unwrap();
    assert!(r.anew && r.task == Task::Make);
    assert_eq!(
        serde_json::to_value(&r).unwrap(),
        value("request-anew.json")
    );
    let p: Progress = serde_json::from_slice(&read("progress.json")).unwrap();
    assert_eq!(
        (p.done, p.total, p.version.as_deref()),
        (2, 4, Some("001-example"))
    );
    assert_eq!(
        Receipt::parse(&read("receipt-done.json")).unwrap().status,
        Outcome::Done
    );
    let r = Receipt::parse(&read("receipt-partial.json")).unwrap();
    assert_eq!(
        (r.status, r.clip.as_deref()),
        (Outcome::Partial, Some("clip.mp4"))
    );
    assert_eq!((r.about.name.as_str(), r.about.actions), ("Night", None));
    let s = Reply::parse(&read("setup.json")).unwrap();
    assert_eq!((s.rows.len(), s.registered.map(|g| g.len())), (1, Some(1)));
    let c = Catalog::parse(&read("catalog.json"), Path::new("")).unwrap();
    assert!(c.pick(&c.addons[0], &SOCKETS).best.is_some());
    // The shot: frame f shows tick start + (f - 1) * tick_rate / fps.
    let shot = value("shot/shot.json");
    let t = |k: &str| shot["time"][k].as_f64().unwrap();
    let camera = String::from_utf8(read("shot/camera.csv")).unwrap();
    let lines: Vec<Vec<&str>> = camera.lines().map(|l| l.split(',').collect()).collect();
    assert_eq!(
        lines[0],
        [
            "frame", "tick", "x", "y", "z", "pitch", "yaw", "roll", "fov"
        ]
    );
    assert_eq!(lines.len() as f64, t("frames") + 1.0);
    for l in &lines[1..] {
        let (f, tick): (f64, f64) = (l[0].parse().unwrap(), l[1].parse().unwrap());
        assert!((tick - (t("start_tick") + (f - 1.0) * t("tick_rate") / t("fps"))).abs() < 1e-5);
        assert!(tick <= t("end_tick"));
    }
    let players = value("shot/players.json");
    assert_eq!(
        players["players"][0]["pos"].as_array().unwrap().len() as f64,
        t("frames")
    );
}

/// While Sightline renders with it, its files stay where they are.
#[test]
fn a_renderer_at_work_isnt_updated_or_removed() {
    let mut w = World::new("at-work");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    many_frames(&folder, 20_000);
    let mut run = render::start(&a, &i, &rules, &Request::new(&folder, Task::Make)).unwrap();
    // Two at once is fine, in two folders.
    let other = w.shot("other");
    finish(&mut render::start(&a, &i, &rules, &Request::new(&other, Task::Make)).unwrap()).unwrap();
    w.pack("example-renderer", "0.2.0");
    let update = || w.stage("example-renderer").unwrap().commit(&w.catalog());
    // Another Sightline has its own handle on the lock, as these have.
    for e in [
        update().unwrap_err(),
        a.remove(&i.key, Some(&rules), true, None).unwrap_err(),
    ] {
        assert!(e.to_string().contains("It is rendering"), "{e:#}");
    }
    assert_eq!(a.check(&i.key).as_ref(), Ok(&i));

    // Ended in the middle: what is there can be gone on with.
    until("a frame", || {
        assert!(run.poll().is_none());
        (run.progress.done > 0).then_some(())
    });
    run.force();
    let e = finish(&mut run).unwrap_err().to_string();
    assert!(e.contains("stopped before"), "{e}");
    let version = run.progress.version.clone().unwrap();
    let r = render::receipt(&folder, &version).unwrap();
    assert_eq!((r.status, r.frames.of), (Outcome::Partial, 20_000));
    assert_eq!(
        update().unwrap().installed.manifest.version.to_string(),
        "0.2.0"
    );
}

/// A window an action opened for the player outlives "End it now".
#[test]
fn a_window_for_the_player_is_never_closed() {
    let w = World::new("window");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    let mut run = render::start(&a, &i, &rules, &Request::new(&folder, Task::Preview)).unwrap();
    finish(&mut run).unwrap();
    let version = run.progress.version.clone().unwrap();
    fs::write(folder.join("open-a-window"), "").unwrap();
    let mut run = render::action(&a, &i, &rules, "note", &folder, &version).unwrap();
    until("the window", || {
        folder.join("window-open").exists().then_some(())
    });
    // It should have ended by itself and hangs instead.
    assert!(run.poll().is_none());
    run.force();
    finish(&mut run).unwrap();
    fs::remove_file(folder.join("open-a-window")).unwrap();
    // This window was handed the folder's lock, which it shouldn't be. All
    // that costs is that the folder is busy until it closes.
    let again = || render::action(&a, &i, &rules, "note", &folder, &version);
    let e = again().unwrap_err().to_string();
    assert!(e.contains("Another render is working"), "{e}");
    fs::write(folder.join("window-close"), "").unwrap();
    until("the window's own end", || {
        folder.join("window-closed").exists().then_some(())
    });
    finish(&mut until("the folder", || again().ok())).unwrap();
}

/// A look made from a version: saved, saved over, used, and dropped.
#[test]
fn an_action_makes_a_look_of_the_players() {
    let w = World::new("make-look");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    let render = |choice: &Choice| {
        let asked = a.looks(&i).unwrap().ask(choice).unwrap();
        let mut r = Request::new(&folder, Task::Preview);
        (r.look, r.quality, r.settings) = (asked.look, Some(asked.quality), asked.settings);
        let mut run = render::start(&a, &i, &rules, &r).unwrap();
        finish(&mut run).unwrap();
        run.progress.version.clone().unwrap()
    };
    let choose = |id: &str| {
        let (looks, mut choice) = (a.looks(&i).unwrap(), Choice::default());
        looks.pick(
            &mut choice,
            looks.presets.iter().find(|p| p.id == id).unwrap(),
        );
        choice
    };
    let make = |version: &str, name: &str, over: Option<&str>| {
        a.make_look(&i, &rules, "save", &folder, version, name, over)
    };
    let first = render(&choose("sunset"));
    assert!(folder.join("START_HERE.md").is_file());

    let e = render::action(&a, &i, &rules, "save", &folder, &first).unwrap_err();
    assert!(e.to_string().contains("needs a name"), "{e}");
    assert!(make(&first, "Sunset", None).is_err(), "the add-on's own");
    let mut making = make(&first, "Evening", None).unwrap();
    // Another Sightline that starts now leaves its folder alone.
    w.addons().sweep();
    finish(&mut making.run).unwrap();
    let saved = making.place().unwrap();
    let looks = a.looks(&i).unwrap();
    let own = || a.looks(&i).unwrap().presets.into_iter().filter(|p| p.own);
    let look = own().find(|p| p.id == saved.id).unwrap();
    let frame = own().find(|p| p.kind == "frame").unwrap();
    assert_eq!((look.label.as_str(), own().count()), ("Evening", 2));
    assert_eq!(look.with["frame"], frame.id);
    assert_eq!(frame.made_for.as_ref(), Some(&look.id));
    assert_eq!(looks.only_with(&look).len(), 1);

    // It renders the same picture.
    let second = render(&choose(&look.id));
    let picture =
        |v: &str| fs::read(folder.join(format!("versions/{v}/frames/00001.png"))).unwrap();
    assert_eq!(picture(&first), picture(&second));
    let r = render::receipt(&folder, &second).unwrap();
    assert_eq!(r.about.look["tint"].label, "Evening");

    // Saved over, under the id it had.
    let plain = render(&choose("plain"));
    assert!(make(&plain, "Evening", None).is_err());
    let mut making = make(&plain, "Evening", Some(&look.id)).unwrap();
    finish(&mut making.run).unwrap();
    assert_eq!(making.place().unwrap().id, look.id);
    let new = own().find(|p| p.id == look.id).unwrap();
    let style = own().find(|p| p.kind == "frame").unwrap();
    assert!(own().count() == 2 && style.id != frame.id);
    assert_eq!(
        (&style.made_for, style.label.as_str()),
        (&Some(look.id.clone()), "Evening")
    );
    assert_ne!(new.file, look.file);
    assert_eq!(picture(&plain), picture(&render(&choose(&look.id))));
    let trash = a.trash().unwrap();
    assert_eq!((trash.len(), trash[0].name.as_str()), (1, "Look: Evening"));
    assert_eq!(files_in(&trash[0].dir.join("files")), 3);

    // The version can still be finished, whatever became of its look.
    a.remove_look(&i, "tint", &look.id).unwrap();
    let task = Task::Finish {
        version: second.clone(),
    };
    finish(&mut render::start(&a, &i, &rules, &Request::new(&folder, task)).unwrap()).unwrap();

    // Not wanted after all: nothing is left of it.
    let mut making = make(&first, "Never", None).unwrap();
    finish(&mut making.run).unwrap();
    drop(making);
    assert_eq!(own().count(), 0);
    assert!(!a.root().join(".work").join(i.key.as_str()).exists());
}

fn files_in(dir: &Path) -> usize {
    let all = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    all.map(|p| if p.is_dir() { files_in(&p) } else { 1 }).sum()
}

/// The example's settings and presets through Sightline's reader, and every
/// preset and quality through the example.
#[test]
fn what_sightline_offers_the_renderer_understands() {
    let w = World::new("looks");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    let looks = Looks::of(&a, &i).unwrap();
    assert_eq!((looks.presets.len(), looks.settings.newer()), (5, 0));
    let render = |choice: &Choice| {
        let asked = looks.ask(choice).unwrap();
        let mut r = Request::new(&folder, Task::Preview);
        (r.look, r.quality, r.settings) = (asked.look, Some(asked.quality), asked.settings);
        let mut run = render::start(&a, &i, &rules, &r).unwrap();
        finish(&mut run).unwrap();
        render::receipt(&folder, run.progress.version.as_ref().unwrap()).unwrap()
    };
    for p in &looks.presets {
        let mut choice = Choice::default();
        looks.pick(&mut choice, p);
        assert_eq!(render(&choice).about.look[&p.kind].id, p.id);
    }
    // Every setting at each end of what it can be.
    for end in [0, 1] {
        let mut choice = Choice::default();
        for g in &looks.settings.groups {
            for s in &g.settings {
                let v = match &s.what {
                    Type::Bool => json!(end == 0),
                    Type::Int { min, max } | Type::Number { min, max } => json!([min, max][end]),
                    Type::Choice(o) => json!(o[end].0),
                    Type::Colour => json!([end, 0.5, end]),
                };
                looks.set(&mut choice, &g.id, s, &v);
            }
        }
        assert!(!choice.changed.is_empty());
        render(&choice);
    }
}

/// What the example refuses, and what one run leaves for the next.
#[test]
fn a_run_is_only_its_own() {
    let w = World::new("own");
    let a = w.addons();
    let i = w.install("example-renderer").installed;
    let c = w.catalog();
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(Arc::new(c.clone())),
    };
    let folder = w.shot("render");
    let make = Request::new(&folder, Task::Make);
    let go = |r: &Request| finish(&mut render::start(&a, &i, &rules, r)?);
    assert_eq!(go(&make).unwrap(), "Wrote 4 frames.");

    // Right after it, requests it can't follow: the good end of the run
    // before isn't theirs.
    let set = |group: &str, id: &str, v: Value| {
        let mut r = make.clone();
        r.settings.insert(group.into(), [(id.to_owned(), v)].into());
        r
    };
    let mut look = make.clone();
    look.look.insert("tint".into(), "drak".into());
    let mut quality = make.clone();
    quality.quality = Some("best".into());
    for bad in [
        set("picture", "geyr", 0.2.into()),
        set("pictures", "grey", 0.2.into()),
        set("picture", "grey", "0.2".into()),
        set("picture", "grey", Value::Null),
        look,
        quality,
    ] {
        let e = go(&bad).unwrap_err().to_string();
        assert!(e.contains("code 2"), "{e}");
    }
    assert!(!folder.join("versions/002-example").exists());
    go(&set("picture", "grey", 0.2.into())).unwrap();

    // A version's own file is checked like a request: its folder can come
    // from somebody else.
    let version = folder.join("versions/002-example");
    let of = Task::Finish {
        version: "002-example".into(),
    };
    let on = Request::new(&folder, of);
    let good = fs::read(version.join("made.json")).unwrap();
    for (group, id, v) in [
        ("picture", "grey", json!(1e9)),
        ("picture", "grey", json!("x")),
        ("picture", "gone", json!(0.2)),
        ("gone", "grey", json!(0.2)),
    ] {
        let mut made: Value = serde_json::from_slice(&good).unwrap();
        made["values"][group][id] = v;
        fs::write(version.join("made.json"), made.to_string()).unwrap();
        let e = go(&on).unwrap_err().to_string();
        assert!(e.contains("doesn't say what it was made with"), "{e}");
    }
    fs::write(version.join("made.json"), good).unwrap();
    go(&on).unwrap();

    // Nobody looked when it ended: the folder stays its own until somebody
    // has, so the next one can't write over its last word.
    let mut run = render::start(&a, &i, &rules, &make).unwrap();
    until("its end, seen from outside", || {
        let p: Value =
            serde_json::from_slice(&fs::read(folder.join("progress.json")).ok()?).ok()?;
        (p["status"] == "done" && p["run"] == run.id()).then_some(())
    });
    std::thread::sleep(Duration::from_millis(500));
    let e = go(&make).unwrap_err().to_string();
    assert!(e.contains("Another render"), "{e}");
    assert_eq!(finish(&mut run).unwrap(), "Wrote 4 frames.");
    go(&make).unwrap();

    // One that outlives the Sightline that started it keeps the folder, for
    // renders and for actions.
    let long = w.shot("long");
    many_frames(&long, 20_000);
    let mut run = render::start(&a, &i, &rules, &Request::new(&long, Task::Make)).unwrap();
    until("a thousand frames", || {
        assert!(run.poll().is_none());
        (run.progress.done > 1000).then_some(())
    });
    let version = run.progress.version.clone().unwrap();
    // Another run's progress isn't this one's, however new it is.
    let requests = |d: &Path| {
        let names = fs::read_dir(d).unwrap().flatten();
        let names = names.map(|e| e.file_name().into_string().unwrap());
        let mut n: Vec<_> = names.filter(|n| n.starts_with("request-")).collect();
        n.sort();
        n
    };
    let asked = requests(&long);
    assert_eq!(asked.len(), 1);
    assert!(requests(&folder).is_empty(), "those that ended are gone");
    // Two at once: the second is told.
    let e = render::start(&a, &i, &rules, &Request::new(&long, Task::Preview)).unwrap_err();
    assert!(e.to_string().contains("Another render"), "{e:#}");
    drop(run);
    for e in [
        render::start(&a, &i, &rules, &Request::new(&long, Task::Preview)).unwrap_err(),
        render::action(&a, &i, &rules, "note", &long, &version).unwrap_err(),
    ] {
        assert!(e.to_string().contains("Another render"), "{e:#}");
    }
    assert_eq!(requests(&long), asked);
    fs::write(long.join("cancel"), "").unwrap();
    let task = Task::Finish {
        version: version.clone(),
    };
    // Finished with other settings it would be two looks in one version.
    let mut other = Request::new(&long, task);
    other
        .settings
        .insert("picture".into(), [("grey".to_owned(), 0.9.into())].into());
    let e = render::start(&a, &i, &rules, &other).unwrap_err();
    assert!(e.to_string().contains("as it was made"), "{e:#}");
    until("the first one's end", || {
        let p: Value = serde_json::from_slice(&fs::read(long.join("progress.json")).ok()?).ok()?;
        (p["status"] == "cancelled").then_some(())
    });
    let r = render::receipt(&long, &version).unwrap();
    assert_eq!(r.status, Outcome::Partial);
    // Finishing it, and stopped again before it is past what was there: the
    // frames from before still count.
    let before = r.frames.done;
    let task = Task::Finish {
        version: version.clone(),
    };
    let mut run = until("the folder", || {
        render::start(&a, &i, &rules, &Request::new(&long, task.clone())).ok()
    });
    run.cancel();
    assert_eq!(finish(&mut run).unwrap_err().to_string(), CANCELLED);
    assert!(run.progress.done < before, "stopped too late to tell");
    let r = render::receipt(&long, &version).unwrap();
    assert_eq!((r.status, r.frames.done), (Outcome::Partial, before));

    // A shot of one frame.
    let one = w.shot("one");
    let mut shot: Value =
        serde_json::from_slice(&fs::read(one.join("shot/shot.json")).unwrap()).unwrap();
    shot["time"]["frames"] = 1.into();
    fs::write(one.join("shot/shot.json"), shot.to_string()).unwrap();
    fs::write(one.join("shot/camera.csv"), "x\n".repeat(2)).unwrap();
    for (task, status) in [
        (Task::Preview, Outcome::Preview),
        (Task::Make, Outcome::Done),
    ] {
        let mut run = render::start(&a, &i, &rules, &Request::new(&one, task)).unwrap();
        assert_eq!(finish(&mut run).unwrap(), "Wrote 1 frames.");
        assert_eq!((run.progress.done, run.progress.total), (1, 1));
        let r = render::receipt(&one, run.progress.version.as_ref().unwrap()).unwrap();
        assert_eq!((r.status, r.frames.done, r.frames.of), (status, 1, 1));
    }
}

/// Not a test of its own: installs both examples into `SIGHTLINE_ADDON_DEMO`
/// (a new folder, used as a temporary `LOCALAPPDATA`) and leaves a list beside
/// them, to look at the page by eye:
///
/// ```powershell
/// $env:SIGHTLINE_ADDON_DEMO = "<new folder>"
/// cargo test -p sightline-addon-examples -- --ignored installed_examples
/// ```
#[test]
#[ignore = "writes to the folder in SIGHTLINE_ADDON_DEMO"]
fn installed_examples() {
    let out =
        PathBuf::from(std::env::var_os("SIGHTLINE_ADDON_DEMO").expect("SIGHTLINE_ADDON_DEMO"));
    assert!(!out.exists(), "{} is already there", out.display());
    let w = World::new("demo");
    for (id, _) in NAMES {
        w.install(id);
    }
    copy(&w.dir.0.join("addons"), &out.join("Sightline/addons"));
    let list = out.join("list");
    fs::create_dir_all(&list).unwrap();
    for v in w.versions.values().flatten() {
        let file = v["package"].as_str().unwrap();
        fs::copy(w.dir.0.join(file), list.join(file)).unwrap();
    }
    fs::write(list.join("catalog.json"), w.list().to_string()).unwrap();
}

/// Follows a shared render, and presses Cancel once `cancel_at` pictures are
/// drawn.
#[derive(Default)]
struct Watcher {
    cancel_at: Option<u64>,
    cancelled: bool,
    steps: Vec<Step>,
    /// How many pictures were asked for each time.
    drawn: Vec<u64>,
    /// Done while the other computers draw.
    meanwhile: Option<Box<dyn Fn()>>,
}

impl Follow for Watcher {
    fn run(&mut self, step: Step, run: &mut Run, each: &mut dyn FnMut(&Run)) -> Result<String> {
        self.steps.push(step);
        until("a step", || {
            let end = run.poll();
            each(run);
            end
        })
    }

    fn draw(&mut self, draw: &mut Draw) -> Result<String> {
        if let Some(f) = self.meanwhile.take() {
            f();
        }
        let out = until("the other computers", || {
            let end = draw.poll();
            let done = draw.status.as_ref().map_or(0, |s| s.done);
            if self.cancel_at.is_some_and(|n| done >= n) {
                self.cancelled = true;
                draw.cancel();
            }
            end
        });
        self.drawn.push(draw.status.as_ref().map_or(0, |s| s.of));
        out
    }

    fn cancelled(&self) -> bool {
        self.cancelled
    }
}

/// Everything a shared render needs, with two pretend computers.
struct Sharing {
    w: World,
    a: Addons,
    renderer: Installed,
    sharer: Installed,
    folder: PathBuf,
    list: PathBuf,
    on: On,
}

impl Sharing {
    fn new(name: &str) -> Sharing {
        let w = World::new(name);
        let a = w.addons();
        let renderer = w.install("example-renderer").installed;
        let sharer = w.install("example-share").installed;
        let folder = w.shot("render");
        let list = w.dir.0.join("renders.json");
        renders::remember_made(&list, &folder, &renderer.key).unwrap();
        let c = Arc::new(w.catalog());
        let rules = Rules {
            sockets: &SOCKETS,
            list: &|| Some(c.clone()),
        };
        for name in ["Studio", "Laptop"] {
            let typed = Typed::new(name).unwrap();
            setup::act_with(&a, &sharer, &rules, "add", Some(&typed)).unwrap();
        }
        let on = On {
            this_pc: true,
            computers: vec!["0".into(), "1".into()],
            way: "plain".into(),
        };
        Sharing {
            w,
            a,
            renderer,
            sharer,
            folder,
            list,
            on,
        }
    }

    /// How the pretend computers behave.
    fn act(&self, how: Value) {
        let file = self.a.data_dir(&self.sharer.key).join("act.json");
        fs::write(file, how.to_string()).unwrap();
    }

    fn site<T>(&self, work: impl FnOnce(&mut Site) -> T) -> Result<T> {
        let c = Arc::new(self.w.catalog());
        let rules = Rules {
            sockets: &SOCKETS,
            list: &|| Some(c.clone()),
        };
        let (a, i) = (&self.a, &self.renderer);
        let mut site = Site::open(a, &rules, i, &self.list, &self.folder, &|| false)?;
        Ok(work(&mut site))
    }

    fn share(&self, task: Task, watch: &mut Watcher) -> Result<String> {
        let request = Request::new(&self.folder, task);
        self.site(|s| s.share(&request, &self.sharer, &self.on, watch))?
    }

    fn receipt(&self, version: &str) -> Receipt {
        render::receipt(&self.folder, version).unwrap()
    }

    /// Nothing of the job stays outside the render folder, and no request
    /// with paths of this PC in it.
    fn nothing_left(&self) {
        let work = self.a.root().join(".work/example-renderer");
        assert_eq!(fs::read_dir(work).unwrap().count(), 0);
        assert!(!mentions(
            &self.folder.join(".sent"),
            "sightline-share-request"
        ));
    }
}

fn first() -> Task {
    Task::Finish {
        version: "001-example".into(),
    }
}

/// From the look at the computers to the clip.
#[test]
fn a_render_is_shared_from_scene_to_clip() {
    let s = Sharing::new("share");
    let c = Arc::new(s.w.catalog());
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(c.clone()),
    };
    let found = s.a.scan();
    assert_eq!(
        share::partner(&found, &s.renderer, &rules).map(|i| &i.key),
        Some(&s.sharer.key)
    );
    // One added by a link could call itself anything.
    let mut linked = s.sharer.clone();
    linked.origin = Origin::Github(Repo::new("someone", "thing").unwrap());
    assert!(!share::draws_for(&linked, &s.renderer));
    let all = share::look(&rules, &s.a, &s.sharer).unwrap();
    assert_eq!(all.computers[1].name, "Laptop");
    assert_eq!(Where::All.on(&all), Ok(Some(s.on.clone())));
    s.act(json!({"sick": true}));
    let e = share::look(&rules, &s.a, &s.sharer).unwrap_err();
    assert_eq!(e.to_string(), "The list of your computers can't be read.");

    s.act(json!({}));
    let mut watch = Watcher::default();
    assert_eq!(s.share(Task::Make, &mut watch).unwrap(), "Wrote 4 frames.");
    assert_eq!(watch.steps, [Step::Pack, Step::Collect, Step::Render]);
    assert_eq!(watch.drawn, [4]);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
    assert!(!s.folder.join(".sent").exists());
    assert!(
        s.folder
            .join("versions/001-example/records/00004.json")
            .is_file(),
        "they came from there"
    );
    // Nothing is missing: nobody is asked.
    let mut watch = Watcher::default();
    s.share(first(), &mut watch).unwrap();
    assert_eq!(watch.steps, [Step::Pack, Step::Render]);
    // The locks are free again.
    s.site(|_| ()).unwrap();
}

/// While a clip is with the other computers, another process can't render in
/// its folder, and can't change what is being sent.
#[test]
fn another_process_changes_nothing_while_a_render_is_shared() {
    const WORLD: &str = "SIGHTLINE_TEST_SHARED";
    if let Some(dir) = std::env::var_os(WORLD) {
        // The other process.
        let dir = PathBuf::from(dir);
        let a = Addons::new(dir.join("addons"), None);
        let i = a.check(&key("example-renderer")).unwrap();
        let c = Arc::new(World::new("shared-list").catalog());
        let rules = Rules {
            sockets: &SOCKETS,
            list: &|| Some(c.clone()),
        };
        let (list, folder) = (dir.join("renders.json"), dir.join("render"));
        let site = Site::open(&a, &rules, &i, &list, &folder, &|| false);
        if std::env::var_os("SIGHTLINE_TEST_OVER").is_some() {
            site.unwrap();
            return;
        }
        let e = site.err().expect("the folder is taken");
        assert!(e.to_string().contains("Another render"), "{e:#}");

        let mut job = Vec::new();
        let mut todo = vec![dir.join("addons/.work/example-renderer")];
        while let Some(at) = todo.pop() {
            for e in fs::read_dir(at).unwrap().flatten() {
                if e.path().is_dir() {
                    todo.push(e.path());
                } else if e.path().components().any(|c| c.as_os_str() == "into") {
                    job.push(e.path());
                }
            }
        }
        assert!(job.iter().any(|f| f.ends_with("job/job.json")), "{job:?}");
        assert!(
            job.len() > 2,
            "job.json, packed.json and the scene: {job:?}"
        );
        for f in job {
            let before = fs::read(&f).unwrap();
            assert!(fs::write(&f, "another").is_err(), "{}", f.display());
            assert!(fs::File::options().append(true).open(&f).is_err());
            assert!(fs::rename(&f, f.with_extension("x")).is_err());
            assert!(fs::remove_file(&f).is_err());
            assert_eq!(fs::read(&f).unwrap(), before);
        }
        return;
    }
    let s = Sharing::new("shared");
    let world = s.w.dir.0.clone();
    let other = move |over: bool| {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args([
            "--exact",
            "another_process_changes_nothing_while_a_render_is_shared",
        ]);
        c.env(WORLD, &world);
        if over {
            c.env("SIGHTLINE_TEST_OVER", "1");
        }
        let out = c.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && said.contains("1 passed"), "{said}");
    };
    let now = other.clone();
    let mut watch = Watcher {
        meanwhile: Some(Box::new(move || now(false))),
        ..Watcher::default()
    };
    assert_eq!(s.share(Task::Make, &mut watch).unwrap(), "Wrote 4 frames.");
    assert!(watch.meanwhile.is_none(), "the other process has tried");
    // Afterwards the folder is free for it.
    other(true);
}

/// What was drawn before a cancel is in the version, and only the rest is
/// drawn afterwards.
#[test]
fn a_cancelled_render_goes_on_later() {
    let s = Sharing::new("share-cancel");
    s.act(json!({"slow": 300}));
    let mut watch = Watcher {
        cancel_at: Some(1),
        ..Watcher::default()
    };
    let e = s.share(Task::Make, &mut watch).unwrap_err();
    assert_eq!(e.to_string(), CANCELLED);
    assert_eq!(watch.steps, [Step::Pack, Step::Collect]);
    let r = s.receipt("001-example");
    let there = r.frames.done;
    assert!(r.status == Outcome::Partial && (1..4).contains(&there));
    s.nothing_left();

    s.act(json!({}));
    let mut watch = Watcher::default();
    s.share(first(), &mut watch).unwrap();
    assert_eq!(watch.drawn, [4 - there]);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
    assert!(!s.folder.join(".sent").exists());
}

/// Pictures that wait stay for the next time, and damaged ones are drawn
/// again.
#[test]
fn only_good_pictures_get_into_the_version() {
    let s = Sharing::new("share-bad");
    s.act(json!({"wait": [2]}));
    let e = s.share(Task::Make, &mut Watcher::default()).unwrap_err();
    assert!(e.to_string().contains("1 pictures wait"), "{e}");
    assert_eq!(s.receipt("001-example").frames.done, 3);
    s.nothing_left();
    let mut sent = fs::read_dir(s.folder.join(".sent")).unwrap().flatten();
    let out = sent.next().unwrap().path().join("out");
    assert!(out.join("frames/000002.png").is_file());
    assert!(!out.join("frames/000001.png").exists());

    // Damaged each time: it doesn't go on for ever.
    s.act(json!({"spoil": [2]}));
    let mut watch = Watcher::default();
    let e = s.share(first(), &mut watch).unwrap_err();
    assert!(
        e.to_string().contains("1 pictures are still missing"),
        "{e}"
    );
    assert_eq!(watch.drawn, [1, 1]);
    // This PC draws what is missing, and the folder goes with the version.
    s.act(json!({}));
    let request = Request::new(&s.folder, first());
    let mut watch = Watcher::default();
    let ran = s
        .site(|site| {
            site.leftovers("001-example", &request.paths, &mut watch)?;
            site.run(Step::Render, &request, &mut watch)
        })
        .unwrap();
    ran.unwrap().words.unwrap();
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
    assert!(!s.folder.join(".sent").exists());
}

/// A Sightline that doesn't offer sharing takes nothing from `.sent`, whatever
/// the folder and the renderer's manifest say: anybody could have put it
/// there.
#[test]
fn without_sharing_nothing_is_brought_in() {
    let s = Sharing::new("share-not-offered");
    s.act(json!({"wait": [2]}));
    s.share(Task::Make, &mut Watcher::default()).unwrap_err();
    let sent = s.folder.join(".sent");
    let there = files_in(&sent);
    assert!(there > 0);

    let c = Arc::new(s.w.catalog());
    let rules = Rules {
        sockets: &OFFERED,
        list: &|| Some(c.clone()),
    };
    let mut request = Request::new(&s.folder, first());
    let mut watch = Watcher::default();
    let mut site = Site::open(&s.a, &rules, &s.renderer, &s.list, &s.folder, &|| false).unwrap();
    let paths = request.paths.clone();
    site.leftovers("001-example", &paths, &mut watch).unwrap();
    let ran = site.run(Step::Render, &request, &mut watch).unwrap();
    ran.words.unwrap();
    assert_eq!(watch.steps, [Step::Render]);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
    assert_eq!(files_in(&sent), there, "nor is anything there tidied up");

    request.task = Task::Collect {
        version: "001-example".into(),
        from: s.w.dir.0.join("from"),
    };
    let e = render::start(&s.a, &s.renderer, &rules, &request).unwrap_err();
    assert!(e.to_string().contains("other computers"), "{e}");
}

/// Sightline crashed after the pictures came: the next run brings them in,
/// before anything is drawn.
#[test]
fn what_an_earlier_run_left_is_brought_in() {
    let s = Sharing::new("share-left");
    s.act(json!({"wait": [1, 2, 3, 4]}));
    assert!(s.share(Task::Make, &mut Watcher::default()).is_err());
    let mut sent = fs::read_dir(s.folder.join(".sent")).unwrap().flatten();
    let sent = sent.next().unwrap().path();
    let job: Value = serde_json::from_slice(&fs::read(sent.join("job.json")).unwrap()).unwrap();
    let mark = fs::read(sent.join("sightline-folder.json")).unwrap();
    let mark: Value = serde_json::from_slice(&mark).unwrap();
    // Compared by the program, which had gone on alone.
    for f in [1, 3] {
        let png = fs::read(sent.join(format!("out/frames/{f:06}.png"))).unwrap();
        let sum: String = digest::digest(&digest::SHA256, &png)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let record = json!({"frame": f, "sha256": sum, "frames_id": job["frames_id"],
            "drawing": mark["drawing"], "way": job["way"], "drawn_with": "9".repeat(64)});
        fs::write(
            sent.join(format!("out/records/{f:06}.json")),
            record.to_string(),
        )
        .unwrap();
    }
    s.act(json!({}));
    let mut watch = Watcher::default();
    s.share(first(), &mut watch).unwrap();
    assert_eq!(
        watch.steps,
        [
            Step::Collect,
            Step::Pack,
            Step::Collect,
            Step::Pack,
            Step::Collect,
            Step::Render
        ]
    );
    // The two from before were drawn with something else, so they went.
    assert_eq!(watch.drawn, [2, 2]);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
}

/// The renderer couldn't take the pictures in: they stay, and nobody draws
/// them again.
#[test]
fn pictures_stay_when_the_renderer_fails_to_take_them_in() {
    let s = Sharing::new("share-kept");
    // The example writes each picture there first.
    let in_the_way = s.folder.join("versions/001-example/frames/part");
    let dir = in_the_way.clone();
    let mut watch = Watcher {
        meanwhile: Some(Box::new(move || fs::create_dir_all(&dir).unwrap())),
        ..Watcher::default()
    };
    s.share(Task::Make, &mut watch).unwrap_err();
    assert_eq!(
        (&watch.drawn[..], watch.steps.last()),
        (&[4][..], Some(&Step::Collect))
    );
    let mut sent = fs::read_dir(s.folder.join(".sent")).unwrap().flatten();
    let out = sent.next().unwrap().path().join("out");
    assert_eq!(
        (
            files_in(&out.join("frames")),
            files_in(&out.join("records"))
        ),
        (4, 4)
    );

    fs::remove_dir(&in_the_way).unwrap();
    let mut watch = Watcher::default();
    s.share(first(), &mut watch).unwrap();
    assert!(watch.drawn.is_empty(), "{:?}", watch.drawn);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);
}

/// Pictures that are drawn in two ways never meet in one version.
#[test]
fn a_version_is_drawn_in_one_way() {
    let mut s = Sharing::new("share-ways");
    s.act(json!({"ways": {"1": "other"}, "stop_after": 2}));
    let other = On {
        this_pc: false,
        computers: vec!["1".into()],
        way: "other".into(),
    };
    let plain = std::mem::replace(&mut s.on, other.clone());
    s.share(Task::Make, &mut Watcher::default()).unwrap_err();
    assert_eq!(s.receipt("001-example").frames.done, 2);
    // This PC doesn't add its own, nor does a computer that draws like it.
    let request = Request::new(&s.folder, first());
    let ran = s.site(|site| site.run(Step::Render, &request, &mut Watcher::default()));
    let e = ran.unwrap().unwrap().words.unwrap_err();
    assert!(e.to_string().contains("another kind of computer"), "{e}");
    s.on = On {
        this_pc: true,
        computers: vec!["0".into()],
        ..plain
    };
    let mut watch = Watcher::default();
    let e = s.share(first(), &mut watch).unwrap_err();
    assert!(e.to_string().contains("another kind of computer"), "{e}");
    assert!(watch.drawn.is_empty(), "nothing was sent");
    assert_eq!(s.receipt("001-example").frames.done, 2);

    // The one that began it goes on, and this PC only makes the clip.
    s.act(json!({"ways": {"1": "other"}}));
    s.on = other.clone();
    let mut watch = Watcher::default();
    s.share(first(), &mut watch).unwrap();
    assert_eq!(watch.drawn, [2]);
    assert_eq!(s.receipt("001-example").status, Outcome::Done);

    // It draws differently now, and nobody had asked again.
    s.act(json!({}));
    let mut watch = Watcher::default();
    let e = s.share(Task::Make, &mut watch).unwrap_err();
    assert!(e.to_string().contains("draws in another way"), "{e}");
    // That version has no picture yet, so it can go anywhere.
    s.on = On {
        computers: vec!["0".into(), "1".into()],
        ..s.on.clone()
    };
    s.on.way = "plain".into();
    let second = Task::Finish {
        version: "002-example".into(),
    };
    s.share(second, &mut Watcher::default()).unwrap();
    assert_eq!(s.receipt("002-example").status, Outcome::Done);
}

/// A new version from a scene that was made again, here and elsewhere. What
/// is there stays as it is.
#[test]
fn a_shot_is_prepared_again() {
    let s = Sharing::new("share-anew");
    let base = |version: &str| {
        let file = s.folder.join("versions").join(version).join("scene.blend");
        let scene: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        scene["base"].as_u64().unwrap()
    };
    let share = |request: &Request| {
        let mut watch = Watcher::default();
        s.site(|site| site.share(request, &s.sharer, &s.on, &mut watch))
            .unwrap()
            .unwrap();
    };
    let mut request = Request::new(&s.folder, Task::Make);
    share(&request);
    share(&request);
    assert_eq!((base("001-example"), base("002-example")), (1, 1));
    request.anew = true;
    share(&request);
    assert_eq!((base("001-example"), base("003-example")), (1, 2));
    assert_eq!(s.receipt("003-example").status, Outcome::Done);
    let ran = s.site(|site| site.run(Step::Render, &request, &mut Watcher::default()));
    ran.unwrap().unwrap().words.unwrap();
    assert_eq!((base("002-example"), base("004-example")), (1, 3));

    // Only for a new version, and only with an add-on that can.
    let start = |i: &Installed, request: &Request| {
        let c = Arc::new(s.w.catalog());
        let rules = Rules {
            sockets: &SOCKETS,
            list: &|| Some(c.clone()),
        };
        let e = render::start(&s.a, i, &rules, request).unwrap_err();
        assert!(e.to_string().contains("prepared again"), "{e}");
    };
    let mut older = s.renderer.clone();
    older.manifest.renderer.as_mut().unwrap().anew = None;
    start(&older, &request);
    request.task = first();
    start(&s.renderer, &request);
}

/// Nothing leaves this PC but a scene that was made here.
#[test]
fn only_a_scene_made_here_is_shared() {
    let s = Sharing::new("share-refused");
    s.act(json!({"other_code": true}));
    let e = s.share(Task::Make, &mut Watcher::default()).unwrap_err();
    assert!(e.to_string().contains("don't fit together"), "{e}");
    s.act(json!({}));
    // Swapped between two runs.
    let scene = s.folder.join("versions/001-example/scene.blend");
    let good = fs::read(&scene).unwrap();
    fs::write(&scene, "somebody else's").unwrap();
    let mut watch = Watcher::default();
    let e = s.share(first(), &mut watch).unwrap_err();
    assert!(
        e.to_string().contains("can only be drawn on this PC"),
        "{e}"
    );
    assert!(watch.steps.is_empty(), "nothing was started");
    // Put back in time, it is still the one that was noted.
    fs::write(&scene, good).unwrap();
    s.share(first(), &mut Watcher::default()).unwrap();

    // A folder from elsewhere.
    let other = s.w.shot("elsewhere");
    let c = Arc::new(s.w.catalog());
    let rules = Rules {
        sockets: &SOCKETS,
        list: &|| Some(c.clone()),
    };
    let mut site = Site::open(&s.a, &rules, &s.renderer, &s.list, &other, &|| false).unwrap();
    let request = Request::new(&other, Task::Make);
    let mut watch = Watcher::default();
    assert!(site.share(&request, &s.sharer, &s.on, &mut watch).is_err());
    assert!(watch.steps.is_empty());
}
