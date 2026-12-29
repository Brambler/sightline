//! Visual presets as links: how a copy of a preset stands against the
//! preset now, and what saving over a preset does to the copies in the open
//! project (research §22.13).
//!
//! A project always renders its own copies ([`Visuals::settings`]), so it
//! looks the same without the preset. [`Visuals::from`] keeps what the
//! preset was when the copy was taken; nothing here changes a copy unless
//! the user saved over its preset or pressed a button.

use std::borrow::Cow;

use crate::visuals::{
    OLD_PRESET_ID, PresetCopy, ShowOn, VisualPreset, VisualSettings, Visuals,
    former_built_in_presets,
};

/// Whose look it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The project's, where "Show on" counts.
    Project,
    /// A path's or shot's own, which has no use for "Show on".
    Own,
}

/// How a look stands against the preset it was copied from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// It names no preset.
    None,
    /// The same as the preset now.
    Same,
    /// Untouched; the preset was saved over since.
    Older,
    /// Changed by the user since it was copied.
    Customised,
    /// It differs, and nothing saved says which of the two it is.
    Unsure,
    /// The preset with this name is not the one it was copied from.
    Another,
    /// There is no preset with this name (deleted, or another PC's).
    Missing,
}

impl Link {
    /// What a label says after the preset's name.
    pub fn words(self) -> Option<&'static str> {
        match self {
            Self::None | Self::Same => None,
            Self::Older => Some("older version"),
            Self::Customised => Some("customised"),
            Self::Unsure => Some("customised?"),
            Self::Another => Some("another preset"),
            Self::Missing => Some("not on this PC"),
        }
    }
}

impl Visuals {
    /// Whether this look is `p` as it is now.
    pub fn equals(&self, p: &VisualPreset, place: Place) -> bool {
        self.matches(&p.settings, p.show_on, place)
    }

    fn matches(&self, settings: &VisualSettings, show_on: ShowOn, place: Place) -> bool {
        match place {
            Place::Project => self.is_look(settings, show_on),
            Place::Own => self.settings == *settings,
        }
    }

    fn names(&self, p: &VisualPreset) -> bool {
        self.preset.as_deref() == Some(p.name.as_str())
    }

    /// What it was copied from: as saved, or for a file from before that a
    /// former built-in preset it is equal to.
    fn origin(&self, place: Place) -> Option<Cow<'_, PresetCopy>> {
        if let Some(from) = &self.from {
            return Some(Cow::Borrowed(from));
        }
        former_built_in_presets()
            .iter()
            .find(|p| self.names(p) && self.equals(p, place))
            .map(|p| Cow::Owned(PresetCopy::of(p)))
    }

    pub fn link(&self, presets: &[VisualPreset], place: Place) -> Link {
        if self.preset.is_none() {
            return Link::None;
        }
        let Some(p) = presets.iter().find(|p| self.names(p)) else {
            return Link::Missing;
        };
        if self.equals(p, place) {
            return Link::Same;
        }
        let Some(from) = self.origin(place) else {
            return Link::Unsure;
        };
        if from.id != p.id {
            // A preset from before ids can't be told: it may be another PC's
            // with the same name, or this one after an older Sightline
            // dropped its id.
            if p.id
                .as_ref()
                .is_some_and(|id| id.starts_with(OLD_PRESET_ID))
            {
                Link::Unsure
            } else {
                Link::Another
            }
        } else if self.matches(&from.settings, from.show_on, place) {
            Link::Older
        } else {
            Link::Customised
        }
    }

    /// Note down what the look came from, where that is certain: it equals
    /// the preset now, or (an older file's) a former built-in one. What it
    /// shows doesn't change.
    pub fn note_origin(&mut self, presets: &[VisualPreset], place: Place) {
        if !presets.iter().any(|p| self.note_copy(p, place)) && self.from.is_none() {
            self.from = self.origin(place).map(Cow::into_owned);
        }
    }

    /// A look that equals its preset is a copy of it, also one that came to
    /// equal it later (a duplicate of the shot the preset was updated from,
    /// say). Without this note it would read as customised once the preset
    /// changes.
    pub fn note_copy(&mut self, p: &VisualPreset, place: Place) -> bool {
        let copy = self.names(p) && self.equals(p, place);
        if copy {
            self.from = Some(PresetCopy::of(p));
        }
        copy
    }

    /// Take the preset as it is now.
    pub fn take(&mut self, p: &VisualPreset, place: Place) {
        *self = match place {
            Place::Project => Self::from_preset(p),
            Place::Own => Self::own_from_preset(p),
        };
    }

    /// The preset was just saved from this look.
    pub fn saved_as(&mut self, p: &VisualPreset) {
        self.preset = Some(p.name.clone());
        self.from = Some(PresetCopy::of(p));
    }

    /// The user says its differences from `p` are their own.
    pub fn keep_customised(&mut self, p: &VisualPreset) {
        self.from = Some(PresetCopy::of(p));
    }

    /// Follow a preset saved over: `old` is what it was (`None` for a new
    /// one), `new` what it is. Only a look equal to `old` changes.
    pub fn follow(&mut self, old: Option<&VisualPreset>, new: &VisualPreset, place: Place) -> Fate {
        if !self.names(new) || self.equals(new, place) {
            return Fate::Untouched;
        }
        let before = match old {
            Some(old) if self.equals(old, place) => {
                self.take(new, place);
                return Fate::Updated;
            }
            Some(old) => self.link(std::slice::from_ref(old), place),
            None => Link::Missing,
        };
        if before == Link::Customised {
            Fate::Customised
        } else {
            Fate::Other
        }
    }
}

/// What a saved preset did to one look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Another preset's, or already the same as the saved one.
    Untouched,
    Updated,
    /// Left alone: the user changed it.
    Customised,
    /// Left alone: an even older version, or it can't be told.
    Other,
}

/// Looks counted for a message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Count {
    pub project: bool,
    /// Paths and shots with their own look.
    pub shots: usize,
}

impl Count {
    pub fn add(&mut self, place: Place) {
        match place {
            Place::Project => self.project = true,
            Place::Own => self.shots += 1,
        }
    }

    pub fn is_empty(self) -> bool {
        self == Self::default()
    }

    fn many(self) -> bool {
        self.shots + usize::from(self.project) != 1
    }

    /// "the project look and 2 `kind`shots".
    fn words(self, kind: &str) -> String {
        let s = if self.shots == 1 { "" } else { "s" };
        let shots = format!("{} {kind}shot{s}", self.shots);
        match (self.project, self.shots) {
            (true, 0) => "the project look".into(),
            (true, _) => format!("the project look and {shots}"),
            (false, _) => shots,
        }
    }
}

/// What saving a preset did to the open project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub updated: Count,
    pub customised: Count,
    pub other: Count,
}

impl Tally {
    pub fn add(&mut self, fate: Fate, place: Place) {
        match fate {
            Fate::Untouched => {}
            Fate::Updated => self.updated.add(place),
            Fate::Customised => self.customised.add(place),
            Fate::Other => self.other.add(place),
        }
    }

    /// The message after saving. `replaced`: there was such a preset.
    pub fn message(&self, name: &str, replaced: bool) -> String {
        let mut out = if !replaced {
            format!("Saved visual preset \"{name}\"")
        } else if self.updated.is_empty() {
            format!("Updated {name}")
        } else if self.updated.project && self.updated.shots > 0 {
            format!("Updated {name}, {}", self.updated.words(""))
        } else {
            format!("Updated {name} and {}", self.updated.words(""))
        };
        for (left, kind) in [(self.customised, "customised "), (self.other, "other ")] {
            if !left.is_empty() {
                let (were, they) = if left.many() {
                    ("were", "left as they")
                } else {
                    ("was", "left as it")
                };
                out += &format!(". {} {they} {were}", capital(&left.words(kind)));
            }
        }
        if !self.updated.is_empty() {
            let what = if self.updated.project {
                "project"
            } else {
                "shots"
            };
            out += &format!(". Undo restores the {what}, not the preset");
        }
        out + "."
    }
}

/// The message after "Update shots" (`newer`) or "Use".
pub fn updated_message(name: &str, updated: Count, newer: bool) -> String {
    let the = if newer { "the newer " } else { "" };
    format!("Updated {} to {the}{name}.", updated.words(""))
}

/// The looks of one preset that wait for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub name: String,
    pub older: Count,
    pub unsure: Count,
    pub another: Count,
}

impl Waiting {
    pub fn older_line(&self) -> Option<String> {
        (!self.older.is_empty()).then(|| format!("A newer \"{}\" is available.", self.name))
    }

    pub fn unsure_line(&self) -> Option<String> {
        let (verb, them) = if self.unsure.many() {
            ("differ", "them")
        } else {
            ("differs", "it")
        };
        (!self.unsure.is_empty()).then(|| {
            format!(
                "{} {verb} from \"{}\". Did you customise {them}?",
                capital(&self.unsure.words("")),
                self.name
            )
        })
    }

    pub fn another_line(&self) -> Option<String> {
        let verb = if self.another.many() { "use" } else { "uses" };
        (!self.another.is_empty()).then(|| {
            format!(
                "{} {verb} another preset called \"{}\".",
                capital(&self.another.words("")),
                self.name
            )
        })
    }
}

/// What to say after "Opened …" about the presets that moved on, with a
/// space before it; empty when all is as it was.
pub fn opened_note(waiting: &[Waiting]) -> String {
    waiting
        .iter()
        .flat_map(|w| [w.older_line(), w.unsure_line(), w.another_line()])
        .flatten()
        .map(|line| format!(" {line}"))
        .collect()
}

/// What waits for the user among `looks`, a row per preset.
pub fn waiting<'a>(
    looks: impl IntoIterator<Item = (Place, &'a Visuals)>,
    presets: &[VisualPreset],
) -> Vec<Waiting> {
    let mut out: Vec<Waiting> = Vec::new();
    for (place, v) in looks {
        let link = v.link(presets, place);
        let Some(name) = &v.preset else { continue };
        if !matches!(link, Link::Older | Link::Unsure | Link::Another) {
            continue;
        }
        let i = out.iter().position(|w| &w.name == name).unwrap_or_else(|| {
            out.push(Waiting {
                name: name.clone(),
                older: Count::default(),
                unsure: Count::default(),
                another: Count::default(),
            });
            out.len() - 1
        });
        match link {
            Link::Older => out[i].older.add(place),
            Link::Unsure => out[i].unsure.add(place),
            _ => out[i].another.add(place),
        }
    }
    out
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::visuals::{HudMode, built_in_presets};

    fn night(id: Option<&str>, sky: f64) -> VisualPreset {
        VisualPreset {
            name: "Night".into(),
            settings: VisualSettings {
                hud: HudMode::KillFeed,
                sky_brightness: sky,
                ..VisualSettings::default()
            },
            show_on: ShowOn::ALL,
            id: id.map(Into::into),
        }
    }

    fn own(p: &VisualPreset) -> Visuals {
        Visuals::own_from_preset(p)
    }

    /// As a file from before version 6 has it.
    fn legacy(p: &VisualPreset) -> Visuals {
        Visuals {
            from: None,
            ..own(p)
        }
    }

    fn state(v: &Visuals, p: &VisualPreset) -> Link {
        v.link(std::slice::from_ref(p), Place::Own)
    }

    #[test]
    fn customised_and_updated_since_are_told_apart() {
        let (v1, v2) = (night(Some("a"), 0.3), night(Some("a"), 0.7));
        let copy = own(&v1);
        assert_eq!(state(&copy, &v1), Link::Same);
        assert_eq!(state(&copy, &v2), Link::Older);
        let mut mine = copy.clone();
        mine.settings.no_fog = true;
        assert_eq!(state(&mine, &v1), Link::Customised);
        assert_eq!(state(&mine, &v2), Link::Customised);
        mine.settings.no_fog = false;
        assert_eq!(state(&mine, &v1), Link::Same, "changed back");
        assert_eq!(copy.link(&[], Place::Own), Link::Missing);
        assert_eq!(copy.settings, v1.settings, "the saved copy stays");
    }

    #[test]
    fn a_look_made_equal_to_its_preset_is_a_copy_of_it() {
        let [v1, v2, v3] = [0.3, 0.7, 0.9].map(|sky| night(Some("a"), sky));
        let mut mine = own(&v1);
        mine.settings.sky_brightness = 0.7;
        assert_eq!(state(&mine, &v2), Link::Same);
        assert_eq!(state(&mine, &v3), Link::Customised);
        mine.note_origin(std::slice::from_ref(&v2), Place::Own);
        assert_eq!(mine, own(&v2));
        assert_eq!(state(&mine, &v3), Link::Older);
    }

    #[test]
    fn an_old_file_is_never_guessed_at() {
        let (v1, v2) = (night(None, 0.3), night(None, 0.7));
        assert_eq!(state(&legacy(&v1), &v1), Link::Same);
        assert_eq!(state(&legacy(&v1), &v2), Link::Unsure);
        // Certain when opened, so noted down, and told apart from then on.
        let mut v = legacy(&v1);
        v.note_origin(std::slice::from_ref(&v1), Place::Own);
        assert_eq!(state(&v, &v2), Link::Older);
        let mut v = legacy(&v1);
        v.note_origin(std::slice::from_ref(&v2), Place::Own);
        assert_eq!(v, legacy(&v1));
        v.keep_customised(&v2);
        assert_eq!(state(&v, &v2), Link::Customised);
        assert_eq!(v.settings, v1.settings);
    }

    #[test]
    fn a_name_alone_doesnt_make_it_the_same_preset() {
        let copy = own(&night(Some("a"), 0.3));
        assert_eq!(state(&copy, &night(Some("b"), 0.7)), Link::Another);
        // One from before ids, or an older Sightline dropped the id.
        assert_eq!(state(&copy, &night(Some("old-1"), 0.7)), Link::Unsure);
        assert_eq!(state(&copy, &night(Some("old-1"), 0.3)), Link::Same);
        let mut v = copy.clone();
        v.keep_customised(&night(Some("old-1"), 0.7));
        assert_eq!(state(&v, &night(Some("old-1"), 0.7)), Link::Customised);
        // Two PCs' own presets from before ids, with one name.
        let copy = own(&night(Some("old-2"), 0.3));
        assert_eq!(state(&copy, &night(Some("old-1"), 0.7)), Link::Unsure);
        assert_eq!(state(&copy, &night(Some("old-2"), 0.7)), Link::Older);
        assert_eq!(state(&copy, &night(Some("b"), 0.7)), Link::Another);
    }

    #[test]
    fn a_former_built_in_is_an_older_version() {
        let now = built_in_presets();
        for former in former_built_in_presets()
            .into_iter()
            .filter(|p| p.name == "Frag clip")
        {
            let mut look = Visuals {
                from: None,
                ..Visuals::from_preset(&former)
            };
            assert_eq!(look.link(&now, Place::Project), Link::Older);
            let settings = look.settings.clone();
            look.note_origin(&now, Place::Project);
            assert_eq!(look.link(&now, Place::Project), Link::Older);
            assert_eq!(look.settings, settings);
            look.settings.no_fog = true;
            assert_eq!(look.link(&now, Place::Project), Link::Customised);
        }
    }

    #[test]
    fn an_old_files_built_ins_are_never_unsure() {
        let now = built_in_presets();
        for former in former_built_in_presets() {
            // A shot's own copy: a note only where the settings changed.
            let p = now.iter().find(|p| p.name == former.name).unwrap();
            let link = legacy(&former).link(&now, Place::Own);
            if p.settings == former.settings {
                assert_eq!(link, Link::Same, "{}", p.name);
            } else {
                assert_eq!(link, Link::Older, "{}", p.name);
            }
        }
        for (name, link) in [
            ("Clean", Link::Same),
            ("Frag clip", Link::Older),
            ("Game HUD", Link::Same),
        ] {
            let look: Visuals = serde_json::from_str(
                &serde_json::to_string(&{
                    let all = former_built_in_presets();
                    let p = all.iter().find(|p| p.name == name).unwrap();
                    Visuals {
                        from: None,
                        ..Visuals::from_preset(p)
                    }
                })
                .unwrap(),
            )
            .unwrap();
            assert_eq!(look.link(&now, Place::Project), link, "{name}");
        }
    }

    #[test]
    fn show_on_counts_for_the_projects_look_only() {
        let mut p = night(Some("a"), 0.3);
        let (look, shot) = (Visuals::from_preset(&p), own(&p));
        p.show_on = ShowOn::NEW_PROJECT;
        let presets = [p.clone()];
        assert_eq!(look.link(&presets, Place::Project), Link::Older);
        assert_eq!(shot.link(&presets, Place::Own), Link::Same);
        let mut look = Visuals::from_preset(&p);
        look.show_on = ShowOn::ALL;
        assert_eq!(look.link(&presets, Place::Project), Link::Customised);
        // A copy of the project's look on a kind that is on stays linked.
        let copy = Visuals::from_preset(&p).own_copy(crate::visuals::TakeKind::Pov);
        assert_eq!(copy.link(&presets, Place::Own), Link::Same);
    }

    #[test]
    fn show_on_doesnt_count_while_no_hud_shows() {
        let hidden = |show_on| VisualPreset {
            settings: VisualSettings {
                hud: HudMode::Hidden,
                ..night(None, 0.3).settings
            },
            show_on,
            ..night(Some("a"), 0.3)
        };
        let (old, new) = (hidden(ShowOn::ALL), hidden(ShowOn::NEW_PROJECT));
        let look = Visuals::from_preset(&old);
        let presets = [new.clone()];
        assert_eq!(look.link(&presets, Place::Project), Link::Same);
        assert_eq!(waiting([(Place::Project, &look)], &presets), []);
        let mut v = look.clone();
        assert_eq!(v.follow(Some(&old), &new, Place::Project), Fate::Untouched);
        assert_eq!(v, look);

        // With a HUD in the preset it counts again.
        let shown = |p: &VisualPreset| VisualPreset {
            settings: night(None, 0.3).settings,
            ..p.clone()
        };
        let look = Visuals::from_preset(&shown(&old));
        let presets = [shown(&new)];
        assert_eq!(look.link(&presets, Place::Project), Link::Older);
        assert_eq!(waiting([(Place::Project, &look)], &presets).len(), 1);
        // A look that was the same follows when its preset gets the HUD.
        let mut v = Visuals::from_preset(&old);
        assert_eq!(
            v.follow(Some(&new), &shown(&new), Place::Project),
            Fate::Updated
        );
        assert_eq!(v, Visuals::from_preset(&shown(&new)));
    }

    #[test]
    fn an_old_clean_gets_no_note_and_an_old_frag_clip_does() {
        let now = built_in_presets();
        for (name, note) in [("Clean", None), ("Game HUD", None), ("Frag clip", Some(()))] {
            let former = former_built_in_presets()
                .into_iter()
                .find(|p| p.name == name)
                .unwrap();
            let mut look = legacy(&former);
            for _ in 0..2 {
                let rows = waiting([(Place::Project, &look)], &now);
                let line = rows.first().and_then(Waiting::older_line);
                assert_eq!(
                    line,
                    note.map(|()| format!("A newer \"{name}\" is available."))
                );
                assert_eq!(rows.len(), usize::from(note.is_some()));
                look.note_origin(&now, Place::Project);
            }
        }
    }

    #[test]
    fn saving_over_changes_only_what_equals_the_old_preset() {
        let (v0, v1, v2) = (
            night(Some("a"), 0.1),
            night(Some("a"), 0.3),
            night(Some("a"), 0.7),
        );
        let fate = |mut v: Visuals| {
            let was = v.clone();
            let f = v.follow(Some(&v1), &v2, Place::Own);
            assert_eq!(v == was, f != Fate::Updated);
            f
        };
        let mut v = own(&v1);
        assert_eq!(v.follow(Some(&v1), &v2, Place::Own), Fate::Updated);
        assert_eq!(v, own(&v2));
        assert_eq!(fate(legacy(&v1)), Fate::Updated);
        let mut mine = own(&v1);
        mine.settings.no_fog = true;
        assert_eq!(fate(mine), Fate::Customised);
        assert_eq!(fate(own(&v0)), Fate::Other, "an even older version");
        assert_eq!(fate(legacy(&v0)), Fate::Other, "can't be told");
        assert_eq!(fate(own(&built_in_presets()[0])), Fate::Untouched);
        // The same settings without the preset's name were never linked.
        let unnamed = Visuals {
            preset: None,
            ..own(&v1)
        };
        assert_eq!(fate(unnamed), Fate::Untouched);
        // A new preset that takes the name of one that is gone.
        let mut v = own(&v1);
        assert_eq!(v.follow(None, &v2, Place::Own), Fate::Other);
    }

    #[test]
    fn copies_survive_saving_and_loading() {
        let mut p = night(Some("a"), 0.1 + 0.2);
        p.settings.kill_feed.lifetime = Some(1.0 / 3.0);
        p.settings.viewmodel.fov = 68.000_000_000_000_01;
        p.show_on = ShowOn::NEW_PROJECT;
        let look = Visuals::from_preset(&p);
        let text = serde_json::to_string(&look).unwrap();
        let back: Visuals = serde_json::from_str(&text).unwrap();
        assert_eq!(back, look);
        let preset: VisualPreset =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back.link(&[preset], Place::Project), Link::Same);
        assert!(
            !serde_json::to_string(&Visuals::default())
                .unwrap()
                .contains("from")
        );
    }

    #[test]
    fn a_setting_added_later_doesnt_customise_an_untouched_copy() {
        // Files that lack a setting, as before it was added.
        let old = r#""id": "a", "settings": {"hud": "KillFeed"}"#;
        let copy: Visuals = serde_json::from_str(&format!(
            r#"{{"preset": "Night", "settings": {{"hud": "KillFeed"}}, "from": {{{old}}}}}"#
        ))
        .unwrap();
        let mut p: VisualPreset =
            serde_json::from_str(&format!(r#"{{"name": "Night", {old}}}"#)).unwrap();
        assert_eq!(state(&copy, &p), Link::Same);
        p.settings.no_flash = true;
        assert_eq!(state(&copy, &p), Link::Older);
    }

    #[test]
    fn the_words() {
        let c = |project, shots| Count { project, shots };
        let t = |updated, customised, other| Tally {
            updated,
            customised,
            other,
        };
        let none = Count::default();
        assert_eq!(
            t(c(false, 10), c(false, 2), none).message("Night", true),
            "Updated Night and 10 shots. 2 customised shots left as they were. \
             Undo restores the shots, not the preset."
        );
        assert_eq!(
            t(c(true, 1), none, c(false, 1)).message("Night", true),
            "Updated Night, the project look and 1 shot. 1 other shot left as it was. \
             Undo restores the project, not the preset."
        );
        assert_eq!(
            t(c(true, 0), none, none).message("Night", true),
            "Updated Night and the project look. Undo restores the project, not the preset."
        );
        assert_eq!(
            t(none, c(true, 0), none).message("Night", true),
            "Updated Night. The project look left as it was."
        );
        assert_eq!(t(none, none, none).message("Night", true), "Updated Night.");
        assert_eq!(
            t(none, none, none).message("Night", false),
            "Saved visual preset \"Night\"."
        );
        assert_eq!(
            updated_message("Night", c(false, 10), true),
            "Updated 10 shots to the newer Night."
        );
        assert_eq!(
            updated_message("Night", c(false, 1), false),
            "Updated 1 shot to Night."
        );
    }

    #[test]
    fn what_waits_is_listed_once_per_preset() {
        let (v1, v2) = (night(Some("a"), 0.3), night(Some("a"), 0.7));
        let (older, old_file, other) = (own(&v1), legacy(&v1), own(&night(Some("b"), 0.3)));
        let mut mine = own(&v1);
        mine.settings.no_fog = true;
        let looks = [
            (Place::Project, &older),
            (Place::Own, &older),
            (Place::Own, &old_file),
            (Place::Own, &other),
            (Place::Own, &mine),
        ];
        let w = waiting(looks, &[v2]);
        assert_eq!(w.len(), 1);
        assert_eq!(
            w[0].older_line().unwrap(),
            "A newer \"Night\" is available."
        );
        assert_eq!(
            w[0].unsure_line().unwrap(),
            "1 shot differs from \"Night\". Did you customise it?"
        );
        assert_eq!(
            w[0].another_line().unwrap(),
            "1 shot uses another preset called \"Night\"."
        );
        assert_eq!(
            opened_note(&w),
            " A newer \"Night\" is available. \
             1 shot differs from \"Night\". Did you customise it? \
             1 shot uses another preset called \"Night\"."
        );
        assert!(waiting(looks, &[]).is_empty());
        assert_eq!(opened_note(&[]), "");
    }
}
