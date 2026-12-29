//! A list against a session folder whose answers the test writes itself: no
//! CS2, and no Bevy.

use sightline_core::path::CameraKey;
use sightline_core::{FollowCamera, Quaternion};
use sightline_remote::Cs2Edits;

use super::*;

/// The first SteamID64 there can be, and one: nobody's.
const PLAYER: u64 = 76_561_197_960_265_729;

fn path(name: &str) -> CameraPath {
    let mut p = CameraPath::new(name);
    for t in [100.0, 200.0, 300.0, 400.0] {
        p.insert(CameraKey {
            tick: Tick::new(t),
            pos: [t, 0.0, 0.0],
            rot: Quaternion::IDENTITY,
            fov: 90.0,
        });
    }
    p
}

fn eyes(name: &str) -> PovShot {
    let mut s = PovShot::new(name, PLAYER, Tick::new(100.0), Tick::new(300.0));
    s.normalize();
    s
}

/// Paths A and B, then the shot C.
fn three() -> Document {
    let mut doc = Document {
        paths: vec![path("A"), path("B")],
        shots: vec![eyes("C")],
        ..Document::default()
    };
    doc.tidy(None);
    doc
}

/// What was sent for a shot: its name, paused, keeping another demo.
type Sent = (String, bool, bool);

struct Table {
    p: Preview,
    doc: Document,
    of: (u64, Option<usize>),
    sent: Vec<Sent>,
    said: Vec<(String, bool)>,
    /// These can't be sent.
    refuse: Vec<&'static str>,
    dir: PathBuf,
}

impl Drop for Table {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Table {
    /// CS2 is open, and the list has been started but not stepped.
    fn new(test: &str, doc: Document, source: Source) -> Self {
        let dir = std::env::temp_dir().join(format!("sightline-{test}-{}", std::process::id()));
        let session = Session::create(&dir).unwrap();
        std::fs::write(session.dir.join("ready.campath.xml"), "").unwrap();
        let p = Preview::at_for_tests(Stage::Open);
        *lock(&p.handle.0.session) = Some(session);
        let mut t = Self {
            p,
            doc,
            of: (1, Some(1)),
            sent: Vec::new(),
            said: Vec::new(),
            refuse: Vec::new(),
            dir,
        };
        t.start(source);
        t
    }

    fn start(&mut self, source: Source) {
        let items = entries(&self.doc, source);
        let steps = PlayList::start(Rules::default(), &items, None, None).unwrap();
        self.p.list = Some(Listing::new(steps, source, &items, self.of));
    }

    /// Hand the list to `f` as the systems do.
    fn with(&mut self, f: impl FnOnce(Listing, &mut Preview, &mut Desk) -> Option<Listing>) {
        let Some(list) = self.p.list.take() else {
            return;
        };
        let (doc, refuse, sent) = (&self.doc, &self.refuse, &mut self.sent);
        // Any message has a number; this one is the shortest to make.
        let mut play = |p: &mut Preview, key: &Key, paused, keep| {
            let name = match find(doc, key.id) {
                Some(Selected::Path(p)) => p.name.clone(),
                Some(Selected::Shot(s)) => s.name.clone(),
                None => return Err(Refused::Shot("gone".into())),
            };
            if refuse.contains(&name.as_str()) {
                return Err(Refused::Shot("no".into()));
            }
            let n = p.handle.send(&Message::Stop).unwrap().unwrap();
            (p.play_n, p.newest) = (Some(n), n);
            sent.push((name, paused, keep));
            Ok(n)
        };
        let mut desk = Desk {
            doc,
            of: self.of,
            play: &mut play,
            say: &mut self.said,
        };
        self.p.list = f(list, &mut self.p, &mut desk);
    }

    fn step(&mut self) {
        self.with(|l, p, d| l.step(p, d));
    }

    fn click(&mut self, click: Click) {
        self.with(|l, p, d| l.click(p, click, d));
    }

    /// CS2 answers the newest message.
    fn answer(&self, words: &[&str]) {
        for w in words {
            let name = format!("ack-{}-{w}.campath.xml", self.p.newest);
            std::fs::write(self.dir.join(name), "").unwrap();
        }
    }

    fn names(&self) -> Vec<&str> {
        self.sent.iter().map(|(n, ..)| n.as_str()).collect()
    }

    fn line(&self) -> &str {
        &self.p.list.as_ref().expect("a list").line.text
    }
}

const PLAYS: &[&str] = &["received", "seeking", "playing"];
const EYES: &[&str] = &["received", "seeking", "playing", "onplayer", "ended"];
const ENDS: &[&str] = &["received", "seeking", "playing", "ended"];

#[test]
fn the_next_shot_goes_out_in_the_same_step_as_the_end_of_the_last() {
    let mut t = Table::new("list-order", three(), Source::List);
    t.step();
    assert_eq!(t.names(), ["A"]);
    assert_eq!(t.line(), "1/3 · Going to A…");
    t.answer(PLAYS);
    t.step();
    assert_eq!(t.line(), "1/3 · Playing A");
    t.answer(ENDS);
    // One step, or the picture would stand still a frame longer.
    t.step();
    assert_eq!(t.names(), ["A", "B"]);
    assert_eq!(t.line(), "2/3 · Going to B…");
    t.answer(ENDS);
    t.step();
    t.answer(EYES);
    t.step();
    assert_eq!(t.names(), ["A", "B", "C"]);
    assert!(!t.p.list.as_ref().unwrap().running());
    assert_eq!(t.said, []);
    // Another demo may be replaced only before the first shot has played.
    let keep: Vec<bool> = t.sent.iter().map(|s| s.2).collect();
    assert_eq!(keep, [false, true, true]);
}

#[test]
fn a_shot_that_cant_be_sent_is_skipped_at_once_and_named_at_the_end() {
    let mut t = Table::new("list-refused", three(), Source::List);
    t.refuse = vec!["A"];
    t.step();
    assert_eq!(t.names(), ["B"], "in one step");
    assert_eq!(t.said, []);
    t.answer(ENDS);
    t.step();
    t.answer(EYES);
    t.step();
    assert_eq!(t.said.len(), 1, "{:?}", t.said);
    assert!(t.said[0].0.contains('A') && t.said[0].1, "{:?}", t.said);
}

#[test]
fn the_queue_leaves_out_what_isnt_ticked_and_the_list_doesnt() {
    let mut doc = three();
    doc.paths[1].left_out = true;
    let names = |source| -> Vec<String> {
        (entries(&doc, source).into_iter())
            .map(|e| e.name)
            .collect()
    };
    assert_eq!(names(Source::List), ["A", "B", "C"]);
    assert_eq!(names(Source::Queue), ["A", "C"]);
}

#[test]
fn a_path_without_enough_keys_and_a_bot_are_blocked() {
    let mut doc = three();
    // The same path with no keys: a new id would move it to the end.
    let mut bare = CameraPath::new("A");
    bare.id = doc.paths[0].id;
    doc.paths[0] = bare;
    doc.shots[0].player = 0;
    let blocked: Vec<bool> = (entries(&doc, Source::List).iter())
        .map(|e| e.blocked.is_some())
        .collect();
    assert_eq!(blocked, [true, false, true]);
}

/// A POV shot made a follow shot is another shot to the list: only a POV
/// shot answers `onplayer`.
#[test]
fn eyes_are_only_a_players_own() {
    let mut doc = three();
    let last = |doc: &Document| entries(doc, Source::List).pop().unwrap();
    let pov = last(&doc);
    assert!(pov.eyes);
    doc.shots[0].follow = Some(FollowCamera::default());
    let follow = last(&doc);
    assert!(!follow.eyes);
    assert_ne!(pov.key, follow.key);
}

#[test]
fn a_list_ends_when_another_project_opens_and_says_so() {
    let mut t = Table::new("list-reopened", three(), Source::List);
    t.step();
    t.of = (2, Some(1));
    let newest = t.p.newest;
    t.step();
    assert!(t.p.list.is_none());
    assert_eq!(t.said, [(REOPENED.to_owned(), true)]);
    assert_eq!(t.p.newest, newest, "what plays goes on");
}

#[test]
fn a_paused_list_is_stopped_when_another_project_opens() {
    let mut t = Table::new("list-reopened-paused", three(), Source::List);
    t.step();
    t.answer(PLAYS);
    t.step();
    t.click(Click::Pause);
    t.step();
    t.answer(&["received", "paused"]);
    t.step();
    let newest = t.p.newest;
    t.of = (2, Some(1));
    t.step();
    assert!(t.p.list.is_none());
    assert_eq!(t.p.newest, newest + 1, "a Stop went out");
}

/// Play again on a shot that is no longer a player's view: it can't answer
/// `onplayer`, and isn't blamed for it.
#[test]
fn a_shot_made_a_follow_shot_isnt_called_skipped() {
    let mut t = Table::new("list-kind", three(), Source::List);
    t.refuse = vec!["A", "B"];
    t.step();
    t.answer(&["received", "seeking", "playing", "onplayer"]);
    t.step();
    t.doc.shots[0].follow = Some(FollowCamera::default());
    t.refuse.clear();
    t.click(Click::Again);
    t.step();
    assert_eq!(t.names(), ["C", "C"]);
    t.answer(ENDS);
    t.step();
    assert_eq!(t.line(), "3/3 · C: ended");
    assert!(!t.said[0].0.contains('C'), "{:?}", t.said);
}

#[test]
fn stop_names_the_shots_that_went_wrong_until_then() {
    let mut t = Table::new("list-stop-names", three(), Source::List);
    t.refuse = vec!["A"];
    t.step();
    t.click(Click::Stop);
    assert_eq!(t.said.len(), 1, "{:?}", t.said);
    assert!(t.said[0].0.contains("A (no)"), "{:?}", t.said);
}

#[test]
fn a_list_ends_with_cs2() {
    let mut t = Table::new("list-closed", three(), Source::List);
    t.step();
    *lock(&t.p.handle.0.stage) = Stage::Closing;
    t.step();
    assert!(t.p.list.is_none());
    assert_eq!(t.said.len(), 1);

    // Why it didn't open is in the bar already.
    let mut t = Table::new("list-failed", three(), Source::List);
    t.step();
    *lock(&t.p.handle.0.stage) = Stage::Failed("x".into());
    t.step();
    assert!(t.p.list.is_none());
    assert_eq!(t.said, []);
}

#[test]
fn stop_ends_the_list_and_tells_cs2() {
    let mut t = Table::new("list-stop", three(), Source::List);
    t.step();
    let newest = t.p.newest;
    t.click(Click::Stop);
    assert!(t.p.list.is_none());
    assert_eq!(t.p.newest, newest + 1);
    assert_eq!(t.said, []);
}

#[test]
fn a_pause_goes_out_once_and_its_answer_is_kept() {
    let mut t = Table::new("list-pause", three(), Source::List);
    t.step();
    t.answer(PLAYS);
    t.step();
    let play = t.p.newest;
    t.click(Click::Pause);
    t.step();
    assert_eq!(t.line(), "1/3 · Paused · A");
    assert_eq!(t.p.newest, play + 1);
    let waiting = |t: &Table| t.p.list.as_ref().unwrap().waiting_hold();
    assert_eq!(waiting(&t), Some(play + 1));
    t.step();
    assert_eq!(t.p.newest, play + 1, "once");
    t.answer(&["received", "paused"]);
    t.step();
    assert_eq!(waiting(&t), None);
    assert_eq!(t.names(), ["A"]);
}

#[test]
fn what_a_click_means_depends_on_whether_a_list_plays() {
    let which = Which {
        id: Id::Path(1),
        doc: 1,
        demo: 1,
    };
    for want in [
        Want::PlaySelected,
        Want::PlayShown(which),
        Want::Stop,
        Want::Close,
        Want::Restart(which),
    ] {
        assert_eq!(meant(want, false), Meant::Nothing, "{want:?}");
    }
    assert_eq!(meant(Want::Stop, true), Meant::Click(Click::Stop));
    assert_eq!(
        meant(Want::PlayShown(which), true),
        Meant::Click(Click::Again)
    );
    for want in [Want::PlaySelected, Want::Close, Want::Restart(which)] {
        assert_eq!(meant(want, true), Meant::Nothing, "{want:?}");
    }
    for listed in [false, true] {
        assert_eq!(
            meant(Want::PlayList(Source::Queue, None), listed),
            Meant::Start(Source::Queue, None)
        );
    }
}

/// The add-on channel must see every moment in which a list is about to
/// send something, or plays.
#[test]
fn add_ons_wait_for_a_list() {
    let p = Preview {
        want: Some(Want::PlayList(Source::List, None)),
        ..Preview::default()
    };
    assert!(p.replaying());

    let mut t = Table::new("list-add-ons", three(), Source::List);
    // No change at all while it runs, whatever shot CS2 is at.
    let waits = |t: &Table| {
        let told = t.p.for_add_ons().unwrap();
        assert_eq!(told.list, told.edits == Cs2Edits::AllRefused);
        assert!(told.list || told.edits == Cs2Edits::ShownRefused);
        told.list
    };
    assert!(t.p.replaying(), "started, not sent yet");
    assert!(waits(&t), "started, not sent yet");
    t.step();
    assert!(!t.p.replaying());
    assert!(waits(&t), "sent, not answered yet");
    t.answer(PLAYS);
    t.step();
    assert!(waits(&t));
    t.click(Click::Pause);
    t.step();
    assert!(waits(&t), "paused counts");
    t.click(Click::Stop);
    assert!(!waits(&t));

    // From one shot to the next, until the last one is through.
    let mut t = Table::new("list-add-ons-next", three(), Source::List);
    t.step();
    for (answers, name) in [(ENDS, "B"), (ENDS, "C")] {
        t.answer(answers);
        assert!(waits(&t), "ended, {name} not sent yet");
        t.step();
        assert_eq!(t.names().last(), Some(&name));
        assert!(waits(&t), "{name} sent");
    }
    t.answer(EYES);
    t.step();
    assert!(!waits(&t));
}

#[test]
fn only_other_depth_of_field_is_named() {
    let mut doc = three();
    let mut look = sightline_core::visuals::Visuals::default();
    look.settings.dof.on = true;
    doc.paths[1].visuals = Some(look);
    let items = entries(&doc, Source::List);
    assert_eq!(other_blur(&doc, &items, None), ["B"]);
    let has = find(&doc, Id::Path(doc.paths[1].id)).unwrap().dof(&doc);
    assert!(has.is_some());
    assert_eq!(other_blur(&doc, &items, has), Vec::<String>::new());
}
