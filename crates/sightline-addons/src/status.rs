//! One status and one button per add-on, worked out from what is installed
//! and what the list has. No I/O.

use crate::catalog::{Catalog, Entry, Release};
use crate::install::{Found, Installed, Origin, Problem};
use crate::key::Key;
use crate::manifest::{Fit, Sockets};
use crate::version::Version;

/// One add-on on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub key: Key,
    pub name: String,
    pub about: String,
    pub by: By,
    pub version: Option<Version>,
    /// Bytes of the download, or of what is installed.
    pub size: Option<u64>,
    pub status: Status,
    pub installed: bool,
}

/// Who it is from, as far as Sightline knows.
#[derive(Clone, Debug, PartialEq)]
pub enum By {
    /// On the approved list.
    Listed(String),
    /// A GitHub repository, not reviewed. What its manifest claims as the
    /// publisher isn't shown.
    Github(String),
    /// A folder on this PC.
    Local,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Not installed; this version can be.
    Available(Version),
    /// Not installed, and no version fits: a newer Sightline is needed.
    NeedsSightline(Option<String>),
    /// Not installed, and no version was made for this Sightline yet.
    Waiting,
    /// Installed and on.
    Ready,
    Off,
    /// Works, and there is a newer one.
    Update(Version),
    /// Doesn't work with this Sightline; this version does.
    UpdateNeeded(Version),
    /// Its files changed. True: it can be installed again from here.
    Changed(bool),
    /// Must not run. A version that may, if there is one.
    Stopped(String, Option<Version>),
}

/// The one button of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Install,
    Update,
    Repair,
    TurnOn,
    Remove,
}

impl Button {
    pub fn label(self) -> &'static str {
        match self {
            Button::Install => "Install",
            Button::Update => "Update",
            Button::Repair => "Repair",
            Button::TurnOn => "Turn on",
            Button::Remove => "Remove",
        }
    }
}

impl Line {
    /// Its status, for the page.
    pub fn words(&self) -> String {
        self.status.words()
    }

    pub fn button(&self) -> Option<Button> {
        // A stopped add-on that isn't installed has nothing to remove.
        self.status
            .button()
            .filter(|b| self.installed || *b == Button::Install)
    }
}

impl Status {
    pub fn words(&self) -> String {
        match self {
            Status::Available(_) => String::new(),
            Status::NeedsSightline(Some(v)) => format!("Needs Sightline {v} or newer"),
            Status::NeedsSightline(None) => "Needs a newer Sightline".into(),
            Status::Waiting => "Waiting for its publisher to update it".into(),
            Status::Ready => "Ready".into(),
            Status::Off => "Off".into(),
            Status::Update(v) => format!("Version {v} is out"),
            Status::UpdateNeeded(_) => "Update to keep using it".into(),
            Status::Changed(_) => "Its files have changed, so it doesn't start".into(),
            Status::Stopped(why, _) => format!("Stopped: {why}"),
        }
    }

    pub fn button(&self) -> Option<Button> {
        match self {
            Status::Available(_) => Some(Button::Install),
            Status::Off => Some(Button::TurnOn),
            Status::Update(_) | Status::UpdateNeeded(_) | Status::Stopped(_, Some(_)) => {
                Some(Button::Update)
            }
            Status::Changed(true) => Some(Button::Repair),
            Status::Changed(false) | Status::Stopped(_, None) => Some(Button::Remove),
            Status::NeedsSightline(_) | Status::Waiting | Status::Ready => None,
        }
    }
}

/// The newest version of a linked add-on, once its repository was asked.
pub type Newer<'a> = &'a dyn Fn(&Key) -> Option<Version>;

/// Every row: the list in its order, then the linked add-ons, then local
/// copies.
pub fn lines(
    catalog: Option<&Catalog>,
    found: &[Found],
    sockets: &Sockets,
    newer: Newer,
) -> Vec<Line> {
    let mut out = Vec::new();
    let of = |key: &Key| found.iter().find(|f| f.key == *key);
    for e in catalog.map_or(&[][..], |c| &c.addons) {
        let Ok(key) = Key::listed(&e.id) else {
            continue;
        };
        match of(&key) {
            Some(f) => out.push(installed(f, catalog, sockets, newer)),
            None => out.push(offered(key, e, catalog, sockets)),
        }
    }
    let rest = found
        .iter()
        .filter(|f| !out.iter().any(|l: &Line| l.key == f.key));
    let rest: Vec<_> = rest
        .map(|f| installed(f, catalog, sockets, newer))
        .collect();
    out.extend(rest);
    out
}

fn offered(key: Key, e: &Entry, catalog: Option<&Catalog>, sockets: &Sockets) -> Line {
    let pick = catalog.map(|c| c.pick(e, sockets)).unwrap_or_default();
    let stopped = || {
        let newest = e.versions.iter().map(|r| r.version).max()?;
        catalog?.stopped(&e.id, None, newest)
    };
    let status = match (pick.best, pick.ahead) {
        (Some(r), _) => Status::Available(r.version),
        (None, Some(r)) => Status::NeedsSightline(r.sightline.clone()),
        (None, None) => match stopped() {
            // Nothing to remove, so no button: only the words.
            Some(why) => Status::Stopped(why.to_owned(), None),
            None => Status::Waiting,
        },
    };
    Line {
        key,
        name: e.name.clone(),
        about: e.about.clone(),
        by: By::Listed(e.publisher.clone()),
        version: pick.best.map(|r| r.version),
        size: pick.best.map(|r| r.size),
        status,
        installed: false,
    }
}

fn installed(f: &Found, catalog: Option<&Catalog>, sockets: &Sockets, newer: Newer) -> Line {
    // Only a listed add-on takes anything from the list's entry.
    let entry = catalog.and_then(|c| c.entry(f.key.as_str()));
    let pick = match (catalog, entry) {
        (Some(c), Some(e)) => c.pick(e, sockets),
        _ => Default::default(),
    };
    let linked = newer(&f.key);
    let best = pick.best.map(|r| r.version).or(linked);
    match &f.installed {
        Ok(i) => Line {
            key: f.key.clone(),
            name: i.manifest.name.clone(),
            about: i.manifest.about.clone(),
            by: by(&i.origin, Some(&i.manifest.publisher)),
            version: Some(i.manifest.version),
            size: (i.size > 0).then_some(i.size),
            status: of_installed(i, f.state.on, catalog, sockets, best, pick.ahead),
            installed: true,
        },
        Err(p) => {
            let (id, name, version, origin): (_, _, _, &Origin) = match p {
                Problem::Missing => (None, f.key.to_string(), None, &Origin::Local),
                Problem::Changed {
                    id,
                    name,
                    version,
                    origin,
                    ..
                } => (id.as_deref(), name.clone(), *version, origin),
            };
            let repo = match origin {
                Origin::Github(r) => Some(r),
                _ => None,
            };
            // A listed one's key is its id. Without a version only a stop of
            // every version counts.
            let id = id.unwrap_or(if repo.is_some() { "" } else { f.key.as_str() });
            let stopped =
                catalog.and_then(|c| c.stopped(id, repo, version.unwrap_or(Version([0; 3]))));
            Line {
                key: f.key.clone(),
                name,
                about: entry.map(|e| e.about.clone()).unwrap_or_default(),
                by: by(origin, entry.map(|e| e.publisher.as_str())),
                version,
                size: None,
                status: match stopped {
                    Some(why) => {
                        Status::Stopped(why.to_owned(), best.filter(|b| Some(*b) != version))
                    }
                    None => Status::Changed(best.is_some() || repo.is_some()),
                },
                installed: true,
            }
        }
    }
}

fn by(origin: &Origin, publisher: Option<&str>) -> By {
    match origin {
        Origin::List => By::Listed(publisher.unwrap_or_default().to_owned()),
        Origin::Github(r) => By::Github(r.to_string()),
        Origin::Local => By::Local,
    }
}

fn of_installed(
    i: &Installed,
    on: bool,
    catalog: Option<&Catalog>,
    sockets: &Sockets,
    best: Option<Version>,
    ahead: Option<&Release>,
) -> Status {
    let v = i.manifest.version;
    if let Some(why) = catalog.and_then(|c| c.stopped(&i.manifest.id, i.repo(), v)) {
        return Status::Stopped(why.to_owned(), best.filter(|b| *b != v));
    }
    let best = best.filter(|b| *b > v);
    match sockets.fits(&i.manifest) {
        Fit::Fits => match best {
            Some(b) => Status::Update(b),
            None if on => Status::Ready,
            None => Status::Off,
        },
        Fit::AddonTooOld => match (best, ahead) {
            (Some(b), _) => Status::UpdateNeeded(b),
            (None, Some(a)) => Status::NeedsSightline(a.sightline.clone()),
            (None, None) => Status::Waiting,
        },
        Fit::SightlineTooOld => Status::NeedsSightline(ahead.and_then(|a| a.sightline.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::State;
    use crate::key::Repo;
    use crate::manifest::Manifest;
    use crate::testing::manifest;
    use serde_json::json;
    use std::path::Path;

    const S: Sockets = Sockets(&[("setup", &[2])]);

    fn catalog(versions: &[(&str, u32)], stopped: serde_json::Value) -> Catalog {
        let vs: Vec<_> = versions
            .iter()
            .map(|(v, setup)| {
                json!({"version": v, "package": "a.zip", "size": 7, "sha256": "a".repeat(64),
                       "uses": {"setup": setup}, "sightline": "9.9"})
            })
            .collect();
        let c = json!({"format": "sightline-addon-list", "list": 1, "serial": 1, "stopped": stopped,
            "addons": [{"id": "tool", "name": "Tool", "publisher": "Someone", "about": "It.", "versions": vs}]});
        Catalog::parse(c.to_string().as_bytes(), Path::new("")).unwrap()
    }

    fn found(version: &str, setup: u32, on: bool, origin: Origin) -> Found {
        let mut m = manifest("tool", version);
        m["uses"]["setup"] = setup.into();
        let key = match &origin {
            Origin::Github(r) => Key::github(r),
            _ => Key::listed("tool").unwrap(),
        };
        Found {
            key: key.clone(),
            state: State {
                on,
                ..State::default()
            },
            installed: Ok(Installed {
                key,
                dir: "x".into(),
                origin,
                stamp: String::new(),
                manifest: Manifest::parse(m.to_string().as_bytes()).unwrap(),
                size: 5,
                program_sha256: String::new(),
                program_size: 0,
            }),
        }
    }

    fn status(c: &Catalog, f: &[Found]) -> Status {
        lines(Some(c), f, &S, &|_| None)[0].status.clone()
    }

    #[test]
    fn every_version_mismatch_has_its_status() {
        let v = |s| Version::parse(s).unwrap();
        let none = json!([]);
        let c = |vs: &[(&str, u32)]| catalog(vs, none.clone());
        let have = |n, setup| [found(n, setup, true, Origin::List)];
        // Not installed.
        assert_eq!(
            status(&c(&[("1.0", 2), ("1.1", 3)]), &[]),
            Status::Available(v("1.0"))
        );
        assert_eq!(
            status(&c(&[("1.1", 3)]), &[]),
            Status::NeedsSightline(Some("9.9".into()))
        );
        assert_eq!(status(&c(&[("1.1", 1)]), &[]), Status::Waiting);
        // Installed and fitting.
        assert_eq!(status(&c(&[("1.0", 2)]), &have("1.0", 2)), Status::Ready);
        assert_eq!(
            status(&c(&[("1.0", 2)]), &[found("1.0", 2, false, Origin::List)]),
            Status::Off
        );
        assert_eq!(
            status(&c(&[("1.1", 2)]), &have("1.0", 2)),
            Status::Update(v("1.1"))
        );
        assert_eq!(
            status(&c(&[("0.9", 2)]), &have("1.0", 2)),
            Status::Ready,
            "never back"
        );
        // Sightline moved on.
        assert_eq!(
            status(&c(&[("1.1", 2)]), &have("1.0", 1)),
            Status::UpdateNeeded(v("1.1"))
        );
        assert_eq!(status(&c(&[("1.0", 1)]), &have("1.0", 1)), Status::Waiting);
        // Sightline is behind.
        assert_eq!(
            status(&c(&[("1.0", 3)]), &have("1.0", 3)),
            Status::NeedsSightline(Some("9.9".into()))
        );
        assert_eq!(Status::Ready.button(), None);
    }

    #[test]
    fn a_stopped_version_offers_another_or_removal() {
        let stop = json!([{"id": "tool", "versions": ["1.1"], "reason": "It lost files."}]);
        let have = [found("1.1", 2, true, Origin::List)];
        let s = status(&catalog(&[("1.0", 2), ("1.1", 2)], stop.clone()), &have);
        assert_eq!(
            s,
            Status::Stopped("It lost files.".into(), Version::parse("1.0"))
        );
        assert_eq!(s.button(), Some(Button::Update));
        let s = status(&catalog(&[("1.1", 2)], stop), &have);
        assert_eq!(s.button(), Some(Button::Remove));
    }

    #[test]
    fn a_linked_add_on_never_looks_listed() {
        let repo = Repo::new("Else", "tool").unwrap();
        let c = catalog(&[("9.0", 2)], json!([]));
        let f = [found("1.0", 2, true, Origin::Github(repo))];
        let all = lines(Some(&c), &f, &S, &|_| None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].by, By::Listed("Someone".into()));
        assert!(
            !all[0].installed,
            "the listed one isn't taken for installed"
        );
        assert_eq!(all[1].by, By::Github("Else/tool".into()));
        assert_eq!(
            all[1].status,
            Status::Ready,
            "the list's 9.0 isn't its update"
        );
        let newer = lines(Some(&c), &f, &S, &|_| Version::parse("1.2"));
        assert_eq!(
            newer[1].status,
            Status::Update(Version::parse("1.2").unwrap())
        );
    }

    #[test]
    fn a_changed_install_is_repaired_or_removed() {
        let broken = |origin| Found {
            key: Key::listed("tool").unwrap(),
            state: State::default(),
            installed: Err(Problem::Changed {
                id: Some("tool".into()),
                name: "Tool".into(),
                version: Version::parse("1.0"),
                origin: Box::new(origin),
                why: "x".into(),
                for_now: false,
                stamp: String::new(),
            }),
        };
        let c = catalog(&[("1.0", 2)], json!([]));
        assert_eq!(
            status(&c, &[broken(Origin::List)]).button(),
            Some(Button::Repair)
        );
        let l = lines(None, &[broken(Origin::List)], &S, &|_| None);
        assert_eq!(l[0].status.button(), Some(Button::Remove));
        // A linked one stays marked, and a stop by its id still finds it.
        let mut f = broken(Origin::Github(Repo::new("a", "b").unwrap()));
        f.key = Key::github(&Repo::new("a", "b").unwrap());
        let c = catalog(&[], json!([]));
        let l = lines(Some(&c), &[f.clone()], &S, &|_| None);
        assert_eq!(l[1].by, By::Github("a/b".into()));
        assert_eq!(l[1].status.button(), Some(Button::Repair));
        let c = catalog(&[], json!([{"id": "tool", "reason": "Bad."}]));
        let l = lines(Some(&c), &[f], &S, &|_| None);
        assert_eq!(l[1].status, Status::Stopped("Bad.".into(), None));
    }
}
