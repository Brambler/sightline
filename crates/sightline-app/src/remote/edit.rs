//! An add-on's changes to the project (research §28): a list done in order
//! on a copy, together or not at all, and settled as one undo step marked as
//! an add-on's. Values out of range are refused, never clamped; only a
//! shot's ends are cut to its player's life, as Sightline cuts them, and the
//! reply says so.

use sightline_core::bvh::Budget;
use sightline_core::impact::{Side, Wish};
use sightline_core::pov::{BodyMount, FRAMINGS, MAX_OFFSET, MAX_SMOOTHING, MIN_TICKS};
use sightline_core::wall_fix::FixKind;
use sightline_core::{CameraPath, FollowCamera, PovShot, Tick};
use sightline_demo::Timeline;
use sightline_remote::{
    Body, Change, Edited, FollowLook, FollowSet, Framing, ImpactSet, Item, Key, MAX_CHANGES,
    MAX_ITEM_NAME_CHARS, MAX_KEYS, MAX_PATH_MINUTES, MAX_PATHS, MAX_PROJECT_KEYS, MAX_SHOTS, Pose,
    Refusal, RefusalKind as K, Smoothing, WallFix, cs2,
};

use super::dispatch::{
    Ctx, KEY_FOV, bad, check_angles, check_fov, check_pos, check_pose, check_range, in_demo,
    key_index, path_index, path_info, player_index, refuse, rot, selection_info, shot_index,
    shot_info, shot_player, shown,
};
use super::text;
use crate::editor::{self, Selection, ShotBounds};
use crate::impact::{self, NoImpact};
use crate::project::{By, Document, Item as AppItem};

/// Frames per second a shot may record at (the shot card's range).
const FPS: (f64, f64) = (1.0, 1000.0);

/// Every change or none, on a copy: the project and the selection as they
/// would be, and a line for each change.
pub fn worked_out(
    changes: &[Change],
    cx: &Ctx,
) -> Result<(Document, Selection, Vec<String>), Refusal> {
    if changes.is_empty() || changes.len() > MAX_CHANGES {
        return bad("changes", format!("Give 1 to {MAX_CHANGES} changes."));
    }
    let mut doc = cx.doc.clone();
    let mut sel = cx.sel.clone();
    let mut done = Vec::new();
    let mut work = cx.work.borrow_mut();
    for (n, change) in changes.iter().enumerate() {
        let anchor = doc.id_of(AppItem::selected(&sel));
        let line = one(change, &mut doc, &mut sel, cx, &mut work).map_err(|mut r| {
            if changes.len() > 1 {
                r.message = format!("Change {}: {} None of them was made.", n + 1, r.message);
            }
            r
        })?;
        if !cx.history.number_new(&mut doc) {
            return refuse(
                K::Refused,
                "too_big",
                "The project has no number left for another item. Nothing was changed.",
            );
        }
        // Give a new item its id and its place now, so the document is
        // settled when it is committed and the guard in the reply holds.
        doc.tidy(anchor);
        sel.clamp(&doc);
        done.push(line);
    }
    too_big(cx.doc, &doc, cx.tl)?;
    Ok((doc, sel, done))
}

/// Do every change or none.
pub fn edit(changes: &[Change], cx: &mut Ctx) -> Result<Edited, Refusal> {
    let (doc, sel, mut done) = worked_out(changes, cx)?;
    leaves_cs2_alone(cx, &doc)?;
    let before = std::mem::replace(cx.doc, doc);
    settle_selection(cx, &before, Some(sel));
    if !cx.grants.names {
        cx.own.gave(&before, cx.doc);
    }
    if !cx.history.commit_by(cx.doc, By::AddOn) {
        done.push("The project was already like that, so there is nothing to undo.".into());
    }
    Ok(edited(cx, &before, done))
}

/// Refuses a change that reaches what CS2 shows: Sightline sends the look of
/// the playing path or shot live, and its next Play sends the camera
/// (research §28.5). `after` is the whole project as the change would leave
/// it, so it doesn't matter which words made it. Everything an add-on writes
/// to the project comes through here first.
///
/// While CS2 is open it can't take away what the user has selected either:
/// their next "Play in CS2" would play another path or shot.
fn leaves_cs2_alone(cx: &mut Ctx, after: &Document) -> Result<(), Refusal> {
    cx.shown = cx.on_air.touched(cx.doc, after);
    if cx.shown.is_some() {
        return refuse(K::Busy, "cs2_shown", cs2::SHOWN);
    }
    let selected = cx.doc.id_of(AppItem::selected(cx.sel));
    if cx.busy.cs2.is_some() && selected.is_some_and(|id| after.find(id).is_none()) {
        return refuse(K::Busy, "busy", SELECTED);
    }
    Ok(())
}

/// Why the selected path or shot stays while CS2 is open.
pub const SELECTED: &str = "The user has that path or shot selected in Sightline, and CS2 is open, \
     so add-ons can't remove it now. Nothing was changed.";

/// What is selected after a change from `before`: what the change `made` or
/// changed. While CS2 is open the user's own selection stays instead, because
/// their next "Play in CS2" plays what is selected.
fn settle_selection(cx: &mut Ctx, before: &Document, made: Option<Selection>) {
    if cx.busy.cs2.is_some() {
        *cx.sel = cx.sel.carried(before, cx.doc);
    } else if let Some(made) = made {
        *cx.sel = made;
    } else {
        cx.sel.clamp(cx.doc);
    }
}

/// Refuses to grow a project past what an add-on may (every undo step holds
/// a copy of it, and every path is drawn along its whole length). One that is bigger already can still be changed and shrunk.
fn too_big(before: &Document, after: &Document, tl: Option<&Timeline>) -> Result<(), Refusal> {
    let keys = |d: &Document| d.paths.iter().map(|p| p.keys().len()).sum::<usize>();
    for (was, now, most, what) in [
        (before.paths.len(), after.paths.len(), MAX_PATHS, "paths"),
        (before.shots.len(), after.shots.len(), MAX_SHOTS, "shots"),
        (keys(before), keys(after), MAX_PROJECT_KEYS, "keys"),
    ] {
        if now > most && now > was {
            return refuse(
                K::Refused,
                "too_big",
                format!("An add-on can't take a project past {most} {what}. Nothing was changed."),
            );
        }
    }
    let ticks = |d: &Document| -> f64 {
        let ranges = d.paths.iter().filter_map(|p| p.tick_range());
        ranges.map(|(a, b)| b.0 - a.0).sum()
    };
    let most = tl.map_or(f64::INFINITY, |tl| {
        tl.tick_rate().ticks_in(60.0 * MAX_PATH_MINUTES)
    });
    if ticks(after) > most && ticks(after) > ticks(before) {
        return refuse(
            K::Refused,
            "too_big",
            format!(
                "An add-on can't take a project past {MAX_PATH_MINUTES} minutes of camera paths \
                 in all. Nothing was changed."
            ),
        );
    }
    Ok(())
}

/// Undo the last step, if an add-on made it.
pub fn undo(cx: &mut Ctx) -> Result<Edited, Refusal> {
    if cx.history.can_undo(cx.doc) && !cx.history.can_undo_add_on(cx.doc) {
        return refuse(
            K::Refused,
            "users_change",
            "The last change was the user's, not an add-on's, so it stays.",
        );
    }
    if let Some(after) = cx.history.after_undo_add_on(cx.doc) {
        leaves_cs2_alone(cx, &after)?;
    }
    let before = cx.doc.clone();
    if !cx.history.undo_add_on(cx.doc) {
        return refuse(K::Refused, "nothing_to_undo", "There is nothing to undo.");
    }
    settle_selection(cx, &before, None);
    Ok(edited(
        cx,
        &before,
        vec!["Undid the last add-on change.".into()],
    ))
}

/// Redo what an add-on last undid.
pub fn redo(cx: &mut Ctx) -> Result<Edited, Refusal> {
    if cx.history.can_redo(cx.doc) && !cx.history.can_redo_add_on(cx.doc) {
        return refuse(
            K::Refused,
            "users_change",
            "The user undid that step, so only they can redo it.",
        );
    }
    if let Some(after) = cx.history.after_redo_add_on(cx.doc) {
        leaves_cs2_alone(cx, &after)?;
    }
    let before = cx.doc.clone();
    if !cx.history.redo_add_on(cx.doc) {
        return refuse(K::Refused, "nothing_to_redo", "There is nothing to redo.");
    }
    settle_selection(cx, &before, None);
    Ok(edited(cx, &before, vec!["Redid it.".into()]))
}

/// The reply: what differs from `before`, item by item.
fn edited(cx: &Ctx, before: &Document, done: Vec<String>) -> Edited {
    let doc = &*cx.doc;
    let gone_paths = before
        .paths
        .iter()
        .filter(|p| !doc.paths.iter().any(|q| q.id == p.id))
        .map(|p| Item::Path(p.id));
    let gone_shots = before
        .shots
        .iter()
        .filter(|s| !doc.shots.iter().any(|q| q.id == s.id))
        .map(|s| Item::Shot(s.id));
    Edited {
        guard: cx.guard(),
        done,
        paths: doc
            .paths
            .iter()
            .filter(|p| !before.paths.contains(p))
            .map(|p| path_info(cx, p, true))
            .collect(),
        shots: doc
            .shots
            .iter()
            .filter(|s| !before.shots.contains(s))
            .map(|s| shot_info(cx, s, true))
            .collect(),
        removed: gone_paths.chain(gone_shots).collect(),
        selection: selection_info(cx.sel, doc),
        can_undo: cx.history.can_undo_add_on(doc),
        can_redo: cx.history.can_redo_add_on(doc),
    }
}

/// A path's or shot's name: trimmed, 1 to 64 characters, nothing invisible.
pub fn check_name(name: &str) -> Result<String, Refusal> {
    let t = name.trim();
    let n = t.chars().count();
    if n == 0 || n > MAX_ITEM_NAME_CHARS || !text::is_plain(t) {
        return bad(
            "name",
            format!(
                "A name must be 1 to {MAX_ITEM_NAME_CHARS} visible characters with no line breaks."
            ),
        );
    }
    Ok(t.to_string())
}

/// One change, on the working copy. The line it returns says what was done.
fn one(
    change: &Change,
    doc: &mut Document,
    sel: &mut Selection,
    cx: &Ctx,
    work: &mut Budget,
) -> Result<String, Refusal> {
    match change {
        Change::PathNew {
            name,
            keys,
            smoothing,
        } => path_new(doc, sel, cx, name.as_deref(), keys, *smoothing),
        Change::PathSet {
            path,
            name,
            smoothing,
        } => {
            let i = path_index(doc, *path)?;
            if name.is_none() && smoothing.is_none() {
                return bad("path_set", "Give a name or a smoothing.");
            }
            let name = name.as_deref().map(check_name).transpose()?;
            if let Some(s) = smoothing {
                set_smoothing(&mut doc.paths[i], *s)?;
            }
            if let Some(n) = name {
                doc.paths[i].name = n;
            }
            Ok(format!("Changed path {path}."))
        }
        Change::KeyAdd {
            path,
            tick,
            pose,
            replace,
        } => key_add(doc, sel, cx, *path, *tick, *pose, *replace),
        Change::KeySet {
            path,
            key,
            tick,
            pos,
            angles,
            fov,
        } => {
            let i = path_index(doc, *path)?;
            let k = key_index(&doc.paths[i], *key)?;
            if tick.is_none() && pos.is_none() && angles.is_none() && fov.is_none() {
                return bad("key_set", "Give a tick, pos, angles or fov to change.");
            }
            let mut new = doc.paths[i].keys()[k];
            if let Some(t) = tick {
                new.tick = key_tick(cx.demo()?, *t)?;
            }
            if let Some(p) = pos {
                new.pos = check_pos(*p)?;
            }
            if let Some(a) = angles {
                new.rot = rot(check_angles(*a)?);
            }
            if let Some(f) = fov {
                new.fov = check_fov(*f, KEY_FOV)?;
            }
            *sel = Selection::path_key(i, Some(k));
            if !editor::edit_key(doc, sel, new) {
                return refuse(
                    K::Refused,
                    "occupied",
                    format!(
                        "Path {path} already has a key at tick {}.",
                        new.tick.round()
                    ),
                );
            }
            Ok(format!("Changed path {path}'s key at tick {key}."))
        }
        Change::KeysDelete { path, keys } => {
            let i = path_index(doc, *path)?;
            if keys.is_empty() || keys.len() > MAX_KEYS {
                return bad("keys", format!("Name 1 to {MAX_KEYS} keys by their ticks."));
            }
            for (n, k) in keys.iter().enumerate() {
                if keys[..n].contains(k) {
                    return bad("keys", format!("The key at tick {k} is named twice."));
                }
            }
            for k in keys {
                let at = key_index(&doc.paths[i], *k)?;
                doc.paths[i].remove(at);
            }
            if sel.path == i {
                sel.clear_keys();
            }
            Ok(format!("Deleted {} key(s) of path {path}.", keys.len()))
        }
        Change::ShotNew {
            moment,
            player,
            start,
            end,
            name,
            follow,
            fov,
        } => {
            let new = NewShot {
                moment: *moment,
                player: *player,
                start: *start,
                end: *end,
                name: name.as_deref(),
                follow: follow.as_ref(),
                fov: *fov,
            };
            shot_new(doc, sel, cx, new)
        }
        Change::ShotSet {
            shot,
            name,
            start,
            end,
            follow,
            eyes,
            fov,
            fps,
        } => {
            let set = SetShot {
                name: name.as_deref(),
                start: *start,
                end: *end,
                follow: follow.as_ref(),
                eyes: *eyes,
                fov: *fov,
                fps: *fps,
            };
            shot_set(doc, cx, *shot, set)
        }
        Change::Delete { item } => {
            match *item {
                Item::Path(id) => {
                    let i = path_index(doc, id)?;
                    doc.paths.remove(i);
                    // The user's selection follows its own item.
                    match sel.path.cmp(&i) {
                        std::cmp::Ordering::Equal => sel.clear_keys(),
                        std::cmp::Ordering::Greater => sel.path -= 1,
                        std::cmp::Ordering::Less => {}
                    }
                    Ok(format!("Deleted path {id}."))
                }
                Item::Shot(id) => {
                    let i = shot_index(doc, id)?;
                    doc.shots.remove(i);
                    sel.shot = match sel.shot {
                        Some(s) if s == i => None,
                        Some(s) if s > i => Some(s - 1),
                        other => other,
                    };
                    Ok(format!("Deleted shot {id}."))
                }
            }
        }
        Change::WallFix { path, fix } => {
            let i = path_index(doc, *path)?;
            let kind = match fix {
                WallFix::NudgeOut => FixKind::NudgeOut,
                WallFix::Straighten => FixKind::Straighten,
                WallFix::LiftOver => FixKind::LiftOver,
                WallFix::GoAround => FixKind::GoAround,
            };
            let done = cx
                .facts
                .wall
                .is_some_and(|w| crate::wall_check::apply_fix(w, doc, sel, i, kind));
            if !done {
                return refuse(
                    K::Refused,
                    "no_fix",
                    format!("Sightline has no such fix for path {path} as it is now."),
                );
            }
            Ok(format!("{} on path {path}.", kind.label()))
        }
        Change::ImpactNew {
            kill,
            victim,
            name,
            camera,
        } => {
            let camera = camera.unwrap_or_default();
            impact_new(doc, sel, cx, *kill, *victim, name.as_deref(), camera, work)
        }
        Change::ImpactSet { path, camera } => impact_set(doc, cx, *path, *camera, work),
    }
}

// ---- impact shots --------------------------------------------------------------

/// Refused before anything changes: the caller sets off the reading
/// (`dispatch::apply`), and the same request works once the map is there.
fn walls_ready(cx: &Ctx) -> Result<(), Refusal> {
    if cx.facts.wall.is_some_and(|w| w.geometry_coming()) {
        return refuse(
            K::Busy,
            "walls_loading",
            "The map's walls are still being read.",
        );
    }
    Ok(())
}

fn wish_of(s: ImpactSet) -> Result<Wish, Refusal> {
    let wish = Wish {
        side: s.side.map(|s| match s {
            sightline_remote::Side::Left => Side::Left,
            sightline_remote::Side::Right => Side::Right,
        }),
        angle: s.angle,
        distance: s.distance,
        height: s.height,
        fov: s.fov,
        before: s.before,
        after: s.after,
    };
    match wish.check() {
        Ok(()) => Ok(wish),
        Err(r) => Err(no_impact(NoImpact::Range(r))),
    }
}

fn no_impact(e: NoImpact) -> Refusal {
    use sightline_core::impact::NoShot;
    let (kind, code) = match e {
        NoImpact::NoKill => (K::NotFound, "no_kill"),
        NoImpact::Unseen => (K::Refused, "no_kill"),
        NoImpact::NotImpact => (K::Refused, "not_impact"),
        NoImpact::Range(_) => (K::BadRequest, "range"),
        NoImpact::No(NoShot::NoPlace(_) | NoShot::NoTime) => (K::Refused, "no_place"),
        NoImpact::No(NoShot::TooMuch) => (K::Refused, "too_much"),
    };
    Refusal::coded(kind, code, e.to_string())
}

/// Where the camera stands and what to look out for.
fn placed_line(what: String, path: &CameraPath, shot: &sightline_core::impact::Shot) -> String {
    let c = &shot.camera;
    let range = path.tick_range().map_or(String::new(), |(a, b)| {
        format!(", from tick {} to {}", a.round(), b.round())
    });
    let mut line = format!(
        "{what}: {} side, {:.0} units away at {:.0} degrees, {:.0} units high, FOV {:.0}{range}.",
        c.side.label(),
        c.distance,
        c.angle,
        c.height,
        c.fov,
    );
    for n in impact::notes(shot) {
        line.push(' ');
        line.push_str(&n);
    }
    line
}

#[allow(clippy::too_many_arguments)]
fn impact_new(
    doc: &mut Document,
    sel: &mut Selection,
    cx: &Ctx,
    kill: i64,
    victim: u16,
    name: Option<&str>,
    camera: ImpactSet,
    work: &mut Budget,
) -> Result<String, Refusal> {
    let tl = cx.demo()?;
    let victim = player_index(tl, victim)?;
    let Some(k) = i32::try_from(kill)
        .ok()
        .and_then(|t| sightline_demo::impact::kill_at(tl, t, victim))
    else {
        return refuse(
            K::NotFound,
            "no_kill",
            format!("Player {victim} isn't killed at tick {kill}."),
        );
    };
    let name = name.map(check_name).transpose()?;
    let wish = wish_of(camera)?;
    walls_ready(cx)?;
    let walls = cx.facts.wall.and_then(|w| w.geometry()).map(|g| &g.bvh);
    let (i, shot) =
        impact::of_kill(doc, sel, tl, k, name, &wish, walls, work).map_err(no_impact)?;
    Ok(placed_line(
        format!("Added an impact shot of player {victim}, killed at tick {kill}"),
        &doc.paths[i],
        &shot,
    ))
}

fn impact_set(
    doc: &mut Document,
    cx: &Ctx,
    path: u32,
    camera: ImpactSet,
    work: &mut Budget,
) -> Result<String, Refusal> {
    let i = path_index(doc, path)?;
    let tl = cx.demo()?;
    if camera == ImpactSet::default() {
        return bad("impact_set", "Give at least one number to change.");
    }
    if doc.paths[i].impact().is_none() {
        return Err(no_impact(NoImpact::NotImpact));
    }
    let wish = wish_of(camera)?;
    walls_ready(cx)?;
    let walls = cx.facts.wall.and_then(|w| w.geometry()).map(|g| &g.bvh);
    let shot = impact::change(doc, i, tl, &wish, walls, work).map_err(no_impact)?;
    Ok(placed_line(
        format!("Changed path {path}'s impact shot"),
        &doc.paths[i],
        &shot,
    ))
}

// ---- paths -------------------------------------------------------------------

/// A whole tick inside the demo.
fn key_tick(tl: &Timeline, t: i64) -> Result<Tick, Refusal> {
    // Beyond 2^53 the cast rounds, but that is far outside any demo.
    in_demo(tl, t as f64).map(Tick::new)
}

fn set_smoothing(path: &mut CameraPath, s: Smoothing) -> Result<(), Refusal> {
    let (to, needed) = match s {
        Smoothing::Linear => (editor::Smoothing::Linear, 2),
        Smoothing::Cubic => (editor::Smoothing::Cubic, 4),
        Smoothing::Custom => {
            return refuse(
                K::Refused,
                "custom",
                "Custom smoothing is set per channel in Sightline.",
            );
        }
    };
    let n = path.keys().len();
    if n > 0 && n < needed {
        return refuse(
            K::Refused,
            "too_few_keys",
            format!("That smoothing needs {needed} keys; the path has {n}."),
        );
    }
    editor::set_smoothing(path, to);
    Ok(())
}

fn path_new(
    doc: &mut Document,
    sel: &mut Selection,
    cx: &Ctx,
    name: Option<&str>,
    keys: &[Key],
    smoothing: Option<Smoothing>,
) -> Result<String, Refusal> {
    let name = name.map(check_name).transpose()?;
    if keys.len() > MAX_KEYS {
        return bad(
            "keys",
            format!("A path takes at most {MAX_KEYS} keys here."),
        );
    }
    let mut path = CameraPath::new(name.unwrap_or_else(|| editor::unique_path_name(doc)));
    for k in keys {
        let key = editor::key_at(key_tick(cx.demo()?, k.tick)?, check_pose(k.pose)?);
        if path.keys().iter().any(|o| o.tick == key.tick) {
            return refuse(
                K::Refused,
                "occupied",
                format!("Two of the keys are at tick {}.", k.tick),
            );
        }
        path.insert(key);
    }
    let smoothing = smoothing.unwrap_or(if keys.is_empty() || keys.len() >= 4 {
        Smoothing::Cubic
    } else {
        Smoothing::Linear
    });
    set_smoothing(&mut path, smoothing)?;
    doc.paths.push(path);
    *sel = Selection::path_key(doc.paths.len() - 1, None);
    Ok(format!("Added a path with {} key(s).", keys.len()))
}

fn key_add(
    doc: &mut Document,
    sel: &mut Selection,
    cx: &Ctx,
    path: u32,
    tick: Option<i64>,
    pose: Option<Pose>,
    replace: bool,
) -> Result<String, Refusal> {
    let i = path_index(doc, path)?;
    let tl = cx.demo()?;
    let t = key_tick(
        tl,
        tick.unwrap_or_else(|| i64::from(cx.playback.tick.round())),
    )?;
    let pose = match pose {
        Some(p) => check_pose(p)?,
        None => shown(cx),
    };
    if !replace && doc.paths[i].keys().iter().any(|k| k.tick == t) {
        return refuse(
            K::Refused,
            "occupied",
            format!("Path {path} already has a key at tick {}.", t.round()),
        );
    }
    *sel = Selection::path_key(i, None);
    let replaced = editor::add_key(doc, sel, editor::key_at(t, pose));
    let verb = if replaced { "Replaced" } else { "Added" };
    Ok(format!("{verb} path {path}'s key at tick {}.", t.round()))
}

// ---- shots -------------------------------------------------------------------

/// `base` with the given settings changed.
pub fn follow(base: FollowCamera, set: &FollowSet) -> Result<FollowCamera, Refusal> {
    let mut f = base;
    if let Some(framing) = set.framing {
        let i = Framing::ALL
            .iter()
            .position(|x| *x == framing)
            .unwrap_or_default();
        f = f.framed_as(&FRAMINGS[i].2);
    }
    let offset = (-MAX_OFFSET, MAX_OFFSET);
    let turn = (-180.0, 180.0);
    for (what, value, range, field) in [
        ("back", set.back, offset, &mut f.back),
        ("right", set.right, offset, &mut f.right),
        ("up", set.up, offset, &mut f.up),
        ("turn", set.turn, turn, &mut f.turn),
        ("tilt", set.tilt, turn, &mut f.tilt),
        ("roll", set.roll, turn, &mut f.roll),
        (
            "follow_pitch",
            set.follow_pitch,
            (0.0, 1.0),
            &mut f.follow_pitch,
        ),
        (
            "smoothing",
            set.smoothing,
            (0.0, MAX_SMOOTHING),
            &mut f.smoothing,
        ),
    ] {
        if let Some(v) = value {
            *field = check_range(what, v, range)?;
        }
    }
    match set.look {
        Some(FollowLook::Aim) => f.look = sightline_core::FollowLook::Aim,
        Some(FollowLook::Player) => f.look = sightline_core::FollowLook::Player,
        None => {}
    }
    match set.body {
        Some(Body::None) => f.body = None,
        Some(Body::Head) => f.body = Some(BodyMount::Head),
        Some(Body::Back) => f.body = Some(BodyMount::Back),
        None => {}
    }
    Ok(f)
}

/// `[a, b]` cut to `bounds` as Sightline cuts a shot, and whether it was
/// cut.
fn cut(a: Tick, b: Tick, bounds: ShotBounds) -> Result<(Tick, Tick, bool), Refusal> {
    let start =
        a.0.max(f64::from(bounds.lo))
            .min(f64::from(bounds.last_start));
    let end = b.0.min(f64::from(bounds.hi));
    if end - start < MIN_TICKS {
        return refuse(
            K::Refused,
            "too_short",
            format!(
                "Nothing is left of that shot: the player is alive from tick {} to {}.",
                bounds.lo, bounds.hi
            ),
        );
    }
    let was_cut = start != a.0 || end != b.0;
    Ok((Tick::new(start), Tick::new(end), was_cut))
}

fn cut_note(start: Tick, end: Tick, was_cut: bool) -> String {
    if was_cut {
        format!(
            ", cut to ticks {} to {} because the shot can only show the player's life",
            start.round(),
            end.round()
        )
    } else {
        String::new()
    }
}

struct NewShot<'a> {
    moment: Option<u32>,
    player: Option<u16>,
    start: Option<i64>,
    end: Option<i64>,
    name: Option<&'a str>,
    follow: Option<&'a FollowSet>,
    fov: Option<f64>,
}

fn shot_new(
    doc: &mut Document,
    sel: &mut Selection,
    cx: &Ctx,
    new: NewShot,
) -> Result<String, Refusal> {
    let tl = cx.demo()?;
    let name = new.name.map(check_name).transpose()?;
    let fov = new.fov.map(|f| check_fov(f, KEY_FOV)).transpose()?;
    let camera = new
        .follow
        .map(|f| follow(FollowCamera::default(), f))
        .transpose()?;
    let asked = |t: Option<i64>| t.map(|t| key_tick(tl, t)).transpose();
    let (start, end) = (asked(new.start)?, asked(new.end)?);
    // Whose shot, over what, and a tick of the life it is cut to.
    let (player, start, end, anchor) = match (new.moment, new.player) {
        (Some(n), player) => {
            let m = cx.all_moments().get(n as usize).ok_or_else(|| {
                Refusal::coded(K::NotFound, "no_moment", format!("There is no moment {n}."))
            })?;
            if player.is_some_and(|p| p != m.player) {
                return bad("player", "That moment is another player's.");
            }
            let start = start.unwrap_or(Tick::from_int(m.start));
            let end = end.unwrap_or(Tick::from_int(m.end));
            let kill = tl
                .kills
                .get(m.first_kill())
                .map_or(start, |k| Tick::from_int(k.tick));
            let anchor = Tick::new(kill.0.min(end.0).max(start.0));
            (m.player, start, end, anchor)
        }
        (None, Some(p)) => {
            let start = match start {
                Some(s) => s,
                None => key_tick(tl, i64::from(cx.playback.tick.round()))?,
            };
            let end = end.unwrap_or_else(|| {
                let len = tl.tick_rate().ticks_in(editor::SHOT_SECONDS);
                let last = tl.tick_range().map_or(f64::MAX, |(_, b)| b.0);
                Tick::new((start.0 + len).round().min(last.floor()))
            });
            (player_index(tl, p)?, start, end, start)
        }
        (None, None) => return bad("shot_new", "Give a moment or a player."),
    };
    if end.0 - start.0 < MIN_TICKS {
        return bad("range", "The shot must end after it starts.");
    }
    let Some(steamid) = tl.players[usize::from(player)].steamid else {
        return refuse(
            K::Refused,
            "bot",
            format!("Player {player} is a bot, and CS2 can't lock a shot to a bot."),
        );
    };
    // Bounds are those of the life around `start`, so measure at the anchor.
    let mut shot = PovShot::new("", steamid, anchor, Tick::new(anchor.0 + MIN_TICKS));
    shot.follow = camera;
    shot.fov = fov;
    let bounds = editor::shot_bounds(tl, &shot).ok_or_else(|| {
        Refusal::coded(
            K::Refused,
            "not_alive",
            format!("Player {player} isn't alive at tick {}.", anchor.round()),
        )
    })?;
    let (a, b, was_cut) = cut(start, end, bounds)?;
    (shot.start, shot.end) = (a, b);
    let prefix = if camera.is_some() { "Follow" } else { "POV" };
    shot.name = name.unwrap_or_else(|| editor::unique_name(doc, prefix));
    let body = body_note(cx, tl, &shot, player);
    doc.shots.push(shot);
    sel.select_shot(doc.shots.len() - 1);
    let kind = if camera.is_some() { "follow" } else { "POV" };
    Ok(format!(
        "Added a {kind} shot of player {player}{}.{body}",
        cut_note(a, b, was_cut)
    ))
}

/// What a shot that stays on the body can't show yet.
fn body_note(cx: &Ctx, tl: &Timeline, shot: &PovShot, player: u16) -> &'static str {
    let on_body = shot.follow.is_some_and(|f| f.body.is_some());
    let death = tl.life_at(player, shot.start).and_then(|l| l.death);
    match death {
        Some(d) if on_body && shot.end.0 >= f64::from(d) => {
            let captured = cx.facts.bodies.is_some_and(|b| b.find(player, d).is_some());
            if captured {
                ""
            } else {
                " The body hasn't been captured from CS2, so pictures after the death hold \
                 still; a recording follows the real body."
            }
        }
        _ => "",
    }
}

struct SetShot<'a> {
    name: Option<&'a str>,
    start: Option<i64>,
    end: Option<i64>,
    follow: Option<&'a FollowSet>,
    eyes: bool,
    fov: Option<f64>,
    fps: Option<f64>,
}

fn shot_set(doc: &mut Document, cx: &Ctx, id: u32, set: SetShot) -> Result<String, Refusal> {
    let i = shot_index(doc, id)?;
    let old = doc.shots[i].clone();
    if set.eyes && set.follow.is_some() {
        return bad("shot_set", "Give follow or eyes, not both.");
    }
    let camera = set.eyes || set.follow.is_some();
    let range = set.start.is_some() || set.end.is_some();
    if set.name.is_none() && !camera && !range && set.fov.is_none() && set.fps.is_none() {
        return bad("shot_set", "Give something to change.");
    }
    let mut new = old.clone();
    if let Some(n) = set.name {
        new.name = check_name(n)?;
    }
    if let Some(f) = set.fov {
        new.fov = Some(check_fov(f, KEY_FOV)?);
    }
    if let Some(f) = set.fps {
        new.fps = Some(check_range("The frame rate", f, FPS)?);
    }
    if set.eyes {
        new.follow = None;
    }
    if let Some(f) = set.follow {
        new.follow = Some(follow(old.follow.unwrap_or_default(), f)?);
    }
    let (mut note, mut body) = (String::new(), "");
    if range || camera {
        let tl = cx.demo()?;
        let player = shot_player(tl, &old)?;
        if let Some(t) = set.start {
            new.start = key_tick(tl, t)?;
        }
        if let Some(t) = set.end {
            new.end = key_tick(tl, t)?;
        }
        if new.end.0 - new.start.0 < MIN_TICKS {
            return bad("range", "The shot must end after it starts.");
        }
        match editor::shot_bounds(tl, &new) {
            Some(bounds) => {
                let (a, b, was_cut) = cut(new.start, new.end, bounds)?;
                (new.start, new.end) = (a, b);
                note = cut_note(a, b, was_cut);
                body = body_note(cx, tl, &new, player);
            }
            // A new camera on a shot that was already out of place is the
            // user's to sort out; a new range must be a good one.
            None if range => {
                let alive = editor::shot_bounds(tl, &old).map_or_else(String::new, |b| {
                    format!(
                        " Around this shot they are alive from {} to {}.",
                        b.lo, b.hi
                    )
                });
                return refuse(
                    K::Refused,
                    "not_alive",
                    format!(
                        "Player {player} isn't alive at tick {}.{alive}",
                        new.start.round()
                    ),
                );
            }
            None => {}
        }
    }
    doc.shots[i] = new;
    Ok(format!("Changed shot {id}{note}.{body}"))
}
