use std::fs;

use serde_json::json;

use super::*;
use crate::renders::remember_made;
use crate::testing::TestDir;

struct Place {
    _dir: TestDir,
    list: PathBuf,
    folder: PathBuf,
    key: Key,
}

fn place(name: &str) -> Place {
    let dir = TestDir::new(name);
    let (list, folder) = (dir.join("renders.json"), dir.join("r"));
    fs::create_dir(&folder).unwrap();
    let key = Key::listed("tool").unwrap();
    remember_made(&list, &folder, &key).unwrap();
    Place {
        _dir: dir,
        list,
        folder,
        key,
    }
}

impl Place {
    fn version(&self, v: &str, scene: &str, says: bool) {
        let dir = self.folder.join("versions").join(v);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SCENE), scene).unwrap();
        let mut r = json!({"format": "sightline-render-receipt", "version": 2, "status": "partial",
            "producer": {"id": "tool", "version": "1.0"}, "frames": {"done": 0, "of": 4}});
        if says {
            r["scene"] = SCENE.into();
        }
        fs::write(dir.join("receipt.json"), r.to_string()).unwrap();
    }

    fn before(&self, version: Option<&str>, makes: bool) -> Watch {
        let w = Watch::before(&self.list, &self.folder, &self.key, version, makes);
        w.unwrap().unwrap()
    }

    fn noted(&self, version: &str) -> bool {
        is_noted(&self.list, &self.folder, &self.key, version).unwrap()
    }
}

#[test]
fn a_scene_made_in_a_run_gets_a_note() {
    let p = place("scene-made");
    let mut w = p.before(None, true);
    w.look(None).unwrap();
    // Not whole yet.
    p.version("001-a", "sce", false);
    w.look(Some("001-a")).unwrap();
    assert_eq!(w.note(), None);
    p.version("001-a", "scene", true);
    w.look(Some("001-a")).unwrap();
    assert!(p.noted("001-a"), "also if Sightline ends here");
    w.after(Some("001-a")).unwrap();
    let note = w.note().unwrap().to_owned();

    // The next run finds it, and keeps it only if it stays the same.
    let mut w = p.before(Some("001-a"), true);
    assert_eq!(w.note(), Some(note.as_str()));
    p.version("001-a", "other", true);
    w.after(Some("001-a")).unwrap();
    assert_eq!(w.note(), None);
    assert!(!p.noted("001-a"));
    // It never gets a new one.
    let mut w = p.before(Some("001-a"), true);
    w.after(Some("001-a")).unwrap();
    assert_eq!(w.note(), None);
}

#[test]
fn nothing_else_gives_a_note() {
    let p = place("scene-not");
    // Changed again before the run ends.
    let mut w = p.before(None, true);
    p.version("001-a", "scene", true);
    w.look(Some("001-a")).unwrap();
    p.version("001-a", "swapped", true);
    w.after(Some("001-a")).unwrap();
    assert!(w.note().is_none() && !p.noted("001-a"));
    // A run that takes pictures in, or an action.
    let mut w = p.before(None, false);
    p.version("002-b", "scene", true);
    w.after(Some("002-b")).unwrap();
    assert!(w.note().is_none() && !p.noted("002-b"));
    // Between two runs.
    let mut w = p.before(None, true);
    p.version("003-c", "scene", true);
    w.after(Some("003-c")).unwrap();
    assert!(p.noted("003-c"));
    p.version("003-c", "swapped", true);
    assert!(!p.noted("003-c"));
    assert_eq!(p.before(Some("003-c"), true).note(), None);
    // The note is gone, not only wrong.
    p.version("003-c", "scene", true);
    assert!(!p.noted("003-c"));
    // A folder from elsewhere, or another add-on's.
    let other = Key::listed("else").unwrap();
    let w = Watch::before(&p.list, &p.folder, &other, None, true);
    assert!(w.unwrap().is_none());
}
