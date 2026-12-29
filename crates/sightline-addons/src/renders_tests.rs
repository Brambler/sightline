use std::time::Duration;

use super::*;
use crate::render::Outcome;
use crate::store::{self, Stored};
use crate::testing::{TestDir, manifest};

fn put(file: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn a_shot(folder: &Path, name: &str) {
    let doc = format!(
        r#"{{"format":"sightline-shot","version":1,"name":"{name}","map":"de_example",
        "time":{{"fps":30,"frames":60}},"players":[]}}"#
    );
    put(&folder.join("shot/shot.json"), doc);
    put(&folder.join("shot/camera.csv"), "frame\n");
    put(&folder.join("shot/players.json"), "{}");
}

fn receipt(done: u64, more: &str) -> String {
    let status = if done == 4 { "done" } else { "partial" };
    format!(
        r#"{{"format":"sightline-render-receipt","version":2,"status":"{status}",
        "producer":{{"id":"a-tool","version":"1.0"}},"frames":{{"done":{done},"of":4}}{more}}}"#
    )
}

fn version(folder: &Path, id: &str, receipt: &str) {
    put(&folder.join("versions").join(id).join(RECEIPT), receipt);
}

#[test]
fn renders_and_versions_are_listed_newest_first() {
    let d = TestDir::new("renders");
    let mut shelf = Shelf::default();
    assert_eq!(shelf.look(&d.join("none")), Ok(Listing::default()));
    let (a, b) = (d.join("a"), d.join("b"));
    a_shot(&a, "First");
    fs::create_dir(d.join("not-a-render")).unwrap();
    put(&d.join("broken/shot/shot.json"), "{");
    for (id, r) in [
        ("001-x", receipt(4, r#","name":"Game""#)),
        ("010-x", receipt(0, "")),
        ("002-x", "{\"cut".to_owned()),
        ("notes", receipt(4, "")),
    ] {
        version(&a, id, &r);
    }
    fs::create_dir(a.join("versions/011-new")).unwrap();
    // Last: a new version changes its render's folder too.
    std::thread::sleep(Duration::from_millis(20));
    a_shot(&b, "Second");
    let l = shelf.look(&d).unwrap();
    let names: Vec<_> = l.renders.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Second", "First"]);
    assert_eq!((l.unreadable, l.more), (1, 0));
    let first = &l.renders[1];
    assert!((first.seconds - 2.0).abs() < 1e-9);
    let ids: Vec<_> = first.versions.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["011-new", "010-x", "002-x", "001-x", "notes"]);
    let ok: Vec<_> = first.versions.iter().map(|v| v.receipt.is_ok()).collect();
    // One bad version doesn't hide the others.
    assert_eq!(ok, [false, true, false, true, true]);
    assert_eq!(
        first.versions[1].receipt.as_ref().unwrap().status,
        Outcome::Partial
    );

    // The one worked on last is first; a changed receipt is read again.
    std::thread::sleep(Duration::from_millis(20));
    put(&a.join(PROGRESS), "{}");
    version(&a, "002-x", &receipt(4, ""));
    let l = shelf.look(&d).unwrap();
    assert_eq!(l.renders[0].name, "First");
    assert!(l.renders[0].versions[2].receipt.is_ok());
    let m = Manifest::parse(manifest("a-tool", "1.0.0").to_string().as_bytes()).unwrap();
    let r = l.renders[0].versions[2].receipt.as_ref().unwrap();
    assert!(made_by(r, &m));
    let other = Manifest::parse(manifest("b-tool", "1.0.0").to_string().as_bytes()).unwrap();
    assert!(!made_by(r, &other));
}

#[cfg(windows)]
#[test]
fn what_is_busy_stays_as_it_was_read() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = TestDir::new("renders-busy");
    a_shot(&d.join("a"), "First");
    version(&d.join("a"), "001-x", &receipt(2, ""));
    let mut shelf = Shelf::default();
    let before = shelf.look(&d).unwrap();
    let file = d.join("a/versions/001-x/receipt.json");
    fs::write(&file, receipt(4, "")).unwrap();
    let held = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();
    assert_eq!(
        shelf.look(&d).unwrap().renders[0].versions,
        before.renders[0].versions
    );
    drop(held);
    let now = shelf.look(&d).unwrap();
    assert_eq!(
        now.renders[0].versions[0]
            .receipt
            .as_ref()
            .unwrap()
            .frames
            .done,
        4
    );
}

#[test]
fn only_so_many_are_listed() {
    let d = TestDir::new("renders-many");
    let a = d.join("a");
    a_shot(&a, "Many");
    for n in 0..MAX_VERSIONS + 7 {
        fs::create_dir_all(a.join(format!("versions/{n:04}-x"))).unwrap();
    }
    let l = Shelf::default().look(&d).unwrap();
    let r = &l.renders[0];
    assert_eq!((r.versions.len(), r.more), (MAX_VERSIONS, 7));
    assert_eq!(r.versions[0].id, "0506-x");
}

#[test]
fn only_pictures_and_videos_inside_the_version_are_opened() {
    let d = TestDir::new("renders-open");
    let v = d.join("versions/001-x");
    for f in [
        "clip.mp4",
        "frames/1.PNG",
        "run.exe",
        "clip.mp4.lnk",
        "a.py",
        "x,y.mp4",
    ] {
        put(&v.join(f), "x");
    }
    put(&d.join("outside.mp4"), "x");
    fs::create_dir(v.join("folder.mp4")).unwrap();
    for ok in ["clip.mp4", "frames/1.PNG"] {
        assert_eq!(to_open(&d, "001-x", ok).unwrap(), v.join(ok), "{ok}");
    }
    for bad in [
        "run.exe",
        "clip.mp4.lnk",
        "a.py",
        "x,y.mp4",
        "folder.mp4",
        "gone.mp4",
        "../../outside.mp4",
        "C:/Windows/x.mp4",
        "clip.mp4:x.png",
        "",
    ] {
        assert!(to_open(&d, "001-x", bad).is_err(), "{bad}");
    }
    for bad in ["../versions/001-x", "..", "", "001-x/frames"] {
        assert!(to_open(&d, bad, "1.PNG").is_err(), "{bad}");
    }
}

/// Windows Explorer would open what is in front of the comma.
#[test]
fn a_comma_anywhere_in_the_path_opens_nothing() {
    let d = TestDir::new("renders-comma");
    let put_one = |folder: &Path, version: &str| {
        let v = folder.join("versions").join(version);
        put(&v.join("clip.mp4"), "x");
        v
    };
    let good = put_one(&d.join("a"), "001-x");
    assert_eq!(dir_to_open(&good).unwrap(), good);
    assert!(to_open(&d.join("a"), "001-x", "clip.mp4").is_ok());
    let comma = |e: anyhow::Error| assert!(e.to_string().contains("comma"), "{e}");
    for (folder, version) in [("a", "002-x.cmd,y"), ("b.cmd,y", "001-x"), ("a", "003-x=y")] {
        let folder = d.join(folder);
        comma(dir_to_open(&put_one(&folder, version)).unwrap_err());
        comma(to_open(&folder, version, "clip.mp4").unwrap_err());
    }
    // Explorer opens a file with its program.
    assert!(dir_to_open(&good.join("clip.mp4")).is_err());
    assert!(dir_to_open(&d.join("gone")).is_err());
}

#[cfg(windows)]
#[test]
fn nothing_is_opened_through_a_link() {
    let d = TestDir::new("renders-link");
    put(&d.join("away/frames/a.png"), png(4, 4));
    put(&d.join("r/versions/001-x/b.png"), png(4, 4));
    let link = crate::read::tests::junction;
    link(&d.join("r/versions/001-x/frames"), &d.join("away/frames"));
    link(&d.join("r/versions/002-x"), &d.join("away"));
    let r = d.join("r");
    assert!(picture(&r, "001-x", "b.png").is_ok());
    assert!(picture(&r, "001-x", "frames/a.png").is_err());
    assert!(picture(&r, "002-x", "frames/a.png").is_err());
    assert!(to_open(&r, "001-x", "frames/a.png").is_err());
    assert!(latest(&r, "versions/001-x/frames/a.png").is_err());
    a_shot(&r, "R");
    let l = Shelf::default().look(&d).unwrap();
    assert_eq!(l.renders[0].versions.len(), 1);
}

/// The first bytes of a PNG of that size.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    b.extend(w.to_be_bytes());
    b.extend(h.to_be_bytes());
    b.extend([8, 2, 0, 0, 0]);
    b
}

#[test]
fn a_picture_that_is_too_big_isnt_decoded() {
    let d = TestDir::new("renders-picture");
    let v = d.join("versions/001-x");
    let show = |bytes: &[u8]| {
        put(&v.join("p.png"), bytes);
        picture(&d, "001-x", "p.png")
    };
    let ok = show(&png(8192, 4882)).unwrap();
    assert_eq!((ok.size, ok.png.len()), ([8192, 4882], png(1, 1).len()));
    for (w, h) in [
        (8193, 1),
        (1, 8193),
        (8192, 4883),
        (0, 5),
        (100_000, 100_000),
    ] {
        assert!(show(&png(w, h)).is_err(), "{w} x {h}");
    }
    for bad in [&b"GIF89a"[..], b"", &png(4, 4)[..20]] {
        assert!(show(bad).is_err());
    }
    let file = fs::File::create(v.join("p.png")).unwrap();
    file.set_len(MAX_PICTURE + 1).unwrap();
    assert!(picture(&d, "001-x", "p.png").is_err());
    put(&v.join("p.jpg"), png(4, 4));
    assert!(picture(&d, "001-x", "p.jpg").is_err());
}

struct Desk {
    dir: TestDir,
    key: Key,
}

impl Desk {
    fn new(name: &str) -> Desk {
        let dir = TestDir::new(&format!("known-{name}"));
        let key = Key::listed("a-tool").unwrap();
        Desk { dir, key }
    }
    fn list(&self) -> PathBuf {
        self.dir.join("renders.json")
    }
    fn folder(&self, name: &str) -> PathBuf {
        let f = self.dir.join(name);
        a_shot(&f, name);
        version(&f, "001-x", &receipt(4, ""));
        f
    }
    fn made(&self, name: &str) -> PathBuf {
        let f = self.folder(name);
        remember_made(&self.list(), &f, &self.key).unwrap();
        f
    }
    fn trust(&self, folder: &Path) -> Trust {
        self.trust_with(folder, &self.key)
    }
    fn trust_with(&self, folder: &Path, key: &Key) -> Trust {
        match store::read::<Known>(&self.list()) {
            Stored::Here(k) => k.trust(folder, key),
            other => panic!("{other:?}"),
        }
    }
    fn yes(&self, folder: &Path) {
        remember_yes(&self.list(), May::of(folder).unwrap()).unwrap();
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let to = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &to);
        } else {
            fs::copy(e.path(), to).unwrap();
        }
    }
}

#[test]
fn a_folder_is_made_here_by_place_id_and_add_on() {
    let d = Desk::new("made");
    let a = d.made("A");
    assert_eq!(d.trust(&a), Trust::MadeHere);
    // However its path is written.
    let shout = PathBuf::from(a.to_str().unwrap().to_uppercase().replace('\\', "/") + "/");
    assert_eq!(d.trust(&shout), Trust::MadeHere);
    let round = a.join("shot").join("..");
    assert_eq!(d.trust(&round), Trust::MadeHere);
    // Versions an assistant or the player made there are no reason to ask.
    version(&a, "002-y", &receipt(0, ""));
    assert_eq!(d.trust(&a), Trust::MadeHere);
    let other = Key::listed("b-tool").unwrap();
    assert_eq!(d.trust_with(&a, &other), Trust::Ask);

    // A copy, and one that was moved.
    let b = d.dir.join("B");
    copy(&a, &b);
    assert_eq!(d.trust(&b), Trust::Ask);
    let c = d.dir.join("C");
    fs::rename(&a, &c).unwrap();
    assert_eq!((d.trust(&c), d.trust(&a)), (Trust::Ask, Trust::Ask));
    // Another folder in the old place.
    let a = d.folder("A");
    assert_eq!(d.trust(&a), Trust::Ask);
    put(&a.join(ID_FILE), "0".repeat(32));
    assert_eq!(d.trust(&a), Trust::Ask);
    // Back again it is the one that was made here.
    fs::remove_dir_all(&a).unwrap();
    fs::rename(&c, &a).unwrap();
    assert_eq!(d.trust(&a), Trust::MadeHere);
    assert!(remember_made(&d.list(), &a, &d.key).is_err());
}

#[test]
fn a_yes_holds_for_what_was_in_the_folder() {
    let d = Desk::new("yes");
    let f = d.folder("From elsewhere");
    assert_eq!(d.trust(&f), Trust::Ask);
    d.yes(&f);
    // Never "made here": no new render goes in, and nothing in it is sent.
    assert_eq!(d.trust(&f), Trust::May);

    // Sightline's own run adds a version.
    version(&f, "002-mine", &receipt(4, ""));
    assert_eq!(d.trust(&f), Trust::Ask);
    remember_version(&d.list(), &f, "002-mine").unwrap();
    assert_eq!(d.trust(&f), Trust::May);
    fs::remove_dir_all(f.join("versions/001-x")).unwrap();
    assert_eq!(d.trust(&f), Trust::May);

    put(&f.join("shot/camera.csv"), "frame\n1");
    assert_eq!(d.trust(&f), Trust::Ask);
    d.yes(&f);
    assert_eq!(d.trust(&f), Trust::May);
    // The answer is for what was there when it was asked.
    let asked = May::of(&f).unwrap();
    version(&f, "003-late", &receipt(0, ""));
    remember_yes(&d.list(), asked).unwrap();
    assert_eq!(d.trust(&f), Trust::Ask);
    fs::remove_file(f.join("shot/players.json")).unwrap();
    assert_eq!(d.trust(&f), Trust::Ask);
}

#[cfg(windows)]
#[test]
fn a_linked_version_is_a_new_version() {
    let d = Desk::new("linked");
    let f = d.folder("From elsewhere");
    d.yes(&f);
    crate::read::tests::junction(&f.join("versions/009-z"), &d.dir);
    assert_eq!(d.trust(&f), Trust::Ask);
}

#[test]
fn only_the_newest_are_remembered() {
    let mut k = Known::default();
    for n in 0..MAX_MADE + 3 {
        let (folder, id, key) = (format!("f{n}"), String::new(), String::new());
        k.add_made(Made {
            folder,
            id,
            key,
            scenes: BTreeMap::new(),
        });
    }
    for n in 0..MAX_MAY + 3 {
        k.add_may(May {
            folder: format!("f{n}"),
            shot: Vec::new(),
            versions: BTreeSet::new(),
        });
    }
    assert_eq!((k.made.len(), k.may.len()), (MAX_MADE, MAX_MAY));
    assert_eq!(
        (k.made[0].folder.as_str(), k.may[0].folder.as_str()),
        ("f3", "f3")
    );
    let back = Known::parse(&k.write().unwrap()).unwrap();
    assert_eq!((back.made, back.may), (k.made, k.may));
    assert!(Known::parse(b"{\"version\": 9}").is_err());
}
