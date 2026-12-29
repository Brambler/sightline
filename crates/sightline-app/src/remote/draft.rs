//! A draft: changes an add-on asks to see before anybody makes them
//! (research §28.6). They are worked out by the code that makes real edits,
//! with its limits, on a copy that lasts for one request. So a draft is never
//! in the project, the undo list, the unsaved mark or a file, needs no
//! permission to change anything, and there is nothing to clean up when the
//! add-on goes or another demo opens. Adding it is an ordinary edit with the
//! same list.

use sightline_remote::{CameraSpec, Change, Item, Refusal, RefusalKind as K};

use super::dispatch::{Ctx, bad, path_index, refuse, shot_index};
use super::edit;
use crate::project::{Document, Item as AppItem, ListItem};

/// What a list of changes would make.
pub struct Draft {
    /// The path or shot it is about: the last one changed.
    pub item: Item,
    /// Its items that aren't in the project. The numbers they have here are
    /// nobody's.
    new: Vec<ListItem>,
}

/// Run `f` as if `changes` had been made. The project, the selection and the
/// history are as they were afterwards.
pub fn with<T>(
    changes: &[Change],
    cx: &mut Ctx,
    f: impl FnOnce(&mut Ctx, &Draft) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let deletes = |c: &Change| matches!(c, Change::Delete { .. } | Change::KeysDelete { .. });
    if changes.iter().any(deletes) {
        return bad(
            "draft",
            "A draft can add and change things, not delete them.",
        );
    }
    for c in changes {
        by_itself(c, cx.doc)?;
    }
    let (mut doc, sel, _) = edit::worked_out(changes, cx)?;
    let item = match changes.last() {
        Some(
            Change::PathSet { path, .. }
            | Change::KeyAdd { path, .. }
            | Change::KeySet { path, .. }
            | Change::WallFix { path, .. }
            | Change::ImpactSet { path, .. },
        ) => Some(Item::Path(*path)),
        Some(Change::ShotSet { shot, .. }) => Some(Item::Shot(*shot)),
        // What was just made is selected.
        _ => doc.id_of(AppItem::selected(&sel)).map(|id| match id {
            ListItem::Path(id) => Item::Path(id),
            ListItem::Shot(id) => Item::Shot(id),
        }),
    };
    let Some(item) = item else {
        return refuse(K::Internal, "internal", "The draft couldn't be worked out.");
    };
    let is_new = |id: &ListItem| match id {
        ListItem::Path(id) => cx.doc.paths.iter().all(|p| p.id != *id),
        ListItem::Shot(id) => cx.doc.shots.iter().all(|s| s.id != *id),
    };
    let new = ids(&doc).filter(is_new).collect();
    let draft = Draft { item, new };
    std::mem::swap(cx.doc, &mut doc);
    let out = f(cx, &draft);
    std::mem::swap(cx.doc, &mut doc);
    out.map_err(|mut r| {
        r.message = draft.words(&r.message);
        r
    })
}

/// Is `c` about something in the project, and does it say all it needs? A
/// review, a picture and the edit are separate requests, and the user may
/// move the playhead and the camera between them, so a draft can't lean on
/// either: it would be another camera each time.
fn by_itself(c: &Change, doc: &Document) -> Result<(), Refusal> {
    match c {
        Change::PathSet { path, .. }
        | Change::KeyAdd { path, .. }
        | Change::KeySet { path, .. }
        | Change::WallFix { path, .. }
        | Change::ImpactSet { path, .. } => path_index(doc, *path).map(drop)?,
        Change::ShotSet { shot, .. } => shot_index(doc, *shot).map(drop)?,
        _ => {}
    }
    match c {
        Change::KeyAdd { tick, pose, .. } if tick.is_none() || pose.is_none() => bad(
            "draft",
            "In a draft, give key_add its tick and its pose: the user may move the playhead or \
             the camera before you add it.",
        ),
        Change::ShotNew {
            moment: None,
            start: None,
            ..
        } => bad(
            "draft",
            "In a draft, give shot_new a moment or a start: the user may move the playhead \
             before you add it.",
        ),
        _ => Ok(()),
    }
}

fn ids(doc: &Document) -> impl Iterator<Item = ListItem> {
    let paths = doc.paths.iter().map(|p| ListItem::Path(p.id));
    paths.chain(doc.shots.iter().map(|s| ListItem::Shot(s.id)))
}

impl Draft {
    /// The draft's own camera.
    pub fn camera(&self) -> CameraSpec {
        match self.item {
            Item::Path(path) => CameraSpec::Path { path },
            Item::Shot(shot) => CameraSpec::Shot { shot },
        }
    }

    /// `item` for a reply: none if it has no number yet.
    pub fn number(&self, item: Item) -> Option<Item> {
        let id = match item {
            Item::Path(id) => ListItem::Path(id),
            Item::Shot(id) => ListItem::Shot(id),
        };
        (!self.new.contains(&id)).then_some(item)
    }

    /// `text` without the numbers of new items, which would soon be somebody
    /// else's: "Path 14's camera" is "Path (draft)'s camera".
    pub fn words(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for id in &self.new {
            let (kinds, n) = match id {
                ListItem::Path(n) => (["Path", "path"], n),
                ListItem::Shot(n) => (["Shot", "shot"], n),
            };
            for kind in kinds {
                out = without(&out, kind, &format!("{kind} {n}"));
            }
        }
        out
    }
}

/// Every whole `named` ("path 1", not the start of "path 12") as a draft's.
fn without(text: &str, kind: &str, named: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(named) {
        let after = &rest[at + named.len()..];
        out.push_str(&rest[..at]);
        if after.starts_with(|c: char| c.is_ascii_digit()) {
            out.push_str(named);
        } else {
            out.push_str(kind);
            out.push_str(" (draft)");
        }
        rest = after;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_items_number_isnt_named() {
        let d = Draft {
            item: Item::Path(1),
            new: vec![ListItem::Path(1), ListItem::Shot(7)],
        };
        assert_eq!(
            d.words("Path 1's camera; path 12, POV shot 7, shot 1, path 1"),
            "Path (draft)'s camera; path 12, POV shot (draft), shot 1, path (draft)"
        );
        assert_eq!(d.number(Item::Path(1)), None);
        assert_eq!(d.number(Item::Shot(1)), Some(Item::Shot(1)));
    }
}
