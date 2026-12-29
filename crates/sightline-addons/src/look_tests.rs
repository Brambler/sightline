use std::fs;
use std::path::PathBuf;

use super::*;
use crate::store::{self, Stored};
use crate::testing::TestDir;

fn put(dir: &Path, name: &str, v: &Value) {
    let f = dir.join(name);
    fs::create_dir_all(f.parent().unwrap()).unwrap();
    fs::write(f, v.to_string()).unwrap();
}

fn example() -> Value {
    json!({
        "kinds": [{"id": "mood", "label": "Mood", "about": "Light."},
            {"id": "camera", "label": "Camera style"}, {"id": "material", "label": "Materials"}],
        "groups": [
            {"id": "light", "kind": "mood", "label": "Light", "settings": [
                {"id": "sun", "label": "Sun", "type": "choice", "default": "map",
                    "options": [["map", "The map's own"], ["Off", "Off"]]},
                {"id": "strength", "label": "Strength", "type": "number", "default": 1.0, "min": 0.0, "max": 5.0},
                {"id": "colour", "label": "Colour", "type": "colour", "default": [1, 0.5, 0.0]},
                {"id": "storm", "label": "Storm", "type": "bool", "default": false, "help": "Rain."},
                {"id": "blur", "kind": "camera", "label": "Blur", "type": "number", "default": 0.5,
                    "min": 0, "max": 1, "unit": " m"}]},
            {"id": "quality", "label": "Quality", "settings": [
                {"id": "samples", "label": "Samples", "type": "int", "default": 48, "min": 1, "max": 4096},
                {"id": "card", "label": "Use the graphics card", "type": "bool", "default": true}]}],
        "qualities": [
            {"id": "draft", "label": "Draft", "settings": {"quality": {"samples": 8}}},
            {"id": "good", "label": "Good", "default": true, "settings": {"quality": {"samples": 48}}}]
    })
}

/// An add-on's settings and presets, and a folder of the player's own.
struct Kit(TestDir);

impl Kit {
    fn new(name: &str) -> Kit {
        let k = Kit(TestDir::new(&format!("look-{name}")));
        k.settings(&example());
        for (file, v) in [
            (
                "mood/game",
                json!({"label": "Game", "order": 1, "settings": {}}),
            ),
            (
                "mood/night",
                json!({"label": "Night", "order": 2, "settings": {"light": {"strength": 2}}}),
            ),
            (
                "mood/storm",
                json!({"label": "Storm", "order": 3, "with": {"camera": "film"},
                    "settings": {"light": {"storm": true}}}),
            ),
            (
                "camera/clean",
                json!({"label": "Clean", "order": 1, "settings": {}}),
            ),
            (
                "camera/film",
                json!({"label": "Film", "order": 2, "settings": {"light": {"blur": 0.7}}}),
            ),
            (
                "material/game-own",
                json!({"label": "Game", "settings": {}}),
            ),
        ] {
            k.built_in(file, &v);
        }
        k
    }
    fn settings(&self, v: &Value) {
        put(&self.0, "settings.json", v);
    }
    fn built_in(&self, file: &str, v: &Value) {
        put(&self.0, &format!("presets/{file}.json"), v);
    }
    fn own(&self, file: &str, v: &Value) {
        put(&self.0, &format!("own/{file}.json"), v);
    }
    fn try_read(&self) -> Result<Looks> {
        let (built_in, own) = (self.0.join("presets"), self.0.join("own"));
        Looks::read(&self.0.join("settings.json"), Some(&built_in), Some(&own))
    }
    fn read(&self) -> Looks {
        self.try_read().unwrap()
    }
    fn error(&self) -> String {
        format!("{:#}", self.try_read().unwrap_err())
    }
}

impl Looks {
    fn get(&self, id: &str) -> &Preset {
        self.presets.iter().find(|p| p.id == id).unwrap()
    }
    fn pick_id(&self, c: &mut Choice, id: &str) {
        self.pick(c, self.get(id));
    }
    fn change(&self, c: &mut Choice, group: &str, id: &str, v: Value) {
        self.set(c, group, self.settings.setting(group, id).unwrap(), &v);
    }
    fn now(&self, c: &Choice, group: &str, id: &str) -> Value {
        let s = self.settings.setting(group, id).unwrap();
        self.value(c, group, s).clone()
    }
    fn worn(&self, c: &Choice, kind: &str) -> String {
        match self.look(c, kind) {
            Look::Here(p) => p.id.clone(),
            Look::Not(w) => w.words(),
        }
    }
}

fn setting(v: &Value) -> Result<Setting> {
    let doc = json!({"groups": [{"id": "g", "label": "G", "settings": [v]}],
        "qualities": [{"id": "q", "label": "Q", "settings": {}}]});
    let mut s = Settings::parse(doc.to_string().as_bytes())?;
    s.groups.remove(0).settings.pop().context("not shown")
}

#[test]
fn what_fits_is_the_same_on_both_sides() {
    let of = |more: Value| {
        let mut v = json!({"id": "s", "label": "S"});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        setting(&v).unwrap()
    };
    let number = of(json!({"type": "number", "default": 0, "min": -1.5, "max": 2}));
    let int = of(json!({"type": "int", "default": 48.0, "min": 1, "max": 100}));
    let bool = of(json!({"type": "bool", "default": false}));
    let choice = of(json!({"type": "choice", "default": "AgX", "options": [["AgX", "AgX"]]}));
    let colour = of(json!({"type": "colour", "default": [0, 0.5, 1.0]}));
    let yes = [
        (&number, json!(-1.5)),
        (&number, json!(2)),
        (&number, json!(0.035)),
        (&int, json!(1)),
        (&int, json!(100)),
        (&bool, json!(true)),
        (&choice, json!("AgX")),
        (&colour, json!([1, 0, 0.25])),
    ];
    for (s, v) in yes {
        assert_eq!(s.fit(&v), Some(v.clone()), "{v}");
    }
    // A whole number written with a point is one, and is sent without.
    assert_eq!(int.default.to_string(), "48");
    assert_eq!(int.fit(&json!(7.0)).unwrap().to_string(), "7");
    let no = [
        (&number, json!(-1.500_001)),
        (&number, json!(2.000_001)),
        (&number, json!("1")),
        (&number, json!(true)),
        (&number, Value::Null),
        (&int, json!(0)),
        (&int, json!(101)),
        (&int, json!(1.5)),
        (&bool, json!(1)),
        (&bool, json!("true")),
        (&choice, json!("agx")),
        (&choice, json!(["AgX"])),
        (&colour, json!([1, 0])),
        (&colour, json!([1, 0, 0, 0])),
        (&colour, json!([1, 0, 1.01])),
        (&colour, json!([1, 0, -0.01])),
        (&colour, json!([1, 0, "0"])),
        (&colour, json!(0.5)),
    ];
    for (s, v) in no {
        assert_eq!(s.fit(&v), None, "{v}");
    }
}

#[test]
fn the_add_ons_settings_are_right_or_refused() {
    type Edit = fn(&mut Value);
    let light = |v: &Value| v["groups"][0]["settings"][0].clone();
    assert_eq!(light(&example())["id"], "sun");
    let bad: [(&str, Edit); 33] = [
        ("no quality", |v| v["qualities"] = json!([])),
        ("two defaults", |v| {
            v["qualities"][0]["default"] = json!(true)
        }),
        ("a quality twice", |v| {
            v["qualities"][0]["id"] = "good".into()
        }),
        ("a quality's value", |v| {
            v["qualities"][0]["settings"]["quality"]["samples"] = 0.into();
        }),
        ("a quality's setting", |v| {
            v["qualities"][0]["settings"]["quality"]["x"] = 0.into();
        }),
        ("a kind twice", |v| v["kinds"][1]["id"] = "mood".into()),
        ("a kind's id", |v| v["kinds"][1]["id"] = "../x".into()),
        ("a device", |v| v["kinds"][1]["id"] = "con".into()),
        ("no label", |v| v["kinds"][1]["label"] = "".into()),
        ("a group twice", |v| v["groups"][1]["id"] = "light".into()),
        ("an unknown kind", |v| {
            v["groups"][1]["kind"] = "smell".into()
        }),
        ("a setting twice", |v| {
            v["groups"][0]["settings"][1]["id"] = "sun".into();
        }),
        ("a long label", |v| {
            v["groups"][0]["settings"][0]["label"] = "x".repeat(41).into();
        }),
        ("a label that turns round", |v| {
            v["groups"][0]["settings"][0]["label"] = "a\u{202e}b".into();
        }),
        ("long help", |v| {
            v["groups"][0]["settings"][0]["help"] = "x".repeat(401).into();
        }),
        ("a long unit", |v| {
            v["groups"][0]["settings"][4]["unit"] = " metres a day".into();
        }),
        ("no default", |v| {
            v["groups"][0]["settings"][1]["default"] = Value::Null;
        }),
        ("a default outside", |v| {
            v["groups"][0]["settings"][1]["default"] = 6.into();
        }),
        ("a default of another type", |v| {
            v["groups"][0]["settings"][3]["default"] = "no".into();
        }),
        ("no max", |v| {
            v["groups"][0]["settings"][1]["max"] = Value::Null;
        }),
        ("min over max", |v| {
            v["groups"][0]["settings"][1]["min"] = 5.into();
        }),
        ("a max past a million", |v| {
            v["groups"][0]["settings"][1]["max"] = 1_000_001.into();
        }),
        ("min isn't a number", |v| {
            v["groups"][0]["settings"][1]["min"] = "0".into();
        }),
        ("no options", |v| {
            v["groups"][0]["settings"][0]["options"] = json!([]);
        }),
        ("an option twice", |v| {
            v["groups"][0]["settings"][0]["options"] = json!([["map", "A"], ["map", "B"]]);
        }),
        ("61 options", |v| {
            let all: Vec<_> = (0..61).map(|n| json!([format!("o{n}"), "O"])).collect();
            v["groups"][0]["settings"][0]["default"] = "o0".into();
            v["groups"][0]["settings"][0]["options"] = all.into();
        }),
        ("a long option", |v| {
            v["groups"][0]["settings"][0]["options"][1][1] = "x".repeat(81).into();
        }),
        ("9 kinds", |v| {
            let all = (0..9).map(|n| json!({"id": format!("k{n}"), "label": "K"}));
            v["kinds"] = all.collect::<Vec<_>>().into();
        }),
        ("25 groups", |v| v["groups"] = groups(25, 0)),
        ("41 in a group", |v| v["groups"] = groups(1, 41)),
        ("301 settings", |v| {
            v["groups"] = groups(7, 40)
                .as_array()
                .unwrap()
                .iter()
                .cloned()
                .chain([group("last", 21)])
                .collect::<Vec<_>>()
                .into()
        }),
        ("9 qualities", |v| {
            let all = (0..9).map(|n| json!({"id": format!("q{n}"), "label": "Q", "settings": {}}));
            v["qualities"] = all.collect::<Vec<_>>().into();
        }),
        ("no settings in a group", |v| {
            v["groups"][0].as_object_mut().unwrap().remove("settings");
        }),
    ];
    for (what, edit) in bad {
        let mut v = example();
        edit(&mut v);
        assert!(Settings::parse(v.to_string().as_bytes()).is_err(), "{what}");
    }
    for b in ["", "[]", "{}", "{\"kinds\": 1}", "\u{0}"] {
        assert!(Settings::parse(b.as_bytes()).is_err(), "{b:?}");
    }
    let full = limit::SETTINGS_FILE as usize;
    let mut long = example().to_string().into_bytes();
    long.resize(full, b' ');
    assert!(Settings::parse(&long).is_ok());
    long.push(b' ');
    assert!(Settings::parse(&long).is_err());
}

fn group(id: &str, settings: usize) -> Value {
    let of = |n| json!({"id": format!("s{n}"), "label": "S", "type": "bool", "default": true});
    json!({"id": id, "label": "G", "settings": (0..settings).map(of).collect::<Vec<_>>()})
}

fn groups(n: usize, settings: usize) -> Value {
    (0..n)
        .map(|n| group(&format!("g{n}"), settings))
        .collect::<Vec<_>>()
        .into()
}

#[test]
fn as_much_as_the_limits_say() {
    let mut v = example();
    v["groups"] = groups(7, 40);
    v["groups"].as_array_mut().unwrap().push(group("last", 20));
    v["qualities"] = (0..8)
        .map(|n| json!({"id": format!("q{n}"), "label": "x".repeat(40), "settings": {}}))
        .collect::<Vec<_>>()
        .into();
    let s = Settings::parse(v.to_string().as_bytes()).unwrap();
    assert_eq!(s.groups.len(), 8);
    // Without a mark the first quality counts.
    assert_eq!(s.default_quality().id, "q0");
    // Letters are counted, not bytes; a mark in front of the file is fine.
    let mut v = example();
    v["kinds"][0]["label"] = "ü".repeat(40).into();
    let mut bytes = b"\xef\xbb\xbf".to_vec();
    bytes.extend(v.to_string().bytes());
    let s = Settings::parse(&bytes).unwrap();
    assert_eq!(s.default_quality().id, "good");
    assert_eq!(s.setting("light", "blur").unwrap().unit, " m");
}

#[test]
fn a_setting_of_a_new_type_is_left_out_and_said() {
    let k = Kit::new("newer");
    let mut v = example();
    let curve = json!({"id": "curve", "label": 7, "type": "curve", "options": {"a": 1}});
    v["groups"][0]["settings"]
        .as_array_mut()
        .unwrap()
        .push(curve);
    k.settings(&v);
    let with_it =
        json!({"label": "Bent", "settings": {"light": {"curve": [[0, 1]], "strength": 2}}});
    k.built_in("mood/bent", &with_it);
    k.own("mood/my-bent-1", &with_it);
    let l = k.read();
    assert_eq!((l.settings.newer(), l.unusable.len()), (1, 0));
    let own = l.get("my-bent-1");
    // It stays in the look, and is no reason to refuse it.
    assert_eq!(own.settings["light"]["curve"], json!([[0, 1]]));
    let mut c = Choice::default();
    l.pick(&mut c, own);
    assert!(l.ask(&c).is_ok());
    c.changed = Values::from([("light".into(), BTreeMap::from([("curve".into(), json!(1))]))]);
    assert!(l.ask(&c).is_err());
    assert_eq!(l.fit(&mut c), 1);
}

#[test]
fn the_add_ons_presets_are_right_or_refused() {
    let bad: [(&str, &str, Value); 13] = [
        ("no label", "mood/x", json!({"settings": {}})),
        (
            "an empty label",
            "mood/x",
            json!({"label": " ", "settings": {}}),
        ),
        ("no settings", "mood/x", json!({"label": "X"})),
        (
            "the player's letters",
            "mood/my-x",
            json!({"label": "X", "settings": {}}),
        ),
        ("capitals", "mood/Xx", json!({"label": "X", "settings": {}})),
        (
            "an id twice",
            "camera/night",
            json!({"label": "X", "settings": {}}),
        ),
        (
            "another kind's setting",
            "mood/x",
            json!({"label": "X", "settings": {"light": {"blur": 0.1}}}),
        ),
        (
            "a setting of no kind",
            "mood/x",
            json!({"label": "X", "settings": {"quality": {"samples": 9}}}),
        ),
        (
            "a value outside",
            "mood/x",
            json!({"label": "X", "settings": {"light": {"strength": 5.1}}}),
        ),
        (
            "one that isn't there",
            "mood/x",
            json!({"label": "X", "settings": {}, "with": {"camera": "gone"}}),
        ),
        (
            "its own kind",
            "mood/x",
            json!({"label": "X", "settings": {}, "with": {"mood": "game"}}),
        ),
        (
            "its order",
            "mood/x",
            json!({"label": "X", "settings": {}, "order": 1.5}),
        ),
        (
            "a file that isn't there",
            "mood/x",
            json!({"label": "X", "settings": {}, "file": "x.blend"}),
        ),
    ];
    for (n, (what, file, v)) in bad.into_iter().enumerate() {
        let k = Kit::new(&format!("built-in-{n}"));
        assert!(k.try_read().is_ok());
        k.built_in(file, &v);
        let e = k.error();
        assert!(
            e.contains(file.split('/').next_back().unwrap()),
            "{what}: {e}"
        );
    }
    let k = Kit::new("built-in-none");
    fs::remove_dir_all(k.0.join("presets/material")).unwrap();
    assert_eq!(k.error(), "there is no preset for material");
    fs::remove_file(k.0.join("settings.json")).unwrap();
    assert_eq!(k.error(), "settings.json: it isn't there");
    let k = Kit::new("built-in-many");
    for n in 0..97 {
        k.built_in(
            &format!("mood/n{n}"),
            &json!({"label": "N", "settings": {}}),
        );
    }
    assert!(k.try_read().is_ok());
    k.built_in("mood/last", &json!({"label": "N", "settings": {}}));
    assert!(k.error().contains("more than 100"));
}

#[test]
fn one_bad_look_of_the_player_concerns_that_one_only() {
    let k = Kit::new("own");
    let ok = |more: Value| {
        let mut v = json!({"label": "Mine", "settings": {"light": {"strength": 3}}});
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        v
    };
    let long = "y".repeat(300);
    k.own("mood/my-good-1", &ok(json!({"about": long, "by": "you"})));
    let bad = [
        ("my-a", ok(json!({"label": " \u{200b}"}))),
        ("my-b", ok(json!({"about": 5}))),
        ("my-c", ok(json!({"order": 0.5}))),
        ("my-d", ok(json!({"order": 1_000_001}))),
        ("my-e", ok(json!({"with": {"camera": 1}}))),
        ("my-f", ok(json!({"with": {"mood": "game"}}))),
        ("my-g", ok(json!({"file": "not-there.blend"}))),
        ("my-h", ok(json!({"file": "../../settings.json"}))),
        ("my-i", ok(json!({"file": "my-good-1.json"}))),
        ("my-j", ok(json!({"file": "x.JSON.NEW"}))),
        ("my-k", ok(json!({"settings": {"light": 1}}))),
        ("night", ok(json!({}))),
        ("My-L", ok(json!({}))),
    ];
    for (id, v) in &bad {
        k.own(&format!("mood/{id}"), v);
    }
    let own = k.0.join("own/mood");
    fs::write(own.join("my-m.json"), "{\"label\": \"cut off").unwrap();
    fs::write(
        own.join("my-n.json"),
        vec![b' '; limit::PRESET_FILE as usize + 1],
    )
    .unwrap();
    // Neither is a preset.
    fs::write(own.join("my-good-1.json.new"), "{}").unwrap();
    fs::write(own.join("notes.txt"), "x").unwrap();
    let l = k.read();
    let mut ids: Vec<_> = l.unusable.iter().map(|u| u.id.as_str()).collect();
    ids.sort_unstable();
    let mut want: Vec<_> = bad.iter().map(|b| b.0).chain(["my-m", "my-n"]).collect();
    want.sort_unstable();
    assert_eq!(ids, want);
    assert!(
        l.unusable
            .iter()
            .all(|u| u.kind == "mood" && !u.why.is_empty())
    );
    let mine: Vec<_> = l.presets.iter().filter(|p| p.own).collect();
    assert_eq!((mine.len(), mine[0].maker()), (1, None));
    // The add-on's own isn't touched by one that took its id.
    assert!(!l.get("night").own);

    // One that is picked and can't be used is neither gone nor replaced.
    let mut c = Choice::default();
    let picked = |id: &str| Picked {
        id: id.into(),
        label: "Blue".into(),
    };
    c.look.insert("mood".into(), picked("my-m"));
    assert_eq!(l.fit(&mut c), 0);
    assert!(l.worn(&c, "mood").starts_with("Blue can't be used: "));
    assert!(matches!(l.wait(&c), Some(Wait::Unusable { .. })));
    c.look.insert("mood".into(), picked("my-removed-123abc"));
    assert_eq!(l.fit(&mut c), 0);
    assert_eq!(l.worn(&c, "mood"), "Blue isn't here. Pick another one.");
    assert!(l.ask(&c).is_err());
}

#[test]
fn a_file_belongs_to_one_look() {
    let k = Kit::new("beside");
    let v = json!({"label": "A", "settings": {}, "file": "my-a.blend"});
    k.own("mood/my-a", &v);
    fs::write(k.0.join("own/mood/my-a.blend"), "sky").unwrap();
    let l = k.read();
    assert_eq!(l.get("my-a").file.as_ref().unwrap().1.len, 3);
    let mut b = v.clone();
    b["file"] = "MY-A.blend".into();
    k.own("mood/my-b", &b);
    let l = k.read();
    assert_eq!(l.unusable.len(), 1);
    assert_eq!(l.unusable[0].id, "my-b");
    // A folder isn't a file, however it is called.
    fs::remove_file(k.0.join("own/mood/my-a.blend")).unwrap();
    fs::create_dir(k.0.join("own/mood/my-a.blend")).unwrap();
    assert_eq!(k.read().unusable.len(), 2);
}

#[cfg(windows)]
#[test]
fn a_linked_folder_of_looks_isnt_read() {
    let k = Kit::new("own-link");
    let away = k.0.join("away");
    put(&away, "my-x.json", &json!({"label": "X", "settings": {}}));
    fs::create_dir_all(k.0.join("own")).unwrap();
    crate::read::tests::junction(&k.0.join("own/mood"), &away);
    let l = k.read();
    assert!(!l.presets.iter().any(|p| p.own));
    assert_eq!(l.unusable.len(), 1);
}

#[test]
fn too_many_looks_are_left_out_not_gone() {
    let k = Kit::new("many");
    for n in 0..=limit::OWN_PRESETS {
        k.own(
            &format!("mood/my-{n:03}"),
            &json!({"label": "N", "settings": {}}),
        );
    }
    let l = k.read();
    assert_eq!(l.presets.iter().filter(|p| p.own).count(), 200);
    assert_eq!(l.unusable.len(), 1);
    assert!(l.is_here("mood", "my-200"));
    let mut c = Choice::default();
    let label = "Last".to_owned();
    c.look.insert(
        "mood".into(),
        Picked {
            id: "my-200".into(),
            label,
        },
    );
    assert_eq!(
        l.worn(&c, "mood"),
        format!("Last can't be used: {TOO_MANY}.")
    );
}

#[test]
fn a_look_brings_others_and_takes_them_back() {
    let l = Kit::new("with").read();
    let mut c = Choice::default();
    assert_eq!(l.worn(&c, "camera"), "clean");
    l.pick_id(&mut c, "storm");
    assert_eq!(l.worn(&c, "camera"), "film");
    // Picked twice is as once.
    l.pick_id(&mut c, "storm");
    l.pick_id(&mut c, "night");
    assert_eq!(l.worn(&c, "camera"), "clean");
    assert!(c.before.is_empty());

    // Changed since: it stays.
    l.pick_id(&mut c, "storm");
    l.change(&mut c, "light", "blur", json!(0.1));
    l.pick_id(&mut c, "game");
    assert_eq!(l.worn(&c, "camera"), "film");
    assert_eq!(l.now(&c, "light", "blur"), json!(0.1));
    // Replaced since: that stays.
    l.pick_id(&mut c, "clean");
    l.pick_id(&mut c, "storm");
    l.pick_id(&mut c, "clean");
    l.pick_id(&mut c, "night");
    assert_eq!(l.worn(&c, "camera"), "clean");
}

#[test]
fn two_looks_that_bring_the_same_kind_unwind_in_order() {
    let k = Kit::new("with-two");
    for id in ["one", "two"] {
        k.built_in(
            &format!("camera/{id}"),
            &json!({"label": id, "settings": {}}),
        );
    }
    k.built_in(
        "material/m",
        &json!({"label": "M", "settings": {}, "with": {"camera": "two"}}),
    );
    k.built_in(
        "mood/n",
        &json!({"label": "N", "settings": {}, "with": {"camera": "one"}}),
    );
    let l = k.read();
    let mut c = Choice::default();
    l.pick_id(&mut c, "n");
    l.pick_id(&mut c, "m");
    // The mood goes, but the camera style in place is the material's.
    l.pick_id(&mut c, "game");
    assert_eq!(l.worn(&c, "camera"), "two");
    l.pick_id(&mut c, "game-own");
    assert_eq!(l.worn(&c, "camera"), "one");
}

#[test]
fn a_change_wins_over_quality_preset_and_default() {
    let l = Kit::new("values").read();
    let mut c = Choice::default();
    assert_eq!(l.now(&c, "light", "strength"), json!(1.0));
    l.pick_id(&mut c, "night");
    assert_eq!(l.now(&c, "light", "strength"), json!(2));
    l.change(&mut c, "light", "strength", json!(3.5));
    l.change(&mut c, "light", "blur", json!(0.2));
    assert_eq!((l.changes(&c, "mood"), l.changes(&c, "camera")), (1, 1));
    // One that doesn't fit changes nothing; the preset's own undoes it.
    l.change(&mut c, "light", "strength", json!(99));
    assert_eq!(l.now(&c, "light", "strength"), json!(3.5));
    l.change(&mut c, "light", "strength", json!(2.0));
    assert_eq!(l.changes(&c, "mood"), 0);
    l.change(&mut c, "light", "strength", json!(4));
    // Only the picked kind's changes go.
    l.pick_id(&mut c, "game");
    assert_eq!((l.changes(&c, "mood"), l.changes(&c, "camera")), (0, 1));

    assert_eq!(l.now(&c, "quality", "samples"), json!(48));
    l.change(&mut c, "quality", "samples", json!(100));
    l.change(&mut c, "quality", "card", json!(false));
    l.pick_quality(&mut c, l.settings.quality("draft").unwrap());
    // What no quality sets stays as the player left it.
    assert_eq!(l.now(&c, "quality", "samples"), json!(8));
    assert_eq!(l.now(&c, "quality", "card"), json!(false));

    let asked = l.ask(&c).unwrap();
    assert_eq!(asked.quality, "draft");
    let look: Vec<_> = asked
        .look
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        look,
        [
            ("camera", "clean"),
            ("material", "game-own"),
            ("mood", "game")
        ]
    );
    assert_eq!(
        json!(asked.settings),
        json!({"light": {"blur": 0.2}, "quality": {"card": false}})
    );
}

#[test]
fn a_look_whose_values_no_longer_fit_waits() {
    let k = Kit::new("misfits");
    k.own(
        "mood/my-old-1",
        &json!({"label": "Old", "settings": {"light": {"strength": 9, "gone": 1, "blur": 0.1, "storm": true}}}),
    );
    let l = k.read();
    let mut c = Choice::default();
    l.pick_id(&mut c, "my-old-1");
    let wait = l.wait(&c).unwrap();
    assert_eq!(wait.words(), "3 settings in Old no longer fit.");
    assert!(l.ask(&c).is_err());
    let why: Vec<_> = l.get("my-old-1").misfits.iter().map(|m| m.1).collect();
    assert_eq!(why, [Misfit::OtherKind, Misfit::Gone, Misfit::Value]);
    // The screen shows the value that would count, not the one that can't.
    assert_eq!(l.now(&c, "light", "strength"), json!(1.0));
    assert_eq!(l.now(&c, "light", "storm"), json!(true));
}

#[test]
fn a_choice_is_fitted_to_another_version() {
    let k = Kit::new("versions");
    let old = k.read();
    let mut c = Choice::default();
    old.pick_id(&mut c, "night");
    old.pick_id(&mut c, "film");
    old.change(&mut c, "light", "strength", json!(4));
    old.change(&mut c, "light", "storm", json!(true));
    old.pick_quality(&mut c, old.settings.quality("draft").unwrap());
    c.fps = Some(31);

    // One kind more, a narrower limit, one quality less.
    let mut v = example();
    v["kinds"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "sound", "label": "Sound"}));
    v["groups"][0]["settings"][1]["max"] = 3.into();
    v["qualities"].as_array_mut().unwrap().remove(0);
    k.settings(&v);
    k.built_in("sound/none", &json!({"label": "None", "settings": {}}));
    let new = k.read();
    let mut d = c.clone();
    assert_eq!(new.fit(&mut d), 1);
    assert_eq!(d.fps, None);
    assert_eq!(
        (new.worn(&d, "mood"), new.worn(&d, "sound")),
        ("night".into(), "none".into())
    );
    // The quality is said, not swapped.
    assert_eq!(
        new.wait(&d).unwrap().words(),
        "Draft isn't here. Pick another one."
    );
    new.pick_quality(&mut d, new.settings.default_quality());
    assert!(new.ask(&d).is_ok());

    // And back, with a kind the older one doesn't have.
    new.pick_id(&mut d, "none");
    assert_eq!(old.fit(&mut d), 1);
    assert!(old.ask(&d).is_ok());
    // A built-in look that an update took away.
    fs::remove_file(k.0.join("presets/mood/night.json")).unwrap();
    assert_eq!(
        k.read().worn(&d, "mood"),
        "Night isn't here. Pick another one."
    );
}

#[test]
fn a_style_saved_over_follows_its_look() {
    let k = Kit::new("follow");
    let look = |style: &str| json!({"label": "Red", "settings": {}, "with": {"camera": style}});
    let style = json!({"label": "Red", "settings": {}, "made_for": "my-red-1"});
    k.own("mood/my-red-1", &look("my-red-1-camera"));
    k.own("camera/my-red-1-camera", &style);
    let l = k.read();
    let mut c = Choice::default();
    l.pick_id(&mut c, "my-red-1");
    let mut own_pick = c.clone();
    own_pick.before.clear();
    k.own("mood/my-red-1", &look("my-red-2-camera"));
    k.own("camera/my-red-2-camera", &style);
    fs::remove_file(k.0.join("own/camera/my-red-1-camera.json")).unwrap();
    let l = k.read();
    l.fit(&mut c);
    assert_eq!(l.worn(&c, "camera"), "my-red-2-camera");
    // One the player picked by itself is only said to be gone.
    l.fit(&mut own_pick);
    assert_eq!(
        l.worn(&own_pick, "camera"),
        "Red isn't here. Pick another one."
    );
}

#[test]
fn the_players_own_stands_in_for_one_of_the_same_name() {
    let k = Kit::new("row");
    k.own(
        "mood/my-night-1",
        &json!({"label": " NIGHT", "settings": {}, "with": {"camera": "x"}}),
    );
    let l = k.read();
    let row =
        |c: &Choice| -> Vec<String> { l.row(c, "mood").iter().map(|p| p.id.clone()).collect() };
    let mut c = Choice::default();
    assert_eq!(row(&c), ["game", "storm", "my-night-1"]);
    l.pick_id(&mut c, "night");
    assert_eq!(row(&c), ["game", "night", "storm", "my-night-1"]);
    let lacks: Vec<_> = l
        .lacks(l.get("my-night-1"))
        .iter()
        .map(|k| k.label.as_str())
        .collect();
    assert_eq!(lacks, ["Camera style"]);
}

#[test]
fn choices_are_kept_for_every_renderer() {
    let d = TestDir::new("look-choices-file");
    let f = d.join("renderers.json");
    let l = Kit::new("choices").read();
    let c = store::change(&f, |c: &mut Choices| {
        c.picked = Some("example".into());
        l.pick_id(c.of.entry("example".into()).or_default(), "storm");
        let other = c.of.entry("gh-a.b".into()).or_default();
        (other.fps, other.folder) = (Some(24), Some("../..".into()));
    });
    let c = c.unwrap().0;
    let Stored::Here(back) = store::read::<Choices>(&f) else {
        panic!("not read")
    };
    assert_eq!(
        (&back.picked, &back.of["example"]),
        (&c.picked, &c.of["example"])
    );
    // A name that would lead elsewhere isn't kept.
    let other = &back.of["gh-a.b"];
    assert_eq!((other.fps, &other.folder), (Some(24), &None));
    for bad in ["{", "[]", "{\"version\": 2}", "{\"version\": 1, \"of\": 3}"] {
        fs::write(&f, bad).unwrap();
        assert!(
            matches!(store::read::<Choices>(&f), Stored::Damaged(_)),
            "{bad}"
        );
    }
}

#[test]
fn the_frame_rate_follows_the_project_up_to_60() {
    let of = |fps, project| {
        Choice {
            fps,
            ..Choice::default()
        }
        .fps(project)
    };
    assert_eq!(of(None, 59.94), 60);
    assert_eq!(of(None, 300.0), 60);
    assert_eq!(of(None, 24.0), 24);
    assert_eq!(of(None, f64::NAN), 1);
    assert_eq!(of(None, -5.0), 1);
    assert_eq!(of(Some(120), 24.0), 120);
}

/// A real renderer add-on's files, read where they are:
/// `SIGHTLINE_TEST_RENDERER` names the folder with `settings.json` and
/// `presets`.
#[test]
#[ignore = "needs SIGHTLINE_TEST_RENDERER"]
fn a_real_add_on_fits_the_limits() {
    let dir = PathBuf::from(std::env::var_os("SIGHTLINE_TEST_RENDERER").unwrap());
    let l = Looks::read(&dir.join("settings.json"), Some(&dir.join("presets")), None).unwrap();
    let settings: usize = l.settings.groups.iter().map(|g| g.settings.len()).sum();
    println!(
        "{} kinds, {} groups, {settings} settings, {} presets",
        l.settings.kinds.len(),
        l.settings.groups.len(),
        l.presets.len()
    );
    assert_eq!(l.settings.newer(), 0);
    for p in &l.presets {
        let mut c = Choice::default();
        l.pick(&mut c, p);
        assert_eq!(l.ask(&c).unwrap().look[&p.kind], p.id);
    }
}
