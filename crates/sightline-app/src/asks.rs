//! What a project file asks for beyond showing its cameras, and the question
//! before it gets it the first time.
//!
//! A `.sightline` file can come from somebody else. Most of it is numbers.
//! Two things reach further, so the player is asked before the first of
//! them happens:
//!
//! - a file on another computer (`\\server\share\…`), which is reached as
//!   soon as the project opens;
//! - console commands and config files, which run in CS2 at the next render.
//!
//! Each is asked about once. [`UserSettings::allowed`] keeps the answers,
//! thing by thing, so one yes for a home server holds for every project on
//! it. Never asked about: what the player saved here themselves, the
//! commands and configs of their own render presets, and the computer the
//! project file itself was opened from.
//!
//! A run whose command line names the work to do (`--render`,
//! `--screenshot`, …) has nobody to ask and doesn't: whoever typed it named
//! the project too. Opening a file from Explorer gives none of those.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf, Prefix};

use bevy_egui::egui::{self, Id, RichText};
use serde::{Deserialize, Serialize};
use sightline_hlae::render::RenderSettings;

use crate::editor::ProjectState;
use crate::project::ProjectFile;
use crate::settings::UserSettings;
use crate::theme;

/// The most things [`UserSettings::allowed`] remembers; the oldest go first.
pub const MOST: usize = 500;

/// One thing a project asks for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Want {
    /// Files in a shared folder of another computer: `\\server\share`, in
    /// lower case.
    Folder(String),
    /// A console command that runs in CS2 before the first shot.
    Command(String),
    /// A config file whose lines run in CS2.
    Config(PathBuf),
}

impl Want {
    fn runs(&self) -> bool {
        !matches!(self, Self::Folder(_))
    }

    /// For the list: one line, with nothing in it that hides the rest.
    fn text(&self) -> String {
        let s = match self {
            Self::Folder(s) | Self::Command(s) => s.clone(),
            Self::Config(p) => p.display().to_string(),
        };
        let hides = |c: char| {
            c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
        };
        s.replace(hides, "\u{fffd}")
    }
}

/// The shared folder a path leads to, or `None` for a path on this computer.
///
/// Everything that starts with two separators counts, whatever Windows makes
/// of it, except a plain drive written the long way (`\\?\C:\…`).
fn elsewhere(path: &Path) -> Option<String> {
    let text = path.to_string_lossy();
    let mut two = text.chars().take(2).filter(|c| matches!(c, '\\' | '/'));
    if two.by_ref().count() < 2 {
        return None;
    }
    let whole = || text.replace('/', "\\").to_lowercase();
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Some(whole());
    };
    match prefix.kind() {
        Prefix::VerbatimDisk(_) => None,
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            let (server, share) = (server.to_string_lossy(), share.to_string_lossy());
            Some(format!(r"\\{server}\{share}").to_lowercase())
        }
        _ => Some(whole()),
    }
}

/// Everything `project`, read from `file`, asks for.
pub fn wants(project: &ProjectFile, file: &Path) -> BTreeSet<Want> {
    let home = elsewhere(file);
    let mut p = project.clone();
    let folders = p
        .files_mut()
        .filter_map(|f| elsewhere(f))
        .filter(|f| Some(f) != home.as_ref())
        .map(Want::Folder)
        .collect::<Vec<_>>();
    folders.into_iter().chain(runs(&project.render)).collect()
}

fn runs(r: &RenderSettings) -> impl Iterator<Item = Want> + '_ {
    let commands = r.commands.iter().map(|c| c.trim());
    let configs = r.configs.iter().filter(|c| !c.as_os_str().is_empty());
    commands
        .filter(|c| !c.is_empty())
        .map(|c| Want::Command(c.into()))
        .chain(configs.cloned().map(Want::Config))
}

/// What the player hasn't said yes to yet.
pub fn unasked(project: &ProjectFile, file: &Path, user: &UserSettings) -> Vec<Want> {
    let mut new = wants(project, file);
    for w in &user.allowed {
        new.remove(w);
    }
    for w in user.presets.iter().flat_map(|p| runs(&p.settings)) {
        new.remove(&w);
    }
    new.into_iter().collect()
}

/// Remember a yes to these.
pub fn allow(user: &mut UserSettings, wants: impl IntoIterator<Item = Want>) {
    for w in wants {
        user.allowed.retain(|a| *a != w);
        user.allowed.push(w);
    }
    let over = user.allowed.len().saturating_sub(MOST);
    user.allowed.drain(..over);
}

/// A project that waits for the player's word. Nothing it names has been
/// looked at.
#[derive(Clone, Debug)]
pub struct Question {
    pub file: PathBuf,
    pub project: ProjectFile,
    pub new: Vec<Want>,
    pub answer: Option<Answer>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Open,
    /// Open it, but drop its commands and configs.
    WithoutCommands,
    DontOpen,
}

impl Question {
    /// `None` when there is nothing to ask.
    pub fn about(file: &Path, project: &ProjectFile, user: &UserSettings) -> Option<Self> {
        let new = unasked(project, file, user);
        (!new.is_empty()).then(|| Self {
            file: file.into(),
            project: project.clone(),
            new,
            answer: None,
        })
    }

    /// For the log, when the command line was the word. Counts only: a
    /// share's name can say whose computer it is.
    pub fn not_asked(&self) -> String {
        let runs = self.new.iter().filter(|w| w.runs()).count();
        format!(
            "not asked, the command line names the work: the project uses {} shared folder(s) of \
             other computers and {runs} command(s) or config(s) of its own",
            self.new.len() - runs
        )
    }

    /// Opening it without its commands leaves nothing to say yes to.
    fn only_runs(&self) -> bool {
        self.new.iter().all(Want::runs)
    }
}

/// The question, while a project waits.
pub fn prompt(ctx: &egui::Context, state: &mut ProjectState) {
    let Some(q) = state.question.as_mut().filter(|q| q.answer.is_none()) else {
        return;
    };
    let mut answer = None;
    let modal = egui::Modal::new(Id::new("project-asks")).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.heading("This project asks for more than its cameras");
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                let list = |ui: &mut egui::Ui, title: &str, runs: bool| {
                    let mut of = q.new.iter().filter(|w| w.runs() == runs).peekable();
                    if of.peek().is_some() {
                        ui.add_space(6.0);
                        ui.label(title);
                        for w in of {
                            ui.add(egui::Label::new(RichText::new(w.text()).monospace()).wrap());
                        }
                    }
                };
                list(ui, "It opens files on another computer:", false);
                list(ui, "It runs these in CS2 when you render:", true);
            });
        ui.add_space(6.0);
        ui.label(
            "Open it if you made it, or trust whoever did. You won't be asked about these again.",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Open it").clicked() {
                answer = Some(Answer::Open);
            }
            if q.only_runs() && ui.button("Open without its commands").clicked() {
                answer = Some(Answer::WithoutCommands);
            }
            if theme::primary_button(ui, "Don't open").clicked() {
                answer = Some(Answer::DontOpen);
            }
        });
    });
    if modal.should_close() && answer.is_none() {
        answer = Some(Answer::DontOpen);
    }
    q.answer = answer;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(s: &str) -> Want {
        Want::Folder(s.into())
    }

    fn project(demo: &str) -> ProjectFile {
        ProjectFile::new(Some(demo.into()), None, Vec::new())
    }

    #[test]
    fn a_path_on_another_computer_is_told_from_one_here() {
        for here in [
            r"C:\demos\a.dem",
            "D:/demos/a.dem",
            r"\\?\C:\demos\a.dem",
            r"demos\a.dem",
            r"\demos\a.dem",
            "",
        ] {
            assert_eq!(elsewhere(Path::new(here)), None, "{here}");
        }
        for (there, share) in [
            (r"\\NAS\Demos\a.dem", r"\\nas\demos"),
            ("//nas/demos/a.dem", r"\\nas\demos"),
            (r"\/nas\demos/a.dem", r"\\nas\demos"),
            (r"\\?\UNC\nas\demos\a.dem", r"\\nas\demos"),
        ] {
            assert_eq!(elsewhere(Path::new(there)).as_deref(), Some(share));
        }
        // Shapes nobody writes by hand still count.
        for odd in [
            r"\\nas",
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\Mup\nas\x",
            "//?/UNC/nas/demos/a.dem",
        ] {
            assert!(elsewhere(Path::new(odd)).is_some(), "{odd}");
        }
    }

    #[test]
    fn a_project_with_nothing_unusual_is_never_asked_about() {
        let user = UserSettings::default();
        let p = project(r"C:\demos\a.dem");
        assert!(Question::about(Path::new(r"C:\p\a.sightline"), &p, &user).is_none());
        // Beside its demo on a home server, opened from there.
        let p = project(r"\\nas\demos\a.dem");
        assert!(Question::about(Path::new(r"\\NAS\demos\a.sightline"), &p, &user).is_none());
        assert!(Question::about(Path::new(r"C:\p\a.sightline"), &p, &user).is_some());
    }

    #[test]
    fn everything_it_names_is_looked_at() {
        let mut p = project(r"\\one\a\a.dem");
        p.map = Some(r"\\two\a\m.glb".into());
        p.render.output_dir = Some(r"\\three\a".into());
        p.render.configs = vec![r"\\four\a\x.cfg".into(), PathBuf::new()];
        p.render.commands = vec!["  echo a ".into(), " ".into()];
        p.render.visuals.settings.grade.lut = Some(r"\\five\a\l.cube".into());
        let all = wants(&p, Path::new(r"C:\p\a.sightline"));
        let expected = [
            folder(r"\\one\a"),
            folder(r"\\two\a"),
            folder(r"\\three\a"),
            folder(r"\\four\a"),
            folder(r"\\five\a"),
            Want::Command("echo a".into()),
            Want::Config(r"\\four\a\x.cfg".into()),
        ];
        assert_eq!(all, BTreeSet::from(expected));
    }

    #[test]
    fn a_yes_holds_for_that_thing_and_no_other() {
        let file = Path::new(r"C:\p\a.sightline");
        let mut user = UserSettings::default();
        let mut p = project(r"\\nas\demos\a.dem");
        let asked = unasked(&p, file, &user);
        allow(&mut user, asked);
        assert!(unasked(&p, file, &user).is_empty());
        // Another project on the same share.
        assert!(unasked(&project(r"\\nas\demos\b.dem"), file, &user).is_empty());
        // The same project with a command it didn't have.
        p.render.commands = vec!["echo a".into()];
        assert_eq!(unasked(&p, file, &user), [Want::Command("echo a".into())]);
        // A command of the player's own preset is theirs.
        user.presets.push(crate::settings::RenderPreset {
            name: "mine".into(),
            settings: p.render.clone(),
        });
        assert!(unasked(&p, file, &user).is_empty());
    }

    #[test]
    fn what_is_remembered_has_an_end_and_survives_the_file() {
        let mut user = UserSettings::default();
        allow(&mut user, (0..MOST + 5).map(|i| folder(&i.to_string())));
        assert_eq!(user.allowed.len(), MOST);
        assert_eq!(user.allowed[0], folder("5"));
        // Allowed again: moved to the end, not listed twice.
        allow(&mut user, [folder("5")]);
        assert_eq!(user.allowed.len(), MOST);
        assert_eq!(user.allowed.last(), Some(&folder("5")));

        let user = UserSettings {
            allowed: vec![
                folder(r"\\nas\demos"),
                Want::Command("echo \"a\"".into()),
                Want::Config(r"C:\x.cfg".into()),
            ],
            ..UserSettings::default()
        };
        let back: UserSettings = ron::from_str(&ron::to_string(&user).unwrap()).unwrap();
        assert_eq!(back.allowed, user.allowed);
    }

    #[test]
    fn the_log_line_counts_and_names_nothing() {
        let mut p = project(r"\\nas\demos\a.dem");
        p.render.commands = vec!["echo a".into(), "echo b".into()];
        let q = Question::about(Path::new("a.sightline"), &p, &UserSettings::default()).unwrap();
        let line = q.not_asked();
        assert!(line.contains("1 shared folder") && line.contains("2 command"));
        assert!(!line.contains("nas") && !line.contains("echo"));
    }

    #[test]
    fn the_list_shows_what_would_hide() {
        let w = Want::Command("echo a\u{202e}b\nquit".into());
        assert_eq!(w.text(), "echo a\u{fffd}b\u{fffd}quit");
    }
}
