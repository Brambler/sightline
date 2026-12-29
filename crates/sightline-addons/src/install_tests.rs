//! The installer against everything that can go wrong. Programs here are
//! plain bytes; the examples' tests run real ones.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::fetch::{CANCELLED, hex};
use crate::github::{StandIn, latest};
use crate::install::*;
use crate::key::{Key, Repo};
use crate::manifest::Sockets;
use crate::run::{Rules, quiet};
use crate::setup::Registered;
use crate::testing::{Entry, TestDir, manifest, zip};
use crate::unpack::system;

pub(crate) const S: Sockets = Sockets(&[("setup", &[1]), ("live", &[2])]);

fn sha(bytes: &[u8]) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref())
}

pub(crate) fn package(m: &Value, more: &[Entry]) -> Vec<u8> {
    let program = format!("program {}", m["version"]);
    let mut e = vec![
        Entry::file("addon.json", m.to_string().as_bytes()),
        Entry::file("tool.exe", program.as_bytes()),
        Entry::file("lib/a.txt", b"a"),
    ];
    e.extend_from_slice(more);
    zip(&e)
}

/// A folder with a list and its packages, and an empty add-ons folder.
pub(crate) struct Shop {
    pub(crate) dir: TestDir,
    versions: Vec<Value>,
    pub(crate) stopped: Value,
}

impl Shop {
    pub(crate) fn new(name: &str) -> Shop {
        let dir = TestDir::new(&format!("shop-{name}"));
        Shop {
            dir,
            versions: Vec::new(),
            stopped: json!([]),
        }
    }

    pub(crate) fn add(&mut self, version: &str, bytes: &[u8]) -> &mut Value {
        let file = format!("tool-{version}.zip");
        fs::write(self.dir.join(&file), bytes).unwrap();
        self.versions.push(
            json!({"version": version, "package": file, "size": bytes.len(),
            "sha256": sha(bytes), "uses": {"setup": 1}}),
        );
        self.versions.last_mut().unwrap()
    }

    pub(crate) fn catalog(&self) -> Catalog {
        let c = json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "stopped": self.stopped,
            "addons": [{"id": "tool", "name": "Name of tool", "publisher": "Someone", "about": "For tests.",
                        "versions": self.versions}]});
        Catalog::parse(c.to_string().as_bytes(), &self.dir).unwrap()
    }

    pub(crate) fn addons(&self) -> Addons {
        Addons::new(self.dir.join("addons"), None)
    }

    pub(crate) fn stage(
        &self,
        version: &str,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Staged> {
        let c = self.catalog();
        let e = &c.addons[0];
        let r = e
            .versions
            .iter()
            .find(|r| r.version.to_string() == version)
            .unwrap();
        let web = StandIn(self.dir.join("github"));
        self.addons()
            .stage(&Package::listed(&c, e, r)?, &c, &S, &web, cancel, progress)
    }

    pub(crate) fn install(&self, version: &str) -> Result<Done> {
        self.stage(version, &AtomicBool::new(false), &mut |_, _| {})?
            .commit(&self.catalog())
    }

    /// Everything in the add-ons folder but the lock files.
    fn tree(&self) -> BTreeMap<String, Vec<u8>> {
        tree(&self.dir.join("addons"))
    }
}

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let Ok(found) = crate::unpack::walk(dir) else {
        return BTreeMap::new();
    };
    let folders = found.folders.into_iter().map(|f| f + "/");
    // A lock file can't be read while it is held. Folders such as `.work`
    // stay, so whether one is there says nothing.
    let shared = |f: &str| f.starts_with('.') && f.find('/') == Some(f.len() - 1);
    let all = folders
        .chain(found.files.into_keys())
        .filter(|f| !f.starts_with(".locks") && !shared(f));
    all.map(|f| {
        let bytes = if f.ends_with('/') {
            Vec::new()
        } else {
            fs::read(dir.join(&f)).unwrap()
        };
        (f, bytes)
    })
    .collect()
}

/// What lies in the shop beside the add-ons folder.
fn around(s: &Shop) -> Vec<String> {
    let names = fs::read_dir(&*s.dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap());
    names.filter(|n| n != "addons").collect()
}

pub(crate) fn key() -> Key {
    Key::listed("tool").unwrap()
}

#[test]
fn installed_checked_and_removed() {
    let mut s = Shop::new("whole");
    let bytes = package(&manifest("tool", "1.0.0"), &[]);
    s.add("1.0.0", &bytes);
    let a = s.addons();
    let done = s.install("1.0.0").unwrap();
    assert!(!done.old_still_runs && done.trash.is_none());
    assert_eq!(done.installed, a.check(&key()).unwrap());
    assert_eq!(
        done.installed.program_sha256,
        sha(b"program \"1.0.0\""),
        "the program's hash, not the zip's"
    );
    assert!(a.state(&key()).on);
    assert!(a.footprint(&key()) > 10);
    assert!(!a.root().join(".work/tool").exists());
    assert_eq!(a.scan().len(), 1);
    let whole = tree(&a.root().join("tool"));

    // What it made itself stays.
    fs::create_dir_all(a.data_dir(&key())).unwrap();
    fs::write(a.data_dir(&key()).join("mine.json"), "x").unwrap();
    a.make_cache(&key()).unwrap();
    let r = a.remove(&key(), None, true, None).unwrap();
    let entry = r.trash.clone().unwrap();
    assert_eq!(
        r,
        Removed {
            left: vec![],
            undo_failed: None,
            kept: vec![a.data_dir(&key())],
            cache_stays: None,
            trash: Some(entry.clone()),
        }
    );
    // Moved, whole, and only Empty deletes it.
    assert_eq!(entry.name, "Name of tool 1.0.0");
    assert!(entry.changed.is_empty(), "{:?}", entry.changed);
    assert_eq!(tree(&entry.dir.join("addon")), whole);
    a.sweep();
    assert_eq!(a.trash().unwrap(), std::slice::from_ref(&entry));
    assert_eq!(a.check(&key()), Err(Problem::Missing));
    assert!(a.remove(&key(), None, true, None).is_err());
    a.empty(&[entry]).unwrap();
    let left: Vec<_> = s.tree().into_keys().collect();
    assert_eq!(left, [".data/tool/", ".data/tool/mine.json"]);
}

/// Every failure, with nothing installed and with an older version there:
/// not a byte differs afterwards.
#[test]
fn a_failed_install_changes_nothing() {
    type Break = fn(&mut Shop);
    let cases: Vec<(&str, Break)> = vec![
        ("wrong hash", |s| {
            s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]))["sha256"] =
                "b".repeat(64).into();
        }),
        ("changed package", |s| {
            let mut b = package(&manifest("tool", "2.0.0"), &[]);
            s.add("2.0.0", &b);
            b[40] ^= 1;
            fs::write(s.dir.join("tool-2.0.0.zip"), b).unwrap();
        }),
        ("cut short", |s| {
            let b = package(&manifest("tool", "2.0.0"), &[]);
            s.add("2.0.0", &b);
            fs::write(s.dir.join("tool-2.0.0.zip"), &b[..b.len() - 1]).unwrap();
        }),
        ("too long", |s| {
            let mut b = package(&manifest("tool", "2.0.0"), &[]);
            s.add("2.0.0", &b);
            b.push(0);
            fs::write(s.dir.join("tool-2.0.0.zip"), b).unwrap();
        }),
        ("no package", |s| {
            s.add("2.0.0", b"x");
            fs::remove_file(s.dir.join("tool-2.0.0.zip")).unwrap();
        }),
        ("not a zip", |s| {
            s.add("2.0.0", b"this is not a zip file at all");
        }),
        ("a path outside", |s| {
            s.add(
                "2.0.0",
                &package(
                    &manifest("tool", "2.0.0"),
                    &[Entry::file("../../../evil.txt", b"x")],
                ),
            );
        }),
        ("a full path", |s| {
            s.add(
                "2.0.0",
                &package(
                    &manifest("tool", "2.0.0"),
                    &[Entry::file("C:/Users/Public/evil.txt", b"x")],
                ),
            );
        }),
        ("a bad checksum inside", |s| {
            let bad = Entry {
                crc: Some(1),
                ..Entry::file("b.txt", b"x")
            };
            s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[bad]));
        }),
        ("Sightline's own record", |s| {
            s.add(
                "2.0.0",
                &package(
                    &manifest("tool", "2.0.0"),
                    &[Entry::file("Installed.json", b"{}")],
                ),
            );
        }),
        ("no manifest", |s| {
            s.add("2.0.0", &zip(&[Entry::file("tool.exe", b"x")]));
        }),
        ("no program", |s| {
            s.add(
                "2.0.0",
                &zip(&[Entry::file(
                    "addon.json",
                    manifest("tool", "2.0.0").to_string().as_bytes(),
                )]),
            );
        }),
        ("another id inside", |s| {
            s.add("2.0.0", &package(&manifest("other", "2.0.0"), &[]));
        }),
        ("another version inside", |s| {
            s.add("2.0.0", &package(&manifest("tool", "2.0.1"), &[]));
        }),
        ("asks for more than listed", |s| {
            let mut m = manifest("tool", "2.0.0");
            m["uses"] = json!({"setup": 1, "live": 2});
            m["live"] = json!({"asks": ["edit"]});
            s.add("2.0.0", &package(&m, &[]))["uses"] = json!({"setup": 1, "live": 2});
        }),
        ("another publisher", |s| {
            let mut m = manifest("tool", "2.0.0");
            m["publisher"] = "Else".into();
            s.add("2.0.0", &package(&m, &[]));
        }),
        ("stopped", |s| {
            s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
            s.stopped = json!([{"id": "tool", "versions": ["2.0.0"], "reason": "Bad."}]);
        }),
        ("too new", |s| {
            let mut m = manifest("tool", "2.0.0");
            m["uses"] = json!({"setup": 7});
            s.add("2.0.0", &package(&m, &[]))["uses"] = json!({"setup": 7});
        }),
    ];
    for older in [false, true] {
        for (i, (what, break_it)) in cases.iter().enumerate() {
            let mut s = Shop::new(&format!("fail-{older}-{i}"));
            if older {
                s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
                s.install("1.0.0").unwrap();
            }
            break_it(&mut s);
            let (before, beside) = (s.tree(), around(&s));
            let e = s
                .install("2.0.0")
                .err()
                .unwrap_or_else(|| panic!("{what} was installed"));
            assert!(!format!("{e:#}").is_empty());
            assert_eq!(s.tree(), before, "{what}, older: {older}");
            assert_eq!(around(&s), beside, "{what}: something landed outside");
            assert!(!s.dir.parent().unwrap().join("evil.txt").exists());
            assert_eq!(s.addons().check(&key()).is_ok(), older, "{what}");
        }
    }
    assert!(!Path::new("C:/Users/Public/evil.txt").exists());
}

#[test]
fn cancelling_at_any_point_changes_nothing() {
    let mut s = Shop::new("cancel");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.install("1.0.0").unwrap();
    // Three reads of 256 KiB.
    s.add(
        "2.0.0",
        &package(
            &manifest("tool", "2.0.0"),
            &[Entry::file("big", &vec![7; 600_000])],
        ),
    );
    let before = s.tree();
    for stop_at in 0..=3 {
        let cancel = AtomicBool::new(stop_at == 0);
        let mut n = 0;
        let e = s
            .stage("2.0.0", &cancel, &mut |_, _| {
                n += 1;
                if n == stop_at {
                    cancel.store(true, Ordering::Relaxed);
                }
            })
            .unwrap_err();
        assert!(format!("{e:#}").contains(CANCELLED), "{e:#}");
        assert_eq!(s.tree(), before, "stopped at {stop_at}");
    }
    // The player said no to the question after it was made ready.
    let staged = s
        .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    assert_ne!(s.tree(), before);
    drop(staged);
    assert_eq!(s.tree(), before);
    assert_eq!(
        s.addons()
            .check(&key())
            .unwrap()
            .manifest
            .version
            .to_string(),
        "1.0.0"
    );
}

#[test]
fn a_file_changed_added_or_missing_after_the_install_is_found() {
    type Change = fn(&Path);
    let cases: [(&str, Change); 8] = [
        ("same size", |d| {
            fs::write(d.join("lib/a.txt"), "b").unwrap()
        }),
        ("longer", |d| {
            fs::write(d.join("tool.exe"), "another program").unwrap()
        }),
        ("missing", |d| fs::remove_file(d.join("lib/a.txt")).unwrap()),
        ("a library beside the program", |d| {
            fs::write(d.join("version.dll"), "x").unwrap()
        }),
        ("a file deep down", |d| {
            fs::create_dir(d.join("tool.exe.local")).unwrap();
            fs::write(d.join("tool.exe.local/x.dll"), "x").unwrap();
        }),
        ("the record", |d| {
            fs::write(d.join("installed.json"), "{}").unwrap()
        }),
        ("no record", |d| {
            fs::remove_file(d.join("installed.json")).unwrap()
        }),
        ("the manifest", |d| {
            let t = fs::read_to_string(d.join("addon.json"))
                .unwrap()
                .replace("tool.exe", "lool.exe");
            fs::write(d.join("addon.json"), t).unwrap();
        }),
    ];
    let mut s = Shop::new("changed");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    for (what, change) in cases {
        s.install("1.0.0").unwrap();
        change(&a.root().join("tool"));
        let gone = what == "no record";
        assert_eq!(a.check(&key()) == Err(Problem::Missing), gone, "{what}");
        assert_eq!(a.scan().is_empty(), gone, "{what}");
        assert!(a.check(&key()).is_err());
        let c = s.catalog();
        let e = Rules {
            sockets: &S,
            list: &|| Some(Arc::new(c.clone())),
        }
        .ready(&a, &key())
        .unwrap_err()
        .to_string();
        let words = if gone { "isn't installed" } else { "changed" };
        assert!(e.contains(words), "{what}: {e}");
        if what == "no record" {
            // It could be anything now, so it isn't shown or touched.
            let before = tree(&a.root().join("tool"));
            assert!(s.install("1.0.0").is_err());
            assert!(a.remove(&key(), None, true, None).is_err());
            assert_eq!(tree(&a.root().join("tool")), before);
            assert_eq!(a.in_the_way(&key()), Some(a.root().join("tool")));
            assert!(s.install("1.0.0").is_err());
            fs::remove_dir_all(a.root().join("tool")).unwrap();
            continue;
        }
        // Repair is installing it again.
        s.install("1.0.0").unwrap();
        assert!(a.check(&key()).is_ok(), "{what}");
    }
}

/// `mklink /J` needs no rights, unlike a symbolic link.
pub(crate) fn junction(at: &Path, to: &Path) {
    let ok = quiet(system("cmd.exe").unwrap())
        .args(["/d", "/c", "mklink", "/J"])
        .arg(at.components().collect::<std::path::PathBuf>())
        .arg(to.components().collect::<std::path::PathBuf>())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(ok.success());
}

/// The marker of a folder that Sightline may delete whole, as it writes it.
fn mark(what: &str, key: &str, dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let folder = dir.file_name().unwrap().to_str().unwrap();
    let m = json!({"format": "sightline-addon-folder", "what": what, "key": key, "folder": folder});
    fs::write(dir.join(MARK), m.to_string()).unwrap();
}

const MARK: &str = "sightline-folder.json";

/// Wherever a junction lies among Sightline's own folders, nothing on its
/// other side is written, moved or deleted.
#[test]
fn a_junction_among_sightlines_folders_is_refused() {
    let places = [
        ".work",
        ".work/tool",
        ".work/tool/part-1-1-1",
        ".trash",
        ".trash/tool-1",
        ".locks",
        ".state",
        ".cache",
        ".cache/tool",
        ".data",
        ".data/tool",
        "tool",
    ];
    for (n, place) in places.iter().enumerate() {
        for installed in [false, true] {
            if installed && *place == "tool" {
                continue;
            }
            let mut s = Shop::new(&format!("junctions-{installed}-{n}"));
            s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
            s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
            let a = s.addons();
            if installed {
                s.install("1.0.0").unwrap();
            }
            // What is behind it looks like Sightline's own, marker and all.
            let last = Path::new(place).file_name().unwrap();
            let precious = s.dir.join("precious").join(last);
            for (what, at) in [
                ("part", "tool/part-1-1-1"),
                ("part", "part-1-1-1"),
                ("trash", "tool-1"),
                ("cache", "tool"),
                (
                    if place.contains("work") {
                        "part"
                    } else {
                        "trash"
                    },
                    "",
                ),
            ] {
                mark(
                    what,
                    "tool",
                    &precious.join(at).components().collect::<PathBuf>(),
                );
                fs::write(precious.join(at).join("keep.txt"), "x").unwrap();
                fs::create_dir_all(precious.join(at).join("addon")).unwrap();
            }
            if *place == ".cache/tool" {
                mark("cache", "tool", &precious);
            }
            fs::write(precious.join("tool.json"), "{}").unwrap();
            let before = tree(&precious);
            let at = a.root().join(place);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            // Sightline's own locks and switches make room.
            if at.exists() {
                fs::remove_dir_all(&at).unwrap();
            }
            junction(&at, &precious);
            let what = format!("{place}, installed: {installed}");
            a.sweep();
            assert_eq!(tree(&precious), before, "{what}: sweep");
            let _ = s.install("2.0.0");
            assert_eq!(tree(&precious), before, "{what}: install");
            let _ = a.change_state(&key(), None, |s| s.on = !s.on);
            let c = s.catalog();
            let rules = Rules {
                sockets: &S,
                list: &|| Some(Arc::new(c.clone())),
            };
            let _ = a.check(&key()).map(|i| crate::setup::list(&a, &i, &rules));
            let _ = a.remove(&key(), Some(&rules), true, None);
            let _ = a.trash().map(|t| a.empty(&t));
            a.sweep();
            assert_eq!(tree(&precious), before, "{what}: remove");
            assert!(
                fs::symlink_metadata(&at).is_ok(),
                "{what}: the junction itself is somebody's too"
            );
        }
    }
}

/// The cache is the one folder that a removal deletes: when the player says
/// so, and only the one Sightline made.
#[cfg(windows)]
#[test]
fn the_cache_goes_only_if_it_is_sightlines_and_the_player_says_so() {
    let mut s = Shop::new("cache");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    let (cache, scratch) = (a.cache_dir(&key()), s.dir.join("scratch"));
    fs::create_dir(&scratch).unwrap();
    fs::write(scratch.join("keep.txt"), "x").unwrap();
    let fill = || {
        s.install("1.0.0").unwrap();
        assert_eq!(a.make_cache(&key()).unwrap(), cache);
        fs::create_dir_all(cache.join("maps/deep")).unwrap();
        fs::write(cache.join("maps/deep/big"), [0; 1000]).unwrap();
        junction(&cache.join("maps/away"), &scratch);
        junction(&cache.join("away"), &scratch);
        assert_eq!(a.cache_size(&key()), Some(1000));
    };
    let gone = || !a.root().join("tool").exists();
    let clean = || {
        let _ = fs::remove_dir(cache.join("maps/away"));
        let _ = fs::remove_dir(cache.join("away"));
        fs::remove_dir_all(&cache).unwrap();
    };

    // Yes: all of it at once, and the links in it, but nothing behind them.
    fill();
    let r = a.remove(&key(), None, true, None).unwrap();
    assert_eq!((r.kept, r.cache_stays), (vec![], None));
    assert!(gone() && !cache.exists());
    let bin = r.trash.unwrap().dir;
    assert_eq!(fs::read_dir(&bin).unwrap().count(), 2, "marker and add-on");
    assert_eq!(fs::read(scratch.join("keep.txt")).unwrap(), b"x");

    // No: it stays, and its place is told. Installed again it is found.
    fill();
    let r = a.remove(&key(), None, false, None).unwrap();
    assert_eq!(r.kept, std::slice::from_ref(&cache));
    assert!(gone() && cache.join("maps/deep/big").exists());
    s.install("1.0.0").unwrap();
    assert_eq!(a.cache_size(&key()), Some(1000));

    // Without the marker, or with another folder's, it isn't Sightline's: it
    // isn't deleted, and no program is given it.
    let good = fs::read_to_string(cache.join(MARK)).unwrap();
    for how in [
        None,
        Some("{}".to_owned()),
        Some("tool".to_owned()),
        Some(good.replace("\"tool\"", "\"other\"")),
        Some(good.replace("cache", "trash")),
    ] {
        match how {
            None => fs::remove_file(cache.join(MARK)).unwrap(),
            Some(text) => fs::write(cache.join(MARK), text).unwrap(),
        }
        for yes in [false, true] {
            let e = a.make_cache(&key()).unwrap_err().to_string();
            assert!(e.contains(cache.to_str().unwrap()), "{e}");
            assert_eq!(a.cache_size(&key()), None);
            let r = a.remove(&key(), None, yes, None).unwrap();
            let why = r.cache_stays.unwrap();
            assert!(why.contains(cache.to_str().unwrap()), "{why}");
            assert!(gone() && cache.join("maps/deep/big").exists());
            s.install("1.0.0").unwrap();
        }
    }
    // Nor if the add-on's record doesn't name it.
    fs::write(cache.join(MARK), good).unwrap();
    let record = a.root().join("tool/installed.json");
    let good = fs::read_to_string(&record).unwrap();
    assert!(good.contains(".cache/tool"));
    fs::write(&record, good.replace(".cache/tool", "../scratch")).unwrap();
    assert_eq!(a.cache_size(&key()), None);
    let r = a.remove(&key(), None, true, None).unwrap();
    assert!(r.cache_stays.unwrap().contains("nothing says"));
    assert!(cache.join("maps/deep/big").exists());
    clean();

    // A folder that was there already, empty or not, is somebody else's.
    s.install("1.0.0").unwrap();
    for file in [None, Some("mine.txt")] {
        fs::create_dir_all(&cache).unwrap();
        if let Some(f) = file {
            fs::write(cache.join(f), "mine").unwrap();
        }
        let before = tree(&cache);
        assert!(a.make_cache(&key()).is_err());
        let r = a.remove(&key(), None, true, None).unwrap();
        assert!(r.cache_stays.is_some() && cache.exists());
        assert_eq!(tree(&cache), before);
        s.install("1.0.0").unwrap();
    }
    fs::remove_dir_all(&cache).unwrap();

    // The cache folder is a junction to one that looks right.
    let looks = s.dir.join("looks/tool");
    mark("cache", "tool", &looks);
    fs::write(looks.join("keep.txt"), "x").unwrap();
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    junction(&cache, &looks);
    assert_eq!(a.cache_size(&key()), None);
    let r = a.remove(&key(), None, true, None).unwrap();
    assert!(r.cache_stays.unwrap().contains("is a link"));
    assert!(gone() && looks.join("keep.txt").exists());
    assert!(fs::read_link(&cache).is_ok(), "the junction is somebody's");
    fs::remove_dir(&cache).unwrap();

    // A file in use: the cache stays whole, the add-on still goes.
    fill();
    let held = hold(&cache.join("maps/deep/big"), 1);
    let r = a.remove(&key(), None, true, None).unwrap();
    assert!(r.cache_stays.unwrap().contains("using files in"));
    assert!(gone() && cache.join(MARK).exists());
    assert!(fs::read_link(cache.join("away")).is_ok());
    drop(held);

    // The add-on itself can't go: then its cache hasn't either.
    s.install("1.0.0").unwrap();
    let held = hold(&a.root().join("tool/lib/a.txt"), 1);
    assert!(a.remove(&key(), None, true, None).is_err());
    drop(held);
    assert_eq!(a.cache_size(&key()), Some(1000));
    clean();
    // One with nothing in it isn't worth a word, but it stays all the same
    // if the player wasn't asked.
    a.make_cache(&key()).unwrap();
    assert_eq!(a.cache_size(&key()), Some(0));
    let r = a.remove(&key(), None, false, None).unwrap();
    assert!(r.kept.is_empty() && cache.join(MARK).exists());
}

#[test]
fn a_junction_put_into_an_install_is_neither_followed_nor_emptied() {
    let mut s = Shop::new("junction");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    let dir = a.root().join("tool");
    let precious = s.dir.join("precious");
    fs::create_dir(&precious).unwrap();
    fs::write(precious.join("keep.txt"), "x").unwrap();
    for all in [false, true] {
        s.install("1.0.0").unwrap();
        // A link among its files, or in the place of one of its folders, with
        // the very files behind it that the record names.
        if all {
            fs::rename(dir.join("lib"), s.dir.join("lib")).unwrap();
            junction(&dir.join("lib"), &s.dir.join("lib"));
        } else {
            junction(&dir.join("lib/j"), &precious);
        }
        assert!(
            matches!(a.check(&key()), Err(Problem::Changed { why, .. }) if why.contains("link"))
        );
        let t = a.remove(&key(), None, true, None).unwrap().trash.unwrap();
        let named = if all { "addon/lib" } else { "addon/lib/j" };
        assert_eq!(t.changed, [named]);
        assert!(fs::read_link(t.dir.join(named)).is_ok(), "it is moved");
        a.empty(&[t]).unwrap();
        assert!(s.tree().is_empty(), "the link itself goes");
    }
    assert_eq!(fs::read(precious.join("keep.txt")).unwrap(), b"x");
    assert_eq!(fs::read(s.dir.join("lib/a.txt")).unwrap(), b"a");
}

#[test]
fn an_update_keeps_what_the_player_chose_but_no_more_than_is_asked() {
    let mut s = Shop::new("update");
    for (v, asks) in [
        ("1.0.0", json!(["move", "edit"])),
        ("2.0.0", json!(["edit", "names"])),
    ] {
        let mut m = manifest("tool", v);
        m["uses"] = json!({"setup": 1, "live": 2});
        m["live"] = json!({ "asks": asks });
        let r = s.add(v, &package(&m, &[]));
        r["uses"] = json!({"setup": 1, "live": 2});
        r["asks"] = asks;
    }
    let a = s.addons();
    let set = |x: &[&str]| x.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
    s.install("1.0.0").unwrap();
    assert_eq!(
        a.state(&key()).allowed,
        set(&[]),
        "it starts by only looking"
    );
    // Two switches on, switched off as a whole, and something registered
    // elsewhere.
    a.change_state(&key(), None, |st| {
        st.allowed = set(&["move", "edit"]);
        st.on = false;
        st.registered = vec![Registered {
            app: "App".into(),
            what: "an entry".into(),
        }];
    })
    .unwrap();
    let st = a.state(&key());
    let done = s.install("2.0.0").unwrap();
    assert_eq!(done.installed.manifest.version.to_string(), "2.0.0");
    let after = a.state(&key());
    assert_eq!(
        (after.on, after.allowed),
        (false, set(&["edit"])),
        "names is new, so it is off"
    );
    assert_eq!(after.registered, st.registered);
    // Removed without running it: what is left is named. A later install
    // starts from nothing again.
    assert_eq!(
        a.remove(&key(), None, true, None).unwrap().left,
        st.registered
    );
    s.install("1.0.0").unwrap();
    assert_eq!(
        a.state(&key()),
        State {
            on: true,
            ..State::default()
        }
    );
}

#[cfg(windows)]
#[test]
fn a_folder_that_cant_be_moved_leaves_the_install_as_it_was() {
    let mut s = Shop::new("held");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    s.install("1.0.0").unwrap();
    let a = s.addons();
    let before = s.tree();
    // Someone has a file open and lets nobody else near it.
    let held = hold(&a.root().join("tool/lib/a.txt"), 1);
    let e = s.install("2.0.0").unwrap_err();
    assert!(e.to_string().contains("Close it"), "{e:#}");
    assert_eq!(s.tree(), before);
    let e = a.remove(&key(), None, true, None).unwrap_err();
    assert!(e.to_string().contains("Close it"), "{e:#}");
    assert_eq!(s.tree(), before);
    drop(held);
    assert!(a.check(&key()).is_ok());
    // Nor can the trash be made: nothing is moved, let alone deleted.
    fs::remove_dir(a.trash_dir()).unwrap();
    fs::write(a.trash_dir(), "a file").unwrap();
    let before = s.tree();
    assert!(s.install("2.0.0").is_err());
    assert!(a.remove(&key(), None, true, None).is_err());
    assert_eq!(s.tree(), before);
    fs::remove_file(a.trash_dir()).unwrap();
    s.install("2.0.0").unwrap();
    a.remove(&key(), None, true, None).unwrap();
}

/// The old one is in the trash already, and the new one can't get to its
/// place: the old one is back, whole, with its switches.
#[cfg(windows)]
#[test]
fn an_update_that_cant_finish_is_undone() {
    let mut s = Shop::new("undone");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let a = s.addons();
    for before in ["nothing", "whole", "damaged"] {
        if before != "nothing" {
            s.install("1.0.0").unwrap();
            a.change_state(&key(), None, |s| s.on = false).unwrap();
        }
        if before == "damaged" {
            fs::write(a.root().join("tool/installed.json"), "{}").unwrap();
            fs::write(a.root().join("tool/mine.txt"), "mine").unwrap();
        }
        let was = s.tree();
        // Its files can be read, but not moved.
        let staged = s
            .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
            .unwrap();
        let held = hold(&part(&a).join("content/tool.exe"), 1);
        let e = staged.commit(&s.catalog()).unwrap_err();
        assert!(e.to_string().contains("couldn't be put"), "{e:#}");
        drop(held);
        a.sweep();
        assert_eq!(s.tree(), was, "{before}");
        // Nor can its switches be saved.
        if before != "nothing" {
            let staged = s
                .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
                .unwrap();
            let held = hold(&a.root().join(".state/tool.json"), 1);
            assert!(staged.commit(&s.catalog()).is_err());
            drop(held);
            assert_eq!(s.tree(), was, "{before}");
            let t = s.install("2.0.0").unwrap().trash.unwrap();
            assert!(!a.state(&key()).on, "{before}: it was switched off");
            a.empty(&[t]).unwrap();
        }
        let _ = a.remove(&key(), None, true, None);
        let _ = a.empty(&a.trash().unwrap());
    }
    assert!(s.tree().is_empty(), "{:?}", s.tree().keys());
}

/// Where an install is made ready.
fn part(a: &Addons) -> PathBuf {
    let all = fs::read_dir(a.root().join(".work/tool")).unwrap().flatten();
    let mut parts = all.map(|e| e.path()).filter(|p| p.join(MARK).exists());
    parts.next().unwrap()
}

#[test]
fn two_sightlines_dont_get_in_each_others_way() {
    let mut s = Shop::new("two");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    s.install("1.0.0").unwrap();
    let other = s.addons();
    let staged = s
        .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let during = s.tree();
    // The other one starts up, tries to install and to remove.
    other.sweep();
    assert_eq!(s.tree(), during, "the sweep leaves a live install alone");
    for e in [
        s.install("1.0.0").unwrap_err(),
        other.remove(&key(), None, true, None).unwrap_err(),
    ] {
        assert!(
            e.to_string().contains("here or in another Sightline"),
            "{e:#}"
        );
    }
    assert_eq!(s.tree(), during);
    assert!(
        other.check(&key()).is_ok(),
        "the old version works until the change"
    );
    staged.commit(&s.catalog()).unwrap();
    assert_eq!(
        other.check(&key()).unwrap().manifest.version.to_string(),
        "2.0.0"
    );

    // Many at once: each either works or says why, and one whole version is
    // there after each round.
    for _ in 0..4 {
        std::thread::scope(|t| {
            for i in 0..6 {
                let (s, other) = (&s, &other);
                t.spawn(move || {
                    if i == 5 {
                        other.sweep();
                    } else if let Err(e) = s.install(if i % 2 == 0 { "1.0.0" } else { "2.0.0" }) {
                        assert!(
                            e.to_string().contains("here or in another Sightline"),
                            "{e:#}"
                        );
                    }
                });
            }
        });
        other.check(&key()).unwrap();
    }
    other.sweep();
    // Shared folders stay, also empty: the other one may be about to use one.
    for d in [".work", ".trash", ".state", ".locks"] {
        assert!(other.root().join(d).is_dir(), "{d}");
    }
    let names: BTreeSet<_> = s
        .tree()
        .into_keys()
        .map(|k| k.split('/').next().unwrap().to_owned())
        .collect();
    assert_eq!(names, [".state", ".trash", "tool"].map(String::from).into());
}

/// Power loss at each step.
#[test]
fn a_sightline_that_died_halfway_loses_nothing() {
    let mut s = Shop::new("crash");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    s.install("1.0.0").unwrap();
    let a = s.addons();
    let whole = s.tree();
    // During a download, and with all of it unpacked: the folder as it was at
    // that moment is there again. The next start deletes it.
    let aside = s.dir.join("aside");
    for unpacked in [false, true] {
        let mut name = None;
        let mut copy = || {
            name = Some(part(&a));
            copy_all(&part(&a), &aside);
        };
        let staged = s.stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {
            if !unpacked {
                copy();
            }
        });
        if unpacked {
            copy();
        }
        assert!(aside.join("package.zip").exists());
        assert_eq!(aside.join("content/tool.exe").exists(), unpacked);
        drop(staged);
        assert_eq!(s.tree(), whole);
        fs::create_dir_all(a.root().join(".work/tool")).unwrap();
        fs::rename(&aside, name.unwrap()).unwrap();
        a.sweep();
        assert_eq!(s.tree(), whole);
    }
    // The entry of the trash is made, nothing is in it yet.
    let bin = a.trash_dir().join("tool-1");
    mark("trash", "tool", &bin);
    assert_eq!((a.trash_size(), a.trash().unwrap()), (0, vec![]));
    assert!(a.check(&key()).is_ok());
    // Between the two moves of an update, and after that of a removal: it is
    // whole in the trash, and shows as not installed.
    fs::write(a.root().join("tool/mine.txt"), "mine").unwrap();
    fs::rename(a.root().join("tool"), bin.join("addon")).unwrap();
    a.sweep();
    assert_eq!(a.check(&key()), Err(Problem::Missing));
    assert_eq!(a.scan(), []);
    let t = a.trash().unwrap();
    assert_eq!(
        (t.len(), &t[0].changed[..]),
        (1, &["addon/mine.txt".to_owned()][..])
    );
    // Installed again it is a new one: on, and with nothing allowed.
    s.install("2.0.0").unwrap();
    assert!(a.state(&key()).on);
    assert_eq!(a.trash().unwrap(), t);
    // The cache was on its way out.
    fs::create_dir_all(bin.join("cache/maps")).unwrap();
    fs::write(bin.join("cache/maps/big"), [0; 1000]).unwrap();
    let more = a.trash().unwrap();
    assert_eq!(more[0].bytes, t[0].bytes + 1000);
    assert_eq!(more[0].changed, t[0].changed);
    // Empty got as far as the add-on.
    fs::remove_dir_all(bin.join("addon")).unwrap();
    a.empty(&a.trash().unwrap()).unwrap();
    assert!(fs::read_dir(a.trash_dir()).unwrap().next().is_none());
    assert!(a.check(&key()).is_ok());
    // A folder that isn't an add-on's is nobody's to delete.
    fs::create_dir_all(a.root().join(".work/My Files")).unwrap();
    a.sweep();
    assert!(a.root().join(".work/My Files").exists());
    // `.work` can't be read: nothing is done.
    fs::remove_dir_all(a.root().join(".work")).unwrap();
    fs::write(a.root().join(".work"), "a file").unwrap();
    let before = s.tree();
    a.sweep();
    assert!(s.install("1.0.0").is_err());
    assert_eq!(s.tree(), before);
}

fn copy_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        if e.path().is_dir() {
            copy_all(&e.path(), &to.join(e.file_name()));
        } else {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// `installed.json` alone doesn't make a folder Sightline's.
#[test]
fn another_programs_record_gives_no_rights() {
    let mut s = Shop::new("records");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    let mine = a.root().join("tool");
    for record in [
        "{}",
        "",
        "not json",
        r#"{"format": "sightline-addon-install"}"#,
    ] {
        fs::create_dir_all(&mine).unwrap();
        fs::write(mine.join("mine.txt"), "mine").unwrap();
        fs::write(mine.join("installed.json"), record).unwrap();
        let before = s.tree();
        assert!(s.install("1.0.0").is_err(), "{record}");
        assert!(a.remove(&key(), None, true, None).is_err(), "{record}");
        a.sweep();
        assert_eq!(s.tree(), before, "{record}");
        fs::remove_dir_all(&mine).unwrap();
    }
    // Something turned up in the place while the question was open.
    for (a_file, with) in [
        (true, ""),
        (false, ""),
        (false, "mine.txt"),
        (false, "installed.json"),
    ] {
        let staged = s
            .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
            .unwrap();
        if a_file {
            fs::write(&mine, "mine").unwrap();
        } else {
            fs::create_dir_all(&mine).unwrap();
        }
        if !with.is_empty() {
            fs::write(mine.join(with), "{}").unwrap();
        }
        let before = tree(&mine);
        assert!(staged.commit(&s.catalog()).is_err());
        assert!(mine.is_file() == a_file && mine.exists());
        assert_eq!(tree(&mine), before);
        assert!(!a.trash_dir().exists());
        let _ = fs::remove_file(&mine);
        let _ = fs::remove_dir_all(&mine);
    }
}

#[cfg(windows)]
fn hold(file: &Path, share: u32) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    let mut o = fs::File::options();
    o.read(true).share_mode(share).open(file).unwrap()
}

/// What the player put into an add-on's folder, or changed there, goes to the
/// trash with the rest and is named; nothing but Empty deletes it.
#[test]
fn files_that_arent_the_add_ons_own_are_moved_and_named() {
    let mut s = Shop::new("named");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let a = s.addons();
    let dir = a.root().join("tool");
    let put = || {
        fs::create_dir_all(dir.join("mine/deep")).unwrap();
        fs::write(dir.join("mine/deep/edits.txt"), "edits").unwrap();
        fs::write(dir.join("lib/a.txt"), "b").unwrap();
        tree(&dir)
    };
    let mut all = Vec::new();
    let mut moved = |t: Option<Trashed>, was| {
        let t = t.unwrap();
        assert_eq!(t.changed, ["addon/lib/a.txt", "addon/mine/deep/edits.txt"]);
        assert_eq!(tree(&t.dir.join("addon")), was);
        all.push((t, was));
    };
    // While the update is made ready, by a repair, and by a removal.
    s.install("1.0.0").unwrap();
    let staged = s
        .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let was = put();
    moved(staged.commit(&s.catalog()).unwrap().trash, was);
    let was = put();
    moved(s.install("2.0.0").unwrap().trash, was);
    let was = put();
    moved(a.remove(&key(), None, true, None).unwrap().trash, was);
    // With a record nobody can read all of its files are named.
    let names = ["addon.json", "installed.json", "lib/a.txt", "tool.exe"];
    for remove in [false, true] {
        s.install("1.0.0").unwrap();
        fs::write(dir.join("installed.json"), "{}").unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        let was = tree(&dir);
        let t = if remove {
            a.remove(&key(), None, true, None).unwrap().trash
        } else {
            s.install("1.0.0").unwrap().trash
        };
        let t = t.unwrap();
        assert_eq!(
            (&t.name[..], &t.changed[..]),
            ("tool", &names.map(|n| format!("addon/{n}"))[..])
        );
        assert_eq!(tree(&t.dir.join("addon")), was);
        all.push((t, was));
        let _ = a.remove(&key(), None, true, None);
    }
    // They are all there still, each in an entry of its own.
    for _ in 0..2 {
        a.sweep();
    }
    for (t, was) in &all {
        assert_eq!(tree(&t.dir.join("addon")), *was);
    }
    // Nothing of the player's, nothing named.
    s.install("1.0.0").unwrap();
    let t = s.install("2.0.0").unwrap().trash.unwrap();
    assert!(t.changed.is_empty() && t.bytes > 0);
    a.remove(&key(), None, true, None).unwrap();
    let trash = a.trash().unwrap();
    assert_eq!(trash.iter().map(|t| t.bytes).sum::<u64>(), {
        let marks: u64 = trash
            .iter()
            .map(|t| fs::metadata(t.dir.join(MARK)).unwrap().len())
            .sum();
        a.trash_size() + marks
    });
    a.empty(&trash).unwrap();
    assert!(s.tree().is_empty(), "{:?}", s.tree().keys());
}

/// Empty deletes what its question showed, and nothing else.
#[cfg(windows)]
#[test]
fn empty_deletes_only_what_it_showed() {
    let mut s = Shop::new("empty");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    let gone = || {
        s.install("1.0.0").unwrap();
        a.remove(&key(), None, true, None).unwrap().trash.unwrap()
    };
    let one = gone();
    let shown = a.trash().unwrap();
    assert_eq!(shown, std::slice::from_ref(&one));
    // Another add-on's folder went there after the question, and somebody put
    // folders there that look like Sightline's.
    let two = gone();
    let trash = a.trash_dir();
    copy_all(&two.dir, &trash.join("tool-copy"));
    copy_all(&two.dir.join("addon"), &trash.join("tool-2/addon"));
    fs::create_dir_all(trash.join("tool-3")).unwrap();
    fs::write(trash.join("notes.txt"), "mine").unwrap();
    mark("part", "tool", &trash.join("tool-4"));
    fs::write(trash.join("tool-4/mine.txt"), "mine").unwrap();
    let mut before = s.tree();
    a.empty(&shown).unwrap();
    let was = format!(".trash/{}/", one.dir.file_name().unwrap().to_str().unwrap());
    before.retain(|f, _| !f.starts_with(&was));
    assert_eq!(s.tree(), before);
    assert_eq!(
        a.trash().unwrap(),
        std::slice::from_ref(&two),
        "the rest isn't listed"
    );
    // Asked by name it doesn't go either.
    for (name, key) in [("tool-copy", key()), ("tool-2", key()), ("tool-4", key())] {
        let t = Trashed {
            dir: trash.join(name),
            key,
            ..two.clone()
        };
        assert!(a.empty(&[t]).is_err(), "{name}");
    }
    assert_eq!(s.tree(), before);

    // Something was put into it, or changed in it, since the question.
    let changes: [fn(&Path); 3] = [
        |d| fs::write(d.join("addon/mine.txt"), "mine").unwrap(),
        |d| fs::write(d.join("beside.txt"), "mine").unwrap(),
        |d| fs::write(d.join("addon/lib/a.txt"), "b").unwrap(),
    ];
    for change in changes {
        let shown = a.trash().unwrap();
        change(&two.dir);
        let before = s.tree();
        let e = a.empty(&shown).unwrap_err().to_string();
        assert!(e.contains("Look again"), "{e}");
        assert_eq!(s.tree(), before);
    }
    let now = a.trash().unwrap();
    assert_eq!(
        now[0].changed,
        ["addon/lib/a.txt", "addon/mine.txt", "beside.txt"]
    );

    // A file in it is in use. What can go goes; the marker and the record stay
    // until the end, so the rest is still Sightline's, and still known.
    for file in ["addon/lib/a.txt", "addon/tool.exe"] {
        let t = gone();
        let held = hold(&t.dir.join(file), 1);
        let e = a.empty(std::slice::from_ref(&t)).unwrap_err().to_string();
        assert!(e.contains("Name of tool 1.0.0: "), "{e}");
        assert!(t.dir.join(MARK).exists() && t.dir.join("addon/installed.json").exists());
        drop(held);
        let rest = a.trash().unwrap();
        let rest: Vec<_> = rest.into_iter().filter(|r| r.dir == t.dir).collect();
        assert_eq!((rest.len(), &rest[0].changed[..]), (1, &[][..]));
        a.empty(&rest).unwrap();
        assert!(!t.dir.exists());
    }
    // One that can't go doesn't keep the others.
    let t = gone();
    let held = hold(&two.dir.join("addon/tool.exe"), 1);
    assert!(a.empty(&a.trash().unwrap()).is_err());
    drop(held);
    assert!(!t.dir.exists() && two.dir.exists());

    // Another Sightline is at the moment of an update: Empty waits for it.
    let shown = a.trash().unwrap();
    let swapping = a.brief(&key()).unwrap();
    waits_for(swapping, || a.empty(&shown).unwrap());
    assert!(!two.dir.exists());
}

/// Files that say they are read-only, from a package or by the player.
#[test]
fn read_only_files_can_be_emptied_too() {
    let mut s = Shop::new("read-only");
    let locked = Entry {
        mode: 0o100_444,
        ..Entry::file("lib/locked.txt", b"x")
    };
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[locked]));
    let a = s.addons();
    // Not installed after all.
    drop(s.stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {}));
    assert!(s.tree().is_empty(), "{:?}", s.tree().keys());
    s.install("1.0.0").unwrap();
    let mine = a.root().join("tool/lib/a.txt");
    let mut now = fs::metadata(&mine).unwrap().permissions();
    now.set_readonly(true);
    fs::set_permissions(&mine, now).unwrap();
    a.remove(&key(), None, true, None).unwrap();
    a.empty(&a.trash().unwrap()).unwrap();
    assert!(s.tree().is_empty(), "{:?}", s.tree().keys());
}

/// An unfinished install is deleted only with the marker that names it, and
/// the marker goes last.
#[cfg(windows)]
#[test]
fn an_unfinished_install_goes_only_with_its_marker() {
    let mut s = Shop::new("parts");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let a = s.addons();
    // The marker went while the question was open.
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let at = part(&a);
    let mark = fs::read(at.join(MARK)).unwrap();
    fs::remove_file(at.join(MARK)).unwrap();
    let before = s.tree();
    drop(staged);
    a.sweep();
    assert_eq!(s.tree(), before);
    // Nor is such a folder installed from.
    fs::write(at.join(MARK), &mark).unwrap();
    a.sweep();
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    fs::remove_file(part(&a).join(MARK)).unwrap();
    assert!(staged.commit(&s.catalog()).is_err());
    assert!(!a.root().join("tool").exists());
    fs::remove_dir_all(a.root().join(".work")).unwrap();
    // Cut short: the next start goes on.
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let at = part(&a);
    let held = hold(&at.join("content/lib/a.txt"), 1);
    drop(staged);
    assert!(at.join(MARK).exists());
    a.sweep();
    assert!(at.join("content/lib/a.txt").exists());
    drop(held);
    a.sweep();
    assert!(s.tree().is_empty(), "{:?}", s.tree().keys());
}

#[test]
fn a_move_never_takes_a_place() {
    let dir = TestDir::new("moves");
    let (one, two) = (dir.join("one"), dir.join("two"));
    fs::create_dir(&one).unwrap();
    fs::write(&two, "two").unwrap();
    fs::create_dir(dir.join("empty")).unwrap();
    fs::create_dir_all(dir.join("full/deep")).unwrap();
    for to in ["two", "empty", "full"] {
        assert!(rename(&one, &dir.join(to)).is_err(), "{to}");
        assert!(one.exists());
    }
    assert_eq!(fs::read(&two).unwrap(), b"two");
    assert!(dir.join("full/deep").exists());
    // A path longer than Windows' old limit works too.
    let long = dir.join("long").join("x".repeat(200)).join("y".repeat(100));
    fs::create_dir_all(long.parent().unwrap()).unwrap();
    rename(&one, &long).unwrap();
    assert!(long.exists() && !one.exists());
}

/// "Can't be read right now" isn't "missing" or "damaged".
#[cfg(windows)]
#[test]
fn what_cant_be_read_right_now_changes_nothing() {
    let mut s = Shop::new("for-now");
    let mut m = manifest("tool", "1.0.0");
    m["uses"] = json!({"setup": 1, "live": 2});
    m["live"] = json!({"asks": ["move"]});
    let r = s.add("1.0.0", &package(&m, &[]));
    r["uses"] = json!({"setup": 1, "live": 2});
    r["asks"] = json!(["move"]);
    let a = s.addons();
    let allow = |s: &mut State| s.allowed = ["move".to_owned()].into();
    s.install("1.0.0").unwrap();
    a.change_state(&key(), None, allow).unwrap();
    let whole = s.tree();
    // Its record: neither removed, nor updated without its switches.
    let held = hold(&a.root().join("tool/installed.json"), 0);
    assert!(a.remove(&key(), None, true, None).is_err());
    assert!(s.install("1.0.0").is_err());
    a.sweep();
    drop(held);
    assert_eq!(s.tree(), whole);
    // Its switches: not taken for "all off" and written over.
    let switches = a.root().join(".state/tool.json");
    // Held by a program that lets nobody at them, and by one that lets others
    // replace them (4, FILE_SHARE_DELETE).
    for share in [0, 4] {
        let held = hold(&switches, share);
        assert!(a.change_state(&key(), None, |s| s.on = false).is_err());
        assert!(a.remove(&key(), None, true, None).is_err());
        assert!(s.install("1.0.0").is_err());
        drop(held);
        assert_eq!(s.tree(), whole);
    }
    // They can be read but not deleted: they are of no other install.
    let held = hold(&switches, 1);
    a.remove(&key(), None, true, None).unwrap();
    drop(held);
    assert!(switches.exists());
    s.install("1.0.0").unwrap();
    assert!(a.state(&key()).on && a.state(&key()).allowed.is_empty());
    // An entry of the trash that can't be read isn't guessed about.
    let mut t = a.trash().unwrap();
    let held = hold(&t[0].dir.join(MARK), 0);
    assert_eq!(a.trash().unwrap(), []);
    assert!(a.empty(&t).is_err());
    drop(held);
    assert_eq!(a.trash().unwrap(), t);
    // Nor a file in it: it is named until it can be told.
    let held = hold(&t[0].dir.join("addon/tool.exe"), 0);
    let now = a.trash().unwrap();
    assert_eq!(now[0].changed, ["addon/tool.exe"]);
    drop(held);
    assert!(a.empty(&now).is_err(), "it is another answer now");
    a.empty(&[t.remove(0)]).unwrap();
}

/// Folders that aren't Sightline's, under every name its own could have, stay
/// byte for byte as they are, through all that an install can go through.
#[test]
fn a_name_never_makes_a_folder_sightlines() {
    let mut s = Shop::new("names");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let broken = s.add("3.0.0", &package(&manifest("tool", "3.0.0"), &[]));
    broken["sha256"] = "0".repeat(64).into();
    let a = s.addons();
    let dir = a.root().join("tool");
    s.install("1.0.0").unwrap();
    for (what, base) in [
        ("part", a.root().join(".work/tool")),
        ("trash", a.trash_dir()),
    ] {
        let at = |n: u32| base.join(format!("{what}-1-2-{n}"));
        let put = |n: u32, file: &str, text: &str| {
            let file = at(n).join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        };
        fs::create_dir_all(at(1)).unwrap();
        put(2, "mine.txt", "mine");
        put(3, "content/deep/mine.txt", "mine");
        put(4, "package.zip", "mine");
        put(5, MARK, "{}");
        // The right marker, of another folder, for another add-on or purpose.
        mark(what, "tool", &at(6));
        fs::rename(at(6), at(7)).unwrap();
        mark("cache", "tool", &at(8));
        copy_all(&dir, &at(9).join("addon"));
        copy_all(&dir, &at(10));
        // (Whose an entry of the trash is only its marker says.)
        if what == "part" {
            mark(what, "other", &at(11));
        }
    }
    let theirs = || {
        (tree(&a.root().join(".work")), {
            let mut t = tree(&a.trash_dir());
            t.retain(|f, _| f.starts_with("trash-"));
            t
        })
    };
    let before = theirs();
    assert!(before.0.len() > 20 && before.1.len() > 20);
    let same = |when: &str| assert!(theirs() == before, "{when}");
    a.sweep();
    same("a start");
    assert!(s.install("3.0.0").is_err());
    same("a failed install");
    s.install("2.0.0").unwrap();
    same("an update");
    a.make_cache(&key()).unwrap();
    let r = a.remove(&key(), None, true, None).unwrap();
    assert_eq!(r.cache_stays, None);
    same("a removal");
    let trash = a.trash().unwrap();
    assert_eq!(trash.len(), 2);
    a.empty(&trash).unwrap();
    same("Empty");
    a.sweep();
    same("the start after");
    let rest: Vec<_> = s.tree().into_keys().collect();
    let own = |f: &String| f.starts_with(".work/") || f.starts_with(".trash/");
    assert!(rest.iter().all(own), "{rest:?}");
}

/// A new version whose files changed after they were checked isn't installed.
#[test]
fn a_package_that_changed_before_its_install_is_refused() {
    let mut s = Shop::new("refused");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let a = s.addons();
    for before in [false, true] {
        if before {
            s.install("1.0.0").unwrap();
        }
        let was = s.tree();
        let staged = s
            .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
            .unwrap();
        fs::write(part(&a).join("content/version.dll"), "x").unwrap();
        let e = format!("{:#}", staged.commit(&s.catalog()).unwrap_err());
        assert!(e.contains("version.dll was added"), "{e}");
        assert_eq!(s.tree(), was);
    }
}

/// A question, or a switch, is about the install it was shown for.
#[test]
fn an_answer_for_another_install_does_nothing() {
    let mut s = Shop::new("stamps");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let a = s.addons();
    let one = s.install("1.0.0").unwrap().installed.stamp;
    assert_eq!(a.stamp(&key()).as_ref(), Some(&one));
    let two = s.install("2.0.0").unwrap().installed.stamp;
    assert_ne!(one, two);
    let whole = s.tree();
    let e = a.remove(&key(), None, true, Some(&one)).unwrap_err();
    assert!(e.to_string().contains("Look again"), "{e:#}");
    let e = a.change_state(&key(), Some(&one), |s| s.on = false);
    assert!(e.unwrap_err().to_string().contains("Look again"));
    assert_eq!(s.tree(), whole);
    a.change_state(&key(), Some(&two), |s| s.on = false)
        .unwrap();
    // A damaged one's is told by the same look that found it damaged, so it
    // can't be another install's by then.
    fs::write(a.root().join("tool/installed.json"), "{}").unwrap();
    let found = a.scan().remove(0);
    s.install("2.0.0").unwrap();
    assert!(matches!(found.installed, Err(Problem::Changed { .. })));
    assert_eq!(found.stamp(), sha(b"{}"));
    assert!(a.remove(&key(), None, true, Some(found.stamp())).is_err());
    let now = a.scan().remove(0);
    assert_eq!(a.stamp(&key()).as_deref(), Some(now.stamp()));
    a.remove(&key(), None, true, Some(now.stamp())).unwrap();

    // The same version again and again is another install each time, also
    // for a program that is about to start.
    let c = s.catalog();
    let rules = Rules {
        sockets: &S,
        list: &|| Some(Arc::new(c.clone())),
    };
    let mut before: Vec<Installed> = Vec::new();
    for _ in 0..4 {
        let i = s.install("1.0.0").unwrap().installed;
        for old in &before {
            assert_eq!(old.manifest, i.manifest);
            assert_ne!(old.stamp, i.stamp);
            let e = rules.spawn(&a, old, false, |_| panic!("it would start"));
            assert!(e.unwrap_err().to_string().contains("replaced"));
        }
        before.push(i);
    }
}

/// The list as it is when the player says yes counts, not as it was when the
/// question came up.
#[test]
fn a_version_stopped_meanwhile_isnt_installed() {
    let mut s = Shop::new("meanwhile");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    s.stopped = json!([{"id": "tool", "reason": "It is harmful."}]);
    let e = staged.commit(&s.catalog()).unwrap_err();
    assert!(e.to_string().contains("It is harmful"), "{e:#}");
    assert!(s.tree().is_empty());
}

/// The list is asked at the last moment, not when the start was asked for;
/// and without one only a local copy starts.
#[test]
fn a_stop_counts_until_the_moment_of_the_start() {
    let mut s = Shop::new("late-stop");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let i = s.install("1.0.0").unwrap().installed;
    let a = s.addons();
    let list = std::sync::Mutex::new(Some(Arc::new(s.catalog())));
    let now = || list.lock().unwrap().clone();
    let rules = Rules {
        sockets: &S,
        list: &now,
    };
    let start = || {
        let r = rules.spawn(&a, &i, false, |_| anyhow::bail!("it would start"));
        r.unwrap_err().to_string()
    };
    assert_eq!(start(), "it would start");
    // It is stopped while the start waits for its turn.
    s.stopped = json!([{"id": "tool", "reason": "It is harmful."}]);
    let busy = a.brief(&key()).unwrap();
    std::thread::scope(|t| {
        let late = t.spawn(start);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!late.is_finished());
        *list.lock().unwrap() = Some(Arc::new(s.catalog()));
        // Only what a start makes for it; the one above made it already.
        fs::remove_dir_all(a.cache_dir(&key())).unwrap();
        drop(busy);
        let e = late.join().unwrap();
        assert!(e.contains("It is harmful"), "{e}");
    });
    assert!(
        !a.cache_dir(&key()).exists(),
        "nothing is made for it either"
    );
    // No list at all: nobody can tell, so it doesn't start.
    *list.lock().unwrap() = None;
    assert!(start().contains("without the list"), "{}", start());
    assert!(rules.ready(&a, &key()).is_err());
    let mine = s.dir.join("mine/tool");
    copy_all(&a.root().join("tool"), &mine);
    let a = Addons::new(s.dir.join("addons"), Some(mine));
    let key = Key::local("tool").unwrap();
    a.change_state(&key, None, |s| s.on = true).unwrap();
    rules.ready(&a, &key).unwrap();
}

/// A choice is for one install: no other ever finds it.
#[test]
fn a_switch_doesnt_outlive_the_install_it_was_for() {
    let mut s = Shop::new("grants");
    for (v, asks) in [
        ("1.0.0", json!(["move"])),
        ("2.0.0", json!([])),
        ("3.0.0", json!(["move"])),
    ] {
        let mut m = manifest("tool", v);
        m["uses"] = json!({"setup": 1, "live": 2});
        m["live"] = json!({ "asks": asks });
        let r = s.add(v, &package(&m, &[]));
        r["uses"] = json!({"setup": 1, "live": 2});
        r["asks"] = asks;
    }
    let a = s.addons();
    let allow = |s: &mut State| s.allowed = ["move".to_owned()].into();
    let none = || a.state(&key()).allowed.is_empty();
    s.install("1.0.0").unwrap();
    a.change_state(&key(), None, allow).unwrap();
    s.install("2.0.0").unwrap();
    assert!(none(), "it doesn't ask for it");
    a.change_state(&key(), None, allow).unwrap(); // However that came to be.
    s.install("3.0.0").unwrap();
    assert!(none(), "the version before didn't ask for it");
    // The same, and the version in between was damaged.
    s.install("2.0.0").unwrap();
    a.change_state(&key(), None, allow).unwrap();
    fs::remove_file(a.root().join("tool/lib/a.txt")).unwrap();
    s.install("3.0.0").unwrap();
    assert!(none());
    // A repair keeps them, unless nothing says what they were for.
    a.change_state(&key(), None, allow).unwrap();
    fs::remove_file(a.root().join("tool/lib/a.txt")).unwrap();
    s.install("3.0.0").unwrap();
    assert!(!none());
    fs::write(a.root().join("tool/installed.json"), "{}").unwrap();
    assert!(none() && !a.state(&key()).on, "a damaged one has none");
    s.install("3.0.0").unwrap();
    assert!(none() && a.state(&key()).on);
    // Its folder was deleted by hand, its switches weren't.
    a.change_state(&key(), None, allow).unwrap();
    fs::remove_dir_all(a.root().join("tool")).unwrap();
    assert!(
        a.change_state(&key(), None, allow).is_err(),
        "nothing to switch"
    );
    s.install("3.0.0").unwrap();
    assert!(none());
}

/// The question's package is compared with what the list has now.
#[test]
fn a_package_is_another_if_the_list_says_anything_else() {
    let mut s = Shop::new("same");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let of = |s: &Shop, change: fn(&mut Catalog)| {
        let mut c = s.catalog();
        change(&mut c);
        Package::listed(&c, &c.addons[0], &c.addons[0].versions[0]).unwrap()
    };
    let shown = of(&s, |_| {});
    assert_eq!(of(&s, |_| {}), shown);
    let changes: [fn(&mut Catalog); 6] = [
        |c| c.addons[0].publisher = "Else".into(),
        |c| c.addons[0].name = "Else".into(),
        |c| c.addons[0].versions[0].sha256 = "a".repeat(64),
        |c| c.addons[0].versions[0].size += 1,
        |c| c.addons[0].versions[0].package = "else.zip".into(),
        |c| {
            let live = ("live".to_owned(), 2);
            c.addons[0].versions[0].uses.extend([live]);
        },
    ];
    for change in changes {
        assert_ne!(of(&s, change), shown);
    }
}

#[test]
fn switched_off_it_doesnt_start_also_not_a_moment_later() {
    let mut s = Shop::new("off");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let i = s.install("1.0.0").unwrap().installed;
    let a = s.addons();
    let c = s.catalog();
    let rules = Rules {
        sockets: &S,
        list: &|| Some(Arc::new(c.clone())),
    };
    let i = rules.ready(&a, &i.key).unwrap();
    // The other Sightline's page.
    s.addons()
        .change_state(&key(), None, |s| s.on = false)
        .unwrap();
    let e = crate::setup::list(&a, &i, &rules).unwrap_err();
    assert!(e.to_string().contains("switched off"), "{e:#}");
}

/// The answer of a setup that runs is saved for the install it is about.
#[test]
fn setup_at_work_keeps_an_update_and_a_removal_waiting() {
    let mut s = Shop::new("turns");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.install("1.0.0").unwrap();
    let a = s.addons();
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let turn = a.setup_turn(&key()).unwrap();
    waits_for(turn, || drop(staged.commit(&s.catalog()).unwrap()));
    let turn = a.setup_turn(&key()).unwrap();
    waits_for(turn, || drop(a.remove(&key(), None, true, None).unwrap()));
    assert_eq!(a.scan(), []);
}

/// And a setup waits for whoever has the turn.
#[test]
fn a_setup_waits_for_its_turn() {
    let mut s = Shop::new("setup-turn");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let i = s.install("1.0.0").unwrap().installed;
    let a = s.addons();
    let c = s.catalog();
    let rules = Rules {
        sockets: &S,
        list: &|| Some(Arc::new(c.clone())),
    };
    for act in [false, true] {
        let turn = a.setup_turn(&key()).unwrap();
        // (It isn't a real program, so then it fails.)
        waits_for(turn, || {
            let r = if act {
                crate::setup::act(&a, &i, &rules, "row")
            } else {
                crate::setup::list(&a, &i, &rules)
            };
            assert!(r.is_err());
        });
    }
}

/// `work` doesn't finish before `held` is let go.
fn waits_for<T>(held: T, work: impl FnOnce() + Send) {
    std::thread::scope(|t| {
        let done = t.spawn(work);
        std::thread::sleep(std::time::Duration::from_millis(1000));
        assert!(!done.is_finished());
        drop(held);
        done.join().unwrap();
    });
}

/// Between a start's check and the start itself nobody swaps the program:
/// whoever comes second waits, and looks again.
#[test]
fn a_start_and_a_swap_wait_for_each_other() {
    let mut s = Shop::new("start");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let one = s.install("1.0.0").unwrap().installed;
    let a = s.addons();
    let c = s.catalog();
    let rules = Rules {
        sockets: &S,
        list: &|| Some(Arc::new(c.clone())),
    };
    // A start waits for the swap, then sees that it is another program now.
    let staged = s
        .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let swapping = a.brief(&key()).unwrap();
    std::thread::scope(|t| {
        let start = t.spawn(|| rules.spawn(&a, &one, false, |_| panic!("it would start")));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!start.is_finished());
        // What the swap does with the lock held.
        let dir = a.root().join("tool");
        fs::rename(&dir, s.dir.join("one")).unwrap();
        fs::rename(s.dir.join("one"), &dir).unwrap();
        fs::write(dir.join("tool.exe"), "swapped").unwrap();
        drop(swapping);
        let e = start.join().unwrap().unwrap_err().to_string();
        assert!(e.contains("changed since"), "{e}");
    });
    staged.commit(&s.catalog()).unwrap();
    let e = rules
        .spawn(&a, &one, false, |_| panic!("it would start"))
        .unwrap_err();
    assert!(e.to_string().contains("replaced"), "{e:#}");
    // A swap waits for a start.
    let two = a.check(&key()).unwrap();
    let staged = s
        .stage("1.0.0", &AtomicBool::new(false), &mut |_, _| {})
        .unwrap();
    let (at_it, starting) = std::sync::mpsc::channel();
    let same = s.addons();
    std::thread::scope(|t| {
        let start = t.spawn(|| {
            rules.spawn(&a, &two, false, move |_| {
                at_it.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(300));
                // Still there, a moment before it is started.
                let now = same.check(&key()).unwrap();
                anyhow::bail!("version {}", now.manifest.version)
            })
        });
        starting.recv().unwrap();
        staged.commit(&s.catalog()).unwrap();
        let e = start.join().unwrap().unwrap_err();
        assert_eq!(e.to_string(), "version 2.0.0");
    });
    assert_eq!(a.check(&key()).unwrap().manifest, one.manifest);
}

#[test]
fn two_sightlines_never_undo_each_others_switches() {
    let mut s = Shop::new("switches");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.install("1.0.0").unwrap();
    std::thread::scope(|t| {
        for i in 0..8 {
            let a = s.addons();
            t.spawn(move || {
                for n in 0..10 {
                    let name = format!("{i}-{n}");
                    a.change_state(&key(), None, |s| {
                        s.allowed.insert(name);
                    })
                    .unwrap();
                }
            });
        }
    });
    assert_eq!(s.addons().state(&key()).allowed.len(), 80);
}

#[test]
fn a_folder_sightline_didnt_make_is_left_alone() {
    let mut s = Shop::new("foreign");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    let mine = s.dir.join("addons/tool");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("notes.txt"), "mine").unwrap();
    let before = s.tree();
    assert!(
        s.install("1.0.0")
            .unwrap_err()
            .to_string()
            .contains("wasn't made by Sightline")
    );
    assert!(s.addons().remove(&key(), None, true, None).is_err());
    assert_eq!(s.tree(), before);

    // A program somebody copied there by hand, under the name of an add-on
    // that isn't on the list, beside one that is installed.
    fs::remove_dir_all(&mine).unwrap();
    let copy = s.dir.join("addons/some-other");
    fs::create_dir_all(&copy).unwrap();
    fs::write(copy.join("some-other.exe"), "x").unwrap();
    let before = tree(&copy);
    let a = s.addons();
    let other = Key::listed("some-other").unwrap();
    s.install("1.0.0").unwrap();
    for removed in [false, true] {
        a.sweep();
        let shown: Vec<_> = a.scan().into_iter().map(|f| f.key).collect();
        assert_eq!(shown.contains(&key()), !removed);
        assert!(!shown.contains(&other), "it isn't shown");
        assert_eq!(a.check(&other), Err(Problem::Missing));
        assert_eq!(a.in_the_way(&other), Some(copy.clone()));
        assert!(a.remove(&other, None, true, None).is_err());
        if !removed {
            a.remove(&key(), None, true, None).unwrap();
        }
        assert_eq!(tree(&copy), before);
    }
}

/// The address passed to somebody else: their files don't become an update.
#[test]
fn an_update_comes_from_the_same_repository_or_not_at_all() {
    let mut s = Shop::new("number");
    s.add("1.0.0", b"the list isn't empty");
    let web = StandIn(s.dir.join("github"));
    let a = s.addons();
    let repo = Repo::from_link("https://github.com/Some/d").unwrap();
    let key = Key::github(&repo);
    let number = |n: u64| {
        let about = json!({"id": n, "full_name": "Some/d"});
        let file = s.dir.join("github/Some/d/repository.json");
        fs::write(file, about.to_string()).unwrap();
    };
    let stage = |version: &str| {
        let l = latest(&web, &repo).unwrap();
        assert_eq!(l.version.to_string(), version);
        let c = s.catalog();
        let no = AtomicBool::new(false);
        a.stage(&Package::linked(&l), &c, &S, &web, &no, &mut |_, _| {})
    };
    publish(&s, "Some/d", "1.0.0", &manifest("one", "1.0.0"));
    number(5);
    stage("1.0.0").unwrap().commit(&s.catalog()).unwrap();
    // The same id and publisher, from another repository.
    publish(&s, "Some/d", "2.0.0", &manifest("one", "2.0.0"));
    number(6);
    let before = s.tree();
    let refused = |r: Result<()>| {
        let e = r.unwrap_err().to_string();
        assert!(e.contains("isn't the repository"), "{e}");
        assert_eq!(s.tree(), before);
    };
    refused(stage("2.0.0").map(drop));
    refused(a.same_repository(&key, Some(6)));
    refused(a.same_repository(&key, None));
    // A repair is no way around it: the switches know the number too.
    let record = a.root().join("gh-some.d/installed.json");
    let good = fs::read(&record).unwrap();
    fs::write(&record, "{}").unwrap();
    assert!(stage("2.0.0").is_err());
    number(5);
    drop(stage("2.0.0").unwrap());
    // One that was installed without its number.
    let mut old: Value = serde_json::from_slice(&good).unwrap();
    old.as_object_mut().unwrap().remove("repository").unwrap();
    fs::write(&record, old.to_string()).unwrap();
    assert!(stage("2.0.0").is_err());
    fs::write(&record, good).unwrap();

    // It passes between the two looks.
    let staged = stage("2.0.0").unwrap();
    let mut other: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    other["repository"] = 9.into();
    let mine = fs::read(&record).unwrap();
    fs::write(&record, other.to_string()).unwrap();
    assert!(staged.commit(&s.catalog()).is_err());
    fs::write(&record, mine).unwrap();
    let done = stage("2.0.0").unwrap().commit(&s.catalog()).unwrap();
    assert_eq!(done.installed.manifest.version.to_string(), "2.0.0");
    // Removed and added again, it is the new one's.
    a.remove(&key, None, false, None).unwrap();
    number(6);
    stage("2.0.0").unwrap().commit(&s.catalog()).unwrap();
}

/// The record couldn't be read when the update was made ready, and is
/// another add-on's by the time it is put in place.
#[test]
fn an_update_looks_again_whose_place_it_takes() {
    let mut s = Shop::new("again");
    s.add("1.0.0", b"the list isn't empty");
    let web = StandIn(s.dir.join("github"));
    let a = s.addons();
    let repo = Repo::from_link("https://github.com/Some/d").unwrap();
    let stage = |id: &str| {
        publish(&s, "Some/d", "1.0.0", &manifest(id, "1.0.0"));
        let l = latest(&web, &repo).unwrap();
        let c = s.catalog();
        let no = AtomicBool::new(false);
        a.stage(&Package::linked(&l), &c, &S, &web, &no, &mut |_, _| {})
    };
    stage("one").unwrap().commit(&s.catalog()).unwrap();
    let dir = a.root().join("gh-some.d");
    // Its record is damaged, but its switches still tell which add-on it is.
    let good = fs::read(dir.join("installed.json")).unwrap();
    fs::write(dir.join("installed.json"), "{}").unwrap();
    let before = s.tree();
    let e = stage("two").unwrap_err();
    assert!(e.to_string().contains("another add-on"), "{e:#}");
    assert_eq!(s.tree(), before);
    // And its manifest which version, if it is that add-on's.
    let version = || match a.check(&Key::github(&repo)) {
        Err(Problem::Changed { version, .. }) => version,
        r => panic!("{r:?}"),
    };
    assert_eq!(version(), Some(crate::Version([1, 0, 0])));
    let whole = fs::read(dir.join("addon.json")).unwrap();
    for other in [manifest("two", "9.0.0").to_string(), "{}".into()] {
        fs::write(dir.join("addon.json"), other).unwrap();
        assert_eq!(version(), None);
    }
    fs::write(dir.join("addon.json"), whole).unwrap();
    fs::write(dir.join("installed.json"), good).unwrap();
    // It comes back between the two looks.
    fs::rename(&dir, s.dir.join("away")).unwrap();
    let staged = stage("two").unwrap();
    fs::rename(s.dir.join("away"), &dir).unwrap();
    let e = staged.commit(&s.catalog()).unwrap_err();
    assert!(e.to_string().contains("another add-on"), "{e:#}");
    let now = a.check(&Key::github(&repo)).unwrap();
    assert_eq!(now.manifest.id, "one");
}

/// A file under the name of an add-on's switches that Sightline didn't write
/// is neither written over nor deleted, and gives no right to a folder.
#[test]
fn a_file_that_isnt_sightlines_switches_is_left_alone() {
    let mut s = Shop::new("not-switches");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.add("2.0.0", &package(&manifest("tool", "2.0.0"), &[]));
    let a = s.addons();
    let file = a.root().join(".state/tool.json");
    let words = |e: anyhow::Error| {
        let e = format!("{e:#}");
        assert!(e.contains("Move it away") && e.contains("tool.json"), "{e}");
    };
    for theirs in ["{}", "my notes", r#"{"id": "tool", "chosen": {}}"#] {
        // Nothing is installed.
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, theirs).unwrap();
        words(s.install("1.0.0").unwrap_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), theirs);
        assert!(!a.root().join("tool").exists());
        // Somebody's folder with a file of that name in it.
        fs::create_dir(a.root().join("tool")).unwrap();
        fs::write(a.root().join("tool").join("installed.json"), "{}").unwrap();
        let before = s.tree();
        assert!(a.scan().is_empty(), "it isn't shown as installed");
        assert_eq!(a.in_the_way(&key()), Some(a.root().join("tool")));
        assert!(s.install("1.0.0").is_err());
        assert!(a.remove(&key(), None, true, None).is_err());
        assert_eq!(s.tree(), before);
        fs::remove_dir_all(a.root().join("tool")).unwrap();
        // It got there after an install.
        fs::remove_file(&file).unwrap();
        s.install("1.0.0").unwrap();
        fs::write(&file, theirs).unwrap();
        let before = s.tree();
        assert!(!a.state(&key()).on);
        words(a.change_state(&key(), None, |s| s.on = true).unwrap_err());
        words(a.remove(&key(), None, true, None).unwrap_err());
        words(s.install("2.0.0").unwrap_err());
        // Before anything is downloaded.
        let mut got = |_, _| panic!("a download began");
        words(
            s.stage("2.0.0", &AtomicBool::new(false), &mut got)
                .err()
                .unwrap(),
        );
        a.forget(&key());
        assert_eq!(s.tree(), before);
        // Moved away, all of it works again.
        fs::remove_file(&file).unwrap();
        a.change_state(&key(), None, |s| s.on = true).unwrap();
        a.remove(&key(), None, true, None).unwrap();
        assert!(!file.exists());
    }
}

/// Puts a release into the shop's stand-in for GitHub.
fn publish(s: &Shop, repo: &str, version: &str, m: &Value) {
    let bytes = package(m, &[]);
    let dir = s.dir.join("github").join(repo);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("x.sightline-addon.zip"), &bytes).unwrap();
    let page = format!("https://github.com/{repo}/releases");
    let api = json!({"tag_name": format!("v{version}"), "html_url": format!("{page}/tag/v{version}"), "body": "Notes",
        "assets": [{"name": "x.sightline-addon.zip", "size": bytes.len(), "digest": format!("sha256:{}", sha(&bytes)),
                    "browser_download_url": format!("{page}/download/v{version}/x.sightline-addon.zip")}]});
    fs::write(dir.join("latest.json"), api.to_string()).unwrap();
}

#[test]
fn a_linked_add_on_cant_take_a_listed_ones_place() {
    let mut s = Shop::new("linked");
    s.add("1.0.0", &package(&manifest("tool", "1.0.0"), &[]));
    s.install("1.0.0").unwrap();
    let a = s.addons();
    let web = StandIn(s.dir.join("github"));
    let link = |s: &Shop, name: &str| {
        let l = latest(
            &web,
            &Repo::from_link(&format!("https://github.com/Some/{name}")).unwrap(),
        )?;
        a.stage(
            &Package::linked(&l),
            &s.catalog(),
            &S,
            &web,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
    };
    let before = s.tree();
    // By id, and by a name that looks the same.
    publish(&s, "Some/a", "3.0.0", &manifest("tool", "3.0.0"));
    let mut m = manifest("elsewhere", "3.0.0");
    m["name"] = "NAME-of Tool".into();
    publish(&s, "Some/b", "3.0.0", &m);
    // A tag that doesn't tell the version inside.
    publish(&s, "Some/c", "3.0.0", &manifest("elsewhere", "2.0.0"));
    for repo in ["a", "b", "c", "missing"] {
        let e = link(&s, repo).unwrap_err();
        assert_eq!(s.tree(), before, "{repo}: {e:#}");
    }
    // An honest one lives beside it under its repository.
    publish(&s, "Some/d", "3.0.0", &manifest("elsewhere", "3.0.0"));
    let done = link(&s, "d").unwrap().commit(&s.catalog()).unwrap();
    assert_eq!(done.installed.key.as_str(), "gh-some.d");
    assert_eq!(done.installed.repo().unwrap().to_string(), "Some/d");
    assert_eq!(a.scan().len(), 2);
    // The same repository can't hand its place to another add-on.
    publish(&s, "Some/d", "4.0.0", &manifest("other", "4.0.0"));
    let before = s.tree();
    let e = link(&s, "d").unwrap_err();
    assert!(e.to_string().contains("another add-on"), "{e:#}");
    assert_eq!(s.tree(), before);
    publish(&s, "Some/d", "3.0.0", &manifest("elsewhere", "3.0.0"));
    // Without its record it is still a linked one.
    let record = a.root().join("gh-some.d/installed.json");
    let good = fs::read(&record).unwrap();
    fs::write(&record, "{}").unwrap();
    assert!(matches!(
        a.check(&done.installed.key),
        Err(Problem::Changed { origin, id: Some(id), .. }) if matches!(&*origin, Origin::Github(r) if r.to_string() == "some/d") && id == "elsewhere"
    ));
    fs::write(&record, good).unwrap();
    // Its record can't be turned into a listed one's by moving the folder.
    fs::rename(a.root().join("gh-some.d"), a.root().join("elsewhere")).unwrap();
    let moved = Key::listed("elsewhere").unwrap();
    assert_eq!(a.check(&moved), Err(Problem::Missing));
    assert!(!a.scan().iter().any(|f| f.key == moved));
    fs::rename(a.root().join("elsewhere"), a.root().join("gh-some.d")).unwrap();
    // Stopped by its repository, it doesn't start again.
    s.stopped = json!([{"repository": "some/D", "reason": "It steals."}]);
    let c = s.catalog();
    let e = Rules {
        sockets: &S,
        list: &|| Some(Arc::new(c.clone())),
    }
    .ready(&a, &done.installed.key)
    .unwrap_err();
    assert!(e.to_string().contains("It steals."));
    assert!(link(&s, "d").is_err(), "nor is it installed again");
}

#[test]
fn a_local_copy_is_used_as_it_is_and_never_deleted() {
    let s = Shop::new("local");
    let mine = s.dir.join("mine/tool");
    fs::create_dir_all(&mine).unwrap();
    fs::write(
        mine.join("addon.json"),
        manifest("tool", "1.0.0").to_string(),
    )
    .unwrap();
    fs::write(mine.join("tool.exe"), "x").unwrap();
    fs::create_dir_all(s.dir.join("mine/broken")).unwrap();
    fs::write(s.dir.join("mine/broken/addon.json"), "{").unwrap();
    for local in ["mine", "mine/tool"] {
        let a = Addons::new(s.dir.join("addons"), Some(s.dir.join(local)));
        let found = a.scan();
        assert_eq!(found.len(), 1, "{local}");
        assert_eq!(found[0].key.as_str(), "local-tool");
        fs::write(mine.join("new.txt"), "x").unwrap();
        assert!(
            a.check(&found[0].key).is_ok(),
            "its maker changes it all the time"
        );
        assert!(a.remove(&found[0].key, None, true, None).is_err());
        assert_eq!(a.bad_local().len(), usize::from(local == "mine"));
    }
    assert!(mine.join("addon.json").exists());
}
