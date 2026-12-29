//! An add-on by its GitHub link: the repository's latest release, with
//! exactly one `*.sightline-addon.zip` that GitHub gives a SHA-256 for.
//!
//! The hash proves that the download is what that GitHub account put there,
//! nothing more, so such an add-on is always marked "Not reviewed".
//!
//! An address can pass to somebody else: when an account is renamed or
//! deleted, its old name is free again. GitHub's number for the repository
//! can't, so an update is only taken from the repository with the number the
//! add-on came from ([`crate::install::Addons::same_repository`]).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::fetch::{Place, Web};
use crate::key::Repo;
use crate::text::clean_lines;
use crate::version::Version;

/// How a package's file name ends.
pub const PACKAGE: &str = ".sightline-addon.zip";
const MAX_JSON: u64 = 4 * 1024 * 1024;

/// A repository's latest release.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    pub repo: Repo,
    /// GitHub's number for the repository.
    pub number: u64,
    pub version: Version,
    pub place: Place,
    pub size: u64,
    pub sha256: String,
    pub notes: String,
}

/// The parts of [GitHub's release](https://docs.github.com/en/rest/releases/releases#get-the-latest-release)
/// that are used.
#[derive(Deserialize)]
struct Api {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

/// The parts of [GitHub's repository](https://docs.github.com/en/rest/repos/repos#get-a-repository)
/// that are used. A release says nothing about its repository's number.
#[derive(Deserialize)]
struct About {
    id: u64,
    full_name: String,
}

const API: &str = "https://api.github.com/repos/";
const LATEST: &str = "/releases/latest";

pub fn latest(web: &dyn Web, repo: &Repo) -> Result<Linked> {
    let ask = |what: &str| web.text(&format!("{API}{repo}{what}"), MAX_JSON);
    let about = ask("")?.with_context(|| format!("GitHub has no {repo}, or it is private."))?;
    let number = number(repo, &about)?;
    match ask(LATEST)? {
        Some(json) => parse(repo, number, &json),
        None => bail!("GitHub has no release at {repo}: not found, or private."),
    }
}

/// The repository's number, from GitHub's answer about it.
fn number(repo: &Repo, json: &str) -> Result<u64> {
    let about: About = serde_json::from_str(json).context("reading GitHub's answer")?;
    ensure!(
        about.full_name.eq_ignore_ascii_case(&repo.to_string()),
        "{repo} has moved to another address on GitHub. Add it from there."
    );
    Ok(about.id)
}

/// `repo` is the one the player gave. GitHub answers for a repository that
/// was renamed or handed to someone else under its new name; that counts as
/// another add-on, so it is refused here.
fn parse(repo: &Repo, number: u64, json: &str) -> Result<Linked> {
    let api: Api = serde_json::from_str(json).context("reading GitHub's answer")?;
    let ours = |url: &str| {
        let page = format!("{}/releases/", repo.page());
        url.get(..page.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(&page))
    };
    ensure!(
        ours(&api.html_url),
        "{repo} has moved to another address on GitHub. Add it from there."
    );
    ensure!(
        !api.draft && !api.prerelease,
        "{repo}'s latest release isn't finished."
    );
    let version = Version::from_tag(&api.tag_name)
        .with_context(|| format!("{repo}'s latest release has no version like 0.2.1 as its tag"))?;
    let mut packages = api.assets.iter().filter(|a| a.name.ends_with(PACKAGE));
    let Some(a) = packages.next() else {
        bail!("{repo} has no Sightline add-on in its latest release.");
    };
    ensure!(
        packages.next().is_none(),
        "{repo}'s latest release has more than one add-on in it."
    );
    ensure!(
        ours(&a.browser_download_url),
        "{repo}'s package isn't in its own releases."
    );
    let sha = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:"));
    let sha256 = sha.with_context(|| {
        format!("GitHub gives no SHA-256 for {repo}'s package, so it can't be checked.")
    })?;
    ensure!(
        a.size > 0 && a.size <= crate::unpack::MAX_PACKAGE,
        "{repo}'s package is too big."
    );
    Ok(Linked {
        repo: repo.clone(),
        number,
        version,
        place: Place::Web(a.browser_download_url.clone()),
        size: a.size,
        sha256: crate::fetch::check_sha256(sha256)?,
        notes: clean_lines(api.body.as_deref().unwrap_or(""), 4000),
    })
}

/// A folder that plays GitHub: `<folder>\<owner>\<repository>\latest.json`
/// and the release's files beside it, and what GitHub says about the
/// repository in `repository.json` (without one its number is 1). For trying
/// an add-on out before it is published, and for tests.
pub struct StandIn(pub PathBuf);

impl StandIn {
    fn file(&self, repo: &str, name: &str) -> Result<PathBuf> {
        let path = format!("{repo}/{name}");
        crate::text::check_path(&path)?;
        Ok(self.0.join(path))
    }
}

impl Web for StandIn {
    fn text(&self, url: &str, max: u64) -> Result<Option<String>> {
        let what = url
            .strip_prefix(API)
            .context("the stand-in for GitHub only knows repositories")?;
        let (repo, name) = match what.strip_suffix(LATEST) {
            Some(repo) => (repo, "latest.json"),
            None => (what, "repository.json"),
        };
        let file = self.file(repo, name)?;
        if !file.is_file() {
            let there = name == "repository.json" && file.parent().is_some_and(Path::is_dir);
            return Ok(there.then(|| format!(r#"{{"id": 1, "full_name": "{repo}"}}"#)));
        }
        let mut text = String::new();
        fs::File::open(file)?.take(max).read_to_string(&mut text)?;
        Ok(Some(text))
    }

    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>> {
        let rest = url
            .strip_prefix("https://github.com/")
            .context("not a GitHub address")?;
        let (repo, tail) = rest
            .split_once("/releases/download/")
            .context("not a release's file")?;
        let (_tag, name) = tail.split_once('/').context("not a release's file")?;
        let file = self.file(repo, name)?;
        Ok(Box::new(
            fs::File::open(&file).with_context(|| format!("opening {}", file.display()))?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn release() -> Value {
        json!({"tag_name": "v0.2.0", "html_url": "https://github.com/Some/tool/releases/tag/v0.2.0",
            "body": "New\u{202e} things", "assets": [
                {"name": "source.zip", "size": 5, "browser_download_url": "https://github.com/Some/tool/releases/download/v0.2.0/source.zip"},
                {"name": "tool.sightline-addon.zip", "size": 10, "digest": format!("sha256:{}", "AB".repeat(32)),
                 "browser_download_url": "https://github.com/Some/tool/releases/download/v0.2.0/tool.sightline-addon.zip"}]})
    }

    #[test]
    fn a_release_with_one_checked_package_is_taken() {
        let repo = Repo::new("some", "tool").unwrap();
        let l = parse(&repo, 7, &release().to_string()).unwrap();
        assert_eq!((l.version, l.size, l.number), (Version([0, 2, 0]), 10, 7));
        assert_eq!(l.sha256, "ab".repeat(32));
        assert_eq!(l.notes, "New things");

        type Edit = fn(&mut Value);
        let bad: [(&str, Edit); 9] = [
            ("moved", |v| {
                v["html_url"] = "https://github.com/other/tool/releases/tag/v0.2.0".into()
            }),
            ("a longer name", |v| {
                v["html_url"] = "https://github.com/some/tool2/releases/tag/v0.2.0".into()
            }),
            ("draft", |v| v["draft"] = true.into()),
            ("pre-release", |v| v["prerelease"] = true.into()),
            ("tag", |v| v["tag_name"] = "latest".into()),
            ("no digest", |v| v["assets"][1]["digest"] = Value::Null),
            ("another digest", |v| {
                v["assets"][1]["digest"] = "md5:00".into()
            }),
            ("elsewhere", |v| {
                v["assets"][1]["browser_download_url"] = "https://evil.com/x.zip".into()
            }),
            ("two", |v| {
                v["assets"][0]["name"] = "b.sightline-addon.zip".into()
            }),
        ];
        for (what, edit) in bad {
            let mut v = release();
            edit(&mut v);
            assert!(parse(&repo, 7, &v.to_string()).is_err(), "{what}");
        }
        let mut none = release();
        none["assets"] = json!([]);
        assert!(parse(&repo, 7, &none.to_string()).is_err());
    }

    #[test]
    fn a_repository_under_another_name_isnt_the_one_that_was_asked_for() {
        let repo = Repo::new("some", "tool").unwrap();
        let says = |v: Value| number(&repo, &v.to_string());
        assert_eq!(
            says(json!({"id": 12, "full_name": "Some/Tool"})).unwrap(),
            12
        );
        for bad in [
            json!({"id": 12, "full_name": "other/tool"}),
            json!({"full_name": "some/tool"}),
            json!({"id": "12", "full_name": "some/tool"}),
        ] {
            assert!(says(bad.clone()).is_err(), "{bad}");
        }
    }
}
