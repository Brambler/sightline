//! Victim impact shots in the app (research §40): a fixed, low camera beside
//! the shot that killed someone, which watches them get hit, drop and lie.
//!
//! The shot is an ordinary camera path that remembers the kill and the
//! numbers it was placed from ([`sightline_core::impact`]). [`of_kill`] and
//! [`change`] make and change one; the buttons here and an add-on's edits
//! (`remote::edit`) both call them, so they give the same camera.
//!
//! The demo holds no ragdoll (§30) and nothing here guesses one: the fall
//! shows, and is judged, only where the body was captured in CS2.

use bevy::prelude::*;
use bevy_egui::egui;
use sightline_core::bvh::{Budget, Bvh};
use sightline_core::impact::{
    self, AFTERS, ANGLES, BEFORE_SECONDS, BEFORES, DISTANCES, FOVS, HEIGHTS, Impact, NoShot,
    OutOfRange, REQUEST_WORK, Shot, Side, Wish,
};
use sightline_core::path::CameraPath;
use sightline_demo::impact::{kill_at, scene};
use sightline_demo::ragdoll::{BACK, Bodies, HEAD, HIP};
use sightline_demo::{KillEvent, Timeline};

use crate::demo::DemoTimeline;
use crate::editor::{self, ProjectState, Selection};
use crate::playback::Playback;
use crate::project::Document;
use crate::redraw::Redraw;
use crate::theme;
use crate::wall_check::WallCheck;
use crate::widgets;

type P = [f64; 3];

pub struct ImpactPlugin;

impl Plugin for ImpactPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Impacts>().add_systems(
            Update,
            make.after(crate::playback::reset_on_new_demo)
                .before(editor::settle_history),
        );
    }
}

// ---------------------------------------------------------------------------
// Making and changing one: plain functions.

/// Why there is no impact shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoImpact {
    /// The demo has no such kill, or it has no victim.
    NoKill,
    /// The demo doesn't show the victim right before the kill.
    Unseen,
    /// The path isn't an impact shot (any more).
    NotImpact,
    Range(OutOfRange),
    No(NoShot),
}

impl From<NoShot> for NoImpact {
    fn from(e: NoShot) -> Self {
        NoImpact::No(e)
    }
}

impl std::fmt::Display for NoImpact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoImpact::NoKill => f.write_str("This demo has no such kill of a player."),
            NoImpact::Unseen => {
                f.write_str("The demo doesn't show the victim right before that kill.")
            }
            NoImpact::NotImpact => f.write_str(
                "This path isn't an impact shot, or its keys were changed by hand since.",
            ),
            NoImpact::Range(r) => write!(f, "{r}."),
            NoImpact::No(NoShot::NoPlace(p)) => write!(
                f,
                "No good place for an impact shot of that kill: with most cameras {}.",
                p.text()
            ),
            NoImpact::No(NoShot::NoTime) => {
                f.write_str("The demo has no time around that kill for an impact shot.")
            }
            NoImpact::No(NoShot::TooMuch) => f.write_str(
                "Finding a place for that impact shot took too long. Try another angle or another kill.",
            ),
        }
    }
}

/// Add an impact shot of kill `k` as a new, selected path. What `wish`
/// leaves open is searched. Nothing changes on an error.
#[allow(clippy::too_many_arguments)]
pub fn of_kill(
    doc: &mut Document,
    sel: &mut Selection,
    tl: &Timeline,
    k: usize,
    name: Option<String>,
    wish: &Wish,
    walls: Option<&Bvh>,
    budget: &mut Budget,
) -> Result<(usize, Shot), NoImpact> {
    wish.check().map_err(NoImpact::Range)?;
    let kill = tl.kills.get(k).ok_or(NoImpact::NoKill)?;
    let victim = kill.victim.ok_or(NoImpact::NoKill)?;
    let s = scene(
        tl,
        k,
        wish.before.unwrap_or(BEFORE_SECONDS),
        editor::body_end(tl, kill.tick),
        walls,
        f64::from(doc.render.aspect()),
    )
    .ok_or(NoImpact::Unseen)?;
    let shot = impact::find(&s, wish, budget)?;
    let name = name.unwrap_or_else(|| editor::unique_path_name(doc));
    let mut path = CameraPath::new(name);
    shot.put_into(&mut path, kill.tick, victim);
    doc.paths.push(path);
    let i = doc.paths.len() - 1;
    *sel = Selection::path_key(i, None);
    Ok((i, shot))
}

/// Give impact shot `i` other numbers. Its name, visuals and place in the
/// list stay. The camera goes where it is told, with what is wrong there in
/// [`Shot::problems`]. Nothing changes on an error.
pub fn change(
    doc: &mut Document,
    i: usize,
    tl: &Timeline,
    wish: &Wish,
    walls: Option<&Bvh>,
    budget: &mut Budget,
) -> Result<Shot, NoImpact> {
    wish.check().map_err(NoImpact::Range)?;
    let now = *(doc.paths.get(i))
        .and_then(CameraPath::impact)
        .ok_or(NoImpact::NotImpact)?;
    let shot = placed(
        tl,
        &now,
        wish,
        walls,
        f64::from(doc.render.aspect()),
        budget,
    )?;
    shot.put_into(&mut doc.paths[i], now.kill, now.victim);
    Ok(shot)
}

/// The camera of `now` with the numbers of `wish`.
fn placed(
    tl: &Timeline,
    now: &Impact,
    wish: &Wish,
    walls: Option<&Bvh>,
    aspect: f64,
    budget: &mut Budget,
) -> Result<Shot, NoImpact> {
    let camera = wish.over(now.camera);
    // The numbers may come from a project file.
    Wish {
        side: None,
        angle: Some(camera.angle),
        distance: Some(camera.distance),
        height: Some(camera.height),
        fov: Some(camera.fov),
        before: Some(camera.before),
        after: Some(camera.after),
    }
    .check()
    .map_err(NoImpact::Range)?;
    let k = kill_at(tl, now.kill, now.victim).ok_or(NoImpact::NoKill)?;
    let last = editor::body_end(tl, now.kill);
    let s = scene(tl, k, camera.before, last, walls, aspect).ok_or(NoImpact::Unseen)?;
    Ok(impact::place(&s, camera, budget)?)
}

/// What to know about a placed shot, as sentences without a player's name.
pub fn notes(shot: &Shot) -> Vec<String> {
    let mut out = Vec::new();
    for p in &shot.problems {
        out.push(format!("Check it: {}.", p.text()));
    }
    if shot.along {
        out.push("The camera looks along the shot, not across it.".into());
    }
    if shot.obstructed {
        out.push("Another player or a smoke may be in the way.".into());
    }
    if shot.cut_short {
        out.push(
            "It holds shorter than asked: after that the round is over or the body gone.".into(),
        );
    }
    if shot.off_floor {
        out.push(
            "There's no floor close under the camera, so its height counts from the victim's level.".into(),
        );
    }
    if !shot.walls_checked {
        out.push("Walls weren't checked: the map's geometry isn't there.".into());
    }
    out
}

/// The captured bodies falling or lying at `tick`: head, back and hip of
/// each, those that are known.
pub fn bodies_at(tl: &Timeline, captured: &Bodies, tick: f64) -> Vec<Vec<P>> {
    let longest = tl
        .tick_rate()
        .ticks_in(sightline_demo::ragdoll::BODY_SECONDS)
        .ceil();
    let upto = tl.kills.partition_point(|k| f64::from(k.tick) <= tick);
    tl.kills[..upto]
        .iter()
        .rev()
        .take_while(|k| f64::from(k.tick) >= tick - longest)
        .filter_map(|k| body_at(captured, k, tick))
        .collect()
}

/// The body of `kill` at `tick` as captured in CS2. `None` without a capture
/// and outside it.
pub fn body_at(captured: &Bodies, kill: &KillEvent, tick: f64) -> Option<Vec<P>> {
    let p = captured.find(kill.victim?, kill.tick)?.points(tick);
    let points: Vec<P> = [HEAD, BACK, HIP].iter().filter_map(|&i| p[i]).collect();
    (!points.is_empty()).then_some(points)
}

// ---------------------------------------------------------------------------
// The app's side.

/// What the card shows about an impact shot.
struct Placed {
    of: (Impact, f64),
    shot: Result<Shot, NoImpact>,
}

/// What the buttons asked for, and what was worked out for the card.
#[derive(Resource, Default)]
pub struct Impacts {
    /// A kill picked for an impact shot (an index into
    /// [`Timeline::kills`]), waiting for the map's geometry.
    asked: Option<usize>,
    /// Which geometry `placed` was worked out with.
    walls: usize,
    placed: Option<Placed>,
}

impl Impacts {
    /// Make an impact shot of kill `k`, once the map has been read.
    pub fn ask(&mut self, k: usize) {
        self.asked = Some(k);
    }

    /// `now` as placed in this demo, worked out once.
    fn placed(&mut self, tl: &Timeline, now: Impact, walls: Option<&Bvh>, aspect: f64) -> &Placed {
        let of = (now, aspect);
        if self.placed.as_ref().is_none_or(|p| p.of != of) {
            let budget = &mut Budget::new(REQUEST_WORK, None);
            let shot = placed(tl, &now, &Wish::default(), walls, aspect, budget);
            self.placed = None;
            return self.placed.insert(Placed { of, shot });
        }
        self.placed.as_ref().expect("just checked")
    }
}

/// Makes the impact shot a button asked for. The map's walls are read first,
/// which can take a few seconds. The undo step is `editor::settle_history`'s.
#[allow(clippy::too_many_arguments)]
fn make(
    demo: Option<Res<DemoTimeline>>,
    mut impacts: ResMut<Impacts>,
    mut wall: ResMut<WallCheck>,
    mut doc: ResMut<Document>,
    mut sel: ResMut<Selection>,
    mut project: ResMut<ProjectState>,
    mut playback: ResMut<Playback>,
    redraw: Option<ResMut<Redraw>>,
) {
    // Another project's demo is still loading: what was asked is about the
    // old one.
    if demo.as_ref().is_none_or(|d| d.is_changed()) || project.pending_view.is_some() {
        impacts.asked = None;
        impacts.placed = None;
    }
    // Another map's geometry never takes an old one's place within a frame.
    let walls = wall.geometry().map_or(0, |g| std::ptr::from_ref(g).addr());
    if impacts.walls != walls {
        impacts.walls = walls;
        impacts.placed = None;
    }
    let (Some(k), Some(demo)) = (impacts.asked, demo) else {
        return;
    };
    if wall.geometry_coming() {
        wall.want_geometry();
        project.info("Reading the map to place the impact shot…");
        if let Some(mut redraw) = redraw {
            redraw.keep();
        }
        return;
    }
    impacts.asked = None;
    let walls = wall.geometry().map(|g| &g.bvh);
    let budget = &mut Budget::new(REQUEST_WORK, None);
    let wish = Wish::default();
    match of_kill(&mut doc, &mut sel, &demo.0, k, None, &wish, walls, budget) {
        Ok((i, shot)) => {
            playback.playing = false;
            if let Some((start, _)) = doc.paths[i].tick_range() {
                playback.tick = start;
            }
            let mut said = format!("Added an impact shot: {}.", doc.paths[i].name);
            for n in notes(&shot) {
                said.push(' ');
                said.push_str(&n);
            }
            project.info(said);
        }
        Err(e) => project.error(e.to_string()),
    }
}

/// "Impact shot" in a kill's menu. True when it was picked.
pub fn menu_button(ui: &mut egui::Ui, kill: &KillEvent) -> bool {
    let r = ui
        .add_enabled(kill.victim.is_some(), egui::Button::new("Impact shot"))
        .on_disabled_hover_text("No player died in this kill.")
        .on_hover_text(HELP);
    if r.clicked() {
        ui.close();
    }
    r.clicked()
}

pub const HELP: &str = "A low camera beside the victim as they are hit and fall. The demo \
                        doesn't hold the fall: the 3D view shows it once the body is captured in CS2.";

/// The numbers of the active path's impact shot, if it is one.
pub fn card(ui: &mut egui::Ui, tl: Option<&Timeline>, ed: &mut crate::ui::Editor) {
    let i = ed.sel.path;
    let Some(now) = ed.doc.paths.get(i).and_then(CameraPath::impact).copied() else {
        return;
    };
    let bodies = crate::bodies::shown(ui.ctx());
    let (captured, capturing, busy, notice, too_old) = {
        let s = bodies.lock();
        (
            s.bodies.find(now.victim, now.kill).is_some(),
            s.capturing == Some((now.victim, now.kill)),
            s.capturing.is_some(),
            s.notice.clone(),
            s.hlae_too_old,
        )
    };
    let note = if captured {
        "Captured in CS2"
    } else {
        "Fall not captured"
    };
    widgets::card(ui, "impact", "Impact shot", Some(note), false, true, |ui| {
        let Some(tl) = tl else {
            ui.weak("Open this project's demo to change these.");
            return;
        };
        let reading = ed.wall.geometry_coming();
        if reading {
            ed.wall.want_geometry();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Reading the map…");
            });
        }
        let wish = ui.add_enabled_ui(!reading, |ui| numbers(ui, &now)).inner;
        let walls = ed.wall.geometry().map(|g| &g.bvh);
        if wish != Wish::default() {
            let budget = &mut Budget::new(REQUEST_WORK, None);
            match change(&mut ed.doc, i, tl, &wish, walls, budget) {
                Ok(_) => ed.sel.clamp(&ed.doc),
                Err(e) => ed.project.error(e.to_string()),
            }
        }
        let now = ed.doc.paths[i].impact().copied().unwrap_or(now);
        let aspect = f64::from(ed.doc.render.aspect());
        if !reading {
            match &ed.impacts.placed(tl, now, walls, aspect).shot {
                Ok(shot) => {
                    for n in notes(shot) {
                        let colour = if shot.problems.is_empty() {
                            theme::egui_rgb(theme::MUTED)
                        } else {
                            theme::WARN
                        };
                        ui.add(egui::Label::new(egui::RichText::new(n).color(colour)).wrap());
                    }
                }
                Err(e) => {
                    ui.colored_label(theme::WARN, e.to_string());
                }
            }
        }
        // CS2 watches the player by SteamID.
        let human = tl
            .players
            .get(usize::from(now.victim))
            .is_some_and(|p| p.steamid.is_some());
        if captured {
            ui.weak("The body was captured once in CS2. In a recording it can end up elsewhere.");
        } else if human {
            ui.weak("The 3D view shows the fall once the body is captured.");
        }
        if capturing {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Capturing in CS2…");
            });
            ui.weak(crate::ui::CAPTURING);
        } else if ui
            .add_enabled(human && !busy, egui::Button::new("Capture body in CS2"))
            .on_disabled_hover_text(if human {
                "Another body is being captured."
            } else {
                "A bot's body can't be captured: CS2 finds the player by SteamID."
            })
            .on_hover_text(
                "Launches CS2 through HLAE (windowed, -insecure), plays this death and logs the \
                 body, then closes CS2 and puts its settings back. The shot works without it.",
            )
            .clicked()
        {
            bodies.request(now.victim, now.kill);
        }
        if let Some(n) = notice.filter(|_| !capturing) {
            ui.weak(n);
            if too_old {
                crate::hlae_setup::update_button(ui);
            }
        }
    });
}

/// The rows of the card; what was changed this frame.
fn numbers(ui: &mut egui::Ui, now: &Impact) -> Wish {
    let c = now.camera;
    let mut wish = Wish::default();
    let mut side = c.side;
    ui.horizontal(|ui| {
        ui.label("Side");
        let options = [
            (Side::Left, "Left", "Left of the shot, seen from the killer"),
            (
                Side::Right,
                "Right",
                "Right of the shot, seen from the killer",
            ),
        ];
        if widgets::segmented(ui, &mut side, &options) {
            wish.side = Some(side);
        }
    });
    let mut row =
        |label: &str, tip: &str, v: f64, (min, max): (f64, f64), step: f64, suffix: &str| {
            ui.horizontal(|ui| {
                ui.label(label);
                let mut new = v;
                let changed = ui
                    .add(
                        egui::DragValue::new(&mut new)
                            .speed(step)
                            .range(min..=max)
                            .clamp_existing_to_range(false)
                            .max_decimals(if step < 0.1 { 2 } else { 0 })
                            .suffix(suffix),
                    )
                    .on_hover_text(tip)
                    .changed();
                (changed && new != v).then_some(new)
            })
            .inner
        };
    wish.angle = row(
        "Angle",
        "90 is side on, less looks back from behind the victim, more from the killer's side",
        c.angle,
        ANGLES,
        1.0,
        "°",
    );
    wish.distance = row(
        "Distance",
        "From the victim, along the floor",
        c.distance,
        DISTANCES,
        1.0,
        " u",
    );
    wish.height = row(
        "Height",
        "Above the floor under the camera",
        c.height,
        HEIGHTS,
        1.0,
        " u",
    );
    wish.fov = row(
        "FOV",
        "Field of view, as CS2 counts it",
        c.fov,
        FOVS,
        0.5,
        "°",
    );
    wish.before = row(
        "Before",
        "Seconds before the kill",
        c.before,
        BEFORES,
        0.02,
        " s",
    );
    wish.after = row(
        "After",
        "Seconds after the kill",
        c.after,
        AFTERS,
        0.02,
        " s",
    );
    wish
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::History;
    use sightline_demo::ragdoll::{BodyFrame, BodyTrack};
    use sightline_demo::{DemoInfo, NO_AGENT, Player, PlayerSample, Team};

    const KILL: i32 = 1000;

    /// 64 ticks/s, ticks 0..=2000. Player 0 at the origin's left shoots
    /// player 1, who stands at the origin, at tick 1000.
    fn demo() -> Timeline {
        let player = |name: &str| Player {
            name: name.into(),
            steamid: None,
            crosshair: None,
        };
        let sample = |player: u16, team, alive, x| PlayerSample {
            player,
            team,
            alive,
            pos: [x, 0.0, 0.0],
            pitch: 0.0,
            yaw: 0.0,
            body_yaw: 0.0,
            agent: NO_AGENT,
            weapon: sightline_demo::weapon::NO_WEAPON,
            crouched: false,
            airborne: false,
            eye_height: sightline_demo::STANDING_EYE,
        };
        let mut rows = Vec::new();
        for t in 0..=2000 {
            rows.push((t, sample(0, Team::T, true, -500.0)));
            rows.push((t, sample(1, Team::Ct, t < KILL, 0.0)));
        }
        let kill = KillEvent {
            tick: KILL,
            attacker: Some(0),
            victim: Some(1),
            attacker_team: Team::T,
            victim_team: Team::Ct,
            weapon: "ak47".into(),
            headshot: true,
        };
        let players = vec![player("secret one"), player("secret two")];
        Timeline::new(DemoInfo::default(), players, rows, vec![], vec![], vec![])
            .with_kills(vec![kill])
    }

    fn work() -> Budget<'static> {
        Budget::new(REQUEST_WORK, None)
    }

    fn made(tl: &Timeline) -> (Document, Selection) {
        let (mut doc, mut sel) = (Document::default(), Selection::default());
        let wish = Wish::default();
        of_kill(&mut doc, &mut sel, tl, 0, None, &wish, None, &mut work()).unwrap();
        (doc, sel)
    }

    /// Four walls round the victim, closer than any camera may stand.
    fn cell() -> Bvh {
        let h = 30.0;
        let c = [[-h, -h], [h, -h], [h, h], [-h, h]];
        let mut tris = Vec::new();
        for i in 0..4 {
            let ([ax, ay], [bx, by]) = (c[i], c[(i + 1) % 4]);
            let p = |x, y, z| [x, y, z];
            tris.push([p(ax, ay, -10.0), p(bx, by, -10.0), p(bx, by, 200.0)]);
            tris.push([p(ax, ay, -10.0), p(bx, by, 200.0), p(ax, ay, 200.0)]);
        }
        let kinds = vec![sightline_core::wall::WALL; tris.len()];
        Bvh::build(tris, kinds)
    }

    #[test]
    fn a_kill_becomes_a_named_and_selected_path() {
        let tl = demo();
        let (doc, sel) = made(&tl);
        let p = &doc.paths[0];
        assert_eq!(p.name, "Path 1", "no player's name");
        assert_eq!((sel.path, sel.shot), (0, None));
        assert!(p.roam);
        let i = p.impact().unwrap();
        assert_eq!((i.kill, i.victim), (KILL, 1));
        let (a, b) = p.tick_range().unwrap();
        assert_eq!((a.0, b.0), (968.0, 1112.0), "0.5 s before to 1.75 s after");
        assert!(p.evaluator(tl.tick_rate()).is_some(), "it plays");
    }

    #[test]
    fn changing_the_numbers_keeps_the_rest() {
        let tl = demo();
        let (mut doc, _) = made(&tl);
        doc.paths[0].name = "Mine".into();
        doc.paths[0].left_out = true;
        let was = *doc.paths[0].impact().unwrap();
        let wish = Wish {
            side: Some(was.camera.side.other()),
            after: Some(1.0),
            ..Wish::default()
        };
        change(&mut doc, 0, &tl, &wish, None, &mut work()).unwrap();
        let p = &doc.paths[0];
        assert_eq!((p.name.as_str(), p.left_out), ("Mine", true));
        assert_eq!(p.impact().unwrap().camera, wish.over(was.camera));
        assert_eq!(p.tick_range().unwrap().1.0, 1064.0);
    }

    #[test]
    fn a_refusal_changes_nothing() {
        let tl = demo();
        let (mut doc, mut sel) = made(&tl);
        let before = (doc.clone(), sel.clone());
        let far = Wish {
            distance: Some(1e9),
            ..Wish::default()
        };
        let cell = cell();
        let none = Wish::default();
        let b = &mut work();
        let r = of_kill(&mut doc, &mut sel, &tl, 0, None, &far, None, b);
        assert!(matches!(r, Err(NoImpact::Range(_))), "{r:?}");
        let r = of_kill(&mut doc, &mut sel, &tl, 7, None, &none, None, b);
        assert_eq!(r.unwrap_err(), NoImpact::NoKill);
        let r = of_kill(&mut doc, &mut sel, &tl, 0, None, &none, Some(&cell), b);
        assert!(matches!(r, Err(NoImpact::No(NoShot::NoPlace(_)))), "{r:?}");
        let r = of_kill(
            &mut doc,
            &mut sel,
            &tl,
            0,
            None,
            &none,
            Some(&cell),
            &mut Budget::new(1, None),
        );
        assert_eq!(r.unwrap_err(), NoImpact::No(NoShot::TooMuch));
        let r = change(&mut doc, 0, &tl, &far, None, b);
        assert!(matches!(r, Err(NoImpact::Range(_))), "{r:?}");
        assert_eq!((&doc, &sel), (&before.0, &before.1));
        // Moved by hand, the numbers no longer describe it.
        let mut key = doc.paths[0].keys()[0];
        key.pos[0] += 5.0;
        doc.paths[0].insert(key);
        let r = change(&mut doc, 0, &tl, &none, None, b);
        assert_eq!(r.unwrap_err(), NoImpact::NotImpact);
    }

    #[test]
    fn a_body_shows_only_as_captured() {
        let tl = demo();
        let mut b = Bodies::default();
        assert!(bodies_at(&tl, &b, 1050.0).is_empty(), "never a guess");
        let frame = |tick| BodyFrame {
            tick,
            points: [Some([1.0, 2.0, 3.0]); 8],
        };
        b.insert(BodyTrack {
            player: 1,
            death_tick: KILL,
            eye: [0.0; 3],
            alive: [None; 8],
            frames: vec![frame(1001.0), frame(1100.0)],
        });
        assert_eq!(bodies_at(&tl, &b, 1050.0), [vec![[1.0, 2.0, 3.0]; 3]]);
        assert!(bodies_at(&tl, &b, 999.0).is_empty());
        assert!(bodies_at(&tl, &b, 1200.0).is_empty(), "after the capture");
    }

    /// The systems with what `make` reads.
    fn app(tl: Timeline) -> App {
        let mut app = App::new();
        app.insert_resource(DemoTimeline(std::sync::Arc::new(tl)))
            .insert_resource(WallCheck::new(true))
            .init_resource::<Impacts>()
            .init_resource::<Document>()
            .init_resource::<Selection>()
            .init_resource::<ProjectState>()
            .init_resource::<Playback>()
            .add_systems(Update, make);
        app.update();
        app
    }

    #[test]
    fn a_button_adds_the_shot_as_one_undo_step() {
        let mut app = app(demo());
        let first = app.world().resource::<Document>().clone();
        app.world_mut().resource_mut::<Impacts>().ask(0);
        app.update();
        let w = app.world();
        let mut doc = w.resource::<Document>().clone();
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(w.resource::<Playback>().tick.0, 968.0);
        assert!(w.resource::<Impacts>().asked.is_none());
        let mut history = History::default();
        history.reset(&first);
        assert!(history.commit(&doc));
        assert!(history.undo(&mut doc));
        assert!(doc.paths.is_empty());
    }

    #[test]
    fn another_demo_drops_what_was_asked() {
        let mut app = app(demo());
        app.world_mut().resource_mut::<Impacts>().ask(0);
        app.insert_resource(DemoTimeline(std::sync::Arc::new(demo())));
        app.update();
        assert!(app.world().resource::<Document>().paths.is_empty());
        assert!(app.world().resource::<Impacts>().asked.is_none());
    }

    #[test]
    fn a_number_of_a_project_file_is_checked() {
        let tl = demo();
        let (doc, _) = made(&tl);
        let mut now = *doc.paths[0].impact().unwrap();
        now.camera.distance = 1e300;
        let r = placed(&tl, &now, &Wish::default(), None, 1.5, &mut work());
        assert!(matches!(r, Err(NoImpact::Range(_))), "{r:?}");
        now.camera.distance = 100.0;
        now.kill = i32::MAX;
        let r = placed(&tl, &now, &Wish::default(), None, 1.5, &mut work());
        assert_eq!(r.unwrap_err(), NoImpact::NoKill);
    }
}
