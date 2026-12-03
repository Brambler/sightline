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
}

impl Action {
    /// Every action, in the order the Keys page lists them.
    pub const ALL: [Action; 21] = [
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
}

impl Chord {
    pub const fn key(key: KeyCode) -> Self {
        Self {
            key,
            shift: false,
            ctrl: false,
        }
    }

    pub const fn shift(key: KeyCode) -> Self {
        Self {
            key,
            shift: true,
            ctrl: false,
        }
    }

    pub const fn ctrl(key: KeyCode) -> Self {
        Self {
            key,
            shift: false,
            ctrl: true,
        }
    }

    pub const fn ctrl_shift(key: KeyCode) -> Self {
        Self {
            key,
            shift: true,
            ctrl: true,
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
            v.sort_by_key(|c| (key_name::name(c.key), c.shift, c.ctrl));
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
    /// `shift_held` and `ctrl_held` come from the input state; kept as plain
    /// values so the rules are testable without an `App`.
    pub fn fired(
        &self,
        just_pressed: impl Fn(KeyCode) -> bool,
        shift_held: bool,
        ctrl_held: bool,
    ) -> Vec<Action> {
        let mut out = Vec::new();
        for &(a, c) in &self.actions {
            if !self.is_shadowed(c)
                && c.shift == shift_held
                && c.ctrl == ctrl_held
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
    fn shift_must_match() {
        let b = Bindings::default();
        let left = |k| k == KeyCode::ArrowLeft;
        assert_eq!(b.fired(left, false, false), vec![Action::TickBack]);
        assert_eq!(b.fired(left, true, false), vec![Action::SecondBack]);
        assert_eq!(b.fired(left, false, true), vec![Action::PrevRound]);
        assert!(b.fired(left, true, true).is_empty());
        assert!(b.shadowed().is_empty());
    }

    #[test]
    fn ctrl_must_match() {
        let b = Bindings::default();
        let z = |k| k == KeyCode::KeyZ;
        assert!(b.fired(z, false, false).is_empty());
        assert_eq!(b.fired(z, false, true), vec![Action::Undo]);
        assert_eq!(b.fired(z, true, true), vec![Action::Redo]);
        assert_eq!(
            b.fired(|k| k == KeyCode::KeyY, false, true),
            vec![Action::Redo]
        );
    }

    #[test]
    fn movement_keys_win() {
        let mut b = Bindings::default();
        b.actions
            .push((Action::PlayPause, Chord::key(KeyCode::KeyW)));
        assert_eq!(b.shadowed(), vec![Action::PlayPause]);
        assert!(b.fired(|k| k == KeyCode::KeyW, false, false).is_empty());
        // The Space binding still works.
        assert_eq!(
            b.fired(|k| k == KeyCode::Space, false, false),
            vec![Action::PlayPause]
        );
    }

    #[test]
    fn ctrl_chords_are_not_shadowed() {
        // S is a movement key, but Ctrl+S saves.
        let b = Bindings::default();
        assert_eq!(
            b.fired(|k| k == KeyCode::KeyS, false, true),
            vec![Action::Save]
        );
        assert!(b.fired(|k| k == KeyCode::KeyS, false, false).is_empty());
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
            b.fired(|k| k == KeyCode::KeyK, false, false),
            vec![Action::PlayPause]
        );
        // Space no longer plays: a rebind replaces every chord of the action.
        assert!(b.fired(|k| k == KeyCode::Space, false, false).is_empty());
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
        assert!(b.fired(|k| k == KeyCode::KeyY, false, true).is_empty());
        assert!(b.fired(|k| k == KeyCode::KeyZ, true, true).is_empty());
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
            r.fired(|k| k == KeyCode::KeyK, false, false),
            vec![Action::PlayPause]
        );
        assert!(r.fired(|k| k == KeyCode::Space, false, false).is_empty());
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
    }
}
