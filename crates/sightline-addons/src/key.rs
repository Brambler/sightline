//! What an install is filed under, so that an add-on from one place can
//! never take the place of one from another.

use std::fmt;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, Serialize};

use crate::text;

const GITHUB: &str = "gh-";
const LOCAL: &str = "local-";

/// A listed add-on's id, `gh-<owner>.<repository>`, or `local-<id>`. An id
/// has no dot and starts with neither prefix; a GitHub owner has no dot. So
/// two different sources never share a key.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Key(String);

/// An add-on's own id: `example-renderer`.
pub fn check_addon_id(id: &str) -> Result<()> {
    text::check_id("the add-on's id", id)?;
    ensure!(
        !id.starts_with(GITHUB) && !id.starts_with(LOCAL),
        "an add-on's id can't start with {GITHUB} or {LOCAL}"
    );
    Ok(())
}

impl Key {
    pub fn listed(id: &str) -> Result<Key> {
        check_addon_id(id)?;
        Ok(Key(id.to_owned()))
    }

    pub fn github(repo: &Repo) -> Key {
        Key(format!("{GITHUB}{}.{}", repo.owner, repo.name).to_lowercase())
    }

    pub fn local(id: &str) -> Result<Key> {
        check_addon_id(id)?;
        Ok(Key(format!("{LOCAL}{id}")))
    }

    /// A folder's name back into a key; `None` for anything else.
    pub fn from_folder(name: &str) -> Option<Key> {
        if let Some(rest) = name.strip_prefix(GITHUB) {
            let (owner, repo) = rest.split_once('.')?;
            let key = Key::github(&Repo::new(owner, repo).ok()?);
            return (key.0 == name).then_some(key);
        }
        if let Some(id) = name.strip_prefix(LOCAL) {
            return Key::local(id).ok();
        }
        Key::listed(name).ok()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_local(&self) -> bool {
        self.0.starts_with(LOCAL)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Key::from_folder(&s).ok_or_else(|| serde::de::Error::custom("not an add-on's key"))
    }
}

/// A GitHub repository, written as the player gave it. GitHub ignores case.
#[derive(Clone, Debug, Eq, Serialize, Deserialize)]
pub struct Repo {
    pub owner: String,
    pub name: String,
}

impl Repo {
    pub fn new(owner: &str, name: &str) -> Result<Repo> {
        let owner_ok = (1..=39).contains(&owner.len())
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !owner.starts_with('-');
        let name_ok = (1..=60).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && !name.ends_with('.')
            && name != "..";
        ensure!(
            owner_ok && name_ok,
            "that isn't a GitHub repository's address"
        );
        Ok(Repo {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    /// `https://github.com/<owner>/<repository>`, nothing else.
    pub fn from_link(link: &str) -> Result<Repo> {
        let rest = link.trim().strip_prefix("https://github.com/");
        let parts = rest
            .map(|r| r.strip_suffix('/').unwrap_or(r))
            .and_then(|r| r.split_once('/'));
        let (owner, name) =
            parts.context("Paste a link like https://github.com/owner/repository.")?;
        Repo::new(owner, name).context("Paste a link like https://github.com/owner/repository.")
    }

    /// The repository a linked add-on's key names, in lower case.
    pub fn from_key(key: &Key) -> Option<Repo> {
        let (owner, name) = key.0.strip_prefix(GITHUB)?.split_once('.')?;
        Repo::new(owner, name).ok()
    }

    pub fn page(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.name)
    }
}

impl PartialEq for Repo {
    fn eq(&self, other: &Repo) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

impl fmt::Display for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_from_different_places_never_meet() {
        let a = Key::github(&Repo::new("a-b", "c").unwrap());
        let b = Key::github(&Repo::new("a", "b-c").unwrap());
        assert_ne!(a, b);
        assert_eq!(
            a,
            Key::github(&Repo::new("A-B", "C").unwrap()),
            "GitHub ignores case"
        );
        for (owner, name) in [("Some-One", "my.add_on"), ("a", "b")] {
            let r = Repo::new(owner, name).unwrap();
            assert!(Repo::from_key(&Key::github(&r)) == Some(r));
        }
        assert_eq!(Repo::from_key(&Key::listed("render-x").unwrap()), None);
        for id in [
            "gh-a", "local-a", "a.b", "A", "", "con", "nul", "-a", "../x", "a/b",
        ] {
            assert!(Key::listed(id).is_err(), "{id}");
        }
        for k in [
            a,
            b,
            Key::listed("render-x").unwrap(),
            Key::local("render-x").unwrap(),
        ] {
            assert_eq!(Key::from_folder(k.as_str()), Some(k.clone()));
        }
        for bad in [
            ".work",
            "gh-a",
            "gh-.x",
            "gh-A.b",
            "gh-a.b.",
            "gh-a.b/c",
            "local-gh-a.b",
            "x y",
        ] {
            assert_eq!(Key::from_folder(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_repository_link_is_taken() {
        let r = Repo::from_link(" https://github.com/Some-One/my.add_on/ ").unwrap();
        assert_eq!(r.to_string(), "Some-One/my.add_on");
        for bad in [
            "",
            "github.com/a/b",
            "http://github.com/a/b",
            "https://github.com/a",
            "https://github.com/a/b/c",
            "https://github.com/a/b?x=1",
            "https://github.com/a/b#x",
            "https://github.com.evil.com/a/b",
            "https://github.com@evil.com/a/b",
            "https://evil.com/https://github.com/a/b",
            "https://github.com/../b",
            "https://github.com/a/..",
            "https://github.com//b",
            "https://www.github.com/a/b",
            "https://github.com/a/b\\c",
            "https://github.com/a/b/releases/tag/v1",
        ] {
            assert!(Repo::from_link(bad).is_err(), "{bad}");
        }
    }
}
