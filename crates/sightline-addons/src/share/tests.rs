use std::path::Path;

use serde_json::{Value, json};

use super::*;

fn computers(edit: impl FnOnce(&mut Value)) -> Result<Connected> {
    let mut v = json!({"format": COMPUTERS_FORMAT, "version": 2, "more": 1, "here": "cuda", "computers": [
        {"id": "1f0c", "name": "Studio", "state": "ready", "text": "", "way": "cuda"},
        {"id": "77aa-b", "name": "Lap\ntop", "state": "asleep", "text": "Is it\u{202e} awake?", "way": "cuda", "new": 2}]});
    edit(&mut v);
    parse_computers(v.to_string().as_bytes())
}

#[test]
fn computers_are_named_once_and_in_plain_text() {
    let all = computers(|_| ()).unwrap().computers;
    assert_eq!(all[1].name, "Lap top");
    assert_eq!(all[1].text, "Is it awake?");
    assert_eq!(all[1].state, ComputerState::Asleep);
    type Edit = fn(&mut Value);
    let bad: [(&str, Edit); 11] = [
        ("another format", |v| v["format"] = "x".into()),
        ("the version before", |v| v["version"] = 1.into()),
        ("a way", |v| v["computers"][0]["way"] = "Cuda!".into()),
        ("an empty way", |v| v["here"] = "".into()),
        ("a long way", |v| v["here"] = "a".repeat(21).into()),
        ("twice", |v| v["computers"][1]["id"] = "1f0c".into()),
        ("this PC", |v| v["computers"][0]["id"] = THIS_PC.into()),
        ("an id", |v| v["computers"][0]["id"] = "A b".into()),
        ("no name", |v| v["computers"][0]["name"] = " ".into()),
        ("a state", |v| v["computers"][0]["state"] = "tired".into()),
        ("too many", |v| {
            let one = |n: i32| json!({"id": n.to_string(), "name": "X", "state": "ready"});
            v["computers"] = (0..9).map(one).collect();
        }),
    ];
    for (what, edit) in bad {
        assert!(computers(edit).is_err(), "{what}");
    }
}

#[test]
fn somebody_else_has_to_be_picked() {
    let on = |ids: &[&str]| On {
        this_pc: true,
        computers: ids.iter().map(|s| (*s).to_owned()).collect(),
        way: "cuda".into(),
    };
    assert!(on(&["a", "b"]).check().is_ok());
    for bad in [&[][..], &["a", "a"], &[THIS_PC], &["../a"]] {
        assert!(on(bad).check().is_err(), "{bad:?}");
    }
    let way = String::new();
    assert!(On { way, ..on(&["a"]) }.check().is_err());
}

#[test]
fn a_status_is_read_carefully() {
    let of = |edit: fn(&mut Value)| {
        let mut v = json!({"format": "sightline-share-status", "version": 1, "run": "run-1", "at": 5.5,
            "state": "drawing", "text": "a\u{7}b", "done": 9, "of": 3, "left": -1.0, "finish_here": true,
            "computers": [{"id": THIS_PC, "name": "This PC", "state": "not answering", "done": 1, "seconds": 2.5},
                {"id": "a", "name": "Studio", "state": "left out", "text": ""}]});
        edit(&mut v);
        Status::parse(v.to_string().as_bytes())
    };
    let s = of(|_| ()).unwrap();
    assert_eq!((s.done, s.of, s.left), (3, 3, None));
    assert_eq!(s.text, "ab");
    assert_eq!(s.computers[0].state, HelperState::NotAnswering);
    assert_eq!(s.computers[1].state, HelperState::LeftOut);
    assert!(of(|v| v["state"] = "resting".into()).is_none());
    assert!(of(|v| v["version"] = 2.into()).is_none());
    assert!(of(|v| v["computers"][1]["id"] = "A/b".into()).is_none());
}

#[test]
fn a_computer_that_isnt_connected_any_more_is_this_pc() {
    let all = computers(|_| ()).unwrap();
    let on = |w: &Where| {
        let on = w.on(&all).unwrap();
        on.map(|on| (on.this_pc, on.computers))
    };
    assert_eq!(on(&Where::ThisPc), None);
    let one = Where::One("1f0c".into());
    assert_eq!(on(&one), Some((false, vec!["1f0c".into()])));
    assert_eq!(on(&Where::One("gone".into())), None);
    // Those that sleep too: they join once they are awake.
    let both = vec!["1f0c".into(), "77aa-b".into()];
    assert_eq!(on(&Where::All), Some((true, both)));
    assert_eq!(Where::All.on(&Connected::default()), Ok(None));
    // How it is kept in `renderers.json`.
    assert_eq!(json!(one), json!({"one": "1f0c"}));
    assert_eq!(
        json!([Where::ThisPc, Where::All]),
        json!(["this_pc", "all"])
    );
}

/// One clip is never drawn in two ways.
#[test]
fn only_computers_that_draw_the_same_way_go_together() {
    let of = |here: Value, ways: [Value; 2]| {
        computers(|v| {
            v["here"] = here;
            for (c, way) in v["computers"].as_array_mut().unwrap().iter_mut().zip(ways) {
                c["way"] = way;
            }
        })
        .unwrap()
    };
    let (one, two) = (Where::One("1f0c".into()), Where::One("77aa-b".into()));
    let names = |c: &Connected| -> Vec<String> { c.left_out().map(|c| c.id.clone()).collect() };

    let c = of("cuda".into(), ["cuda".into(), "metal".into()]);
    let on = Where::All.on(&c).unwrap().unwrap();
    assert!(on.this_pc && on.computers == ["1f0c"] && on.way == "cuda");
    assert_eq!(names(&c), ["77aa-b"]);
    // The one that was picked says how; this PC takes no part.
    let on = two.on(&c).unwrap().unwrap();
    assert!(!on.this_pc && on.computers == ["77aa-b"] && on.way == "metal");
    assert_eq!(serde_json::to_value(&on).unwrap().get("way"), None);

    // Nobody like this PC, so it draws alone.
    let c = of("cuda".into(), ["metal".into(), Value::Null]);
    assert_eq!(Where::All.on(&c), Ok(None));
    assert_eq!(names(&c).len(), 2);
    // One that isn't known can't be picked, and no other takes its place.
    assert_eq!(two.on(&c), Err(Unready::Other(&c.computers[1])));
    assert!(one.on(&c).unwrap().is_some());

    let c = of(Value::Null, ["cuda".into(), Value::Null]);
    assert_eq!(Where::All.on(&c), Err(Unready::ThisPc));
    assert_eq!(names(&c).len(), 2);
    assert!(one.on(&c).unwrap().is_some());
}

/// What the documentation shows is what is read.
#[test]
fn the_samples_can_be_read() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/addons/share");
    let read = |n: &str| std::fs::read(dir.join(n)).unwrap();
    let all = parse_computers(&read("computers.json")).unwrap();
    assert_eq!((all.computers.len(), all.left_out().count()), (2, 1));
    assert_eq!(all.here.as_deref(), Some("cuda"));
    let s = Status::parse(&read("status.json")).unwrap();
    assert!(s.state == DrawState::Drawing && s.done == 1);
    job::tests::samples(
        &read("job.json"),
        &read("packed.json"),
        &read("record.json"),
    );
    // A request is only written here.
    let r: Value = serde_json::from_slice(&read("request.json")).unwrap();
    assert!(r["request"] == 2 && is_way(r["way"].as_str().unwrap()));
}
