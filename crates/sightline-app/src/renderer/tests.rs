//! The Render column used the way a player uses it, with egui running
//! without a window, on the example renderer's own files in a test's folder.
//! Its program is a stand-in that can't start; that a real one renders is
//! tested in `sightline-addon-examples`.

use std::fs;

use bevy_egui::egui;
use serde_json::{Value, json};
use sightline_addons::render::Outcome;
use sightline_addons::renders::Version;
use sightline_addons::share::{Computer, Connected, Where};
use sightline_core::{CameraPath, PovShot};

use super::panel::{Do, Shot};
use super::*;
use crate::config::Config;
use crate::test_dir::TestDir;

const KEY: &str = "local-example-renderer";

fn key() -> Key {
    Key::from_folder(KEY).unwrap()
}

fn example() -> PathBuf {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    crates.join("sightline-addon-examples/example-renderer")
}

/// The example renderer as a copy to use as it is, with a stand-in for its
/// program.
pub(crate) fn put_example(to: &Path) {
    copy(&example(), to);
    fs::write(to.join("example-renderer.exe"), "not a program").unwrap();
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.path().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// Nobody rendering, and no folder of anybody's.
pub(crate) fn idle() -> Renderers {
    let nowhere = std::env::temp_dir().join("sightline-no-such-folder");
    let engine = Engine::new(nowhere, None, None);
    Renderers::new(Arc::new(engine), Files::default(), None, true)
}

/// As if the add-on called `label` were rendering.
pub(crate) fn set_at_work(r: &mut Renderers, label: &str) {
    r.runs = Some((key(), label.into()));
    job::lock(&r.live).running = true;
}

/// Take up what was asked, as [`act`] does. Whether there is something to do.
pub(crate) fn takes(r: &mut Renderers) -> bool {
    r.take_ask();
    r.go.take().is_some()
}

struct Player {
    dir: TestDir,
    r: Renderers,
    toasts: Toasts,
    ctx: egui::Context,
    time: f64,
    cfg: Config,
    around: Around,
    size: egui::Vec2,
    /// Where the last frame's texts were, line by line, as far as they
    /// could be seen.
    lines: Vec<(String, egui::Rect)>,
}

impl Player {
    /// With the example renderer as a local copy. `setup`: it has setup
    /// rows, which its stand-in can't give.
    fn new(name: &str, setup: bool) -> Player {
        let dir = TestDir::new(&format!("renderer-{name}"));
        let tool = dir.join("local/example-renderer");
        put_example(&tool);
        if !setup {
            edit(&tool.join("addon.json"), |m| {
                m["uses"].as_object_mut().unwrap().remove("setup");
            });
        }
        let r = Self::renderers(&dir, false);
        // A copy to use as it is starts switched off, like any other.
        let on = |s: &mut sightline_addons::State| s.on = true;
        r.engine.addons.change_state(&key(), None, on).unwrap();
        let cfg = Config {
            render_dir: dir.join("renders"),
            ..Config::default()
        };
        let mut p = Player {
            dir,
            r,
            toasts: Toasts::default(),
            ctx: egui::Context::default(),
            time: 0.0,
            cfg,
            around: Around {
                rendering: true,
                ..Around::default()
            },
            size: egui::vec2(420.0, 1600.0),
            lines: Vec::new(),
        };
        crate::theme::apply(&p.ctx);
        // The fonts are there from the next frame on.
        let mut first = p.ctx.run_ui(egui::RawInput::default(), |_| {});
        first.textures_delta.clear();
        p.settle();
        p
    }

    fn renderers(dir: &TestDir, quiet: bool) -> Renderers {
        let engine = Engine::new(dir.join("addons"), Some(dir.join("local")), None);
        Self::with(dir, engine, quiet)
    }

    fn with(dir: &TestDir, engine: Engine, quiet: bool) -> Renderers {
        let files = Files {
            choices: Some(dir.join("renderers.json")),
            known: Some(dir.join("renders.json")),
        };
        let mut r = Renderers::new(Arc::new(engine), files, None, quiet);
        r.begin();
        r
    }

    /// Sightline is started again.
    fn restart(&mut self, quiet: bool) {
        self.r = Self::renderers(&self.dir, quiet);
        self.settle();
    }

    fn tick(&mut self) {
        self.r.tick(&self.cfg, None, self.around, &mut self.toasts);
        self.r.take_ask();
    }

    /// Until everything that was begun is done and the choice is saved.
    fn settle(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            self.tick();
            let r = &self.r;
            let asking = matches!(r.rows, Some((_, _, Rows::Asking)));
            let asking = asking || r.looks_for_computers();
            let waits = r.looking || r.busy || r.saving || r.looked.is_none() || asking || !r.read;
            if !waits && (r.touched.is_none() || r.quiet) {
                return;
            }
            assert!(Instant::now() < end, "it never settles");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn look_again(&mut self) {
        self.r.look_again();
        self.settle();
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> (Vec<(String, egui::Pos2)>, Option<Do>) {
        self.time += 0.1;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let shot = Shot {
            selected: Some(("Ramp", 1.0)),
            size: (1920, 1080),
            fps: 300.0,
            chosen: self.cfg.render_dir.clone(),
        };
        let (ctx, r, mut out) = (self.ctx.clone(), &mut self.r, None);
        let mut full = ctx.run_ui(input, |ui| {
            panel::switch(ui, r);
            if r.on() {
                panel::list(ui, r);
                out = out.take().or(panel::column(ui, r, &shot));
            }
        });
        // Nothing paints here, and egui panics if these are dropped.
        full.textures_delta.clear();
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
        fn lines(s: &egui::Shape, seen: egui::Rect, out: &mut Vec<(String, egui::Rect)>) {
            match s {
                egui::Shape::Text(t) => {
                    for line in &t.galley.rows {
                        let place = line.visuals.mesh_bounds;
                        let place = place.translate(t.pos.to_vec2() + line.pos.to_vec2());
                        let place = place.intersect(seen);
                        if place.is_positive() {
                            out.push((t.galley.text().to_owned(), place));
                        }
                    }
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| lines(s, seen, out)),
                _ => {}
            }
        }
        self.lines.clear();
        for s in &full.shapes {
            lines(&s.shape, s.clip_rect, &mut self.lines);
        }
        let mut found = Vec::new();
        full.shapes.iter().for_each(|s| texts(&s.shape, &mut found));
        (found, out)
    }

    fn sees(&mut self) -> Vec<String> {
        // A card's height is known in the second frame.
        self.frame(vec![]);
        self.frame(vec![]).0.into_iter().map(|t| t.0).collect()
    }

    fn has(&mut self, words: &str) -> bool {
        self.sees().iter().any(|t| t.contains(words))
    }

    #[track_caller]
    fn click(&mut self, words: &str) -> Option<Do> {
        let out = self.press(words);
        self.settle();
        out
    }

    /// The same, without waiting for what it starts.
    #[track_caller]
    fn press(&mut self, words: &str) -> Option<Do> {
        self.frame(vec![]);
        let (all, _) = self.frame(vec![]);
        let Some(&(_, pos)) = all.iter().find(|t| t.0 == words) else {
            panic!("no {words:?} in {all:?}")
        };
        let press = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(vec![egui::Event::PointerMoved(pos)]);
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]).1
    }

    /// No text lies over another or goes past the edge.
    #[track_caller]
    fn tidy(&mut self, wide: f32) {
        self.size = egui::vec2(wide, 4000.0);
        for _ in 0..5 {
            self.sees();
        }
        for (n, (text, place)) in self.lines.iter().enumerate() {
            assert!(place.right() <= wide, "{wide}: {text:?} goes past the edge");
            for (other, there) in &self.lines[n + 1..] {
                let over = place.shrink(0.5).intersects(there.shrink(0.5));
                assert!(!over, "{wide}: {text:?} lies over {other:?}");
            }
        }
    }

    /// Type a name into the open field.
    fn name(&mut self, name: &str) {
        self.r.field.as_mut().unwrap().name = name.into();
    }

    fn picked(&self, kind: &str) -> Option<String> {
        Some(self.r.choice().look.get(kind)?.label.clone())
    }

    fn change(&mut self, group: &str, id: &str, v: &Value) {
        let l = self.r.looks().unwrap();
        let mut c = self.r.choice();
        l.set(&mut c, group, l.settings.setting(group, id).unwrap(), v);
        self.r.set_choice(c);
    }

    fn saved(&self) -> Value {
        serde_json::from_slice(&fs::read(self.dir.join("renderers.json")).unwrap()).unwrap()
    }
}

fn edit(file: &Path, f: impl FnOnce(&mut Value)) {
    let mut v = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    f(&mut v);
    fs::write(file, v.to_string()).unwrap();
}

#[test]
fn a_look_from_picking_to_removal() {
    let mut p = Player::new("look", false);
    assert!(!p.r.on(), "CS2 until the player picks another");
    p.click("Example");
    assert!(p.r.on() && p.r.addon_problem().is_none());
    // Its own words, from its own files.
    for words in ["Tint", "Frame", "Sunset", "Draft", "Picture", "60 fps"] {
        assert!(p.has(words), "{words}: {:?}", p.sees());
    }
    assert!(p.has("Ramp · 1.0 s · 61 frames"));
    p.click("Sunset");
    assert_eq!(p.picked("tint").as_deref(), Some("Sunset"));
    p.click("Draft");
    assert_eq!(p.r.choice().quality.unwrap().id, "draft");

    // Keep a change as a look.
    p.change("picture", "grey", &json!(0.25));
    assert!(p.has("1 changed below.") && p.has("1 changed"));
    p.click("Save as mine…");
    p.name("Dusk");
    p.click("Save");
    assert!(p.r.field.is_none(), "{:?}", p.r.field);
    assert_eq!(p.picked("tint").as_deref(), Some("Dusk"));
    assert!(p.r.choice().changed.is_empty());

    // The add-on's own name can't be taken; the field stays, with why.
    p.change("picture", "grey", &json!(0.75));
    p.click("Save as mine…");
    p.name("Sunset");
    p.click("Save");
    assert!(p.has("Sunset comes with Example renderer."));
    p.name("dusk ");
    assert!(p.has("Save over it"));
    p.click("Save over it");
    let l = p.r.looks().unwrap();
    assert_eq!(l.presets.iter().filter(|q| q.own).count(), 1);

    p.click("Rename…");
    p.name("Night");
    p.click("Rename");
    assert!(p.has("Night") && !p.has("Dusk"));

    // Remove asks, and nothing takes its place.
    p.click("Remove…");
    assert!(p.has("Remove Night? It goes to Removed files under Settings > Add-ons"));
    p.click("Keep");
    assert!(p.r.field.is_none() && p.has("Night"));
    p.click("Remove…");
    p.click("Remove");
    assert!(p.has("Night (not here)") && p.has("Night isn't here. Pick another one."));
    assert_eq!(p.click("Removed files"), Some(Do::Settings));
    // And back.
    let engine = p.r.engine.clone();
    for t in engine.addons.removed_looks() {
        engine.addons.put_back(&t).unwrap();
    }
    p.look_again();
    assert!(!p.has("isn't here"), "{:?}", p.sees());
}

#[test]
fn the_choice_is_there_after_a_restart() {
    let mut p = Player::new("restart", false);
    p.click("Example");
    p.click("Sunset");
    p.change("picture", "grey", &json!(0.25));
    p.settle();
    let saved = p.saved();
    assert_eq!(saved["picked"], KEY);
    assert_eq!(saved["of"][KEY]["changed"]["picture"]["grey"], 0.25);

    // Another Sightline picked something for another add-on meanwhile.
    edit(&p.dir.join("renderers.json"), |v| {
        v["of"]["other"] = json!({"fps": 24});
    });
    p.click("Plain");
    assert_eq!(p.saved()["of"]["other"]["fps"], 24);

    p.restart(false);
    assert!(p.r.on());
    assert_eq!(p.picked("tint").as_deref(), Some("Plain"));
    p.click("CS2");
    assert_eq!(p.saved()["picked"], Value::Null);
    assert_eq!(p.saved()["of"][KEY]["look"]["tint"]["label"], "Plain");
}

/// A screenshot of a project whose Render column was an add-on's.
#[test]
fn nobody_there_starts_no_add_on_and_saves_nothing() {
    let mut p = Player::new("quiet", true);
    p.click("Example");
    // Somebody there: it was asked, and the stand-in can't answer.
    assert!(matches!(p.r.rows, Some((_, _, Rows::Said(Err(_))))));
    assert_eq!(p.r.addon_problem().unwrap().fix, Some(Fix::LookAgain));
    let before = p.saved();

    p.restart(true);
    assert!(p.r.on() && p.r.rows.is_none(), "{:?}", p.r.rows);
    assert!(p.r.addon_problem().is_none() && !p.r.is_working(true));
    p.click("Sunset");
    assert_eq!(p.saved(), before);
}

/// Not while the Render workspace is closed either.
#[test]
fn a_closed_workspace_looks_at_nothing() {
    let mut p = Player::new("closed", true);
    p.click("Example");
    p.r = Player::renderers(&p.dir, false);
    p.around.rendering = false;
    for _ in 0..3 {
        p.tick();
    }
    assert!(p.r.on() && !p.r.looking && p.r.seen.is_none() && p.r.rows.is_none());
}

#[test]
fn a_removed_add_on_gives_the_column_back_to_cs2() {
    let mut p = Player::new("gone", false);
    p.click("Example");
    p.click("Sunset");
    // Damaged: it stays, with the reason, and nothing renders.
    let settings = p.dir.join("local/example-renderer/settings.json");
    let good = fs::read(&settings).unwrap();
    fs::write(&settings, "{").unwrap();
    p.look_again();
    assert!(p.r.on());
    let why = p.r.addon_problem().unwrap().why;
    assert!(why.contains("settings can't be read"), "{why}");
    fs::write(&settings, good).unwrap();
    p.look_again();
    assert!(p.r.addon_problem().is_none());

    // While the page works on add-ons, one that isn't there may come back.
    let (here, away) = (p.dir.join("local/example-renderer"), p.dir.join("away"));
    fs::rename(&here, &away).unwrap();
    p.around.page_works = true;
    p.look_again();
    p.look_again();
    assert!(p.r.on());
    p.around.page_works = false;
    // Nor is one that is away for a moment, for another Sightline's update.
    p.look_again();
    p.look_again();
    assert!(p.r.on());
    p.r.absent = Instant::now().checked_sub(GONE);
    p.look_again();
    assert!(!p.r.on() && !p.has("Example"));
    // What was picked for it is kept.
    assert_eq!(p.saved()["of"][KEY]["look"]["tint"]["label"], "Sunset");
}

#[test]
fn a_shot_that_has_a_scene_can_be_prepared_again() {
    const AGAIN: &str = "Prepare this shot again";
    let mut p = Player::new("again", false);
    p.click("Example");
    let folder = p.r.root(&p.cfg.render_dir).unwrap().join("2026-01-01-x");
    let version = folder.join("versions/001-first");
    fs::create_dir_all(&version).unwrap();
    let mut files = shot::tests::files(60);
    // The one that is selected.
    files.shot.name = "Ramp".into();
    files.write(&folder.join("shot")).unwrap();
    edit(&folder.join("shot/shot.json"), |s| {
        s["time"]["frames"] = json!(61);
        s["time"]["fps"] = json!(60);
    });
    let mut receipt = json!({"format": "sightline-render-receipt", "version": 2,
        "status": "partial", "producer": {"id": "example-renderer", "version": "0.1.0"},
        "frames": {"done": 12, "of": 61}});
    let file = version.join("receipt.json");
    fs::write(&file, receipt.to_string()).unwrap();
    p.look_again();
    assert!(p.has("12 of 61 frames") && !p.has(AGAIN), "no scene yet");
    receipt["scene"] = json!("scene.blend");
    fs::write(&file, receipt.to_string()).unwrap();
    p.look_again();
    assert!(p.has(AGAIN));
    p.tidy(300.0);
    p.size = egui::vec2(420.0, 1600.0);
    p.press(AGAIN);
    assert_eq!(p.r.ask.take(), Some(Ask::Again));
    // Another shot by that name.
    edit(&folder.join("shot/shot.json"), |s| {
        s["time"]["frames"] = json!(610);
    });
    p.look_again();
    assert!(!p.has(AGAIN));
    edit(&folder.join("shot/shot.json"), |s| {
        s["time"]["frames"] = json!(61);
    });
    p.look_again();
    assert!(p.has(AGAIN));
    // An add-on that doesn't know how is never asked.
    edit(&p.dir.join("local/example-renderer/addon.json"), |m| {
        m["renderer"].as_object_mut().unwrap().remove("anew");
    });
    // A local copy's manifest is read again once it was switched off and on.
    for on in [false, true] {
        let switch = |s: &mut sightline_addons::State| s.on = on;
        p.r.engine
            .addons
            .change_state(&key(), None, switch)
            .unwrap();
        p.look_again();
    }
    assert!(p.r.on());
    assert!(!p.has(AGAIN));
}

/// A version in a folder that somebody else sent.
#[test]
fn a_folder_from_elsewhere_asks_first() {
    let mut p = Player::new("foreign", false);
    p.click("Example");
    let folder = p.r.root(&p.cfg.render_dir).unwrap().join("2026-01-01-x");
    let version = folder.join("versions/001-first");
    fs::create_dir_all(&version).unwrap();
    shot::tests::files(60).write(&folder.join("shot")).unwrap();
    let receipt = |id: &str| {
        json!({"format": "sightline-render-receipt", "version": 2, "status": "partial",
            "producer": {"id": id, "version": "0.1.0"}, "frames": {"done": 12, "of": 97},
            "name": "First", "look": {"tint": {"id": "gone", "label": "Gone"}},
            "actions": ["note"]})
    };
    let write = |id| fs::write(version.join("receipt.json"), receipt(id).to_string()).unwrap();
    write("example-renderer");
    p.look_again();
    p.click("First · 12 of 97 frames");
    assert!(p.has("Gone (not here)") && p.has("Add a note"));
    // It says itself which actions fit.
    assert!(!p.has("Save this look"));

    p.click("Resume");
    assert!(p.has("This render folder wasn't made here, or it was moved."));
    assert!(p.r.go.is_none(), "nothing starts before the answer");
    p.click("Cancel");
    assert!(p.r.question.is_none() && p.r.go.is_none());
    p.click("Resume");
    p.click("Go on");
    assert!(
        matches!(
            &p.r.go,
            Some(Ask::With {
                what: With::Continue,
                ..
            })
        ),
        "{:?} {:?}",
        p.r.go,
        p.r.refused
    );
    p.r.go = None;
    // It isn't asked again while it stays as it is.
    p.click("Add a note");
    assert!(p.r.go.take().is_some());

    // Another add-on's version can be looked at and nothing else.
    write("another");
    p.look_again();
    assert!(p.has("Made with another") && p.has("Open folder"));
    for words in ["Resume", "Add a note", "Copy brief for an AI"] {
        assert!(!p.has(words), "{words}");
    }
}

/// While it renders: Cancel, and an end by force once it doesn't react.
#[test]
fn a_render_that_doesnt_react_can_be_ended() {
    let mut p = Player::new("stuck", false);
    p.click("Example");
    let shared = p.r.live.clone();
    let long_ago = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
    {
        let mut l = job::lock(&shared);
        (l.running, l.label, l.task, l.tasks) = (true, "Ramp".into(), 2, 3);
        (l.started, l.heard) = (Some(Instant::now()), true);
        l.progress.message = "Frame 3 of 97".into();
    }
    p.r.runs = Some((key(), "Example".into()));
    assert!(p.has("Ramp (2 of 3)") && p.has("Frame 3 of 97"));
    // Nothing on it moves by itself, so the window is drawn a few times a
    // second and leaves the processor to the render.
    for _ in 0..5 {
        p.frame(vec![]);
    }
    assert!(
        !p.ctx.has_requested_repaint(),
        "{:?}",
        p.ctx.repaint_causes()
    );
    assert!(
        p.r.blocks_closing()
            .unwrap()
            .contains("Example is rendering")
    );
    p.click("Cancel");
    assert!(p.has("Stopping.") && !p.has("End it now"));
    {
        let mut l = job::lock(&shared);
        (l.started, l.cancel) = (Some(long_ago), Some(long_ago));
    }
    p.click("End it now");
    assert!(job::lock(&shared).force);
}

fn share_key() -> Key {
    Key::from_folder("local-example-share").unwrap()
}

/// The example that shares renders out as a local copy, switched on.
fn put_sharer(p: &mut Player, exe: Option<&Path>) {
    let to = p.dir.join("local/example-share");
    let from = example().with_file_name("example-share");
    copy(&from, &to);
    let program = to.join("example-share.exe");
    match exe {
        Some(exe) => drop(fs::copy(exe, program).unwrap()),
        None => fs::write(program, "not a program").unwrap(),
    }
    switch_sharer(p, true);
}

fn switch_sharer(p: &mut Player, on: bool) {
    let set = |s: &mut sightline_addons::State| s.on = on;
    let addons = &p.r.engine.addons;
    addons.change_state(&share_key(), None, set).unwrap();
    p.look_again();
}

fn draw_on(p: &mut Player, on: Where) {
    let choice = p.r.choice();
    p.r.set_choice(Choice { on, ..choice });
    p.settle();
}

/// The computers come from the add-on's answer; here it is made up.
#[test]
fn a_render_goes_only_where_it_is_known_to_go() {
    let mut p = Player::new("render-on", false);
    p.click("Example");
    assert!(p.r.sharer().is_none() && !p.has("Render on"));
    put_sharer(&mut p, None);
    // The stand-in can't answer: that is said, and this PC still draws.
    assert!(p.r.sharer().is_some() && p.has("Look again"));
    assert_eq!(p.r.sharing(), Ok(None));

    let of = (share_key(), p.r.sharer().unwrap().stamp.clone());
    let all: Vec<Computer> = serde_json::from_value(json!([
        {"id": "a", "name": "Studio", "state": "ready", "text": "Fine.", "way": "cuda"},
        {"id": "b", "name": "Laptop", "state": "asleep", "text": "Is it awake?", "way": "cuda"}]))
    .unwrap();
    let all = Connected {
        here: Some("cuda".into()),
        here_text: String::new(),
        computers: all,
    };
    let answer = |r: &mut Renderers, a| r.take_computers((of.clone(), a));
    // One that was asked before an update says nothing any more.
    p.r.take_computers(((share_key(), "old".into()), Ok(all.clone())));
    assert!(p.has("Look again") && !p.has("Studio"));
    answer(&mut p.r, Ok(all.clone()));
    assert!(p.has("Render on") && p.has("This PC") && !p.has("is asleep"));

    draw_on(&mut p, Where::All);
    assert!(p.has("All computers") && p.has("Laptop is asleep. It joins when it's back."));
    let sharing = p.r.sharing().unwrap().unwrap();
    assert_eq!(sharing.key, share_key());
    assert!(sharing.on.this_pc && sharing.on.computers == ["a", "b"]);
    assert_eq!(p.saved()["of"][KEY]["on"], "all");
    draw_on(&mut p, Where::One("b".into()));
    assert!(p.has("Laptop") && p.has("Is it awake?"));
    let on = p.r.sharing().unwrap().unwrap().on;
    assert!(!on.this_pc && on.computers == ["b"]);

    // Another kind of computer: alone, or not at all.
    let mut kinds = all.clone();
    kinds.computers[1].way = Some("metal".into());
    answer(&mut p.r, Ok(kinds.clone()));
    let s = p.r.sharing().unwrap().unwrap();
    assert!(s.on.way == "metal" && !s.as_here);
    draw_on(&mut p, Where::All);
    let s = p.r.sharing().unwrap().unwrap();
    assert!(s.on.computers == ["a"] && s.as_here);
    assert!(p.has("Laptop draws differently from this PC"));
    p.tidy(300.0);
    p.size = egui::vec2(420.0, 1600.0);
    kinds.computers[0].way = None;
    answer(&mut p.r, Ok(kinds.clone()));
    assert_eq!(p.r.sharing(), Ok(None));
    assert!(p.has("All computers") && p.has("Only this PC draws."));
    kinds.here = None;
    answer(&mut p.r, Ok(kinds.clone()));
    assert!(p.has("doesn't know yet how this PC draws. Press Look again"));
    kinds.here_text = "This PC's card doesn't answer.".into();
    answer(&mut p.r, Ok(kinds.clone()));
    assert!(p.has("This PC's card doesn't answer. Then press Look again"));
    p.press("Render");
    assert_eq!(p.r.ask, None);
    draw_on(&mut p, Where::One("a".into()));
    assert!(p.has("Studio can't draw yet."));
    p.press("Render");
    assert_eq!(p.r.ask, None);
    answer(&mut p.r, Ok(all.clone()));
    draw_on(&mut p, Where::One("b".into()));
    p.tidy(300.0);
    p.size = egui::vec2(420.0, 1600.0);

    // It can't tell now. Nothing is drawn somewhere else instead.
    answer(&mut p.r, Err("The list can't be read.".into()));
    assert!(p.has("The list can't be read. Look again, or pick This PC."));
    p.press("Render");
    assert_eq!(p.r.ask, None);
    p.press("Quick preview");
    assert_eq!(p.r.ask.take(), Some(Ask::Preview), "that is always here");
    // It was disconnected.
    let mut left = all.clone();
    left.computers.truncate(1);
    answer(&mut p.r, Ok(left));
    assert_eq!(p.r.sharing(), Ok(None));
    assert!(p.has("This PC") && !p.has("Laptop"));

    // Switched off, it is as if there were none; the pick is kept.
    draw_on(&mut p, Where::All);
    switch_sharer(&mut p, false);
    assert!(!p.has("Render on"));
    assert_eq!(p.r.sharing(), Ok(None));
    assert_eq!(p.r.choice().on, Where::All);

    // Nobody there: no add-on uses the network for a screenshot.
    switch_sharer(&mut p, true);
    p.restart(true);
    assert!(p.r.sharer().is_some() && !p.r.looks_for_computers());
    assert_eq!(p.r.sharing(), Ok(None));
    assert!(!p.has("Render on"));
}

#[test]
fn the_computers_are_looked_for_when_the_workspace_opens() {
    let mut p = Player::new("render-on-look", false);
    p.click("Example");
    put_sharer(&mut p, None);
    // Every look here fails, so an answer that stays shows there was none.
    let of = (share_key(), p.r.sharer().unwrap().stamp.clone());
    let known = |p: &mut Player| {
        p.r.take_computers((of.clone(), Ok(Connected::default())));
        p.settle();
        !p.has("Look again")
    };
    assert!(known(&mut p));
    p.around.back = true;
    p.tick();
    p.around.back = false;
    p.look_again();
    assert!(!p.has("Look again"), "not because the window has the focus");
    p.around.settings = true;
    p.tick();
    p.around.settings = false;
    p.settle();
    assert!(p.has("Look again"), "one may have been connected there");
    assert!(known(&mut p));
    p.around.rendering = false;
    p.tick();
    p.around.rendering = true;
    p.settle();
    assert!(p.has("Look again"));
}

#[test]
fn the_computers_at_work_are_shown() {
    let mut p = Player::new("render-on-work", false);
    p.click("Example");
    let shared = p.r.live.clone();
    let status = json!({"format": "sightline-share-status", "version": 1, "run": "run-1",
        "at": 5.5, "state": "drawing", "text": "Going well.", "done": 142, "of": 248,
        "left": 840.0, "finish_here": true, "computers": [
            {"id": "this-pc", "name": "", "state": "waiting", "done": 0},
            {"id": "a", "name": "Studio", "state": "drawing", "done": 142, "seconds": 14.0},
            {"id": "b", "name": "Laptop", "state": "left out", "text": "It needs an update."}]});
    {
        let mut l = job::lock(&shared);
        (l.running, l.label, l.task, l.tasks) = (true, "Ramp".into(), 1, 1);
        (l.begun, l.started) = (Some(Instant::now()), Some(Instant::now()));
        l.drawing = Some(job::Drawing {
            sharer: "Example render on".into(),
            ..job::Drawing::default()
        });
    }
    p.r.runs = Some((key(), "Example".into()));
    assert!(p.has("Getting the other computers ready"));
    let drawing = |f: &dyn Fn(&mut job::Drawing)| f(job::lock(&shared).drawing.as_mut().unwrap());
    drawing(&|d| d.status = serde_json::from_value(status.clone()).unwrap());
    for words in [
        "142 of 248 pictures · about 14 min left",
        "This PC",
        "waiting",
        "142 · 14 s each",
        "left out",
        "It needs an update.",
        "Going well.",
    ] {
        assert!(p.has(words), "{words}: {:?}", p.sees());
    }
    p.tidy(300.0);
    p.size = egui::vec2(420.0, 1600.0);
    p.click("Finish on this PC");
    drawing(&|d| assert!(d.finish_here));
    assert!(p.has("This PC draws the rest.") && !p.has("Finish on this PC"));
    assert!(!p.has("End it now"));
    drawing(&|d| d.silent = true);
    assert!(p.has("Example render on hasn't said anything for a while.") && p.has("End it now"));
    p.click("Cancel");
    assert!(p.has("Stopping the other computers."));

    // What came back is taken in, and that can be cancelled too.
    {
        let mut l = job::lock(&shared);
        (l.drawing, l.collecting, l.cancel) = (None, Some(true), None);
    }
    assert!(p.has("Stopping. The pictures that came back are taken in first."));
    p.click("Cancel");
    assert!(job::lock(&shared).cancel.is_some());
}

fn renderer(shots: &[&str]) -> Renderer {
    let bytes = fs::read(example().join("addon.json")).unwrap();
    let m = sightline_addons::Manifest::parse(&bytes).unwrap();
    let shots = shots.iter().map(|s| (*s).to_owned()).collect();
    Renderer {
        shots: Some(shots),
        ..m.renderer.unwrap()
    }
}

#[test]
fn what_a_renderer_doesnt_render_is_said() {
    let tl = shot::tests::timeline();
    let pov = PovShot::new(
        "Eyes",
        76_561_197_960_287_930,
        Tick::new(100.0),
        Tick::new(160.0),
    );
    let follow = PovShot {
        follow: Some(Default::default()),
        ..pov.clone()
    };
    let nobody = PovShot {
        player: 2,
        ..follow.clone()
    };
    let doc = Document {
        paths: vec![CameraPath::new("Ramp")],
        shots: vec![pov, follow, nobody],
        ..Default::default()
    };
    let why = |item, m: &Renderer| {
        let able = Able { label: "Film", m };
        Some(able.problem(&doc, item, &tl)?.why)
    };
    let all = renderer(&["path", "follow"]);
    assert!(
        why(Item::Path(0), &all)
            .unwrap()
            .contains("needs more keys")
    );
    assert_eq!(
        why(Item::Shot(0), &all).unwrap(),
        "Film doesn't render a player's own view."
    );
    // Not one that says it does either: Sightline can't give it that yet.
    assert!(why(Item::Shot(0), &renderer(&["follow", "pov"])).is_some());
    assert_eq!(why(Item::Shot(1), &all), None);
    assert_eq!(
        why(Item::Shot(2), &all).unwrap(),
        "Eyes: its player isn't alive when it starts."
    );
    let only = renderer(&["path"]);
    assert_eq!(
        why(Item::Shot(1), &only).unwrap(),
        "Film doesn't render follow shots."
    );
}

#[test]
fn the_first_thing_to_do_is_said_first() {
    let mut f = Facts {
        addon: Some(Blocked {
            why: "add-on".into(),
            fix: None,
        }),
        demo: false,
        look: Some("look".into()),
        models: Some("models".into()),
        path: Some("path".into()),
        cs2: Some("cs2".into()),
        no_shot: true,
        shot: Some(Blocked {
            why: "shot".into(),
            fix: Some(Fix::Settings),
        }),
    };
    let mut said = Vec::new();
    let mut say = |f: &Facts| said.push(first_reason(f).map(|b| b.why));
    say(&f);
    f.addon = None;
    say(&f);
    f.demo = true;
    say(&f);
    f.look = None;
    say(&f);
    f.models = None;
    say(&f);
    f.path = None;
    say(&f);
    f.cs2 = None;
    say(&f);
    f.no_shot = false;
    say(&f);
    f.shot = None;
    say(&f);
    let said: Vec<_> = said.into_iter().map(Option::unwrap_or_default).collect();
    assert_eq!(
        said,
        [
            "add-on",
            "Open a demo first.",
            "look",
            "models",
            "path",
            "cs2",
            "Add a camera path or a shot first.",
            "shot",
            ""
        ]
    );
}

/// `--render-with` takes the first looks and what is named, never what the
/// player picked in the window.
#[test]
fn the_command_line_has_a_choice_of_its_own() {
    let mut p = Player::new("start", false);
    p.click("Example");
    p.click("Sunset");
    let l = p.r.looks().unwrap();
    let at = |looks: &[&str], quality: Option<&str>| AtStart {
        renderer: KEY.into(),
        looks: looks.iter().map(|l| (*l).to_owned()).collect(),
        quality: quality.map(str::to_owned),
        ..AtStart::default()
    };
    let ask = |a: &AtStart| {
        let mut c = Choice::default();
        choice_at_start(&l, a, &mut c).map(|()| l.ask(&c).unwrap())
    };
    let asked = ask(&at(&["dark", "thick"], Some("draft"))).unwrap();
    assert_eq!(
        (&*asked.look["tint"], &*asked.look["frame"]),
        ("dark", "thick")
    );
    assert_eq!(asked.quality, "draft");
    assert_ne!(ask(&at(&[], None)).unwrap().look["tint"], "sunset");
    let no = |a| format!("{:#}", ask(&a).unwrap_err());
    assert!(no(at(&["nope"], None)).contains("no look called nope"));
    assert!(no(at(&[], Some("nope"))).contains("no quality called nope"));

    let before = p.saved();
    let engine = p.r.engine.clone();
    let mut r = Renderers::new(engine, p.r.files.clone(), Some(at(&["dark"], None)), false);
    r.begin();
    assert!(r.on() && r.choice().look.is_empty());
    p.r = r;
    p.r.touched = Some(Instant::now());
    for _ in 0..3 {
        p.tick();
    }
    std::thread::sleep(SETTLED);
    p.tick();
    assert!(!p.r.saving);
    assert_eq!(p.saved(), before);
}

/// Every text of an add-on as long as it may be, in a narrow column and in
/// the usual one.
#[test]
fn long_texts_leave_everything_free() {
    let mut p = Player::new("long", false);
    let tool = p.dir.join("local/example-renderer");
    let (wide, words) = ("W".repeat(40), "long words ".repeat(18));
    let words = words.trim().to_owned();
    edit(&tool.join("addon.json"), |m| {
        m["renderer"]["label"] = json!("W".repeat(24));
        for a in m["renderer"]["actions"].as_array_mut().unwrap() {
            a["label"] = json!(wide);
        }
    });
    edit(&tool.join("settings.json"), |s| {
        for list in ["kinds", "qualities"] {
            for x in s[list].as_array_mut().unwrap() {
                x["label"] = json!(wide);
                x["about"] = json!(words);
            }
        }
        for x in s["groups"][0]["settings"].as_array_mut().unwrap() {
            x["label"] = json!(wide);
            if x["type"] == "choice" {
                x["options"][0][1] = json!("W".repeat(80));
            } else if x["type"] == "number" || x["type"] == "int" {
                x["unit"] = json!("W".repeat(10));
            }
        }
    });
    edit(&tool.join("presets/tint/plain.json"), |q| {
        q["label"] = json!(wide);
        q["about"] = json!(words);
    });
    p.look_again();
    p.r.pick(Some(key()));
    p.settle();
    let wrong = p.r.addon_problem().map(|b| b.why);
    assert_eq!(wrong, None);
    p.click("Picture");
    let folder = p.r.root(&p.cfg.render_dir).unwrap().join("2026-01-01-x");
    let version = folder.join("versions/001-first");
    fs::create_dir_all(&version).unwrap();
    shot::tests::files(60).write(&folder.join("shot")).unwrap();
    let receipt = json!({"format": "sightline-render-receipt", "version": 2, "status": "partial",
        "producer": {"id": "example-renderer", "version": "0.1.0"},
        "frames": {"done": 12, "of": 97},
        "name": "W".repeat(60), "by": wide, "note": words,
        "look": {"tint": {"id": "gone", "label": wide}}});
    fs::write(version.join("receipt.json"), receipt.to_string()).unwrap();
    p.look_again();
    assert!(p.has("12 of 97 frames") && !p.has("can't be read"));
    p.r.shown = Some((folder, "001-first".into()));
    p.r.refused = Some(words.clone());
    p.r.missing = Some(words.clone());
    p.r.blocked = Some(Blocked {
        why: words,
        fix: Some(Fix::Settings),
    });
    p.change("picture", "grey", &json!(0.25));
    for wide in [320.0, 420.0] {
        p.tidy(wide);
        // With a name field open.
        let kind = "tint".into();
        let what = panel::Open::Save { kind };
        let (name, error) = ("W".repeat(40), Some("x".repeat(120)));
        p.r.field = Some(panel::Field { what, name, error });
        p.tidy(wide);
        p.r.field = None;
    }
}

#[cfg(windows)]
fn hold(file: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    // Nobody else may even read it.
    let mut o = fs::File::options();
    o.read(true).share_mode(0).open(file).unwrap()
}

/// `renderers.json` can't be read when Sightline starts, and later it can.
#[cfg(windows)]
#[test]
fn a_file_that_is_busy_at_the_start_changes_no_command() {
    let mut p = Player::new("late", false);
    p.click("Example");
    p.click("Sunset");
    p.click("CS2");
    let before = p.saved();
    let file = p.dir.join("renderers.json");
    let start = |at| Renderers::new(p.r.engine.clone(), p.r.files.clone(), at, false);
    let at = AtStart {
        renderer: KEY.into(),
        ..AtStart::default()
    };
    let (mut asked, mut plain) = (start(Some(at)), start(None));
    let held = hold(&file);
    asked.begin();
    plain.begin();
    assert!(asked.on() && !plain.read);
    assert!(plain.unread.as_ref().unwrap().contains("right now"));
    drop(held);
    p.r = asked;
    p.settle();
    assert!(p.r.on() && p.r.choice().look.is_empty());
    // Without a command it is read as soon as it can be.
    p.r = plain;
    p.settle();
    assert!(!p.r.on() && p.r.choices.of[KEY].look["tint"].label == "Sunset");
    assert_eq!(p.r.unread, None);
    assert_eq!(p.saved(), before);
    // Until then nothing can be picked, which would be written over it.
    (p.r.read, p.r.reading) = (false, true);
    p.press("Example");
    assert!(!p.r.on());
    (p.r.read, p.r.reading) = (true, false);
    p.press("Example");
    assert!(p.r.on());
}

/// A second renderer, a copy of the example under another name.
fn put_second(p: &mut Player) -> Key {
    let tool = p.dir.join("local/second");
    put_example(&tool);
    edit(&tool.join("addon.json"), |m| {
        m["id"] = json!("second");
        m["renderer"]["label"] = json!("Second");
        m["uses"].as_object_mut().unwrap().remove("setup");
    });
    let second = Key::from_folder("local-second").unwrap();
    let on = |s: &mut sightline_addons::State| s.on = true;
    let addons = &p.r.engine.addons;
    addons.change_state(&second, None, on).unwrap();
    p.look_again();
    second
}

/// A look is saved for one renderer while another one is picked.
#[test]
fn a_saved_look_is_only_its_own_renderers() {
    let mut p = Player::new("other", false);
    let second = put_second(&mut p);
    p.click("Second");
    p.click("Sunset");
    p.click("Example");
    p.click("Dark");
    p.r.ask = Some(Ask::SaveLook {
        kind: "tint".into(),
        name: "Dusk".into(),
        over: None,
    });
    p.tick();
    assert!(p.r.busy);
    // The switch is off for as long as that takes.
    p.frame(vec![]);
    let (all, _) = p.frame(vec![]);
    let at = all.iter().find(|t| t.0 == "Second").unwrap().1;
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        let modifiers = egui::Modifiers::NONE;
        p.frame(vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers,
            },
        ]);
    }
    assert_eq!(p.r.picked, Some(key()));
    // An add-on that was removed in between changes the pick all the same.
    p.r.pick(Some(second));
    p.settle();
    assert_eq!(p.picked("tint").as_deref(), Some("Sunset"));
    assert!(!p.r.busy && !p.has("Dusk"));
    p.click("Example");
    assert!(p.has("Dusk"), "it is saved for the first");
    assert_eq!(p.picked("tint").as_deref(), Some("Dark"));
}

/// What is picked while a look is saved stays picked.
#[test]
fn a_saved_look_takes_no_pick_away() {
    let mut p = Player::new("meanwhile", false);
    p.click("Example");
    p.click("Dark");
    p.r.ask = Some(Ask::SaveLook {
        kind: "tint".into(),
        name: "Dusk".into(),
        over: None,
    });
    p.tick();
    let (l, mut c) = (p.r.looks().unwrap(), p.r.choice());
    l.pick(&mut c, l.named("tint", "Sunset").unwrap());
    p.r.set_choice(c);
    p.settle();
    assert_eq!(p.picked("tint").as_deref(), Some("Sunset"));
    assert!(p.has("Dusk"), "and it is saved");
}

/// Nothing is written into CS2's folder, as for a render in CS2.
#[test]
fn a_render_never_goes_into_the_game() {
    let mut p = Player::new("game", false);
    p.click("Example");
    let game = p.dir.join("cs2/game");
    let exe = game.join("bin/win64/cs2.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, "").unwrap();
    let root = game.join("csgo/renders");
    let refused = |tasks| {
        let bench = Bench {
            root: root.clone(),
            installs: sightline_hlae::launch::InstallPaths {
                cs2_exe: Some(exe.clone()),
                ..Default::default()
            },
            ..bench(&p, "")
        };
        assert!(job::start(&p.r.live, bench, tasks));
        let all = ends(&p);
        let Err(Fail::Why(why)) = &all[0].result else {
            panic!("{all:?}")
        };
        assert!(why.contains("inside CS2's game folder"), "{why}");
        assert_eq!(all.len(), 1, "it is said once");
        assert!(!root.exists() && !p.dir.join("renders.json").exists());
    };
    refused(vec![make(&p, 60, false), make(&p, 30, false)]);
    // A version that is there already is no way in either.
    let (folder, version) = (root.join("shot"), String::from("001-x"));
    let works = [
        Work::Finish {
            folder: folder.clone(),
            version: version.clone(),
        },
        Work::Action {
            id: "open".into(),
            folder: folder.clone(),
            version: version.clone(),
        },
        Work::MakeLook {
            action: "look".into(),
            folder,
            version,
            name: "Dusk".into(),
            over: None,
        },
    ];
    for work in works {
        refused(vec![Task {
            label: "x".into(),
            work,
        }]);
    }
}

/// Sightline closes right after a click.
#[test]
fn the_last_click_is_saved_too() {
    let mut p = Player::new("exit", false);
    p.click("Example");
    p.click("Sunset");
    p.change("picture", "grey", &json!(0.25));
    let grey = |p: &Player| p.saved()["of"][KEY]["changed"]["picture"]["grey"].clone();
    assert_eq!(grey(&p), Value::Null);
    p.r.save_now().unwrap();
    assert_eq!(grey(&p), 0.25);
    // But nothing of a run that nobody is at.
    p.restart(true);
    p.change("picture", "grey", &json!(0.5));
    p.r.save_now().unwrap();
    assert_eq!(grey(&p), 0.25);
}

// ---- with the real example program ------------------------------------------

/// The built `example-renderer.exe`. `SIGHTLINE_EXAMPLE_SLOW=5` beside it, or
/// its renders are over before anything can happen to them.
const REAL: &str = "SIGHTLINE_TEST_EXAMPLE";

/// The example renderer with its own program, picked with the Sunset tint.
fn real(name: &str) -> Player {
    let exe = std::env::var_os(REAL).expect("the built example-renderer.exe");
    assert!(std::env::var_os("SIGHTLINE_EXAMPLE_SLOW").is_some());
    let mut p = Player::new(name, false);
    let to = p.dir.join("local/example-renderer/example-renderer.exe");
    fs::copy(exe, to).unwrap();
    p.look_again();
    p.click("Example");
    p.click("Sunset");
    p.click("Draft");
    p
}

/// Frames that take the example long enough to do something meanwhile.
const LONG: u32 = 1000;

fn make(p: &Player, fps: u32, preview: bool) -> Task {
    Task {
        label: format!("{fps}"),
        work: Work::Make {
            files: Box::new(shot::tests::files(fps)),
            choice: p.r.choice(),
            preview,
            after: job::lock(&p.r.live).previewed.clone().filter(|_| !preview),
            anew: false,
        },
    }
}

fn bench(p: &Player, root: &str) -> Bench {
    Bench {
        engine: p.r.engine.clone(),
        key: key(),
        stamp: String::new(),
        root: p.dir.join(root),
        known: p.dir.join("renders.json"),
        paths: Paths::default(),
        installs: Default::default(),
        demo: None,
        doors: Default::default(),
        sharing: None,
    }
}

/// From the button to the clip with pretend computers, a cancel in between,
/// and a preview that is gone on with. Needs `example-share.exe` beside the
/// other program.
#[test]
#[ignore = "needs SIGHTLINE_TEST_EXAMPLE and SIGHTLINE_EXAMPLE_SLOW"]
fn a_render_goes_out_and_comes_back() {
    let mut p = real("real-share");
    let exe = PathBuf::from(std::env::var_os(REAL).unwrap());
    put_sharer(&mut p, Some(&exe.with_file_name("example-share.exe")));
    let engine = p.r.engine.clone();
    let sharer = p.r.sharer().unwrap().clone();
    for name in ["Studio", "Laptop"] {
        let typed = setup::Typed::new(name).unwrap();
        engine
            .with_rules(|rules| {
                setup::act_with(&engine.addons, &sharer, rules, "add", Some(&typed)).map(drop)
            })
            .unwrap();
    }
    let act = engine.addons.data_dir(&sharer.key).join("act.json");
    fs::write(&act, json!({"slow": 50}).to_string()).unwrap();
    p.r.see_computers(true);
    p.settle();
    assert!(p.has("Render on"), "{:?}", p.sees());
    draw_on(&mut p, Where::All);
    let sharing = p.r.sharing().unwrap();
    assert!(sharing.is_some());
    let begin = |task: Task| {
        let bench = Bench {
            sharing: sharing.clone(),
            ..bench(&p, "a")
        };
        assert!(job::start(&p.r.live, bench, vec![task]));
    };

    // A quick preview is drawn here, and its scene goes out afterwards.
    begin(make(&p, 60, true));
    let first = ends(&p).remove(0);
    assert!(matches!(first.result, Ok((Did::Previewed, _))), "{first:?}");
    begin(make(&p, 60, false));
    until("a picture", &p, |l| {
        let s = l.drawing.as_ref().and_then(|d| d.status.as_ref());
        s.is_some_and(|s| s.done > 0)
    });
    p.r.stop();
    let e = ends(&p).remove(0);
    assert_eq!(e.result, Err(Fail::Cancelled));
    assert_eq!((&e.folder, &e.version), (&first.folder, &first.version));
    let at = (e.folder.unwrap(), e.version.unwrap());
    let (done, of) = frames(&at);
    assert!(0 < done && done < of, "{done} of {of}");
    assert!(job::lock(&p.r.live).cancel.is_some());

    let (folder, version) = at.clone();
    begin(Task {
        label: "again".into(),
        work: Work::Finish { folder, version },
    });
    let e = ends(&p).remove(0);
    assert!(matches!(e.result, Ok((Did::Rendered, _))), "{e:?}");
    assert_eq!(frames(&at), (of, of));
    assert!(!at.0.join(".sent").exists());

    // A preview from this PC isn't gone on with by one that draws in another
    // way.
    begin(make(&p, 60, true));
    let preview = ends(&p).remove(0);
    fs::write(&act, json!({"ways": {"1": "other"}}).to_string()).unwrap();
    p.r.see_computers(true);
    p.settle();
    draw_on(&mut p, Where::One("1".into()));
    let bench = Bench {
        sharing: p.r.sharing().unwrap(),
        ..bench(&p, "a")
    };
    assert_eq!(bench.sharing.as_ref().unwrap().on.way, "other");
    assert!(job::start(&p.r.live, bench, vec![make(&p, 60, false)]));
    let e = ends(&p).remove(0);
    assert!(matches!(e.result, Ok((Did::Rendered, _))), "{e:?}");
    assert_eq!(e.folder, preview.folder);
    assert_ne!(e.version, preview.version);

    // Prepared again, a preview of this very shot doesn't count either.
    let (folder, before) = one(&p, "a", make(&p, 60, true), &Did::Previewed);
    let mut again = make(&p, 60, false);
    if let Work::Make { anew, .. } = &mut again.work {
        *anew = true;
    }
    let after = one(&p, "a", again, &Did::Rendered);
    assert_eq!(after.0, folder);
    assert_ne!(after.1, before);
    let base = fs::read_to_string(folder.join("base.json")).unwrap();
    assert!(base.contains('2'), "{base}");
    // Render after it starts from the new scene, not from that preview.
    let next = one(&p, "a", make(&p, 60, false), &Did::Rendered);
    assert!(next.0 == folder && next.1 != before && next.1 != after.1);
}

/// The other computers can draw for hours, and then the pictures are checked.
#[test]
fn checking_what_came_back_is_no_silence() {
    let begun = Instant::now();
    let mut l = Live {
        started: Some(begun),
        drawing: Some(job::Drawing::default()),
        ..Live::default()
    };
    l.drawn();
    assert_eq!(l.stuck(begun + 2 * job::PATIENCE), None);
    assert!(l.progress.message.starts_with("Checking"));
}

fn start(p: &Player, root: &str, tasks: Vec<Task>) {
    assert!(job::start(&p.r.live, bench(p, root), tasks));
}

#[track_caller]
fn until(what: &str, p: &Player, f: impl Fn(&Live) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !f(&job::lock(&p.r.live)) {
        assert!(Instant::now() < end, "{what} never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn ends(p: &Player) -> Vec<job::Ended> {
    until("the end", p, |l| !l.running);
    std::mem::take(&mut job::lock(&p.r.live).ended)
}

/// One task that ends well: its folder and version.
#[track_caller]
fn one(p: &Player, root: &str, task: Task, did: &Did) -> (PathBuf, String) {
    start(p, root, vec![task]);
    let e = ends(p).remove(0);
    assert_eq!(e.result.as_ref().map(|(d, _)| d), Ok(did), "{e:?}");
    (e.folder.unwrap(), e.version.unwrap())
}

fn frames(at: &(PathBuf, String)) -> (u64, u64) {
    let r = sightline_addons::render::receipt(&at.0, &at.1).unwrap();
    (r.frames.done, r.frames.of)
}

#[test]
#[ignore = "needs SIGHTLINE_TEST_EXAMPLE and SIGHTLINE_EXAMPLE_SLOW"]
fn render_goes_on_with_a_preview_only_if_nothing_changed() {
    let p = real("real-preview");
    let preview = |root: &str| one(&p, root, make(&p, 60, true), &Did::Previewed);
    let whole = |root: &str| one(&p, root, make(&p, 60, false), &Did::Rendered);
    let first = preview("a");
    let (done, of) = frames(&first);
    assert!(done < of);
    assert_eq!(whole("a"), first);
    assert_eq!(frames(&first), (of, of));

    // Another render folder was chosen.
    let there = preview("a");
    assert_ne!(there, first);
    let other = whole("b");
    assert!(other.0.starts_with(p.dir.join("b")), "{other:?}");
    assert_eq!(frames(&there), (done, of));

    // The look was saved over: the same name, something else in it.
    let before = preview("a");
    let sunset = p
        .dir
        .join("local/example-renderer/presets/tint/sunset.json");
    edit(&sunset, |s| s["settings"]["picture"]["grey"] = json!(0.9));
    let after = whole("a");
    assert_eq!(after.0, before.0, "the same shot");
    assert_ne!(after.1, before.1);
    assert_eq!(frames(&before), (done, of));
}

#[test]
#[ignore = "needs SIGHTLINE_TEST_EXAMPLE and SIGHTLINE_EXAMPLE_SLOW"]
fn a_queue_goes_on_after_a_failure_and_stops_with_the_add_on() {
    let p = real("real-queue");
    let mut bad = make(&p, 50, false);
    if let Work::Make { choice, .. } = &mut bad.work {
        choice.quality.as_mut().unwrap().id = "gone".into();
    }
    start(&p, "a", vec![make(&p, 60, false), bad, make(&p, 30, false)]);
    let all = ends(&p);
    let how: Vec<_> = all.iter().map(|e| (&*e.label, e.result.is_ok())).collect();
    assert_eq!(how, [("60", true), ("50", false), ("30", true)], "{all:?}");
    assert!(matches!(all[1].result, Err(Fail::Why(_))));

    // Switched off while the first one renders.
    let tasks = [LONG, 60, 30].map(|fps| make(&p, fps, false));
    start(&p, "a", tasks.into());
    until("a frame", &p, |l| l.progress.done > 0);
    let off = |s: &mut sightline_addons::State| s.on = false;
    p.r.engine.addons.change_state(&key(), None, off).unwrap();
    let all = ends(&p);
    assert_eq!(all.len(), 2, "{all:?}");
    let Err(Fail::Why(why)) = &all[1].result else {
        panic!("{all:?}")
    };
    assert!(why.contains("The one after it wasn't started"), "{why}");
}

#[test]
#[ignore = "needs SIGHTLINE_TEST_EXAMPLE and SIGHTLINE_EXAMPLE_SLOW"]
fn a_cancelled_render_can_be_finished_and_a_stuck_one_ended() {
    let p = real("real-cancel");
    for force in [false, true] {
        let long = LONG - u32::from(force);
        start(&p, "a", vec![make(&p, long, false), make(&p, 60, false)]);
        until("a frame", &p, |l| l.progress.done > 0);
        {
            let mut l = job::lock(&p.r.live);
            (l.cancel, l.force) = (Some(Instant::now()), force);
        }
        let asked = Instant::now();
        let all = ends(&p);
        assert!(asked.elapsed() < Duration::from_secs(20));
        assert_eq!(all.len(), 1, "the next one isn't started: {all:?}");
        assert_eq!(all[0].result, Err(Fail::Cancelled));
        let at = (
            all[0].folder.clone().unwrap(),
            all[0].version.clone().unwrap(),
        );
        let (done, of) = frames(&at);
        assert!(done < of, "{done} of {of}");
        if force {
            // Nobody holds the folder any more.
            let (folder, version) = at.clone();
            let work = Work::Finish { folder, version };
            let label = "again".into();
            start(&p, "a", vec![Task { label, work }]);
            until("a frame", &p, |l| l.progress.done > 0);
            job::lock(&p.r.live).cancel = Some(Instant::now());
            assert_eq!(ends(&p)[0].result, Err(Fail::Cancelled));
        } else {
            let (folder, version) = at.clone();
            let work = Work::Finish { folder, version };
            let label = "again".into();
            assert_eq!(one(&p, "a", Task { label, work }, &Did::Rendered), at);
            assert_eq!(frames(&at), (of, of));
        }
    }
}

/// Any renderer add-on, its buttons pressed on a finished render of its own.
/// Needs, as whole paths:
/// - `SIGHTLINE_TEST_RENDERER`: the add-on's folder, used as it is;
/// - `SIGHTLINE_TEST_RENDERER_HOME`: the add-ons folder with what it keeps,
///   its setup done;
/// - `SIGHTLINE_TEST_RENDER`: a render's folder, **a copy**: versions are made
///   in it;
/// - `SIGHTLINE_TEST_RENDERER_CONFIG`: a `sightline.local.ron` with
///   `models_dir` and `source2viewer_cli`.
///
/// What an action opens for the player stays open.
struct Joint {
    p: Player,
    key: Key,
    folder: PathBuf,
}

impl Joint {
    fn new(name: &str) -> Joint {
        let var = |name: &str| {
            let v = std::env::var_os(format!("SIGHTLINE_TEST_{name}"));
            PathBuf::from(v.unwrap_or_else(|| panic!("needs SIGHTLINE_TEST_{name}")))
        };
        let (tool, folder) = (var("RENDERER"), var("RENDER"));
        let text = fs::read_to_string(var("RENDERER_CONFIG")).unwrap();
        let file = crate::config::FileConfig::parse(&text).unwrap();
        let m: Value = serde_json::from_slice(&fs::read(tool.join("addon.json")).unwrap()).unwrap();
        let key = Key::from_folder(&format!("local-{}", m["id"].as_str().unwrap())).unwrap();

        let mut p = Player::new(name, false);
        let local = tool.parent().unwrap().to_owned();
        let engine = Engine::new(var("RENDERER_HOME"), Some(local), None);
        let on = |s: &mut sightline_addons::State| s.on = true;
        engine.addons.change_state(&key, None, on).unwrap();
        p.r = Player::with(&p.dir, engine, false);
        // Its root is the folder above, under the add-on's label.
        let root = folder.parent().unwrap();
        p.cfg.render_dir = root.parent().unwrap().to_owned();
        p.cfg.models_dir = file.models_dir;
        p.cfg.source2viewer_cli = file.source2viewer_cli;
        p.settle();
        p.click(m["renderer"]["label"].as_str().unwrap());
        assert_eq!(p.r.picked, Some(key.clone()));
        let why = p.r.addon_problem().map(|b| b.why);
        assert_eq!(why, None, "its buttons are off");
        assert_eq!(p.r.root(&p.cfg.render_dir).as_deref(), Some(root));
        Joint { p, key, folder }
    }

    /// The versions there are, the newest first, as the panel lists them.
    fn versions(&self) -> Vec<(String, Outcome)> {
        let l = self.p.r.listing().unwrap();
        let r = l.renders.iter().find(|r| r.folder == self.folder).unwrap();
        let of = |v: &Version| Some((v.id.clone(), v.receipt.as_ref().ok()?.status));
        r.versions.iter().filter_map(of).collect()
    }

    fn show(&mut self, version: &str) {
        self.p.r.shown = Some((self.folder.clone(), version.into()));
        self.p.settle();
        self.still();
    }

    /// Until nothing moves any more: the picture comes later and pushes the
    /// buttons down.
    fn still(&mut self) {
        let (mut last, mut same) = (Vec::new(), 0);
        while same < 10 {
            let now = self.p.frame(vec![]).0;
            same = if now == last { same + 1 } else { 0 };
            last = now;
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[track_caller]
    fn click(&mut self, words: &str) {
        self.still();
        self.p.click(words);
    }

    /// Start what the last click asked for, as [`act`] does. The copy wasn't
    /// made here, so the first one asks.
    fn begin(&mut self) {
        if self.p.r.question.is_some() {
            self.click("Go on");
        }
        let r = &self.p.r;
        let models = self.p.cfg.models_dir.clone();
        let paths = r.paths(models.ok_or("no models_dir".into())).unwrap();
        let Some(Ask::With {
            folder,
            version,
            what,
        }) = self.p.r.go.take()
        else {
            panic!("nothing to do: {:?}", self.p.sees())
        };
        let task = going_on(&folder, &version, what).unwrap();
        let r = &self.p.r;
        let offer = r.offer().unwrap().clone();
        let bench = Bench {
            key: self.key.clone(),
            stamp: offer.stamp,
            root: r.root(&self.p.cfg.render_dir).unwrap(),
            known: r.files.known.clone().unwrap(),
            paths,
            installs: self.p.cfg.installs.clone(),
            ..bench(&self.p, "")
        };
        let r = &mut self.p.r;
        assert!(job::start(&r.live, bench, vec![task]));
        r.runs = Some((offer.key, offer.label));
    }

    #[track_caller]
    fn wait(&self, what: &str, f: impl Fn(&Live) -> bool) {
        let end = Instant::now() + Duration::from_secs(900);
        while !f(&job::lock(&self.p.r.live)) {
            assert!(Instant::now() < end, "{what} never came");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn end(&mut self) -> job::Ended {
        self.wait("the end", |l| !l.running);
        let e = std::mem::take(&mut job::lock(&self.p.r.live).ended).remove(0);
        println!("{}: {:?}, {:?}", e.label, e.version, e.result);
        self.p.r.runs = None;
        self.p.look_again();
        e
    }

    fn status(&self) -> String {
        let text = fs::read(self.folder.join("progress.json")).unwrap();
        let v: Value = serde_json::from_slice(&text).unwrap();
        v["status"].as_str().unwrap().to_owned()
    }
}

/// A process, told from a later one with the same number by its start.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
struct Process {
    id: u32,
    parent: u32,
    name: String,
    /// In milliseconds.
    started: i64,
}

fn processes() -> Vec<Process> {
    let list = "ConvertTo-Json -Compress @(Get-CimInstance Win32_Process | Where-Object \
                CreationDate | ForEach-Object { @{ id = $_.ProcessId; parent = \
                $_.ParentProcessId; name = $_.Name; started = \
                ([DateTimeOffset]$_.CreationDate).ToUnixTimeMilliseconds() } })";
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", list])
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

/// What this test started, and what that started.
fn started_here() -> Vec<Process> {
    let all = processes();
    let me = all.iter().find(|p| p.id == std::process::id()).unwrap();
    let mut found = vec![me.clone()];
    let mut i = 0;
    while let Some(of) = found.get(i).cloned() {
        // One that is older only has the number of a parent that is gone.
        let its = |p: &&Process| p.parent == of.id && p.started >= of.started && p.id != of.id;
        found.extend(all.iter().filter(its).cloned());
        i += 1;
    }
    found.remove(0);
    // The one that makes the list.
    found.retain(|p| !["powershell.exe", "conhost.exe"].contains(&&*p.name.to_lowercase()));
    found
}

/// All of them end, soon. In one run a launcher and what it had started were
/// seen two seconds after the add-on's program (2026-12-25), and nobody had
/// written down whose they were.
fn all_gone(before: &[Process], earlier: &[Process]) {
    let since = Instant::now();
    loop {
        let now = processes();
        let left: Vec<_> = before.iter().filter(|p| now.contains(p)).collect();
        println!("after {:.1?}: {left:?}", since.elapsed());
        if left.is_empty() {
            // What a launcher that was gone already had started isn't in
            // `before`. It can also be somebody else's, so it is only shown.
            let same = |p: &&Process| before.iter().any(|b| b.name == p.name);
            let new = now.iter().filter(|p| !earlier.contains(p)).filter(same);
            println!(
                "others by these names, new since: {:?}",
                new.collect::<Vec<_>>()
            );
            return;
        }
        assert!(since.elapsed() < Duration::from_secs(15), "still there");
    }
}

/// Every action that fits its newest finished version.
#[test]
#[ignore = "needs a renderer add-on and a copy of a render, see Joint"]
fn a_renderers_own_actions_from_their_buttons() {
    let mut j = Joint::new("joint-actions");
    let done = j.versions().into_iter().find(|v| v.1 == Outcome::Done);
    let version = done.expect("a finished version").0;
    let actions = j.p.r.manifest().unwrap().actions.clone();
    assert!(!actions.is_empty());
    for a in actions {
        j.show(&version);
        if !j.p.has(&a.label) {
            println!("{}: not offered for {version}", a.label);
            continue;
        }
        j.click(&a.label);
        let name = "Joint test look";
        if a.makes.is_some() {
            j.p.name(name);
            // The version's card is drawn after the looks'.
            let over = j.p.has("Save over it");
            j.click(if over { "Save over it" } else { "Save" });
        }
        let before = j.versions();
        j.begin();
        let e = j.end();
        assert!(e.result.is_ok(), "{}: {e:?}", a.label);
        assert_eq!(j.status(), "done");
        match &a.makes {
            Some(makes) => {
                assert_eq!(j.versions(), before);
                let l = j.p.r.looks().unwrap();
                assert!(l.named(&makes.preset, name).is_some_and(|p| p.own));
                assert!(j.p.has(name), "its chip");
            }
            None => println!("versions: {before:?}, then {:?}", j.versions()),
        }
    }
}

/// "End it now" while it renders a version that isn't finished, and the
/// folder is free for the next start.
#[test]
#[ignore = "needs a renderer add-on and a copy of a render, see Joint"]
fn a_renderer_is_ended_from_the_button_and_goes_on() {
    let mut j = Joint::new("joint-end");
    let open = j.versions().into_iter().find(|v| v.1 != Outcome::Done);
    let version = open.expect("a version with frames to render").0;
    for force in [true, false] {
        let earlier = processes();
        j.show(&version);
        let go = ["Resume", "Render it"].into_iter().find(|b| j.p.has(b));
        j.click(go.unwrap());
        j.begin();
        let first = Mutex::new(None);
        j.wait("a frame", |l| {
            let done = l.progress.done;
            l.heard && done > *first.lock().unwrap().get_or_insert(done) || !l.running
        });
        assert!(j.p.r.running(), "{:?}", j.end());
        let here = started_here();
        println!("at work: {here:?}");
        assert!(!here.is_empty());
        j.p.press("Cancel");
        if force {
            let ago = Instant::now().checked_sub(Duration::from_secs(61));
            {
                let mut l = job::lock(&j.p.r.live);
                (l.started, l.cancel) = (ago, ago);
            }
            j.p.press("End it now");
        }
        let asked = Instant::now();
        assert_eq!(j.end().result, Err(Fail::Cancelled));
        println!("force {force}: ended after {:.1?}", asked.elapsed());
        all_gone(&here, &earlier);
        // One that was ended had no time to say so.
        assert_eq!(j.status() == "cancelled", !force, "{}", j.status());
    }
}
