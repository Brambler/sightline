//! What an add-on tried and may not do, kept until the user turns it on,
//! dismisses it or the add-on goes, so they see which switch it was about
//! (research §28.5 T2). Nothing here grants anything.

use bevy::prelude::Resource;
use sightline_addons::live::{Ask, Live, LiveProgram};
use sightline_remote::{Access, Change, Item as Which, Refusal, Request, switch};

use super::edit::SELECTED;
use super::text::quoted;
use super::trust;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// [`LiveProgram::install`].
    pub install: String,
    /// `The add-on "NAME"`.
    who: String,
    pub ask: Ask,
    /// The user has seen it.
    pub dismissed: bool,
}

impl Item {
    /// What it tried.
    pub fn tried(&self) -> String {
        let what = match self.ask {
            Ask::Move => "move the playhead or the camera",
            Ask::Edit => "change paths and shots",
        };
        format!("{} tried to {what}. That is off.", self.who)
    }

    /// Where the user can allow it.
    pub fn how(&self) -> String {
        let switch = match self.ask {
            Ask::Move => switch::STEER,
            Ask::Edit => switch::EDIT,
        };
        format!("To allow it, switch on \"{switch}\" in {}.", switch::PAGE)
    }
}

/// One line per add-on and switch, however often it tries.
#[derive(Resource, Default)]
pub struct Held {
    items: Vec<Item>,
}

impl Held {
    /// Note a refusal. The new line, if this is the first of its kind.
    pub fn note(&mut self, who: &LiveProgram, access: Access, r: &Refusal) -> Option<&Item> {
        let ask = match (access, r.code.as_str()) {
            (Access::Steer, "steer_not_allowed") => Ask::Move,
            (Access::Edit, "edit_not_allowed") => Ask::Edit,
            _ => return None,
        };
        let known = |i: &Item| i.install == who.install && i.ask == ask;
        if self.items.iter().any(known) {
            return None;
        }
        self.items.push(Item {
            install: who.install.clone(),
            who: super::text::the_add_on(&who.name),
            ask,
            dismissed: false,
        });
        self.items.last()
    }

    /// Drop what the switches have answered since, and add-ons that went.
    pub fn follow(&mut self, live: &Live) {
        self.items.retain(|i| {
            let p = live.programs.iter().find(|p| p.install == i.install);
            p.map(trust::grants).is_some_and(|g| !g.allows(i.ask))
        });
    }

    pub fn dismiss(&mut self) {
        for i in &mut self.items {
            i.dismissed = true;
        }
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }
}

/// What an add-on couldn't do because CS2 is open from Sightline ("add a
/// path"), for the bar; `None` for any other refusal. Not while CS2 closes:
/// that passes by itself. `shown`: the name of the item CS2 shows, when that
/// item is why.
pub fn cs2_blocked(req: &Request, r: &Refusal, shown: Option<&str>) -> Option<String> {
    if r.code == "cs2_shown" {
        // The user or an add-on named it, so it can't pass for our words.
        let name = quoted(shown?).unwrap_or("it".into());
        return Some(match req {
            Request::Edit { changes, .. } => match changes.as_slice() {
                [Change::Delete { .. }] => format!("delete {name}"),
                _ => format!("change {name}"),
            },
            Request::Undo => format!("undo a change to {name}"),
            Request::Redo => format!("redo a change to {name}"),
            _ => return None,
        });
    }
    let open = matches!(r.code.as_str(), "cs2_open" | "cs2_list") || r.message == SELECTED;
    if req.access() != Access::Edit || !open {
        return None;
    }
    Some(match req {
        Request::Edit { changes, .. } => match changes.as_slice() {
            [one] => tried(one).into(),
            many => format!("make {} changes", many.len()),
        },
        Request::Undo => "undo a change".into(),
        Request::Redo => "redo a change".into(),
        _ => return None,
    })
}

fn tried(c: &Change) -> &'static str {
    match c {
        Change::PathNew { .. } | Change::ImpactNew { .. } => "add a path",
        Change::ShotNew { .. } => "add a shot",
        Change::PathSet { .. }
        | Change::KeyAdd { .. }
        | Change::KeySet { .. }
        | Change::KeysDelete { .. }
        | Change::WallFix { .. }
        | Change::ImpactSet { .. } => "change a path",
        Change::ShotSet { .. } => "change a shot",
        Change::Delete { item, .. } => match item {
            Which::Path(_) => "delete a path",
            Which::Shot(_) => "delete a shot",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::live::test_program;
    use super::*;
    use sightline_remote::RefusalKind;

    fn refusal(code: &str) -> Refusal {
        Refusal::coded(RefusalKind::Refused, code, "")
    }

    #[test]
    fn it_names_the_switch_once_and_goes_when_it_is_on() {
        let mut live = Live {
            programs: vec![test_program("a")],
            unchecked: vec![],
        };
        let who = live.programs[0].clone();
        let mut held = Held::default();
        let edit = refusal("edit_not_allowed");
        let new = held.note(&who, Access::Edit, &edit).unwrap();
        assert_eq!(
            new.tried(),
            "The add-on \"Assistant\" tried to change paths and shots. That is off."
        );
        assert_eq!(
            new.how(),
            "To allow it, switch on \"Change paths and shots\" in Settings > Add-ons."
        );
        assert!(held.note(&who, Access::Edit, &edit).is_none());
        held.dismiss();
        assert!(held.note(&who, Access::Edit, &edit).is_none());
        assert!(held.items()[0].dismissed);
        let steer = refusal("steer_not_allowed");
        assert!(held.note(&who, Access::Steer, &steer).is_some());
        held.follow(&live);
        assert_eq!(held.items().len(), 2);
        live.programs[0].may_move = true;
        held.follow(&live);
        assert_eq!(held.items().len(), 1);
        live.programs[0].may_edit = true;
        held.follow(&live);
        assert!(held.items().is_empty());
        // Removed, or updated to another install.
        held.note(&who, Access::Edit, &edit);
        held.follow(&Live::default());
        assert!(held.items().is_empty());
    }

    #[test]
    fn other_refusals_and_reading_say_nothing() {
        let who = test_program("a");
        let mut held = Held::default();
        for (access, code) in [
            (Access::Edit, "stale"),
            (Access::Read, "edit_not_allowed"),
            (Access::Edit, "not_installed"),
        ] {
            assert!(held.note(&who, access, &refusal(code)).is_none());
        }
        assert!(held.items().is_empty());
    }

    /// The bar says what the add-on tried, in the player's words.
    #[test]
    fn a_refusal_because_of_cs2_says_what_was_tried() {
        let edit = |changes: serde_json::Value| Request::Edit {
            changes: serde_json::from_value(changes).unwrap(),
            request: None,
        };
        let key = serde_json::json!({"do": "keys_delete", "path": 1, "keys": [5]});
        let new = serde_json::json!({"do": "path_new"});
        let impact = serde_json::json!({"do": "impact_new", "kill": 5, "victim": 1});
        let place = serde_json::json!({"do": "impact_set", "path": 1, "camera": {"height": 30}});
        let open = refusal("cs2_open");
        for (req, what) in [
            (edit(serde_json::json!([new])), "add a path"),
            (edit(serde_json::json!([key])), "change a path"),
            (edit(serde_json::json!([impact])), "add a path"),
            (edit(serde_json::json!([place])), "change a path"),
            (
                edit(serde_json::json!([{"do": "shot_set", "shot": 1}])),
                "change a shot",
            ),
            (
                edit(serde_json::json!([{"do": "delete", "item": {"shot": 1}}])),
                "delete a shot",
            ),
            (edit(serde_json::json!([new, key])), "make 2 changes"),
            (Request::Undo, "undo a change"),
            (Request::Redo, "redo a change"),
        ] {
            assert_eq!(cs2_blocked(&req, &open, None).as_deref(), Some(what));
            assert!(cs2_blocked(&req, &refusal("cs2_list"), None).is_some());
            // It would take away what the user has selected.
            let selected = Refusal::coded(RefusalKind::Busy, "busy", SELECTED);
            assert_eq!(cs2_blocked(&req, &selected, None).as_deref(), Some(what));
            // It passes by itself, or has nothing to do with CS2.
            for code in ["cs2_closing", "busy", "stale", "edit_not_allowed"] {
                assert_eq!(cs2_blocked(&req, &refusal(code), None), None);
            }
        }
        // Only changes are blocked by CS2.
        let look = Request::Status { detail: false };
        assert_eq!(cs2_blocked(&look, &open, None), None);
        // Over what CS2 shows, by its name.
        let shown = refusal("cs2_shown");
        for (req, what) in [
            (edit(serde_json::json!([key])), "change \"Long\""),
            (edit(serde_json::json!([place])), "change \"Long\""),
            (edit(serde_json::json!([impact, place])), "change \"Long\""),
            (
                edit(serde_json::json!([{"do": "delete", "item": {"shot": 1}}])),
                "delete \"Long\"",
            ),
            (edit(serde_json::json!([new, key])), "change \"Long\""),
            (Request::Undo, "undo a change to \"Long\""),
            (Request::Redo, "redo a change to \"Long\""),
        ] {
            let said = cs2_blocked(&req, &shown, Some("Long"));
            assert_eq!(said.as_deref(), Some(what));
            assert_eq!(cs2_blocked(&req, &shown, None), None);
        }
        assert_eq!(cs2_blocked(&look, &shown, Some("Long")), None);
        // No name ends its quotes.
        let said = cs2_blocked(&Request::Undo, &shown, Some("A\" now”.\nB"));
        let expected = "undo a change to \"A' now'.\u{FFFD}B\"";
        assert_eq!(said.as_deref(), Some(expected));
        let said = cs2_blocked(&Request::Undo, &shown, Some(" \u{200B}"));
        assert_eq!(said.as_deref(), Some("undo a change to it"));
    }
}
