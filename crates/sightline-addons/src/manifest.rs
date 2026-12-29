//! `addon.json`, the same for every add-on, and whether it fits this
//! Sightline.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::text::{self, must_be_clean};
use crate::version::Version;

pub const FILE: &str = "addon.json";
pub const FORMAT: &str = "sightline-addon";
/// The manifest version this Sightline reads.
pub const VERSION: u32 = 1;
pub const MAX_BYTES: u64 = 64 * 1024;

/// What an add-on can ask to do through the live channel.
pub const ASKS: [&str; 3] = ["move", "edit", "names"];

/// `{"setup": 1, "renderer": 1}`: the sockets an add-on uses and the version
/// of each it was made for.
pub type Uses = BTreeMap<String, u32>;

/// Fields this Sightline doesn't know are ignored; a socket or an ask it
/// doesn't know means the add-on needs a newer Sightline ([`Sockets::fit`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub manifest: u32,
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: Version,
    pub about: String,
    /// The program Sightline starts, inside the package.
    pub program: String,
    pub uses: Uses,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<Live>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<Renderer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<Share>,
    /// Programs it needs that aren't in the package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Live {
    /// Any of [`ASKS`].
    #[serde(default)]
    pub asks: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Renderer {
    /// What the renderer is called beside CS2: "Example".
    pub label: String,
    /// The file that describes its settings, inside the package.
    pub settings: String,
    /// The folder with its presets, `<kind>/<id>.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presets: Option<String>,
    /// Which of [`SHOTS`] it renders; without it, all of them. A word this
    /// Sightline doesn't know changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shots: Option<Vec<String>>,
    /// Which of [`PATHS`] it can't work without. It is sent no others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Which of [`LACKS`] it doesn't show yet, so Sightline can warn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lacks: Vec<String>,
    /// The file in a render folder that explains it to an assistant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    /// Buttons for a finished version.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    /// 2: it knows `pack` and `collect`, so that a sharing add-on can draw
    /// for it ([`crate::share`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<u32>,
    /// 1: it can make a shot's scene again from the start
    /// ([`Request::anew`](crate::render::Request::anew)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anew: Option<u32>,
}

/// An add-on that has a renderer's clips drawn by other computers
/// ([`crate::share`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Share {
    /// The id of the one renderer it draws for: it has a copy of its code.
    pub draws_for: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub id: String,
    pub label: String,
    /// Shown on hover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// It makes a look of the player's from the version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub makes: Option<Makes>,
}

/// What an action makes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Makes {
    /// A preset of this kind.
    pub preset: String,
}

/// The kinds of shots there are for a renderer.
pub const SHOTS: [&str; 2] = ["path", "follow"];
/// What Sightline can tell a renderer about this PC ([`crate::render::Paths`]).
pub const PATHS: [&str; 3] = ["game", "models", "source2viewer"];
/// What Sightline can warn about: deaths, shots fired and jumps in view.
pub const LACKS: [&str; 3] = ["deaths", "shots", "jumps"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Need {
    pub id: String,
    pub name: String,
    /// The first version that works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    /// The first version that no longer does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below: Option<String>,
}

impl Renderer {
    /// Whether it renders this kind of shot, one of [`SHOTS`].
    pub fn renders(&self, shot: &str) -> bool {
        match &self.shots {
            Some(all) => all.iter().any(|s| s == shot),
            None => SHOTS.contains(&shot),
        }
    }

    pub fn needs(&self, path: &str) -> bool {
        self.paths.iter().any(|p| p == path)
    }

    /// Whether it knows `pack` and `collect` as this Sightline does.
    pub fn shares(&self) -> bool {
        self.share == Some(2)
    }

    /// Whether it can prepare a shot again.
    pub fn prepares_again(&self) -> bool {
        self.anew == Some(1)
    }

    fn check(&self) -> Result<()> {
        must_be_clean("the renderer's label", &self.label, 24)?;
        // Also written with the Greek, Cyrillic or full-width letters that
        // look the same.
        let looks = |c| match c {
            '\u{3f2}' | '\u{441}' | '\u{ff43}' => 'c',
            '\u{455}' | '\u{ff53}' => 's',
            '\u{b2}' | '\u{2082}' | '\u{ff12}' => '2',
            c => c,
        };
        let label = text::folded(&self.label);
        ensure!(
            label.chars().map(looks).ne("cs2".chars()),
            "a renderer can't be called CS2, which is Sightline's own"
        );
        text::check_path(&self.settings)?;
        for p in [&self.presets, &self.guide].into_iter().flatten() {
            text::check_path(p)?;
        }
        let shots = self.shots.as_deref().unwrap_or_default();
        for list in [shots, &self.paths, &self.lacks] {
            ensure!(list.len() <= 16, "one of the renderer's lists is too long");
            for word in list {
                text::check_id("a word in the renderer's lists", word)?;
            }
        }
        ensure!(self.actions.len() <= 6, "too many actions");
        for (n, a) in self.actions.iter().enumerate() {
            text::check_id("an action", &a.id)?;
            ensure!(
                !self.actions[..n].iter().any(|b| b.id == a.id),
                "two actions are called {}",
                a.id
            );
            must_be_clean("an action's label", &a.label, 40)?;
            if let Some(help) = &a.help {
                must_be_clean("an action's help", help, 400)?;
            }
            if let Some(makes) = &a.makes {
                text::check_id("a preset kind", &makes.preset)?;
            }
        }
        Ok(())
    }
}

impl Share {
    fn check(&self, m: &Manifest) -> Result<()> {
        crate::key::check_addon_id(&self.draws_for)?;
        ensure!(
            m.has("setup"),
            "an add-on that shares renders has to have \"setup\", for the computers"
        );
        ensure!(
            !m.has("renderer"),
            "an add-on either renders or shares renders"
        );
        Ok(())
    }
}

impl Need {
    pub(crate) fn check(&self) -> Result<()> {
        text::check_id("a needed program's id", &self.id)?;
        must_be_clean("a needed program's name", &self.name, 40)?;
        for v in [&self.min, &self.below].into_iter().flatten() {
            ensure!(Version::parse(v).is_some(), "{v:?} isn't a version");
        }
        Ok(())
    }

    /// "Some program 5.3".
    pub fn words(&self) -> String {
        match &self.min {
            Some(v) => format!("{} {v}", self.name),
            None => self.name.clone(),
        }
    }
}

impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Manifest> {
        #[derive(Deserialize)]
        struct Head {
            #[serde(default)]
            format: String,
            #[serde(default)]
            manifest: u32,
        }
        ensure!(bytes.len() as u64 <= MAX_BYTES, "{FILE} is too big");
        let head: Head =
            serde_json::from_slice(bytes).with_context(|| format!("reading {FILE}"))?;
        ensure!(head.format == FORMAT, "{FILE} isn't a Sightline add-on's");
        match head.manifest {
            VERSION => {}
            v if v > VERSION => bail!("This add-on needs a newer Sightline."),
            _ => bail!("{FILE} has no manifest version"),
        }
        let m: Manifest =
            serde_json::from_slice(bytes).with_context(|| format!("reading {FILE}"))?;
        m.check()?;
        Ok(m)
    }

    fn check(&self) -> Result<()> {
        crate::key::check_addon_id(&self.id)?;
        must_be_clean("the add-on's name", &self.name, 40)?;
        must_be_clean("the publisher", &self.publisher, 40)?;
        must_be_clean("the add-on's description", &self.about, 200)?;
        text::check_path(&self.program)?;
        ensure!(
            self.program.to_ascii_lowercase().ends_with(".exe"),
            "the add-on's program has to be an .exe"
        );
        check_uses(&self.uses)?;
        ensure!(
            self.uses.contains_key("renderer") == self.renderer.is_some(),
            "\"renderer\" has to be in \"uses\" and described, or neither"
        );
        ensure!(
            self.live.is_none() || self.uses.contains_key("live"),
            "\"live\" is described but not in \"uses\""
        );
        check_asks(self.asks())?;
        if let Some(r) = &self.renderer {
            r.check()?;
        }
        ensure!(
            self.has("share") == self.share.is_some(),
            "\"share\" has to be in \"uses\" and described, or neither"
        );
        if let Some(s) = &self.share {
            s.check(self)?;
        }
        ensure!(self.needs.len() <= 8, "too many needed programs");
        self.needs.iter().try_for_each(Need::check)
    }

    pub fn asks(&self) -> &[String] {
        self.live.as_ref().map_or(&[], |l| &l.asks)
    }

    pub fn has(&self, socket: &str) -> bool {
        self.uses.contains_key(socket)
    }
}

pub(crate) fn check_uses(uses: &Uses) -> Result<()> {
    ensure!(
        (1..=8).contains(&uses.len()),
        "the add-on uses nothing of Sightline's"
    );
    for (name, &v) in uses {
        text::check_id("a socket", name)?;
        ensure!(v > 0, "a socket's version starts at 1");
    }
    Ok(())
}

pub(crate) fn check_asks(asks: &[String]) -> Result<()> {
    ensure!(asks.len() <= 16, "the add-on asks for too much");
    for a in asks {
        text::check_id("something the add-on asks for", a)?;
    }
    Ok(())
}

/// The sockets a Sightline has: a name and every version of it that works.
#[derive(Clone, Copy, Debug)]
pub struct Sockets(pub &'static [(&'static str, &'static [u32])]);

/// What the published Sightline offers so far. The other [`SOCKETS`] are
/// there for the builds in which their add-ons are made (`sightline-app`'s
/// feature `all-addons`); an add-on that uses one is told to need a newer
/// Sightline, listed or not.
pub const OFFERED: Sockets = Sockets(&[("setup", &[1]), ("renderer", &[1]), ("live", &[2])]);

/// All that this code knows. When a socket's version goes up the one before stays
/// in its list for a while, so an update of Sightline alone doesn't stop an
/// add-on that is up to date.
pub const SOCKETS: Sockets = Sockets(&[
    ("setup", &[1]),
    ("renderer", &[1]),
    ("live", &[2]),
    ("share", &[2]),
]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Fits,
    /// Made for a socket version this Sightline no longer has.
    AddonTooOld,
    /// Uses something this Sightline doesn't have yet.
    SightlineTooOld,
}

impl Sockets {
    /// Whether this Sightline has `socket` in that version.
    pub fn has(&self, socket: &str, version: u32) -> bool {
        let of = self.0.iter().find(|(name, _)| *name == socket);
        of.is_some_and(|(_, versions)| versions.contains(&version))
    }

    /// Whether an add-on whose manifest is here fits.
    pub fn fits(&self, m: &Manifest) -> Fit {
        let paths = m.renderer.iter().flat_map(|r| &r.paths);
        if paths.into_iter().any(|p| !PATHS.contains(&p.as_str())) {
            return Fit::SightlineTooOld;
        }
        self.fit(&m.uses, m.asks())
    }

    /// The same from what the list says about a release.
    pub fn fit(&self, uses: &Uses, asks: &[String]) -> Fit {
        let mut fit = Fit::Fits;
        if asks.iter().any(|a| !ASKS.contains(&a.as_str())) {
            return Fit::SightlineTooOld;
        }
        for (name, v) in uses {
            let have = self
                .0
                .iter()
                .find(|(n, _)| n == name)
                .map_or(&[][..], |s| s.1);
            if have.contains(v) {
                continue;
            }
            if have.iter().all(|h| h < v) {
                return Fit::SightlineTooOld;
            }
            fit = Fit::AddonTooOld;
        }
        fit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::manifest;

    fn uses(of: &[(&str, u32)]) -> Uses {
        of.iter().map(|&(n, v)| (n.to_owned(), v)).collect()
    }

    #[test]
    fn fitting_goes_by_socket_version() {
        let s = Sockets(&[("setup", &[1]), ("renderer", &[2, 3])]);
        let fit = |u: &[(&str, u32)]| s.fit(&uses(u), &[]);
        assert_eq!(fit(&[("setup", 1), ("renderer", 2)]), Fit::Fits);
        assert_eq!(fit(&[("setup", 1), ("renderer", 1)]), Fit::AddonTooOld);
        assert_eq!(fit(&[("renderer", 4)]), Fit::SightlineTooOld);
        assert_eq!(fit(&[("weather", 1)]), Fit::SightlineTooOld);
        // Too old in one place and too new in another: updating Sightline
        // comes first.
        assert_eq!(fit(&[("renderer", 1), ("setup", 2)]), Fit::SightlineTooOld);
        assert_eq!(
            s.fit(&uses(&[("setup", 1)]), &["cook".into()]),
            Fit::SightlineTooOld
        );
        assert_eq!(s.fit(&uses(&[("setup", 1)]), &["edit".into()]), Fit::Fits);
    }

    fn renderer(r: serde_json::Value) -> Result<Manifest> {
        let mut v = manifest("a-tool", "0.2.0");
        v["uses"]["renderer"] = 1.into();
        v["renderer"] = serde_json::json!({"label": "Example", "settings": "settings.json"});
        let to = v["renderer"].as_object_mut().unwrap();
        to.extend(r.as_object().unwrap().clone());
        Manifest::parse(v.to_string().as_bytes())
    }

    #[test]
    fn a_renderer_says_what_it_renders_and_needs() {
        use serde_json::json;
        let m = renderer(json!({})).unwrap();
        let r = m.renderer.as_ref().unwrap();
        assert!(r.renders("path") && r.renders("follow") && !r.needs("game"));
        assert!(!r.renders("pov"));
        assert_eq!(SOCKETS.fits(&m), Fit::Fits);

        let m = renderer(json!({"shots": ["path", "dream"], "paths": ["game"], "lacks": ["smell"],
            "guide": "START_HERE.md", "actions": [{"id": "save", "label": "Save", "help": "Keeps it.",
            "makes": {"preset": "mood"}}]}))
        .unwrap();
        let r = m.renderer.as_ref().unwrap();
        assert!(r.renders("path") && !r.renders("follow") && r.needs("game"));
        assert_eq!(SOCKETS.fits(&m), Fit::Fits);
        // It couldn't work, so it isn't started.
        let m = renderer(json!({"paths": ["game", "moon"]})).unwrap();
        assert_eq!(SOCKETS.fits(&m), Fit::SightlineTooOld);

        for bad in [
            json!({"label": "CS2"}),
            json!({"label": "\u{421}\u{405} 2"}),
            json!({"label": "cs 2"}),
            json!({"guide": "../x"}),
            json!({"paths": ["C:/x"]}),
            json!({"shots": "path"}),
            json!({"lacks": vec!["x"; 17]}),
            json!({"actions": [{"id": "a", "label": "A"}, {"id": "a", "label": "B"}]}),
            json!({"actions": [{"id": "a", "label": "A", "help": "a\nb"}]}),
            json!({"actions": [{"id": "a", "label": "A", "makes": {"preset": "../x"}}]}),
            json!({"actions": [{"id": "a", "label": "A", "makes": {"thing": "x"}}]}),
        ] {
            assert!(renderer(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_sharing_add_on_names_one_renderer_and_has_setup() {
        use serde_json::{Value, json};
        let of = |edit: fn(&mut Value)| {
            let mut v = manifest("a-tool", "0.2.0");
            v["uses"] = json!({"setup": 1, "share": 2});
            v["share"] = json!({"draws_for": "example-renderer"});
            edit(&mut v);
            Manifest::parse(v.to_string().as_bytes())
        };
        let m = of(|_| ()).unwrap();
        assert_eq!(m.share.as_ref().unwrap().draws_for, "example-renderer");
        assert_eq!(SOCKETS.fits(&m), Fit::Fits);
        type Edit = fn(&mut Value);
        let bad: [(&str, Edit); 5] = [
            ("not described", |v| v["share"] = Value::Null),
            ("not in uses", |v| v["uses"] = json!({"setup": 1})),
            ("no setup", |v| v["uses"] = json!({"share": 2})),
            ("no id", |v| v["share"]["draws_for"] = "../x".into()),
            ("a renderer too", |v| {
                v["uses"]["renderer"] = 1.into();
                v["renderer"] = json!({"label": "X", "settings": "settings.json"});
            }),
        ];
        for (what, edit) in bad {
            assert!(of(edit).is_err(), "{what}");
        }
    }

    #[test]
    fn a_manifest_with_new_fields_still_reads() {
        let mut v = manifest("a-tool", "0.2.0");
        v["colour"] = "red".into();
        let m = Manifest::parse(v.to_string().as_bytes()).unwrap();
        assert_eq!((m.id.as_str(), m.version), ("a-tool", Version([0, 2, 0])));
    }

    #[test]
    fn a_bad_manifest_is_refused() {
        type Edit = fn(&mut serde_json::Value);
        let bad: [(&str, Edit); 14] = [
            ("another format", |v| v["format"] = "x".into()),
            ("a newer manifest", |v| v["manifest"] = 2.into()),
            ("a reserved id", |v| v["id"] = "gh-a".into()),
            ("a path as id", |v| v["id"] = "../a".into()),
            ("a name that turns round", |v| {
                v["name"] = "a\u{202e}b".into()
            }),
            ("no publisher", |v| v["publisher"] = "".into()),
            ("a program outside", |v| v["program"] = "../cmd.exe".into()),
            ("a full path", |v| {
                v["program"] = "C:/Windows/System32/cmd.exe".into()
            }),
            ("a script", |v| v["program"] = "run.bat".into()),
            ("no sockets", |v| v["uses"] = serde_json::json!({})),
            ("a renderer that isn't described", |v| {
                v["uses"]["renderer"] = 1.into()
            }),
            ("asks without the channel", |v| {
                v["live"] = serde_json::json!({"asks": ["edit"]})
            }),
            (
                "a bad need",
                |v| v["needs"] = serde_json::json!([{"id": "b", "name": "B", "min": "new"}]),
            ),
            ("version", |v| v["version"] = "1".into()),
        ];
        for (what, edit) in bad {
            let mut v = manifest("a-tool", "0.2.0");
            edit(&mut v);
            assert!(Manifest::parse(v.to_string().as_bytes()).is_err(), "{what}");
        }
        assert!(Manifest::parse(b"{}").is_err());
        assert!(Manifest::parse(b"not json").is_err());
        assert!(Manifest::parse(&vec![b' '; MAX_BYTES as usize + 1]).is_err());
    }
}
