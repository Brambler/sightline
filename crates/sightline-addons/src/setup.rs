//! The setup socket, version 1: rows the add-on's program describes and
//! Sightline draws.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::install::{Addons, Installed, Problem};
use crate::key::Key;
use crate::render::Said;
use crate::run::{Asking, Rules, ask};
use crate::text::{check_id, clean, link, must_be_clean};

pub const FORMAT: &str = "sightline-setup";
const LIST_TIME: Duration = Duration::from_secs(15);
const DO_TIME: Duration = Duration::from_secs(120);
const MAX_ROWS: usize = 12;
/// The longest line a player can type into a row, in characters.
pub const MAX_TYPED: usize = 100;

/// The program's answer to every setup command: how things stand now.
/// Unknown fields are ignored.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Reply {
    pub format: String,
    pub rows: Vec<Row>,
    /// Everything it has put into other programs, not just this time. `None`
    /// when it can't tell: then what it said last stays.
    pub registered: Option<Vec<Registered>>,
    /// Why the command didn't work, for the player.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Row {
    pub id: String,
    /// "Another app", "Some program 5.3".
    pub label: String,
    pub state: RowState,
    #[serde(default)]
    pub detail: String,
    /// Whether rendering has to wait until it is [`RowState::Ok`].
    #[serde(default = "yes")]
    pub blocks: bool,
    /// The text of its button; none, no button.
    #[serde(default)]
    pub action: Option<String>,
    /// It takes a line of text with its button, and this says which: "Code
    /// from the other computer".
    #[serde(default)]
    pub ask: Option<String>,
    /// An `https` page to read.
    #[serde(default)]
    pub link: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RowState {
    Ok,
    /// The player has something to do.
    Todo,
    /// Something else has to happen first.
    Waiting,
    Problem,
}

/// Something the add-on put into another program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registered {
    /// Where: "Another app".
    pub app: String,
    /// What: "a server named sightline".
    pub what: String,
}

impl Reply {
    /// The first row a render has to wait for.
    pub fn blocks(&self) -> Option<&Row> {
        self.rows
            .iter()
            .find(|r| r.blocks && r.state != RowState::Ok)
    }

    pub fn parse(bytes: &[u8]) -> Result<Reply> {
        let mut r: Reply = serde_json::from_slice(bytes).context("reading its answer")?;
        ensure!(r.format == FORMAT, "its answer isn't {FORMAT}");
        ensure!(
            r.rows.len() <= MAX_ROWS && r.registered.as_ref().is_none_or(|g| g.len() <= 50),
            "its answer is too long"
        );
        for (i, row) in r.rows.iter().enumerate() {
            check_id("a row", &row.id)?;
            ensure!(
                !r.rows[..i].iter().any(|b| b.id == row.id),
                "two rows are called {}",
                row.id
            );
        }
        for row in &mut r.rows {
            row.label = clean(&row.label, 40);
            row.detail = clean(&row.detail, 200);
            row.action = row
                .action
                .take()
                .map(|a| clean(&a, 24))
                .filter(|a| !a.is_empty());
            // Without a button there is nothing to send it with.
            row.ask = row
                .ask
                .take()
                .map(|a| clean(&a, 40))
                .filter(|a| !a.is_empty() && row.action.is_some());
            row.link = row.link.take().filter(|l| link(l).is_some());
            ensure!(!row.label.is_empty(), "a row has no label");
        }
        for g in r.registered.iter_mut().flatten() {
            g.app = clean(&g.app, 40);
            g.what = clean(&g.what, 200);
        }
        r.error = r
            .error
            .take()
            .map(|e| clean(&e, 300))
            .filter(|e| !e.is_empty());
        Ok(r)
    }
}

/// What the player typed into a row. It can be a code that opens something,
/// so it is never printed, logged or saved, and only ever goes to the
/// add-on's standard input: other programs can read a command line.
#[derive(Clone, PartialEq, Eq)]
pub struct Typed(String);

impl Typed {
    /// Refused, never cut or repaired: a code that is nearly right can use
    /// up a try.
    pub fn new(text: &str) -> Result<Typed> {
        let text = text.trim();
        // The error can't hold the text either.
        must_be_clean("What you typed", text, MAX_TYPED)?;
        Ok(Typed(text.to_owned()))
    }
}

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typed(..)")
    }
}

/// Call it with [`Addons::setup_turn`], so that the answer is about the
/// install it is saved for.
fn run(
    a: &Addons,
    i: &Installed,
    rules: &Rules,
    args: &[&str],
    typed: Option<&Typed>,
    even_off: bool,
    time: Duration,
) -> Result<Reply> {
    ensure!(
        i.manifest.has("setup"),
        "{} has nothing to set up.",
        i.manifest.name
    );
    let how = Asking {
        args,
        line: typed.map(|t| &*t.0),
        even_off,
        errors: false,
        time,
    };
    let bytes = ask(rules, a, i, how)?.out;
    let reply = Reply::parse(&bytes)
        .with_context(|| format!("{} didn't answer as an add-on should", i.manifest.name))?;
    if let Some(now) = &reply.registered {
        a.change_state(&i.key, None, |s| s.registered.clone_from(now))?;
    }
    if let Some(e) = &reply.error {
        return Err(Said(format!("{}: {e}", i.manifest.name)).into());
    }
    Ok(reply)
}

/// The rows as they are now.
pub fn list(a: &Addons, i: &Installed, rules: &Rules) -> Result<Reply> {
    let _turn = a.setup_turn(&i.key)?;
    run(a, i, rules, &["setup", "list"], None, false, LIST_TIME)
}

/// Press a row's button.
pub fn act(a: &Addons, i: &Installed, rules: &Rules, row: &str) -> Result<Reply> {
    act_with(a, i, rules, row, None)
}

/// Press a row's button, with what the player typed if the row asks for it.
pub fn act_with(
    a: &Addons,
    i: &Installed,
    rules: &Rules,
    row: &str,
    typed: Option<&Typed>,
) -> Result<Reply> {
    check_id("a row", row)?;
    let _turn = a.setup_turn(&i.key)?;
    run(a, i, rules, &["setup", "do", row], typed, false, DO_TIME)
}

/// Take everything out of other programs again. For [`Addons::remove`],
/// which has the setup turn.
pub(crate) fn undo(a: &Addons, i: &Installed, rules: &Rules) -> Result<Reply> {
    run(a, i, rules, &["setup", "undo"], None, true, DO_TIME)
}

/// What a removal finds outside the add-on's own folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outside {
    /// What it said it has in other places.
    pub registered: Vec<Registered>,
    /// Why its program can't be run to take that out.
    pub stuck: Option<Stuck>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stuck {
    /// Its files have changed; a repair puts that right.
    Changed,
    /// Stopped, no list, doesn't fit: in words.
    Because(String),
}

impl std::fmt::Display for Stuck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stuck::Changed => f.write_str("Its files have changed."),
            Stuck::Because(why) => f.write_str(why),
        }
    }
}

/// For the question before a removal.
pub fn outside(a: &Addons, key: &Key, rules: &Rules) -> Result<Outside> {
    let registered = a.registered(key)?;
    let stuck = if registered.is_empty() {
        None
    } else {
        stuck(&a.check(key), rules)
    };
    Ok(Outside { registered, stuck })
}

/// Why the program of this install can't be run to undo its setup.
pub(crate) fn stuck(found: &Result<Installed, Problem>, rules: &Rules) -> Option<Stuck> {
    match found {
        Ok(i) if !i.manifest.has("setup") => {
            Some(Stuck::Because("This version of it can't do that.".into()))
        }
        Ok(i) => rules
            .may_run(i)
            .err()
            .map(|e| Stuck::Because(format!("{e:#}"))),
        Err(Problem::Changed { for_now: true, .. }) => {
            Some(Stuck::Because("Its files can't be read right now.".into()))
        }
        Err(_) => Some(Stuck::Changed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_is_never_printed_cut_or_repaired() {
        let secret = "blue-otter-4711";
        let t = Typed::new(&format!("  {secret}\n")).unwrap();
        assert_eq!(t.0, secret);
        assert!(!format!("{t:?} {:#?}", Some(&t)).contains("otter"));
        assert!(Typed::new(&"\u{e4}".repeat(MAX_TYPED)).is_ok());
        let long = secret.repeat(10);
        for bad in [
            "",
            " \t ",
            "blue\u{200b}otter",
            "blue\notter",
            "blue  otter",
            &long,
        ] {
            let e = format!("{:#}", Typed::new(bad).unwrap_err());
            assert!(!e.contains("otter"), "{e}");
        }
    }

    #[test]
    fn a_row_asks_only_with_a_button() {
        let row = |more: &str| {
            let text = format!(
                r#"{{"format":"sightline-setup","rows":[{{"id":"a","label":"A","state":"todo"{more}}}]}}"#
            );
            Reply::parse(text.as_bytes()).unwrap().rows.remove(0).ask
        };
        assert_eq!(row(""), None);
        assert_eq!(row(r#","ask":"Code""#), None);
        assert_eq!(row(r#","action":"Connect","ask":" ""#), None);
        assert_eq!(
            row(r#","action":"Connect","ask":"The\u202e\ncode""#).as_deref(),
            Some("The code")
        );
    }

    #[test]
    fn rows_are_cleaned_and_bad_answers_refused() {
        let r = Reply::parse(
            br#"{"format":"sightline-setup","new":1,"rows":[
                {"id":"app","label":"An\u202e app","state":"todo","detail":"a\nb","action":"Connect","link":"http://x.y"},
                {"id":"x","label":"X","state":"ok","link":"https://example.com/help"}],
                "registered":[{"app":"An app","what":"a server\u0007"}]}"#,
        )
        .unwrap();
        assert_eq!(
            (r.rows[0].label.as_str(), r.rows[0].detail.as_str()),
            ("An app", "a b")
        );
        assert_eq!(r.rows[0].link, None);
        assert!(r.rows[1].link.is_some());
        assert_eq!(r.registered.unwrap()[0].what, "a server");
        let r = Reply::parse(br#"{"format":"sightline-setup"}"#).unwrap();
        assert_eq!(r.registered, None);
        for bad in [
            "",
            "{}",
            r#"{"format":"x"}"#,
            r#"{"format":"sightline-setup","rows":[{"id":"A b","label":"x","state":"ok"}]}"#,
            r#"{"format":"sightline-setup","rows":[{"id":"a","label":"","state":"ok"}]}"#,
            r#"{"format":"sightline-setup","rows":[{"id":"a","label":"x","state":"maybe"}]}"#,
            r#"{"format":"sightline-setup","rows":[{"id":"a","label":"x","state":"ok"},{"id":"a","label":"y","state":"ok"}]}"#,
        ] {
            assert!(Reply::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
