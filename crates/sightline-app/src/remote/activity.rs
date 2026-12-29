//! What add-ons changed, request by request, and "Undo all" for one request
//! (research §28.8).
//!
//! **Which changes belong together.** Nothing tells a tool which of the
//! user's messages it is called for, so Sightline can't know. The assistant
//! says it: an edit carries the request in a few words, and edits in a row
//! with the same words from the same add-on are one group. An edit
//! without words stands alone. Nothing is guessed from pauses.
//!
//! **Undo all** compares, it doesn't replay. Every edit is kept as each
//! path's and shot's state before and after it. Going back from the state
//! now, each step must fit onto the next; where one doesn't, someone else
//! changed that item in between, and the whole undo is refused with nothing
//! touched. So a change of the user's on another item stays, and one on the
//! same item is never lost; neither is a new item of an add-on's that the
//! user has since filed in a folder. What was already undone (Ctrl+Z, or by
//! the add-on) is recognised the same way. The result is one ordinary undo step
//! of the user's.

use std::cell::OnceCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::prelude::*;
use sightline_core::{CameraPath, PovShot};

use super::text::{clean_name, inner_quotes};
use crate::editor::Selection;
use crate::project::{Document, History, Item, ListItem, ListPlace};

/// Changes kept in all. Past this, or past [`MAX_KEPT_KEYS`], the changes of
/// one request to the same item become one; then the oldest whole requests go.
const MAX_CHANGES: usize = 2_000;
/// Requests kept; the oldest go.
const MAX_REQUESTS: usize = 100;
/// Camera keys kept in all, in the states before and after each change: a
/// copy of a long path is large, and every one is looked at after each edit.
const MAX_KEPT_KEYS: usize = 200_000;

/// A path or a shot as it was.
#[derive(Clone, Debug, PartialEq)]
enum State {
    Path(CameraPath),
    Shot(PovShot),
}

/// An item as it is in the project now.
#[derive(Clone, Copy, PartialEq)]
enum Now<'a> {
    Path(&'a CameraPath),
    Shot(&'a PovShot),
}

impl State {
    fn now(&self) -> Now<'_> {
        match self {
            Self::Path(p) => Now::Path(p),
            Self::Shot(s) => Now::Shot(s),
        }
    }

    fn keys(&self) -> usize {
        match self {
            Self::Path(p) => p.keys().len(),
            Self::Shot(_) => 1,
        }
    }
}

impl From<Now<'_>> for State {
    fn from(n: Now<'_>) -> Self {
        match n {
            Now::Path(p) => Self::Path(p.clone()),
            Now::Shot(s) => Self::Shot(s.clone()),
        }
    }
}

fn now_of(s: Option<&Arc<State>>) -> Option<Now<'_>> {
    s.map(|s| s.now())
}

/// Equal, without looking inside when it is the same copy.
fn same(a: Option<&Arc<State>>, b: Option<&Arc<State>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// One item an edit changed; `None` is "not there".
#[derive(Debug)]
struct Change {
    id: ListItem,
    before: Option<Arc<State>>,
    after: Option<Arc<State>>,
    /// What it did, as the user reads it.
    text: String,
    /// Where a deleted item was.
    place: Option<ListPlace>,
    /// The folder a new item was put in.
    folder: Option<u32>,
    /// Which edit of the group made it, counting up.
    edit: usize,
    /// Several changes made one: the states in between are forgotten.
    merged: bool,
}

/// What an add-on did for one request.
#[derive(Debug)]
struct Group {
    id: u64,
    /// The add-on's name.
    who: String,
    /// The install it came from, and the request's words.
    install: String,
    request: Option<String>,
    changes: Vec<Change>,
    /// Edits in it (each may hold several changes).
    edits: usize,
    /// Its first changes were dropped, so it can't be undone as a whole.
    cut: bool,
    /// Nothing of it was left in the project when it was last looked at. A
    /// new item may since have taken a deleted one's id.
    done: bool,
}

/// The log. Cleared with the undo history: a project opened next reuses ids.
#[derive(Resource, Default)]
pub struct Activity {
    groups: Vec<Group>,
    next: u64,
    epoch: u64,
    /// The next edit starts a group whatever it says (another demo).
    ended: bool,
    /// Requests went because of the limits: Undo all can't do them any more,
    /// and the list says so.
    dropped: bool,
    /// Goes up with every change here, for [`Activity::shown`].
    version: u64,
}

/// One change, as the user reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// It isn't in the project any more.
    pub undone: bool,
}

/// One request, as the user reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownGroup {
    pub id: u64,
    pub who: String,
    pub request: Option<String>,
    /// Its edits so far: Undo all is for what the user saw.
    pub edits: usize,
    pub lines: Vec<Line>,
    pub undo: Undo,
}

/// Whether "Undo all" can be done now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    Can,
    /// Nothing of it is left in the project.
    Done,
    /// Why not.
    Cant(String),
}

fn state(doc: &Document, id: ListItem) -> Option<Now<'_>> {
    match doc.find(id)? {
        Item::Path(i) => doc.paths.get(i).map(Now::Path),
        Item::Shot(i) => doc.shots.get(i).map(Now::Shot),
    }
}

fn ids(doc: &Document) -> impl Iterator<Item = ListItem> + '_ {
    let paths = doc.paths.iter().map(|p| ListItem::Path(p.id));
    paths.chain(doc.shots.iter().map(|s| ListItem::Shot(s.id)))
}

fn folder_of(doc: &Document, id: ListItem) -> Option<u32> {
    doc.slot_of(id).and_then(|s| s.folder)
}

/// Every item that differs. `known` are the last states already kept, shared
/// where they are the same. `added` are items the same request added before:
/// Undo all takes them away first, so a deleted item's place is told without
/// them.
fn differences(
    before: &Document,
    after: &Document,
    known: &HashMap<ListItem, Arc<State>>,
    added: &HashSet<ListItem>,
) -> Vec<Change> {
    let without: OnceCell<Document> = OnceCell::new();
    let place = |id| {
        let doc = without.get_or_init(|| {
            let mut d = before.clone();
            d.paths.retain(|p| !added.contains(&ListItem::Path(p.id)));
            d.shots.retain(|s| !added.contains(&ListItem::Shot(s.id)));
            d.tidy(None);
            d
        });
        // Its own, added by this request too: it doesn't come back.
        doc.place_of(id)
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids(before).chain(ids(after)) {
        if !seen.insert(id) {
            continue;
        }
        let (was, now) = (state(before, id), state(after, id));
        if was == now {
            continue;
        }
        let kept = known.get(&id).filter(|k| Some(k.now()) == was).cloned();
        let was = kept.or_else(|| was.map(|w| Arc::new(w.into())));
        let now = now.map(|n| Arc::new(State::from(n)));
        let place = now.is_none().then(|| place(id)).flatten();
        out.push(Change {
            id,
            text: line(was.as_deref(), now.as_deref()),
            before: was,
            after: now,
            place,
            folder: folder_of(after, id),
            edit: 0,
            merged: false,
        });
    }
    out
}

/// Make each unbroken run of changes to one item one change. A run stops
/// where something else changed the item, so nothing is undone over that.
fn merge(changes: &mut Vec<Change>) {
    let mut last: HashMap<ListItem, usize> = HashMap::new();
    let mut out: Vec<Change> = Vec::new();
    for c in changes.drain(..) {
        let earlier = last.get(&c.id).map(|&i| &mut out[i]);
        match earlier {
            Some(e) if e.after.is_some() && same(e.after.as_ref(), c.before.as_ref()) => {
                e.after = c.after;
                e.place = c.place;
                e.edit = c.edit;
                e.merged = true;
                if e.before.is_none() && e.after.is_none() {
                    e.text.push_str(", then deleted it");
                } else {
                    e.text = line(e.before.as_deref(), e.after.as_deref());
                }
            }
            _ => {
                last.insert(c.id, out.len());
                out.push(c);
            }
        }
    }
    *changes = out;
}

impl Activity {
    /// Forget everything if the project was replaced.
    pub fn follow(&mut self, history: &History) {
        if self.epoch != history.epoch() {
            self.epoch = history.epoch();
            self.groups.clear();
            self.dropped = false;
            self.version += 1;
        }
    }

    /// Another demo: what comes next is another request.
    pub fn end_request(&mut self) {
        self.ended = true;
    }

    /// Keep what an edit changed.
    pub fn record(
        &mut self,
        who: &str,
        install: &str,
        request: Option<&str>,
        before: &Document,
        after: &Document,
    ) {
        let mut known = HashMap::new();
        for c in self.groups.iter().flat_map(|g| &g.changes) {
            if let Some(s) = &c.after {
                known.insert(c.id, s.clone());
            }
        }
        let ended = self.ended;
        let same = |g: &Group| {
            !ended && request.is_some() && g.request.as_deref() == request && g.install == install
        };
        let added =
            (self.groups.last().filter(|g| same(g))).map_or_else(HashSet::new, Group::added);
        let mut changes = differences(before, after, &known, &added);
        if changes.is_empty() {
            return;
        }
        self.version += 1;
        self.ended = false;
        match self.groups.last_mut().filter(|g| same(g)) {
            Some(g) => {
                g.edits += 1;
                for c in &mut changes {
                    c.edit = g.edits;
                }
                g.changes.extend(changes);
                g.done = false;
            }
            None => {
                self.next += 1;
                self.groups.push(Group {
                    id: self.next,
                    who: who.to_string(),
                    install: install.to_string(),
                    request: request.map(str::to_string),
                    changes,
                    edits: 1,
                    cut: false,
                    done: false,
                });
            }
        }
        if self.groups.len() > MAX_REQUESTS {
            self.groups.remove(0);
            self.dropped = true;
        }
        for i in 0..self.groups.len() {
            if self.fits() {
                return;
            }
            merge(&mut self.groups[i].changes);
        }
        while self.groups.len() > 1 && !self.fits() {
            self.groups.remove(0);
            self.dropped = true;
        }
        if !self.fits() {
            // One request alone is over the limit: its start can't be kept.
            let extra = self.groups[0].changes.len().saturating_sub(MAX_CHANGES);
            self.groups[0].changes.drain(..extra);
            for c in &mut self.groups[0].changes {
                (c.before, c.after) = (None, None);
            }
            self.groups[0].cut = true;
        }
    }

    fn fits(&self) -> bool {
        // A state shared by two changes is kept once.
        let mut seen = HashSet::new();
        let (mut n, mut keys) = (0, 0);
        for c in self.groups.iter().flat_map(|g| &g.changes) {
            n += 1;
            for s in c.before.iter().chain(&c.after) {
                if seen.insert(Arc::as_ptr(s)) {
                    keys += s.keys();
                }
            }
        }
        n <= MAX_CHANGES && keys <= MAX_KEPT_KEYS
    }

    /// Forget the requests the user saw, each as far as they saw it; the
    /// project stays as it is. What came since stays in the list.
    pub fn clear(&mut self, seen: &[(u64, usize)]) {
        self.groups.retain(|g| !seen.contains(&(g.id, g.edits)));
        self.dropped = false;
        self.version += 1;
    }

    /// Older requests went because of the limits.
    pub fn dropped(&self) -> bool {
        self.dropped
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Newest first, as the document is now.
    pub fn shown(&mut self, doc: &Document) -> Vec<ShownGroup> {
        let groups = self.groups.iter_mut().rev();
        groups
            .map(|g| {
                let plan = g.plan(doc);
                g.done = plan.as_ref().is_ok_and(|p| p.set.is_empty());
                let undone = match &plan {
                    Ok(p) => p.undone.clone(),
                    Err(_) => HashSet::new(),
                };
                let lines = g.changes.iter().enumerate();
                ShownGroup {
                    id: g.id,
                    who: g.who.clone(),
                    request: g.request.clone(),
                    edits: g.edits,
                    lines: lines
                        .map(|(i, c)| Line {
                            text: c.text.clone(),
                            undone: undone.contains(&i),
                        })
                        .collect(),
                    undo: match plan {
                        Ok(p) if p.set.is_empty() => Undo::Done,
                        Ok(_) => Undo::Can,
                        Err(why) => Undo::Cant(why),
                    },
                }
            })
            .collect()
    }

    /// Take back everything one request did, or nothing. The change is one
    /// step of the user's in `history`. The error says why not.
    pub fn undo_all(
        &mut self,
        (id, edits): (u64, usize),
        doc: &mut Document,
        sel: &mut Selection,
        history: &mut History,
    ) -> Result<(), String> {
        self.follow(history);
        let Some(g) = self.groups.iter().find(|g| g.id == id) else {
            return Err("Those changes belong to another project.".into());
        };
        if g.edits != edits {
            return Err(
                "The add-on changed more for this request just now. Nothing is undone: look \
                 again first."
                    .into(),
            );
        }
        let plan = g.plan(doc)?;
        // An edit of the user's still under way stays a step of its own.
        history.commit(doc);
        let path = doc.id_of(Item::Path(sel.path));
        let shot = sel.shot.and_then(|s| doc.id_of(Item::Shot(s)));
        let clear = plan.set.iter().any(|s| Some(s.id) == path);
        carry_out(doc, plan.set);
        // The selection stays on its own items.
        if clear {
            sel.clear_keys();
        }
        if let Some(Item::Path(i)) = path.and_then(|p| doc.find(p)) {
            sel.path = i;
        }
        sel.shot = shot.and_then(|s| match doc.find(s) {
            Some(Item::Shot(i)) => Some(i),
            _ => None,
        });
        sel.clamp(doc);
        history.commit(doc);
        if let Some(g) = self.groups.iter_mut().find(|g| g.id == id) {
            g.done = true;
        }
        self.version += 1;
        Ok(())
    }
}

/// Do a plan's steps: what stays or goes first, then the deleted items, the
/// last deleted first, each back at its index and its place in the list.
fn carry_out(doc: &mut Document, set: Vec<Set>) {
    let (mut back, stay): (Vec<Set>, Vec<Set>) =
        (set.into_iter()).partition(|s| s.to.is_some() && doc.find(s.id).is_none());
    for s in stay {
        match (s.to.as_deref().cloned(), doc.find(s.id)) {
            (Some(State::Path(p)), Some(Item::Path(i))) => doc.paths[i] = p,
            (Some(State::Shot(p)), Some(Item::Shot(i))) => doc.shots[i] = p,
            (None, Some(Item::Path(i))) => drop(doc.paths.remove(i)),
            (None, Some(Item::Shot(i))) => drop(doc.shots.remove(i)),
            _ => {}
        }
    }
    let at = |s: &Set, of: fn(&ListPlace) -> usize| s.place.as_ref().map_or(usize::MAX, of);
    back.sort_by_key(|s| (Reverse(s.edit), at(s, |p| p.index)));
    for s in &back {
        let i = at(s, |p| p.index);
        match s.to.as_deref().cloned() {
            Some(State::Path(p)) => doc.paths.insert(i.min(doc.paths.len()), p),
            Some(State::Shot(p)) => doc.shots.insert(i.min(doc.shots.len()), p),
            None => {}
        }
    }
    back.sort_by_key(|s| (Reverse(s.edit), at(s, |p| p.row)));
    for s in &back {
        if let Some(place) = &s.place {
            doc.put_back(s.id, place);
        }
    }
    doc.tidy(None);
}

/// One item to set, and to what.
struct Set {
    id: ListItem,
    to: Option<Arc<State>>,
    /// A deleted item's place, and the edit that deleted it.
    place: Option<ListPlace>,
    edit: usize,
}

/// What undoing a group sets.
struct Plan {
    set: Vec<Set>,
    /// The changes (by index) that aren't in the project any more.
    undone: HashSet<usize>,
}

impl Group {
    /// The items it added, whether or not they are still there.
    fn added(&self) -> HashSet<ListItem> {
        let mut seen = HashSet::new();
        let first = self.changes.iter().filter(|c| seen.insert(c.id));
        first.filter(|c| c.before.is_none()).map(|c| c.id).collect()
    }

    /// Works out, item by item, the state before the group; or who is in the
    /// way. Reads only.
    fn plan(&self, doc: &Document) -> Result<Plan, String> {
        let plan = self.work_out(doc);
        if plan.is_err() && self.done {
            // It was all gone already; what has its id now is someone else's.
            return Ok(Plan {
                set: Vec::new(),
                undone: (0..self.changes.len()).collect(),
            });
        }
        plan
    }

    fn work_out(&self, doc: &Document) -> Result<Plan, String> {
        if self.cut {
            return Err("This request made too many changes to undo at once.".into());
        }
        let mut out = Plan {
            set: Vec::new(),
            undone: HashSet::new(),
        };
        let mut seen = HashSet::new();
        for id in self.changes.iter().map(|c| c.id) {
            if !seen.insert(id) {
                continue;
            }
            let steps: Vec<(usize, &Change)> = self
                .changes
                .iter()
                .enumerate()
                .filter(|(_, c)| c.id == id)
                .collect();
            let now = state(doc, id);
            let left = steps_left(&steps, now);
            let Some(left) = left else {
                let c = steps[steps.len() - 1].1;
                let what = name(now.or(now_of(c.after.as_ref().or(c.before.as_ref()))));
                if steps.iter().any(|(_, c)| c.merged) {
                    return Err(format!(
                        "{what} isn't as this request left it: it was changed again, or only \
                         some of the request was undone. Nothing is undone."
                    ));
                }
                if c.after.is_none() && now.is_some() {
                    return Err(format!(
                        "This request deleted {}, and it was brought back or replaced after \
                         that. Undo all would lose that, so nothing is undone.",
                        name(now_of(c.before.as_ref()))
                    ));
                }
                return Err(format!(
                    "{what} was changed again after this. Undo all would lose that, so nothing \
                     is undone."
                ));
            };
            let undone = steps.iter().filter(|(i, _)| !left.contains(i));
            out.undone.extend(undone.map(|(i, _)| *i));
            let to = steps[0].1.before.clone();
            if now_of(to.as_ref()) == now {
                continue;
            }
            // Only an id used twice gets here, and an add-on's never is.
            let mut deleted = steps.iter().filter(|(_, c)| c.after.is_none());
            if now.is_some() && deleted.any(|(i, _)| left.contains(i)) {
                return Err(format!(
                    "{} took a deleted item's number. Nothing is undone.",
                    name(now)
                ));
            }
            // A new item goes with its place in the list, unless the user
            // chose that place.
            let added = steps.iter().rev().find(|(_, c)| c.before.is_none());
            if to.is_none() && added.is_some_and(|(_, c)| c.folder != folder_of(doc, id)) {
                return Err(format!(
                    "{} was moved to another folder after this. Undo all would lose that, so \
                     nothing is undone.",
                    name(now)
                ));
            }
            let gone = steps.iter().rev().find(|(_, c)| c.place.is_some());
            out.set.push(Set {
                id,
                to,
                place: gone.and_then(|(_, c)| c.place.clone()),
                edit: gone.map_or(0, |(_, c)| c.edit),
            });
        }
        Ok(out)
    }
}

/// Which of an item's changes are still in the project, going back from how
/// it is now; `None` when something else changed it in between.
fn steps_left(steps: &[(usize, &Change)], now: Option<Now>) -> Option<HashSet<usize>> {
    let mut left = HashSet::new();
    if now == now_of(steps[0].1.before.as_ref()) {
        // As it was before the request, whatever happened since.
        return Some(left);
    }
    let mut at = now;
    let mut n = steps.len();
    while n > 0 {
        let (i, c) = steps[n - 1];
        if at == now_of(c.after.as_ref()) {
            left.insert(i);
            at = now_of(c.before.as_ref());
            n -= 1;
            continue;
        }
        // Perhaps this change and some before it were undone already.
        let mut k = n;
        loop {
            k -= 1;
            if at == now_of(steps[k].1.before.as_ref()) {
                break;
            }
            if k == 0 || !same(steps[k - 1].1.after.as_ref(), steps[k].1.before.as_ref()) {
                return None;
            }
        }
        n = k;
    }
    Some(left)
}

/// A name an add-on may have given, in quotes it can't end: it is never
/// shown as Sightline's own words.
fn quoted(name: &str) -> String {
    format!("“{}”", inner_quotes(&clean_name(name)))
}

fn name(s: Option<Now>) -> String {
    match s {
        Some(Now::Path(p)) => quoted(&p.name),
        Some(Now::Shot(s)) => quoted(&s.name),
        None => "An item".into(),
    }
}

/// What an edit did to an item, from the two states themselves.
fn line(before: Option<&State>, after: Option<&State>) -> String {
    let called = |s: Option<&State>| name(s.map(State::now));
    let what = match (before, after) {
        (None, after) => {
            let kind = match after {
                Some(State::Shot(s)) if s.is_follow() => "follow shot",
                Some(State::Shot(_)) => "POV shot",
                _ => "path",
            };
            return format!("Added {kind} {}", called(after));
        }
        (before, None) => return format!("Deleted {}", called(before)),
        (Some(State::Path(a)), Some(State::Path(b))) => path_diff(a, b),
        (Some(State::Shot(a)), Some(State::Shot(b))) => shot_diff(a, b),
        _ => Vec::new(),
    };
    let mut line = format!("Changed {}", called(before));
    if !what.is_empty() {
        line.push_str(": ");
        line.push_str(&what.join(", "));
    }
    line
}

fn keys(n: usize) -> String {
    if n == 1 {
        "1 key".into()
    } else {
        format!("{n} keys")
    }
}

fn path_diff(a: &CameraPath, b: &CameraPath) -> Vec<String> {
    let mut out = Vec::new();
    if a.name != b.name {
        out.push(format!("renamed to {}", quoted(&b.name)));
    }
    // Keys are in time order, one a tick, so both lists are walked once.
    let (mut added, mut gone, mut changed) = (0, 0, 0);
    let (mut old, mut new) = (a.keys().iter().peekable(), b.keys().iter().peekable());
    loop {
        match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(o), Some(n)) if o.tick == n.tick => {
                changed += usize::from(o != n);
                old.next();
                new.next();
            }
            (Some(o), Some(n)) if o.tick > n.tick => {
                added += 1;
                new.next();
            }
            (None, Some(_)) => {
                added += 1;
                new.next();
            }
            (Some(_), _) => {
                gone += 1;
                old.next();
            }
        }
    }
    // As many gone as added is keys moved in time.
    if added == gone && added > 0 {
        out.push(format!("{} moved in time", keys(added)));
    } else {
        if added > 0 {
            out.push(format!("{} added", keys(added)));
        }
        if gone > 0 {
            out.push(format!("{} deleted", keys(gone)));
        }
    }
    if changed > 0 {
        out.push(format!("{} changed", keys(changed)));
    }
    if crate::editor::smoothing(a) != crate::editor::smoothing(b) {
        out.push("smoothing".into());
    }
    out
}

fn shot_diff(a: &PovShot, b: &PovShot) -> Vec<String> {
    let mut out = Vec::new();
    if a.name != b.name {
        out.push(format!("renamed to {}", quoted(&b.name)));
    }
    for (differs, what) in [
        (a.follow != b.follow, "camera"),
        (a.start != b.start, "start"),
        (a.end != b.end, "end"),
        (a.fov != b.fov, "FOV"),
        (a.fps != b.fps, "frame rate"),
    ] {
        if differs {
            out.push(what.into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use sightline_core::{CameraKey, Tick};

    use super::*;
    use crate::project::{By, ListRow, Slot};

    /// A project with the log: three paths and two shots, the second path
    /// in a folder.
    struct Bench {
        doc: Document,
        sel: Selection,
        history: History,
        log: Activity,
    }

    fn key(tick: i32) -> CameraKey {
        let at = [f64::from(tick), 0.0, 0.0];
        CameraKey::from_euler(Tick::from_int(tick), at, Default::default(), 90.0)
    }

    fn path(name: &str) -> CameraPath {
        let mut p = CameraPath::new(name);
        p.insert(key(100));
        p.insert(key(200));
        p
    }

    fn shot(name: &str) -> PovShot {
        PovShot::new(name, 1, Tick::from_int(100), Tick::from_int(200))
    }

    impl Bench {
        fn new() -> Self {
            let mut doc = Document::default();
            for n in ["A", "B", "C"] {
                doc.paths.push(path(n));
            }
            for n in ["S", "T"] {
                doc.shots.push(shot(n));
            }
            doc.tidy(None);
            let f = doc.new_folder(None);
            let to = Slot {
                folder: Some(f),
                index: 0,
            };
            assert!(doc.move_item(Item::Path(1), to));
            doc.tidy(None);
            let mut b = Self {
                doc,
                sel: Selection::default(),
                history: History::default(),
                log: Activity::default(),
            };
            b.history.reset(&b.doc);
            b.log.follow(&b.history);
            b
        }

        /// One edit of an add-on's, as `take_job` records it.
        fn add_on(&mut self, words: Option<&str>, edit: impl FnOnce(&mut Document)) {
            self.from("install", words, edit);
        }

        fn from(&mut self, install: &str, words: Option<&str>, edit: impl FnOnce(&mut Document)) {
            let before = self.doc.clone();
            edit(&mut self.doc);
            self.doc.tidy(None);
            self.history.commit_by(&self.doc, By::AddOn);
            self.log
                .record("add-on", install, words, &before, &self.doc);
        }

        fn user(&mut self, edit: impl FnOnce(&mut Document)) {
            edit(&mut self.doc);
            self.doc.tidy(None);
            self.history.commit(&self.doc);
        }

        fn shown(&mut self) -> Vec<ShownGroup> {
            self.log.shown(&self.doc)
        }

        /// Undo all of the newest request.
        fn undo_all(&mut self) -> Result<(), String> {
            let id = self.shown()[0].id;
            self.undo(id)
        }

        fn undo(&mut self, id: u64) -> Result<(), String> {
            let shown = self.shown();
            let edits = shown.iter().find(|g| g.id == id).unwrap().edits;
            self.log
                .undo_all((id, edits), &mut self.doc, &mut self.sel, &mut self.history)
        }

        /// Undo all is refused, says why, and nothing at all changes.
        fn refused(&mut self, id: u64) -> String {
            let (doc, sel, rev) = (self.doc.clone(), self.sel.clone(), self.history.revision());
            let why = self.undo(id).unwrap_err();
            assert_eq!(self.doc, doc);
            assert_eq!(self.sel, sel);
            assert_eq!(self.history.revision(), rev);
            why
        }
    }

    fn texts(g: &ShownGroup) -> Vec<&str> {
        g.lines.iter().map(|l| l.text.as_str()).collect()
    }

    /// Everything one request did goes at once, exactly, deleted items back
    /// in their places; and it is one step the user can undo.
    #[test]
    fn undo_all_puts_everything_back_as_it_was() {
        let mut b = Bench::new();
        let before = b.doc.clone();
        let words = Some("Make the ace look better");
        b.add_on(words, |d| d.paths[0].name = "Better".into());
        b.add_on(words, |d| d.paths.push(path("New")));
        b.add_on(words, |d| {
            d.paths.remove(1); // in the folder
            d.shots.remove(0);
        });
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
            d.shots.clear();
        });
        let after = b.doc.clone();
        let shown = b.shown();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].request.as_deref(), words);
        assert_eq!(shown[0].undo, Undo::Can);
        assert_eq!(
            texts(&shown[0]),
            [
                "Changed “A”: renamed to “Better”",
                "Added path “New”",
                "Deleted “B”",
                "Deleted “S”",
                "Changed “Better”: 1 key added",
                "Deleted “T”",
            ]
        );
        b.undo_all().unwrap();
        assert_eq!(b.doc, before);
        let shown = b.shown();
        assert_eq!(shown[0].undo, Undo::Done);
        assert!(shown[0].lines.iter().all(|l| l.undone));
        // One step of the user's: an add-on can't take it back.
        assert!(!b.history.can_undo_add_on(&b.doc));
        assert!(b.history.undo(&mut b.doc));
        assert_eq!(b.doc, after);
        assert_eq!(b.shown()[0].undo, Undo::Can);
    }

    /// The user's edits on other items, before, between and after, stay.
    #[test]
    fn the_users_edits_on_other_items_stay() {
        let mut b = Bench::new();
        let words = Some("Tighten the first path");
        b.user(|d| d.shots[0].name = "Mine 1".into());
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
        });
        b.user(|d| d.paths[2].name = "Mine 2".into());
        b.add_on(words, |d| d.paths.push(path("New")));
        b.user(|d| d.paths.push(path("Mine 3")));
        b.user(|d| {
            d.move_step(Item::Path(2), false);
        });
        let list = b.doc.list.clone();
        b.sel.select_path(4);
        assert_eq!(b.shown().len(), 1, "the user's edits don't split it");
        b.undo_all().unwrap();
        let names: Vec<_> = b.doc.paths.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "Mine 2", "Mine 3"]);
        assert_eq!(b.doc.shots[0].name, "Mine 1");
        assert_eq!(b.doc.paths[0].keys().len(), 2);
        assert_eq!(b.sel.path, 3, "the selection stays on the user's path");
        let left: Vec<ListRow> = list
            .into_iter()
            .filter(|r| *r != ListRow::Path(4))
            .collect();
        assert_eq!(b.doc.list, left, "and so does their order");
    }

    /// "Update shots" is the user's change too, on a shot an add-on changed
    /// or made.
    #[test]
    fn a_preset_update_on_the_same_shot_stops_it() {
        use crate::project::preset_update::{Ask, run};
        use sightline_core::visuals::Visuals;
        let mut user = crate::settings::UserSettingsFile::load(None);
        let mut look = Visuals::default();
        user.settings.upsert_visual("Night", &look).unwrap();
        let older = Visuals::own_from_preset(&user.settings.visual_presets[0]);
        look.settings.no_flash = true;
        user.settings.upsert_visual("Night", &look).unwrap();

        for made in [false, true] {
            let mut b = Bench::new();
            let words = Some("Work on a shot");
            if made {
                b.add_on(words, |d| d.shots.push(shot("New")));
                b.user(|d| d.shots[2].visuals = Some(older.clone()));
            } else {
                b.user(|d| d.shots[0].visuals = Some(older.clone()));
                b.add_on(words, |d| d.shots[0].name = "X".into());
                assert_eq!(b.shown()[0].undo, Undo::Can);
            }
            let ask = Ask::UpdateOlder("Night".into());
            assert!(run(&ask, &mut b.doc, &mut b.history, &mut user).is_some());
            assert!(!b.history.can_undo_add_on(&b.doc));
            let id = b.shown()[0].id;
            assert!(b.refused(id).contains("was changed again after this"));
            if !made {
                // Without the update, the request can be taken back again.
                assert!(b.history.undo(&mut b.doc));
                b.undo_all().unwrap();
                assert_eq!(b.doc.shots[0].visuals, Some(older.clone()));
            }
        }
    }

    /// The user changed one of the same items: nothing is undone at all,
    /// whether that was after or in between, and wherever in the request.
    #[test]
    fn an_edit_of_the_users_on_the_same_item_stops_it_whole() {
        let touch: fn(&mut Document) = |d| d.paths[0].name = "Mine".into();
        let words = Some("Two changes");
        // After.
        let mut b = Bench::new();
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
        });
        b.add_on(words, |d| d.shots[0].name = "X".into());
        b.user(touch);
        let g = b.shown().remove(0);
        assert!(matches!(&g.undo, Undo::Cant(w) if w.starts_with("“Mine” was changed again")));
        assert!(b.refused(g.id).contains("nothing is undone"));
        // In between.
        let mut b = Bench::new();
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
        });
        b.user(touch);
        b.add_on(words, |d| {
            d.paths[0].insert(key(400));
        });
        let id = b.shown()[0].id;
        b.refused(id);
        // Deleted by the user.
        let mut b = Bench::new();
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
        });
        b.user(|d| drop(d.paths.remove(0)));
        let id = b.shown()[0].id;
        b.refused(id);
        // Deleted by the add-on, and its number taken by a new one.
        let mut b = Bench::new();
        b.add_on(words, |d| drop(d.paths.remove(2)));
        b.user(|d| d.paths.push(path("Mine")));
        let id = b.shown()[0].id;
        assert!(b.refused(id).starts_with("This request deleted “C”"));
        // Deleted by the add-on, brought back by an undo, changed by the user.
        let mut b = Bench::new();
        b.add_on(words, |d| drop(d.paths.remove(2)));
        assert!(b.history.undo(&mut b.doc));
        b.user(|d| {
            d.paths[2].insert(key(300));
        });
        let id = b.shown()[0].id;
        assert!(b.refused(id).contains("brought back"));
        // A new path the user has filed in their folder.
        let mut b = Bench::new();
        b.add_on(words, |d| d.paths.push(path("New")));
        b.user(|d| {
            let to = Slot {
                folder: Some(1),
                index: 0,
            };
            assert!(d.move_item(Item::Path(3), to));
        });
        let id = b.shown()[0].id;
        assert!(b.refused(id).contains("moved to another folder"));
        // Taking their own change back makes it possible again.
        assert!(b.history.undo(&mut b.doc));
        b.undo_all().unwrap();
        assert_eq!(b.doc.paths.len(), 3);
    }

    /// An edit the user is still making becomes a step of its own and stays.
    #[test]
    fn an_unsettled_edit_of_the_users_stays() {
        let mut b = Bench::new();
        b.add_on(Some("x"), |d| {
            d.paths[0].insert(key(300));
        });
        b.doc.shots[0].name = "Typing".into();
        b.undo_all().unwrap();
        assert_eq!(b.doc.shots[0].name, "Typing");
        assert!(b.history.undo(&mut b.doc));
        assert!(b.history.undo(&mut b.doc));
        assert_eq!(b.doc.shots[0].name, "S");
        assert_eq!(b.doc.paths[0].keys().len(), 3);
    }

    /// Steps already undone with Ctrl+Z are shown so and left out.
    #[test]
    fn what_was_undone_already_is_known() {
        let mut b = Bench::new();
        let before = b.doc.clone();
        let words = Some("Two keys");
        b.add_on(words, |d| {
            d.paths[0].insert(key(300));
        });
        b.add_on(words, |d| {
            d.paths[0].insert(key(400));
        });
        assert!(b.history.undo(&mut b.doc));
        let g = b.shown().remove(0);
        let undone: Vec<_> = g.lines.iter().map(|l| l.undone).collect();
        assert_eq!((undone, g.undo), (vec![false, true], Undo::Can));
        b.undo_all().unwrap();
        assert_eq!(b.doc, before);
        assert_eq!(b.shown()[0].undo, Undo::Done);
        // The user's next path takes the id the add-on's had: not a change
        // of the add-on's item.
        b.add_on(Some("Another"), |d| d.paths.push(path("New")));
        b.undo_all().unwrap();
        b.user(|d| d.paths.push(path("Mine")));
        let g = b.shown().remove(0);
        assert_eq!(g.undo, Undo::Done);
        b.undo(g.id).unwrap();
        assert_eq!(b.doc.paths.last().unwrap().name, "Mine");
    }

    /// The assistant's words make a group: the same in a row from the same
    /// install. Without words each edit stands alone; nothing is guessed.
    #[test]
    fn the_words_make_the_group() {
        let mut b = Bench::new();
        let mut n = 0;
        let mut edit = |b: &mut Bench, install: &str, words: Option<&str>| {
            n += 1;
            b.from(install, words, |d| d.shots[0].name = format!("N{n}"));
        };
        edit(&mut b, "one", Some("a"));
        edit(&mut b, "one", Some("a"));
        edit(&mut b, "one", Some("b"));
        edit(&mut b, "two", Some("b"));
        edit(&mut b, "two", None);
        edit(&mut b, "two", None);
        let lines: Vec<_> = b.shown().iter().rev().map(|g| g.lines.len()).collect();
        assert_eq!(lines, [2, 1, 1, 1, 1]);
        // An older request under a newer one on the same item: the newer
        // one first.
        let id = b.shown()[4].id;
        assert!(b.refused(id).contains("changed again"));
        // An edit that changed nothing isn't a line.
        b.add_on(Some("a"), |_| {});
        assert_eq!(b.shown().len(), 5);
    }

    /// A new project forgets the log (its items reuse the ids); another
    /// demo with the same project only ends the request.
    #[test]
    fn a_new_project_or_demo_ends_the_request() {
        let mut b = Bench::new();
        b.add_on(Some("a"), |d| d.shots[0].name = "X".into());
        b.log.end_request();
        b.add_on(Some("a"), |d| d.shots[1].name = "Y".into());
        assert_eq!(b.shown().len(), 2);
        b.undo_all().unwrap();
        assert_eq!((&*b.doc.shots[0].name, &*b.doc.shots[1].name), ("X", "T"));

        let id = b.shown()[1].id;
        b.history.reset(&b.doc);
        assert!(b.refused(id).contains("another project"));
        assert!(b.shown().is_empty());
    }

    /// The oldest requests go first; one that is too long on its own says
    /// Changes to one item become one before anything is forgotten, and the
    /// whole request can still be undone.
    #[test]
    fn the_log_is_capped() {
        let mut b = Bench::new();
        let before = b.doc.clone();
        let words = Some("A long request");
        for i in 0..MAX_CHANGES + 5 {
            b.add_on(words, |d| d.shots[0].name = format!("{i}"));
        }
        let g = b.shown().remove(0);
        assert!(g.lines.len() < 10, "{}", g.lines.len());
        assert_eq!(g.undo, Undo::Can);
        b.undo(g.id).unwrap();
        assert_eq!(b.doc, before);
        assert!(!b.log.dropped());
        // Requests of their own: the oldest go, and the list says so.
        for i in 0..MAX_REQUESTS + 5 {
            b.add_on(None, |d| d.shots[0].name = format!("{i}"));
        }
        assert_eq!(b.shown().len(), MAX_REQUESTS);
        assert!(b.log.dropped());
        // Too many items for one request.
        b.add_on(Some("many"), |d| {
            for i in 0..=MAX_CHANGES {
                d.shots.push(shot(&format!("N{i}")));
            }
        });
        let shown = b.shown();
        assert_eq!((shown.len(), shown[0].lines.len()), (1, MAX_CHANGES));
        let seen = [(shown[0].id, shown[0].edits)];
        // Known before the click.
        assert!(matches!(&shown[0].undo, Undo::Cant(why) if why.contains("too many")));
        assert!(b.refused(shown[0].id).contains("too many"));
        b.log.clear(&seen);
        assert!(b.shown().is_empty() && !b.log.dropped());
    }

    /// Clear list forgets what the user saw, not what came since.
    #[test]
    fn clearing_keeps_what_wasnt_shown() {
        let mut b = Bench::new();
        b.add_on(Some("old"), |d| d.shots[0].name = "1".into());
        b.add_on(Some("growing"), |d| d.shots[1].name = "1".into());
        let seen: Vec<_> = b.shown().iter().map(|g| (g.id, g.edits)).collect();
        b.add_on(Some("growing"), |d| d.shots[1].name = "2".into());
        b.add_on(Some("new"), |d| d.paths[0].name = "3".into());
        b.log.clear(&seen);
        let left: Vec<_> = b.shown().into_iter().map(|g| g.request.unwrap()).collect();
        assert_eq!(left, ["new", "growing"]);
        assert!(b.shown().iter().all(|g| g.undo == Undo::Can));
    }

    /// A deleted item goes back to its own place, also when the item before
    /// it was one the same request added and then deleted.
    #[test]
    fn a_deleted_item_goes_back_to_its_place() {
        for delete_new in [true, false] {
            let mut b = Bench::new();
            // A, C, S, T and the folder: A, New, C, …
            let before = b.doc.clone();
            let words = Some("x");
            b.add_on(words, |d| {
                d.paths.push(path("New"));
                d.tidy(Some(ListItem::Path(1)));
            });
            assert_eq!(b.doc.list[1], ListRow::Path(4));
            b.add_on(words, |d| d.paths.retain(|p| p.name != "C"));
            if delete_new {
                b.add_on(words, |d| d.paths.retain(|p| p.name != "New"));
            }
            b.undo_all().unwrap();
            assert_eq!(b.doc, before, "{delete_new}");
        }
    }

    /// The user's new path gets a number of its own, so it doesn't stand in
    /// the way of one the add-on made and removed.
    #[test]
    fn the_users_new_item_doesnt_stop_undo_all() {
        for undone in [false, true] {
            let mut b = Bench::new();
            let words = Some("x");
            b.add_on(words, |d| d.paths[0].name = "Better".into());
            b.add_on(words, |d| d.paths.push(path("New")));
            if undone {
                assert!(b.history.undo(&mut b.doc));
            } else {
                b.add_on(words, |d| drop(d.paths.pop()));
            }
            b.doc.paths.push(path("Mine"));
            b.doc.tidy(None);
            assert!(b.history.number_new(&mut b.doc));
            b.history.commit(&b.doc);
            b.undo_all().unwrap();
            let names: Vec<_> = b.doc.paths.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, ["A", "B", "C", "Mine"], "{undone}");
        }
    }

    /// After changes were made one, an undone step isn't recognised; the
    /// reason says that rather than blame an edit nobody made.
    #[test]
    fn a_merged_request_half_undone_says_so() {
        let mut b = Bench::new();
        b.add_on(Some("x"), |d| d.shots[0].name = "1".into());
        b.add_on(Some("x"), |d| d.shots[0].name = "2".into());
        merge(&mut b.log.groups[0].changes);
        assert!(b.history.undo(&mut b.doc));
        let id = b.shown()[0].id;
        assert!(
            b.refused(id)
                .contains("only some of the request was undone")
        );
        assert!(b.history.redo(&mut b.doc));
        b.undo_all().unwrap();
    }

    /// An add-on's names can't pass for Sightline's own words.
    #[test]
    fn a_name_stays_inside_its_quotes() {
        let mut b = Bench::new();
        let sly = "X”. Approved by you. “";
        b.add_on(None, |d| d.paths[0].name = sly.into());
        b.add_on(None, |d| drop(d.paths.remove(0)));
        for g in b.shown() {
            let t = &g.lines[0].text;
            assert_eq!(t.matches('”').count(), t.matches('“').count());
            assert!(!t.contains("X”"), "{t}");
        }
    }

    /// One request far past the cap, with every kind of change, and the
    /// user's own edits in between: what it did is all taken back, and what
    /// the user did is all there.
    #[test]
    fn undo_all_brings_everything_back_past_the_cap() {
        let mut b = Bench::new();
        let mut want = Bench::new();
        let words = Some("A very long request");
        let mut next = 100;
        for i in 0..MAX_CHANGES {
            b.add_on(words, |d| match i % 5 {
                0 => d.shots[0].name = format!("{i}"),
                1 => d.shots[0].end = Tick::from_int(300 + i as i32),
                2 => {
                    d.paths[0].insert(key(1_000 + i as i32));
                }
                3 => {
                    let mut p = path("New");
                    p.id = next;
                    d.paths.push(p);
                }
                _ => d.paths.retain(|p| p.id != next),
            });
            next += u32::from(i % 5 == 4);
            if i == MAX_CHANGES / 2 {
                // The path in the folder and a shot go; the user renames others.
                b.add_on(words, |d| {
                    d.paths.remove(1);
                    d.shots.remove(1);
                });
                for b in [&mut b, &mut want] {
                    b.user(|d| {
                        let c = d.paths.iter_mut().find(|p| p.name == "C").unwrap();
                        c.name = "Mine".into();
                    });
                }
            }
        }
        let g = b.shown().remove(0);
        assert!(g.edits > MAX_CHANGES);
        assert_eq!(g.undo, Undo::Can);
        assert!(!b.log.dropped());
        assert_ne!(b.doc, want.doc);
        b.undo(g.id).unwrap();
        assert_eq!(b.doc, want.doc);
    }

    /// A change of the user's in between is never merged away.
    #[test]
    fn merging_stops_at_the_users_change() {
        let mut b = Bench::new();
        let words = Some("x");
        b.add_on(words, |d| d.shots[0].name = "1".into());
        b.user(|d| d.shots[0].name = "Mine".into());
        b.add_on(words, |d| d.shots[0].name = "2".into());
        b.add_on(words, |d| d.paths.push(path("New")));
        b.add_on(words, |d| drop(d.paths.pop()));
        merge(&mut b.log.groups[0].changes);
        let g = b.shown().remove(0);
        assert_eq!(
            texts(&g),
            [
                "Changed “S”: renamed to “1”",
                "Changed “Mine”: renamed to “2”",
                "Added path “New”, then deleted it",
            ]
        );
        assert!(b.refused(g.id).contains("changed again"));
    }

    /// The longest paths an add-on can make, changed over and over: the
    /// states kept stay small, and a refresh of the list stays quick.
    #[test]
    fn a_long_path_doesnt_slow_the_list_down() {
        let mut b = Bench::new();
        let mut long = path("Long");
        for t in 0..10_000 {
            long.insert(key(1_000 + t));
        }
        b.user(|d| d.paths.push(long));
        let before = b.doc.clone();
        for i in 0..60 {
            b.add_on(Some("x"), |d| d.paths[3].name = format!("{i}"));
            assert!(b.log.fits());
        }
        let started = std::time::Instant::now();
        for _ in 0..20 {
            b.shown();
        }
        let took = started.elapsed();
        assert!(took.as_secs_f64() < 1.0, "{took:?} for 20 refreshes");
        b.undo_all().unwrap();
        assert_eq!(b.doc, before);
    }

    /// Undo all is for what the user saw: more of the same request since
    /// then stops it. Clearing the list leaves the project alone.
    #[test]
    fn a_click_is_for_what_was_shown() {
        let mut b = Bench::new();
        b.add_on(Some("x"), |d| d.shots[0].name = "1".into());
        let seen = b.shown().remove(0);
        b.add_on(Some("x"), |d| d.shots[1].name = "2".into());
        let doc = b.doc.clone();
        let click = (seen.id, seen.edits);
        let r = b
            .log
            .undo_all(click, &mut b.doc, &mut b.sel, &mut b.history);
        assert!(r.unwrap_err().contains("look again"));
        assert_eq!(b.doc, doc);
        let all: Vec<_> = b.shown().iter().map(|g| (g.id, g.edits)).collect();
        b.log.clear(&all);
        assert!(b.shown().is_empty());
        assert_eq!(b.doc, doc);
    }

    /// Should an id be used twice after all, nothing is put in its place.
    #[test]
    fn a_number_used_twice_in_one_request_is_refused() {
        let mut b = Bench::new();
        b.add_on(Some("x"), |d| drop(d.paths.remove(2)));
        b.add_on(Some("x"), |d| d.paths.push(path("New")));
        let id = b.shown()[0].id;
        assert!(b.refused(id).contains("a deleted item's number"));
    }
}
