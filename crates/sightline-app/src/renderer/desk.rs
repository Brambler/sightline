//! Reads what there is to render with, off the UI thread: the installed
//! renderers, the picked one's settings and looks, its past renders, and
//! where the programs are that it asks for.
//!
//! Reading starts no program. The add-ons' files are checked one by one only
//! when an install or a switch changed since the last look; what is started
//! later is checked again anyway.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use sightline_addons::install::Found;
use sightline_addons::look::Looks;
use sightline_addons::renders::{Listing, Shelf};
use sightline_addons::share;
use sightline_addons::{Installed, Key, Problem};
use sightline_hlae::launch::{InstallPaths, Installs};

use crate::addons::Engine;

/// An installed add-on that renders.
#[derive(Clone, Debug)]
pub struct Offer {
    pub key: Key,
    pub stamp: String,
    /// What it is called beside CS2.
    pub label: String,
    /// `None` when its files can't be used.
    pub installed: Option<Installed>,
    /// Why it can't be used now.
    pub problem: Option<String>,
}

/// Where the programs are that a renderer can ask for, or why they aren't.
#[derive(Clone, Debug)]
pub struct Places {
    /// CS2's `game\csgo`.
    pub game: Result<PathBuf, String>,
    pub source2viewer: Result<PathBuf, String>,
}

/// What the picked renderer has, for one install of it.
#[derive(Clone, Debug)]
pub struct Its {
    pub key: Key,
    pub stamp: String,
    /// Why its settings can't be read, if so.
    pub looks: Result<Arc<Looks>, String>,
    pub renders: Result<Arc<Listing>, String>,
    pub places: Places,
    /// The add-on that shares its renders out to other computers.
    pub sharer: Option<Installed>,
}

/// One look at everything.
#[derive(Clone, Debug)]
pub struct Seen {
    pub offers: Vec<Offer>,
    pub its: Option<Its>,
    /// The add-ons' folder couldn't be read, so none missing means gone.
    pub unsure: bool,
}

/// What to look at.
pub struct Want {
    pub picked: Option<Key>,
    /// Where the picked one's render folders are.
    pub root: Option<PathBuf>,
    pub installs: InstallPaths,
    pub source2viewer: Option<PathBuf>,
    /// Nobody is there: nothing is finished or moved, only read.
    pub only_look: bool,
}

type Marks = Vec<(Key, Option<String>, bool)>;

/// What is remembered from one look to the next.
#[derive(Default)]
pub struct Eye {
    marks: Option<Marks>,
    found: Vec<Found>,
    /// Installs whose looks were read before. The first time finishes what a
    /// crash cut short.
    tidied: BTreeSet<(Key, String)>,
    shelf: Shelf,
    root: Option<PathBuf>,
}

impl Eye {
    pub fn look(&mut self, engine: &Engine, want: &Want) -> Seen {
        let a = &engine.addons;
        let marks = a.marks();
        let unsure = marks.is_err();
        if let Ok(marks) = marks
            // One that couldn't be read just now is read again.
            && (self.marks.as_ref() != Some(&marks) || self.found.iter().any(for_now))
        {
            self.found = a.scan();
            self.marks = Some(marks);
        }
        let (offers, sharer) = engine.with_rules(|rules| {
            let of = |f: &Found| {
                let problem = rules.may_use(f).err().map(|e| format!("{e:#}"));
                let picked = want.picked.as_ref() == Some(&f.key);
                offer(f, problem, picked)
            };
            let offers: Vec<_> = self.found.iter().filter_map(of).collect();
            let mut picked = offers
                .iter()
                .filter(|o| Some(&o.key) == want.picked.as_ref());
            let picked = picked.find_map(|o| o.installed.as_ref());
            let sharer = picked.and_then(|i| share::partner(&self.found, i, rules));
            let sharer = sharer.cloned();
            (offers, sharer)
        });
        let offers = tell_apart(offers);
        let picked = offers.iter().find(|o| Some(&o.key) == want.picked.as_ref());
        let its = picked.map(|o| Its {
            sharer,
            ..self.its(engine, o, want)
        });
        Seen {
            offers,
            its,
            unsure,
        }
    }

    fn its(&mut self, engine: &Engine, o: &Offer, want: &Want) -> Its {
        let looks = o.installed.as_ref().context("its files have changed");
        let looks = looks.and_then(|i| {
            let install = (i.key.clone(), i.stamp.clone());
            if want.only_look || self.tidied.contains(&install) {
                return Looks::of(&engine.addons, i);
            }
            let looks = engine.addons.looks(i)?;
            self.tidied.insert(install);
            Ok(looks)
        });
        if self.root != want.root {
            self.root.clone_from(&want.root);
            self.shelf = Shelf::default();
        }
        let renders = match &want.root {
            Some(root) => self.shelf.look(root).map_err(|e| e.why().to_owned()),
            None => Ok(Listing::default()),
        };
        Its {
            key: o.key.clone(),
            stamp: o.stamp.clone(),
            looks: looks.map(Arc::new).map_err(|e| format!("{e:#}")),
            renders: renders.map(Arc::new),
            places: places(want),
            sharer: None,
        }
    }
}

fn for_now(f: &Found) -> bool {
    matches!(&f.installed, Err(Problem::Changed { for_now: true, .. }))
}

/// A row of the switch, or none for an add-on that doesn't render. Whether a
/// damaged one does can't be told, so it is there only if it was picked.
fn offer(f: &Found, problem: Option<String>, picked: bool) -> Option<Offer> {
    let (label, installed) = match &f.installed {
        Ok(i) => (i.manifest.renderer.as_ref()?.label.clone(), Some(i.clone())),
        Err(Problem::Changed { name, .. }) if picked => (name.clone(), None),
        Err(_) => return None,
    };
    Some(Offer {
        key: f.key.clone(),
        stamp: f.stamp().to_owned(),
        label,
        installed,
        problem,
    })
}

/// Two with one label go by their full names, and by their keys if those are
/// the same too.
fn tell_apart(mut offers: Vec<Offer>) -> Vec<Offer> {
    let name: fn(&Offer) -> String = |o| {
        let i = o.installed.as_ref();
        i.map_or(o.label.clone(), |i| i.manifest.name.clone())
    };
    let key: fn(&Offer) -> String = |o| o.key.as_str().to_owned();
    for next in [name, key] {
        let labels: Vec<_> = offers.iter().map(|o| o.label.clone()).collect();
        for o in &mut offers {
            if labels.iter().filter(|l| **l == o.label).count() > 1 {
                o.label = next(o);
            }
        }
    }
    offers
}

fn places(want: &Want) -> Places {
    let game = || -> Result<PathBuf> {
        let cs2 = Installs::locate_cs2(&want.installs)?;
        crate::map_import::game_dir(&cs2).context("CS2's game folder wasn't found")
    };
    let cli = |file: &Option<PathBuf>| {
        let tools = crate::map_import::default_tools_dir();
        crate::map_import::find_cli(file.as_deref(), tools.as_deref())
    };
    Places {
        game: game().map_err(|e| format!("{e:#}")),
        source2viewer: cli(&want.source2viewer).map_err(|e| format!("{e:#}")),
    }
}

/// Where a renderer's folders are: `<render folder>\<folder>`, or
/// `Videos\Sightline\<folder>` when no render folder was chosen. Never the
/// temp folder CS2 renders default to: these are kept to go on with.
pub fn root(chosen: &Path, folder: &str) -> PathBuf {
    if chosen == sightline_hlae::render::default_render_root()
        && let Some(home) = std::env::var_os("USERPROFILE")
    {
        return PathBuf::from(home).join(r"Videos\Sightline").join(folder);
    }
    // Whole, with one kind of slash, however the setting was typed.
    let root = chosen.join(folder);
    std::path::absolute(&root).unwrap_or(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(key: &str, label: &str) -> Offer {
        Offer {
            key: Key::listed(key).unwrap(),
            stamp: String::new(),
            label: label.into(),
            installed: None,
            problem: None,
        }
    }

    #[test]
    fn two_with_one_label_can_be_told_apart() {
        let all = vec![offer("a", "Film"), offer("b", "Film"), offer("c", "Toon")];
        let labels: Vec<_> = tell_apart(all).into_iter().map(|o| o.label).collect();
        assert_eq!(labels, ["a", "b", "Toon"]);
    }

    #[test]
    fn renders_never_go_to_the_temp_folder() {
        let temp = sightline_hlae::render::default_render_root();
        assert!(!root(&temp, "Film").starts_with(std::env::temp_dir()));
        assert_eq!(root(Path::new("D:/out"), "Film"), Path::new("D:/out/Film"));
        let here = std::env::current_dir().unwrap();
        assert_eq!(
            root(Path::new("out"), "Film"),
            here.join("out").join("Film")
        );
    }
}
