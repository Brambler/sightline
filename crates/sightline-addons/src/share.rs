//! The share socket, version 2: an add-on that has a renderer's clips drawn
//! by the player's other computers (research §38).
//!
//! Sightline stands between the two add-ons. The renderer packs a job, a
//! scene with the pictures it reads, and Sightline [checks and
//! holds](job::check) it before the sharing add-on may see it. What comes
//! back from the other computers is [looked through](job::take_in) before
//! the renderer gets it. [`Site`] is a whole render, step by step.
//!
//! What leaves this PC is a scene that Sightline [saw being made](scene)
//! here, and nothing it can't name.
//!
//! Computers can draw in different ways, whose pictures don't mix in one
//! clip. Each has the name of its way, a word that Sightline only compares
//! and passes on ([`On::way`]).

mod draw;
mod folder;
mod job;
mod scene;
mod site;

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub use draw::{Draw, DrawState, Helper, HelperState, Status};
pub use scene::is_noted;
pub use site::{Follow, Ran, Site, Step};

use crate::install::{Addons, Found, Installed};
use crate::run::{Asking, Rules, ask};
use crate::text::clean;

/// What this PC is called in a status. No computer has this id.
pub const THIS_PC: &str = "this-pc";
const COMPUTERS_FORMAT: &str = "sightline-share-computers";
const LOOK_TIME: Duration = Duration::from_secs(40);
const MAX_LOOK: usize = 64 * 1024;
const MAX_COMPUTERS: usize = 8;
const MAX_WAY: usize = 20;

/// Whether `sharer` may draw for `renderer`. One added by a GitHub link
/// takes no part, on either side: its id could be somebody else's.
pub fn draws_for(sharer: &Installed, renderer: &Installed) -> bool {
    let its = sharer.manifest.share.as_ref();
    let shares = renderer
        .manifest
        .renderer
        .as_ref()
        .is_some_and(|r| r.shares());
    shares
        && its.is_some_and(|s| s.draws_for == renderer.manifest.id)
        && sharer.repo().is_none()
        && renderer.repo().is_none()
}

/// The add-on that draws for `renderer`, out of those that were looked at.
/// `None` too if there is more than one: nobody could tell which one gets the
/// clip.
pub fn partner<'a>(
    found: &'a [Found],
    renderer: &Installed,
    rules: &Rules,
) -> Option<&'a Installed> {
    let mut all = found
        .iter()
        .filter_map(|f| rules.may_use(f).ok())
        .filter(|i| draws_for(i, renderer));
    let one = all.next()?;
    all.next().is_none().then_some(one)
}

/// One of the player's other computers.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Computer {
    pub id: String,
    pub name: String,
    pub state: ComputerState,
    #[serde(default)]
    pub text: String,
    /// The way it draws. `None`: that isn't known yet, so it can't be picked.
    pub way: Option<String>,
}

/// Which computers there are, this PC among them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Connected {
    /// The way this PC draws, if that is known.
    pub here: Option<String>,
    /// What to do if it isn't.
    pub here_text: String,
    /// The others.
    pub computers: Vec<Computer>,
}

impl Connected {
    /// Those that take no part when all are picked: they draw in another way
    /// than this PC, or it isn't known how.
    pub fn left_out(&self) -> impl Iterator<Item = &Computer> {
        let all = self.computers.iter();
        all.filter(|c| c.way.is_none() || c.way != self.here)
    }
}

/// Who can't draw yet, because it isn't known how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unready<'a> {
    ThisPc,
    Other(&'a Computer),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComputerState {
    Ready,
    Busy,
    /// It doesn't answer.
    Asleep,
    /// Its program doesn't fit.
    Update,
}

fn computer_id(id: &str) -> bool {
    (1..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Whether this names a way to draw.
pub(crate) fn is_way(way: &str) -> bool {
    way.len() <= MAX_WAY && computer_id(way)
}

fn parse_computers(bytes: &[u8]) -> Result<Connected> {
    #[derive(Deserialize)]
    struct Answer {
        format: String,
        version: u32,
        here: Option<String>,
        #[serde(default)]
        here_text: String,
        computers: Vec<Computer>,
    }
    ensure!(bytes.len() <= MAX_LOOK, "its answer is too long");
    let mut a: Answer = serde_json::from_slice(bytes).context("reading its answer")?;
    ensure!(
        a.format == COMPUTERS_FORMAT && a.version == 2,
        "its answer isn't {COMPUTERS_FORMAT}"
    );
    ensure!(
        a.computers.len() <= MAX_COMPUTERS,
        "it names more than {MAX_COMPUTERS} computers"
    );
    let ways = a.computers.iter().map(|c| &c.way).chain([&a.here]);
    ensure!(
        ways.flatten().all(|w| is_way(w)),
        "it names a way to draw wrongly"
    );
    let mut ids = BTreeSet::new();
    for c in &mut a.computers {
        ensure!(
            computer_id(&c.id) && c.id != THIS_PC && ids.insert(c.id.clone()),
            "it names a computer wrongly"
        );
        c.name = clean(&c.name, 40);
        c.text = clean(&c.text, 200);
        ensure!(!c.name.is_empty(), "a computer has no name");
    }
    Ok(Connected {
        here: a.here,
        here_text: clean(&a.here_text, 200),
        computers: a.computers,
    })
}

/// Which computers are connected, and how they are. It uses the network, and
/// takes up to 40 seconds.
pub fn look(rules: &Rules, a: &Addons, i: &Installed) -> Result<Connected> {
    let name = &i.manifest.name;
    ensure!(i.manifest.share.is_some(), "{name} doesn't share renders.");
    let _turn = a.run_turn(&i.key)?;
    let how = Asking {
        args: &["share", "look"],
        line: None,
        even_off: false,
        errors: true,
        time: LOOK_TIME,
    };
    let said = ask(rules, a, i, how)?;
    if said.code != Some(0) {
        match clean(&String::from_utf8_lossy(&said.err), 200) {
            why if why.is_empty() => bail!("{name} couldn't look for your computers."),
            why => bail!("{why}"),
        }
    }
    parse_computers(&said.out).with_context(|| format!("{name} couldn't look for your computers"))
}

/// Where the player wants a render drawn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    #[default]
    ThisPc,
    /// One other computer, by its id.
    One(String),
    /// This PC and every connected one that draws as it does.
    All,
}

impl Where {
    pub fn is_here(&self) -> bool {
        *self == Where::ThisPc
    }

    /// Who draws then, out of the computers that are connected. `None`: only
    /// this PC, also in the place of a computer that isn't connected any
    /// more, and when no other one draws as it does.
    pub fn on<'a>(&self, all: &'a Connected) -> Result<Option<On>, Unready<'a>> {
        let (this_pc, way, computers) = match self {
            Where::ThisPc => return Ok(None),
            Where::One(id) => {
                let Some(c) = all.computers.iter().find(|c| c.id == *id) else {
                    return Ok(None);
                };
                let way = c.way.as_ref().ok_or(Unready::Other(c))?;
                (false, way, vec![id.clone()])
            }
            Where::All if all.computers.is_empty() => return Ok(None),
            Where::All => {
                let way = all.here.as_ref().ok_or(Unready::ThisPc)?;
                let same = all.computers.iter().filter(|c| c.way.as_ref() == Some(way));
                (true, way, same.map(|c| c.id.clone()).collect())
            }
        };
        Ok((!computers.is_empty()).then(|| On {
            this_pc,
            computers,
            way: way.clone(),
        }))
    }
}

/// Who draws.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct On {
    pub this_pc: bool,
    /// Their ids.
    pub computers: Vec<String>,
    /// The way all of them draw. It has a place of its own in a request.
    #[serde(skip)]
    pub way: String,
}

impl On {
    fn check(&self) -> Result<()> {
        let ids: BTreeSet<&String> = self.computers.iter().collect();
        ensure!(
            (1..=MAX_COMPUTERS).contains(&ids.len())
                && ids.len() == self.computers.len()
                && ids.iter().all(|id| computer_id(id) && *id != THIS_PC),
            "Pick at least one other computer."
        );
        ensure!(
            is_way(&self.way),
            "It isn't known how those computers draw."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests;
