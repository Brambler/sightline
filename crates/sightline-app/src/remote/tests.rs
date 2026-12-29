//! What every request does, on a small made-up match, without Bevy: the
//! checks, the edits, undo, the search, pictures' plans and the review.

use std::cell::RefCell;
use std::sync::OnceLock;

use serde_json::json;
use sightline_core::bvh::Budget;
use sightline_core::pov::STEAMID64_BASE;
use sightline_core::visuals::{HudMode, ShowOn};
use sightline_core::{CameraKey, PovShot, Tick};
use sightline_demo::{
    AreaEffect, DemoInfo, EffectKind, KillEvent, NO_AGENT, Player, PlayerSample, RoundSpan,
    Team as DemoTeam, Timeline,
};
use sightline_hlae::preview::PreviewOptions;
use sightline_remote::{
    CameraSpec, Change, Cs2Edits, Cs2Info, Cs2Stage, Edited, Frames, Guard, HIDDEN_NAME, IssueKind,
    Item, MAX_PATH_MINUTES, MAX_PATHS, MAX_PICTURE_HEIGHT, MAX_PICTURE_PIXELS, MapState,
    MomentKind, Moments, Refusal, Request, Response, Review, Show, Status, WallState,
};

use super::activity::Activity;
use super::dispatch::{Busy, Ctx, Facts, Own, PicturePlan, Session, Step, apply};
use super::edit::SELECTED;
use super::trust::Grants;
use crate::camera::{FlyCam, PathView, ViewMode};
use crate::editor::Selection;
use crate::follow_aim::FollowAims;
use crate::playback::Playback;
use crate::preview::{Id, Preview};
use crate::project::{Document, History, ListRow};

pub(super) const ME: u64 = STEAMID64_BASE + 1;

fn team(p: u16) -> DemoTeam {
    if p == 0 { DemoTeam::T } else { DemoTeam::Ct }
}

/// Player 0 walks along +x looking along +x (yaw 0). Player `p` stands 300
/// units ahead of tick 500's player 0, `p` * 40 to the side.
fn sample(p: u16, t: i32, alive: bool) -> PlayerSample {
    let pos = if p == 0 {
        [t as f32 * 0.5, 0.0, 0.0]
    } else {
        [900.0, f32::from(p - 1) * 40.0, 0.0]
    };
    PlayerSample {
        player: p,
        team: team(p),
        alive,
        pos,
        pitch: 0.0,
        yaw: 0.0,
        body_yaw: 0.0,
        agent: NO_AGENT,
        weapon: sightline_demo::weapon::NO_WEAPON,
        crouched: false,
        airborne: false,
        eye_height: sightline_demo::STANDING_EYE,
    }
}

/// Ticks 0 to 2000 at 64 a second, one round live at 100. Player 0 kills 1,
/// 2 and 3 with an AWP at 600, 700 and 800; player 4 kills player 0 with an
/// AK at 1500. Player 5 is a bot.
pub(super) fn demo() -> Timeline {
    let players = (0..6)
        .map(|i: u64| Player {
            name: format!("Name{i}\u{7}"),
            steamid: (i != 5).then_some(ME + i),
            crosshair: None,
        })
        .collect();
    let deaths = [(1, 600), (2, 700), (3, 800), (0, 1500)];
    let mut rows = Vec::new();
    for t in (0..=2000).step_by(2) {
        for p in 0..6u16 {
            let dead = deaths.iter().any(|(q, d)| *q == p && t >= *d);
            rows.push((t, sample(p, t, !dead)));
        }
    }
    let round = RoundSpan {
        num: 1,
        start_tick: Some(0),
        freeze_end_tick: Some(100),
        end_tick: 1900,
        official_end_tick: None,
        winner: DemoTeam::T,
    };
    let info = DemoInfo {
        map_name: "de_test".into(),
        ..DemoInfo::default()
    };
    let mut tl = Timeline::new(info, players, rows, vec![], vec![], vec![round]);
    let kill = |tick, a: u16, v: u16, weapon: &str| KillEvent {
        tick,
        attacker: Some(a),
        victim: Some(v),
        attacker_team: team(a),
        victim_team: team(v),
        weapon: weapon.into(),
        headshot: false,
    };
    tl.kills = vec![
        kill(600, 0, 1, "awp"),
        kill(700, 0, 2, "awp"),
        kill(800, 0, 3, "awp"),
        kill(1500, 4, 0, "ak47"),
    ];
    tl
}

struct World {
    tl: Timeline,
    doc: Document,
    sel: Selection,
    history: History,
    playback: Playback,
    cam: FlyCam,
    view: PathView,
    grants: Grants,
    session: Session,
    own: Own,
    /// The connected add-on.
    install: &'static str,
    busy: Busy,
    me: Option<u64>,
    trial: Option<PovShot>,
    map: MapState,
    cannot_record: Option<&'static str>,
    moments: OnceLock<Vec<sightline_demo::highlights::Moment>>,
    aims: FollowAims,
    /// What one request may spend, and what the last one did.
    work: u64,
    spent: u64,
    wall: Option<crate::wall_check::WallCheck>,
    /// Bodies captured in CS2.
    bodies: Option<sightline_demo::ragdoll::Bodies>,
    dead_players: bool,
    /// The last request asked for the map's geometry.
    wanted: bool,
    preview: Preview,
    options: PreviewOptions,
    /// What CS2 shows that the last request would have changed.
    shown: Option<Id>,
}

impl World {
    fn new() -> Self {
        let doc = Document::default();
        let mut history = History::default();
        history.reset(&doc);
        let mut session = Session::default();
        session.refresh(&history, 1, || "a".repeat(32));
        Self {
            tl: demo(),
            doc,
            sel: Selection::default(),
            history,
            playback: Playback {
                tick: Tick::new(500.0),
                ..Default::default()
            },
            cam: FlyCam::default(),
            view: PathView::default(),
            grants: Grants {
                edit: true,
                ..Default::default()
            },
            session,
            own: Own::default(),
            install: "one",
            busy: Busy::default(),
            me: None,
            trial: None,
            map: MapState::Ready,
            cannot_record: None,
            moments: OnceLock::new(),
            aims: FollowAims::default(),
            work: sightline_core::impact::REQUEST_WORK,
            spent: 0,
            wall: None,
            bodies: None,
            dead_players: true,
            wanted: false,
            preview: Preview::default(),
            options: PreviewOptions::default(),
            shown: None,
        }
    }

    fn step(&mut self, req: &Request, guard: Option<&Guard>) -> Step {
        (self.own).follow(&self.history, self.install);
        let mut cx = Ctx {
            tl: Some(&self.tl),
            doc: &mut self.doc,
            sel: &mut self.sel,
            history: &mut self.history,
            playback: &mut self.playback,
            cam: &mut self.cam,
            view: &mut self.view,
            grants: self.grants,
            session: &self.session,
            own: &mut self.own,
            busy: self.busy,
            facts: Facts {
                app_version: "test",
                map: self.map,
                cannot_record: self.cannot_record,
                me: self.me,
                trial: self.trial.as_ref(),
                wall: self.wall.as_ref(),
                bodies: self.bodies.as_ref(),
                dead_players: self.dead_players,
                ..Facts::default()
            },
            moments: &self.moments,
            aims: RefCell::new(&mut self.aims),
            work: Budget::new(self.work, None).into(),
            want_geometry: false,
            on_air: self.preview.on_air(0, None, &self.options),
            shown: None,
        };
        let step = apply(req, guard, &mut cx);
        self.wanted = cx.want_geometry;
        self.spent = cx.work.borrow().spent();
        self.shown = cx.shown;
        step
    }

    fn guard(&self) -> Guard {
        self.session.guard(&self.history)
    }

    fn send_with(&mut self, req: Request, guard: Option<Guard>) -> Result<Response, Refusal> {
        match self.step(&req, guard.as_ref()) {
            Step::Reply(r) => r,
            Step::Picture(_) => panic!("a picture"),
        }
    }

    fn send(&mut self, req: Request) -> Result<Response, Refusal> {
        let g = self.guard();
        self.send_with(req, Some(g))
    }

    /// An edit written as an add-on writes it.
    fn edit(&mut self, changes: serde_json::Value) -> Result<Edited, Refusal> {
        let changes = serde_json::from_value(changes).unwrap();
        let request = None;
        self.send(Request::Edit { changes, request }).map(edited)
    }

    fn status(&mut self) -> Status {
        match self.send(Request::Status { detail: false }) {
            Ok(Response::Status(s)) => *s,
            other => panic!("{other:?}"),
        }
    }

    fn moments(&mut self, search: serde_json::Value) -> Result<Moments, Refusal> {
        let q = serde_json::from_value(search).unwrap();
        match self.send(Request::Moments(q))? {
            Response::Moments(m) => Ok(m),
            other => panic!("{other:?}"),
        }
    }

    fn review(&mut self, item: Item, subject: Option<u16>) -> Result<Review, Refusal> {
        let item = Some(item);
        let draft = vec![];
        match self.send(Request::Review {
            item,
            subject,
            draft,
        })? {
            Response::Review(r) => Ok(*r),
            other => panic!("{other:?}"),
        }
    }

    fn picture(&mut self, camera: CameraSpec, frames: Frames) -> Result<PicturePlan, Refusal> {
        let g = self.guard();
        let req = Request::Picture {
            camera,
            frames,
            hud: None,
            width: None,
            draft: vec![],
        };
        match self.step(&req, Some(&g)) {
            Step::Picture(p) => Ok(*p),
            Step::Reply(r) => Err(r.expect_err("a picture isn't answered at once")),
        }
    }

    /// The user edits the project by hand, and it settles.
    fn user_edit(&mut self, f: impl FnOnce(&mut Document)) {
        f(&mut self.doc);
        self.doc.tidy(None);
        self.history.number_new(&mut self.doc);
        self.history.commit(&self.doc);
    }

    fn everything(&self) -> (Document, Selection, Guard, Playback, FlyCam, PathView) {
        (
            self.doc.clone(),
            self.sel.clone(),
            self.guard(),
            self.playback.clone(),
            self.cam.clone(),
            self.view.clone(),
        )
    }
}

fn edited(r: Response) -> Edited {
    match r {
        Response::Edited(e) => e,
        other => panic!("{other:?}"),
    }
}

fn code<T: std::fmt::Debug>(r: Result<T, Refusal>) -> String {
    r.expect_err("refused").code
}

fn key(tick: i64, x: f64) -> serde_json::Value {
    json!({"tick": tick, "pose": {"pos": [x, 0, 100], "angles": {"pitch": 0, "yaw": 0}, "fov": 90}})
}

/// A straight linear path along +x from tick 400 to 800.
fn a_path(w: &mut World) -> u32 {
    let e = w
        .edit(
            json!([{"do": "path_new", "name": "Dolly", "keys": [key(400, 0.0), key(800, 200.0)]}]),
        )
        .unwrap();
    e.paths[0].id
}

fn a_follow_shot(w: &mut World) -> u32 {
    let e = w
        .edit(json!([{"do": "shot_new", "moment": 0, "follow": {"framing": "chase"}}]))
        .unwrap();
    e.shots[0].id
}

// ---- who may do what ---------------------------------------------------------

#[test]
fn looking_needs_no_grant_and_the_rest_its_own() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let seek = Request::Seek {
        tick: Some(700.0),
        round: None,
        seconds: None,
    };
    let edit = json!([{"do": "path_set", "path": path, "name": "x"}]);
    w.grants.edit = false;
    let before = w.everything();
    assert_eq!(code(w.send(seek.clone())), "steer_not_allowed");
    assert_eq!(code(w.edit(edit.clone())), "edit_not_allowed");
    assert_eq!(code(w.send(Request::Undo)), "edit_not_allowed");
    // Looking still works.
    w.status();
    w.moments(json!({})).unwrap();
    w.review(Item::Path(path), None).unwrap();
    w.picture(CameraSpec::Path { path }, Frames::Playhead)
        .unwrap();
    assert_eq!(w.everything(), before);
    w.grants.steer = true;
    w.send(seek).unwrap();
    assert_eq!(code(w.edit(edit.clone())), "edit_not_allowed");
    // Editing includes steering.
    w.grants.steer = false;
    w.grants.edit = true;
    w.edit(edit).unwrap();
    w.send(Request::View {
        show: Show::Path(path),
    })
    .unwrap();
    assert_eq!(w.view.mode(), ViewMode::Path);
}

#[test]
fn names_are_sent_only_when_shared() {
    let mut w = World::new();
    w.doc.names.set(ME, "Custom");
    let text = |s: &Status| serde_json::to_string(s).unwrap();
    let s = w.status();
    assert!(
        s.players
            .iter()
            .all(|p| p.name.is_none() && p.steamid.is_none())
    );
    assert!(!text(&s).contains("Name") && !text(&s).contains("Custom"));
    assert!(!text(&s).contains(&ME.to_string()));
    let m = w.moments(json!({"player": 0})).unwrap();
    assert!(m.moments.iter().all(|m| m.name.is_none()));
    w.grants.names = true;
    let s = w.status();
    assert_eq!(s.players[0].name.as_deref(), Some("Name0\u{FFFD}"));
    assert_eq!(s.players[0].custom_name.as_deref(), Some("Custom"));
    assert_eq!(s.players[0].steamid, Some(ME.to_string()));
    assert!(s.players[5].bot);
}

fn track(w: &mut World, ask: serde_json::Value) -> Result<sightline_remote::Track, Refusal> {
    match w.send(Request::Track(serde_json::from_value(ask).unwrap()))? {
        Response::Track(t) => Ok(t),
        other => panic!("{other:?}"),
    }
}

/// Where everybody goes over a play, in one reply, while the user is doing
/// something else, and without a name.
#[test]
fn a_whole_play_is_read_without_moving_anything() {
    let mut w = World::new();
    w.grants = Grants::default();
    w.doc.names.set(ME, "Custom");
    w.playback.playing = true;
    w.busy.pointer = true;
    let before = w.everything();
    let t = track(&mut w, json!({"moment": 0})).unwrap();
    assert_eq!(w.everything(), before);
    let who: Vec<u16> = t.players.iter().map(|p| p.player).collect();
    assert_eq!(who, [0, 1, 2, 3], "the player and their victims");
    assert_eq!(t.kills.len(), 3);
    // Player 0 walks straight: the ends and the kills say it all.
    let ticks: Vec<i64> = t.players[0].rows.iter().map(|r| r[0]).collect();
    assert_eq!(ticks, [t.from, 600, 700, 800, t.to]);
    assert_eq!(t.players[0].rows[1], [600, 300, 0, 64, 0, 0]);
    // A victim's rows end where the demo last has them alive (it has every
    // second tick here).
    assert_eq!(t.players[1].rows.last().unwrap()[0], 598);
    let text = serde_json::to_string(&t).unwrap();
    assert!(!text.contains("Name") && !text.contains("Custom"));

    // Everyone alive in a stretch, or only those asked for.
    let t = track(&mut w, json!({"from": 900, "to": 1000})).unwrap();
    let who: Vec<u16> = t.players.iter().map(|p| p.player).collect();
    assert_eq!(who, [0, 4, 5]);
    assert_eq!(t.players[2].rows.len(), 2, "the bot stands still");
    let t = track(&mut w, json!({"from": 500, "to": 700, "players": [2]})).unwrap();
    assert_eq!((t.players.len(), t.kills.len()), (1, 1));

    for (ask, want) in [
        (json!({}), "track"),
        (json!({"from": 5}), "track"),
        (json!({"from": 5, "to": 5}), "track"),
        (json!({"from": 5, "to": 9000}), "outside_demo"),
        (json!({"moment": 99}), "no_moment"),
        (json!({"from": 5, "to": 9, "players": [6]}), "no_player"),
    ] {
        assert_eq!(code(track(&mut w, ask.clone())), want, "{ask}");
    }
    w.busy.loading = true;
    assert_eq!(code(track(&mut w, json!({"from": 5, "to": 9}))), "busy");
}

/// A straight line between two rows means what it says when somebody turns
/// past 180 degrees, and nobody is given the side they had before a swap.
#[test]
fn a_turn_past_180_and_a_side_swap_read_as_they_happened() {
    let mut w = World::new();
    let mut rows = Vec::new();
    for t in (0..=2000).step_by(2) {
        let mut s = sample(4, t, true);
        // From 100 degrees, slowly round to 460, as the demo writes it.
        s.yaw = (100.0 + t as f32 * 0.18 + 180.0).rem_euclid(360.0) - 180.0;
        s.team = if t < 1000 { DemoTeam::Ct } else { DemoTeam::T };
        rows.push((t, s));
    }
    let (info, players) = (w.tl.info.clone(), w.tl.players.clone());
    w.tl = Timeline::new(info, players, rows, vec![], vec![], vec![]);
    let t = track(&mut w, json!({"from": 0, "to": 2000})).unwrap();
    use sightline_remote::Team;
    let sides: Vec<_> = t.players.iter().map(|p| (p.player, p.team)).collect();
    assert_eq!(sides, [(4, Some(Team::Ct)), (4, Some(Team::T))]);
    let first = &t.players[0].rows;
    assert!(first.len() < 9, "{first:?}");
    for r in first {
        let real = 100.0 + r[0] as f64 * 0.18;
        assert!((r[5] as f64 - real).abs() <= 1.0, "{r:?}, really {real}");
    }
}

/// Too much for one reply is refused with a way out, never cut.
#[test]
fn a_stretch_too_long_or_too_busy_is_refused() {
    let mut w = World::new();
    let mut rows = Vec::new();
    for t in (0..=8000).step_by(2) {
        let mut s = sample(4, t, true);
        s.yaw = if t % 8 < 4 { 0.0 } else { 90.0 };
        rows.push((t, s));
    }
    let (info, players) = (w.tl.info.clone(), w.tl.players.clone());
    w.tl = Timeline::new(info, players, rows, vec![], vec![], vec![]);
    let r = track(&mut w, json!({"from": 0, "to": 7000})).unwrap_err();
    assert_eq!(r.code, "stretch");
    assert!(r.message.contains("seconds") && r.next_step().contains("shorter"));
    let r = track(&mut w, json!({"from": 0, "to": 3000})).unwrap_err();
    assert!(r.code == "stretch" && r.message.contains("rows"), "{r:?}");
    track(&mut w, json!({"from": 0, "to": 400})).unwrap();
}

fn drafted(w: &mut World, item: Option<Item>, draft: serde_json::Value) -> Result<Review, Refusal> {
    let draft = serde_json::from_value(draft).unwrap();
    let subject = Some(0);
    match w.send(Request::Review {
        item,
        subject,
        draft,
    })? {
        Response::Review(r) => Ok(*r),
        other => panic!("{other:?}"),
    }
}

/// An add-on that may only look sees what its change would look like. Nothing
/// of it stays anywhere, and making the change gives exactly what was shown.
#[test]
fn a_draft_shows_what_the_edit_would_make_and_leaves_no_trace() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let look_only = |w: &mut World, on: bool| w.grants.edit = !on;
    let lists = [
        json!([{"do": "path_new", "name": "Wide", "keys": [key(500, 0.0), key(900, 90.0)]}]),
        json!([{"do": "shot_new", "moment": 0, "follow": {"framing": "chase"}}]),
        json!([{"do": "key_set", "path": path, "key": 800, "tick": 900, "fov": 40}]),
    ];
    for list in lists {
        look_only(&mut w, true);
        let before = (w.everything(), w.history.can_undo(&w.doc), w.doc.clone());
        let d = drafted(&mut w, None, list.clone()).unwrap();
        let plan = |w: &mut World, camera, draft: serde_json::Value| {
            let req = Request::Picture {
                camera,
                frames: Frames::Spread {
                    count: 4,
                    from: None,
                    to: None,
                },
                hud: None,
                width: None,
                draft: serde_json::from_value(draft).unwrap(),
            };
            let g = w.guard();
            match w.step(&req, Some(&g)) {
                Step::Picture(p) => *p,
                Step::Reply(r) => panic!("{r:?}"),
            }
        };
        let shown = plan(&mut w, CameraSpec::Current, list.clone());
        assert!(d.draft && shown.draft);
        assert!(shown.caption.starts_with("A draft, not in the project."));
        let after = (w.everything(), w.history.can_undo(&w.doc), w.doc.clone());
        assert_eq!(after, before, "{list}");
        // A new item has no number to be mistaken for another's.
        let new = !list.to_string().contains("key_set");
        assert_eq!(d.item.is_none(), new);
        assert_eq!(shown.caption.contains("(draft)"), new, "{}", shown.caption);

        look_only(&mut w, false);
        let e = w.edit(list).unwrap();
        let (item, camera) = match (e.paths.first(), e.shots.first()) {
            (Some(p), _) => (Item::Path(p.id), CameraSpec::Path { path: p.id }),
            (_, Some(s)) => (Item::Shot(s.id), CameraSpec::Shot { shot: s.id }),
            _ => panic!("{e:?}"),
        };
        let real = w.review(item, Some(0)).unwrap();
        assert_eq!(
            (&d.subject_view, &d.kills, &d.issues, &d.look_at),
            (&real.subject_view, &real.kills, &real.issues, &real.look_at)
        );
        assert_eq!(plan(&mut w, camera, json!([])).frames, shown.frames);
        w.send(Request::Undo).unwrap();
        assert_eq!(w.doc, before.2, "one undo step");
    }
}

/// The wall check doesn't know a draft, so its walls are sampled: what is
/// found is said, and a draft is never called clear.
#[test]
fn a_drafts_walls_are_sampled_and_never_called_clear() {
    let mut w = World::new();
    let square = |x: f32| {
        let (a, b) = ([x, -99.0, -99.0], [x, 99.0, -99.0]);
        let (c, d) = ([x, 99.0, 999.0], [x, -99.0, 999.0]);
        vec![[a, b, c], [a, c, d]]
    };
    let wall = |x: f32| {
        let mut wall = crate::wall_check::WallCheck::new(false);
        let kinds = vec![sightline_core::wall::WALL; 2];
        wall.geo = crate::wall_check::Geo::Ready(std::sync::Arc::new(crate::collision::Geometry {
            bvh: sightline_core::bvh::Bvh::build(square(x), kinds),
            source: crate::collision::Source::Collision,
            triangles: 2,
            left_out_nodes: 0,
            left_out_triangles: 0,
            skipped_primitives: 0,
        }));
        Some(wall)
    };
    let list = json!([{"do": "path_new", "keys": [key(400, 0.0), key(800, 200.0)]}]);
    w.wall = wall(100.0);
    let r = drafted(&mut w, None, list.clone()).unwrap();
    assert_eq!(r.walls.state, sightline_remote::WallState::Problems);
    assert_eq!(r.issues[0].kind, sightline_remote::IssueKind::ThroughWall);
    assert!(r.walls.fixes.is_empty() && !r.pending);
    w.wall = wall(5000.0);
    let r = drafted(&mut w, None, list).unwrap();
    assert_eq!(r.walls.state, sightline_remote::WallState::NothingFound);
    assert!(r.walls.note.contains("sample points only"), "{:?}", r.walls);
}

/// Looking up a life reads all of it, so a review of a shot that stays on the
/// body, thousands of cameras, does that once: anybody may ask for one.
#[test]
fn a_draft_that_stays_on_the_body_reads_the_life_once() {
    let mut w = World::new();
    w.grants.edit = false;
    let shot = json!([{"do": "shot_new", "player": 0, "start": 100, "end": 1600,
        "follow": {"framing": "chase", "body": "head"}}]);
    let r = drafted(&mut w, None, shot).unwrap();
    assert!(r.end > 1500, "on the body: {r:?}");
    assert_eq!(w.aims.lives_read, 1);
}

/// A review, its pictures and the edit are three requests, and the user may
/// have moved everything in between: a draft that leans on their playhead or
/// camera would be three different cameras.
#[test]
fn a_draft_says_everything_itself() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let pose = &key(500, 0.0)["pose"];
    for (change, ok) in [
        (json!({"do": "key_add", "path": path, "tick": 500}), false),
        (json!({"do": "key_add", "path": path, "pose": pose}), false),
        (
            json!({"do": "key_add", "path": path, "tick": 500, "pose": pose}),
            true,
        ),
        (json!({"do": "shot_new", "player": 0}), false),
        (json!({"do": "shot_new", "player": 0, "start": 500}), true),
        (json!({"do": "shot_new", "moment": 0}), true),
    ] {
        let r = drafted(&mut w, None, json!([change]));
        assert_eq!(r.is_ok(), ok, "{change}");
        assert!(ok || r.unwrap_err().code == "draft");
        // The edit itself still may.
        w.edit(json!([change])).unwrap();
        w.send(Request::Undo).unwrap();
    }
    // Nobody can name what a draft makes.
    let next = path + 1;
    let list =
        json!([{"do": "path_new"}, {"do": "key_add", "path": next, "tick": 5, "pose": pose}]);
    assert_eq!(code(drafted(&mut w, None, list)), "no_path");

    // A picture stays inside the draft.
    let mut look = |ticks: Vec<f64>| {
        let draft = json!([{"do": "shot_new", "player": 0, "start": 500, "end": 700,
            "follow": {"framing": "chase"}}]);
        let req = Request::Picture {
            camera: CameraSpec::Current,
            frames: Frames::At { ticks },
            hud: None,
            width: None,
            draft: serde_json::from_value(draft).unwrap(),
        };
        let g = w.guard();
        match w.step(&req, Some(&g)) {
            Step::Picture(_) => None,
            Step::Reply(r) => Some(r.unwrap_err().code),
        }
    };
    assert_eq!(look(vec![500.0, 700.0]), None);
    assert_eq!(look(vec![600.0, 1400.0]).as_deref(), Some("outside_draft"));
}

/// A draft has an edit's limits, and says what is wrong without a number
/// nobody has.
#[test]
fn a_draft_is_refused_like_the_edit() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let before = w.everything();
    let many: Vec<_> = (0..33).map(|_| json!({"do": "path_new"})).collect();
    for (list, want) in [
        (json!([{"do": "delete", "item": {"path": path}}]), "draft"),
        (
            json!([{"do": "keys_delete", "path": path, "keys": [400]}]),
            "draft",
        ),
        (json!([{"do": "key_add", "path": 99}]), "no_path"),
        (
            json!([{"do": "path_new", "keys": [key(9000, 0.0)]}]),
            "outside_demo",
        ),
        (json!(many), "changes"),
    ] {
        assert_eq!(code(drafted(&mut w, None, list)), want);
    }
    let r = drafted(&mut w, None, json!([{"do": "path_new"}]));
    let r = r.unwrap_err();
    assert_eq!(r.code, "too_few_keys");
    assert!(r.message.starts_with("Path (draft) has 0 key"), "{r:?}");
    // Another item can be looked at with the draft in place.
    let list = json!([{"do": "path_set", "path": path, "name": "x"}, {"do": "path_new"}]);
    let r = drafted(&mut w, Some(Item::Path(path)), list).unwrap();
    assert_eq!(r.item, Some(Item::Path(path)));
    w.doc.paths = (0..sightline_remote::MAX_PATHS)
        .map(|_| sightline_core::CameraPath::new("P"))
        .collect();
    w.user_edit(|_| ());
    assert_eq!(
        code(drafted(&mut w, None, json!([{"do": "path_new"}]))),
        "too_big"
    );
    let r = w.send(Request::Review {
        item: None,
        subject: None,
        draft: vec![],
    });
    assert_eq!(code(r), "item");
    assert_ne!(w.everything(), before, "only the test changed it");
}

/// One or more of every request there is, about this path and this shot.
fn every_request(path: u32, shot: u32) -> Vec<Request> {
    let id = |i: serde_json::Value| -> Change { serde_json::from_value(i).unwrap() };
    let changes = [
        json!({"do": "path_new"}),
        json!({"do": "path_set", "path": path, "name": "x"}),
        json!({"do": "shot_new", "moment": 0}),
        json!({"do": "shot_set", "shot": shot, "name": "x"}),
        json!({"do": "delete", "item": {"path": path}}),
        json!({"do": "impact_new", "kill": 600, "victim": 1}),
        json!({"do": "impact_set", "path": path, "camera": {"height": 30}}),
    ];
    let mut all = vec![
        Request::Status { detail: true },
        Request::Moments(serde_json::from_value(json!({"player": 0})).unwrap()),
        Request::Track(serde_json::from_value(json!({"moment": 0})).unwrap()),
        Request::Undo,
        Request::Redo,
        Request::Seek {
            tick: Some(700.0),
            round: None,
            seconds: None,
        },
        Request::Camera {
            pos: Some([1.0, 2.0, 3.0]),
            angles: None,
            look_at: None,
            fov: None,
        },
    ];
    all.extend(changes.map(|c| Request::Edit {
        changes: vec![id(c)],
        request: None,
    }));
    for item in [Item::Path(path), Item::Shot(shot)] {
        all.push(Request::Review {
            item: Some(item),
            subject: None,
            draft: vec![],
        });
    }
    for draft in [
        json!([{"do": "path_new", "name": "Draft", "keys": [key(400, 0.0), key(800, 9.0)]}]),
        json!([{"do": "shot_new", "moment": 0, "follow": {"framing": "chase"}}]),
        json!([{"do": "path_set", "path": path, "name": "x"}]),
        json!([{"do": "delete", "item": {"path": path}}]),
    ] {
        let draft: Vec<Change> = serde_json::from_value(draft).unwrap();
        all.push(Request::Review {
            item: None,
            subject: None,
            draft: draft.clone(),
        });
        all.push(Request::Picture {
            camera: CameraSpec::Current,
            frames: Frames::At { ticks: vec![500.0] },
            hud: Some(true),
            width: None,
            draft,
        });
    }
    for show in [
        Show::Free,
        Show::Path(path),
        Show::Shot(shot),
        Show::Player(1),
    ] {
        all.push(Request::View { show });
    }
    for camera in [
        CameraSpec::Current,
        CameraSpec::Free,
        CameraSpec::Path { path },
        CameraSpec::Shot { shot },
        CameraSpec::Player { player: 1 },
    ] {
        all.push(Request::Picture {
            camera,
            frames: Frames::Playhead,
            hud: Some(true),
            width: None,
            draft: vec![],
        });
    }
    all
}

/// Every request there is, from an add-on with every switch off: it reads
/// and looks, and nothing in Sightline changes. The match has no catch-all,
/// so a new request has to be decided here too.
#[test]
fn an_add_on_with_everything_off_can_only_look() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let shot = a_follow_shot(&mut w);
    w.grants = Grants::default();
    let before = w.everything();
    for req in every_request(path, shot) {
        let want = match &req {
            Request::Hello { .. } => unreachable!("the channel answers it"),
            Request::Status { .. }
            | Request::Moments(_)
            | Request::Track(_)
            | Request::Review { .. }
            | Request::Picture { .. } => None,
            Request::Seek { .. } | Request::Camera { .. } | Request::View { .. } => {
                Some("steer_not_allowed")
            }
            Request::Edit { .. } | Request::Undo | Request::Redo => Some("edit_not_allowed"),
        };
        let g = w.guard();
        let deletes = |d: &[Change]| d.iter().any(|c| matches!(c, Change::Delete { .. }));
        let want = match &req {
            Request::Review { draft, .. } | Request::Picture { draft, .. } if deletes(draft) => {
                Some("draft")
            }
            _ => want,
        };
        match (w.step(&req, Some(&g)), want) {
            (Step::Reply(Err(r)), Some(code)) => assert_eq!(r.code, code, "{req:?}"),
            (Step::Picture(_), None) => {}
            (Step::Reply(Ok(r)), None) => {
                let text = serde_json::to_string(&r).unwrap();
                assert!(!text.contains("Name") && !text.contains(&ME.to_string()));
            }
            (Step::Reply(r), _) => panic!("{req:?}: {r:?}"),
            (Step::Picture(_), Some(_)) => panic!("{req:?}: a picture"),
        }
        assert_eq!(w.everything(), before, "{req:?}");
    }
}

/// The user names paths, shots and folders themselves, often after a player,
/// and the project may be open without its demo or with another.
#[test]
fn names_the_user_typed_dont_give_players_away() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let own = w.status().paths[0].name.clone();
    assert_ne!(own, HIDDEN_NAME, "the add-on's own name");
    w.user_edit(|d| {
        d.paths[0].name = "Stranger's ace".into();
        d.shots.push(PovShot::new(
            "Someone from another demo",
            ME,
            Tick::new(200.0),
            Tick::new(400.0),
        ));
        d.new_folder(None);
        let f = d.new_folder(None);
        assert!(d.rename_folder(f, "Stranger"));
    });
    let plan = w
        .picture(CameraSpec::Path { path }, Frames::Playhead)
        .unwrap();
    assert!(!plan.caption.contains("ace"));
    let folders = |s: &Status| -> Vec<String> {
        let names = s.list.iter().filter_map(|r| match r {
            sightline_remote::ListRow::Folder { name, .. } => Some(name.clone()),
            _ => None,
        });
        names.collect()
    };
    let s = w.status();
    assert_eq!(s.paths[0].name, HIDDEN_NAME);
    assert_eq!(s.shots[0].name, HIDDEN_NAME);
    // Sightline's own name for a folder tells nothing.
    assert_eq!(folders(&s), ["Folder 1", HIDDEN_NAME]);

    // What the add-on names it can read back, until the user renames it or
    // another program connects.
    let e = w.edit(json!([{"do": "path_set", "path": path, "name": "Dolly in"}]));
    assert_eq!(e.unwrap().paths[0].name, "Dolly in");
    assert_eq!(w.status().paths[0].name, "Dolly in");
    w.install = "another";
    assert_eq!(w.status().paths[0].name, HIDDEN_NAME);
    w.install = "one";
    assert_eq!(w.status().paths[0].name, HIDDEN_NAME);
    w.edit(json!([{"do": "path_set", "path": path, "name": "Dolly"}]))
        .unwrap();
    w.user_edit(|d| d.paths[0].name = "Stranger's ace".into());
    assert_eq!(w.status().paths[0].name, HIDDEN_NAME);
    // Undoing its own change over the user's name doesn't show that name.
    w.edit(json!([{"do": "path_set", "path": path, "name": "Dolly"}]))
        .unwrap();
    match w.send(Request::Undo) {
        Ok(Response::Edited(e)) => assert_eq!(e.paths[0].name, HIDDEN_NAME),
        other => panic!("{other:?}"),
    }

    w.grants.names = true;
    let s = w.status();
    assert_eq!(s.paths[0].name, "Stranger's ace");
    assert_eq!(folders(&s), ["Folder 1", "Stranger"]);
}

/// Every name there is was shared, and the add-on named things after players.
/// Once the switch is off, nothing it can be sent holds one: no reply, no
/// refusal, no caption, also of what is undone, redone or put back.
#[test]
fn switching_names_off_takes_back_what_was_named_meanwhile() {
    let mut w = World::new();
    w.grants.names = true;
    let path = a_path(&mut w);
    let shot = a_follow_shot(&mut w);
    let mut log = Activity::default();
    log.follow(&w.history);
    w.user_edit(|d| {
        // Not "Custom": a smoothing is called that.
        d.names.set(ME, "Nickname");
        let f = d.new_folder(None);
        assert!(d.rename_folder(f, "Name0's clips"));
    });
    for name in ["Name0", "Name1 dies", "Nickname", "Name3"] {
        let was = w.doc.clone();
        w.edit(json!([
            {"do": "path_set", "path": path, "name": name},
            {"do": "shot_set", "shot": shot, "name": format!("{name} follow")},
            {"do": "path_new", "name": format!("{name} wide"), "keys": [key(400, 0.0), key(800, 9.0)]},
        ]))
        .unwrap();
        log.record("add-on", "install", Some("Name0's ace"), &was, &w.doc);
    }
    assert!(w.status().paths[0].name.contains("Name3"), "shared now");
    w.send(Request::Undo).unwrap();

    w.grants.names = false;
    let check = |w: &mut World| {
        for req in every_request(path, shot) {
            let g = w.guard();
            for guard in [Some(&g), None] {
                let text = match w.step(&req, guard) {
                    Step::Reply(r) => format!("{r:?}"),
                    Step::Picture(p) => p.caption,
                };
                for name in ["Name0", "Name1", "Name3", "Nickname", &ME.to_string()] {
                    assert!(!text.contains(name), "{name} in {req:?}: {text}");
                }
            }
        }
    };
    // The requests go through, the deletes among them.
    let (doc, sel) = (w.doc.clone(), w.sel.clone());
    check(&mut w);
    (w.doc, w.sel) = (doc.clone(), sel.clone());
    w.history.commit(&w.doc);
    // Undo all brings older names back: still hidden.
    let mut undone = 0;
    for g in log.shown(&doc) {
        let done = log.undo_all((g.id, g.edits), &mut w.doc, &mut w.sel, &mut w.history);
        undone += usize::from(done.is_ok());
    }
    assert!(undone > 0);
    check(&mut w);
    (w.doc, w.sel) = (doc, sel);
    w.history.commit(&w.doc);
    // What it names now is its own again.
    let e = w.edit(json!([{"do": "path_set", "path": path, "name": "Dolly in"}]));
    assert_eq!(e.unwrap().paths[0].name, "Dolly in");
}

/// A new item of an add-on's never takes a deleted one's number, so Undo all
/// brings the deleted one back, in its folder and order.
#[test]
fn an_add_on_never_uses_a_number_twice() {
    for at_once in [true, false] {
        let mut w = World::new();
        a_path(&mut w);
        let shot = a_follow_shot(&mut w);
        let path = a_path(&mut w);
        w.user_edit(|d| {
            let f = d.new_folder(None);
            let to = crate::project::Slot {
                folder: Some(f),
                index: 0,
            };
            assert!(d.move_item(crate::project::Item::Path(d.paths.len() - 1), to));
        });
        let before = w.doc.clone();
        let mut log = Activity::default();
        log.follow(&w.history);
        let changes = [
            json!({"do": "delete", "item": {"path": path}}),
            json!({"do": "delete", "item": {"shot": shot}}),
            json!({"do": "path_new", "keys": []}),
            json!({"do": "shot_new", "player": 1}),
        ];
        let lists: Vec<_> = if at_once {
            vec![json!(changes)]
        } else {
            changes.iter().map(|c| json!([c])).collect()
        };
        for l in lists {
            let was = w.doc.clone();
            w.edit(l).unwrap();
            log.record("add-on", "install", Some("Swap them"), &was, &w.doc);
        }
        assert!(w.doc.paths.iter().all(|p| p.id != path));
        assert!(w.doc.shots.iter().all(|s| s.id != shot));
        let g = log.shown(&w.doc).remove(0);
        log.undo_all((g.id, g.edits), &mut w.doc, &mut w.sel, &mut w.history)
            .unwrap();
        assert_eq!(w.doc, before, "at once: {at_once}");
    }
}

/// A new shot's own default name could carry a player's name out.
#[test]
fn nothing_the_add_on_makes_is_named_after_a_player() {
    let mut w = World::new();
    a_follow_shot(&mut w);
    w.edit(json!([{"do": "shot_new", "player": 1}])).unwrap();
    let e = w.edit(impact(json!({}))).unwrap();
    assert!(!serde_json::to_string(&e).unwrap().contains("Name"));
    assert!(!w.doc.paths[0].name.contains("Name"));
    let s = w.status();
    assert!(!serde_json::to_string(&s).unwrap().contains("Name"));
}

#[test]
fn busy_refuses_changes_and_pictures_and_status_says_why() {
    let b = Busy::default();
    for busy in [
        Busy { pointer: true, ..b },
        Busy { typing: true, ..b },
        Busy { prompt: true, ..b },
        Busy { dialog: true, ..b },
        Busy { loading: true, ..b },
        Busy {
            unsettled: true,
            ..b
        },
        Busy {
            rendering: true,
            ..b
        },
        Busy { clicked: true, ..b },
        Busy {
            relaunching: true,
            ..b
        },
    ] {
        let mut w = World::new();
        w.busy = busy;
        let before = w.everything();
        assert_eq!(code(w.edit(json!([{"do": "path_new"}]))), "busy");
        assert_eq!(code(w.picture(CameraSpec::Free, Frames::Playhead)), "busy");
        assert_eq!(w.everything(), before);
        assert!(w.status().busy.is_some());
        // Searching only reads, unless the demo itself is changing.
        assert_eq!(w.moments(json!({})).is_err(), busy.loading);
    }
}

#[test]
fn a_camera_the_user_is_trying_out_isnt_disturbed() {
    let mut w = World::new();
    let shot = a_follow_shot(&mut w);
    let mut trial = w.doc.shots[0].clone();
    trial.follow = None;
    w.trial = Some(trial);
    let rename = json!([{"do": "shot_set", "shot": shot, "name": "x"}]);
    assert_eq!(code(w.edit(rename)), "audition");
    assert_eq!(code(w.send(Request::Undo)), "audition");
    assert_eq!(code(w.send(Request::View { show: Show::Free })), "audition");
}

// ---- guards ------------------------------------------------------------------

/// The words an edit is for are shown to the user, so they are one short
/// plain line or refused, never cut or cleaned.
#[test]
fn the_words_an_edit_is_for_are_checked() {
    let mut w = World::new();
    let changes: Vec<Change> = vec![serde_json::from_value(json!({"do": "path_new"})).unwrap()];
    let before = w.everything();
    for words in ["", "  ", "two\nlines", "a\u{202e}b", &"x".repeat(101)] {
        let (changes, request) = (changes.clone(), Some(words.to_string()));
        assert_eq!(code(w.send(Request::Edit { changes, request })), "request");
    }
    assert_eq!(w.everything(), before);
    let request = Some("Mach den Ace schöner".to_string());
    w.send(Request::Edit { changes, request }).unwrap();
}

#[test]
fn a_stale_or_missing_guard_changes_nothing() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let old = w.guard();
    w.user_edit(|d| {
        d.paths[0].remove(0);
    });
    let before = w.everything();
    let req = Request::Edit {
        changes: vec![
            serde_json::from_value(json!({"do": "delete", "item": {"path": path}})).unwrap(),
        ],
        request: None,
    };
    assert_eq!(code(w.send_with(req.clone(), Some(old.clone()))), "stale");
    assert_eq!(code(w.send_with(req, None)), "no_guard");
    let undo = Request::Undo;
    assert_eq!(code(w.send_with(undo, Some(old))), "stale");
    assert_eq!(w.everything(), before);
}

#[test]
fn another_demo_or_project_is_another_session() {
    let mut w = World::new();
    let mut n = 0;
    let mut fresh = || {
        n += 1;
        n.to_string()
    };
    assert!(!w.session.refresh(&w.history, 1, &mut fresh));
    assert!(w.session.refresh(&w.history, 2, &mut fresh));
    w.history.reset(&w.doc);
    assert!(w.session.refresh(&w.history, 2, &mut fresh));
    assert_eq!(w.session.id, "2");
}

// ---- edits -------------------------------------------------------------------

#[test]
fn a_list_of_changes_is_one_step_or_nothing() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let r = w.guard().revision;
    let e = w
        .edit(json!([
            {"do": "key_add", "path": path, "tick": 600, "pose": key(0, 50.0)["pose"]},
            {"do": "key_set", "path": path, "key": 800, "tick": 900, "fov": 60},
            {"do": "path_set", "path": path, "name": "New"},
            {"do": "shot_new", "moment": 0}
        ]))
        .unwrap();
    assert_eq!(e.done.len(), 4);
    assert_eq!(e.guard.revision, r + 1);
    assert_eq!(e.paths[0].range, Some([400, 900]));
    assert_eq!(e.shots.len(), 1);
    assert!(e.can_undo);
    // One undo takes all of it back.
    let e = edited(w.send(Request::Undo).unwrap());
    assert_eq!(e.paths[0].name, "Dolly");
    assert_eq!(e.removed, [Item::Shot(e_shot(&e))]);
    assert_eq!(w.doc.paths[0].keys().len(), 2);
    // One bad change and none is made.
    let before = w.everything();
    let r = w
        .edit(json!([
            {"do": "path_set", "path": path, "name": "Half"},
            {"do": "key_add", "path": path, "tick": 800}
        ]))
        .unwrap_err();
    assert_eq!(r.code, "occupied");
    assert!(r.message.contains("Change 2"), "{}", r.message);
    assert_eq!(w.everything(), before);
}

fn e_shot(e: &Edited) -> u32 {
    match e.removed[0] {
        Item::Shot(id) => id,
        Item::Path(_) => panic!("a shot"),
    }
}

#[test]
fn values_that_would_corrupt_the_project_are_refused() {
    let mut w = World::new();
    let p = a_path(&mut w);
    let before = w.everything();
    let pose =
        |x: f64, fov: f64| json!({"pos": [x, 0, 0], "angles": {"pitch": 0, "yaw": 0}, "fov": fov});
    for (change, want) in [
        (
            json!({"do": "key_add", "path": p, "tick": 9000}),
            "outside_demo",
        ),
        (
            json!({"do": "key_add", "path": p, "tick": -1}),
            "outside_demo",
        ),
        (
            json!({"do": "key_add", "path": p, "tick": i64::MAX}),
            "outside_demo",
        ),
        (json!({"do": "key_add", "path": 99}), "no_path"),
        (
            json!({"do": "key_add", "path": p, "pose": pose(70_000.0, 90.0)}),
            "position",
        ),
        (
            json!({"do": "key_add", "path": p, "pose": pose(0.0, 180.0)}),
            "range",
        ),
        (
            json!({"do": "key_set", "path": p, "key": 401, "fov": 50}),
            "no_key",
        ),
        (json!({"do": "key_set", "path": p, "key": 400}), "key_set"),
        (
            json!({"do": "key_set", "path": p, "key": 400, "tick": 800}),
            "occupied",
        ),
        (
            json!({"do": "keys_delete", "path": p, "keys": [400, 400]}),
            "keys",
        ),
        (
            json!({"do": "path_set", "path": p, "smoothing": "cubic"}),
            "too_few_keys",
        ),
        (
            json!({"do": "path_set", "path": p, "smoothing": "custom"}),
            "custom",
        ),
        (json!({"do": "path_set", "path": p, "name": "a\nb"}), "name"),
        (json!({"do": "path_set", "path": p, "name": " "}), "name"),
        (
            json!({"do": "path_set", "path": p, "name": "x".repeat(65)}),
            "name",
        ),
        (
            json!({"do": "path_new", "keys": [key(5, 0.0), key(5, 1.0)]}),
            "occupied",
        ),
        (
            json!({"do": "wall_fix", "path": p, "fix": "lift_over"}),
            "no_fix",
        ),
        (json!({"do": "shot_new", "player": 5}), "bot"),
        (json!({"do": "shot_new", "player": 9}), "no_player"),
        (json!({"do": "shot_new", "moment": 77}), "no_moment"),
        (json!({"do": "shot_new"}), "shot_new"),
        (
            json!({"do": "shot_new", "player": 0, "start": 1600}),
            "not_alive",
        ),
        (
            json!({"do": "shot_new", "player": 0, "follow": {"back": 1e9}}),
            "range",
        ),
        (json!({"do": "delete", "item": {"shot": 1}}), "no_shot"),
    ] {
        assert_eq!(code(w.edit(json!([change.clone()]))), want, "{change}");
    }
    assert_eq!(code(w.edit(json!([]))), "changes");
    let many = vec![json!({"do": "path_new"}); 33];
    assert_eq!(code(w.edit(json!(many))), "changes");
    assert_eq!(w.everything(), before);
}

#[test]
fn a_taken_tick_is_replaced_only_when_asked() {
    let mut w = World::new();
    let p = a_path(&mut w);
    let add = |replace: bool| {
        json!([{"do": "key_add", "path": p, "tick": 400, "replace": replace,
                "pose": key(0, 77.0)["pose"]}])
    };
    assert_eq!(code(w.edit(add(false))), "occupied");
    w.edit(add(true)).unwrap();
    assert_eq!(w.doc.paths[0].keys().len(), 2);
    assert_eq!(w.doc.paths[0].keys()[0].pos[0], 77.0);
    w.send(Request::Undo).unwrap();
    assert_eq!(w.doc.paths[0].keys()[0].pos[0], 0.0);
}

/// Ids stay with their items, so a request written before a deletion can't
/// hit the item that moved up into the place.
#[test]
fn ids_stay_with_their_items_and_the_list_keeps_its_folders() {
    let mut w = World::new();
    let a = a_path(&mut w);
    let b = a_path(&mut w);
    let s = a_follow_shot(&mut w);
    assert_ne!(a, b);
    w.edit(
        json!([{"do": "delete", "item": {"path": a}}, {"do": "path_set", "path": b, "name": "B"}]),
    )
    .unwrap();
    assert_eq!(w.doc.paths[0].id, b);
    assert_eq!(w.doc.paths[0].name, "B");
    // A new item lands in the user's folder order, not on top of it.
    let row = w.doc.list.iter().find(|r| matches!(r, ListRow::Shot(_)));
    let folder = sightline_core_folder(row.cloned().unwrap());
    w.user_edit(|d| {
        d.list.retain(|r| !matches!(r, ListRow::Shot(_)));
        d.list.insert(0, folder);
    });
    w.edit(json!([{"do": "path_new"}])).unwrap();
    let st = w.status();
    match &st.list[0] {
        sightline_remote::ListRow::Folder { name, items } => {
            assert_eq!(name, HIDDEN_NAME);
            assert_eq!(items[0], Item::Shot(s));
        }
        other => panic!("{other:?}"),
    }
    let listed: usize = st
        .list
        .iter()
        .map(|r| match r {
            sightline_remote::ListRow::Folder { items, .. } => items.len(),
            _ => 1,
        })
        .sum();
    assert_eq!(listed, w.doc.paths.len() + w.doc.shots.len());
}

fn sightline_core_folder(row: ListRow) -> ListRow {
    let ListRow::Shot(id) = row else {
        panic!("a shot")
    };
    ListRow::Folder(crate::project::Folder {
        id: 1,
        name: "Mine".into(),
        items: vec![crate::project::ListItem::Shot(id)],
    })
}

#[test]
fn only_the_add_ons_own_last_change_is_undone() {
    let mut w = World::new();
    a_path(&mut w);
    assert!(w.status().can_undo);
    w.user_edit(|d| d.paths[0].name = "By hand".into());
    let before = w.everything();
    assert!(!w.status().can_undo);
    assert_eq!(code(w.send(Request::Undo)), "users_change");
    assert_eq!(w.everything(), before);
    // The user undoes their own; then it is the add-on's turn.
    w.history.undo(&mut w.doc);
    w.send(Request::Undo).unwrap();
    assert!(w.doc.paths.is_empty());
    assert_eq!(code(w.send(Request::Undo)), "nothing_to_undo");
    w.send(Request::Redo).unwrap();
    assert_eq!(w.doc.paths.len(), 1);
}

// ---- shots -------------------------------------------------------------------

#[test]
fn a_shot_of_a_moment_follows_its_player() {
    let mut w = World::new();
    let e = w
        .edit(json!([{"do": "shot_new", "moment": 0, "name": "Close",
            "follow": {"framing": "chase", "back": 60, "smoothing": 0.3}, "fov": 70}]))
        .unwrap();
    let s = &e.shots[0];
    assert_eq!((s.player, s.fov), (Some(0), Some(70.0)));
    assert!(s.start < 600 && s.end > 800, "{s:?}");
    let f = s.follow.unwrap();
    assert_eq!((f.back, f.smoothing, f.framing), (60.0, 0.3, None));
    // Back to the framing, then to the player's own eyes.
    let set = |set: serde_json::Value| {
        let mut c = json!({"do": "shot_set", "shot": s.id});
        c.as_object_mut()
            .unwrap()
            .extend(set.as_object().unwrap().clone());
        json!([c])
    };
    let e = w
        .edit(set(json!({"follow": {"framing": "in_front"}})))
        .unwrap();
    let f = e.shots[0].follow.unwrap();
    assert_eq!(f.framing, Some(sightline_remote::Framing::InFront));
    assert_eq!(f.smoothing, 0.3, "a framing leaves the smoothing alone");
    let e = w.edit(set(json!({"eyes": true}))).unwrap();
    assert!(e.shots[0].follow.is_none());
    let both = set(json!({"eyes": true, "follow": {}}));
    assert_eq!(code(w.edit(both)), "shot_set");
}

#[test]
fn a_shot_is_cut_to_the_players_life_and_says_so() {
    let mut w = World::new();
    let e = w
        .edit(json!([{"do": "shot_new", "player": 0, "start": 1400, "end": 1900}]))
        .unwrap();
    assert_eq!((e.shots[0].start, e.shots[0].end), (1400, 1499));
    assert!(
        e.done[0].contains("cut to ticks 1400 to 1499"),
        "{:?}",
        e.done
    );
    let id = e.shots[0].id;
    let e = w
        .edit(json!([{"do": "shot_set", "shot": id, "start": 1450}]))
        .unwrap();
    assert_eq!((e.shots[0].start, e.shots[0].end), (1450, 1499));
    let r = w.edit(json!([{"do": "shot_set", "shot": id, "start": 1600, "end": 1700}]));
    assert_eq!(code(r), "not_alive");
    // On the body it may run on, and says what the preview can't show.
    let e = w
        .edit(json!([{"do": "shot_set", "shot": id, "end": 1560,
            "follow": {"framing": "chase", "body": "head"}}]))
        .unwrap();
    assert!(e.shots[0].end > 1500, "{:?}", e.shots[0]);
    assert!(e.done[0].contains("captured"), "{:?}", e.done);
}

// ---- moments -----------------------------------------------------------------

#[test]
fn moments_are_found_by_player_weapon_and_kind() {
    let mut w = World::new();
    let all = w.moments(json!({})).unwrap();
    assert_eq!(all.matches, 1);
    let m = &all.moments[0];
    assert_eq!((m.moment, m.player, m.kills.len()), (0, 0, 3));
    assert!(m.kinds.contains(&MomentKind::ThreeKills));
    assert!(all.ask.is_none(), "one play needs no question");
    for (q, found) in [
        (json!({"weapon": "AWP"}), 1),
        (json!({"weapon": "ak-47"}), 0),
        (json!({"kinds": ["ace"]}), 0),
        (json!({"kinds": ["ace", "three_kills"]}), 1),
        (json!({"min_kills": 4}), 0),
        (json!({"round": 1}), 1),
        (json!({"round": 1, "player": 4}), 0),
        (json!({"near_seconds": 1}), 1),
    ] {
        assert_eq!(w.moments(q.clone()).unwrap().matches, found, "{q}");
    }
    // One kill isn't a play, but it is told.
    let one = w.moments(json!({"player": 4})).unwrap();
    assert_eq!(one.single_kills.len(), 1);
    assert_eq!(one.single_kills[0].tick, 1500);
    assert_eq!(code(w.moments(json!({"player": 40}))), "no_player");
}

/// Seen in a real demo from 2023.
#[test]
fn a_demo_without_kills_says_so() {
    let mut w = World::new();
    w.tl.kills.clear();
    assert_eq!(code(w.moments(json!({"weapon": "awp"}))), "no_kills");
}

#[test]
fn my_plays_need_the_user_to_say_who_they_are() {
    let mut w = World::new();
    assert_eq!(code(w.moments(json!({"me": true}))), "no_me");
    w.me = Some(ME);
    let m = w.moments(json!({"me": true, "weapon": "awp"})).unwrap();
    assert!(m.moments[0].me);
    assert!(w.status().players[0].me);
    // Someone who isn't in this demo.
    w.me = Some(ME + 500);
    assert_eq!(code(w.moments(json!({"me": true}))), "no_me");
}

// ---- pictures ----------------------------------------------------------------

#[test]
fn a_picture_leaves_everything_as_it_was() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let shot = a_follow_shot(&mut w);
    let before = w.everything();
    let one = w
        .picture(CameraSpec::Path { path }, Frames::Playhead)
        .unwrap();
    assert_eq!(one.restore, (500.0, false));
    assert_eq!(one.frames.len(), 1);
    assert!((one.frames[0].pose.pos[0] - 50.0).abs() < 1e-6);
    assert!(one.hud.is_some(), "one frame shows the HUD mock-up");
    let spread = Frames::Spread {
        count: 5,
        from: None,
        to: None,
    };
    let sheet = w.picture(CameraSpec::Shot { shot }, spread).unwrap();
    assert_eq!(sheet.frames.len(), 5);
    let s = &w.doc.shots[0];
    assert_eq!(sheet.frames[0].tick, s.start.0);
    assert_eq!(sheet.frames[4].tick, s.end.0);
    assert!(sheet.hud.is_none());
    assert!(sheet.frames.iter().all(|f| f.hide.is_none()));
    let eyes = w
        .picture(CameraSpec::Player { player: 0 }, Frames::Playhead)
        .unwrap();
    assert_eq!(eyes.frames[0].hide, Some(0));
    assert_eq!(w.everything(), before);
}

/// A picture's HUD mock-up goes by the kind of shot the camera is: the
/// project's "Show on" hides it on paths and follow shots.
#[test]
fn a_pictures_hud_follows_show_on() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let shot = a_follow_shot(&mut w);
    let start = w.doc.shots[0].start;
    w.playback.tick = start;
    let looks = [
        CameraSpec::Path { path },
        CameraSpec::Shot { shot },
        CameraSpec::Player { player: 0 },
        CameraSpec::Free,
    ];
    let huds = |w: &mut World| {
        looks.map(|c| {
            let plan = w.picture(c, Frames::Playhead).unwrap();
            plan.hud.expect("one frame shows the HUD mock-up").hud
        })
    };
    let kills = |on: bool| {
        if on {
            HudMode::KillFeed
        } else {
            HudMode::Hidden
        }
    };
    w.user_edit(|d| {
        d.render.visuals.settings.hud = HudMode::KillFeed;
        d.render.visuals.show_on = ShowOn::ALL;
    });
    assert_eq!(huds(&mut w), [true; 4].map(kills));
    w.user_edit(|d| d.render.visuals.show_on = ShowOn::NEW_PROJECT);
    assert_eq!(huds(&mut w), [false, false, true, false].map(kills));
    // Its own look ignores the project's switches.
    w.user_edit(|d| {
        let mut own = d.render.visuals.clone();
        own.show_on = ShowOn::ALL;
        d.paths[0].visuals = Some(own);
    });
    assert_eq!(huds(&mut w), [true, false, true, false].map(kills));
}

#[test]
fn a_picture_that_cant_be_true_is_refused() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let at = |t: f64| Frames::At { ticks: vec![t] };
    let player = CameraSpec::Player { player: 1 };
    assert_eq!(code(w.picture(player, at(650.0))), "not_alive");
    assert_eq!(
        code(w.picture(CameraSpec::Free, at(9999.0))),
        "outside_demo"
    );
    assert_eq!(
        code(w.picture(CameraSpec::Free, at(f64::NAN))),
        "outside_demo"
    );
    let none = Frames::At { ticks: vec![] };
    assert_eq!(code(w.picture(CameraSpec::Free, none)), "frames");
    let many = Frames::At {
        ticks: vec![1.0; 17],
    };
    assert_eq!(code(w.picture(CameraSpec::Free, many)), "frames");
    let gone = CameraSpec::Path { path: path + 1 };
    assert_eq!(code(w.picture(gone, Frames::Playhead)), "no_path");
    // Without a map the caption says so.
    w.map = MapState::Missing;
    let p = w.picture(CameraSpec::Free, Frames::Playhead).unwrap();
    assert!(p.caption.contains("no map"), "{}", p.caption);
}

/// The render size comes from the project, which can be anybody's.
#[test]
fn no_render_size_makes_a_picture_a_gpu_cant_draw() {
    let mut w = World::new();
    let path = a_path(&mut w);
    let sheet = |n| Frames::Spread {
        count: n,
        from: None,
        to: None,
    };
    for (width, height) in [(1920, 1080), (1080, 1920), (320, 4320), (7680, 4320)] {
        (w.doc.render.width, w.doc.render.height) = (width, height);
        for frames in [Frames::Playhead, sheet(2), sheet(16)] {
            let p = w.picture(CameraSpec::Path { path }, frames).unwrap();
            let all = u64::from(p.width) * u64::from(p.height) * p.frames.len() as u64;
            assert!(p.height <= MAX_PICTURE_HEIGHT && all <= u64::from(MAX_PICTURE_PIXELS));
            let (got, want) = (
                f64::from(p.width) / f64::from(p.height),
                f64::from(width) / f64::from(height),
            );
            assert!((got / want - 1.0).abs() < 0.02, "{width}x{height}: {got}");
        }
    }
    assert_eq!(
        super::dispatch::frame_size(1280, 16.0 / 9.0, 1),
        (1280, 720)
    );
    for (width, height) in [(1, u32::MAX), (0, 0), (u32::MAX, 1)] {
        (w.doc.render.width, w.doc.render.height) = (width, height);
        assert_eq!(
            code(w.picture(CameraSpec::Free, Frames::Playhead)),
            "render_size"
        );
    }
}

#[test]
fn a_picture_waits_while_the_user_plays() {
    let mut w = World::new();
    w.playback.playing = true;
    for edit in [true, false] {
        w.grants.edit = edit;
        assert_eq!(
            code(w.picture(CameraSpec::Free, Frames::Playhead)),
            "playing"
        );
    }
    w.playback.playing = false;
    w.picture(CameraSpec::Free, Frames::Playhead).unwrap();
}

/// A CS2 that keeps every change waiting, as while it plays a list.
#[test]
fn nothing_changes_while_play_in_cs2_is_open() {
    let mut w = World::new();
    a_path(&mut w);
    let cs2 = Cs2Info {
        stage: Cs2Stage::Open,
        shows: None,
        older: false,
        restart: false,
        list: false,
        edits: Cs2Edits::AllRefused,
    };
    w.busy.cs2 = Some(cs2);
    let before = w.everything();
    assert_eq!(code(w.edit(json!([{"do": "path_new"}]))), "cs2_open");
    assert_eq!(code(w.send(Request::Undo)), "cs2_open");
    assert_eq!(code(w.send(Request::Redo)), "cs2_open");
    assert_eq!(w.everything(), before);
    // Its own field says so; `busy` is for what passes by itself.
    assert_eq!(w.status().busy, None);
    assert_eq!(w.status().cs2, Some(cs2));
    let at = |ticks| Frames::At { ticks };
    let other = w.picture(CameraSpec::Free, at(vec![500.0, 600.0]));
    assert_eq!(code(other), "cs2_picture");
    assert_eq!(w.everything(), before);
    // These leave the playhead where it is.
    w.picture(CameraSpec::Free, at(vec![500.0])).unwrap();
    w.picture(CameraSpec::Free, Frames::Playhead).unwrap();
    // Why it waits decides what the assistant tells the user.
    for (cs2, expected) in [
        (
            Cs2Info {
                stage: Cs2Stage::Closing,
                ..cs2
            },
            "cs2_closing",
        ),
        (Cs2Info { list: true, ..cs2 }, "cs2_list"),
    ] {
        w.busy.cs2 = Some(cs2);
        assert_eq!(code(w.edit(json!([{"do": "path_new"}]))), expected);
        assert_eq!(code(w.send(Request::Undo)), expected);
        assert_eq!(w.everything(), before);
    }
    // While a list plays, the playhead and the view stay the user's too.
    let camera = || Request::Camera {
        pos: None,
        angles: None,
        look_at: None,
        fov: Some(60.0),
    };
    let seek = || Request::Seek {
        tick: Some(300.0),
        round: None,
        seconds: None,
    };
    for req in [seek(), camera(), Request::View { show: Show::Free }] {
        assert_eq!(code(w.send(req)), "cs2_list");
        assert_eq!(w.everything(), before);
    }
    w.picture(CameraSpec::Free, Frames::Playhead).unwrap();
    w.busy.cs2 = Some(cs2);
    w.send(seek()).unwrap();
    w.busy.cs2 = None;
    assert_eq!(w.status().cs2, None);
    w.edit(json!([{"do": "path_new"}])).unwrap();
}

/// CS2 is open and plays this item.
fn show_in_cs2(w: &mut World, id: Id) {
    w.preview = Preview::playing_for_tests(id);
    w.busy.cs2 = w.preview.for_add_ons();
}

/// Paths 1 to 3 and shot 1. Path 1 goes through a wall, and Sightline offers
/// the returned fix.
fn a_project_for_cs2() -> (World, &'static str) {
    use sightline_core::wall_fix::FixKind;
    let mut w = World::new();
    assert_eq!((a_path(&mut w), a_path(&mut w)), (1, 2));
    let keys: Vec<_> = (0..4_i64)
        .map(|i| key(400 + i * 100, i as f64 * 50.0))
        .collect();
    let e = w.edit(json!([{"do": "path_new", "smoothing": "linear", "keys": keys}]));
    assert_eq!(e.unwrap().paths[0].id, 3);
    assert_eq!(a_follow_shot(&mut w), 1);
    let (wall, kind) = crate::wall_check::tests::with_a_fix(&w.doc.paths[0]);
    w.wall = Some(wall);
    let fix = match kind {
        FixKind::NudgeOut => "nudge_out",
        FixKind::Straighten => "straighten",
        FixKind::LiftOver => "lift_over",
        FixKind::GoAround => "go_around",
    };
    (w, fix)
}

/// Whatever an add-on changes on the item CS2 shows is refused, and goes
/// through while CS2 shows the other kind of item with the same number.
#[test]
fn what_cs2_shows_stays_as_it_is() {
    let (path, smooth, shot) = (Id::Path(1), Id::Path(3), Id::Shot(1));
    let fix = a_project_for_cs2().1;
    for (id, changes) in [
        (
            path,
            json!([{"do": "key_add", "path": 1, "tick": 600, "pose": key(0, 50.0)["pose"]}]),
        ),
        (
            path,
            json!([{"do": "key_set", "path": 1, "key": 800, "fov": 40}]),
        ),
        (
            path,
            json!([{"do": "key_set", "path": 1, "key": 800, "tick": 900}]),
        ),
        (
            path,
            json!([{"do": "keys_delete", "path": 1, "keys": [400]}]),
        ),
        (path, json!([{"do": "path_set", "path": 1, "name": "x"}])),
        (
            smooth,
            json!([{"do": "path_set", "path": 3, "smoothing": "cubic"}]),
        ),
        (path, json!([{"do": "wall_fix", "path": 1, "fix": fix}])),
        (path, json!([{"do": "delete", "item": {"path": 1}}])),
        (shot, json!([{"do": "shot_set", "shot": 1, "start": 650}])),
        (shot, json!([{"do": "shot_set", "shot": 1, "end": 750}])),
        (shot, json!([{"do": "shot_set", "shot": 1, "fov": 70}])),
        (
            shot,
            json!([{"do": "shot_set", "shot": 1, "follow": {"back": 87}}]),
        ),
        (shot, json!([{"do": "shot_set", "shot": 1, "eyes": true}])),
        (shot, json!([{"do": "shot_set", "shot": 1, "name": "x"}])),
        (shot, json!([{"do": "delete", "item": {"shot": 1}}])),
        // One of several is enough, and none of them is made.
        (
            path,
            json!([
                {"do": "path_new"},
                {"do": "path_set", "path": 2, "name": "x"},
                {"do": "key_set", "path": 1, "key": 800, "fov": 40}
            ]),
        ),
    ] {
        let (mut w, _) = a_project_for_cs2();
        w.sel = Selection::path_key(1, None);
        show_in_cs2(&mut w, id);
        let before = w.everything();
        assert_eq!(code(w.edit(changes.clone())), "cs2_shown", "{changes}");
        assert_eq!(w.shown, Some(id), "{changes}");
        assert_eq!(w.everything(), before, "{changes}");

        show_in_cs2(&mut w, if id == shot { path } else { shot });
        w.edit(changes.clone())
            .unwrap_or_else(|r| panic!("{changes}: {r:?}"));
        assert_eq!(w.shown, None, "{changes}");
    }
}

#[test]
fn the_rest_can_change_while_cs2_shows_something() {
    let (mut w, _) = a_project_for_cs2();
    w.sel = Selection::path_key(0, None);
    show_in_cs2(&mut w, Id::Path(1));
    let path = w.doc.paths[0].clone();
    for changes in [
        json!([{"do": "path_new"}]),
        json!([{"do": "path_set", "path": 2, "name": "x"}]),
        json!([{"do": "key_set", "path": 2, "key": 800, "fov": 40}]),
        json!([{"do": "delete", "item": {"path": 2}}]),
        json!([{"do": "shot_new", "moment": 0}]),
        json!([{"do": "shot_set", "shot": 1, "fov": 70}]),
        json!([{"do": "delete", "item": {"shot": 1}}]),
    ] {
        w.edit(changes.clone())
            .unwrap_or_else(|r| panic!("{changes}: {r:?}"));
        assert_eq!(w.shown, None, "{changes}");
        assert_eq!(w.doc.paths[0], path, "{changes}");
    }
    assert_eq!(w.status().busy, None);
    // A picture at another tick would still move the playhead.
    let ticks = vec![500.0, 600.0];
    let other = w.picture(CameraSpec::Free, Frames::At { ticks });
    assert_eq!(code(other), "cs2_picture");
}

#[test]
fn undo_and_redo_leave_what_cs2_shows_alone() {
    let mut w = World::new();
    let (path, other) = (Id::Path(a_path(&mut w)), Id::Path(a_path(&mut w)));
    w.edit(json!([{"do": "key_set", "path": 1, "key": 800, "fov": 40}]))
        .unwrap();
    for step in [Request::Undo, Request::Redo] {
        show_in_cs2(&mut w, path);
        let before = w.everything();
        assert_eq!(code(w.send(step.clone())), "cs2_shown");
        assert_eq!(w.shown, Some(path));
        assert_eq!(w.everything(), before);
        show_in_cs2(&mut w, other);
        w.send(step).unwrap();
        assert_eq!(w.shown, None);
        assert_ne!(w.doc, before.0);
    }
    // Undoing the step that added it would take it away.
    w.send(Request::Undo).unwrap();
    let before = w.everything();
    assert_eq!(code(w.send(Request::Undo)), "cs2_shown");
    assert_eq!(w.shown, Some(other));
    assert_eq!(w.everything(), before);
}

/// An impact shot's camera is a path. While CS2 shows it, its numbers can't
/// be changed either, nor by undo and redo; another impact shot's can.
#[test]
fn the_impact_shot_cs2_shows_stays_as_it_is() {
    let mut w = World::new();
    for side in ["right", "left"] {
        w.edit(impact(json!({"side": side}))).unwrap();
    }
    let (path, other) = (Id::Path(1), Id::Path(2));
    let set = json!([{"do": "impact_set", "path": 1, "camera": {"height": 30}}]);
    let refused = |w: &mut World, req: Request| {
        show_in_cs2(w, path);
        let before = w.everything();
        assert_eq!(code(w.send(req.clone())), "cs2_shown", "{req:?}");
        assert_eq!(w.shown, Some(path), "{req:?}");
        assert_eq!(w.everything(), before, "{req:?}");
    };
    let edit = Request::Edit {
        changes: serde_json::from_value(set).unwrap(),
        request: None,
    };
    for req in [edit, Request::Undo, Request::Redo] {
        refused(&mut w, req.clone());
        // A draft only shows what it would look like.
        let before = w.everything();
        let higher = json!([{"do": "impact_set", "path": 1, "camera": {"height": 35}}]);
        let d = drafted(&mut w, Some(Item::Path(1)), higher).unwrap();
        assert!(d.draft);
        assert_eq!(w.everything(), before);

        show_in_cs2(&mut w, other);
        w.send(req).unwrap();
        assert_eq!(w.shown, None);
        assert_ne!(w.doc, before.0);
        assert_eq!(w.doc.paths[1], before.0.paths[1]);
    }
}

/// A new impact shot is a new path: it goes through as long as nothing else
/// in the same list reaches what CS2 shows.
#[test]
fn an_impact_shot_can_be_added_while_cs2_shows_something() {
    let mut w = World::new();
    w.edit(impact(json!({"side": "right"}))).unwrap();
    a_path(&mut w);
    a_follow_shot(&mut w);
    let new = impact(json!({"side": "left"}));
    for id in [Id::Path(1), Id::Path(2), Id::Shot(1)] {
        show_in_cs2(&mut w, id);
        let before = w.doc.clone();
        w.edit(new.clone()).unwrap();
        assert_eq!(w.shown, None, "{id:?}");
        let had = before.paths.len();
        assert_eq!(w.doc.paths.len(), had + 1, "{id:?}");
        assert_eq!(w.doc.paths[..had], before.paths[..], "{id:?}");
        assert_eq!(w.doc.shots, before.shots, "{id:?}");
    }
    show_in_cs2(&mut w, Id::Path(1));
    let mut list = new;
    let set = json!({"do": "impact_set", "path": 1, "camera": {"height": 30}});
    list.as_array_mut().unwrap().push(set);
    let before = w.everything();
    assert_eq!(code(w.edit(list)), "cs2_shown");
    assert_eq!(w.shown, Some(Id::Path(1)));
    assert_eq!(w.everything(), before);
}

/// The next "Play in CS2" plays what is selected, so while CS2 is open an
/// add-on's change, undo or redo leaves the user's selection where it is.
#[test]
fn a_change_moves_the_selection_only_while_cs2_is_closed() {
    let project = || {
        let mut w = World::new();
        for _ in 0..3 {
            a_path(&mut w);
        }
        a_follow_shot(&mut w);
        // The user is on path 2, at its second key, and looks through it.
        w.sel = Selection::path_key(1, Some(1));
        w.view.set_path(true);
        w
    };
    for (changes, made) in [
        (json!([{"do": "path_new"}]), (Some(4), None)),
        (
            json!([{"do": "path_set", "path": 1, "smoothing": "linear"}, {"do": "path_new"}]),
            (Some(4), None),
        ),
        (
            json!([{"do": "key_set", "path": 1, "key": 800, "fov": 40}]),
            (Some(1), None),
        ),
        (
            json!([{"do": "key_add", "path": 1, "tick": 600, "pose": key(0, 50.0)["pose"]}]),
            (Some(1), None),
        ),
        (json!([{"do": "shot_new", "moment": 0}]), (Some(2), Some(2))),
        (impact(json!({"side": "left"})), (Some(4), None)),
    ] {
        let mut w = project();
        let e = w.edit(changes.clone()).unwrap();
        assert_eq!((e.selection.path, e.selection.shot), made, "{changes}");

        let mut w = project();
        show_in_cs2(&mut w, Id::Path(3));
        let mine = w.sel.clone();
        let e = w.edit(changes.clone()).unwrap();
        assert_eq!(w.sel, mine, "{changes}");
        // Every answer is about the user's item too.
        let s = w.status();
        assert_eq!(e.selection, s.selection, "{changes}");
        assert_eq!((s.selection.path, s.selection.key), (Some(2), Some(800)));
        assert_eq!(s.view.show, Show::Path(2), "{changes}");
        for step in [Request::Undo, Request::Redo] {
            w.send(step).unwrap();
            assert_eq!(w.sel, mine, "{changes}");
        }
    }

    // A path before it goes and comes back: still path 2.
    let mut w = project();
    show_in_cs2(&mut w, Id::Path(3));
    let mine = w.sel.clone();
    w.edit(json!([{"do": "delete", "item": {"path": 1}}]))
        .unwrap();
    assert_eq!(w.sel, Selection::path_key(0, Some(1)));
    w.send(Request::Undo).unwrap();
    assert_eq!(w.sel, mine);
    w.send(Request::Redo).unwrap();
    assert_eq!(w.sel, Selection::path_key(0, Some(1)));

    // A selected shot stays selected, and no shot is picked for the user.
    let mut w = project();
    show_in_cs2(&mut w, Id::Path(3));
    for shot in [Some(0), None] {
        w.sel.shot = shot;
        w.sel.clear_keys();
        let mine = w.sel.clone();
        w.edit(json!([{"do": "shot_new", "moment": 0}, {"do": "path_new"}]))
            .unwrap();
        assert_eq!(w.sel, mine);
    }
}

/// The next "Play in CS2" would play another one, so what the user has
/// selected can't go while CS2 is open. Anything else about it may change.
#[test]
fn the_selected_item_cant_be_removed_while_cs2_is_open() {
    let shot = |i| {
        let mut sel = Selection::path_key(1, None);
        sel.select_shot(i);
        sel
    };
    let path = |i| Selection::path_key(i, None);
    let gone = |item: serde_json::Value| json!([{"do": "delete", "item": item}]);
    let project = |sel: &Selection, open| {
        let mut w = World::new();
        for _ in 0..3 {
            a_path(&mut w);
        }
        for _ in 0..2 {
            a_follow_shot(&mut w);
        }
        w.sel = sel.clone();
        if open {
            // Neither of them is what CS2 shows.
            show_in_cs2(&mut w, Id::Path(1));
        }
        w
    };
    let edit = |changes: &serde_json::Value| Request::Edit {
        changes: serde_json::from_value(changes.clone()).unwrap(),
        request: None,
    };
    let refused = |w: &mut World, req: Request| {
        let before = w.everything();
        let r = w.send(req.clone()).unwrap_err();
        assert_eq!((r.code.as_str(), r.message.as_str()), ("busy", SELECTED));
        assert_eq!((w.everything(), w.shown), (before, None), "{req:?}");
    };
    let mut and_a_new_one = gone(json!({"path": 2}));
    and_a_new_one
        .as_array_mut()
        .unwrap()
        .push(json!({"do": "path_new"}));
    for (sel, changes) in [
        (path(1), gone(json!({"path": 2}))),
        (path(2), gone(json!({"path": 3}))),
        (shot(0), gone(json!({"shot": 1}))),
        (shot(1), gone(json!({"shot": 2}))),
        (path(1), and_a_new_one),
    ] {
        refused(&mut project(&sel, true), edit(&changes));
        // With CS2 closed it goes, and so does its undo and redo.
        let mut w = project(&sel, false);
        for req in [edit(&changes), Request::Undo, Request::Redo] {
            w.send(req).unwrap_or_else(|r| panic!("{changes}: {r:?}"));
        }
        // CS2 opens, and the user has it selected again.
        w.send(Request::Undo).unwrap();
        w.sel = sel.clone();
        show_in_cs2(&mut w, Id::Path(1));
        refused(&mut w, Request::Redo);
    }

    // A path the add-on made, and the user has selected since.
    let mut w = project(&path(1), true);
    w.edit(json!([{"do": "path_new"}])).unwrap();
    w.sel = path(3);
    refused(&mut w, Request::Undo);
    w.sel = path(1);
    w.send(Request::Undo).unwrap();
    assert_eq!((w.doc.paths.len(), &w.sel), (3, &path(1)));

    // The one under a selected shot isn't what Play plays, and the selected
    // one may still change.
    let mut w = project(&shot(0), true);
    w.edit(gone(json!({"path": 2}))).unwrap();
    w.edit(json!([{"do": "shot_set", "shot": 1, "fov": 70}]))
        .unwrap();
    assert_eq!(w.sel.shot, Some(0));

    // What CS2 shows is the first reason.
    let mut w = project(&path(0), true);
    assert_eq!(code(w.edit(gone(json!({"path": 1})))), "cs2_shown");
}

/// Then it doesn't matter what CS2 shows.
#[test]
fn a_list_a_closing_cs2_and_an_unknown_state_keep_every_change_waiting() {
    let mut w = World::new();
    a_path(&mut w);
    a_path(&mut w);
    show_in_cs2(&mut w, Id::Path(1));
    let cs2 = w.busy.cs2.unwrap();
    assert_eq!(cs2.edits, Cs2Edits::ShownRefused);
    let closing = Cs2Info {
        stage: Cs2Stage::Closing,
        ..cs2
    };
    let unknown = Cs2Info {
        edits: Cs2Edits::Other,
        ..cs2
    };
    let before = w.everything();
    for (cs2, expected) in [
        (Cs2Info { list: true, ..cs2 }, "cs2_list"),
        (closing, "cs2_closing"),
        (unknown, "cs2_open"),
    ] {
        w.busy.cs2 = Some(cs2);
        let rename = json!([{"do": "path_set", "path": 2, "name": "x"}]);
        assert_eq!(code(w.edit(rename)), expected);
        assert_eq!(code(w.send(Request::Undo)), expected);
        assert_eq!(code(w.send(Request::Redo)), expected);
        assert_eq!(w.everything(), before);
    }
}

#[test]
fn a_project_cant_be_grown_without_end() {
    let mut w = World::new();
    let new = json!([{"do": "path_new"}]);
    for _ in 0..MAX_PATHS {
        w.edit(new.clone()).unwrap();
    }
    let before = w.everything();
    assert_eq!(code(w.edit(new)), "too_big");
    assert_eq!(w.everything(), before);
    // It can still be changed and made smaller.
    let id = w.doc.paths[0].id;
    w.edit(json!([{"do": "path_set", "path": id, "name": "Other"}]))
        .unwrap();
}

/// Paths are drawn along their whole length, so length counts too.
#[test]
fn an_add_on_cant_fill_the_view_with_endless_paths() {
    let mut w = World::new();
    let long = w.tl.tick_rate().ticks_in(60.0 * MAX_PATH_MINUTES);
    // The user's own: longer than an add-on may make in all.
    w.user_edit(|d| {
        let mut p = sightline_core::CameraPath::new("Long");
        for t in [0.0, long + 64.0] {
            p.insert(CameraKey {
                tick: Tick::new(t),
                pos: [0.0; 3],
                rot: sightline_core::Quaternion::IDENTITY,
                fov: 90.0,
            });
        }
        d.paths.push(p);
    });
    let more = json!([{
        "do": "path_new", "smoothing": "linear", "keys": [key(400, 0.0), key(800, 1.0)]
    }]);
    assert_eq!(code(w.edit(more.clone())), "too_big");
    // Changing it without making it longer is fine, and so is an empty path.
    let id = w.doc.paths[0].id;
    w.edit(json!([{"do": "path_set", "path": id, "name": "Mine"}, {"do": "path_new"}]))
        .unwrap();
    w.edit(json!([{"do": "delete", "item": {"path": id}}]))
        .unwrap();
    w.edit(more).unwrap();
}

#[test]
fn a_picture_never_ends_play_list_and_nothing_moves_while_cs2_restarts() {
    let mut w = World::new();
    w.busy.reviewing = true;
    w.playback.playing = true;
    assert_eq!(
        code(w.picture(CameraSpec::Free, Frames::Playhead)),
        "playing"
    );
    w.busy.reviewing = false;
    w.busy.relaunching = true;
    let before = w.everything();
    assert_eq!(code(w.send(Request::View { show: Show::Free })), "busy");
    assert_eq!(code(w.edit(json!([{"do": "path_new"}]))), "busy");
    assert_eq!(w.everything(), before);
}

#[test]
fn a_move_leaves_the_view_at_the_new_tick() {
    let mut w = World::new();
    let path = w
        .edit(json!([{"do": "path_new", "keys": [key(400, 0.0), key(800, 200.0)]}]))
        .unwrap()
        .paths[0]
        .id;
    let show = Show::Path(path);
    w.send(Request::View { show }).unwrap();
    w.send(Request::Seek {
        tick: Some(600.0),
        round: None,
        seconds: None,
    })
    .unwrap();
    // The user presses K before anything else has run.
    let pose = crate::editor::current_pose(&w.view, &w.cam);
    let eval = w.doc.paths[0].evaluator(w.tl.tick_rate()).unwrap();
    assert_eq!(Some(pose), eval.eval_tick(Tick::new(600.0)));
    let show = Show::Free;
    w.send(Request::View { show }).unwrap();
    assert_eq!(w.view.pose, None);
}

// ---- status ------------------------------------------------------------------

#[test]
fn a_saved_copy_of_a_demo_says_it_cant_be_recorded() {
    let mut w = World::new();
    w.cannot_record = Some("The demo's file can't be read.");
    let path = a_path(&mut w);
    let s = w.status();
    assert!(s.cannot_record.is_some());
    // Planning works.
    w.picture(CameraSpec::Path { path }, Frames::Playhead)
        .unwrap();
    assert_eq!(s.demo.unwrap().rounds.len(), 1);
}

// ---- review ------------------------------------------------------------------

#[test]
fn a_chase_shot_keeps_its_player_in_frame() {
    let mut w = World::new();
    let shot = a_follow_shot(&mut w);
    let r = w.review(Item::Shot(shot), None).unwrap();
    assert_eq!(r.subject, Some(0));
    let c = r.subject_view.unwrap();
    assert!(c.in_frame > 0.95, "{c:?}");
    assert!(c.height[0] > 0.1 && c.height[1] <= 1.0, "{c:?}");
    assert_eq!(c.in_sight, None, "no map, so nobody knows");
    assert_eq!(r.kills.len(), 3);
    for k in &r.kills {
        let v = k.victim_view.unwrap();
        assert!(v.in_frame && v.distance > 100.0, "{k:?}");
        assert!(k.victim_held.unwrap() > 0.9, "{k:?}");
    }
    assert_eq!(r.walls.state, WallState::NotChecked);
    assert!(r.not_checked.iter().any(|t| t.contains("no map geometry")));
    assert!(
        r.look_at
            .iter()
            .all(|t| (r.start as f64..=r.end as f64).contains(t))
    );
    assert!(r.look_at.contains(&799.0), "{:?}", r.look_at);
    assert!(!r.pending);
}

#[test]
fn a_camera_looking_away_is_told_so() {
    let mut w = World::new();
    let e = w
        .edit(json!([{"do": "shot_new", "moment": 0,
            "follow": {"framing": "in_front", "look": "aim", "turn": 180}}]))
        .unwrap();
    // Turned round: the victims are behind the camera or the player is.
    let r = w.review(Item::Shot(e.shots[0].id), None).unwrap();
    assert!(
        r.issues
            .iter()
            .any(|i| matches!(i.kind, IssueKind::KillNotSeen | IssueKind::SubjectNotSeen)),
        "{r:?}"
    );
}

#[test]
fn abrupt_moves_are_found_at_their_ticks() {
    let mut w = World::new();
    let e = w
        .edit(json!([{"do": "path_new", "smoothing": "linear", "keys": [
            key(400, 0.0), key(500, 20.0), key(504, 600.0), key(700, 640.0)]}]))
        .unwrap();
    let r = w.review(Item::Path(e.paths[0].id), None).unwrap();
    let i = r
        .issues
        .iter()
        .find(|i| i.kind == IssueKind::AbruptMove)
        .expect("found");
    assert!(i.from >= 490 && i.to <= 510, "{i:?}");
    // A calm dolly has none.
    let calm = a_path(&mut w);
    let r = w.review(Item::Path(calm), None).unwrap();
    assert!(
        r.issues.iter().all(|i| i.kind != IssueKind::AbruptMove),
        "{r:?}"
    );
}

#[test]
fn a_smoke_in_the_way_is_told() {
    let mut w = World::new();
    w.tl.effects = vec![AreaEffect {
        kind: EffectKind::Smoke,
        team: DemoTeam::Ct,
        start_tick: 500,
        end_tick: 1200,
        pos: [750.0, 40.0, 0.0],
    }];
    let shot = a_follow_shot(&mut w);
    let r = w.review(Item::Shot(shot), None).unwrap();
    let last = r.kills.last().unwrap().victim_view.unwrap();
    assert_eq!(last.sight, sightline_remote::Sight::Smoke);
    assert!(r.issues.iter().any(|i| i.kind == IssueKind::KillNotSeen));
}

#[test]
fn a_path_with_too_few_keys_cant_be_reviewed() {
    let mut w = World::new();
    let e = w.edit(json!([{"do": "path_new", "keys": [key(400, 0.0)], "smoothing": "linear"}]));
    assert_eq!(code(e), "too_few_keys");
    let e = w.edit(json!([{"do": "path_new"}])).unwrap();
    let id = e.paths[0].id;
    w.edit(json!([{"do": "key_add", "path": id, "tick": 400}]))
        .unwrap();
    assert_eq!(code(w.review(Item::Path(id), None)), "too_few_keys");
    assert_eq!(code(w.review(Item::Shot(3), None)), "no_shot");
}

/// The timeline's own key order and the wire's agree on what a key is.
#[test]
fn a_users_fractional_key_is_named_by_its_whole_tick() {
    let mut w = World::new();
    let p = a_path(&mut w);
    let k = w.doc.paths[0].keys()[0];
    w.user_edit(|d| {
        d.paths[0].replace(
            0,
            CameraKey {
                tick: Tick::new(410.0),
                ..k
            },
        );
    });
    w.edit(json!([{"do": "key_set", "path": p, "key": 410, "fov": 50}]))
        .unwrap();
    assert_eq!(w.doc.paths[0].keys()[0].fov, 50.0);
}

/// An impact shot of the kill at 600 (player 0 kills player 1).
fn impact(camera: serde_json::Value) -> serde_json::Value {
    json!([{"do": "impact_new", "kill": 600, "victim": 1, "camera": camera}])
}

/// Walls that are read (two triangles far away) or still on their way.
fn walls(read: bool) -> Option<crate::wall_check::WallCheck> {
    let mut wall = crate::wall_check::WallCheck::new(false);
    let far = [[9e3, 0.0, 0.0], [9e3, 9.0, 0.0], [9e3, 0.0, 9.0]];
    wall.geo = if read {
        crate::wall_check::Geo::Ready(std::sync::Arc::new(crate::collision::Geometry {
            bvh: sightline_core::bvh::Bvh::build(vec![far], vec![sightline_core::wall::WALL]),
            source: crate::collision::Source::Collision,
            triangles: 1,
            left_out_nodes: 0,
            left_out_triangles: 0,
            skipped_primitives: 0,
        }))
    } else {
        crate::wall_check::Geo::Loading
    };
    Some(wall)
}

#[test]
fn an_impact_shot_is_one_edit_and_a_draft_gives_the_same_camera() {
    let mut w = World::new();
    w.wall = walls(true);
    let before = w.doc.clone();
    let list = impact(json!({"side": "right", "fov": 60, "after": 2}));
    let review = |w: &mut World, item: Option<u32>, draft: serde_json::Value| {
        let req = Request::Review {
            item: item.map(Item::Path),
            subject: None,
            draft: serde_json::from_value(draft).unwrap(),
        };
        match w.send(req) {
            Ok(Response::Review(r)) => *r,
            other => panic!("{other:?}"),
        }
    };
    let d = review(&mut w, None, list.clone());
    assert_eq!(w.doc, before, "a draft leaves nothing");

    let e = w.edit(list).unwrap();
    let info = &e.paths[0];
    let made = info.impact.as_ref().unwrap();
    assert_eq!((made.kill, made.victim, made.fov), (600, 1, 60.0));
    assert_eq!(made.side, sightline_remote::Side::Right);
    assert!(e.done[0].contains("player 1") && e.done[0].contains("right side"));
    assert_eq!(w.doc.paths[0].tick_range().unwrap().0.0, 568.0);
    assert_eq!(w.doc.paths[0].tick_range().unwrap().1.0, 728.0);

    let real = review(&mut w, Some(info.id), json!([]));
    assert_eq!((d.start, d.end), (real.start, real.end));
    assert_eq!((&d.after_kill, &d.kills), (&real.after_kill, &real.kills));
    w.send(Request::Undo).unwrap();
    assert_eq!(w.doc, before, "one undo step");
}

#[test]
fn an_impact_shots_numbers_can_be_changed_until_a_key_is() {
    let mut w = World::new();
    let id = w.edit(impact(json!({"side": "left"}))).unwrap().paths[0].id;
    let set =
        |camera: serde_json::Value| json!([{"do": "impact_set", "path": id, "camera": camera}]);
    let e = w.edit(set(json!({"side": "right", "height": 40}))).unwrap();
    let made = e.paths[0].impact.as_ref().unwrap();
    assert_eq!(
        (made.side, made.height),
        (sightline_remote::Side::Right, 40.0)
    );
    assert_eq!(w.doc.paths.len(), 1);
    assert_eq!(code(w.edit(set(json!({})))), "impact_set");

    let key = w.doc.paths[0].keys()[0].tick.0 as i64;
    w.edit(json!([{"do": "key_set", "path": id, "key": key, "fov": 50}]))
        .unwrap();
    assert!(w.doc.paths[0].impact().is_none());
    assert_eq!(code(w.edit(set(json!({"height": 30})))), "not_impact");
    let plain = a_path(&mut w);
    let set = json!([{"do": "impact_set", "path": plain, "camera": {"height": 30}}]);
    assert_eq!(code(w.edit(set)), "not_impact");
}

#[test]
fn an_impact_shot_that_cant_be_is_refused_and_changes_nothing() {
    let mut w = World::new();
    let new =
        |kill: i64, victim: u16| json!([{"do": "impact_new", "kill": kill, "victim": victim}]);
    let before = w.everything();
    for (changes, want) in [
        (new(601, 1), "no_kill"),
        (new(600, 2), "no_kill"),
        (new(i64::MAX, 1), "no_kill"),
        (new(600, 99), "no_player"),
        (impact(json!({"angle": 181})), "range"),
        (impact(json!({"fov": 5})), "range"),
        (impact(json!({"after": 60})), "range"),
    ] {
        let r = w.edit(changes.clone()).unwrap_err();
        assert_eq!(r.code, want, "{changes}");
        assert!(!r.message.contains("Name") && !r.next_step().is_empty());
        assert!(!w.wanted, "{changes}");
        assert_eq!(w.everything(), before);
    }
}

/// The add-on sends the same request again until the walls are there, so
/// the refusal comes before any change.
#[test]
fn an_impact_shot_waits_for_the_maps_walls() {
    let mut w = World::new();
    w.wall = walls(false);
    let before = w.everything();
    for _ in 0..2 {
        assert_eq!(code(w.edit(impact(json!({})))), "walls_loading");
        assert!(w.wanted);
        assert_eq!(w.everything(), before);
    }
    // Even after a change that would have worked.
    let mut list = json!([{"do": "path_new", "keys": [key(500, 0.0), key(560, 9.0)]}]);
    let shot = impact(json!({}))[0].clone();
    list.as_array_mut().unwrap().push(shot);
    assert_eq!(code(w.edit(list.clone())), "walls_loading");
    assert_eq!(code(drafted(&mut w, None, list.clone())), "walls_loading");
    assert_eq!(w.everything(), before);
    w.wall = walls(true);
    w.edit(list).unwrap();
    assert!(!w.wanted && w.doc.paths.len() == 2);
}

/// However a request is put together, it can't spend more than one share.
#[test]
fn everything_in_one_request_shares_its_work() {
    let mut w = World::new();
    w.wall = walls(true);
    w.bodies = captured(where_they_stood(&w), 900.0);
    let list = impact(json!({"side": "right"}));
    let id = w.edit(list.clone()).unwrap().paths[0].id;
    let placing = w.spent;
    w.review(Item::Path(id), None).unwrap();
    let review = w.spent;
    assert!(placing > 0 && review > 0);
    w.send(Request::Undo).unwrap();
    drafted(&mut w, None, list.clone()).unwrap();
    assert_eq!(w.spent, placing + review);

    // One unit short of both: the shot is placed, the body not looked at.
    w.work = placing + review - 1;
    let r = drafted(&mut w, None, list.clone()).unwrap();
    assert!(r.after_kill.is_none());
    assert!(r.not_checked.iter().any(|n| n.contains("too much")));
    // Not even enough to place it: refused, nothing changed.
    w.work = 1;
    let before = w.everything();
    assert_eq!(code(w.edit(list)), "too_much");
    assert_eq!(w.everything(), before);
}

/// Without a shot line (a grenade) no camera looks along one.
#[test]
fn only_a_shot_with_a_line_is_said_to_look_along_it() {
    for (weapon, along) in [("ak47", true), ("hegrenade", false)] {
        let mut w = World::new();
        let mut kills = w.tl.kills.clone();
        for k in &mut kills {
            k.weapon = weapon.into();
        }
        w.tl = w.tl.with_kills(kills);
        let e = w.edit(impact(json!({"angle": 0}))).unwrap();
        assert_eq!(e.paths[0].impact.as_ref().unwrap().along, along, "{weapon}");
        assert_eq!(e.done[0].contains("along the shot"), along, "{e:?}");
    }
}

#[test]
fn the_search_points_at_one_kill_for_an_impact_shot() {
    let mut w = World::new();
    let m = w.moments(json!({"player": 0})).unwrap();
    let hint = m.moments[0].impact.unwrap();
    assert!(m.moments[0].kills.iter().any(|k| k.tick == hint.kill));
    let e = w
        .edit(json!([{"do": "impact_new", "kill": hint.kill, "victim": hint.victim}]))
        .unwrap();
    assert!(e.paths[0].impact.is_some());
}

/// Player 1's body after the kill at tick 600, captured lying at `at` until
/// tick `last`.
fn captured(at: [f64; 3], last: f64) -> Option<sightline_demo::ragdoll::Bodies> {
    use sightline_demo::ragdoll::{Bodies, BodyFrame, BodyTrack};
    let mut b = Bodies::default();
    b.insert(BodyTrack {
        player: 1,
        death_tick: 600,
        eye: [0.0; 3],
        alive: [None; 8],
        frames: [601.0, last]
            .map(|tick| BodyFrame {
                tick,
                points: [Some(at.map(|v| v as f32)); 8],
            })
            .into(),
    });
    Some(b)
}

/// A lying body's middle where player 1 stood right before the kill.
fn where_they_stood(w: &World) -> [f64; 3] {
    let mut poses = Vec::new();
    w.tl.players_at(sightline_core::Tick::new(599.0), &mut poses);
    let [x, y, z] = poses.iter().find(|p| p.player == 1).unwrap().pos;
    [x, y, z + 8.0]
}

#[test]
fn a_review_says_whether_a_captured_body_stays_in_the_picture() {
    use sightline_remote::Fall;
    let mut w = World::new();
    w.wall = walls(true);
    let e = w.edit(impact(json!({"side": "right"}))).unwrap();
    let id = e.paths[0].id;
    let bodies_said = |r: &Review| {
        let said = |v: &[String]| v.iter().any(|l| l.contains("body") || l.contains("fell"));
        let issues = r.issues.iter().any(|i| i.message.contains("body"));
        (issues, said(&r.measured), said(&r.estimated))
    };
    let unknown = |r: &Review| r.not_checked.iter().any(|l| l.contains("isn't known"));

    // Not captured: nothing is claimed but that it isn't known.
    let r = w.review(Item::Path(id), None).unwrap();
    let after = r.after_kill.as_ref().unwrap();
    assert_eq!((after.kill, after.victim), (600, 1));
    assert_eq!((after.fall, after.at.len()), (Fall::None, 0));
    assert!(unknown(&r), "{:?}", r.not_checked);
    assert_eq!(bodies_said(&r), (false, false, false), "{r:?}");

    // Captured where the victim stood: half a second, a second and the end,
    // 1.75 s after the kill.
    w.bodies = captured(where_they_stood(&w), 900.0);
    let r = w.review(Item::Path(id), None).unwrap();
    let after = r.after_kill.as_ref().unwrap();
    assert_eq!(after.fall, Fall::Captured);
    let ticks: Vec<i64> = after.at.iter().map(|v| v.tick).collect();
    assert_eq!(ticks, [632, 664, 712]);
    let end = after.at[2];
    assert!(end.in_frame >= 0.75 && end.width >= 0.15, "{after:?}");
    assert_eq!(end.blocked, Some(0.0));
    assert!(!unknown(&r));
    assert_eq!(bodies_said(&r), (false, true, false), "{r:?}");

    // A smoke that pops there after the kill hides it.
    let hidden = |r: &Review| {
        let of = |m: &str| m == "The body is mostly behind a smoke at the end.";
        r.issues.iter().any(|i| of(&i.message))
    };
    assert!(!hidden(&r), "{:?}", r.issues);
    w.tl.effects = vec![AreaEffect {
        kind: EffectKind::Smoke,
        team: DemoTeam::Ct,
        start_tick: 650,
        end_tick: 1200,
        pos: where_they_stood(&w).map(|v| v as f32),
    }];
    let r = w.review(Item::Path(id), None).unwrap();
    assert!(hidden(&r), "{:?}", r.issues);
    // One that has gone again by then doesn't.
    w.tl.effects[0].end_tick = 700;
    let r = w.review(Item::Path(id), None).unwrap();
    assert!(!hidden(&r), "{:?}", r.issues);
    w.tl.effects.clear();

    // Captured far away: the same shot now misses the body.
    let far = [900.0, 5000.0, 0.0];
    let said = |r: &Review, end: &str| {
        let of = |m: &str| m.starts_with("The body ") && m.ends_with(end);
        r.issues.iter().any(|i| of(&i.message))
    };
    w.bodies = captured(far, 900.0);
    let r = w.review(Item::Path(id), None).unwrap();
    assert_eq!(r.after_kill.as_ref().unwrap().fall, Fall::Captured);
    assert!(said(&r, "at the end."), "{:?}", r.issues);
    // One that is gone before the end is judged where it was last seen, and
    // one never seen at those ticks isn't claimed.
    w.bodies = captured(far, 640.0);
    let r = w.review(Item::Path(id), None).unwrap();
    assert_eq!(r.after_kill.as_ref().unwrap().fall, Fall::Captured);
    assert!(said(&r, "0.5 s after the kill."), "{:?}", r.issues);
    assert!(!said(&r, "at the end."), "{:?}", r.issues);
    w.bodies = captured(far, 610.0);
    let r = w.review(Item::Path(id), None).unwrap();
    let after = r.after_kill.as_ref().unwrap();
    assert_eq!((after.fall, after.at.len()), (Fall::None, 0));
    let line = |r: &Review, s: &str| r.not_checked.iter().any(|l| l.contains(s));
    assert!(line(&r, "doesn't reach the ticks") && !line(&r, "until the user"));
    // A bot's body can't be captured, so nobody is told to.
    w.bodies = None;
    let steamid = std::mem::take(&mut w.tl.players[1].steamid);
    let r = w.review(Item::Path(id), None).unwrap();
    assert!(line(&r, "a bot's can't be captured") && !line(&r, "until the user"));
    w.tl.players[1].steamid = steamid;

    // A path that ends with the kill has nothing after it.
    let e = w
        .edit(json!([{"do": "path_new", "keys": [key(500, 0.0), key(600, 9.0)]}]))
        .unwrap();
    let r = w.review(Item::Path(e.paths[0].id), None).unwrap();
    assert!(r.after_kill.is_none());
}

#[test]
fn a_picture_says_when_it_shows_a_captured_body() {
    let mut w = World::new();
    let e = w.edit(impact(json!({"side": "right"}))).unwrap();
    let camera = CameraSpec::Path {
        path: e.paths[0].id,
    };
    let shown = |w: &mut World, t: f64| {
        let p = w.picture(camera, Frames::At { ticks: vec![t] }).unwrap();
        assert!(!p.caption.contains("estimate"), "{}", p.caption);
        (p.fall, p.caption.contains("captured once in CS2"))
    };
    let captured_shown = (Some(sightline_remote::Fall::Captured), true);
    assert_eq!(shown(&mut w, 700.0), (None, false), "never a guess");
    // Where the camera looks at the end.
    let p = w
        .picture(camera, Frames::At { ticks: vec![700.0] })
        .unwrap();
    let pose = p.frames[0].pose;
    let ahead = pose.rot.rotate([1.0, 0.0, 0.0]);
    let at = std::array::from_fn(|i| pose.pos[i] + 100.0 * ahead[i]);
    w.bodies = captured(at, 900.0);
    assert_eq!(shown(&mut w, 700.0), captured_shown);
    assert_eq!(shown(&mut w, 590.0), (None, false), "before the kill");
    w.dead_players = false;
    assert_eq!(shown(&mut w, 700.0), (None, false), "not drawn");
}
