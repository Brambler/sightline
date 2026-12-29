use serde_json::{Value, json};

use super::*;
use crate::testing::TestDir;

const SHOT: Shot = Shot {
    frames: 4,
    fps: 30,
    size: [1920, 1080],
};
const SCENE: &str = "inputs/versions/001/scene.blend";
const WALL: &str = "inputs/base/wall.png";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";

fn sum(c: char) -> String {
    c.to_string().repeat(64)
}

fn job(files: &[(&str, &[u8])]) -> Value {
    let inputs: Vec<Value> = files
        .iter()
        .map(|(path, bytes)| json!({"path": path, "size": bytes.len(), "sha256": sha256(bytes)}))
        .collect();
    json!({"format": "sightline-render-job", "version": 2, "blender": "5.3.1", "engine": "cycles",
        "way": "cuda",
        "scene": SCENE, "frames_id": sum('c'), "frames": [2, 1, 3, 4], "fps": 30, "size": [4, 2],
        "inputs": inputs})
}

/// What `pack` leaves: `files` in the job, and the job as `change` makes it.
fn pack(d: &Path, files: &[(&str, &[u8])], change: impl FnOnce(&mut Value)) {
    let mut j = job(files);
    change(&mut j);
    for (path, bytes) in files {
        let to = d.join("job").join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, bytes).unwrap();
    }
    fs::write(d.join("job/job.json"), j.to_string()).unwrap();
    let packed = json!({"format": "sightline-share-packed", "version": 2, "drawing": sum('d'),
        "way": "cuda", "missing": [3, 4]});
    fs::write(d.join("packed.json"), packed.to_string()).unwrap();
}

const FILES: [(&str, &[u8]); 2] = [(SCENE, b"a scene"), (WALL, PNG)];

fn checked(d: &Path) -> Result<Held, String> {
    checked_for(d, "cuda")
}

fn checked_for(d: &Path, way: &str) -> Result<Held, String> {
    check(d, &SHOT, &sha256(b"a scene"), way).map_err(|e| format!("{e:#}"))
}

/// A good job, held.
pub fn packed(d: &Path) -> Held {
    pack(d, &FILES, |_| {});
    checked(d).unwrap()
}

#[test]
fn a_shot_is_read_from_its_folder() {
    let d = TestDir::new("share-shot");
    fs::create_dir(d.join("shot")).unwrap();
    assert!(Shot::of(&d).is_err());
    let doc = json!({"time": {"fps": 30, "frames": 4, "tick_rate": 64.0}, "size": [1920, 1080]});
    fs::write(d.join("shot/shot.json"), doc.to_string()).unwrap();
    assert_eq!(Shot::of(&d).unwrap(), SHOT);
}

#[test]
fn a_packed_job_is_read_and_held() {
    let d = TestDir::new("share-hold");
    pack(&d, &FILES, |_| {});
    let held = checked(&d).unwrap();
    assert_eq!(held.packed.missing, [3, 4]);
    assert_eq!(held.files.len(), 2);
    assert_eq!(held.files[0].path, WALL);
    assert_eq!(held.job_sha256, sha256(&held.raw));
    // The sharing add-on can read it, and nobody can change it.
    let scene = d.join("job").join(SCENE);
    assert_eq!(fs::read(&scene).unwrap(), b"a scene");
    #[cfg(windows)]
    {
        assert!(fs::write(&scene, "another").is_err());
        assert!(fs::remove_file(&scene).is_err());
        assert!(fs::rename(&scene, d.join("x")).is_err());
        assert!(fs::rename(d.join("job"), d.join("job2")).is_err());
    }
    drop(held);
    fs::write(&scene, "another").unwrap();
    assert!(checked(&d).unwrap_err().contains("lists other files"));
}

#[test]
fn a_job_is_for_one_way_to_draw() {
    let d = TestDir::new("share-way");
    pack(&d, &FILES, |_| {});
    let why = |way| checked_for(&d, way).unwrap_err();
    assert!(why("metal").contains("another way than those you picked"));
    drop(checked_for(&d, "cuda").unwrap());
    // The two files don't agree.
    let d = TestDir::new("share-ways");
    pack(&d, &FILES, |j| j["way"] = json!("metal"));
    let why = |way| checked_for(&d, way).unwrap_err();
    assert!(why("metal").contains("packed.json and the job are drawn in different ways"));
    assert!(why("cuda").contains("another way than those you picked"));
}

#[test]
fn nothing_but_the_noted_scene_and_pictures() {
    let refused = |name: &str, files: &[(&str, &[u8])], spoil: &dyn Fn(&Path)| {
        let d = TestDir::new(&format!("share-refuse-{name}"));
        pack(&d, files, |_| {});
        spoil(&d);
        checked(&d).unwrap_err()
    };
    let is = |e: String, words: &str| assert!(e.contains(words), "{words}: {e}");
    let same: &dyn Fn(&Path) = &|_| {};
    is(
        refused("other", &[(SCENE, b"somebody else's"), (WALL, PNG)], same),
        "isn't the one that was made here",
    );
    // A second scene, by its name or under a picture's.
    is(
        refused("second", &[FILES[0], ("inputs/b.blend", b"a scene")], same),
        "isn't a picture",
    );
    is(
        refused("hidden", &[FILES[0], (WALL, b"BLENDER")], same),
        "isn't a picture",
    );
    is(
        refused("more", &FILES, &|d| {
            fs::write(d.join("job/inputs/more.png"), PNG).unwrap();
        }),
        "lists other files",
    );
    is(
        refused("beside", &FILES, &|d| {
            fs::write(d.join("job/notes.txt"), "x").unwrap();
        }),
        "doesn't belong there",
    );
    is(
        refused("above", &FILES, &|d| {
            fs::write(d.join("notes.txt"), "x").unwrap();
        }),
        "doesn't belong there",
    );
    #[cfg(windows)]
    is(
        refused("link", &FILES, &|d| {
            let real = d.with_extension("real");
            fs::rename(d.join("job/inputs/base"), &real).unwrap();
            read::tests::junction(&d.join("job/inputs/base"), &real);
            // Behind the link nothing is deleted with the test's folder.
            fs::remove_dir_all(real).unwrap();
        }),
        "",
    );
}

#[test]
fn a_job_is_exactly_what_the_contract_says() {
    let good = job(&FILES);
    let parse = |j: &Value| Job::parse(j.to_string().as_bytes());
    let j = parse(&good).unwrap();
    j.check_shot(&SHOT).unwrap();
    for (field, value) in [
        ("more", json!(1)),
        ("format", json!("x")),
        ("version", json!(1)),
        ("way", json!("")),
        ("way", json!("Cuda")),
        ("way", json!(null)),
        ("blender", json!("5.3")),
        ("blender", json!("5.3.1 beta")),
        ("engine", json!("cs2")),
        ("scene", json!(WALL)),
        ("scene", json!("inputs/other.blend")),
        ("frames_id", json!(sum('C'))),
        ("frames", json!([])),
        ("frames", json!([1, 1, 2])),
        ("frames", json!([0, 1])),
        ("fps", json!(0)),
        ("fps", json!(30.5)),
        ("size", json!([0, 2])),
        ("size", json!([8192, 8192])),
        ("size", json!([4])),
        ("inputs", json!([])),
    ] {
        let mut j = good.clone();
        j[field] = value;
        assert!(parse(&j).is_err(), "{field}: {}", j[field]);
    }
    let twice = good
        .to_string()
        .replacen("\"fps\":30", "\"fps\":30,\"fps\":30", 1);
    assert!(Job::parse(twice.as_bytes()).is_err());
    assert!(Job::parse(b"[]").is_err());

    for shot in [
        Shot { frames: 5, ..SHOT },
        Shot { frames: 3, ..SHOT },
        Shot { fps: 60, ..SHOT },
        Shot {
            size: [4, 1],
            ..SHOT
        },
    ] {
        assert!(j.check_shot(&shot).is_err(), "{shot:?}");
    }
}

#[test]
fn a_jobs_paths_are_plain() {
    for good in ["inputs/a.png", "inputs/_a/b-c.2.png", SCENE] {
        assert!(good_path(good), "{good}");
    }
    for bad in [
        "a.png",
        "inputs",
        "inputs/",
        "inputs//a",
        "inputs/../a",
        "inputs/.a",
        "inputs/-a",
        "inputs/a.",
        "inputs/a b",
        "inputs/nul.png",
        "inputs/COM1",
        "inputs\\a",
        "/inputs/a",
        "inputs/a/b/c/d/e/f/g/h",
        "inputs/é",
    ] {
        assert!(!good_path(bad), "{bad}");
    }
    let of = |more: &[(&str, &[u8])]| {
        let mut files = vec![(SCENE, &b"a scene"[..])];
        files.extend(more);
        Job::parse(job(&files).to_string().as_bytes())
    };
    assert!(of(&[("inputs/a.png", PNG), ("inputs/A.png", PNG)]).is_err());
    assert!(of(&[("inputs/a", PNG), ("inputs/a/b.png", PNG)]).is_err());
    let mut j = job(&[FILES[0], FILES[1], ("inputs/c.png", PNG)]);
    j["inputs"][2]["size"] = json!(5);
    assert!(Job::parse(j.to_string().as_bytes()).is_err());
}

/// A frame of 4 x 2 as far as Sightline looks.
fn frame(n: u8) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x04\0\0\0\x02\x08\x02\0\0\0".to_vec();
    png.push(n);
    png
}

fn put(out: &Path, n: u32, png: &[u8], change: impl FnOnce(&mut Value)) {
    let mut r = json!({"frame": n, "sha256": sha256(png), "frames_id": sum('c'),
        "drawing": sum('d'), "way": "cuda", "drawn_with": sum('9'), "computer": "Studio"});
    change(&mut r);
    for dir in ["frames", "records"] {
        fs::create_dir_all(out.join(dir)).unwrap();
    }
    fs::write(out.join(picture_name(n)), png).unwrap();
    fs::write(out.join(record_name(n)), r.to_string()).unwrap();
}

#[test]
fn what_comes_back_is_checked_one_by_one() {
    let d = TestDir::new("share-back");
    let (out, from) = (d.join("out"), d.join("from"));
    fs::create_dir(&from).unwrap();
    let mut j = job(&FILES);
    j["frames"] = json!((1..=15).collect::<Vec<_>>());
    let j = Job::parse(j.to_string().as_bytes()).unwrap();

    put(&out, 1, &frame(1), |_| {});
    put(&out, 2, &frame(2), |r| r["frame"] = json!(1));
    put(&out, 3, &frame(3), |r| r["sha256"] = json!(sum('0')));
    put(&out, 4, &frame(4), |r| r["frames_id"] = json!(sum('0')));
    put(&out, 5, &frame(5), |r| r["drawing"] = json!(sum('0')));
    put(&out, 6, &frame(6), |r| r["drawn_with"] = json!("mine"));
    let mut wide = frame(7);
    wide[19] = 5;
    put(&out, 7, &wide, |_| {});
    let mut with_alpha = frame(8);
    with_alpha[25] = 6;
    put(&out, 8, &with_alpha, |_| {});
    put(&out, 11, &frame(11), |r| r["way"] = json!("metal"));
    put(&out, 12, &frame(12), |r| {
        r.as_object_mut().unwrap().remove("way");
    });
    // It waits for something, so it has no record.
    put(&out, 9, &frame(9), |_| {});
    fs::remove_file(out.join(record_name(9))).unwrap();
    // A record whose picture never came.
    put(&out, 10, &frame(10), |_| {});
    fs::remove_file(out.join(picture_name(10))).unwrap();
    // Not of the job, and the sharing add-on's own.
    put(&out, 16, &frame(16), |_| {});
    fs::write(out.join("books.json"), "{}").unwrap();

    let came = take_in(&out, &j, &sum('d'), &from).unwrap();
    assert_eq!(came.good, BTreeSet::from([1]));
    assert_eq!(came.bad, BTreeSet::from([2, 3, 4, 5, 6, 7, 8, 10, 11, 12]));
    assert_eq!(fs::read(from.join(picture_name(1))).unwrap(), frame(1));
    assert_eq!(fs::read_dir(from.join("frames")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(from.join("records")).unwrap().count(), 1);

    // It stays in `out` until the renderer has it.
    assert!(out.join(picture_name(1)).is_file());
    clear(&out, &came).unwrap();
    let left = |dir: &str| {
        let all = fs::read_dir(out.join(dir)).unwrap().flatten();
        let mut names: Vec<_> = all.map(|e| name_of(&e.path())).collect();
        names.sort();
        names
    };
    assert_eq!(left("frames"), ["000009.png", "000016.png"]);
    assert_eq!(left("records"), ["000016.json"]);
    assert!(out.join("books.json").is_file());
    clear(&out, &came).unwrap();
}

#[cfg(windows)]
#[test]
fn a_picture_that_is_held_just_now_is_not_a_bad_one() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = TestDir::new("share-busy");
    let (out, from) = (d.join("out"), d.join("from"));
    fs::create_dir(&from).unwrap();
    let j = Job::parse(job(&FILES).to_string().as_bytes()).unwrap();
    put(&out, 1, &frame(1), |_| {});
    let held = File::options()
        .read(true)
        .share_mode(0)
        .open(out.join(picture_name(1)))
        .unwrap();
    assert!(take_in(&out, &j, &sum('d'), &from).is_err());
    drop(held);
    assert!(out.join(record_name(1)).is_file());
}

/// The files in fixtures/addons/share.
pub fn samples(job: &[u8], packed: &[u8], record: &[u8]) {
    let j = Job::parse(job).unwrap();
    let p = Packed::parse(packed, &j).unwrap();
    let r: Record = serde_json::from_slice(record).unwrap();
    assert_eq!(p.missing, [2, 3, 4]);
    assert_eq!((r.way, r.frames_id), (j.way, j.frames_id));
    assert_eq!(r.drawing, p.drawing);
}
