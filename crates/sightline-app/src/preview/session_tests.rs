//! Play in CS2 from the click to the bar, with a session folder and no CS2:
//! the test writes CS2's answers itself. Never let one of these start a
//! session (a Play or Restart without an open one): that would open CS2.

use std::collections::BTreeSet;

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::{In, Messages, Mut, World};
use sightline_core::pov::STEAMID64_BASE;
use sightline_core::{CameraKey, Quaternion};
use sightline_demo::{DemoInfo, LoadSource, NO_AGENT, Player, PlayerSample, Team, Timeline};
use sightline_hlae::patch::PatchCheck;

use super::*;
use crate::test_dir::TestDir;

const FLANK: Id = Id::Path(1);
const LONG: Id = Id::Path(2);
const ENTRY: Id = Id::Shot(1);

fn timeline() -> DemoTimeline {
    let player = Player {
        name: "Player".into(),
        steamid: Some(STEAMID64_BASE + 1),
        crosshair: None,
    };
    let row = |t| {
        let sample = PlayerSample {
            player: 0,
            team: Team::T,
            alive: true,
            pos: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: NO_AGENT,
            weapon: sightline_demo::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: sightline_demo::STANDING_EYE,
        };
        (t, sample)
    };
    let rows = (0..=2000).step_by(2).map(row).collect();
    DemoTimeline(Arc::new(Timeline::new(
        DemoInfo::default(),
        vec![player],
        rows,
        vec![],
        vec![],
        vec![],
    )))
}

fn path(id: u32, name: &str) -> CameraPath {
    let mut p = CameraPath::new(name);
    p.id = id;
    for i in 0..4 {
        p.insert(CameraKey {
            tick: Tick(f64::from(i) * 64.0 + 200.0),
            pos: [f64::from(i) * 100.0, 0.0, 64.0],
            rot: Quaternion::IDENTITY,
            fov: 90.0,
        });
    }
    p
}

/// Sightline with a demo, two paths and a POV shot, and a CS2 that is open
/// and ready, as far as its folder says.
struct Open {
    world: World,
    dir: PathBuf,
    _test: TestDir,
}

impl Open {
    fn new(name: &str) -> Self {
        let test = TestDir::new(name);
        let session = Session::create(&test.join("session")).unwrap();
        let dir = session.dir.clone();
        std::fs::write(dir.join("ready.campath.xml"), "").unwrap();
        let preview = Preview::at_for_tests(Stage::Open);
        *lock(&preview.handle.0.session) = Some(session);

        let mut shot = PovShot::new("Entry", STEAMID64_BASE + 1, Tick(300.0), Tick(700.0));
        shot.id = 1;
        let doc = Document {
            paths: vec![path(1, "Smoke flank"), path(2, "Long")],
            shots: vec![shot],
            ..Document::default()
        };
        let mut world = World::new();
        world.insert_resource(preview);
        world.insert_resource(doc);
        world.insert_resource(AppConfig(crate::config::Config::default()));
        world.insert_resource(DemoStatus::Ready {
            path: test.join("match.dem"),
            source: LoadSource::Parsed,
            of: None,
            seconds: 0.0,
            warning: None,
            patch: PatchCheck::Current { patch: 1 },
        });
        world.insert_resource(timeline());
        world.insert_resource(UserSettingsFile::load(None));
        world.init_resource::<ProjectState>();
        world.init_resource::<Selection>();
        world.init_resource::<Toasts>();
        world.init_resource::<crate::record::Recorder>();
        world.init_resource::<crate::bodies::CaptureJob>();
        world.init_resource::<Messages<AppCommand>>();
        world.init_resource::<Time<Real>>();
        let mut open = Self {
            world,
            dir,
            _test: test,
        };
        open.frame();
        open
    }

    /// What the plugin's systems do in a frame, but for `requests`.
    fn frame(&mut self) {
        self.preview().last_poll = None;
        self.world.run_system_once(live_look).unwrap();
        self.world.run_system_once(status).unwrap();
        self.world.run_system_once(view).unwrap();
    }

    fn preview(&mut self) -> Mut<'_, Preview> {
        self.world.resource_mut::<Preview>()
    }

    fn doc(&mut self) -> Mut<'_, Document> {
        self.world.resource_mut::<Document>()
    }

    fn which(&self, id: Id) -> Which {
        Which {
            id,
            doc: self.world.resource::<ProjectState>().generation,
            demo: demo_id(self.world.resource::<DemoTimeline>()),
        }
    }

    /// Click it and let Sightline act on it. Only with a CS2 that is open.
    fn click(&mut self, want: Want) {
        assert!(self.preview().alive(), "this would open CS2");
        self.preview().want = Some(want);
        self.world.run_system_once(requests).unwrap();
        self.frame();
    }

    fn answer(&mut self, n: u64, acks: &[Ack]) {
        self.write(n, acks);
        self.frame();
    }

    /// The answers alone, before Sightline has seen them.
    fn write(&self, n: u64, acks: &[Ack]) {
        for a in acks {
            let file = format!("ack-{n}-{}.campath.xml", a.word());
            std::fs::write(self.dir.join(file), "").unwrap();
        }
    }

    /// A click for a list, or with `None` just a frame, with what a list
    /// does in it.
    fn list_frame(&mut self, want: Option<Want>) {
        assert!(self.preview().alive(), "this would open CS2");
        if want.is_some() {
            self.preview().want = want;
        }
        self.world.run_system_once(list::clicks).unwrap();
        self.world.run_system_once(requests).unwrap();
        self.world.run_system_once(list::step).unwrap();
        self.frame();
    }

    fn files(&self) -> BTreeSet<std::ffi::OsString> {
        let dir = std::fs::read_dir(&self.dir).unwrap();
        dir.map(|f| f.unwrap().file_name()).collect()
    }

    /// Play it, and CS2 plays it.
    fn play(&mut self, id: Id) {
        let which = self.which(id);
        self.click(Want::PlayShown(which));
        let n = self.newest();
        self.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    }

    fn newest(&mut self) -> u64 {
        self.preview().newest
    }

    /// The file of message `n`, for what was sent.
    fn message(&self, n: u64) -> String {
        std::fs::read_to_string(self.dir.join(format!("msg-{n}.js"))).unwrap()
    }

    fn sent(&self, n: u64) -> bool {
        self.dir.join(format!("msg-{n}.js")).exists()
    }

    /// The bar's words, its note and the item the list shows as playing.
    fn seen(&mut self) -> (String, Option<Note>, Option<Id>) {
        let view = self.preview().view().clone();
        (view.left.text(), view.note, view.showing)
    }

    fn marks(&mut self) -> Vec<Id> {
        let mut m: Vec<Id> = self.preview().view().marks.keys().copied().collect();
        m.sort_by_key(|id| format!("{id:?}"));
        m
    }

    /// A frame that comes this long after the last one.
    fn wait(&mut self, seconds: u64) {
        self.wait_ms(seconds * 1000);
    }

    fn wait_ms(&mut self, ms: u64) {
        let mut time = self.world.resource_mut::<Time<Real>>();
        time.advance_by(Duration::from_millis(ms));
        self.frame();
        // The frames after it take no time.
        let mut time = self.world.resource_mut::<Time<Real>>();
        time.advance_by(Duration::ZERO);
    }

    /// Let a changed look rest until it is sent.
    fn rest(&mut self) {
        self.frame();
        if let Some((_, at)) = &mut self.preview().pending_look {
            *at = at.checked_sub(LIVE_DEBOUNCE).unwrap();
        }
        self.frame();
    }

    /// CS2 has closed and its settings are back, as the session's thread
    /// leaves it.
    fn closed(&mut self) {
        let handle = self.preview().handle();
        *lock(&handle.0.session) = None;
        *lock(&handle.0.stage) = Stage::Off;
        self.frame();
    }

    /// Without what [`RECOVERY_NOTES`] brings: every test in this program
    /// shares it, so that can be another test's.
    fn toasts(&self) -> Vec<String> {
        let mut all = self.world.resource::<Toasts>().texts();
        all.retain(|t| {
            !t.starts_with("Put back ")
                && !t.starts_with("CS2's settings from before")
                && t != WAITING_FOR_CS2
        });
        all
    }
}

#[test]
fn a_moved_key_is_older_until_play_again() {
    let mut cs2 = Open::new("cs2-play-again");
    assert_eq!(cs2.seen(), ("CS2 is open".into(), None, None));
    cs2.play(FLANK);
    let playing = ("Playing Smoke flank".to_owned(), None, Some(FLANK));
    assert_eq!(cs2.seen(), playing);
    assert!(cs2.marks().is_empty());

    let mut key = cs2.doc().paths[0].keys()[1];
    key.pos[0] += 50.0;
    cs2.doc().paths[0].replace(1, key);
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::Older));
    assert_eq!(cs2.marks(), [FLANK]);

    // Another item is selected: Play again is about the one CS2 shows.
    cs2.world.resource_mut::<Selection>().path = 1;
    let before = cs2.newest();
    let which = cs2.preview().shown().unwrap();
    assert_eq!(which.id, FLANK);
    cs2.click(Want::PlayShown(which));
    let n = cs2.newest();
    assert_eq!(n, before + 1);
    assert!(cs2.message(n).contains("Smoke flank"));
    // Sent isn't shown yet, but it needs no second click.
    assert_eq!(cs2.seen().1, None);
    assert_eq!(cs2.marks(), [FLANK]);
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    assert_eq!(cs2.seen(), playing);
    assert!(cs2.marks().is_empty());
    assert!(cs2.toasts().is_empty());
}

#[test]
fn a_new_path_is_marked_until_cs2_has_played_it() {
    let mut cs2 = Open::new("cs2-new-path");
    cs2.play(FLANK);
    cs2.doc().paths.push(path(3, "New"));
    cs2.frame();
    assert_eq!(cs2.marks(), [Id::Path(3)]);
    // What CS2 shows is as it was, so the bar has nothing to say.
    assert_eq!(cs2.seen().1, None);
    cs2.play(Id::Path(3));
    assert!(cs2.marks().is_empty());
    assert_eq!(cs2.seen().2, Some(Id::Path(3)));
}

#[test]
fn a_play_cs2_couldnt_load_changes_nothing_it_shows() {
    let mut cs2 = Open::new("cs2-load-failed");
    cs2.play(FLANK);
    let which = cs2.which(LONG);
    cs2.click(Want::PlayShown(which));
    let n = cs2.newest();
    cs2.answer(n, &[Ack::LoadFailed]);
    let (left, note, showing) = cs2.seen();
    assert_eq!(
        (left.as_str(), note, showing),
        ("Playing Smoke flank", None, Some(FLANK))
    );
    assert_eq!(cs2.toasts().len(), 1);
}

#[test]
fn a_look_waits_for_cs2s_answer_and_then_counts() {
    let mut cs2 = Open::new("cs2-look");
    let which = cs2.which(ENTRY);
    cs2.click(Want::PlayShown(which));
    let n = cs2.newest();
    cs2.doc().shots[0].fov = Some(60.0);
    cs2.rest();
    assert_eq!(cs2.newest(), n, "nothing may replace a Play not taken");

    let playing = [Ack::Received, Ack::Seeking, Ack::Playing, Ack::OnPlayer];
    cs2.answer(n, &playing);
    cs2.rest();
    assert_eq!(cs2.newest(), n + 1);
    // CS2 hasn't taken this one, so the next one waits.
    cs2.doc().shots[0].fov = Some(50.0);
    cs2.rest();
    assert_eq!(cs2.newest(), n + 1);

    cs2.answer(n + 1, &[Ack::LookApplied]);
    cs2.rest();
    assert_eq!(cs2.newest(), n + 2);
    cs2.answer(n + 2, &[Ack::LookApplied]);
    // A POV shot's own field of view reaches CS2 without a Play.
    assert_eq!(cs2.seen().1, None);
    assert!(cs2.marks().is_empty());
    // Its time doesn't.
    cs2.doc().shots[0].end = Tick(600.0);
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::Older));
}

#[test]
fn stop_leaves_the_bar_and_takes_the_note_away() {
    let mut cs2 = Open::new("cs2-stop");
    cs2.play(FLANK);
    cs2.doc().paths[0].remove(3);
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::Older));
    cs2.click(Want::Stop);
    let n = cs2.newest();
    cs2.answer(n, &[Ack::Stopped]);
    assert_eq!(cs2.seen(), ("CS2 is open".into(), None, None));
    // It is still newer than what CS2 played.
    assert_eq!(cs2.marks(), [FLANK]);
}

#[test]
fn restart_closes_cs2_and_plays_the_same_item() {
    let mut cs2 = Open::new("cs2-restart");
    cs2.play(FLANK);
    cs2.world.resource_mut::<Selection>().path = 1;
    let which = cs2.which(FLANK);
    let newest = cs2.newest();
    cs2.click(Want::Restart(which));
    // Quit is the last thing CS2 hears.
    assert!(cs2.message(newest + 1).contains("quit"));
    cs2.doc().shots[0].fov = Some(60.0);
    cs2.rest();
    assert!(!cs2.sent(newest + 2));
    assert!(cs2.preview().replaying());
    assert_eq!(cs2.preview().view().left, Left::Restarting);
    cs2.closed();
    // Not acted on here: that would open CS2.
    assert_eq!(cs2.preview().want, Some(Want::PlayShown(which)));
    assert!(cs2.preview().replaying());
    assert!(cs2.marks().is_empty());
}

#[test]
fn restart_keeps_cs2_open_for_an_item_that_wouldnt_play() {
    let mut cs2 = Open::new("cs2-restart-refused");
    cs2.play(FLANK);
    while !cs2.doc().paths[0].keys().is_empty() {
        cs2.doc().paths[0].remove(0);
    }
    let which = cs2.which(FLANK);
    let newest = cs2.newest();
    cs2.click(Want::Restart(which));
    assert!(!cs2.sent(newest + 1));
    assert!(!cs2.preview().replaying());
    assert!(cs2.seen().0.starts_with("Playing"));
    assert_eq!(cs2.toasts().len(), 1);
}

#[test]
fn an_item_deleted_while_cs2_closes_isnt_played() {
    let mut cs2 = Open::new("cs2-restart-deleted");
    cs2.play(FLANK);
    let which = cs2.which(FLANK);
    cs2.click(Want::Restart(which));
    cs2.doc().paths.remove(0);
    cs2.frame();
    // Another item gets its id.
    cs2.doc().paths.push(path(1, "Other"));
    cs2.closed();
    assert_eq!(cs2.preview().want, None);
    assert!(!cs2.preview().replaying());
    let left = cs2.preview().view().left.clone();
    assert!(
        matches!(&left, Left::Failed(t) if t.contains("deleted")),
        "{left:?}"
    );
    // × takes it away.
    cs2.wait(1);
    cs2.preview().dismiss();
    cs2.frame();
    assert_eq!(cs2.preview().view().left, Left::Closed);
}

#[test]
fn closing_sightline_during_a_restart_opens_nothing() {
    let mut cs2 = Open::new("cs2-restart-exit");
    cs2.play(FLANK);
    let which = cs2.which(FLANK);
    cs2.click(Want::Restart(which));
    cs2.preview().exit_after = true;
    cs2.closed();
    assert_eq!(cs2.preview().want, None);
}

#[test]
fn a_deleted_or_replaced_item_is_no_longer_followed() {
    let mut cs2 = Open::new("cs2-deleted");
    cs2.play(FLANK);
    cs2.doc().paths.remove(0);
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::NotFollowed(Gone::Deleted)));
    // Another item with its id is not what CS2 shows.
    cs2.doc().paths.push(path(1, "Other"));
    cs2.frame();
    let (left, note, showing) = cs2.seen();
    assert_eq!(left, "Playing Smoke flank");
    assert_eq!(note, Some(Note::NotFollowed(Gone::Deleted)));
    assert_eq!(showing, None);
    assert_eq!(cs2.preview().shown(), None);
}

#[test]
fn another_project_starts_without_marks_and_isnt_followed() {
    let mut cs2 = Open::new("cs2-other-project");
    cs2.play(FLANK);
    cs2.doc().paths.push(path(3, "New"));
    cs2.frame();
    assert_eq!(cs2.marks(), [Id::Path(3)]);
    cs2.world.resource_mut::<ProjectState>().generation += 1;
    *cs2.doc() = Document {
        paths: vec![path(1, "Theirs")],
        ..Document::default()
    };
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::NotFollowed(Gone::Reopened)));
    assert!(cs2.marks().is_empty());
}

#[test]
fn closing_cs2_clears_everything() {
    let mut cs2 = Open::new("cs2-closed");
    cs2.play(FLANK);
    cs2.doc().paths.push(path(3, "New"));
    cs2.preview()
        .note_blocked("a1", "Assistant", "add a key".into(), None);
    cs2.frame();
    assert!(matches!(cs2.seen().1, Some(Note::Blocked { .. })));
    // By its own window: nobody clicked in Sightline.
    cs2.closed();
    assert_eq!(cs2.preview().view(), &Cs2View::default());
    assert_eq!(cs2.preview().for_add_ons(), None);
    assert!(cs2.toasts().is_empty());
}

#[test]
fn a_play_tells_a_list_its_end_and_its_changes() {
    let mut cs2 = Open::new("cs2-openings");
    let sent = |In(end): In<Option<AtEnd>>, deck: Deck, mut preview: ResMut<Preview>| {
        let doc = &deck.doc;
        let item = find(doc, FLANK).unwrap();
        deck.play(&mut preview, item, end, |p| p.name = "1/3".into())
            .unwrap()
    };
    let n = cs2
        .world
        .run_system_once_with(sent, Some(AtEnd::Loop))
        .unwrap();
    assert!(cs2.message(n).contains("1/3"));
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    // The bar has the item's own name, and its look says the same end, so
    // none is sent after it.
    assert_eq!(cs2.seen().0, "Playing Smoke flank");
    cs2.rest();
    assert_eq!(cs2.newest(), n);
}

/// The item CS2 shows that this change of the project reaches, as it is asked
/// before an add-on's edit is written.
fn touches(cs2: &mut Open, change: impl Fn(&mut Document)) -> Option<Id> {
    let before = cs2.doc().clone();
    let mut after = before.clone();
    change(&mut after);
    after.tidy(None);
    let w = &cs2.world;
    w.resource::<Preview>()
        .on_air(
            w.resource::<ProjectState>().generation,
            Some(w.resource::<DemoTimeline>()),
            &w.resource::<UserSettingsFile>().settings.preview,
        )
        .touched(&before, &after)
}

fn move_a_key(p: &mut CameraPath) {
    let mut key = p.keys()[1];
    key.pos[0] += 50.0;
    p.replace(1, key);
}

#[test]
fn any_change_of_what_cs2_shows_touches_it() {
    let mut cs2 = Open::new("cs2-touched");
    assert_eq!(touches(&mut cs2, |d| move_a_key(&mut d.paths[0])), None);

    cs2.play(FLANK);
    let own: [fn(&mut Document); 4] = [
        |d| move_a_key(&mut d.paths[0]),
        |d| d.paths[0].name = "Other".into(),
        |d| d.paths[0].hold = !d.paths[0].hold,
        |d| drop(d.paths.remove(0)),
    ];
    // The project's look and names reach every item.
    let everyones: [fn(&mut Document); 3] = [
        |d| {
            let v = &mut d.render.visuals.settings;
            v.no_fog = !v.no_fog;
        },
        |d| assert!(d.names.set(STEAMID64_BASE + 1, "Somebody")),
        |d| d.render.visuals.settings.dof.on = true,
    ];
    for (n, change) in own.into_iter().chain(everyones).enumerate() {
        assert_eq!(touches(&mut cs2, change), Some(FLANK), "change {n}");
    }

    cs2.play(ENTRY);
    let shots: [fn(&mut Document); 3] = [
        |d| d.shots[0].end = Tick(600.0),
        |d| d.shots[0].fov = Some(60.0),
        |d| drop(d.shots.remove(0)),
    ];
    for (n, change) in shots.into_iter().chain(everyones).enumerate() {
        assert_eq!(touches(&mut cs2, change), Some(ENTRY), "change {n}");
    }
    // The path with the same number isn't on any more.
    for change in own {
        assert_eq!(touches(&mut cs2, change), None);
    }
}

#[test]
fn the_rest_of_the_project_doesnt_touch_what_cs2_shows() {
    use crate::project::{Folder, Item, ListItem, ListRow};
    let mut cs2 = Open::new("cs2-untouched");
    cs2.play(FLANK);
    let others: [fn(&mut Document); 7] = [
        |_| {},
        |d| move_a_key(&mut d.paths[1]),
        |d| drop(d.paths.remove(1)),
        |d| d.shots[0].fov = Some(60.0),
        |d| d.paths.push(path(3, "New")),
        // Its place in the list, or a folder around it.
        |d| {
            d.tidy(None);
            assert!(d.move_step(Item::Path(0), true));
        },
        |d| {
            d.list = vec![ListRow::Folder(Folder {
                id: 1,
                name: "Set".into(),
                items: vec![ListItem::Path(1)],
            })];
        },
    ];
    for (n, change) in others.into_iter().enumerate() {
        assert_eq!(touches(&mut cs2, change), None, "change {n}");
    }
}

/// CS2 may start on it any moment, so a Play counts from the click.
#[test]
fn a_play_not_answered_yet_is_left_alone_too() {
    let mut cs2 = Open::new("cs2-touched-unsettled");
    let flank = |d: &mut Document| move_a_key(&mut d.paths[0]);
    let long = |d: &mut Document| move_a_key(&mut d.paths[1]);
    cs2.play(FLANK);
    let which = cs2.which(LONG);
    cs2.click(Want::PlayShown(which));
    assert_eq!(touches(&mut cs2, flank), Some(FLANK));
    assert_eq!(touches(&mut cs2, long), Some(LONG));
    let n = cs2.newest();
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    assert_eq!(touches(&mut cs2, flank), None);
    assert_eq!(touches(&mut cs2, long), Some(LONG));

    // Stop counts once CS2 has taken it.
    cs2.click(Want::Stop);
    assert_eq!(touches(&mut cs2, long), Some(LONG));
    let n = cs2.newest();
    cs2.answer(n, &[Ack::Stopped]);
    assert_eq!(touches(&mut cs2, long), None);

    // Another project has nothing of what CS2 shows.
    cs2.play(FLANK);
    cs2.world.resource_mut::<ProjectState>().generation += 1;
    assert_eq!(touches(&mut cs2, flank), None);
}

#[test]
fn a_refusal_over_what_cs2_shows_goes_with_it() {
    let mut cs2 = Open::new("cs2-shown-blocked");
    cs2.play(FLANK);
    cs2.preview()
        .note_blocked("a1", "Assistant", "change Smoke flank".into(), Some(FLANK));
    cs2.frame();
    assert!(matches!(cs2.seen().1, Some(Note::ShownBlocked { .. })));
    let which = cs2.which(LONG);
    cs2.click(Want::PlayShown(which));
    assert!(!cs2.preview().blocked[0].over, "CS2 still shows it");
    let n = cs2.newest();
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    cs2.frame();
    assert_eq!(cs2.seen().1, None);
    // Nor when CS2 shows it again.
    cs2.play(FLANK);
    assert_eq!(cs2.seen().1, None);
    // One over the open CS2 has nothing to do with what it shows.
    cs2.preview()
        .note_blocked("a1", "Assistant", "add a key".into(), None);
    cs2.play(LONG);
    assert!(matches!(cs2.seen().1, Some(Note::Blocked { .. })));
}

#[test]
fn an_edit_that_may_go_through_sends_cs2_nothing() {
    let mut cs2 = Open::new("cs2-allowed-edit");
    cs2.play(FLANK);
    cs2.rest();
    let n = cs2.newest();
    let edit = |d: &mut Document| {
        move_a_key(&mut d.paths[1]);
        d.paths.push(path(3, "New"));
        d.shots[0].fov = Some(60.0);
    };
    assert_eq!(touches(&mut cs2, edit), None);
    edit(&mut cs2.doc());
    cs2.rest();
    cs2.rest();
    assert_eq!(cs2.newest(), n);
    assert!(!cs2.sent(n + 1));
    assert_eq!(
        cs2.seen(),
        ("Playing Smoke flank".into(), None, Some(FLANK))
    );
}

/// From the click on, also when CS2 is still starting: nothing is left of what
/// it was to play then, so only this keeps add-ons from changing it.
#[test]
fn a_closing_cs2_keeps_every_add_on_change_waiting() {
    use sightline_remote::{Cs2Edits, Cs2Stage};
    for stage in [Stage::Starting, Stage::Open] {
        let mut cs2 = Open::new("cs2-close-refuses");
        let handle = cs2.preview().handle();
        *lock(&handle.0.stage) = stage.clone();
        let which = cs2.which(FLANK);
        cs2.click(Want::PlayShown(which));
        let told = cs2.preview().for_add_ons().unwrap();
        assert_eq!(told.edits, Cs2Edits::ShownRefused, "{stage:?}");
        cs2.click(Want::Close);
        let told = cs2.preview().for_add_ons().unwrap();
        assert_eq!(told.stage, Cs2Stage::Closing, "{stage:?}");
        assert_eq!(told.edits, Cs2Edits::AllRefused, "{stage:?}");
        cs2.closed();
        assert_eq!(cs2.preview().for_add_ons(), None);
    }
}

#[test]
fn a_blocked_edit_makes_room_after_10_seconds_in_sightline() {
    let mut cs2 = Open::new("cs2-blocked-time");
    let window = Window {
        focused: false,
        ..Default::default()
    };
    let window = cs2.world.spawn((window, PrimaryWindow)).id();
    cs2.play(FLANK);
    let was = cs2.doc().paths[0].clone();
    cs2.doc().paths[0].remove(3);
    cs2.preview()
        .note_blocked("a1", "Assistant", "add a key".into(), None);
    cs2.frame();
    let blocked = |cs2: &mut Open| matches!(cs2.seen().1, Some(Note::Blocked { .. }));
    assert!(blocked(&mut cs2));
    // The user is in CS2 or elsewhere.
    cs2.wait(60);
    assert!(blocked(&mut cs2), "nobody saw it");

    cs2.world.get_mut::<Window>(window).unwrap().focused = true;
    cs2.wait(9);
    assert!(blocked(&mut cs2));
    cs2.wait(1);
    assert_eq!(cs2.seen().1, Some(Note::Older));
    // It comes back once the other one is gone.
    cs2.doc().paths[0] = was;
    cs2.frame();
    assert!(blocked(&mut cs2));
}

/// An add-on that tries again and again has 10 seconds in all.
#[test]
fn add_ons_that_keep_trying_cant_hold_the_bar() {
    let mut cs2 = Open::new("cs2-blocked-flood");
    let window = Window {
        focused: true,
        ..Default::default()
    };
    cs2.world.spawn((window, PrimaryWindow));
    cs2.play(FLANK);
    let was = cs2.doc().paths[0].clone();
    cs2.doc().paths[0].remove(3);
    let refuse = |cs2: &mut Open, add_on: &str, what: &str| {
        // The name is only for show.
        let name = format!("{add_on} {what}");
        cs2.preview().note_blocked(add_on, &name, what.into(), None);
    };
    let by = |cs2: &mut Open| match cs2.seen().1 {
        Some(Note::Blocked { add_on, .. }) => add_on,
        other => format!("{other:?}"),
    };
    // Two take turns, each time with something else.
    let mut held = 0;
    for i in 0..40 {
        refuse(&mut cs2, "a1", &format!("make {i} changes"));
        refuse(&mut cs2, "b2", &format!("make {i} changes"));
        cs2.wait(1);
        held += u32::from(cs2.seen().1 != Some(Note::Older));
    }
    assert!((19..=21).contains(&held), "{held} s for two add-ons");
    assert_eq!(cs2.preview().blocked.len(), 2);
    // A third one's first try still shows.
    refuse(&mut cs2, "c3", "undo a change");
    cs2.frame();
    assert_eq!(by(&mut cs2), "c3");
    // × hides it, also when it tries something else.
    cs2.wait(1);
    cs2.preview().dismiss();
    refuse(&mut cs2, "c3", "add a path");
    cs2.frame();
    assert_eq!(cs2.seen().1, Some(Note::Older));
    // With nothing else to say, the others' show again, never c3's.
    cs2.doc().paths[0] = was;
    cs2.frame();
    for add_on in ["b2", "a1"] {
        assert_eq!(by(&mut cs2), add_on);
        cs2.wait(1);
        cs2.preview().dismiss();
        cs2.frame();
    }
    for add_on in ["a1", "b2", "c3"] {
        refuse(&mut cs2, add_on, "add a shot");
        cs2.frame();
        assert_eq!(cs2.seen().1, None);
    }
    // What is kept has an end.
    for i in 0..1000 {
        refuse(&mut cs2, &format!("more {i}"), "add a path");
    }
    assert_eq!(cs2.preview().blocked.len(), MAX_BLOCKED);

    // The next CS2 starts afresh.
    cs2.closed();
    let handle = cs2.preview().handle();
    *lock(&handle.0.stage) = Stage::Starting;
    refuse(&mut cs2, "c3", "add a path");
    cs2.frame();
    assert_eq!(by(&mut cs2), "c3");
}

/// An open CS2 that shows an older path, with Sightline's window in front.
fn older_in_front(name: &str) -> Open {
    let mut cs2 = Open::new(name);
    let window = Window {
        focused: true,
        ..Default::default()
    };
    cs2.world.spawn((window, PrimaryWindow));
    cs2.play(FLANK);
    cs2.doc().paths[0].remove(3);
    cs2.frame();
    cs2
}

/// The add-on the bar's note is about; "" for any other note or none.
fn blocked_by(cs2: &mut Open) -> String {
    let note = cs2.seen().1;
    note.as_ref().and_then(Note::refused).unwrap_or("").into()
}

#[test]
fn a_blocked_edit_shows_again_after_a_quiet_minute() {
    let mut cs2 = older_in_front("cs2-blocked-again");
    let refuse = |cs2: &mut Open, add_on: &str| {
        cs2.preview()
            .note_blocked(add_on, add_on, "undo".into(), None);
    };
    refuse(&mut cs2, "a1");
    cs2.frame();
    cs2.wait(10);
    assert_eq!(cs2.seen().1, Some(Note::Older));
    // Every try starts the minute again.
    for _ in 0..5 {
        refuse(&mut cs2, "a1");
        cs2.frame();
        assert_eq!(cs2.seen().1, Some(Note::Older));
        cs2.wait(59);
    }
    cs2.wait(1);
    assert_eq!(cs2.seen().1, Some(Note::Older), "nothing new to say");
    refuse(&mut cs2, "a1");
    cs2.frame();
    assert_eq!(blocked_by(&mut cs2), "a1");
    // Its 10 seconds are its own, whoever else tries.
    refuse(&mut cs2, "b2");
    cs2.wait(9);
    assert_eq!(blocked_by(&mut cs2), "a1");
    cs2.wait(1);
    assert_eq!(blocked_by(&mut cs2), "b2");
    cs2.wait(10);
    assert_eq!(cs2.seen().1, Some(Note::Older));

    // With nothing else to say, the one that tried last shows.
    cs2.doc().paths[0] = path(1, "Smoke flank");
    cs2.frame();
    assert_eq!(blocked_by(&mut cs2), "b2");
    cs2.wait(2);
    refuse(&mut cs2, "a1");
    cs2.frame();
    assert_eq!(blocked_by(&mut cs2), "a1");
    // Two that take turns leave time for ×, and it holds after a minute.
    for add_on in ["b2", "a1", "b2"] {
        refuse(&mut cs2, add_on);
        cs2.wait_ms(300);
        assert_eq!(blocked_by(&mut cs2), "a1");
    }
    cs2.preview().dismiss();
    cs2.wait(60);
    refuse(&mut cs2, "a1");
    cs2.frame();
    assert_eq!(blocked_by(&mut cs2), "b2");
}

/// The second click of a double click, or one just as the note changes.
#[test]
fn a_cross_waits_until_its_note_could_be_read() {
    let mut cs2 = older_in_front("cs2-cross-waits");
    for add_on in ["a1", "b2"] {
        cs2.preview()
            .note_blocked(add_on, add_on, "undo".into(), None);
    }
    cs2.frame();
    for (add_on, next) in [("a1", "b2"), ("b2", "")] {
        assert_eq!(blocked_by(&mut cs2), add_on);
        for ms in [0, 400] {
            cs2.wait_ms(ms);
            cs2.preview().dismiss();
            cs2.frame();
            assert_eq!(blocked_by(&mut cs2), add_on, "{ms}");
        }
        cs2.wait_ms(100);
        cs2.preview().dismiss();
        cs2.frame();
        assert_eq!(blocked_by(&mut cs2), next);
    }
}

#[test]
fn a_click_on_an_add_ons_note_never_hides_that_cs2_failed() {
    let mut cs2 = older_in_front("cs2-cross-failed");
    cs2.preview().note_blocked("a1", "A", "undo".into(), None);
    cs2.frame();
    cs2.wait(1);
    assert_eq!(blocked_by(&mut cs2), "a1");
    // It fails while the note is still on screen.
    let handle = cs2.preview().handle();
    *lock(&handle.0.stage) = Stage::Failed("no room.".into());
    cs2.preview().dismiss();
    cs2.frame();
    let failed = "Couldn't open CS2: no room.";
    assert_eq!(cs2.seen().0, failed);
    cs2.preview().dismiss();
    cs2.frame();
    assert_eq!(cs2.seen().0, failed, "it has only just come");
    cs2.wait(1);
    cs2.preview().dismiss();
    cs2.frame();
    assert_eq!(cs2.preview().view().left, Left::Closed);
}

/// No other reason and no other item gives an add-on a new start.
#[test]
fn a_refusal_over_what_cs2_shows_cant_hold_the_bar_either() {
    let refuse = |cs2: &mut Open, add_on: &str, on: Option<Id>| {
        cs2.preview()
            .note_blocked(add_on, add_on, "change it".into(), on);
    };
    // Whatever CS2 shows, it is older than the project's.
    let play = |cs2: &mut Open, id: Id| {
        cs2.play(id);
        let i = usize::from(id == LONG);
        move_a_key(&mut cs2.doc().paths[i]);
        cs2.frame();
        let (_, note, showing) = cs2.seen();
        assert_eq!((note, showing), (Some(Note::Older), Some(id)));
    };
    let mut cs2 = older_in_front("cs2-shown-blocked-flood");
    cs2.doc().paths[0] = path(1, "Smoke flank");
    let mut held = 0;
    for round in 0..6 {
        // CS2 shows the other one now, so the note before is over.
        let on = if round % 2 == 0 { FLANK } else { LONG };
        play(&mut cs2, on);
        for i in 0..4 {
            refuse(&mut cs2, "a1", (i % 2 == 0).then_some(on));
            // On screen before the second passes.
            cs2.frame();
            cs2.wait(1);
            held += u32::from(cs2.seen().1 != Some(Note::Older));
        }
        // It ends with one that goes when CS2 shows something else.
        refuse(&mut cs2, "a1", Some(on));
    }
    assert!((9..=11).contains(&held), "{held} s for one add-on");
    assert_eq!(cs2.preview().blocked.len(), 1);
    cs2.wait(60);
    refuse(&mut cs2, "a1", Some(LONG));
    cs2.frame();
    assert_eq!(blocked_by(&mut cs2), "a1", "after a quiet minute");

    // The one that tried last shows, with time for ×.
    let mut cs2 = older_in_front("cs2-shown-blocked-turns");
    cs2.doc().paths[0] = path(1, "Smoke flank");
    cs2.play(FLANK);
    for add_on in ["a1", "b2"] {
        refuse(&mut cs2, add_on, Some(FLANK));
        cs2.frame();
        cs2.wait(10);
        assert_eq!(blocked_by(&mut cs2), add_on);
    }
    refuse(&mut cs2, "a1", Some(FLANK));
    cs2.frame();
    refuse(&mut cs2, "b2", Some(FLANK));
    for shows in ["a1", "b2"] {
        assert_eq!(blocked_by(&mut cs2), shows);
        cs2.wait_ms(300);
        cs2.preview().dismiss();
        cs2.frame();
        assert_eq!(blocked_by(&mut cs2), shows, "it has only just come");
        cs2.wait_ms(300);
        cs2.preview().dismiss();
        cs2.frame();
    }
    // × stays, for either reason and for either item.
    for (shows, on) in [
        (FLANK, Some(FLANK)),
        (FLANK, None),
        (LONG, Some(LONG)),
        (FLANK, Some(FLANK)),
    ] {
        cs2.play(shows);
        refuse(&mut cs2, "a1", on);
        cs2.frame();
        let (_, note, showing) = cs2.seen();
        assert_eq!((note, showing), (None, Some(shows)), "{on:?}");
    }
}

#[test]
fn an_add_ons_name_doesnt_read_as_sightlines_words() {
    let mut cs2 = Open::new("cs2-blocked-name");
    let name = "CS2 needs a restart\". Sightline\n";
    cs2.preview()
        .note_blocked("a1", name, "add a path".into(), None);
    cs2.frame();
    let note = cs2.seen().1.unwrap();
    assert_eq!(
        note.text(),
        "The add-on \"CS2 needs a restart'. Sightline\u{FFFD}\" couldn't add a path while CS2 is \
         open."
    );
}

#[test]
fn a_failed_restart_is_told_in_the_bars_own_words() {
    let mut cs2 = Open::new("cs2-restart-failed");
    cs2.closed();
    for why in ["Play in CS2: no room.", "no room."] {
        cs2.preview().restart_failed(why);
        cs2.frame();
        assert_eq!(cs2.seen().0, "Couldn't restart CS2: no room.");
    }
}

#[test]
fn a_restart_is_over_once_the_new_cs2_closes() {
    let mut cs2 = Open::new("cs2-restart-closes");
    let handle = cs2.preview().handle();
    let stage = |s: Stage| *lock(&handle.0.stage) = s;
    cs2.play(FLANK);
    let which = cs2.which(FLANK);
    cs2.click(Want::Restart(which));
    // The old one closes.
    stage(Stage::Closing);
    cs2.frame();
    assert_eq!(cs2.preview().view().left, Left::Restarting);
    cs2.closed();
    assert_eq!(cs2.preview().view().left, Left::Restarting);
    // The new one, as if Sightline had acted on the Play.
    cs2.preview().want = None;
    stage(Stage::Starting);
    cs2.frame();
    assert_eq!(cs2.preview().view().left, Left::Restarting);
    // It closes before it is ready.
    stage(Stage::Closing);
    cs2.frame();
    assert_eq!(cs2.preview().view().left, Left::Closing);
    cs2.closed();
    assert_eq!(cs2.preview().view().left, Left::Closed);
}

/// A deleted item's number isn't used again (`History::number_new`), so the
/// marks can go by it.
#[test]
fn a_path_added_after_a_delete_is_new_and_an_undone_delete_isnt_marked() {
    use crate::project::History;
    /// What `editor::settle_history` does with the document in a frame.
    fn settle(cs2: &mut Open, history: &mut History) {
        let mut doc = cs2.doc();
        doc.tidy(None);
        assert!(history.number_new(&mut doc));
        history.commit(&doc);
        cs2.frame();
    }
    let mut cs2 = Open::new("cs2-number-again");
    let mut history = History::default();
    cs2.doc().tidy(None);
    history.reset(&cs2.doc());

    // The path with the highest number.
    cs2.doc().paths.remove(1);
    settle(&mut cs2, &mut history);
    cs2.doc().paths.push(path(0, "New"));
    settle(&mut cs2, &mut history);
    let marks = cs2.preview().view().marks.clone();
    assert_eq!(
        marks.into_iter().collect::<Vec<_>>(),
        [(Id::Path(3), Mark::New)]
    );

    assert!(history.undo(&mut cs2.doc()), "the new path");
    assert!(history.undo(&mut cs2.doc()), "the delete");
    settle(&mut cs2, &mut history);
    assert_eq!(cs2.doc().paths[1].id, 2);
    assert!(cs2.marks().is_empty());
}

#[test]
fn close_cs2_shows_at_once() {
    let mut cs2 = Open::new("cs2-close");
    cs2.play(FLANK);
    cs2.doc().paths.push(path(3, "New"));
    cs2.click(Want::Close);
    assert_eq!(cs2.preview().view().left, Left::Closing);
    assert_eq!(cs2.seen().1, None);
    assert!(cs2.marks().is_empty());
    cs2.closed();
    assert_eq!(cs2.preview().view(), &Cs2View::default());
}

/// "Play it again" is for a single shot: in a list it would never end.
#[test]
fn a_list_goes_on_though_settings_say_play_it_again() {
    let mut cs2 = Open::new("cs2-list-at-end");
    cs2.world
        .resource_mut::<UserSettingsFile>()
        .settings
        .preview
        .at_end = AtEnd::Loop;
    cs2.play(FLANK);
    let n = cs2.newest();
    assert!(cs2.message(n).contains(r#""at_end":"Loop""#));

    cs2.list_frame(Some(Want::PlayList(Source::List, None)));
    let n = cs2.newest();
    let first = cs2.message(n);
    assert!(first.contains(r#""at_end":"Pause""#), "{first}");
    assert!(first.contains(r#""paused":false"#), "{first}");
    assert!(first.contains(r#""keep_other_demo":false"#), "{first}");
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    // Its Looks say the same end, so none is sent for that.
    cs2.rest();
    assert_eq!(cs2.newest(), n);

    // The next one leaves a demo loaded by hand alone.
    cs2.answer(n, &[Ack::Ended]);
    cs2.list_frame(None);
    assert_eq!(cs2.newest(), n + 1);
    let second = cs2.message(n + 1);
    assert!(second.contains(r#""at_end":"Pause""#), "{second}");
    assert!(second.contains(r#""keep_other_demo":true"#), "{second}");
    assert!(cs2.toasts().is_empty(), "{:?}", cs2.toasts());
}

/// CS2 stays open then, so the list goes on, and the user is told why.
#[test]
fn a_refused_restart_or_play_leaves_the_list_alone() {
    let mut cs2 = Open::new("cs2-list-restart-refused");
    cs2.list_frame(Some(Want::PlayList(Source::List, None)));
    let n = cs2.newest();
    cs2.answer(n, &[Ack::Received, Ack::Seeking, Ack::Playing]);
    let which = cs2.which(FLANK);
    let keys = cs2.doc().paths[0].clone();
    while !cs2.doc().paths[0].keys().is_empty() {
        cs2.doc().paths[0].remove(0);
    }
    for (want, says) in [
        (Want::Restart(which), "Couldn't restart CS2: "),
        (Want::PlaySelected, ""),
    ] {
        let before = cs2.toasts().len();
        cs2.list_frame(Some(want));
        assert_eq!(cs2.newest(), n, "{want:?}: nothing was sent");
        assert!(cs2.preview().alive());
        let toasts = cs2.toasts();
        assert_eq!(toasts.len(), before + 1, "{want:?}: {toasts:?}");
        let said = toasts.last().unwrap();
        assert!(said.starts_with(says), "{said}");
        assert!(!said.contains("Play in CS2: ") || says.is_empty(), "{said}");
        let list = |cs2: &mut Open| cs2.preview().list.as_ref().is_some_and(|l| l.running());
        assert!(list(&mut cs2), "{want:?}");
    }
    cs2.answer(n, &[Ack::Ended]);
    cs2.list_frame(None);
    assert_eq!(cs2.newest(), n + 1, "the next shot");

    // One that goes through ends it, and the shots don't come after it.
    cs2.doc().paths[0] = keys;
    cs2.list_frame(Some(Want::Restart(which)));
    assert!(cs2.preview().list.is_none());
    assert_eq!(cs2.preview().view().left, Left::Restarting);
}

/// Listing the session's folder costs CS2 time per file (research §27.13).
#[test]
fn a_long_list_keeps_the_folder_small() {
    let mut cs2 = Open::new("cs2-list-folder");
    {
        let mut doc = cs2.doc();
        let shot = doc.shots[0].clone();
        doc.paths = (1..=50).map(|i| path(i, &format!("Path {i}"))).collect();
        doc.shots = (1..=50)
            .map(|i| {
                let mut s = shot.clone();
                s.id = i;
                s.name = format!("Shot {i}");
                s
            })
            .collect();
    }
    let empty = cs2.files();
    let before = cs2.newest();
    cs2.list_frame(Some(Want::PlayList(Source::List, None)));
    let (mut most, mut written) = (0, BTreeSet::new());
    for i in 1..=100 {
        let n = cs2.newest();
        assert_eq!(n, before + i, "one message a shot");
        let pov = cs2.message(n).contains(r#""kind":"pov""#);
        let mut acks = vec![Ack::Received, Ack::Seeking, Ack::Playing];
        if pov {
            acks.push(Ack::OnPlayer);
        }
        // `preview_test.js` checks these against the script itself. It says
        // `replaced` of the last Play though that has ended.
        if i > 1 {
            cs2.write(n - 1, &[Ack::Replaced]);
        }
        cs2.write(n, &acks);
        // The fullest moment: Sightline removes the last shot's files once it
        // sees an answer to this one.
        let full = cs2.files();
        most = most.max(full.len() - empty.len());
        written.extend(full);
        cs2.list_frame(None);
        cs2.answer(n, &[Ack::Ended]);
        written.extend(cs2.files());
        cs2.list_frame(None);
    }
    assert_eq!(cs2.newest(), before + 100);
    // Its message, a path's campath or a player's `onplayer`, and CS2's five
    // other answers; nothing replaces the last shot.
    assert_eq!(written.difference(&empty).count(), 699);
    // All of the last shot's, and this one's but `ended` and `replaced`.
    assert_eq!(most, 12);
    assert!(cs2.preview().list.as_ref().is_none_or(|l| !l.running()));
    assert!(cs2.toasts().is_empty(), "{:?}", cs2.toasts());
}
