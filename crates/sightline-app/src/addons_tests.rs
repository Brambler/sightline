//! The page used the way a player uses it: what it draws is searched for a
//! button's words and clicked there, with egui running without a window.
//! Installs are real ones in the test's own folder; no add-on program runs
//! here (the examples' own tests do that).

use std::fs;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sightline_addons::unpack::system;

use super::*;
use crate::test_dir::TestDir;

fn sha(bytes: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, bytes);
    d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn manifest(id: &str, name: &str, version: &str) -> Value {
    json!({"format": "sightline-addon", "manifest": 1, "id": id, "name": name, "publisher": "Someone",
        "version": version, "about": "Finds plays.", "program": "tool.exe", "uses": {"live": 2},
        "live": {"asks": ["move", "names"]}})
}

/// Packs a manifest and a stand-in for a program into `zip`.
fn pack(dir: &Path, zip: &Path, m: &Value) -> (usize, String) {
    let build = dir.join("build");
    fs::create_dir_all(&build).unwrap();
    fs::write(build.join("addon.json"), m.to_string()).unwrap();
    fs::write(
        build.join("tool.exe"),
        format!("not a program {}", m["version"]),
    )
    .unwrap();
    let _ = fs::remove_file(zip);
    let ok = sightline_addons::run::quiet(system("tar.exe").unwrap())
        .current_dir(&build)
        .args(["-a", "-c", "-f"])
        .arg(zip)
        .args(["addon.json", "tool.exe"])
        .status();
    assert!(ok.unwrap().success());
    let bytes = fs::read(zip).unwrap();
    (bytes.len(), sha(&bytes))
}

struct Player {
    dir: TestDir,
    page: AddonPage,
    ctx: egui::Context,
    time: f64,
}

impl Player {
    fn new(name: &str) -> Player {
        let dir = TestDir::new(&format!("addon-page-{name}"));
        list(&dir, &["1.0.0"], json!([]));
        let repo = dir.join(STAND_IN).join("some/thing");
        fs::create_dir_all(&repo).unwrap();
        release(&dir, "0.5.0", &manifest("thing", "Thing", "0.5.0"));
        let page = AddonPage::new(Engine::new(
            dir.join("addons"),
            None,
            Some(dir.join("catalog.json")),
        ));
        let mut p = Player {
            dir,
            page,
            ctx: egui::Context::default(),
            time: 0.0,
        };
        p.page.start(Job::Read);
        p.wait();
        p
    }

    fn wait(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.page.is_working() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// One frame: every text on the page and where it is, and the click.
    fn frame(&mut self, events: Vec<egui::Event>) -> (Vec<(String, egui::Pos2)>, Option<Act>) {
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 900.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let (ctx, mut act) = (self.ctx.clone(), None);
        let page = &mut self.page;
        let mut out = ctx.run_ui(input, |ui| act = act.take().or(draw(ui, page)));
        // Nothing paints here, and egui panics if these are dropped.
        out.textures_delta.clear();
        fn texts(s: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match s {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_owned(),
                    t.visual_bounding_rect().center(),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        (found, act)
    }

    fn sees(&mut self) -> Vec<String> {
        self.frame(vec![]).0.into_iter().map(|t| t.0).collect()
    }

    fn has(&mut self, words: &str) -> bool {
        self.sees().iter().any(|t| t.contains(words))
    }

    /// Click the `n`th place that says `words` exactly, and let what it
    /// starts finish.
    #[track_caller]
    fn click_nth(&mut self, words: &str, n: usize) {
        self.frame(vec![]);
        let (all, _) = self.frame(vec![]);
        let places: Vec<_> = all.iter().filter(|t| t.0 == words).collect();
        let Some((_, pos)) = places.get(n) else {
            panic!("no {words:?} in {all:?}")
        };
        let pos = *pos;
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![press(true)]);
        let (_, act) = self.frame(vec![press(false)]);
        self.page
            .act(act.unwrap_or_else(|| panic!("{words:?} did nothing")));
        self.wait();
    }

    #[track_caller]
    fn click(&mut self, words: &str) {
        self.click_nth(words, 0);
    }

    fn engine(&self) -> &Engine {
        &self.page.engine
    }

    fn note(&self) -> Option<(String, bool)> {
        lock_tolerant(&self.page.shared).note.clone()
    }
}

/// Writes the list with these versions of one add-on.
fn list(dir: &Path, versions: &[&str], stopped: Value) {
    list_of(dir, versions, stopped, |_| ());
}

/// The same, with changes to the manifest.
fn list_of(dir: &Path, versions: &[&str], stopped: Value, change: fn(&mut Value)) {
    let vs: Vec<Value> = versions
        .iter()
        .map(|v| {
            let file = format!("tool-{v}.zip");
            let mut m = manifest("tool", "Play finder", v);
            change(&mut m);
            let (size, sha) = pack(dir, &dir.join(&file), &m);
            let asks = m["live"]["asks"].as_array().cloned().unwrap_or_default();
            json!({"version": v, "package": file, "size": size, "sha256": sha, "uses": m["uses"],
                   "asks": asks, "notes": format!("- Changed in {v}"),
                   "needs": []})
        })
        .collect();
    let c = json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "stopped": stopped, "addons": [
        {"id": "tool", "name": "Play finder", "publisher": "Someone", "about": "Finds plays.", "versions": vs}]});
    fs::write(dir.join("catalog.json"), c.to_string()).unwrap();
}

/// Publishes to the folder that plays GitHub.
fn release(dir: &Path, version: &str, m: &Value) {
    let name = "thing.sightline-addon.zip";
    let (size, sha) = pack(dir, &dir.join(STAND_IN).join("some/thing").join(name), m);
    let page = "https://github.com/Some/Thing/releases";
    let api = json!({"tag_name": version, "html_url": format!("{page}/tag/{version}"), "body": "Better.", "assets": [
        {"name": name, "size": size, "digest": format!("sha256:{sha}"),
         "browser_download_url": format!("{page}/download/{version}/{name}")}]});
    fs::write(
        dir.join(STAND_IN).join("some/thing/latest.json"),
        api.to_string(),
    )
    .unwrap();
}

fn key() -> Key {
    Key::listed("tool").unwrap()
}

#[test]
fn a_listed_add_on_from_install_to_removal() {
    let mut p = Player::new("listed");
    assert!(p.has("By Someone"));
    // One question first; Cancel installs nothing.
    p.click("Install");
    assert!(p.has("trust who made it"));
    assert!(p.has("It starts by only looking"));
    p.click("Cancel");
    assert!(p.engine().addons.scan().is_empty());
    p.click("Install");
    p.click("Install");
    assert_eq!(
        p.note(),
        Some(("Play finder 1.0.0 is installed.".into(), false))
    );
    assert!(p.has("Ready"));

    // Its switches are off until the player turns one on.
    assert!(p.engine().addons.state(&key()).allowed.is_empty());
    p.click("Details");
    p.click("See player names");
    let allowed = |p: &Player| {
        p.engine()
            .addons
            .state(&key())
            .allowed
            .into_iter()
            .collect::<Vec<_>>()
    };
    assert_eq!(allowed(&p), ["names"]);

    // An update shows what is new and keeps the switch.
    list(&p.dir, &["1.0.0", "1.1.0"], json!([]));
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Version 1.1.0 is out"));
    assert!(p.has("Changed in 1.1.0"));
    p.click("Update");
    assert!(p.has("Ready"));
    assert_eq!(allowed(&p), ["names"]);
    p.click("Turn off");
    assert!(p.has("Off"));
    p.click("Turn on");

    // A changed file: one button puts it right.
    let exe = p.engine().addons.root().join("tool/tool.exe");
    fs::write(&exe, "something else").unwrap();
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Its files have changed"));
    p.click("Repair");
    assert!(p.has("Ready"));
    let (note, _) = p.note().unwrap();
    assert!(
        note.contains("are now in") && note.contains("addon/tool.exe"),
        "{note}"
    );

    // Stopped: said why, and removed with one question.
    list(
        &p.dir,
        &["1.0.0", "1.1.0"],
        json!([{"id": "tool", "reason": "It lost files."}]),
    );
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Stopped: It lost files."));
    p.click("Remove");
    assert!(p.has("Moves it to Removed files. Press Empty there to free 0.1 MB."));
    p.click("Remove");
    assert_eq!(p.note(), Some(("Play finder is removed.".into(), false)));
    assert!(p.engine().addons.scan().is_empty());
    assert!(
        !p.sees().contains(&"Remove".to_owned()),
        "a stopped one that isn't there has no button"
    );
}

/// What the page says about its connection, and that a switch, an update and
/// a removal reach the list the channel reads.
#[test]
fn the_page_and_the_channel_share_one_list() {
    let mut p = Player::new("live");
    let live = p.engine().live.clone();
    assert!(live.now().programs.is_empty());
    p.click("Install");
    p.click("Install");
    let one = live.now().programs[0].clone();
    assert!(!one.may_move && !one.may_names);
    p.click("Details");
    p.click("Move the playhead and the camera");
    assert!(live.now().programs[0].may_move);

    // One line at most, the most important first.
    let mut told = LiveStatus {
        restart: vec![one.install.clone()],
        held: vec![
            (one.install.clone(), Ask::Move),
            (one.install.clone(), Ask::Edit),
        ],
        error: Some("The channel couldn't start.".into()),
        ..LiveStatus::default()
    };
    live.report(told.clone());
    assert!(p.has("The channel couldn't start.") && !p.has("Restart the app"));
    p.click("Try again");
    assert!(live.take_retry() && !live.take_retry());
    told.error = None;
    live.report(told.clone());
    assert!(p.has("Restart the app that uses it"));
    // Only beside a switch that is off.
    assert!(!p.has("It tried this"));
    p.click("Move the playhead and the camera");
    assert!(p.has("It tried this while it was off."));

    // The channel says that the program was changed: looked at once.
    fs::write(&one.program, "something else").unwrap();
    p.page.showing.store(true, Ordering::Relaxed);
    told.changed = vec![one.install.clone()];
    live.report(told);
    p.page.look_at_changed();
    p.wait();
    assert!(p.has("Its files have changed") && p.has("Repair installs version 1.0.0."));
    assert!(live.now().programs.is_empty());
    p.page.look_at_changed();
    assert!(!p.page.is_working());
    p.click("Repair");
    let two = live.now().programs[0].clone();
    assert!(two.install != one.install);

    p.click("Turn off");
    assert!(live.now().programs.is_empty());
    p.click("Turn on");
    assert_eq!(live.now().programs[0].install, two.install);
    p.click("Remove…");
    p.click("Remove");
    assert!(live.now().programs.is_empty() && live.now().unchecked.is_empty());
}

/// At the start nobody has opened the page.
#[test]
fn an_add_on_is_checked_without_the_page() {
    let mut p = Player::new("start");
    p.click("Install");
    p.click("Install");
    let page = AddonPage::new(Engine::new(
        p.dir.join("addons"),
        None,
        Some(p.dir.join("catalog.json")),
    ));
    let live = page.engine.live.clone();
    assert!(live.wants_check() && live.now().programs.is_empty());
    assert!(page.keep_live(false));
    let end = Instant::now() + Duration::from_secs(20);
    while page.keeping.load(Ordering::Relaxed) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(live.now().programs.len() == 1 && !live.wants_check());
    assert!(!page.is_working());
}

/// What the player sees of a removal: where it went, which files weren't the
/// add-on's own, what Empty deletes, and that a folder that isn't Sightline's
/// is left alone.
#[test]
fn a_removal_goes_to_the_trash_until_empty() {
    let mut p = Player::new("own-files");
    let root = p.engine().addons.root().to_path_buf();
    // Somebody's copy of a program, under a name that isn't on the list.
    let other = root.join("some-other");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("some-other.exe"), "x").unwrap();
    p.page.start(Job::Read);
    p.wait();
    assert!(!p.has("some-other"), "it is no business of the page's");
    assert!(!p.has("Removed files"), "nothing is in the trash");

    p.click("Install");
    p.click("Install");
    fs::create_dir(root.join("tool/mine")).unwrap();
    for f in ["a.txt", "b.txt", "c.txt"] {
        fs::write(root.join("tool/mine").join(f), "mine").unwrap();
    }
    let cache = p.engine().addons.cache_dir(&key());
    let fill = |marker: bool| {
        fs::create_dir_all(&cache).unwrap();
        let mark = json!({"format": "sightline-addon-folder", "what": "cache", "key": "tool", "folder": "tool"});
        let mark = if marker {
            mark.to_string()
        } else {
            "{}".into()
        };
        fs::write(cache.join("sightline-folder.json"), mark).unwrap();
        fs::write(cache.join("big"), vec![0; 3 * 1024 * 1024]).unwrap();
    };
    fill(true);
    p.page.start(Job::Read);
    p.wait();
    p.click("Details");
    p.click("Remove…");
    // Unticked, the cache stays and its place is told.
    p.click("Also delete its cache (3.0 MB)");
    p.click("Remove");
    let (note, failed) = p.note().unwrap();
    let mine = "addon/mine/a.txt, addon/mine/b.txt, addon/mine/c.txt";
    assert!(!failed && note.contains(mine), "{note}");
    let kept = format!("What it made is still in {}", cache.display());
    assert!(note.contains(&kept), "{note}");
    assert!(cache.join("big").exists() && !root.join("tool").exists());
    assert!(p.has("Removed files: 0.1 MB"));

    // Ticked, as it is at first, the cache goes at once; one without the
    // marker stays, and the page says why.
    for marker in [true, false] {
        p.click("Install");
        p.click("Install");
        fill(marker);
        p.click("Remove…");
        assert_eq!(p.has("Also delete its cache"), marker);
        p.click("Remove");
        assert_eq!(cache.exists(), !marker);
        let (note, _) = p.note().unwrap();
        assert_eq!(note.contains("Its cache wasn't deleted"), !marker, "{note}");
    }

    // Empty names what it deletes; Cancel deletes nothing.
    let trash = p.engine().addons.trash().unwrap();
    assert_eq!(trash.len(), 3);
    let at = trash.iter().find(|t| !t.changed.is_empty()).unwrap();
    let mine = at.dir.join("addon/mine/a.txt");
    p.click("Empty");
    for words in [
        "Empty removed files?",
        "This deletes 0.1 MB for good:",
        "Play finder 1.0.0 · 0.1 MB",
        "addon/mine/a.txt\naddon/mine/b.txt\naddon/mine/c.txt",
    ] {
        assert!(p.has(words), "{words}: {:?}", p.sees());
    }
    p.click("Cancel");
    assert_eq!(p.engine().addons.trash().unwrap(), trash);
    // Something changed since the question: that one stays.
    p.click("Empty");
    fs::write(&mine, "mine, and longer").unwrap();
    p.click("Empty");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("Look again"), "{note}");
    assert_eq!(fs::read(&mine).unwrap(), b"mine, and longer");
    assert_eq!(p.engine().addons.trash().unwrap().len(), 1);
    p.click("Empty");
    p.click("Empty");
    assert!(!mine.exists() && !p.has("Removed files"));
    assert_eq!(fs::read(other.join("some-other.exe")).unwrap(), b"x");
}

/// What the list offers is another package by the time the player says yes to
/// the one they were shown.
#[test]
fn an_offer_that_changed_is_asked_about_again() {
    let mut p = Player::new("offer");
    let good = fs::read_to_string(p.dir.join("catalog.json")).unwrap();
    let changes = [
        (
            "\"publisher\":\"Someone\"",
            "\"publisher\":\"Someone else\"",
        ),
        (
            "\"needs\":[]",
            "\"needs\":[{\"id\":\"thing\",\"name\":\"Thing\"}]",
        ),
        ("\"asks\":[\"move\",\"names\"]", "\"asks\":[\"move\"]"),
    ];
    for (from, to) in changes {
        p.click("Install");
        let new = good.replace(from, to);
        assert_ne!(new, good, "{from}");
        fs::write(p.dir.join("catalog.json"), new).unwrap();
        p.click("Install");
        let (note, failed) = p.note().unwrap();
        assert!(failed && note.contains("Look again"), "{to}: {note}");
        assert!(p.engine().addons.scan().is_empty());
        fs::write(p.dir.join("catalog.json"), &good).unwrap();
        p.page.start(Job::Read);
        p.wait();
    }
    // Another version, and the same for Update.
    p.click("Install");
    list(&p.dir, &["1.0.0", "1.1.0"], json!([]));
    p.click("Install");
    assert!(p.engine().addons.scan().is_empty());
    p.click("Install");
    p.click("Install");
    list(&p.dir, &["1.1.0", "1.2.0"], json!([]));
    p.page.start(Job::Read);
    p.wait();
    list(&p.dir, &["1.1.0", "1.2.0", "1.3.0"], json!([]));
    p.click("Update");
    assert!(p.note().unwrap().1);
    p.click("Update");
    let now = p.engine().addons.check(&key()).unwrap();
    assert_eq!(now.manifest.version.to_string(), "1.3.0");
}

/// With the list there but unreadable from the start, nobody can tell which
/// add-ons were stopped: none is started, and the page says so.
#[test]
fn an_unreadable_list_starts_nothing() {
    let mut p = Player::new("no-list");
    p.click("Install");
    p.click("Install");
    let which = Which(key(), p.engine().addons.stamp(&key()).unwrap());
    let good = fs::read(p.dir.join("catalog.json")).unwrap();
    fs::write(p.dir.join("catalog.json"), "{").unwrap();
    // The list this Sightline read before still counts.
    p.page.start(Job::Read);
    p.wait();
    let ready = |e: &Engine| e.with_rules(|r| r.ready(&e.addons, &key()).map(|_| ()));
    ready(p.engine()).unwrap();
    // The next start has none.
    let engine = || Engine::new(p.dir.join("addons"), None, Some(p.dir.join("catalog.json")));
    let e = engine();
    e.read(&AtomicBool::new(true));
    assert!(ready(&e).is_err());
    let no = |job| {
        let r = e.run(&job, None, &AtomicBool::new(false), &mut |_, _| {});
        r.err().map(|e| e.to_string())
    };
    let said = no(Job::Setup(which, "row".into(), None)).unwrap();
    assert!(said.contains("without the list"), "{said}");
    p.page = AddonPage::new(engine());
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Your add-ons don't start"));
    fs::write(p.dir.join("catalog.json"), good).unwrap();
    p.page.start(Job::Read);
    p.wait();
    assert!(!p.has("Your add-ons don't start"));
    // Nor without any list: a version it stopped would start again.
    p.page = AddonPage::new(Engine::new(p.dir.join("addons"), None, None));
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Your add-ons don't start") && ready(p.engine()).is_err());
}

/// What was asked or shown was about an install that is gone by now.
#[test]
fn an_answer_never_counts_for_another_install() {
    let mut p = Player::new("stale");
    p.click("Install");
    p.click("Install");
    p.click("Details");
    // The other Sightline updates it behind this page's back.
    let other = |p: &Player, versions: &[&str]| {
        list(&p.dir, versions, json!([]));
        let e = Engine::new(p.dir.join("addons"), None, Some(p.dir.join("catalog.json")));
        e.read(&AtomicBool::new(true));
        let r = e.run(
            &Job::Install(key(), None),
            None,
            &AtomicBool::new(false),
            &mut |_, _| {},
        );
        assert!(r.is_ok());
    };
    p.click("Remove…");
    other(&p, &["1.0.0", "1.1.0"]);
    p.click("Remove");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("Look again"), "{note}");
    assert!(p.engine().addons.check(&key()).is_ok());
    // A switch, and turning it off.
    for (n, button) in ["See player names", "Turn off"].into_iter().enumerate() {
        other(&p, &["1.0.0", "1.1.0", ["1.2.0", "1.3.0"][n]]);
        p.click(button);
        let (note, failed) = p.note().unwrap();
        assert!(failed && note.contains("Look again"), "{note}");
        let state = p.engine().addons.state(&key());
        assert!(state.on && state.allowed.is_empty());
    }
    // Already before the question comes up.
    other(&p, &["1.0.0", "1.4.0"]);
    p.click("Remove…");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("Look again"), "{note}");
    assert!(!p.has("Also delete") && !p.has("Moves it to"));
    // A damaged one can still be told from the next.
    let record = p.engine().addons.root().join("tool/installed.json");
    fs::write(record, "{}").unwrap();
    p.page.start(Job::Read);
    p.wait();
    p.click("Remove…");
    p.click("Remove");
    let (note, failed) = p.note().unwrap();
    assert!(!failed && note.contains("tool.exe"), "{note}");
}

/// The list stops a version after this page was drawn: neither a setup row's
/// button nor a removal starts it any more. Sightline makes the cache folder a
/// moment before it starts a program, so that tells.
#[test]
fn a_version_stopped_while_the_page_is_open_never_starts() {
    let mut p = Player::new("stopped");
    p.page.showing.store(true, Ordering::Relaxed);
    let mut m = manifest("tool", "Play finder", "1.0.0");
    m["uses"] = json!({"setup": 1});
    m.as_object_mut().unwrap().remove("live");
    let (size, sha) = pack(&p.dir, &p.dir.join("tool-1.0.0.zip"), &m);
    let publish = |p: &Player, stopped: Value| {
        let c = json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "stopped": stopped, "addons": [
            {"id": "tool", "name": "Play finder", "publisher": "Someone", "about": "Finds plays.", "versions": [
                {"version": "1.0.0", "package": "tool-1.0.0.zip", "size": size, "sha256": sha,
                 "uses": {"setup": 1}, "asks": [], "needs": []}]}]});
        fs::write(p.dir.join("catalog.json"), c.to_string()).unwrap();
    };
    let stop = json!([{"id": "tool", "versions": ["1.0.0"], "reason": "It is harmful."}]);
    let cache = p.engine().addons.cache_dir(&key());
    for stopped in [false, true] {
        publish(&p, json!([]));
        p.page.start(Job::Read);
        p.wait();
        p.click("Install");
        p.click("Install");
        let which = Which(key(), p.engine().addons.stamp(&key()).unwrap());
        let jobs = [
            Job::Setup(which.clone(), "row".into(), None),
            Job::Remove {
                which,
                cache: false,
            },
        ];
        for job in jobs {
            publish(&p, json!([]));
            p.page.start(Job::Read);
            p.wait();
            fs::remove_dir_all(&cache).unwrap();
            if stopped {
                publish(&p, stop.clone());
            }
            p.page.start(job.clone());
            p.wait();
            assert_eq!(cache.exists(), !stopped, "{job:?}");
            if stopped && matches!(job, Job::Setup(..)) {
                let (note, failed) = p.note().unwrap();
                assert!(failed && note.contains("It is harmful"), "{note}");
            }
        }
        assert!(p.engine().addons.scan().is_empty());
    }
}

/// The same for a linked one whose question is open.
#[test]
fn a_link_stopped_while_its_question_is_open_isnt_installed() {
    let mut p = Player::new("stopped-link");
    p.page.link = "https://github.com/Some/Thing".into();
    p.click("Add");
    let stop = json!([{"repository": "some/thing", "reason": "It steals."}]);
    list(&p.dir, &["1.0.0"], stop);
    p.click("Install anyway");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("It steals"), "{note}");
    assert!(p.engine().addons.scan().is_empty());
}

#[test]
fn one_that_sends_files_away_says_so_before_it_is_installed() {
    let mut p = Player::new("sends");
    list_of(&p.dir, &["1.0.0"], json!([]), |m| {
        m["uses"] = json!({"setup": 1, "share": 2});
        m["share"] = json!({"draws_for": "example-renderer"});
        m.as_object_mut().unwrap().remove("live");
    });
    p.page.start(Job::Read);
    p.wait();
    p.click("Install");
    assert!(p.has("It sends files to the computers you connect."));
    assert!(!p.has("It starts by only looking"));
}

/// Only a folder of the very name plays GitHub, not one that people have.
#[test]
fn a_folder_named_github_is_not_the_internet() {
    let dir = TestDir::new("addon-page-stand-in");
    fs::create_dir_all(dir.join("GitHub/some/thing")).unwrap();
    let list = dir.join("catalog.json");
    assert_eq!(stand_in(&list), None);
    let engine = || Engine::new(dir.join("addons"), None, Some(list.clone()));
    let says = |e: &Engine| {
        let problems = e.read(&AtomicBool::new(true)).problems;
        problems.iter().any(|p| p.contains("not from the internet"))
    };
    let internet = engine();
    fs::create_dir_all(dir.join(STAND_IN)).unwrap();
    assert_eq!(stand_in(&list), Some(dir.join(STAND_IN)));
    // The page says which one is in use, not which folder is there now.
    let folder = engine();
    assert!(!says(&internet) && says(&folder));
    fs::remove_dir(dir.join(STAND_IN)).unwrap();
    assert!(!says(&internet) && says(&folder));
}

/// Closing the page lets a question go without a job, which would end with
/// running add-ons' programs. So does a question that comes up after it.
#[test]
fn closing_the_page_lets_a_question_go() {
    for closed_before in [false, true] {
        let mut p = Player::new(&format!("close-{closed_before}"));
        let work = p.engine().addons.root().join(".work/gh-some.thing");
        p.page.follow(!closed_before);
        p.wait();
        p.page
            .start(Job::AddLink("https://github.com/Some/Thing".into()));
        p.wait();
        assert!(work.exists() && lock_tolerant(&p.page.shared).question.is_some());
        p.page.follow(false);
        assert!(!p.page.is_working());
        assert!(lock_tolerant(&p.page.shared).question.is_none());
        let end = Instant::now() + Duration::from_secs(20);
        while work.exists() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The link of an approved add-on's own repository leads to the list, before
/// anything is asked of GitHub.
#[test]
fn an_approved_add_ons_link_leads_to_the_list() {
    let mut p = Player::new("approved-link");
    let file = p.dir.join("catalog.json");
    let mut c: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let there = "https://github.com/Some/Tool/releases/download/v1.0.0/tool.zip";
    c["addons"][0]["versions"][0]["package"] = there.into();
    fs::write(&file, c.to_string()).unwrap();
    let mut add = |link: &str| {
        p.page.start(Job::AddLink(link.into()));
        p.wait();
        assert!(lock_tolerant(&p.page.shared).question.is_none());
        p.note().unwrap()
    };
    let words = "Play finder is on the approved list above. Install it from there.";
    let (note, failed) = add("https://github.com/some/tool/");
    assert!(failed && note.ends_with(words), "{note}");
    // Another repository whose name only starts the same.
    assert!(!add("https://github.com/Some/Too").0.contains("approved"));
}

/// A job that ends after the page was closed doesn't start an add-on for its
/// rows; when the page is open again they are asked for.
#[test]
fn a_closed_page_asks_no_add_on_for_its_rows() {
    let mut p = Player::new("rows");
    let mut m = manifest("tool", "Play finder", "1.0.0");
    m["uses"] = json!({"live": 2, "setup": 1});
    let (size, sha) = pack(&p.dir, &p.dir.join("tool-1.0.0.zip"), &m);
    let file = p.dir.join("catalog.json");
    let mut c: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let v = &mut c["addons"][0]["versions"][0];
    (v["size"], v["sha256"], v["uses"]) = (size.into(), sha.into(), m["uses"].clone());
    fs::write(&file, c.to_string()).unwrap();
    let rows = |p: &Player| {
        let s = lock_tolerant(&p.page.shared);
        s.now.as_ref().unwrap().rows.len()
    };
    p.page.start(Job::Install(key(), None));
    p.wait();
    assert!(!p.note().unwrap().1, "{:?}", p.note());
    assert_eq!(rows(&p), 0);
    // (The stand-in can't start, so its rows are an error.)
    p.page.follow(true);
    p.wait();
    assert_eq!(rows(&p), 1);
    p.page.follow(false);
    p.page.start(Job::Read);
    p.wait();
    assert_eq!(rows(&p), 0);

    // Opened again while a job runs, which had left them out.
    let engine = p.page.engine.clone();
    let list = lock_tolerant(&engine.catalog);
    p.page.start(Job::Read);
    p.page.follow(true);
    assert!(p.page.look_again);
    drop(list);
    p.wait();
    p.page.follow(true);
    assert!(!p.page.look_again);
    p.wait();
    assert_eq!(rows(&p), 1);
}

/// What was downloaded for a question can be large: it is deleted by a job,
/// not while the page waits.
#[test]
fn a_no_deletes_the_download_beside_the_page() {
    let mut p = Player::new("no");
    p.page.link = "https://github.com/Some/Thing".into();
    p.click("Add");
    let work = p.engine().addons.root().join(".work/gh-some.thing");
    assert!(work.exists());
    let engine = p.page.engine.clone();
    // The job can't go on without the list.
    let list = lock_tolerant(&engine.catalog);
    p.page.act(Act::No);
    assert!(work.exists() && p.page.is_working());
    drop(list);
    p.wait();
    assert!(!work.exists());
    assert!(!p.has("Nobody has checked this add-on"));
}

#[test]
fn a_github_link_asks_with_a_warning_and_stays_marked() {
    let mut p = Player::new("link");
    // Not a repository: said so, and the text stays to be corrected.
    p.page.link = "https://example.com/some/thing".into();
    p.click("Add");
    assert!(
        p.note()
            .is_some_and(|(t, failed)| failed && t.contains("github.com/owner/repository"))
    );
    assert!(!p.page.link.is_empty());

    // The page says that this isn't the real GitHub.
    assert!(p.has("not from the internet"));
    p.page.link = "https://github.com/Some/Thing".into();
    p.click("Add");
    assert!(p.has("Nobody has checked this add-on"));
    assert!(p.has("From github.com/Some/Thing, version 0.5.0"));
    assert!(
        p.engine().addons.scan().is_empty(),
        "nothing is installed by asking"
    );
    p.click("Cancel");
    assert!(
        fs::read_dir(p.engine().addons.root().join(".work"))
            .unwrap()
            .next()
            .is_none(),
        "the download is gone"
    );
    p.click("Add");
    p.click("Install anyway");
    assert!(p.has("Not reviewed"), "the mark stays");
    assert!(p.has("from github.com/Some/Thing"));
    assert!(!p.has("By Someone else"));

    // Its update comes from the same place, by a click.
    release(&p.dir, "0.6.0", &manifest("thing", "Thing", "0.6.0"));
    p.click("Details");
    p.click("Check for an update");
    assert!(p.has("Version 0.6.0 is out"));
    p.click("Update");
    assert_eq!(p.note(), Some(("Thing 0.6.0 is installed.".into(), false)));
    let k = Key::from_folder("gh-some.thing").unwrap();
    assert_eq!(
        p.engine()
            .addons
            .check(&k)
            .unwrap()
            .manifest
            .version
            .to_string(),
        "0.6.0"
    );
    assert!(p.has("from github.com/Some/Thing"), "still as it was typed");
    p.click("Check for an update");
    assert_eq!(p.note(), Some(("Thing is up to date.".into(), false)));
    // An older release isn't put over it.
    release(&p.dir, "0.4.0", &manifest("thing", "Thing", "0.4.0"));
    p.page.start(Job::Install(k.clone(), None));
    p.wait();
    assert!(p.note().is_some_and(|n| n.1));
    assert_eq!(
        p.engine()
            .addons
            .check(&k)
            .unwrap()
            .manifest
            .version
            .to_string(),
        "0.6.0"
    );
    // Nor when its files have changed; a repair puts the same one back.
    let exe = p.engine().addons.root().join("gh-some.thing/tool.exe");
    let mine = b"something else";
    fs::write(&exe, mine).unwrap();
    p.page.start(Job::Read);
    p.wait();
    p.click("Repair");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("older than the one"), "{note}");
    assert_eq!(fs::read(&exe).unwrap(), mine);
    // Nor when its record is damaged too: the manifest still tells.
    let record = p
        .engine()
        .addons
        .root()
        .join("gh-some.thing/installed.json");
    let good = fs::read(&record).unwrap();
    fs::write(&record, "{}").unwrap();
    p.page.start(Job::Read);
    p.wait();
    p.click("Repair");
    let (note, failed) = p.note().unwrap();
    assert!(failed && note.contains("older than the one"), "{note}");
    assert_eq!(fs::read(&record).unwrap(), b"{}");
    fs::write(&record, good).unwrap();
    release(&p.dir, "0.6.0", &manifest("thing", "Thing", "0.6.0"));
    p.click("Repair");
    assert!(p.engine().addons.check(&k).is_ok());
    assert!(p.has("from github.com/Some/Thing"), "still as it was typed");

    // One that takes a listed add-on's name is refused before any question.
    p.click("Remove…");
    p.click("Remove");
    release(&p.dir, "0.7.0", &manifest("thing", "Play Finder", "0.7.0"));
    p.page.link = "https://github.com/Some/Thing".into();
    p.click("Add");
    assert!(
        p.note()
            .is_some_and(|(t, failed)| failed && t.contains("another add-on's name"))
    );
    assert!(p.engine().addons.scan().is_empty());
}

#[test]
fn without_a_list_nothing_can_be_added() {
    let dir = TestDir::new("addon-page-stock");
    let page = AddonPage::new(Engine::new(dir.join("addons"), None, None));
    let mut p = Player {
        dir,
        page,
        ctx: egui::Context::default(),
        time: 0.0,
    };
    p.page.tidy_up();
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("There are no add-ons to install yet."));
    assert!(!p.has("Add from GitHub"));
    assert!(!p.dir.join("addons").exists(), "looking makes no folder");
}

#[test]
fn a_job_that_panics_ends_with_words() {
    struct Broken;
    impl Web for Broken {
        fn text(&self, _: &str, _: u64) -> Result<Option<String>> {
            panic!("boom")
        }
        fn open(&self, _: &str) -> Result<Box<dyn std::io::Read + Send>> {
            panic!("boom")
        }
    }
    let mut p = Player::new("panic");
    let mut e = Engine::new(p.dir.join("addons"), None, Some(p.dir.join("catalog.json")));
    e.web = Box::new(Broken);
    p.page = AddonPage::new(e);
    p.page.start(Job::Read);
    p.wait();
    p.page.start(Job::AddLink("https://github.com/a/b".into()));
    p.wait();
    assert!(
        p.note()
            .is_some_and(|(t, failed)| failed && t.contains("boom"))
    );
    assert!(p.has("Add from GitHub"), "the page is still there");
}

#[test]
fn an_add_on_is_ready_once_one_row_works() {
    let row = |state| Row {
        id: "a".into(),
        label: "A".into(),
        state,
        detail: String::new(),
        blocks: false,
        action: None,
        ask: None,
        link: None,
    };
    let line = Line {
        key: key(),
        name: "X".into(),
        about: String::new(),
        by: By::Local,
        version: None,
        size: None,
        status: Status::Ready,
        installed: true,
    };
    let words = |rows| status_words(&line, Some(&rows)).0;
    assert_eq!(
        words(Ok(vec![row(RowState::Todo), row(RowState::Ok)])),
        "Ready"
    );
    assert_eq!(words(Ok(vec![row(RowState::Todo)])), "Set it up below");
    assert_eq!(
        words(Ok(vec![row(RowState::Ok), row(RowState::Problem)])),
        "Needs a look"
    );
    assert_eq!(words(Err("x".into())), "Not working");
    assert_eq!(words(Ok(vec![])), "Ready");
}

/// Draws `add` twice in a page this wide, clicks the button called `button`,
/// and says what the click did. No text may lie over another or go past the
/// edge, whatever the add-on's texts are. Also gives every text.
#[track_caller]
pub(crate) fn press<A>(
    wide: f32,
    button: &str,
    mut add: impl FnMut(&mut egui::Ui, &mut Option<A>),
) -> (Vec<String>, Option<A>) {
    let ctx = egui::Context::default();
    let mut frame = |time: f64, events: Vec<egui::Event>| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(wide, 400.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut act = None;
        let mut out = ctx.run_ui(input, |ui| add(ui, &mut act));
        out.textures_delta.clear();
        // Line by line: a text can go on beside another one's last line.
        let mut texts: Vec<(String, egui::Rect)> = Vec::new();
        for s in &out.shapes {
            let egui::Shape::Text(t) = &s.shape else {
                continue;
            };
            for line in &t.galley.rows {
                let place = line.visuals.mesh_bounds;
                if place.is_positive() {
                    let place = place.translate(t.pos.to_vec2() + line.pos.to_vec2());
                    texts.push((t.galley.text().to_owned(), place));
                }
            }
        }
        (texts, act)
    };
    frame(0.0, vec![]);
    let (texts, _) = frame(0.1, vec![]);
    let at = texts.iter().find(|t| t.0 == button).unwrap().1;
    let pos = at.center();
    let click = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(0.2, vec![egui::Event::PointerMoved(pos), click(true)]);
    let (_, act) = frame(0.3, vec![click(false)]);
    for (n, (text, place)) in texts.iter().enumerate() {
        assert!(place.right() <= wide, "{wide}: {text:?} goes past the edge");
        for (other, there) in &texts[n + 1..] {
            let over = place.shrink(0.5).intersects(there.shrink(0.5));
            assert!(!over, "{wide}: {text:?} lies over {other:?}");
        }
    }
    (texts.into_iter().map(|t| t.0).collect(), act)
}

/// The page in the smallest Settings window, and in its usual size.
const WIDTHS: [f32; 2] = [390.0, 640.0];

#[test]
fn a_long_setup_row_leaves_its_button_free() {
    let path = r"C:\Users\Somebody\AppData\Local\Sightline\addons\another-tool\another-tool.exe";
    let site = format!("https://{}.example.com/start", "long-name".repeat(6));
    let long = "W".repeat(40);
    for wide in WIDTHS {
        for (label, detail, action, link) in [
            (
                "An assistant and its other window",
                format!("Uses an older copy: {path}"),
                "Use this one",
                None,
            ),
            (&*long, "Not set up".into(), &long[..24], None),
            (
                "An assistant",
                "x".repeat(200),
                "Set up",
                Some(site.clone()),
            ),
            ("An assistant", String::new(), "Set up", Some(site.clone())),
        ] {
            let r = Row {
                id: "one".into(),
                label: label.into(),
                state: RowState::Todo,
                detail: detail.clone(),
                blocks: false,
                action: Some(action.into()),
                ask: None,
                link,
            };
            let which = Which(key(), String::new());
            let (texts, act) = press(wide, action, |ui, act| setup_row(ui, &which, &r, true, act));
            let clicked = matches!(act, Some(Act::Do(Job::Setup(_, id, None))) if id == "one");
            assert!(clicked, "{wide}: {label}, {action}");
            // All of it can be read: it is what the button replaces.
            assert!(detail.is_empty() || texts.contains(&detail), "{texts:?}");
        }
    }
    // A short one stays on one line.
    let r = Row {
        id: "one".into(),
        label: "An assistant".into(),
        state: RowState::Todo,
        detail: "Not set up".into(),
        blocks: false,
        action: Some("Set up".into()),
        ask: None,
        link: None,
    };
    let mut height = 0.0;
    let which = Which(key(), String::new());
    press(640.0, "Set up", |ui, act| {
        height = ui
            .scope(|ui| setup_row(ui, &which, &r, true, act))
            .response
            .rect
            .height();
    });
    assert!(height < 30.0, "{height}");
}

/// A row that asks for a line of text: it goes out once with its button or
/// Enter, and nothing keeps it afterwards.
#[test]
fn a_typed_line_goes_out_once_and_is_forgotten() {
    let secret = "blue-otter-4711";
    let r = Row {
        id: "connect".into(),
        label: "Connect another computer".into(),
        state: RowState::Todo,
        detail: "Open the program there and type code. ".repeat(4),
        blocks: false,
        action: Some("Connect".into()),
        ask: Some("Code from the other computer".into()),
        link: None,
    };
    let which = Which(key(), "one".into());
    // It fits, and without a text the button does nothing.
    for wide in WIDTHS {
        let (texts, act) = press(wide, "Connect", |ui, act| {
            setup_row(ui, &which, &r, true, act);
        });
        assert!(act.is_none());
        assert!(texts.iter().any(|t| t == "Code from the other computer"));
        assert_eq!(texts.iter().filter(|t| *t == "Connect").count(), 1);
    }

    let id = |which: &Which| egui::Id::new(("add-on row text", &which.0, &which.1, &r.id));
    let ctx = egui::Context::default();
    let time = std::cell::Cell::new(0.0);
    let frame = |which: &Which, free: bool, events: Vec<egui::Event>| {
        time.set(time.get() + 0.1);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 400.0),
            )),
            time: Some(time.get()),
            events,
            ..Default::default()
        };
        let mut act = None;
        let mut out = ctx.run_ui(input, |ui| setup_row(ui, which, &r, free, &mut act));
        out.textures_delta.clear();
        act
    };
    let key_press = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let enter = || vec![key_press(egui::Key::Enter, egui::Modifiers::NONE)];
    let typed = || ctx.data_mut(|d| d.get_temp::<Typing>(egui::Id::NULL).unwrap_or_default().0);
    let has_state = |which: &Which| TextEditState::load(&ctx, id(which)).is_some();
    let write = |which: &Which, text: &str| {
        frame(which, true, vec![]);
        ctx.memory_mut(|m| m.request_focus(id(which)));
        frame(which, true, vec![]);
        frame(which, true, vec![egui::Event::Text(text.into())])
    };

    assert!(write(&which, secret).is_none());
    assert_eq!(typed()[&id(&which)].1, secret);
    // While something else runs it stays, and isn't sent.
    assert!(frame(&which, false, enter()).is_none());
    assert_eq!(typed()[&id(&which)].1, secret);
    ctx.memory_mut(|m| m.request_focus(id(&which)));
    frame(&which, true, vec![]);
    let Some(Act::Do(job)) = frame(&which, true, enter()) else {
        panic!("Enter did nothing")
    };
    assert_eq!(
        job,
        Job::Setup(
            which.clone(),
            r.id.clone(),
            Some(Typed::new(secret).unwrap())
        )
    );
    assert!(!format!("{job:?}").contains("otter"));
    assert!(typed().is_empty() && !has_state(&which));
    // Undo doesn't bring it back.
    ctx.memory_mut(|m| m.request_focus(id(&which)));
    frame(&which, true, vec![]);
    frame(
        &which,
        true,
        vec![key_press(egui::Key::Z, egui::Modifiers::COMMAND)],
    );
    assert!(typed().is_empty());

    // Too long: it says so, isn't cut and isn't sent.
    let long = secret.repeat(10);
    write(&which, &long);
    assert!(frame(&which, true, enter()).is_none());
    assert_eq!(typed()[&id(&which)].1, long);

    // Another install of it doesn't get it, and closing the page ends it.
    let next = Which(key(), "two".into());
    frame(&next, true, vec![]);
    assert!(typed().is_empty() && !has_state(&which));
    write(&next, secret);
    assert!(!typed().is_empty() && has_state(&next));
    forget_typed(&ctx, |_| false);
    assert!(typed().is_empty() && !has_state(&next));
}

/// Before a removal the player reads what it has in other places, and what
/// stays there if its program can't be run.
#[test]
fn the_removal_question_says_what_stays_in_other_places() {
    let mut p = Player::new("outside");
    let publish = |p: &Player, stopped: Value| {
        list_of(&p.dir, &["1.0.0"], stopped, |m| {
            m["uses"] = json!({"setup": 1});
            m.as_object_mut().unwrap().remove("live");
        });
    };
    let look = |p: &mut Player| {
        p.page.start(Job::Read);
        p.wait();
    };
    publish(&p, json!([]));
    look(&mut p);
    p.click("Install");
    p.click("Install");
    p.click("Details");
    p.click("Remove…");
    assert!(!p.has("set up"), "nothing is anywhere yet");
    p.click("Cancel");

    let live = p.engine().live.clone();
    let there = ["Linux", "Studio Mac", "MacBook"].map(|app| setup::Registered {
        app: app.into(),
        what: "a connection called PC (add-on)".into(),
    });
    live.change(&key(), None, |s| s.registered = there.to_vec())
        .unwrap();
    p.click("Remove…");
    assert!(p.has("This also takes out what it set up in Linux, Studio Mac and MacBook."));
    assert!(!p.has("this stays"));
    p.click("Cancel");

    // Its files have changed: Repair is the way, and the question says so.
    let exe = p.engine().addons.root().join("tool/tool.exe");
    fs::write(&exe, "something else").unwrap();
    look(&mut p);
    p.click("Remove…");
    assert!(p.has("because its files have changed. Repair it first, or remove it anyway."));
    assert!(p.has("If you remove it now, this stays:"));
    assert!(p.has("Studio Mac: a connection called PC (add-on)"));
    p.click("Cancel");
    p.click("Repair");
    live.change(&key(), None, |s| s.registered = there.to_vec())
        .unwrap();

    // Stopped: repairing doesn't help, and the message afterwards names it.
    publish(&p, json!([{"id": "tool", "reason": "It is harmful."}]));
    look(&mut p);
    p.click("Remove");
    assert!(p.has("It can't take out what it set up.") && p.has("It is harmful."));
    assert!(p.has("Linux: a connection") && !p.has("Repair it first"));
    p.click("Remove");
    let (note, _) = p.note().unwrap();
    assert!(note.contains("Still in Studio Mac: a connection"), "{note}");
    assert!(
        note.contains("Undoing its setup didn't fully work"),
        "{note}"
    );
}

#[test]
fn a_long_name_leaves_the_status_and_the_button_free() {
    for wide in WIDTHS {
        for (name, status) in [
            (
                "W".repeat(40),
                Status::Update(sightline_addons::Version::parse("100.200.300").unwrap()),
            ),
            ("W".repeat(40), Status::Changed(false)),
            ("Tool".into(), Status::Stopped("x".repeat(200), None)),
        ] {
            let line = Line {
                key: key(),
                name,
                about: "Finds plays.".into(),
                by: By::Listed("W".repeat(40)),
                version: None,
                size: Some(5_000_000),
                status,
                installed: true,
            };
            let (now, live) = (Snapshot::default(), LiveStatus::default());
            let (button, words) = (line.button().unwrap().label(), line.status.words());
            let (texts, act) = press(wide, button, |ui, act| {
                row(ui, &line, &now, &live, false, true, act);
            });
            assert!(act.is_some(), "{wide}: {words}");
            assert!(texts.contains(&words), "{texts:?}");
        }
    }
}

/// A look the player removed is named among the removed files, until it is
/// put back or they press Empty.
#[test]
fn a_removed_look_can_be_put_back() {
    let mut p = Player::new("look");
    let local = p.dir.join("local");
    crate::renderer::tests::put_example(&local.join("example-renderer"));
    let list = Some(p.dir.join("catalog.json"));
    p.page = AddonPage::new(Engine::new(p.dir.join("addons"), Some(local), list));
    let key = Key::from_folder("local-example-renderer").unwrap();
    let engine = p.page.engine();
    let i = engine.addons.check(&key).unwrap();
    let choice = sightline_addons::look::Choice::default();
    let made = engine.addons.save_look(&i, &choice, "tint", "Dusk", None);
    engine
        .addons
        .remove_look(&i, "tint", &made.unwrap().id)
        .unwrap();
    p.page.start(Job::Read);
    p.wait();
    assert!(p.has("Removed files:") && p.has("Look: Dusk"));
    p.click("Empty");
    assert!(p.has("Empty removed files?") && p.has("Look: Dusk"));
    p.click("Cancel");
    p.click("Put back");
    assert_eq!(p.note(), Some(("Dusk is back.".into(), false)));
    assert!(!p.has("Look: Dusk"));
    let looks = engine.addons.looks(&i).unwrap();
    assert!(looks.named("tint", "Dusk").is_some_and(|l| l.own));
}

/// "Close it and open it again" isn't gone before it could be read.
#[test]
fn what_a_setup_row_answered_stays() {
    let row = |id: &str, state, detail: &str| Row {
        id: id.into(),
        label: "An app".into(),
        state,
        detail: detail.into(),
        blocks: false,
        action: None,
        ask: None,
        link: None,
    };
    let which = |stamp: &str| Which(Key::from_folder("local-one").unwrap(), stamp.into());
    let answer = row("app", RowState::Ok, "Set up. Open it again.");
    let said = Some((which("a"), answer));
    let detail = |state, stamp| {
        let rows = vec![row("other", state, "Mine"), row("app", state, "Set up")];
        let rows = still_said(rows, &which(stamp), said.as_ref());
        assert_eq!(rows[0].detail, "Mine");
        rows[1].detail.clone()
    };
    assert_eq!(detail(RowState::Ok, "a"), "Set up. Open it again.");
    // Something else is the matter now, or it is another install.
    assert_eq!(detail(RowState::Problem, "a"), "Set up");
    assert_eq!(detail(RowState::Ok, "b"), "Set up");
}

/// The internet as this test says, and what was asked for.
#[derive(Clone, Default)]
struct Net(Arc<Mutex<Answers>>);

/// What is at each address, and what was asked for.
type Answers = (BTreeMap<String, Vec<u8>>, Vec<String>);

impl Net {
    fn put(&self, url: &str, bytes: Vec<u8>) {
        lock_tolerant(&self.0).0.insert(url.into(), bytes);
    }

    fn get(&self, url: &str) -> Option<Vec<u8>> {
        let mut net = lock_tolerant(&self.0);
        net.1.push(url.into());
        net.0.get(url).cloned()
    }

    /// How often this was asked for since the last time.
    fn asked(&self, url: &str) -> usize {
        let asked = std::mem::take(&mut lock_tolerant(&self.0).1);
        asked.iter().filter(|u| *u == url).count()
    }
}

impl Web for Net {
    fn text(&self, url: &str, _: u64) -> Result<Option<String>> {
        Ok(self.get(url).map(|b| String::from_utf8(b).unwrap()))
    }

    fn open(&self, url: &str) -> Result<Box<dyn std::io::Read + Send>> {
        let bytes = self.get(url).context("no such file")?;
        Ok(Box::new(std::io::Cursor::new(bytes)))
    }
}

/// The published Sightline: the signed list, and two of the sockets.
mod published {
    use sightline_addons::sign::Signer;

    use super::*;

    const LIST: &str = "https://example.com/list.txt";

    /// Signs the list [`list_of`] wrote, with its packages on the internet.
    fn publish(p: &Player, net: &Net, key: &Signer, serial: u64) {
        let c = fs::read(p.dir.join("catalog.json")).unwrap();
        let mut c: Value = serde_json::from_slice(&c).unwrap();
        c["serial"] = serial.into();
        for v in c["addons"][0]["versions"].as_array_mut().unwrap() {
            let file = v["package"].as_str().unwrap().to_owned();
            let url = format!("https://github.com/a/b/releases/download/x/{file}");
            net.put(&url, fs::read(p.dir.join(file)).unwrap());
            v["package"] = url.into();
        }
        net.put(LIST, key.sign(c.to_string().as_bytes()));
    }

    fn page(p: &Player, net: &Net, key: &Signer, ask: bool) -> AddonPage {
        let source = Source {
            url: LIST.into(),
            keys: vec![key.public()],
            lowest: 1,
        };
        let root = p.dir.join("published/addons");
        let offers = Offers::published(&root, source, ask);
        let mut engine = Engine::offering(root, None, offers);
        engine.web = Box::new(net.clone());
        AddonPage::new(engine)
    }

    fn look(p: &mut Player) {
        p.page.start(Job::Read);
        p.wait();
    }

    /// As if the list had been asked for long ago.
    fn later(p: &Player) {
        *lock_tolerant(&p.engine().asked) = None;
    }

    #[test]
    fn the_signed_list_is_used_and_kept() {
        let mut p = Player::new("published");
        let (net, key) = (Net::default(), Signer::new().unwrap());
        // Nobody has been online yet: nothing to install, and why.
        p.page = page(&p, &net, &key, true);
        look(&mut p);
        assert!(p.has("The newest list of add-ons couldn't be loaded"));
        assert!(!p.has("Play finder") && !p.has("The last one still counts"));

        publish(&p, &net, &key, 1);
        later(&p);
        look(&mut p);
        assert!(!p.has("couldn't be loaded"));
        p.click("Install");
        p.click("Install");
        assert!(p.engine().addons.check(&super::key()).is_ok());
        // Not at every click.
        net.asked(LIST);
        look(&mut p);
        look(&mut p);
        assert_eq!(net.asked(LIST), 0);

        // Offline, in a new Sightline, the copy on this PC counts.
        let ready = |e: &Engine| e.with_rules(|r| r.ready(&e.addons, &super::key()).map(drop));
        lock_tolerant(&net.0).0.remove(LIST);
        p.page = page(&p, &net, &key, true);
        look(&mut p);
        ready(p.engine()).unwrap();
        assert!(p.has("The last one still counts"));

        // The newest one stops it, and going back to the first doesn't help.
        list(
            &p.dir,
            &["1.0.0"],
            json!([{"id": "tool", "reason": "It lost files."}]),
        );
        publish(&p, &net, &key, 2);
        later(&p);
        p.engine().keep_live(true);
        let e = ready(p.engine()).unwrap_err().to_string();
        assert!(e.contains("It lost files."), "{e}");
        list(&p.dir, &["1.0.0"], json!([]));
        for serial in [1, 3] {
            publish(&p, &net, &key, serial);
            later(&p);
            look(&mut p);
            assert!(p.has("The last one still counts"));
            assert!(ready(p.engine()).is_err());
        }
        // Without its copy nobody knows what was stopped.
        lock_tolerant(&net.0).0.remove(LIST);
        fs::remove_file(p.dir.join("published/addons-list.txt")).unwrap();
        p.page = page(&p, &net, &key, true);
        look(&mut p);
        assert!(ready(p.engine()).is_err());
        assert!(p.has("Your add-ons don't start"));
    }

    #[test]
    fn a_kind_of_add_on_that_isnt_offered_yet_needs_a_newer_sightline() {
        let mut p = Player::new("not-offered");
        let (net, key) = (Net::default(), Signer::new().unwrap());
        // One this Sightline knows, and one it has never heard of.
        for kind in ["share", "another"] {
            let change: fn(&mut Value) = match kind {
                "share" => |m| m["uses"]["share"] = 2.into(),
                _ => |m| m["uses"]["another"] = 1.into(),
            };
            // Only what the list says about it: nothing is downloaded.
            list_uses(&p.dir, change);
            publish(&p, &net, &key, 1);
            let _ = fs::remove_file(p.dir.join("published/addons-list.txt"));
            p.page = page(&p, &net, &key, true);
            look(&mut p);
            assert!(p.has("Needs a newer Sightline"), "{kind}: {:?}", p.sees());
            assert!(!p.sees().iter().any(|t| t == "Install"), "{kind}");
        }
        let offered = OFFERED.0.iter().map(|(name, _)| *name);
        assert_eq!(offered.collect::<Vec<_>>(), ["setup", "renderer", "live"]);
    }

    /// The list, saying something else than the package about its sockets.
    fn list_uses(dir: &Path, change: fn(&mut Value)) {
        list(dir, &["1.0.0"], json!([]));
        let file = dir.join("catalog.json");
        let mut c: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        change(&mut c["addons"][0]["versions"][0]);
        fs::write(file, c.to_string()).unwrap();
    }

    #[test]
    fn nobody_is_asked_without_a_reason() {
        let mut p = Player::new("asks");
        let (net, key) = (Net::default(), Signer::new().unwrap());
        publish(&p, &net, &key, 1);
        // No add-on, and the page was never open.
        p.page = page(&p, &net, &key, true);
        p.engine().keep_live(true);
        assert_eq!(net.asked(LIST), 0);
        // For a screenshot nobody is asked at all.
        p.page = page(&p, &net, &key, false);
        look(&mut p);
        assert_eq!(net.asked(LIST), 0);
        assert!(!p.has("couldn't be loaded"));
        // With one installed it is asked for, once in a while.
        p.page = page(&p, &net, &key, true);
        look(&mut p);
        p.click("Install");
        p.click("Install");
        p.page = page(&p, &net, &key, true);
        net.asked(LIST);
        p.engine().keep_live(true);
        p.engine().keep_live(true);
        assert_eq!(net.asked(LIST), 1);
    }

    /// What ships: the keys can be read, and `addons_catalog` counts only in a
    /// build for people who make add-ons.
    #[test]
    fn this_build_has_its_own_list() {
        assert!(
            LIST_KEYS
                .iter()
                .all(|k| unhex::<32>(k.as_bytes()).is_some())
        );
        assert!(LIST_URL.starts_with("https://"));
        let file = Some(PathBuf::from("C:/list/catalog.json"));
        let offers = Offers::of_this_build(Path::new("C:/a/addons"), file, true);
        match offers.list {
            ListFrom::File(f) => assert!(ALL_ADDONS && f.is_some()),
            ListFrom::Published { lists, .. } => {
                let is = (ALL_ADDONS, lists.source.keys.len());
                assert_eq!(is, (false, LIST_KEYS.len()));
                assert_eq!(offers.sockets.0.len(), OFFERED.0.len());
            }
        }
    }
}
