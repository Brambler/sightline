//! Key bindings. Every binding is data in [`Bindings`], so a rebind UI or a
//! config section can change them without touching the systems.
//!
//! Movement keys take priority: an action bound to a movement key with no
//! Ctrl never fires, and [`Bindings::shadowed`] lists those actions so the
//! UI can warn about them. Chords with Ctrl are never shadowed, because the
//! free camera ignores movement keys while Ctrl is held (so Ctrl+S saves
//! without flying backwards).
//!
//! Bindings are saved in the user's settings file (`keys`, see `settings`)
//! with keys written by their Bevy `KeyCode` variant name ("KeyK", "Space",
//! "ArrowLeft"), read back through `KeyCode`'s reflection info, so no extra
//! Bevy feature is needed.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Timeline and editor actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    PlayPause,
    TickBack,
    TickForward,
    SecondBack,
    SecondForward,
    PrevRound,
    NextRound,
    AddKeyframe,
    DeleteKeyframe,
    ToggleCamera,
    PrevPlayer,
    NextPlayer,
    Undo,
    Redo,
    Save,
    DebugOverlay,
    NewProject,
    OpenProject,
    OpenDemo,
    SaveAs,
    Settings,
    SelectAll,
    ClearSelection,
    NudgeBack,
    NudgeForward,
    NudgeSecondBack,
    NudgeSecondForward,
    Copy,
    Paste,
    DuplicatePath,
    ToggleGuides,
    MoveItemUp,
    MoveItemDown,
}

impl Action {
    /// Every action, in the order the Keys page lists them.
    pub const ALL: [Action; 33] = [
        Self::PlayPause,
        Self::TickBack,
        Self::TickForward,
        Self::SecondBack,
        Self::SecondForward,
        Self::PrevRound,
        Self::NextRound,
        Self::AddKeyframe,
        Self::DeleteKeyframe,
        Self::ToggleCamera,
        Self::PrevPlayer,
        Self::NextPlayer,
        Self::Undo,
        Self::Redo,
        Self::NewProject,
        Self::OpenProject,
        Self::OpenDemo,
        Self::Save,
        Self::SaveAs,
        Self::Settings,
        Self::DebugOverlay,
        Self::SelectAll,
        Self::ClearSelection,
        Self::NudgeBack,
        Self::NudgeForward,
        Self::NudgeSecondBack,
        Self::NudgeSecondForward,
        Self::Copy,
        Self::Paste,
        Self::DuplicatePath,
        Self::ToggleGuides,
        Self::MoveItemUp,
        Self::MoveItemDown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "Play / pause",
            Self::TickBack => "Back 1 tick",
            Self::TickForward => "Forward 1 tick",
            Self::SecondBack => "Back 1 second",
            Self::SecondForward => "Forward 1 second",
            Self::PrevRound => "Previous round",
            Self::NextRound => "Next round",
            Self::AddKeyframe => "Add keyframe",
            Self::DeleteKeyframe => "Delete keyframe",
            Self::ToggleCamera => "Free / path camera",
            Self::PrevPlayer => "Previous player's eyes",
            Self::NextPlayer => "Next player's eyes",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Save => "Save project",
            Self::DebugOverlay => "Debug overlay",
            Self::NewProject => "New project",
            Self::OpenProject => "Open project",
            Self::OpenDemo => "Open demo",
            Self::SaveAs => "Save project as",
            Self::Settings => "Settings",
            Self::SelectAll => "Select all keys of the path",
            Self::ClearSelection => "Clear key selection",
            Self::NudgeBack => "Move selected keys back 1 tick",
            Self::NudgeForward => "Move selected keys forward 1 tick",
            Self::NudgeSecondBack => "Move selected keys back 1 second",
            Self::NudgeSecondForward => "Move selected keys forward 1 second",
            Self::Copy => "Copy selected keys",
            Self::Paste => "Paste keys at the playhead",
            Self::DuplicatePath => "Duplicate path",
            Self::ToggleGuides => "Composition guides on / off",
            Self::MoveItemUp => "Move the selected shot up the list",
            Self::MoveItemDown => "Move the selected shot down the list",
        }
    }
}

/// A key plus the modifiers that must be held. Modifier state must match
/// exactly, so `Left`, `Shift+Left` and `Ctrl+Left` are different chords.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    #[serde(with = "key_name")]
    pub key: KeyCode,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    /// Added with multi-key editing; chords saved before it read as no Alt.
    #[serde(default)]
    pub alt: bool,
}

impl Chord {
    pub const fn key(key: KeyCode) -> Self {
        Self {
            key,
            shift: false,
            ctrl: false,
            alt: false,
        }
    }

    pub const fn shift(key: KeyCode) -> Self {
        Self {
            key,
            shift: true,
            ctrl: false,
            alt: false,
        }
    }

    pub const fn ctrl(key: KeyCode) -> Self {
        Self {
            key,
            shift: false,
            ctrl: true,
            alt: false,
        }
    }

    pub const fn ctrl_shift(key: KeyCode) -> Self {
        Self {
            key,
            shift: true,
            ctrl: true,
            alt: false,
        }
    }

    pub const fn alt(key: KeyCode) -> Self {
        Self {
            key,
            shift: false,
            ctrl: false,
            alt: true,
        }
    }

    pub const fn alt_shift(key: KeyCode) -> Self {
        Self {
            key,
            shift: true,
            ctrl: false,
            alt: true,
        }
    }
}

/// Free-camera movement keys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Movement {
    #[serde(with = "key_name")]
    pub forward: KeyCode,
    #[serde(with = "key_name")]
    pub back: KeyCode,
    #[serde(with = "key_name")]
    pub left: KeyCode,
    #[serde(with = "key_name")]
    pub right: KeyCode,
    #[serde(with = "key_name")]
    pub up: KeyCode,
    #[serde(with = "key_name")]
    pub down: KeyCode,
    /// Held for faster flight.
    #[serde(with = "key_name")]
    pub fast: KeyCode,
}

impl Movement {
    pub fn keys(&self) -> [KeyCode; 7] {
        [
            self.forward,
            self.back,
            self.left,
            self.right,
            self.up,
            self.down,
            self.fast,
        ]
    }
}

/// What `settings.ron` keeps of the user's keys: only the actions whose
/// chords differ from the defaults, each with its whole list of chords (an
/// empty list means unbound). Storing differences rather than the whole set
/// means an unbound key stays unbound and a new action gets its default
/// (research §9.15).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyOverrides {
    pub actions: Vec<(Action, Vec<Chord>)>,
}

#[derive(Resource, Clone, Debug, PartialEq)]
pub struct Bindings {
    pub movement: Movement,
    /// An action may appear more than once (Redo has two chords).
    pub actions: Vec<(Action, Chord)>,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            movement: Movement {
                forward: KeyCode::KeyW,
                back: KeyCode::KeyS,
                left: KeyCode::KeyA,
                right: KeyCode::KeyD,
                up: KeyCode::KeyE,
                down: KeyCode::KeyQ,
                fast: KeyCode::ShiftLeft,
            },
            actions: vec![
                (Action::PlayPause, Chord::key(KeyCode::Space)),
                (Action::TickBack, Chord::key(KeyCode::ArrowLeft)),
                (Action::TickForward, Chord::key(KeyCode::ArrowRight)),
                (Action::SecondBack, Chord::shift(KeyCode::ArrowLeft)),
                (Action::SecondForward, Chord::shift(KeyCode::ArrowRight)),
                (Action::PrevRound, Chord::ctrl(KeyCode::ArrowLeft)),
                (Action::NextRound, Chord::ctrl(KeyCode::ArrowRight)),
                (Action::AddKeyframe, Chord::key(KeyCode::KeyK)),
                (Action::DeleteKeyframe, Chord::key(KeyCode::Delete)),
                (Action::ToggleCamera, Chord::key(KeyCode::Tab)),
                (Action::PrevPlayer, Chord::key(KeyCode::BracketLeft)),
                (Action::NextPlayer, Chord::key(KeyCode::BracketRight)),
                (Action::Undo, Chord::ctrl(KeyCode::KeyZ)),
                (Action::Redo, Chord::ctrl(KeyCode::KeyY)),
                (Action::Redo, Chord::ctrl_shift(KeyCode::KeyZ)),
                (Action::Save, Chord::ctrl(KeyCode::KeyS)),
                (Action::DebugOverlay, Chord::key(KeyCode::F3)),
                (Action::NewProject, Chord::ctrl(KeyCode::KeyN)),
                (Action::OpenProject, Chord::ctrl(KeyCode::KeyO)),
                (Action::OpenDemo, Chord::ctrl_shift(KeyCode::KeyO)),
                (Action::SaveAs, Chord::ctrl_shift(KeyCode::KeyS)),
                (Action::Settings, Chord::ctrl(KeyCode::Comma)),
                (Action::SelectAll, Chord::ctrl(KeyCode::KeyA)),
                (Action::ClearSelection, Chord::key(KeyCode::Escape)),
                (Action::Copy, Chord::ctrl(KeyCode::KeyC)),
                (Action::Paste, Chord::ctrl(KeyCode::KeyV)),
                (Action::DuplicatePath, Chord::ctrl(KeyCode::KeyD)),
                (Action::ToggleGuides, Chord::key(KeyCode::KeyG)),
                (Action::MoveItemUp, Chord::alt(KeyCode::ArrowUp)),
                (Action::MoveItemDown, Chord::alt(KeyCode::ArrowDown)),
                (Action::NudgeBack, Chord::alt(KeyCode::ArrowLeft)),
                (Action::NudgeForward, Chord::alt(KeyCode::ArrowRight)),
                (
                    Action::NudgeSecondBack,
                    Chord::alt_shift(KeyCode::ArrowLeft),
                ),
                (
                    Action::NudgeSecondForward,
                    Chord::alt_shift(KeyCode::ArrowRight),
                ),
            ],
        }
    }
}

impl Bindings {
    /// The defaults with `o` applied: each action it names gets exactly
    /// the chords it lists (none = unbound); every other action, including
    /// one added after the file was saved, keeps its default chords.
    pub fn from_overrides(o: &KeyOverrides) -> Self {
        let mut b = Bindings::default();
        for (action, chords) in &o.actions {
            b.actions.retain(|(a, _)| a != action);
            b.actions.extend(chords.iter().map(|&c| (*action, c)));
        }
        // A newer default (G, Alt+↑/↓ in 0.1.7) gives way to a chord the
        // user saved for another action, so one chord never fires two.
        // Only defaults give way: two saved actions sharing a chord (a
        // hand-edited file) keep it as saved.
        b.actions.retain(|(a, c)| {
            o.actions.iter().any(|(sa, _)| sa == a)
                || o.actions.iter().all(|(_, chords)| !chords.contains(c))
        });
        b
    }

    /// The actions whose chords differ from the defaults, for
    /// `settings.ron` (research §9.15). `None` when nothing differs.
    pub fn overrides(&self) -> Option<KeyOverrides> {
        let defaults = Bindings::default();
        let chords = |b: &Bindings, action: Action| -> Vec<Chord> {
            let mut v: Vec<Chord> = b
                .actions
                .iter()
                .filter(|(a, _)| *a == action)
                .map(|&(_, c)| c)
                .collect();
            v.sort_by_key(|c| (key_name::name(c.key), c.shift, c.ctrl, c.alt));
            v
        };
        let actions: Vec<(Action, Vec<Chord>)> = Action::ALL
            .iter()
            .filter_map(|&a| {
                let mine = chords(self, a);
                (mine != chords(&defaults, a)).then_some((a, mine))
            })
            .collect();
        (!actions.is_empty()).then_some(KeyOverrides { actions })
    }

    /// Bind `action` to `chord` alone, taking the chord from any other
    /// action that had it. Returns the actions that lost it.
    pub fn rebind(&mut self, action: Action, chord: Chord) -> Vec<Action> {
        let lost: Vec<Action> = self
            .actions
            .iter()
            .filter(|(a, c)| *c == chord && *a != action)
            .map(|(a, _)| *a)
            .collect();
        self.actions.retain(|(a, c)| *a != action && *c != chord);
        self.actions.push((action, chord));
        lost
    }

    /// Remove every chord of `action`.
    pub fn unbind(&mut self, action: Action) {
        self.actions.retain(|(a, _)| *a != action);
    }

    fn is_movement(&self, key: KeyCode) -> bool {
        self.movement.keys().contains(&key)
    }

    fn is_shadowed(&self, c: Chord) -> bool {
        !c.ctrl && self.is_movement(c.key)
    }

    /// Actions that never fire because their key is a movement key.
    pub fn shadowed(&self) -> Vec<Action> {
        self.actions
            .iter()
            .filter(|(_, c)| self.is_shadowed(*c))
            .map(|&(a, _)| a)
            .collect()
    }

    /// Actions whose chord was just pressed. `just_pressed(key)`,
    /// `shift_held`, `ctrl_held` and `alt_held` come from the input state;
    /// kept as plain values so the rules are testable without an `App`.
    /// Alt matches exactly like the other modifiers, so Alt+Left is not
    /// Back 1 tick.
    pub fn fired(
        &self,
        just_pressed: impl Fn(KeyCode) -> bool,
        shift_held: bool,
        ctrl_held: bool,
        alt_held: bool,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        for &(a, c) in &self.actions {
            if !self.is_shadowed(c)
                && c.shift == shift_held
                && c.ctrl == ctrl_held
                && c.alt == alt_held
                && just_pressed(c.key)
                && !out.contains(&a)
            {
                out.push(a);
            }
        }
        out
    }

    /// Every chord for an action, joined for display ("Ctrl+Y / Ctrl+Shift+Z").
    pub fn chords_label(&self, action: Action) -> String {
        let labels: Vec<String> = self
            .actions
            .iter()
            .filter(|(a, _)| *a == action)
            .map(|&(_, c)| chord_label(c))
            .collect();
        labels.join(" / ")
    }
}

/// Short display name for a key ("W", "Shift", "Left", "[").
pub fn key_label(key: KeyCode) -> String {
    match key {
        KeyCode::ArrowLeft => "Left".to_owned(),
        KeyCode::ArrowRight => "Right".to_owned(),
        KeyCode::ArrowUp => "Up".to_owned(),
        KeyCode::ArrowDown => "Down".to_owned(),
        KeyCode::BracketLeft => "[".to_owned(),
        KeyCode::BracketRight => "]".to_owned(),
        KeyCode::ShiftLeft | KeyCode::ShiftRight => "Shift".to_owned(),
        KeyCode::ControlLeft | KeyCode::ControlRight => "Ctrl".to_owned(),
        KeyCode::AltLeft | KeyCode::AltRight => "Alt".to_owned(),
        KeyCode::Escape => "Esc".to_owned(),
        KeyCode::PageUp => "Page Up".to_owned(),
        KeyCode::PageDown => "Page Down".to_owned(),
        k => {
            let name = format!("{k:?}");
            ["Key", "Digit"]
                .iter()
                .find_map(|p| name.strip_prefix(p))
                .unwrap_or(&name)
                .to_owned()
        }
    }
}

/// Short display name for a chord.
pub fn chord_label(c: Chord) -> String {
    let key = key_label(c.key);
    let mut s = String::new();
    if c.ctrl {
        s.push_str("Ctrl+");
    }
    if c.alt {
        s.push_str("Alt+");
    }
    if c.shift {
        s.push_str("Shift+");
    }
    s.push_str(&key);
    s
}

/// Serde for `KeyCode` by variant name, through Bevy's reflection info
/// (the "serialize" feature of bevy_input is not enabled).
pub mod key_name {
    use bevy::prelude::KeyCode;
    use bevy::reflect::enums::{DynamicEnum, DynamicVariant, Enum};
    use bevy::reflect::{FromReflect, TypeInfo, Typed};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    /// "KeyK", "Space", ...
    pub fn name(key: KeyCode) -> &'static str {
        let TypeInfo::Enum(info) = KeyCode::type_info() else {
            unreachable!("KeyCode is an enum");
        };
        info.variant_names()
            .iter()
            .copied()
            .find(|n| *n == key.variant_name())
            .unwrap_or("Unidentified")
    }

    /// The key with this variant name, if it is a plain (unit) key.
    pub fn parse(name: &str) -> Option<KeyCode> {
        let TypeInfo::Enum(info) = KeyCode::type_info() else {
            return None;
        };
        info.variant(name)?;
        KeyCode::from_reflect(&DynamicEnum::new(name, DynamicVariant::Unit))
    }

    pub fn serialize<S: Serializer>(key: &KeyCode, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(name(*key))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<KeyCode, D::Error> {
        let n = String::deserialize(d)?;
        parse(&n).ok_or_else(|| D::Error::custom(format!("unknown key \"{n}\"")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_default_gives_way_to_a_saved_chord() {
        let g = Chord::key(KeyCode::KeyG);
        let up = Chord::alt(KeyCode::ArrowUp);
        let o = KeyOverrides {
            actions: vec![(Action::AddKeyframe, vec![g, up])],
        };
        let b = Bindings::from_overrides(&o);
        let has = |a: Action, c: Chord| b.actions.contains(&(a, c));
        assert!(has(Action::AddKeyframe, g) && has(Action::AddKeyframe, up));
        assert!(!has(Action::ToggleGuides, g), "G stays the user's");
        assert!(!has(Action::MoveItemUp, up));
        assert!(has(Action::MoveItemDown, Chord::alt(KeyCode::ArrowDown)));
        // Two saved actions on one chord both keep it.
        let o = KeyOverrides {
            actions: vec![
                (Action::AddKeyframe, vec![g]),
                (Action::ToggleGuides, vec![g]),
            ],
        };
        let b = Bindings::from_overrides(&o);
        assert!(b.actions.contains(&(Action::AddKeyframe, g)));
        assert!(b.actions.contains(&(Action::ToggleGuides, g)));
    }

    #[test]
    fn shift_must_match() {
        let b = Bindings::default();
        let left = |k| k == KeyCode::ArrowLeft;
        assert_eq!(b.fired(left, false, false, false), vec![Action::TickBack]);
        assert_eq!(b.fired(left, true, false, false), vec![Action::SecondBack]);
        assert_eq!(b.fired(left, false, true, false), vec![Action::PrevRound]);
        assert!(b.fired(left, true, true, false).is_empty());
        assert!(b.shadowed().is_empty());
    }

    #[test]
    fn ctrl_must_match() {
        let b = Bindings::default();
        let z = |k| k == KeyCode::KeyZ;
        assert!(b.fired(z, false, false, false).is_empty());
        assert_eq!(b.fired(z, false, true, false), vec![Action::Undo]);
        assert_eq!(b.fired(z, true, true, false), vec![Action::Redo]);
        assert_eq!(
            b.fired(|k| k == KeyCode::KeyY, false, true, false),
            vec![Action::Redo]
        );
    }

    #[test]
    fn movement_keys_win() {
        let mut b = Bindings::default();
        b.actions
            .push((Action::PlayPause, Chord::key(KeyCode::KeyW)));
        assert_eq!(b.shadowed(), vec![Action::PlayPause]);
        assert!(
            b.fired(|k| k == KeyCode::KeyW, false, false, false)
                .is_empty()
        );
        // The Space binding still works.
        assert_eq!(
            b.fired(|k| k == KeyCode::Space, false, false, false),
            vec![Action::PlayPause]
        );
    }

    #[test]
    fn ctrl_chords_are_not_shadowed() {
        // S is a movement key, but Ctrl+S saves.
        let b = Bindings::default();
        assert_eq!(
            b.fired(|k| k == KeyCode::KeyS, false, true, false),
            vec![Action::Save]
        );
        assert!(
            b.fired(|k| k == KeyCode::KeyS, false, false, false)
                .is_empty()
        );
    }

    #[test]
    fn rebind_takes_the_chord_from_others() {
        let mut b = Bindings::default();
        // K adds a key by default; give it to Play/pause instead.
        let lost = b.rebind(Action::PlayPause, Chord::key(KeyCode::KeyK));
        assert_eq!(lost, vec![Action::AddKeyframe]);
        assert_eq!(b.chords_label(Action::PlayPause), "K");
        assert_eq!(b.chords_label(Action::AddKeyframe), "");
        assert_eq!(
            b.fired(|k| k == KeyCode::KeyK, false, false, false),
            vec![Action::PlayPause]
        );
        // Space no longer plays: a rebind replaces every chord of the action.
        assert!(
            b.fired(|k| k == KeyCode::Space, false, false, false)
                .is_empty()
        );
    }

    #[test]
    fn rebind_to_own_chord_loses_nothing() {
        let mut b = Bindings::default();
        assert!(
            b.rebind(Action::Undo, Chord::ctrl(KeyCode::KeyZ))
                .is_empty()
        );
        assert_eq!(b.chords_label(Action::Undo), "Ctrl+Z");
    }

    #[test]
    fn unbind_removes_every_chord() {
        let mut b = Bindings::default();
        b.unbind(Action::Redo);
        assert_eq!(b.chords_label(Action::Redo), "");
        assert!(
            b.fired(|k| k == KeyCode::KeyY, false, true, false)
                .is_empty()
        );
        assert!(
            b.fired(|k| k == KeyCode::KeyZ, true, true, false)
                .is_empty()
        );
    }

    #[test]
    fn defaults_have_no_overrides() {
        assert_eq!(Bindings::default().overrides(), None);
    }

    /// Saved and loaded again through RON, as `settings.ron` does.
    fn reloaded(b: &Bindings) -> Bindings {
        let text = ron::to_string(&b.overrides()).unwrap();
        let o: Option<KeyOverrides> = ron::from_str(&text).unwrap();
        o.as_ref()
            .map_or_else(Bindings::default, Bindings::from_overrides)
    }

    #[test]
    fn unbound_action_stays_unbound_after_reload() {
        let mut b = Bindings::default();
        b.unbind(Action::Redo);
        let o = b.overrides().unwrap();
        assert_eq!(o.actions, vec![(Action::Redo, vec![])]);
        assert_eq!(reloaded(&b).chords_label(Action::Redo), "");
    }

    #[test]
    fn taken_chord_stays_taken_after_reload() {
        let mut b = Bindings::default();
        b.rebind(Action::PlayPause, Chord::key(KeyCode::KeyK));
        let r = reloaded(&b);
        assert_eq!(r.chords_label(Action::AddKeyframe), "");
        assert_eq!(
            r.fired(|k| k == KeyCode::KeyK, false, false, false),
            vec![Action::PlayPause]
        );
        assert!(
            r.fired(|k| k == KeyCode::Space, false, false, false)
                .is_empty()
        );
    }

    #[test]
    fn actions_not_in_the_file_keep_their_defaults() {
        let o = KeyOverrides {
            actions: vec![(Action::Save, vec![Chord::key(KeyCode::F5)])],
        };
        let b = Bindings::from_overrides(&o);
        assert_eq!(b.chords_label(Action::Save), "F5");
        assert_eq!(b.chords_label(Action::Redo), "Ctrl+Y / Ctrl+Shift+Z");
    }

    #[test]
    fn labels() {
        assert_eq!(
            chord_label(Chord::shift(KeyCode::ArrowRight)),
            "Shift+Right"
        );
        assert_eq!(chord_label(Chord::key(KeyCode::KeyK)), "K");
        assert_eq!(chord_label(Chord::key(KeyCode::BracketLeft)), "[");
        assert_eq!(chord_label(Chord::key(KeyCode::BracketRight)), "]");
        assert_eq!(key_label(KeyCode::ShiftLeft), "Shift");
        assert_eq!(key_label(KeyCode::KeyW), "W");
        assert_eq!(key_label(KeyCode::Digit3), "3");
        assert_eq!(key_label(KeyCode::F3), "F3");
        let b = Bindings::default();
        assert_eq!(b.chords_label(Action::Redo), "Ctrl+Y / Ctrl+Shift+Z");
        assert_eq!(chord_label(Chord::alt(KeyCode::ArrowLeft)), "Alt+Left");
        assert_eq!(
            chord_label(Chord::alt_shift(KeyCode::ArrowRight)),
            "Alt+Shift+Right"
        );
    }

    #[test]
    fn no_two_default_chords_clash() {
        let b = Bindings::default();
        for (i, (a, c)) in b.actions.iter().enumerate() {
            for (a2, c2) in &b.actions[i + 1..] {
                assert!(c != c2 || a == a2, "{a:?} and {a2:?} share {c:?}");
            }
        }
        assert!(b.shadowed().is_empty(), "{:?}", b.shadowed());
        // Every action is listed and has a default chord.
        for a in Action::ALL {
            assert!(!b.chords_label(a).is_empty(), "{a:?} has no default chord");
        }
    }

    #[test]
    fn alt_must_match() {
        let b = Bindings::default();
        let left = |k| k == KeyCode::ArrowLeft;
        // Alt+Left is the nudge, not Back 1 tick, and Left is not a nudge.
        assert_eq!(b.fired(left, false, false, true), vec![Action::NudgeBack]);
        assert_eq!(b.fired(left, false, false, false), vec![Action::TickBack]);
        assert!(b.fired(left, false, true, true).is_empty());
    }

    #[test]
    fn alt_chord_saves_and_old_chords_read_without_alt() {
        let mut b = Bindings::default();
        b.rebind(Action::Save, Chord::alt(KeyCode::KeyS));
        let r = reloaded(&b);
        assert_eq!(r.chords_label(Action::Save), "Alt+S");
        // A file written before Alt existed has no `alt` field.
        let old: Option<KeyOverrides> =
            ron::from_str("Some((actions: [(Save, [(key: \"F5\", shift: true)])]))").unwrap();
        let c = old.unwrap().actions[0].1[0];
        assert_eq!(c.key, KeyCode::F5);
        assert!(c.shift && !c.ctrl && !c.alt);
    }

    #[test]
    fn copy_paste_and_duplicate_have_their_chords() {
        let b = Bindings::default();
        let only = |key| move |k| k == key;
        assert_eq!(
            b.fired(only(KeyCode::KeyC), false, true, false),
            vec![Action::Copy]
        );
        assert_eq!(
            b.fired(only(KeyCode::KeyV), false, true, false),
            vec![Action::Paste]
        );
        assert_eq!(
            b.fired(only(KeyCode::KeyD), false, true, false),
            vec![Action::DuplicatePath]
        );
        // Without Ctrl they are free for flying (D) or nothing (C, V).
        assert!(b.fired(only(KeyCode::KeyC), false, false, false).is_empty());
        assert!(b.fired(only(KeyCode::KeyV), false, false, false).is_empty());
        assert_eq!(Action::ALL.len(), 33);
        // The guides key is free: nothing else fires on G, with or without Shift.
        assert_eq!(
            b.fired(only(KeyCode::KeyG), false, false, false),
            vec![Action::ToggleGuides]
        );
        assert!(b.fired(only(KeyCode::KeyG), true, false, false).is_empty());
    }

    #[test]
    fn move_item_keys_are_alt_up_and_down_only() {
        let b = Bindings::default();
        let only = |key| move |k| k == key;
        assert_eq!(
            b.fired(only(KeyCode::ArrowUp), false, false, true),
            vec![Action::MoveItemUp]
        );
        assert_eq!(
            b.fired(only(KeyCode::ArrowDown), false, false, true),
            vec![Action::MoveItemDown]
        );
        // Plain, Shift and Ctrl arrows stay free.
        for (shift, ctrl) in [(false, false), (true, false), (false, true)] {
            assert!(
                b.fired(only(KeyCode::ArrowUp), shift, ctrl, false)
                    .is_empty()
            );
            assert!(
                b.fired(only(KeyCode::ArrowDown), shift, ctrl, false)
                    .is_empty()
            );
        }
    }

    #[test]
    fn selection_keys_serialise() {
        for k in [
            KeyCode::Escape,
            KeyCode::KeyA,
            KeyCode::KeyC,
            KeyCode::KeyV,
            KeyCode::KeyD,
        ] {
            assert_eq!(key_name::parse(key_name::name(k)), Some(k));
        }
    }
}
