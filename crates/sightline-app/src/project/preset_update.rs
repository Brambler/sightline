//! What the visual preset buttons do to the open project: saving over a
//! preset updates the copies that use it untouched, in one undo step.
//! `sightline_core::preset_link` decides which those are.
//!
//! The UI only returns an [`Ask`]; [`run`] acts on it after the panels are
//! drawn, so an inspector's own write-back can't undo it.

use sightline_core::preset_link::{Count, Link, Place, Tally, updated_message};
use sightline_core::visuals::{VisualPreset, Visuals};

use crate::editor::Notice;
use crate::project::{Document, History, Item};
use crate::settings::UserSettingsFile;

/// Whose look a preset is saved from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Project,
    /// A path or shot with its own look.
    Item(Item),
}

/// A click on one of the preset buttons, with the preset's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// "Save as preset", "Update preset" and "Update preset from this shot".
    Save(String, Source),
    /// "Update shots".
    UpdateOlder(String),
    /// `Use "…"`, for the looks that stand like [`Link::Unsure`] or
    /// [`Link::Another`].
    Use(String, Link),
    /// "Keep as customised", for the same ones.
    Keep(String, Link),
}

fn own(doc: &mut Document, item: Item) -> Option<&mut Visuals> {
    match item {
        Item::Path(i) => doc.paths.get_mut(i)?.visuals.as_mut(),
        Item::Shot(i) => doc.shots.get_mut(i)?.visuals.as_mut(),
    }
}

/// Do what was asked. Returns the message to show, if any.
pub fn run(
    ask: &Ask,
    doc: &mut Document,
    history: &mut History,
    user: &mut UserSettingsFile,
) -> Option<Notice> {
    // An edit still in progress is its own step.
    history.commit(doc);
    match ask {
        Ask::Save(name, source) => Some(match save(name, *source, doc, history, user) {
            Ok(m) => Notice::Info(m),
            Err(e) => Notice::Error(format!("{e:#}")),
        }),
        Ask::UpdateOlder(name) => {
            let n = settle(name, Link::Older, doc, history, user, Visuals::take);
            (!n.is_empty()).then(|| Notice::Info(updated_message(name, n, true)))
        }
        Ask::Use(name, link) => {
            let n = settle(name, *link, doc, history, user, Visuals::take);
            (!n.is_empty()).then(|| Notice::Info(updated_message(name, n, false)))
        }
        Ask::Keep(name, link) => {
            settle(name, *link, doc, history, user, |v, p, _| {
                v.keep_customised(p);
            });
            None
        }
    }
}

/// Save the preset, and only once that worked change the project.
fn save(
    name: &str,
    source: Source,
    doc: &mut Document,
    history: &mut History,
    user: &mut UserSettingsFile,
) -> anyhow::Result<String> {
    let name = name.trim();
    let was = user.settings.visual_presets.clone();
    let old = was.iter().find(|p| p.name == name);
    let look = match source {
        Source::Project => doc.render.visuals.clone(),
        Source::Item(item) => {
            let Some(v) = own(doc, item) else {
                anyhow::bail!("it no longer has its own visuals");
            };
            // A shot's own look has no "Show on" to save: the preset keeps
            // its own.
            let show_on = old.map(|p| p.show_on).unwrap_or_default();
            Visuals {
                show_on,
                ..v.clone()
            }
        }
    };
    let saved = user
        .settings
        .upsert_visual(name, &look)
        .and_then(|_| user.save());
    if let Err(e) = saved {
        user.settings.visual_presets = was;
        return Err(e);
    }
    let new = user
        .settings
        .visual_presets
        .iter()
        .find(|p| p.name == name)
        .expect("just saved");

    match source {
        Source::Project => doc.render.visuals.saved_as(new),
        Source::Item(item) => {
            if let Some(v) = own(doc, item) {
                v.saved_as(new);
            }
        }
    }
    for p in old.into_iter().chain([new]) {
        history.note_copies(doc, p);
    }
    // The source equals the new preset now, so it is left out of the count
    // and, unless its preset had another name, of the step.
    let before = doc.render.visuals.clone();
    let mut tally = Tally::default();
    for (place, v) in doc.looks_mut() {
        tally.add(v.follow(old, new, place), place);
    }
    history.commit_look(doc, before);
    Ok(tally.message(name, old.is_some()))
}

/// Change the looks of the preset `name` that stand like `link`, as one step.
fn settle(
    name: &str,
    link: Link,
    doc: &mut Document,
    history: &mut History,
    user: &UserSettingsFile,
    change: impl Fn(&mut Visuals, &VisualPreset, Place),
) -> Count {
    let presets = user.settings.all_visual_presets();
    let mut n = Count::default();
    let Some(p) = presets.iter().find(|p| p.name == name) else {
        return n;
    };
    let before = doc.render.visuals.clone();
    for (place, v) in doc.looks_mut() {
        if v.preset.as_deref() == Some(name) && v.link(&presets, place) == link {
            change(v, p, place);
            n.add(place);
        }
    }
    history.commit_look(doc, before);
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{By, ProjectFile};
    use crate::test_dir::TestDir;
    use sightline_core::visuals::{HudMode, ShowOn, TakeKind, built_in_presets};
    use sightline_core::{CameraPath, FollowCamera, PovShot, Tick};

    fn info(notice: Option<Notice>) -> String {
        match notice {
            Some(Notice::Info(m)) => m,
            other => panic!("{other:?}"),
        }
    }

    fn look(sky: f64) -> Visuals {
        let mut v = Visuals::default();
        v.settings.hud = HudMode::KillFeed;
        v.settings.sky_brightness = sky;
        v
    }

    /// A settings file with "Night", and a project where the project's look,
    /// a path, a follow shot and three POVs use it. POV 2 (shot 2) is
    /// customised, shot 4 uses "Frag clip".
    struct World {
        dir: TestDir,
        user: UserSettingsFile,
        doc: Document,
        history: History,
    }

    impl World {
        fn new(name: &str) -> Self {
            let dir = TestDir::new(&format!("preset-update-{name}"));
            let mut user = UserSettingsFile::load(Some(dir.join("settings.ron")));
            user.settings.upsert_visual("Night", &look(1.0)).unwrap();
            user.save().unwrap();
            let night = user.settings.visual_presets[0].clone();
            let own = || Some(Visuals::own_from_preset(&night));
            let mut doc = Document::default();
            doc.render.visuals = Visuals::from_preset(&night);
            let mut path = CameraPath::new("Path");
            path.visuals = own();
            doc.paths.push(path);
            for i in 0..5 {
                let mut s = PovShot::new(format!("{i}"), 1, Tick::new(0.0), Tick::new(100.0));
                s.visuals = own();
                doc.shots.push(s);
            }
            doc.shots[0].follow = Some(FollowCamera::default());
            doc.shots[2].visuals.as_mut().unwrap().settings.no_flash = true;
            doc.shots[4].visuals = Some(Visuals::own_from_preset(&built_in_presets()[1]));
            let mut history = History::default();
            history.reset(&doc);
            Self {
                dir,
                user,
                doc,
                history,
            }
        }

        fn run(&mut self, ask: Ask) -> Option<Notice> {
            run(&ask, &mut self.doc, &mut self.history, &mut self.user)
        }

        /// "Update preset" with the project's look at another brightness.
        fn save_over(&mut self, sky: f64) -> Option<Notice> {
            self.doc.render.visuals.settings.sky_brightness = sky;
            self.run(Ask::Save("Night".into(), Source::Project))
        }

        fn sky(&self) -> Vec<f64> {
            let looks = self.doc.looks();
            looks.map(|(_, v)| v.settings.sky_brightness).collect()
        }

        fn links(&self) -> Vec<Link> {
            let presets = self.user.settings.all_visual_presets();
            let looks = self.doc.looks();
            looks.map(|(place, v)| v.link(&presets, place)).collect()
        }

        fn undo(&mut self) {
            assert!(self.history.undo(&mut self.doc));
        }

        fn redo(&mut self) {
            assert!(self.history.redo(&mut self.doc));
        }
    }

    #[test]
    fn saving_over_a_preset_updates_only_its_untouched_copies() {
        let mut w = World::new("save");
        let was = w.doc.clone();
        assert_eq!(
            info(w.save_over(2.0)),
            "Updated Night and 4 shots. 1 customised shot left as it was. \
             Undo restores the shots, not the preset."
        );
        // The project's look, the path, the follow shot and the POVs.
        assert_eq!(w.sky(), [2.0, 2.0, 2.0, 2.0, 1.0, 2.0, 1.0]);
        assert_eq!(w.doc.shots[2], was.shots[2]);
        assert_eq!(w.doc.shots[4], was.shots[4]);
        assert_eq!(w.links()[4], Link::Customised);
        // On disk too.
        let again = UserSettingsFile::load(Some(w.dir.join("settings.ron")));
        assert_eq!(again.settings, w.user.settings);
        assert_eq!(
            again.settings.visual_presets[0].settings.sky_brightness,
            2.0
        );
    }

    #[test]
    fn one_undo_restores_the_shots_and_they_read_as_an_older_version() {
        let mut w = World::new("undo");
        let was = w.doc.clone();
        w.save_over(2.0);
        let updated = w.doc.clone();
        w.undo();
        assert_eq!((&w.doc.paths, &w.doc.shots), (&was.paths, &was.shots));
        assert!(!w.history.can_undo(&w.doc));
        assert_eq!(
            w.user.settings.visual_presets[0].settings.sky_brightness,
            2.0
        );
        use Link::{Customised, Older, Same};
        // The project's look is what the user made it before they saved.
        assert_eq!(
            w.links(),
            [Same, Older, Older, Older, Customised, Older, Same]
        );
        w.redo();
        assert_eq!(w.doc, updated);
    }

    #[test]
    fn a_preset_updated_from_a_shot_updates_the_projects_look_in_the_same_step() {
        let mut w = World::new("from-shot");
        let chosen = ShowOn {
            paths: false,
            ..ShowOn::ALL
        };
        w.user.settings.visual_presets[0].show_on = chosen;
        let night = w.user.settings.visual_presets[0].clone();
        // The copies are of the preset as it is with this "Show on".
        w.doc.note_origins(std::slice::from_ref(&night));
        w.doc.render.visuals = Visuals::from_preset(&night);
        w.history.reset(&w.doc);
        let was = w.doc.clone();
        let source = Source::Item(Item::Shot(2));
        assert_eq!(
            info(w.run(Ask::Save("Night".into(), source))),
            "Updated Night, the project look and 4 shots. \
             Undo restores the project, not the preset."
        );
        // The shot has no "Show on" of its own to save.
        assert_eq!(w.user.settings.visual_presets[0].show_on, chosen);
        assert_eq!(w.doc.render.visuals.show_on, chosen);
        assert!(w.doc.render.visuals.settings.no_flash);
        assert!(w.links().iter().all(|l| *l == Link::Same));
        let updated = w.doc.clone();
        w.undo();
        // The shot it was saved from now is the preset's copy.
        let mut was = was;
        let shot = was.shots[2].visuals.as_mut().unwrap();
        shot.saved_as(&w.user.settings.visual_presets[0]);
        assert_eq!(w.doc, was);
        assert!(!w.history.can_undo(&w.doc));
        w.redo();
        assert_eq!(w.doc, updated);
    }

    /// Looks that came to equal the preset without being copied from it read
    /// as an older version once it moves on, also after undo.
    #[test]
    fn a_look_that_equals_the_preset_is_its_copy_from_then_on() {
        use Link::{Older, Same};
        let from_shot = || Ask::Save("Night".into(), Source::Item(Item::Shot(2)));
        // A customised shot duplicated, then the preset updated from it.
        let duplicated = |name| {
            let mut w = World::new(name);
            w.doc.shots.push(w.doc.shots[2].clone());
            w.history.commit(&w.doc);
            w.run(from_shot());
            assert_eq!(w.links(), [Same; 8]);
            w
        };
        let all_older = [Older, Older, Older, Older, Older, Older, Same, Older];

        // Another project saves over it.
        let mut w = duplicated("duplicate");
        w.user.settings.visual_presets[0].settings.sky_brightness = 5.0;
        assert_eq!(w.links(), all_older);

        // This one does, and it is undone.
        let mut w = duplicated("duplicate-undo");
        w.save_over(5.0);
        assert_eq!(w.links(), [Same; 8]);
        w.undo();
        assert_eq!(w.links()[1..], all_older[1..]);
        // So does the shot in the step before that.
        w.undo();
        assert_eq!(w.links()[4], Older);

        // The project's look: saved over from it, then from a shot.
        let mut w = World::new("project-look");
        w.save_over(2.0);
        w.undo();
        w.run(from_shot());
        assert_eq!(w.links()[0], Same);
        w.undo();
        assert_eq!(w.sky()[0], 2.0);
        assert_eq!(w.links()[0], Older);
    }

    /// Saving a preset no other look follows leaves nothing to undo.
    #[test]
    fn a_save_that_updates_nothing_is_no_step() {
        let mut w = World::new("no-step");
        w.doc.paths.clear();
        w.doc.shots.drain(..2);
        w.doc.shots.truncate(1);
        w.doc.render.visuals = Visuals::default();
        w.history.reset(&w.doc);
        let source = Source::Item(Item::Shot(0));
        assert_eq!(
            info(w.run(Ask::Save("Night".into(), source))),
            "Updated Night."
        );
        assert_eq!(w.links()[1], Link::Same);
        assert!(!w.history.can_undo(&w.doc));
    }

    #[test]
    fn an_update_marks_the_project_unsaved() {
        let mut w = World::new("unsaved");
        w.save_over(2.0);
        w.undo();
        // What `ProjectState::is_dirty` compares with.
        let saved = w.doc.clone();
        w.run(Ask::UpdateOlder("Night".into()));
        assert_ne!(w.doc, saved);
        w.undo();
        assert_eq!(w.doc, saved);
    }

    #[test]
    fn undo_and_redo_leave_a_project_look_changed_since() {
        let mut w = World::new("look-since");
        w.run(Ask::Save("Night".into(), Source::Item(Item::Shot(2))));
        w.doc.render.visuals.settings.sky_brightness = 7.0;
        let mine = w.doc.render.visuals.clone();
        w.undo();
        assert_eq!(w.doc.render.visuals, mine);
        assert!(!w.doc.shots[0].visuals.as_ref().unwrap().settings.no_flash);
        w.redo();
        assert_eq!(w.doc.render.visuals, mine);
        assert!(w.doc.shots[0].visuals.as_ref().unwrap().settings.no_flash);

        // Changed between the undo and the redo.
        let mut w = World::new("look-between");
        w.run(Ask::Save("Night".into(), Source::Item(Item::Shot(2))));
        w.undo();
        w.doc.render.visuals.settings.sky_brightness = 7.0;
        let mine = w.doc.render.visuals.clone();
        w.redo();
        assert_eq!(w.doc.render.visuals, mine);
        w.undo();
        assert_eq!(w.doc.render.visuals, mine);
    }

    #[test]
    fn an_ordinary_step_never_touches_the_projects_look() {
        let mut w = World::new("ordinary");
        w.doc.shots[0].name = "Renamed".into();
        w.history.commit(&w.doc);
        w.doc.render.visuals.settings.sky_brightness = 7.0;
        let mine = w.doc.render.visuals.clone();
        w.undo();
        assert_eq!(w.doc.shots[0].name, "0");
        assert_eq!(w.doc.render.visuals, mine);
        w.redo();
        assert_eq!(w.doc.render.visuals, mine);
    }

    #[test]
    fn an_edit_in_progress_stays_a_step_of_its_own() {
        let mut w = World::new("in-progress");
        w.doc.shots[0].name = "Renamed".into();
        w.save_over(2.0);
        w.undo();
        assert_eq!(w.doc.shots[0].name, "Renamed");
        w.undo();
        assert_eq!(w.doc.shots[0].name, "0");
    }

    #[test]
    fn a_preset_that_cant_be_saved_changes_nothing() {
        let mut w = World::new("fail");
        // A folder where the file belongs: writing fails.
        w.user.file = Some(w.dir.join("blocked"));
        std::fs::create_dir_all(w.dir.join("blocked").join("x")).unwrap();
        for source in [Source::Project, Source::Item(Item::Shot(2))] {
            w.doc.render.visuals.settings.sky_brightness = 2.0;
            let (doc, presets) = (w.doc.clone(), w.user.settings.clone());
            let notice = w.run(Ask::Save("Night".into(), source));
            assert!(matches!(notice, Some(Notice::Error(_))), "{notice:?}");
            assert_eq!(w.doc, doc);
            assert_eq!(w.user.settings, presets);
            assert!(!w.history.can_undo(&w.doc));
        }
        // A built-in preset's name is refused the same way.
        let doc = w.doc.clone();
        let notice = w.run(Ask::Save("Clean".into(), Source::Project));
        assert!(matches!(notice, Some(Notice::Error(_))));
        assert_eq!(w.doc, doc);
    }

    #[test]
    fn update_shots_brings_older_copies_up_to_date_in_one_step() {
        let mut w = World::new("older");
        w.save_over(2.0);
        w.undo();
        let was = w.doc.clone();
        assert_eq!(
            info(w.run(Ask::UpdateOlder("Night".into()))),
            "Updated 4 shots to the newer Night."
        );
        assert_eq!(w.sky(), [2.0, 2.0, 2.0, 2.0, 1.0, 2.0, 1.0]);
        w.undo();
        assert_eq!(w.doc, was);
        // Nothing left to do: no message, no step.
        w.redo();
        assert_eq!(w.run(Ask::UpdateOlder("Night".into())), None);
    }

    /// An add-on's undo and redo stop at the user's preset step, and its own
    /// steps never carry the project's look.
    #[test]
    fn an_add_on_cant_undo_or_redo_a_preset_step() {
        let mut w = World::new("add-on");
        w.doc.shots[0].name = "By an add-on".into();
        assert!(w.history.commit_by(&w.doc, By::AddOn));
        w.run(Ask::Save("Night".into(), Source::Item(Item::Shot(2))));
        let updated = w.doc.clone();
        assert!(!w.history.undo_add_on(&mut w.doc));
        assert_eq!(w.doc, updated);
        w.undo();
        assert!(!w.history.redo_add_on(&mut w.doc));

        w.doc.render.visuals.settings.sky_brightness = 7.0;
        let mine = w.doc.render.visuals.clone();
        assert!(w.history.undo_add_on(&mut w.doc));
        assert_eq!(w.doc.shots[0].name, "0");
        assert_eq!(w.doc.render.visuals, mine);
        assert!(w.history.redo_add_on(&mut w.doc));
        assert_eq!(w.doc.render.visuals, mine);
    }

    #[test]
    fn a_missing_preset_falls_back_to_the_saved_copy() {
        let mut w = World::new("missing");
        w.user.settings.visual_presets.clear();
        let was = w.doc.clone();
        w.doc.note_origins(&w.user.settings.all_visual_presets());
        for ask in [
            Ask::UpdateOlder("Night".into()),
            Ask::Use("Night".into(), Link::Unsure),
            Ask::Keep("Night".into(), Link::Unsure),
        ] {
            assert_eq!(w.run(ask), None);
        }
        assert_eq!(w.doc, was);
        assert_eq!(w.links()[1], Link::Missing);
        // A new preset with the old one's name is not the one they came from.
        w.user.settings.upsert_visual("Night", &look(3.0)).unwrap();
        assert_eq!(w.links()[1], Link::Another);
        assert_eq!(
            info(w.save_over(4.0)),
            "Updated Night. 5 other shots left as they were."
        );
        assert_eq!(w.doc.shots, was.shots);
    }

    /// Projects from before version 6 open without a change in what they
    /// render or an unsaved mark, and nothing is guessed.
    #[test]
    fn older_projects_open_as_they_were() {
        let mut user = UserSettingsFile::load(None);
        user.settings.upsert_visual("Night", &look(2.0)).unwrap();
        // As older versions saved it.
        user.settings.visual_presets[0].id = None;
        let presets = user.settings.all_visual_presets();
        for version in 1..=5 {
            let text = format!(
                r#"(version: {version}, render: (visuals: (preset: Some("Frag clip"), settings: (
                    hud: CrosshairKillFeed,
                    kill_feed: (highlight_pov: true, only_pov_kills: true),
                ))), shots: [
                    (name: "a", player: 1, start: 0, end: 9, visuals: Some((preset: Some("Night"),
                        settings: (hud: KillFeed, sky_brightness: 2.0)))),
                    (name: "b", player: 1, start: 0, end: 9, visuals: Some((preset: Some("Night"),
                        settings: (hud: KillFeed, sky_brightness: 1.0)))),
                    (name: "c", player: 1, start: 0, end: 9, visuals: Some((preset: Some("Gone"),
                        settings: (hud: KillFeed)))),
                    (name: "d", player: 1, start: 0, end: 9, visuals: Some((preset: Some("Clean"),
                        settings: ()))),
                    (name: "e", player: 1, start: 0, end: 9, visuals: Some((preset: Some("Game HUD"),
                        settings: (hud: Game)))),
                ])"#
            );
            let was = Document::from_project(&ProjectFile::from_ron(&text).unwrap());
            let mut doc = was.clone();
            doc.note_origins(&presets);
            for (a, b) in was.looks().zip(doc.looks()) {
                assert_eq!((&a.1.settings, a.1.show_on), (&b.1.settings, b.1.show_on));
            }
            for kind in TakeKind::ALL {
                assert_eq!(
                    was.render.visuals_of(None, kind),
                    doc.render.visuals_of(None, kind)
                );
            }
            let links: Vec<_> = doc.looks().map(|(p, v)| v.link(&presets, p)).collect();
            use Link::{Missing, Older, Same, Unsure};
            assert_eq!(links, [Older, Same, Unsure, Missing, Same, Same]);
        }
    }

    #[test]
    fn the_two_answers_for_a_copy_that_cant_be_told_or_is_anothers() {
        use Link::{Another, Unsure};
        for (link, keep) in [
            (Unsure, false),
            (Unsure, true),
            (Another, false),
            (Another, true),
        ] {
            let mut w = World::new(&format!("{link:?}-{keep}"));
            for v in w.doc.shots.iter_mut().filter_map(|s| s.visuals.as_mut()) {
                match link {
                    Unsure => v.from = None,
                    _ => v.from.as_mut().unwrap().id = Some("other".into()),
                }
            }
            w.history.reset(&w.doc);
            w.user.settings.visual_presets[0].settings.sky_brightness = 2.0;
            assert_eq!(w.links()[3..6], [link; 3]);
            let was = w.doc.clone();
            let name = "Night".to_owned();
            if keep {
                assert_eq!(w.run(Ask::Keep(name, link)), None);
                assert_eq!(w.links()[3..6], [Link::Customised; 3]);
                assert_eq!(w.sky(), [1.0; 7]);
            } else {
                assert_eq!(
                    info(w.run(Ask::Use(name, link))),
                    "Updated 4 shots to Night."
                );
                assert_eq!(w.links()[3..6], [Link::Same; 3]);
            }
            // The path still knows its origin: "Update shots" is its button.
            assert_eq!(w.links()[1], Link::Older);
            w.undo();
            assert_eq!(w.doc, was);
        }
    }

    /// What tells the states apart survives the file, whatever the numbers.
    #[test]
    fn links_survive_saving_and_loading() {
        let mut w = World::new("round-trip");
        w.save_over(0.1 + 0.2);
        w.undo();
        let mut f = ProjectFile::new(None, None, w.doc.paths.clone());
        f.shots = w.doc.shots.clone();
        f.render = w.doc.render.clone();
        let back = ProjectFile::from_ron(&f.to_ron().unwrap()).unwrap();
        let links = w.links();
        w.doc = Document::from_project(&back);
        w.user = UserSettingsFile::load(w.user.file.clone());
        assert_eq!(w.links(), links);
    }
}
