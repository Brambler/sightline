//! Who may connect: every way in and out of the list.

use std::fs::{self, File};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::catalog::Catalog;
use crate::install::Addons;
use crate::install_tests::{S, Shop, key, package};
use crate::key::Key;
use crate::live::{Live, LiveList, LiveProgram};
use crate::testing::{TestDir, manifest};

static SOCKETS: crate::Sockets = S;

fn live(version: &str) -> Value {
    let mut m = manifest("tool", version);
    m["uses"] = json!({"live": 2});
    m["live"] = json!({"asks": ["move", "names"]});
    m
}

struct Desk {
    shop: Shop,
    a: Addons,
    list: LiveList,
    catalog: Arc<Mutex<Option<Arc<Catalog>>>>,
}

impl Desk {
    /// A shop with these versions, the first one installed and checked.
    fn new(name: &str, versions: &[&str]) -> Desk {
        let mut shop = Shop::new(&format!("live-{name}"));
        for v in versions {
            let one = shop.add(v, &package(&live(v), &[]));
            one["uses"] = json!({"live": 2});
            one["asks"] = json!(["move", "names"]);
        }
        shop.install(versions[0]).unwrap();
        let catalog = Arc::new(Mutex::new(Some(Arc::new(shop.catalog()))));
        let (a, asked) = (shop.addons(), catalog.clone());
        let list = LiveList::new(
            a.clone(),
            &SOCKETS,
            Box::new(move || asked.lock().unwrap().clone()),
        );
        let d = Desk {
            shop,
            a,
            list,
            catalog,
        };
        d.check();
        d
    }

    fn check(&self) {
        self.list.check_all();
    }

    fn stop(&mut self, versions: &[&str]) {
        self.shop.stopped = json!([{"id": "tool", "versions": versions, "reason": "Bad."}]);
        *self.catalog.lock().unwrap() = Some(Arc::new(self.shop.catalog()));
    }

    #[track_caller]
    fn one(&self) -> LiveProgram {
        let l = self.list.fresh().unwrap();
        assert!(l.unchecked.is_empty(), "{l:?}");
        assert_eq!(l.programs.len(), 1, "{l:?}");
        l.programs[0].clone()
    }

    #[track_caller]
    fn nobody(&self) {
        assert_eq!(*self.list.fresh().unwrap(), Live::default());
    }

    #[track_caller]
    fn unchecked(&self) {
        let l = self.list.fresh().unwrap();
        assert!(l.programs.is_empty(), "{l:?}");
        assert_eq!(l.unchecked, [self.a.root().join("tool/tool.exe")]);
    }

    fn state(&self) -> Value {
        serde_json::from_slice(&fs::read(self.state_file()).unwrap()).unwrap()
    }

    fn state_file(&self) -> std::path::PathBuf {
        self.a.root().join(".state/tool.json")
    }

    /// Changes `since` of the one install in the switches.
    fn set_since(&self, to: Option<u64>) {
        let mut s = self.state();
        let chosen = s["chosen"].as_object_mut().unwrap();
        let c = chosen.values_mut().next().unwrap().as_object_mut().unwrap();
        match to {
            Some(ms) => c.insert("since".into(), ms.into()),
            None => c.remove("since"),
        };
        fs::write(self.state_file(), s.to_string()).unwrap();
    }
}

/// As Windows does with a program that runs: nobody can open it for writing.
fn running(file: &std::path::Path) -> File {
    use std::os::windows::fs::OpenOptionsExt;
    File::options().read(true).share_mode(1).open(file).unwrap()
}

fn unix(t: SystemTime) -> u64 {
    let d = t.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    u64::try_from(d.as_millis()).unwrap()
}

#[test]
fn in_the_list_only_while_it_may() {
    let before = SystemTime::now();
    let mut d = Desk::new("may", &["1.0.0"]);
    let p = d.one();
    assert_eq!(p.name, "Name of tool");
    assert_eq!(p.program, d.a.root().join("tool/tool.exe"));
    let i = d.a.check(&key()).unwrap();
    let bytes = fs::read(&p.program).unwrap();
    assert_eq!((p.size, &p.sha256), (bytes.len() as u64, &i.program_sha256));
    assert_eq!(p.install, i.stamp[..32]);
    assert!(p.since >= before && p.since <= SystemTime::now() + Duration::from_millis(1));
    // Only looking, at first.
    assert!(!p.may_move && !p.may_edit && !p.may_names && !p.old_runs);

    // A switch counts at once, without another look at the disk. One that
    // it doesn't ask for never does.
    for ask in ["move", "edit"] {
        d.list
            .change(&key(), Some(&i.stamp), |s| {
                s.allowed.insert(ask.into());
            })
            .unwrap();
    }
    let now = d.list.now();
    assert!(now.programs[0].may_move && !now.programs[0].may_edit && !now.programs[0].may_names);
    assert_eq!(now.programs[0].since, p.since, "a switch isn't an install");

    // Switched off, and on again: its folder is looked at first.
    d.list.change(&key(), None, |s| s.on = false).unwrap();
    assert_eq!(*d.list.now(), Live::default());
    d.nobody();
    d.list.change(&key(), None, |s| s.on = true).unwrap();
    d.unchecked();
    assert!(d.list.wants_check());
    d.check();
    assert!(!d.list.wants_check() && d.one().may_move);

    // Without a list nobody can tell whether it was stopped.
    let kept = d.catalog.lock().unwrap().take();
    d.nobody();
    *d.catalog.lock().unwrap() = kept;
    d.one();
    d.stop(&["1.0.0"]);
    d.nobody();
    d.stop(&[]);
    d.nobody();
}

#[test]
fn a_changed_folder_is_out_and_isnt_checked_again_and_again() {
    let d = Desk::new("changed", &["1.0.0"]);
    fs::write(d.a.root().join("tool/version.dll"), "x").unwrap();
    d.check();
    d.nobody();
    assert!(!d.list.wants_check());
    fs::remove_file(d.a.root().join("tool/version.dll")).unwrap();
    d.check();
    d.one();
    // Its record or its switches aren't Sightline's any more.
    for file in [d.a.root().join("tool/installed.json"), d.state_file()] {
        let good = fs::read(&file).unwrap();
        fs::write(&file, "{}").unwrap();
        d.nobody();
        fs::write(&file, good).unwrap();
        d.one();
    }
    // They can't be read right now: that says nothing.
    use std::os::windows::fs::OpenOptionsExt;
    let mut alone = File::options();
    let held = alone.read(true).share_mode(0).open(d.state_file()).unwrap();
    d.unchecked();
    drop(held);
    d.one();
}

/// At each step of an update and a removal, by this Sightline and by another.
#[test]
fn never_in_the_list_while_somebody_works_on_it() {
    let d = Desk::new("work", &["1.0.0", "2.0.0", "3.0.0"]);
    let old = d.one();
    d.list
        .change(&key(), None, |s| {
            s.allowed.insert("names".into());
        })
        .unwrap();
    // Another Sightline: only its lock tells.
    let staged = d
        .shop
        .stage("2.0.0", &AtomicBool::new(false), &mut |_, _| d.unchecked())
        .unwrap();
    d.unchecked();
    // One that is given up leaves all as it was.
    drop(staged);
    assert_eq!(d.one().install, old.install);

    let before = SystemTime::now();
    d.shop.install("2.0.0").unwrap();
    // This Sightline hasn't checked that one.
    d.unchecked();
    assert!(d.list.wants_check());
    d.check();
    let new = d.one();
    assert!(new.install != old.install && new.sha256 != old.sha256);
    assert!(new.since >= before && new.since > old.since);
    assert!(new.may_names && !new.may_move, "the switches carry over");

    // This Sightline: out before anything is touched, also in memory.
    let work = d.list.working(&key());
    assert!(d.list.now().programs.is_empty());
    d.shop.install("3.0.0").unwrap();
    d.unchecked();
    d.check();
    d.unchecked();
    drop(work);
    assert_eq!(d.list.now().programs.len(), 1);

    let last = d.one();
    let work = d.list.working(&key());
    d.a.remove(&key(), None, true, None).unwrap();
    drop(work);
    assert_eq!(*d.list.now(), Live::default());
    d.nobody();
    // The same version again is another install, with nothing allowed.
    d.shop.install("3.0.0").unwrap();
    d.unchecked();
    d.check();
    let again = d.one();
    assert!(again.install != last.install && !again.may_names);
}

#[test]
fn a_look_doesnt_stop_an_install() {
    let d = Desk::new("looks", &["1.0.0", "2.0.0"]);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    d.list.fresh().unwrap();
                }
            });
        }
        for v in ["2.0.0", "1.0.0", "2.0.0", "1.0.0", "2.0.0"] {
            let r = d.shop.install(v);
            if r.is_err() {
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            r.unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

/// A file that can't be opened just now says nothing about the add-on.
#[test]
fn what_cant_be_read_is_tried_again_after_a_pause() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = Desk::new("unread", &["1.0.0"]);
    for file in ["tool.exe", "installed.json"] {
        let file = d.a.root().join("tool").join(file);
        let held = File::options().read(true).share_mode(0).open(file).unwrap();
        d.check();
        d.unchecked();
        assert!(!d.list.wants_check(), "not again and again");
        drop(held);
        d.list.check_waiting(false);
        d.unchecked();
        // The window got the focus.
        d.list.check_waiting(true);
        d.one();
        assert!(!d.list.wants_check());
    }
}

/// `addon.json` is fine, but there is no program: it is listed as there, and
/// no check can find it.
#[test]
fn a_local_copy_without_a_program_doesnt_ask_for_check_after_check() {
    let dir = TestDir::new("live-no-program");
    let mine = dir.join("mine");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("addon.json"), live("1.0.0").to_string()).unwrap();
    let a = Addons::new(dir.join("addons"), Some(mine.clone()));
    let list = LiveList::new(a.clone(), &SOCKETS, Box::new(|| None));
    let on = |s: &mut crate::State| s.on = true;
    list.change(&Key::local("tool").unwrap(), None, on).unwrap();
    assert!(list.wants_check());
    for all in [true, false] {
        if all {
            list.check_all();
        } else {
            list.check_waiting(true);
        }
        assert!(!list.wants_check());
        let now = list.fresh().unwrap();
        assert!(now.programs.is_empty() && now.unchecked.len() == 1);
        assert!(!list.wants_check());
    }
    // It is built.
    fs::write(mine.join("tool.exe"), "one").unwrap();
    list.check_waiting(true);
    assert_eq!(list.now().programs.len(), 1);
}

#[test]
fn a_look_never_holds_an_add_on_for_long() {
    let d = Desk::new("short", &["1.0.0", "2.0.0"]);
    d.one();
    d.set_since(None);
    let busy = d.a.brief(&key()).unwrap();
    let began = std::time::Instant::now();
    d.unchecked();
    // An install waits 2 s for a look.
    assert!(began.elapsed() < Duration::from_secs(1));
    assert!(d.list.problems().is_empty());
    drop(busy);
    d.one();
}

/// A long check that began earlier says nothing against a newer one.
#[test]
fn an_older_check_changes_nothing() {
    let d = Desk::new("order", &["1.0.0"]);
    let seen = |d: &Desk| [(key(), d.a.check(&key()))].into();
    let extra = d.a.root().join("tool/version.dll");
    // It was good when the older one looked.
    let (older, good) = (d.list.begin(), seen(&d));
    fs::write(&extra, "x").unwrap();
    d.check();
    d.nobody();
    d.list.store(&mut d.list.known(), older, good);
    d.nobody();
    // It wasn't when the older one looked.
    let (older, bad) = (d.list.begin(), seen(&d));
    fs::remove_file(&extra).unwrap();
    d.check();
    d.one();
    d.list.store(&mut d.list.known(), older, bad);
    d.one();
    // It began before the add-on was switched on again.
    let (older, good) = (d.list.begin(), seen(&d));
    for on in [false, true] {
        d.list.change(&key(), None, |s| s.on = on).unwrap();
    }
    d.list.store(&mut d.list.known(), older, good);
    d.unchecked();
    assert!(d.list.wants_check());
    d.list.check_waiting(false);
    d.one();
}

#[test]
fn since_is_set_once_when_it_is_missing_or_in_the_future() {
    let d = Desk::new("since", &["1.0.0"]);
    let first = d.one().since;
    for wrong in [
        None,
        Some(unix(SystemTime::now()) + 3_600_000),
        Some(u64::MAX),
    ] {
        d.set_since(wrong);
        let before = SystemTime::now();
        let now = d.one().since;
        assert!(now >= before && now > first, "{wrong:?}");
        assert!(now <= SystemTime::now() + Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(d.one().since, now, "once, and saved");
    }
    // It can't be saved: not in the list, and the page can say why.
    d.set_since(None);
    let mut p = fs::metadata(d.state_file()).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(d.state_file(), p.clone()).unwrap();
    let held = running(&d.state_file());
    d.nobody();
    assert!(d.list.problems()[&key()].contains("can't connect"));
    drop(held);
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    fs::set_permissions(d.state_file(), p).unwrap();
    d.one();
    assert!(d.list.problems().is_empty());
}

#[test]
fn a_switch_and_a_look_never_undo_each_other() {
    let d = Desk::new("turns", &["1.0.0"]);
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                d.list.fresh().unwrap();
            }
        });
        for n in 0..60 {
            let on = n % 2 == 0;
            let r = d.list.change(&key(), None, |s| {
                if on {
                    s.allowed.insert("move".into());
                } else {
                    s.allowed.remove("move");
                }
            });
            let ok = (0..20).all(|_| d.list.now().programs.iter().all(|p| p.may_move == on));
            if r.is_err() || !ok {
                done.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            r.unwrap();
            assert!(ok, "round {n}");
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

#[test]
fn a_withdrawn_copy_that_still_runs_keeps_everybody_out() {
    let mut d = Desk::new("withdrawn", &["1.0.0", "2.0.0", "3.0.0"]);
    let old = running(&d.a.root().join("tool/tool.exe"));
    // (A folder with an open file can't be moved; a running program's can.)
    drop(old);
    d.shop.install("2.0.0").unwrap();
    let bin = d.a.trash().unwrap().remove(0).dir;
    let program = bin.join("addon/tool.exe");
    d.check();
    let old = running(&program);
    assert!(!d.one().old_runs, "an old copy, but not a withdrawn one");
    d.stop(&["1.0.0"]);
    assert!(d.one().old_runs);
    // The clock has no say in it.
    d.set_since(Some(1));
    assert!(d.one().old_runs);

    // After another update it is still the older one that counts.
    d.shop.install("3.0.0").unwrap();
    d.check();
    assert!(d.one().old_runs);
    // Also after a removal and a new install.
    d.a.remove(&key(), None, true, None).unwrap();
    d.shop.install("3.0.0").unwrap();
    d.check();
    assert!(d.one().old_runs);
    // Nothing says any more which version it was.
    let record = bin.join("addon/installed.json");
    let good = fs::read(&record).unwrap();
    fs::write(&record, "{}").unwrap();
    d.stop(&["0.1.0"]);
    assert!(d.one().old_runs);
    fs::write(&record, good).unwrap();
    assert!(!d.one().old_runs);
    d.stop(&["1.0.0"]);
    assert!(d.one().old_runs);
    drop(old);
    assert!(!d.one().old_runs);
    // A program that can't be opened for another reason counts as running.
    let mut p = fs::metadata(&program).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&program, p.clone()).unwrap();
    assert!(d.one().old_runs);
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    fs::set_permissions(&program, p).unwrap();
    fs::remove_file(&program).unwrap();
    assert!(!d.one().old_runs);
}

#[test]
fn a_local_copy_is_another_install_once_it_is_built_again() {
    let dir = TestDir::new("live-local");
    let mine = dir.join("mine");
    fs::create_dir_all(&mine).unwrap();
    fs::write(mine.join("addon.json"), live("1.0.0").to_string()).unwrap();
    fs::write(mine.join("tool.exe"), "one").unwrap();
    let a = Addons::new(dir.join("addons"), Some(mine.clone()));
    let list = LiveList::new(a.clone(), &SOCKETS, Box::new(|| None));
    let key = Key::local("tool").unwrap();
    list.check_all();
    assert_eq!(*list.now(), Live::default(), "off at first");
    list.change(&key, None, |s| s.on = true).unwrap();
    list.check_all();
    let one = list.fresh().unwrap().programs[0].clone();
    assert!(one.install.len() == 32 && one.since <= SystemTime::now());
    list.check_all();
    assert_eq!(list.fresh().unwrap().programs[0], one);
    fs::write(mine.join("tool.exe"), "two").unwrap();
    list.check_all();
    let two = list.fresh().unwrap().programs[0].clone();
    assert!(two.install != one.install && two.sha256 != one.sha256 && two.since >= one.since);
}
