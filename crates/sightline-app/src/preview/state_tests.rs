use super::*;
use sightline_core::interp::DoubleInterp;
use sightline_core::path::CameraKey;
use sightline_core::{Quaternion, Tick};

const PLAYING: &[Ack] = &[Ack::Received, Ack::Seeking, Ack::Playing];

fn key(tick: f64, x: f64) -> CameraKey {
    CameraKey {
        tick: Tick(tick),
        pos: [x, 0.0, 64.0],
        rot: Quaternion::IDENTITY,
        fov: 90.0,
    }
}

fn path(id: u32) -> CameraPath {
    let mut p = CameraPath::new(format!("Path {id}"));
    p.id = id;
    for i in 0..4 {
        p.insert(key(f64::from(i) * 64.0, f64::from(i) * 100.0));
    }
    p
}

fn shot(id: u32) -> PovShot {
    let mut s = PovShot::new("Shot", 7, Tick(100.0), Tick(500.0));
    s.id = id;
    s
}

fn p(id: u32) -> (Id, Camera) {
    (Id::Path(id), Camera::of_path(&path(id)))
}

fn s(shot: &PovShot) -> (Id, Camera) {
    (Id::Shot(shot.id), Camera::of_shot(shot))
}

/// A session, as `preview` keeps it, without a CS2.
struct Cs2 {
    stage: Stage,
    ready: bool,
    restarting: bool,
    not_restarted: Option<&'static str>,
    dismissed: bool,
    next: Option<&'static str>,
    playing: Option<(Id, Camera)>,
    acks: Vec<Ack>,
    gone: Option<Gone>,
    look_failed: bool,
    restart: bool,
    list: Option<Line>,
    items: Vec<(Id, Camera)>,
    versions: Versions,
    blocked: Option<Blocked>,
}

impl Cs2 {
    /// Open, with a baseline of `items` and nothing played.
    fn open(items: Vec<(Id, Camera)>) -> Cs2 {
        let mut versions = Versions::default();
        versions.follow((1, 1), &items);
        Cs2 {
            stage: Stage::Open,
            ready: true,
            restarting: false,
            not_restarted: None,
            dismissed: false,
            next: None,
            playing: None,
            acks: Vec::new(),
            gone: None,
            look_failed: false,
            restart: false,
            list: None,
            items,
            versions,
            blocked: None,
        }
    }

    fn play(&mut self, i: usize, acks: &[Ack]) {
        let (id, camera) = self.items[i].clone();
        if has_played(acks) {
            self.versions.played(id, &camera);
        }
        self.playing = Some((id, camera));
        self.acks = acks.to_vec();
        self.gone = None;
        self.look_failed = false;
    }

    fn view(&self) -> Cs2View {
        cs2_view(&Facts {
            stage: &self.stage,
            ready: self.ready,
            restarting: self.restarting,
            not_restarted: self.not_restarted,
            dismissed: self.dismissed,
            next: self.next,
            shown: self.playing.as_ref().map(|(id, has)| Shown {
                id: *id,
                name: "Smoke flank",
                acks: &self.acks,
                has,
                gone: self.gone,
                look_failed: self.look_failed,
                restart: self.restart,
            }),
            list: self.list.as_ref(),
            items: &self.items,
            versions: &self.versions,
            blocked: self.blocked.as_ref(),
        })
    }

    fn left(&self) -> String {
        self.view().left.text()
    }
}

fn blocked(seconds: u64) -> Option<Blocked> {
    Some(Blocked {
        add_on: "a1".into(),
        who: "The add-on \"Assistant\"".into(),
        what: "add a path".into(),
        on: None,
        seen: Duration::from_secs(seconds),
        quiet: Duration::ZERO,
        hidden: false,
        over: false,
    })
}

#[test]
fn an_open_cs2_that_plays_the_newest_version_says_no_more() {
    let mut c = Cs2::open(vec![p(1), p(2)]);
    assert_eq!(c.left(), "CS2 is open");
    c.play(0, PLAYING);
    let v = c.view();
    assert_eq!(v.left.text(), "Playing Smoke flank");
    assert_eq!((v.note, v.showing), (None, Some(Id::Path(1))));
    assert!(v.marks.is_empty());

    // A new path is marked; what CS2 shows is still right.
    c.items.push(p(3));
    let v = c.view();
    assert_eq!(v.note, None);
    assert_eq!(v.marks, HashMap::from([(Id::Path(3), Mark::New)]));
}

#[test]
fn a_changed_camera_is_older_until_it_is_put_back() {
    let mut c = Cs2::open(vec![p(1), p(2)]);
    c.play(0, PLAYING);
    let changes: [fn(&mut CameraPath); 4] = [
        |p| {
            p.replace(1, key(64.0, 900.0));
        },
        |p| {
            p.replace(3, key(256.0, 300.0));
        },
        |p| p.position_interp = DoubleInterp::Linear,
        |p| {
            p.remove(2);
        },
    ];
    for change in changes {
        let mut now = path(1);
        change(&mut now);
        c.items[0].1 = Camera::of_path(&now);
        let v = c.view();
        assert_eq!(v.note, Some(Note::Older));
        assert!(v.older);
        assert_eq!(v.showing, Some(Id::Path(1)));
        assert_eq!(v.marks, HashMap::from([(Id::Path(1), Mark::Changed)]));
    }
    c.items[0] = p(1);
    let v = c.view();
    assert_eq!((v.note, v.marks.len()), (None, 0));

    // An item CS2 isn't showing gets the mark only.
    let mut other = path(2);
    other.replace(0, key(0.0, 5.0));
    c.items[1].1 = Camera::of_path(&other);
    let v = c.view();
    assert_eq!(v.note, None);
    assert_eq!(v.marks, HashMap::from([(Id::Path(2), Mark::Changed)]));
}

#[test]
fn names_order_folders_and_looks_do_not_count() {
    let mut c = Cs2::open(vec![p(1), s(&shot(1))]);
    c.play(0, PLAYING);
    let mut now = path(1);
    now.name = "Renamed".into();
    now.hold = !now.hold;
    now.left_out = true;
    now.visuals = Some(Default::default());
    let mut pov = shot(1);
    pov.name = "Renamed".into();
    pov.left_out = true;
    pov.visuals = Some(Default::default());
    c.items = vec![s(&pov), (Id::Path(1), Camera::of_path(&now))];
    let v = c.view();
    assert_eq!((v.note, v.marks.len()), (None, 0));
}

#[test]
fn a_shot_played_and_left_alone_has_no_mark() {
    // `play_shot` rounds and orders the times; the project keeps them.
    let mut odd = shot(1);
    (odd.start, odd.end) = (Tick(500.4), Tick(99.6));
    let mut c = Cs2::open(vec![s(&odd)]);
    c.play(0, PLAYING);
    c.items = vec![s(&odd)];
    let v = c.view();
    assert_eq!((v.note, v.marks.len()), (None, 0));
}

#[test]
fn a_shot_on_screen_takes_its_fov_and_follow_camera_live() {
    let mut follow = shot(1);
    follow.follow = Some(FollowCamera::default());
    let mut c = Cs2::open(vec![s(&follow)]);
    c.play(0, PLAYING);
    let mut now = follow.clone();
    now.fov = Some(70.0);
    if let Some(f) = &mut now.follow {
        f.back += 20.0;
    }
    c.items = vec![s(&now)];
    let v = c.view();
    assert_eq!((v.note, v.marks.len()), (None, 0), "on its way as a Look");

    // CS2 couldn't load the Look.
    c.look_failed = true;
    let v = c.view();
    assert_eq!(v.note, Some(Note::Older));
    assert_eq!(v.marks, HashMap::from([(Id::Shot(1), Mark::Changed)]));
    c.look_failed = false;

    // CS2 took it: nothing is left to say, also once another item plays.
    let Some((id, has)) = &mut c.playing else {
        unreachable!()
    };
    has.take_live(now.fov, now.follow);
    c.versions.played(*id, has);
    c.items.push(p(2));
    c.play(1, PLAYING);
    assert!(c.view().marks.is_empty());

    // The times need a new Play.
    now.end = Tick(600.0);
    c.items = vec![s(&now)];
    c.play(0, PLAYING);
    now.end = Tick(700.0);
    c.items = vec![s(&now)];
    assert_eq!(c.view().note, Some(Note::Older));
}

#[test]
fn an_edit_between_the_click_and_the_answer_is_noticed() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, &[Ack::Received, Ack::Seeking]);
    let mut now = path(1);
    now.replace(1, key(64.0, 900.0));
    c.items[0].1 = Camera::of_path(&now);
    assert_eq!(c.view().note, None, "not on screen yet");
    let had = c.playing.clone().unwrap();
    c.versions.played(had.0, &had.1);
    c.acks = PLAYING.to_vec();
    assert_eq!(c.view().note, Some(Note::Older));
}

#[test]
fn a_click_on_play_takes_the_note_away() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    let mut now = path(1);
    now.replace(1, key(64.0, 900.0));
    c.items[0].1 = Camera::of_path(&now);
    c.next = Some("Smoke flank");
    let v = c.view();
    assert_eq!((v.note, v.older), (None, false));
    assert_eq!(v.left.text(), "Going to Smoke flank…");
    assert_eq!(v.marks.len(), 1, "CS2 hasn't got it yet");
}

#[test]
fn a_play_that_fails_says_why() {
    let on = Some(Id::Path(1));
    let cases: [(&[Ack], &str, Option<Id>, usize); 9] = [
        (
            &[Ack::LoadingDemo, Ack::DemoTimeout],
            "Couldn't play Smoke flank: the demo didn't load within 2 minutes.",
            None,
            1,
        ),
        (
            &[Ack::Seeking, Ack::SeekTimeout],
            "Couldn't play Smoke flank: the demo didn't reach the shot.",
            None,
            1,
        ),
        (
            &[Ack::Seeking, Ack::Playing, Ack::CampathFailed],
            "Couldn't play Smoke flank: HLAE couldn't load the camera path.",
            None,
            1,
        ),
        (
            &[Ack::Playing, Ack::DemoGone],
            "Smoke flank stopped: the demo stopped playing.",
            None,
            0,
        ),
        (
            &[Ack::Playing, Ack::NoPlayer],
            "Playing Smoke flank: that player isn't in the demo here.",
            on,
            0,
        ),
        (
            &[Ack::Playing, Ack::PlayerSlow],
            "Playing Smoke flank: the spectator hasn't reached the player yet.",
            on,
            0,
        ),
        (
            &[Ack::Playing, Ack::PlayerSlow, Ack::NoPlayer, Ack::OnPlayer],
            "Playing Smoke flank",
            on,
            0,
        ),
        (
            &[Ack::Playing, Ack::OnPlayer, Ack::BodyLost],
            "Playing Smoke flank: the body was lost in CS2; the camera holds its last view.",
            on,
            0,
        ),
        (&[Ack::Playing, Ack::Ended], "Smoke flank ended", on, 0),
    ];
    for (acks, text, showing, marks) in cases {
        let mut c = Cs2::open(vec![]);
        c.items = vec![p(1)];
        c.play(0, acks);
        c.restart = true;
        let v = c.view();
        assert_eq!(v.left.text(), text);
        assert_eq!(v.showing, showing, "{text}");
        assert_eq!(v.marks.len(), marks, "{text}");
        // What CS2 doesn't show can't be out of date.
        assert_eq!(v.note.is_some(), showing.is_some(), "{text}");
    }
}

#[test]
fn depth_of_field_asks_for_a_restart() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.restart = true;
    let mut now = path(1);
    now.replace(1, key(64.0, 900.0));
    c.items[0].1 = Camera::of_path(&now);
    let v = c.view();
    assert_eq!(v.note, Some(Note::Restart), "it brings the change as well");
    assert!(v.older && v.restart);
    c.restart = false;
    assert_eq!(c.view().note, Some(Note::Older));

    c.restarting = true;
    for (stage, ready) in [
        (Stage::Closing, true),
        (Stage::Off, false),
        (Stage::Starting, false),
        (Stage::Open, false),
    ] {
        (c.stage, c.ready) = (stage, ready);
        let v = c.view();
        assert_eq!(v.left.text(), "CS2 is restarting…");
        assert_eq!((v.note, v.showing), (None, None));
    }

    c.restarting = false;
    c.stage = Stage::Off;
    c.not_restarted = Some("the item was deleted.");
    assert_eq!(c.left(), "Couldn't restart CS2: the item was deleted.");
    c.dismissed = true;
    assert_eq!(c.view().left, Left::Closed);
}

#[test]
fn an_item_that_went_is_no_longer_followed() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.restart = true;
    let mut now = path(1);
    now.replace(1, key(64.0, 900.0));
    for (gone, text) in [
        (
            Gone::Deleted,
            "This one was deleted, so CS2 no longer follows it.",
        ),
        (
            Gone::Reopened,
            "You've opened a project or demo since, so CS2 no longer follows.",
        ),
    ] {
        c.gone = Some(gone);
        // Undone, or its id used again: `gone` stays until the next Play.
        for items in [
            vec![],
            vec![p(1)],
            vec![(Id::Path(1), Camera::of_path(&now))],
        ] {
            c.items = items;
            let v = c.view();
            assert_eq!(v.note.as_ref().map(Note::text), Some(text));
            assert_eq!((v.showing, v.older, v.restart), (None, false, false));
        }
    }
    // Another player and back again: CS2 stopped taking its look.
    c.gone = Some(Gone::Retyped);
    c.items = vec![p(1)];
    let v = c.view();
    assert_eq!(v.note, Some(Note::Older));
    assert_eq!(v.showing, Some(Id::Path(1)));
}

#[test]
fn a_blocked_edit_comes_first_and_makes_room() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.blocked = blocked(0);
    let text = "The add-on \"Assistant\" couldn't add a path while CS2 is open.";
    let is_blocked = |c: &Cs2| c.view().note.is_some_and(|n| n.text() == text);
    assert!(is_blocked(&c));

    c.restart = true;
    assert!(is_blocked(&c));
    c.blocked = blocked(10);
    assert_eq!(c.view().note, Some(Note::Restart));
    c.restart = false;
    assert!(is_blocked(&c), "it comes back");

    c.stage = Stage::Closing;
    assert_eq!(c.view().note, None);
}

/// What CS2 shows stays as it is while CS2 shows it, so the note says so.
#[test]
fn a_refused_change_to_what_cs2_shows_says_so() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.blocked = Some(Blocked {
        what: "change \"Smoke flank\"".into(),
        on: Some(Id::Path(1)),
        ..blocked(0).unwrap()
    });
    let note = c.view().note.unwrap();
    assert!(matches!(note, Note::ShownBlocked { .. }));
    assert_eq!(note.refused(), Some("a1"));
    assert_eq!(
        note.text(),
        "The add-on \"Assistant\" couldn't change \"Smoke flank\" while CS2 is showing it."
    );
    assert!(Note::Older.refused().is_none() && Note::Restart.refused().is_none());
}

#[test]
fn nothing_is_left_once_cs2_is_closed() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.items.push(p(2));
    c.blocked = blocked(0);
    c.restart = true;
    c.stage = Stage::Closing;
    assert_eq!(
        c.view(),
        Cs2View {
            left: Left::Closing,
            ..Cs2View::default()
        }
    );
    c.stage = Stage::Off;
    assert_eq!(c.view(), Cs2View::default());

    c.stage = Stage::Failed("HLAE isn't installed.".into());
    let v = c.view();
    assert_eq!(v.left.text(), "Couldn't open CS2: HLAE isn't installed.");
    assert!(matches!(v.left, Left::Failed(_)) && v.note.is_none() && v.marks.is_empty());
    c.dismissed = true;
    assert_eq!(c.view(), Cs2View::default());
}

#[test]
fn opening_goes_step_by_step() {
    let mut c = Cs2::open(vec![p(1)]);
    c.next = Some("Smoke flank");
    c.stage = Stage::Starting;
    assert_eq!(c.left(), "CS2 is starting…");
    (c.stage, c.ready) = (Stage::Open, false);
    assert_eq!(c.left(), "CS2 is starting…");
    c.ready = true;
    assert_eq!(c.left(), "Going to Smoke flank…");
    c.next = None;
    for (acks, text) in [
        (
            &[Ack::Received, Ack::LoadingDemo][..],
            "Loading the demo in CS2…",
        ),
        (
            &[
                Ack::Received,
                Ack::LoadingDemo,
                Ack::DemoLoaded,
                Ack::Seeking,
            ],
            "Going to Smoke flank…",
        ),
        (
            &[
                Ack::LoadingDemo,
                Ack::DemoLoaded,
                Ack::Seeking,
                Ack::Playing,
            ],
            "Playing Smoke flank",
        ),
    ] {
        c.play(0, acks);
        assert_eq!(c.left(), text);
    }
}

#[test]
fn another_project_starts_without_marks() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, PLAYING);
    c.items = vec![p(1), p(2), p(3)];
    assert_eq!(c.view().marks.len(), 2);
    c.gone = Some(Gone::Reopened);
    c.versions.follow((2, 1), &c.items);
    assert!(c.view().marks.is_empty());

    // A project from before format 5 gets its ids a moment later.
    let mut old = Versions::default();
    old.follow((1, 1), &[p(0), p(0)]);
    c.versions = old;
    assert!(c.view().marks.is_empty());
    c.versions.follow((1, 1), &c.items);
    assert!(c.view().marks.is_empty());
    c.items.push(p(4));
    c.versions.follow((1, 1), &c.items);
    assert_eq!(c.view().marks.len(), 1, "one baseline per project and demo");
}

#[test]
fn marks_say_what_they_mean() {
    assert_eq!(Mark::New.tip(), "New since CS2 opened");
    assert_eq!(Mark::Changed.tip(), "Changed since CS2 last had it");
}

fn line(text: &str, doing: Doing) -> Option<Line> {
    Some(Line {
        text: text.into(),
        doing,
        silent: false,
        previous: false,
        next: true,
    })
}

#[test]
fn a_list_has_its_own_line_and_keeps_the_rest() {
    let mut c = Cs2::open(vec![p(1), p(2)]);
    c.list = line("1/2 · Going to A…", Doing::GoingTo);
    assert_eq!(c.left(), "1/2 · Going to A…");
    c.play(0, &[Ack::Received, Ack::LoadingDemo]);
    assert_eq!(c.left(), "Loading the demo in CS2…");
    c.play(0, PLAYING);
    c.list = line("1/2 · Playing A", Doing::Playing);
    assert_eq!(c.left(), "1/2 · Playing A");
    // The row's ▶ and the note go by what CS2 shows, as for a single shot.
    assert_eq!(c.view().showing, Some(Id::Path(1)));
    assert!(matches!(c.view().left, Left::List(_, None)));
    c.play(0, &[Ack::Received, Ack::Playing, Ack::BodyLost]);
    assert!(c.left().starts_with("1/2 · Playing A: the body was lost"));
    assert!(matches!(c.view().left, Left::List(_, Some(_))));
    // That was about the shot before.
    c.next = Some("B");
    c.list = line("2/2 · Going to B…", Doing::GoingTo);
    assert_eq!(c.left(), "2/2 · Going to B…");
    // CS2 itself comes first.
    c.ready = false;
    assert_eq!(c.left(), "CS2 is starting…");
    c.stage = Stage::Closing;
    assert_eq!(c.left(), "CS2 is closing…");
}

#[test]
fn another_demo_in_cs2_offers_play_again() {
    let mut c = Cs2::open(vec![p(1)]);
    c.play(0, &[Ack::Received, Ack::Playing, Ack::OtherDemo]);
    let v = c.view();
    assert_eq!(v.left, Left::Open);
    assert_eq!(v.note, Some(Note::OtherDemo));
    assert_eq!(v.showing, None);
    c.next = Some("Smoke flank");
    assert_eq!(c.view().note, None);
}
