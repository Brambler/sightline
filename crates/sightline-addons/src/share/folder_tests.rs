use serde_json::json;

use super::*;
use crate::share::job::tests::packed;
use crate::testing::TestDir;

fn render_folder(name: &str) -> (TestDir, Held) {
    let d = TestDir::new(name);
    fs::create_dir_all(d.join("r/versions/001-a")).unwrap();
    let held = packed(&d.join("into"));
    (d, held)
}

fn done(dir: &Path, version: &str) {
    let r = json!({"format": "sightline-render-receipt", "version": 2, "status": "done",
        "producer": {"id": "x", "version": "1.0"}, "frames": {"done": 4, "of": 4}});
    let file = dir.join("versions").join(version).join("receipt.json");
    fs::write(file, r.to_string()).unwrap();
}

#[test]
fn a_job_has_one_folder_and_gets_it_again() {
    let (d, held) = render_folder("sent-again");
    let r = d.join("r");
    let mut f = Folder::take(&r, true).unwrap();
    let n = f.for_job("001-a", &held).unwrap();
    let first = f.sent(n).dir().to_path_buf();
    assert_eq!(f.for_job("001-a", &held).unwrap(), n);
    assert_eq!(
        f.sent(n).job().unwrap().unwrap(),
        Job::parse(&held.raw).unwrap()
    );
    assert!(Folder::take(&r, true).is_err(), "taken");
    drop(f);

    let mut f = Folder::take(&r, true).unwrap();
    assert_eq!(f.of("001-a").len(), 1);
    f.stop_earlier(&|| false).unwrap();
    let n = f.for_job("001-a", &held).unwrap();
    assert_eq!(f.sent(n).dir(), first);
    // Another version's is another one, also of the same job.
    let other = f.for_job("002-b", &held).unwrap();
    assert_ne!(other, n);
    // A damaged copy of the job gives no pictures, and is written again.
    fs::write(first.join(JOB), "{}").unwrap();
    assert_eq!(f.sent(n).job().unwrap(), None);
    assert_eq!(f.for_job("001-a", &held).unwrap(), n);
    assert!(f.sent(n).job().unwrap().is_some());
}

#[test]
fn only_what_has_our_marker_is_touched() {
    let (d, held) = render_folder("sent-marker");
    let r = d.join("r");
    let mut f = Folder::take(&r, true).unwrap();
    let n = f.for_job("001-a", &held).unwrap();
    let dir = f.sent(n).dir().to_path_buf();
    drop(f);
    // A copy, and a folder of the player's own.
    let copy = r.join(SENT).join("001-a-copy");
    fs::create_dir(&copy).unwrap();
    fs::copy(dir.join(MARK), copy.join(MARK)).unwrap();
    fs::create_dir(r.join(SENT).join("mine")).unwrap();
    // In a folder from elsewhere no marker counts.
    assert!(Folder::take(&r, false).unwrap().sent.is_empty());

    let mut f = Folder::take(&r, true).unwrap();
    assert_eq!(f.sent.len(), 1);
    f.stop_earlier(&|| false).unwrap();
    done(&r, "001-a");
    // Changed since it was looked at.
    let mark = fs::read(dir.join(MARK)).unwrap();
    fs::write(dir.join(MARK), "{}").unwrap();
    f.tidy();
    assert!(dir.join(JOB).is_file());
    fs::write(dir.join(MARK), mark).unwrap();
    f.tidy();
    assert!(!dir.exists());
    assert!(copy.is_dir() && r.join(SENT).join("mine").is_dir());
}

#[test]
fn folders_go_with_their_version() {
    let (d, held) = render_folder("sent-tidy");
    let r = d.join("r");
    let mut f = Folder::take(&r, true).unwrap();
    for v in ["001-a", "002-b"] {
        f.for_job(v, &held).unwrap();
    }
    // The first isn't done yet; the second was never there.
    f.tidy();
    assert_eq!(f.of("001-a"), [0]);
    assert_eq!(f.sent.len(), 1);
    done(&r, "001-a");
    f.tidy();
    assert!(f.sent.is_empty() && !r.join(SENT).exists());
}

#[test]
fn an_earlier_run_is_asked_to_stop() {
    let (d, held) = render_folder("sent-earlier");
    let r = d.join("r");
    let mut f = Folder::take(&r, true).unwrap();
    let n = f.for_job("001-a", &held).unwrap();
    // As its program has it, when Sightline is gone.
    let theirs = f.sent(n).lend_lock().unwrap();
    let out = f.sent(n).out().unwrap();
    drop(f);
    let mut f = Folder::take(&r, true).unwrap();
    let stop = out.join(CANCEL);
    let until = Instant::now() + STOPPING;
    let program = std::thread::spawn(move || {
        while !stop.exists() && Instant::now() < until {
            std::thread::sleep(LOOK);
        }
        drop(theirs);
        stop.exists()
    });
    f.stop_earlier(&|| false).unwrap();
    assert!(program.join().unwrap(), "it was never asked");
    // Nobody waits for one when the player has cancelled.
    let _theirs = f.sent(n).lend_lock().unwrap();
    let e = f.stop_earlier(&|| true).unwrap_err();
    assert_eq!(e.to_string(), CANCELLED);
}
