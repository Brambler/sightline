//! The list of approved add-ons, `catalog.json`.
//!
//! The published one is signed ([`crate::published`]). People who make an
//! add-on can use a file on their PC instead, in a Sightline built for that.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::fetch::Place;
use crate::key::{Key, Repo, check_addon_id};
use crate::manifest::{Fit, Manifest, Need, Sockets, Uses, check_asks, check_uses};
use crate::text::{self, clean, clean_lines, must_be_clean};
use crate::version::Version;

pub const FORMAT: &str = "sightline-addon-list";
pub const VERSION: u32 = 1;
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Unknown fields are ignored, so a list can gain some.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Catalog {
    pub format: String,
    pub list: u32,
    pub serial: u64,
    pub addons: Vec<Entry>,
    #[serde(default)]
    pub stopped: Vec<Stop>,
    /// The folder the list was read from; its packages may lie beside it.
    #[serde(skip)]
    pub folder: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub about: String,
    pub versions: Vec<Release>,
}

/// One version of a listed add-on.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Release {
    pub version: Version,
    /// `https://github.com/…`, or a file beside the list.
    pub package: String,
    pub size: u64,
    pub sha256: String,
    pub uses: Uses,
    #[serde(default)]
    pub asks: Vec<String>,
    #[serde(default)]
    pub needs: Vec<Need>,
    #[serde(default)]
    pub notes: String,
    /// The Sightline it needs, to tell the player. What decides is `uses`.
    #[serde(default)]
    pub sightline: Option<String>,
}

/// Versions that must not run any more, by id or by GitHub repository.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Stop {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub repository: Option<String>,
    /// None listed: every version.
    #[serde(default)]
    pub versions: Vec<Version>,
    pub reason: String,
}

/// What the list has for this Sightline.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pick<'a> {
    /// The newest version that fits.
    pub best: Option<&'a Release>,
    /// A newer one that needs a newer Sightline.
    pub ahead: Option<&'a Release>,
}

impl Catalog {
    pub fn read(file: &Path) -> Result<Catalog> {
        let size = fs::metadata(file)
            .with_context(|| format!("reading {}", file.display()))?
            .len();
        ensure!(size <= MAX_BYTES, "the list of add-ons is too big");
        let bytes = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
        Self::parse(&bytes, file.parent().unwrap_or(Path::new("")))
    }

    pub fn parse(bytes: &[u8], folder: &Path) -> Result<Catalog> {
        let mut c: Catalog =
            serde_json::from_slice(bytes).context("reading the list of add-ons")?;
        ensure!(
            c.format == FORMAT,
            "that file isn't a list of Sightline add-ons"
        );
        ensure!(
            c.list <= VERSION,
            "The list of add-ons needs a newer Sightline."
        );
        let mut names = BTreeSet::new();
        for e in &mut c.addons {
            e.check()
                .with_context(|| format!("the list's entry {:?}", clean(&e.id, 40)))?;
            ensure!(names.insert(e.id.clone()), "the list has {} twice", e.id);
            ensure!(
                names.insert(format!("={}", text::folded(&e.name))),
                "the list has {:?} twice",
                e.name
            );
        }
        for s in &mut c.stopped {
            s.reason = clean(&s.reason, 200);
            ensure!(
                s.id.is_some() != s.repository.is_some(),
                "a stopped add-on needs an id or a repository"
            );
            // A stop that matches nothing would be no stop, so the list isn't
            // taken with one.
            if let Some(id) = &s.id {
                check_addon_id(id).context("a stopped add-on")?;
            }
            if let Some(r) = &mut s.repository {
                let repo = Repo::from_link(&format!("https://github.com/{r}"))
                    .context("a stopped repository")?;
                *r = repo.to_string();
            }
        }
        c.folder = folder.to_path_buf();
        Ok(c)
    }

    /// A published list: its packages are on the internet.
    pub fn published(bytes: &[u8]) -> Result<Catalog> {
        let c = Self::parse(bytes, Path::new(""))?;
        for e in &c.addons {
            for r in &e.versions {
                ensure!(
                    matches!(r.place(&c.folder)?, Place::Web(_)),
                    "{} {} isn't on the internet",
                    e.id,
                    r.version
                );
            }
        }
        Ok(c)
    }

    /// Something `old` stops and this one doesn't.
    pub fn forgets(&self, old: &Catalog) -> Option<String> {
        old.stopped.iter().find_map(|o| {
            let same = || self.stopped.iter().filter(|s| s.same_as(o));
            if same().any(|s| s.versions.is_empty()) {
                return None;
            }
            if o.versions.is_empty() {
                return Some(o.who().to_owned());
            }
            let gone = |v: &&Version| !same().any(|s| s.versions.contains(v));
            let v = o.versions.iter().find(gone)?;
            Some(format!("{} {v}", o.who()))
        })
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.addons.iter().find(|e| e.id == id)
    }

    /// The listed add-on whose packages are in `repo`. None if several are.
    pub fn from_repo(&self, repo: &Repo) -> Option<&Entry> {
        let page = repo.page() + "/";
        let there = |r: &Release| {
            let start = r.package.get(..page.len());
            start.is_some_and(|s| s.eq_ignore_ascii_case(&page))
        };
        let mut hits = self.addons.iter().filter(|e| e.versions.iter().any(there));
        hits.next().filter(|_| hits.next().is_none())
    }

    /// The listed add-on whose id or name `m` uses, if any.
    pub fn claims(&self, m: &Manifest) -> Option<&Entry> {
        let name = text::folded(&m.name);
        self.addons
            .iter()
            .find(|e| e.id == m.id || text::folded(&e.name) == name)
    }

    /// Why this version must not run, if it is stopped. `repo` is where a
    /// linked add-on came from; the id a linked one gives itself counts too.
    pub fn stopped(&self, id: &str, repo: Option<&Repo>, version: Version) -> Option<&str> {
        let hit = |s: &&Stop| {
            let who = s.id.as_deref() == Some(id)
                || repo.is_some_and(|r| {
                    s.repository
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(&r.to_string()))
                });
            who && (s.versions.is_empty() || s.versions.contains(&version))
        };
        self.stopped.iter().find(hit).map(|s| s.reason.as_str())
    }

    /// The versions of `e` for this Sightline, stopped ones left out.
    pub fn pick<'a>(&self, e: &'a Entry, sockets: &Sockets) -> Pick<'a> {
        let newest = |want: Fit| {
            e.versions
                .iter()
                .filter(|r| self.stopped(&e.id, None, r.version).is_none())
                .filter(|r| sockets.fit(&r.uses, &r.asks) == want)
                .max_by_key(|r| r.version)
        };
        let best = newest(Fit::Fits);
        let ahead =
            newest(Fit::SightlineTooOld).filter(|a| best.is_none_or(|b| b.version < a.version));
        Pick { best, ahead }
    }
}

impl Stop {
    fn who(&self) -> &str {
        let who = self.id.as_ref().or(self.repository.as_ref());
        who.map_or("", String::as_str)
    }

    /// For the same add-on, whatever the versions.
    fn same_as(&self, other: &Stop) -> bool {
        self.id == other.id
            && self.repository.is_some() == other.repository.is_some()
            && self.who().eq_ignore_ascii_case(other.who())
    }
}

impl Entry {
    fn check(&mut self) -> Result<()> {
        Key::listed(&self.id)?;
        must_be_clean("the name", &self.name, 40)?;
        must_be_clean("the publisher", &self.publisher, 40)?;
        must_be_clean("the description", &self.about, 200)?;
        let mut seen = BTreeSet::new();
        for r in &mut self.versions {
            ensure!(
                seen.insert(r.version),
                "version {} is there twice",
                r.version
            );
            r.place(Path::new(""))?;
            ensure!(
                r.size > 0 && r.size <= crate::unpack::MAX_PACKAGE,
                "{} has no usable size",
                r.version
            );
            r.sha256 = crate::fetch::check_sha256(&r.sha256)?;
            check_uses(&r.uses)?;
            check_asks(&r.asks)?;
            r.needs.iter().try_for_each(Need::check)?;
            r.notes = clean_lines(&r.notes, 4000);
            r.sightline = r.sightline.take().map(|s| clean(&s, 20));
        }
        Ok(())
    }
}

impl Release {
    /// Where the package is; `folder` is the list's own.
    pub fn place(&self, folder: &Path) -> Result<Place> {
        if self.package.starts_with("https://github.com/") {
            ensure!(
                text::link(&self.package).is_some(),
                "the package's address isn't plain"
            );
            return Ok(Place::Web(self.package.clone()));
        }
        text::check_path(&self.package).context("the package's address")?;
        Ok(Place::File(folder.join(&self.package)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn list() -> Value {
        let v = |n: &str, setup: u32| {
            json!({"version": n, "package": format!("a-{n}.zip"), "size": 10, "sha256": "a".repeat(64),
                   "uses": {"setup": setup}})
        };
        json!({"format": FORMAT, "list": 1, "serial": 3,
            "addons": [{"id": "a-tool", "name": "A tool", "publisher": "Someone", "about": "Does it.",
                        "versions": [v("0.1.0", 1), v("0.3.0", 2), v("0.2.0", 1)]}],
            "stopped": []})
    }

    fn parse(v: &Value) -> Result<Catalog> {
        Catalog::parse(v.to_string().as_bytes(), Path::new("C:/list"))
    }

    #[test]
    fn the_newest_version_that_fits_is_picked() {
        let s = Sockets(&[("setup", &[1])]);
        let mut v = list();
        let show = |v: &Value| {
            let c = parse(v).unwrap();
            let p = c.pick(&c.addons[0], &s);
            let n = |r: Option<&Release>| r.map(|r| r.version.to_string());
            (n(p.best), n(p.ahead))
        };
        assert_eq!(show(&v), (Some("0.2.0".into()), Some("0.3.0".into())));
        v["stopped"] = json!([{"id": "a-tool", "versions": ["0.2.0"], "reason": "It lost files."}]);
        assert_eq!(show(&v), (Some("0.1.0".into()), Some("0.3.0".into())));
        v["stopped"] = json!([{"id": "a-tool", "reason": "Gone."}]);
        assert_eq!(show(&v), (None, None));
    }

    #[test]
    fn stops_reach_a_linked_add_on_by_repository_or_id() {
        let mut v = list();
        v["stopped"] = json!([{"repository": "Bad/Repo", "versions": [], "reason": "It\u{202e} steals."},
                              {"id": "other", "versions": ["1.0"], "reason": "Old."}]);
        let c = parse(&v).unwrap();
        let repo = Repo::new("bad", "repo").unwrap();
        let one = Version([1, 0, 0]);
        assert_eq!(c.stopped("x", Some(&repo), one), Some("It steals."));
        assert_eq!(c.stopped("x", None, one), None);
        assert_eq!(c.stopped("other", None, one), Some("Old."));
        assert_eq!(c.stopped("other", None, Version([1, 1, 0])), None);
        // Written another way it still counts, or the list isn't taken.
        v["stopped"] = json!([{"repository": "Bad/Repo/", "reason": "It steals."}]);
        let c = parse(&v).unwrap();
        assert_eq!(c.stopped("x", Some(&repo), one), Some("It steals."));
        for bad in [
            json!({"id": "other ", "reason": "x"}),
            json!({"id": "Other", "reason": "x"}),
            json!({"id": "gh-a.b", "reason": "x"}),
            json!({"repository": "a", "reason": "x"}),
            json!({"repository": "a/b/c", "reason": "x"}),
        ] {
            v["stopped"] = json!([bad]);
            assert!(parse(&v).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bad_list_is_refused() {
        assert!(parse(&list()).is_ok());
        type Edit = fn(&mut Value);
        let bad: [(&str, Edit); 12] = [
            ("format", |v| v["format"] = "x".into()),
            ("newer", |v| v["list"] = 2.into()),
            ("id twice", |v| {
                let e = v["addons"][0].clone();
                v["addons"].as_array_mut().unwrap().push(e)
            }),
            ("name twice", |v| {
                let mut e = v["addons"][0].clone();
                e["id"] = "b".into();
                e["name"] = "a-TOOL".into();
                v["addons"].as_array_mut().unwrap().push(e)
            }),
            ("reserved id", |v| v["addons"][0]["id"] = "gh-x".into()),
            ("version twice", |v| {
                let e = v["addons"][0]["versions"][0].clone();
                v["addons"][0]["versions"][1] = e
            }),
            ("another site", |v| {
                v["addons"][0]["versions"][0]["package"] = "https://evil.com/a.zip".into()
            }),
            ("http", |v| {
                v["addons"][0]["versions"][0]["package"] = "http://github.com/a.zip".into()
            }),
            ("a file outside", |v| {
                v["addons"][0]["versions"][0]["package"] = "../a.zip".into()
            }),
            ("short hash", |v| {
                v["addons"][0]["versions"][0]["sha256"] = "abc".into()
            }),
            ("no size", |v| {
                v["addons"][0]["versions"][0]["size"] = 0.into()
            }),
            ("a stop of nothing", |v| {
                v["stopped"] = json!([{"reason": "?"}])
            }),
        ];
        for (what, edit) in bad {
            let mut v = list();
            edit(&mut v);
            assert!(parse(&v).is_err(), "{what}");
        }
    }
}
