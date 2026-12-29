use super::*;
use crate::testing::{TestDir, manifest};

/// A renderer that lies in a folder on this PC, and its player.
struct Kit {
    d: TestDir,
    a: Addons,
    i: Installed,
}

impl Kit {
    fn new(name: &str) -> Kit {
        let d = TestDir::new(&format!("own-{name}"));
        let own = d.join("mine/tool");
        let mut m = manifest("tool", "1.0.0");
        m["uses"] = json!({"renderer": 1});
        m["renderer"] = json!({"label": "Tool", "settings": "settings.json", "presets": "presets"});
        let settings = json!({
            "kinds": [{"id": "mood", "label": "Mood"}, {"id": "camera", "label": "Camera style"}],
            "groups": [{"id": "light", "kind": "mood", "label": "Light", "settings": [
                {"id": "sun", "label": "Sun", "type": "number", "default": 1.0, "min": 0.0, "max": 5.0},
                {"id": "fog", "label": "Fog", "type": "number", "default": 0.0, "min": 0.0, "max": 1.0},
                {"id": "new", "label": "New", "type": "curve"},
                {"id": "blur", "kind": "camera", "label": "Blur", "type": "number", "default": 0.5,
                    "min": 0.0, "max": 1.0}]},
                {"id": "quality", "label": "Quality", "settings": []}],
            "qualities": [{"id": "good", "label": "Good", "settings": {"light": {"fog": 0.5}}}]
        });
        for (file, v) in [
            ("addon.json", m),
            ("settings.json", settings),
            (
                "presets/mood/game.json",
                json!({"label": "Game", "order": 1, "settings": {}}),
            ),
            (
                "presets/mood/dawn.json",
                json!({"label": "Dawn", "order": 2, "file": "dawn.blend",
                "by": "Someone", "sun_from_camera": -5.3, "with": {"camera": "film"},
                "settings": {"light": {"sun": 2.0, "new": [1, 2]}}}),
            ),
            (
                "presets/camera/clean.json",
                json!({"label": "Clean", "order": 1, "settings": {}}),
            ),
            (
                "presets/camera/film.json",
                json!({"label": "Film", "order": 2, "settings": {}}),
            ),
        ] {
            let f = own.join(file);
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, v.to_string()).unwrap();
        }
        fs::write(own.join("presets/mood/dawn.blend"), "a sky").unwrap();
        fs::write(own.join("tool.exe"), "x").unwrap();
        let a = Addons::new(d.join("addons"), Some(own));
        let i = a.scan().remove(0).installed.unwrap();
        Kit { d, a, i }
    }
    fn looks(&self) -> Looks {
        self.a.looks(&self.i).unwrap()
    }
    fn get(&self, kind: &str, id: &str) -> Preset {
        self.looks().preset(kind, id).unwrap().clone()
    }
    fn choice(&self, kind: &str, id: &str) -> Choice {
        let (looks, mut c) = (self.looks(), Choice::default());
        looks.pick(&mut c, looks.preset(kind, id).unwrap());
        c
    }
    fn save(&self, c: &Choice, name: &str, over: Option<&str>) -> Result<String> {
        self.a.save_look(&self.i, c, "mood", name, over).map(|s| {
            assert!(s.left.is_empty(), "{:?}", s.left);
            s.id
        })
    }
    fn dir(&self) -> PathBuf {
        self.a.own_presets(&self.i.key).unwrap()
    }
    fn put(&self, file: &str, v: &Value) {
        let f = self.dir().join(file);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, v.to_string()).unwrap();
    }
    /// Every file the player has, and what is in it.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let all = files_of(&self.dir()).unwrap_or_default().into_iter();
        all.map(|(n, p, _)| (n, fs::read(p).unwrap())).collect()
    }
    fn trash(&self) -> Vec<String> {
        let all = self.a.trash().unwrap();
        assert!(all.iter().all(|t| t.changed.is_empty()), "{all:?}");
        all.into_iter().map(|t| t.name).collect()
    }
    /// A look with a sky, a style of its own with a file, and one more that
    /// uses the add-on's style.
    fn with_totality(self) -> Kit {
        self.put("mood/my-totality-1.json", &json!({"label": "Totality", "by": "an assistant",
            "file": "my-totality-1.blend", "with": {"camera": "my-totality-1-camera"}, "anything": {"x": 1},
            "settings": {"light": {"sun": 3.0}}}));
        fs::write(self.dir().join("mood/my-totality-1.blend"), "dark sky").unwrap();
        self.put(
            "camera/my-totality-1-camera.json",
            &json!({"label": "Totality",
            "made_for": "my-totality-1", "file": "my-totality-1-camera.lens", "settings": {}}),
        );
        fs::write(self.dir().join("camera/my-totality-1-camera.lens"), "glass").unwrap();
        self
    }
}

#[cfg(windows)]
fn hold(file: &Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    // Others may read it, not move it.
    File::options().read(true).share_mode(1).open(file).unwrap()
}

#[test]
fn a_saved_look_holds_what_was_on_the_screen() {
    let k = Kit::new("save");
    let looks = k.looks();
    let mut c = k.choice("mood", "dawn");
    let fog = looks.settings.setting("light", "fog").unwrap();
    looks.set(&mut c, "light", fog, &json!(0.25));
    let id = k.save(&c, "  Late   Dawn! ", None).unwrap();
    assert!(id.starts_with("my-late-dawn-") && id.len() == 19, "{id}");
    let p = k.get("mood", &id);
    assert_eq!((p.own, p.label.as_str()), (true, "Late Dawn!"));
    assert_eq!(p.about, "Your own, made from Dawn.");
    assert_eq!((p.maker(), &p.made_for), (None, &None));
    assert_eq!(
        json!(p.settings),
        json!({"light": {"sun": 2.0, "fog": 0.25, "new": [1, 2]}})
    );
    assert_eq!(p.with["camera"], "film");
    assert_eq!(p.rest["sun_from_camera"], json!(-5.3));
    let (file, _) = p.file.as_ref().unwrap();
    assert!(file.starts_with(&id) && file.ends_with(".blend"), "{file}");
    assert_eq!(fs::read(k.dir().join("mood").join(file)).unwrap(), b"a sky");

    // The quality's value isn't the look's.
    let id = k.save(&k.choice("mood", "game"), "Mine", None).unwrap();
    assert_eq!(k.get("mood", &id).settings, look::Values::new());
    assert!(k.trash().is_empty());
}

#[test]
fn a_name_is_taken_once() {
    let k = Kit::new("names");
    let c = k.choice("mood", "game");
    let why = |name: &str, over: Option<&str>| {
        let before = k.files();
        let e = format!("{:#}", k.save(&c, name, over).unwrap_err());
        assert_eq!(k.files(), before);
        e
    };
    assert!(why(" dAWN ", None).contains("comes with"));
    assert!(why("\u{200b} ", None).contains("needs a name"));
    assert!(why(&"x".repeat(41), None).contains("40 characters"));
    let id = k.save(&c, "Mine", None).unwrap();
    assert!(why("MINE ", None).contains("already have a look called Mine"));
    assert!(why("Mine", Some("my-other-1")).contains("already have"));
    assert!(why("Gone", Some(&id)).contains("isn't here any more"));
    // Letters that can't be in a file's name.
    let cyrillic = k.save(&c, "Закат", None).unwrap();
    assert!(cyrillic.starts_with("my-look-"), "{cyrillic}");
    assert_eq!(k.get("mood", &cyrillic).label, "Закат");

    // An update brings one of that name: theirs stays theirs.
    let built_in = json!({"label": "mine", "settings": {}}).to_string();
    fs::write(k.d.join("mine/tool/presets/mood/mine.json"), built_in).unwrap();
    assert_eq!(k.save(&c, "Mine", Some(&id)).unwrap(), id);
    k.a.rename_look(&k.i, "mood", &id, "Mine").unwrap();
    let e = k.a.rename_look(&k.i, "mood", "mine", "Other").unwrap_err();
    assert!(e.to_string().contains("isn't here"), "not the add-on's");
}

#[test]
fn no_more_than_there_can_be() {
    let k = Kit::new("many");
    for n in 0..limit::OWN_PRESETS {
        let label = format!("L{n}");
        k.put(
            &format!("mood/my-{n}.json"),
            &json!({"label": label, "settings": {}}),
        );
    }
    let c = k.choice("mood", "game");
    let e = k.save(&c, "One more", None).unwrap_err().to_string();
    assert!(e.contains("Remove one first"), "{e}");
    k.save(&c, "L7", Some("my-7")).unwrap();
    k.a.remove_look(&k.i, "mood", "my-7").unwrap();
    k.save(&c, "One more", None).unwrap();
}

#[test]
fn saving_over_a_look_keeps_the_old_one_in_the_trash() {
    let k = Kit::new("over").with_totality();
    let before = k.files();
    let mut c = k.choice("mood", "my-totality-1");
    let looks = k.looks();
    let sun = looks.settings.setting("light", "sun").unwrap();
    looks.set(&mut c, "light", sun, &json!(4.0));
    // Its own style goes with the new one too, so it stays.
    let id = k.save(&c, "totality", Some("my-totality-1")).unwrap();
    assert_eq!(id, "my-totality-1", "old renders still know it");
    let p = k.get("mood", &id);
    assert_eq!(
        (p.label.as_str(), p.about.as_str()),
        ("totality", "Your own.")
    );
    assert_eq!((p.maker(), &p.rest["anything"]), (None, &json!({"x": 1})));
    assert_eq!(k.get("camera", "my-totality-1-camera").made_for, Some(id));
    let (file, _) = p.file.unwrap();
    assert_ne!(file, "my-totality-1.blend");
    assert_eq!(
        fs::read(k.dir().join("mood").join(file)).unwrap(),
        b"dark sky"
    );
    assert_eq!(k.trash(), ["Look: Totality"]);
    let t = &k.a.trash().unwrap()[0];
    assert!(!t.look, "it can't go back over the new one");
    for f in ["mood/my-totality-1.json", "mood/my-totality-1.blend"] {
        assert_eq!(fs::read(t.dir.join(FILES).join(f)).unwrap(), before[f]);
    }

    // Now with a look that has another style: the old one follows.
    k.save(&k.choice("mood", "game"), "Totality", Some("my-totality-1"))
        .unwrap();
    assert_eq!(k.files().len(), 1, "{:?}", k.files().keys());
    assert_eq!(k.trash().len(), 2);

    // Its style saved over is still its style.
    let k = Kit::new("over-style").with_totality();
    let c = k.choice("camera", "my-totality-1-camera");
    k.a.save_look(&k.i, &c, "camera", "Totality", Some("my-totality-1-camera"))
        .unwrap();
    let s = k.get("camera", "my-totality-1-camera");
    assert_eq!(s.made_for.as_deref(), Some("my-totality-1"));
}

#[test]
fn what_no_longer_fits_goes_when_it_is_saved_anew() {
    let k = Kit::new("misfits");
    k.put(
        "mood/my-old-1.json",
        &json!({"label": "Old", "settings": {
        "light": {"sun": 9.0, "fog": 0.5, "blur": 0.1}, "gone": {"x": 1}}}),
    );
    let c = k.choice("mood", "my-old-1");
    assert_eq!(k.get("mood", "my-old-1").misfits.len(), 3);
    k.save(&c, "Old", Some("my-old-1")).unwrap();
    let p = k.get("mood", "my-old-1");
    assert!(p.misfits.is_empty());
    assert_eq!(json!(p.settings), json!({"light": {"fog": 0.5}}));
    assert_eq!(k.trash(), ["Look: Old"]);
}

#[test]
fn a_new_name_is_for_all_that_belongs_to_it() {
    let k = Kit::new("rename").with_totality();
    let rename = |name: &str| k.a.rename_look(&k.i, "mood", "my-totality-1", name);
    let mut c = k.choice("mood", "my-totality-1");
    rename("Eclipse").unwrap();
    // What was picked goes by the new name, also once it is gone.
    k.looks().fit(&mut c);
    assert_eq!(c.look["mood"].label, "Eclipse");
    let names = || {
        let looks = k.looks();
        let of = |kind, id| looks.preset(kind, id).unwrap().label.clone();
        [
            of("mood", "my-totality-1"),
            of("camera", "my-totality-1-camera"),
        ]
    };
    assert_eq!(names(), ["Eclipse", "Eclipse"]);
    let p = k.get("mood", "my-totality-1");
    assert_eq!(
        (p.by.as_str(), &p.rest["anything"]),
        ("an assistant", &json!({"x": 1}))
    );
    // The add-on has a camera style of that name.
    rename("Film").unwrap();
    assert_eq!(names(), ["Film", "Film (look)"]);
    let long = "x".repeat(40);
    k.put(
        "camera/my-x-1.json",
        &json!({"label": long, "settings": {}}),
    );
    rename(&long).unwrap();
    assert_eq!(names()[1], "x".repeat(33) + " (look)");
    assert!(
        rename("Dawn")
            .unwrap_err()
            .to_string()
            .contains("already one called Dawn")
    );
    assert!(k.trash().is_empty());
}

#[test]
fn a_removed_look_can_be_put_back() {
    let k = Kit::new("remove").with_totality();
    let before = k.files();
    let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    assert!(k.files().is_empty());
    assert_eq!(
        (t.name.as_str(), t.look, t.changed.len()),
        ("Look: Totality", true, 0)
    );
    // Not after it changed since it was shown.
    let more = t.dir.join("files/more.txt");
    fs::write(&more, "x").unwrap();
    assert!(k.a.put_back(&t).is_err());
    assert_eq!(k.a.trash().unwrap()[0].changed, ["files/more.txt"]);
    fs::remove_file(more).unwrap();
    k.a.put_back(&t).unwrap();
    assert_eq!(k.files(), before);
    assert!(k.trash().is_empty() && !t.dir.exists());
    assert!(k.a.put_back(&t).is_err());

    // Meanwhile there is another one of that name.
    let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    let new = k.save(&k.choice("mood", "game"), "Totality", None).unwrap();
    k.a.put_back(&t).unwrap();
    assert_eq!(k.get("mood", &new).label, "Totality");
    assert_eq!(k.get("mood", "my-totality-1").label, "Totality (earlier)");
    assert_eq!(k.get("camera", "my-totality-1-camera").label, "Totality");

    // Empty names it and deletes it.
    let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    k.a.empty(std::slice::from_ref(&t)).unwrap();
    assert!(!t.dir.exists() && k.a.trash_size() == 0);
}

/// What the panel does with the choice after the player saved or removed one.
#[test]
fn the_choice_after_a_save_and_a_removal() {
    let k = Kit::new("choice").with_totality();
    let looks = k.looks();
    let mut c = Choice::default();
    looks.pick(&mut c, looks.of_kind("camera").find(|p| !p.own).unwrap());
    let own_camera = c.look["camera"].clone();
    looks.pick(&mut c, looks.preset("mood", "my-totality-1").unwrap());
    assert_eq!(c.look["camera"].id, "my-totality-1-camera");

    // Saved: only its own kind changes, and its changes are in it now.
    let sun = looks.settings.setting("light", "sun").unwrap();
    looks.set(&mut c, "light", sun, &json!(4.0));
    looks.pick(&mut c, looks.of_kind("camera").find(|p| !p.own).unwrap());
    let camera = c.look["camera"].clone();
    let id = k.save(&c, "Dusk", None).unwrap();
    let looks = k.looks();
    looks.saved(&mut c, looks.preset("mood", &id).unwrap());
    assert_eq!(c.look["mood"].label, "Dusk");
    assert_eq!((looks.changes(&c, "mood"), &c.look["camera"]), (0, &camera));

    // Removed: it is missed, and the camera it brought gives way again.
    let gone = looks.preset("mood", "my-totality-1").unwrap().clone();
    looks.pick(&mut c, &gone);
    // Dusk is a copy that brings the same camera, so it goes first.
    k.a.remove_look(&k.i, "mood", &id).unwrap();
    k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    let looks = k.looks();
    looks.removed(&mut c, &gone);
    assert_eq!(c.look["mood"].label, "Totality");
    assert_eq!(c.look["camera"], own_camera);
    assert!(matches!(looks.wait(&c), Some(look::Wait::NotHere { .. })));
}

/// A crash between the moves of a removal, and of putting back.
#[test]
fn half_a_removal_fits_together_again() {
    let k = Kit::new("half").with_totality();
    let before = k.files();
    let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    let inside = t.dir.join(FILES);
    // As if only the look itself had been moved.
    for f in [
        "mood/my-totality-1.blend",
        "camera/my-totality-1-camera.json",
        "camera/my-totality-1-camera.lens",
    ] {
        fs::rename(inside.join(f), k.dir().join(f)).unwrap();
    }
    let looks = k.looks();
    let left: Vec<_> = looks.presets.iter().filter(|p| p.own).collect();
    assert_eq!((left.len(), looks.unusable.len()), (1, 0));
    assert_eq!(left[0].made_for.as_deref(), Some("my-totality-1"));
    let t = k.a.trash().unwrap().remove(0);
    assert!(t.look && t.changed.is_empty());
    k.a.put_back(&t).unwrap();
    assert_eq!(k.files(), before);
}

#[test]
fn a_style_two_looks_use_stays_until_the_last_is_gone() {
    let k = Kit::new("shared").with_totality();
    let copy = k
        .save(&k.choice("mood", "my-totality-1"), "Copy", None)
        .unwrap();
    k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    k.get("camera", "my-totality-1-camera");
    assert!(k.looks().lacks(&k.get("mood", &copy)).is_empty());
    // It was made for the first, so it isn't the copy's to take along.
    k.a.remove_look(&k.i, "mood", &copy).unwrap();
    k.get("camera", "my-totality-1-camera");
}

#[cfg(windows)]
#[test]
fn a_file_in_use_changes_nothing() {
    let k = Kit::new("busy").with_totality();
    let before = k.files();
    let c = k.choice("mood", "my-totality-1");
    let over = || {
        k.a.save_look(&k.i, &c, "mood", "Totality", Some("my-totality-1"))
    };
    let remove = || k.a.remove_look(&k.i, "mood", "my-totality-1");
    for f in before.keys() {
        let held = hold(&k.dir().join(f));
        let e = format!("{:#}", remove().unwrap_err());
        assert!(
            e.contains("Something is using") && e.contains(name_of(Path::new(f)).as_str()),
            "{e}"
        );
        assert_eq!(k.files(), before, "{f}");
        assert!(k.trash().is_empty(), "{f}");
        drop(held);
    }
    let held = hold(&k.dir().join("mood/my-totality-1.json"));
    let e = format!("{:#}", over().unwrap_err());
    assert!(e.starts_with("It wasn't saved"), "{e}");
    assert_eq!(k.files(), before);
    assert!(k.trash().is_empty());
    drop(held);
    // The old sky alone doesn't stop it.
    let sky = k.dir().join("mood/my-totality-1.blend");
    let held = hold(&sky);
    let saved = over().unwrap();
    assert_eq!(saved.left, [sky]);
    assert_eq!(k.trash(), ["Look: Totality"]);
    drop(held);
    // Put back when one can't be moved: all of it stays in the trash.
    let t = remove().unwrap();
    let held = hold(&t.dir.join("files/mood/my-totality-1.json"));
    let removed = files_of(&t.dir).unwrap().len();
    assert!(k.a.put_back(&t).is_err());
    assert_eq!(files_of(&t.dir).unwrap().len(), removed);
    drop(held);
    k.a.put_back(&t).unwrap();

    // A new name is for all or for none.
    let before = k.files();
    let held = hold(&k.dir().join("camera/my-totality-1-camera.json"));
    let e = k.a.rename_look(&k.i, "mood", "my-totality-1", "Eclipse");
    assert!(e.is_err());
    drop(held);
    let label = |kind, id| k.get(kind, id).label;
    assert_eq!(label("mood", "my-totality-1"), "Totality");
    assert_eq!(label("camera", "my-totality-1-camera"), "Totality");
    assert_eq!(k.files().len(), before.len(), "nothing is left beside them");
}

/// An entry of the trash goes only when nothing but Sightline's own is left.
#[test]
fn an_emptied_entry_with_a_file_of_the_players_stays() {
    let k = Kit::new("stray").with_totality();
    let before = k.files();
    let key = &k.i.key;
    for stray in ["note.txt", "more/note.txt", "files/note.txt"] {
        let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
        // Everything of the look goes back, as `put_back` does it, and the
        // note was written in between.
        let back = k.a.away(key, &t.dir, &read_list(&t.dir).unwrap().files);
        let back: Vec<_> = back.unwrap().into_iter().map(|(a, b)| (b, a)).collect();
        k.a.move_all(&back).unwrap();
        let note = t.dir.join(stray);
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        fs::write(&note, "mine").unwrap();
        k.a.drop_empty_bin(key, &t.dir);
        assert_eq!(fs::read(&note).unwrap(), b"mine", "{stray}");
        assert_eq!(k.files(), before);
        fs::remove_file(note).unwrap();
        k.a.drop_empty_bin(key, &t.dir);
        assert!(!t.dir.exists(), "{stray}");
    }
}

#[test]
fn a_save_that_was_cut_short_is_finished_or_never_counted() {
    let k = Kit::new("crash");
    let v = |label: &str| json!({"label": label, "settings": {}});
    // After the old one was moved away.
    k.put("mood/my-a-1.json.new", &v("Finished"));
    // Before.
    k.put("mood/my-b-1.json", &v("Old"));
    k.put("mood/my-b-1.json.new", &v("Never counted"));
    // In the middle of a word, and without its file.
    k.put("camera/my-c-1.json.new", &v("Cut"));
    fs::write(k.dir().join("camera/my-c-1.json.new"), "{\"label\": \"Cu").unwrap();
    k.put(
        "mood/my-d-1.json.new",
        &json!({"label": "No sky", "file": "my-d-1.blend", "settings": {}}),
    );
    // Not Sightline's.
    k.put("mood/Notes.json.new", &v("Notes"));
    let looks = k.looks();
    let own: Vec<_> = looks
        .presets
        .iter()
        .filter(|p| p.own)
        .map(Preset::name)
        .collect();
    assert_eq!(own, ["Finished", "Old"]);
    let mut trash = k.trash();
    trash.sort();
    assert_eq!(
        trash,
        ["Look: Never counted", "Look: my-c-1", "Look: my-d-1"]
    );
    assert!(k.a.trash().unwrap().iter().all(|t| !t.look));
    let left: Vec<_> = k.files().into_keys().collect();
    assert_eq!(
        left,
        [
            "mood/Notes.json.new",
            "mood/my-a-1.json",
            "mood/my-b-1.json"
        ]
    );

    // Removing one never brings an older attempt back.
    k.put("mood/my-b-1.json.new", &v("Never counted"));
    k.a.remove_look(&k.i, "mood", "my-b-1").unwrap();
    assert!(k.looks().preset("mood", "my-b-1").is_none());
}

/// While one Sightline is in the middle, another waits.
#[test]
fn a_swap_under_way_is_left_alone() {
    let k = Kit::new("turns");
    k.put(
        "mood/my-a-1.json.new",
        &json!({"label": "A", "settings": {}}),
    );
    let held = k.a.brief(&k.i.key).unwrap();
    std::thread::scope(|s| {
        let other = s.spawn(|| k.looks().presets.len());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!other.is_finished());
        assert!(k.dir().join("mood/my-a-1.json.new").exists());
        drop(held);
        assert_eq!(other.join().unwrap(), 5);
    });
}

#[cfg(windows)]
#[test]
fn nothing_goes_through_a_link() {
    use crate::read::tests::junction;
    let k = Kit::new("links").with_totality();
    let far = k.d.join("far");
    fs::rename(k.dir().join("mood"), &far).unwrap();
    junction(&k.dir().join("mood"), &far);
    let before = files_of(&far).unwrap().len();
    let c = Choice::default();
    assert!(k.save(&c, "X", None).is_err());
    assert!(k.a.remove_look(&k.i, "mood", "my-totality-1").is_err());
    // Nor where the looks were read before the link was there.
    let files = vec!["mood/my-totality-1.json".to_owned()];
    let e = k.a.throw(&k.i.key, "X".into(), Why::Removed, files);
    let e = format!("{:#}", e.unwrap_err());
    assert!(e.contains("mood is a link"), "{e}");
    assert!(k.trash().is_empty());
    assert_eq!(files_of(&far).unwrap().len(), before);
}

#[test]
fn a_list_in_the_trash_names_only_the_players_files() {
    let k = Kit::new("list").with_totality();
    let t = k.a.remove_look(&k.i, "mood", "my-totality-1").unwrap();
    for bad in ["../../x.json", "x.json", "a/b/c.json", "C:/x"] {
        let mut list: Value = serde_json::from_slice(&fs::read(t.dir.join(LIST)).unwrap()).unwrap();
        list["files"] = json!([bad]);
        fs::write(t.dir.join(LIST), list.to_string()).unwrap();
        let now = k.a.trash().unwrap().remove(0);
        assert!(!now.look && now.changed.len() == 5, "{bad}: {now:?}");
        assert!(k.a.put_back(&now).is_err());
    }
}

/// What a program may leave in the folder it was given.
#[test]
fn a_look_a_program_made_is_right_or_not_used() {
    let k = Kit::new("made");
    let looks = k.looks();
    let try_with = |edit: &dyn Fn(&Path, &mut Value, &mut Value)| {
        let d = TestDir::new("own-made-result");
        let mut p = json!({"label": "x", "file": "my-x-1.blend",
            "with": {"camera": "my-x-1-camera"}, "settings": {"light": {"sun": 2}}});
        let mut s = json!({"label": "x", "made_for": "my-x-1", "settings": {}});
        for dir in ["mood", "camera"] {
            fs::create_dir_all(d.join(dir)).unwrap();
        }
        fs::write(d.join("mood/my-x-1.blend"), "sky").unwrap();
        edit(&d, &mut p, &mut s);
        for (f, v) in [("mood/my-x-1.json", p), ("camera/my-x-1-camera.json", s)] {
            if !v.is_null() {
                fs::write(d.join(f), v.to_string()).unwrap();
            }
        }
        made(&looks, &d, "mood", "my-x-1").map(|(_, s)| s.is_some())
    };
    assert!(try_with(&|_, _, _| {}).unwrap());
    let alone = try_with(&|_, p, s| {
        p["with"] = json!({"camera": "film"});
        *s = Value::Null;
    });
    assert!(!alone.unwrap());
    type Edit = fn(&Path, &mut Value, &mut Value);
    let bad: [(&str, Edit); 11] = [
        ("isn't there", |_, p, _| *p = Value::Null),
        ("doesn't fit", |_, p, _| {
            p["settings"]["light"]["sun"] = json!(6)
        }),
        ("no label", |_, p, _| p["label"] = json!(" ")),
        ("another name", |d, p, _| {
            fs::rename(d.join("mood/my-x-1.blend"), d.join("mood/sky.blend")).unwrap();
            p["file"] = json!("sky.blend");
        }),
        ("isn't a plain path", |_, p, _| {
            p["file"] = json!("../my-x-1.blend")
        }),
        ("wasn't made for it", |_, _, s| {
            s["made_for"] = json!("my-y-1")
        }),
        ("for camera", |_, _, s| *s = Value::Null),
        ("which isn't there", |_, p, s| {
            p["with"] = json!({"camera": "my-gone-1"});
            *s = Value::Null;
        }),
        ("other files", |_, p, _| {
            drop(p.as_object_mut().unwrap().remove("with"))
        }),
        ("other files", |d, _, _| {
            fs::write(d.join("x.exe"), "").unwrap()
        }),
        ("too many", |d, _, _| {
            for n in 0..5 {
                fs::write(d.join(n.to_string()), "").unwrap();
            }
        }),
    ];
    for (why, edit) in bad {
        let e = format!("{:#}", try_with(&edit).unwrap_err());
        assert!(e.contains(why), "{why}: {e}");
    }
}
