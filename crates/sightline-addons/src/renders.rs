//! What lies in the render folders: past renders and their versions, which
//! of their files Sightline opens or shows, and which folders were made here.
//!
//! **A render folder can come from somebody else**, whichever add-on is
//! installed. So nothing in it is trusted because the add-on is: everything
//! has a limit, no link is followed, and going on with a folder that wasn't
//! made here asks first ([`Known::trust`]), because an add-on may run code
//! that lies in it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::fetch::hash_file;
use crate::install::random_id;
use crate::key::Key;
use crate::manifest::Manifest;
use crate::read::{self, Cant, Stamp};
use crate::render::{MAX_JSON, PROGRESS, RECEIPT, Receipt, version_dir, version_ok};
use crate::store::{Kept, Stored};
use crate::text::clean;

/// The newest folders that are listed.
pub const MAX_RENDERS: usize = 2000;
/// The newest versions of each.
pub const MAX_VERSIONS: usize = 500;
/// Entries of a folder that are looked at.
const MAX_ENTRIES: usize = 20_000;
const MAX_SHOT: u64 = 16 * 1024 * 1024;
const MAX_PICTURE: u64 = 64 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 40_000_000;

/// One render folder: a shot and what was made of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Render {
    pub folder: PathBuf,
    /// The path's or shot's name.
    pub name: String,
    pub map: String,
    pub seconds: f64,
    /// Newest first.
    pub versions: Vec<Version>,
    /// Versions that aren't listed.
    pub more: usize,
    changed: SystemTime,
}

/// What a shot with this name is called in a [`Listing`].
pub fn shown_name(name: &str) -> String {
    clean(name, 60)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    /// Its folder's name, `003-night`.
    pub id: String,
    /// What it holds, or why that can't be read.
    pub receipt: Result<Receipt, String>,
}

impl Version {
    /// The number its name begins with; 0 without one.
    pub fn number(&self) -> u32 {
        number(&self.id)
    }
}

fn number(id: &str) -> u32 {
    let end = id.find(|c: char| !c.is_ascii_digit()).unwrap_or(id.len());
    id[..end].parse().unwrap_or(0)
}

/// What was found under one folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// The one worked on last first.
    pub renders: Vec<Render>,
    /// Older ones that aren't listed.
    pub more: usize,
    /// Folders with a shot that can't be read.
    pub unreadable: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Shot {
    name: String,
    map: String,
    seconds: f64,
}

/// Lists past renders, and remembers what it read: the list is looked at
/// again every few seconds, but a file is read again only when its size or
/// time changed.
#[derive(Debug, Default)]
pub struct Shelf {
    shots: BTreeMap<PathBuf, (Stamp, Result<Shot, String>)>,
    receipts: BTreeMap<PathBuf, (Stamp, Result<Receipt, String>)>,
}

/// Read `file` with `f`, unless `seen` holds it as it is now. What is only
/// busy keeps what was read last.
fn again<T: Clone>(
    seen: &mut BTreeMap<PathBuf, (Stamp, Result<T, String>)>,
    kept: &mut BTreeMap<PathBuf, (Stamp, Result<T, String>)>,
    file: PathBuf,
    max: u64,
    f: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<Result<T, String>, Cant> {
    let before = seen.remove(&file);
    let now = match read::stamp(&file) {
        Err(Cant::Bad(why)) => return Ok(Err(why)),
        other => other,
    };
    let entry = match (now, before) {
        (Err(e), None) => return Err(e),
        (Err(Cant::Missing), _) => return Err(Cant::Missing),
        (Ok(s), Some(b)) if b.0 == s => b,
        (Err(_), Some(b)) => b,
        (Ok(s), b) => match (read::small(&file, max), b) {
            (Ok(bytes), _) => (s, f(&bytes).map_err(|e| clean(&format!("{e:#}"), 200))),
            (Err(Cant::Bad(why)), _) => (s, Err(why)),
            (Err(Cant::Busy(_)), Some(b)) => b,
            (Err(e), _) => return Err(e),
        },
    };
    let out = entry.1.clone();
    kept.insert(file, entry);
    Ok(out)
}

fn shot(bytes: &[u8]) -> Result<Shot> {
    #[derive(Deserialize)]
    struct Doc {
        format: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        map: String,
        time: Time,
    }
    #[derive(Deserialize)]
    struct Time {
        fps: f64,
        frames: f64,
    }
    let d: Doc = serde_json::from_slice(bytes)?;
    ensure!(d.format == "sightline-shot", "it isn't a shot");
    let seconds = d.time.frames / d.time.fps;
    Ok(Shot {
        name: shown_name(&d.name),
        map: clean(&d.map, 40),
        seconds: if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        },
    })
}

impl Shelf {
    /// The renders in `root`. A folder that isn't there has none. Reads
    /// files, so it belongs on a thread of its own.
    pub fn look(&mut self, root: &Path) -> Result<Listing, Cant> {
        let (dirs, _) = match read::entries(root, MAX_ENTRIES) {
            Err(Cant::Missing) => return Ok(Listing::default()),
            other => other?,
        };
        let mut found: Vec<(SystemTime, PathBuf)> = dirs
            .into_iter()
            .filter(|(_, m)| m.is_dir())
            .filter_map(|(name, m)| {
                let dir = root.join(name);
                read::below(&dir, "shot/shot.json").ok()?;
                let worked = read::stamp(&dir.join(PROGRESS)).map(|s| s.changed);
                let made = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((worked.unwrap_or(made), dir))
            })
            .collect();
        found.sort_by(|a, b| b.cmp(a));
        let mut out = Listing {
            more: found.len().saturating_sub(MAX_RENDERS),
            ..Listing::default()
        };
        found.truncate(MAX_RENDERS);
        let mut next = Shelf::default();
        for (changed, folder) in found {
            let file = folder.join("shot").join("shot.json");
            match again(&mut self.shots, &mut next.shots, file, MAX_SHOT, shot) {
                Ok(Ok(shot)) => {
                    let (versions, more) = self.versions(&mut next, &folder);
                    out.renders.push(Render {
                        folder,
                        name: shot.name,
                        map: shot.map,
                        seconds: shot.seconds,
                        versions,
                        more,
                        changed,
                    });
                }
                Ok(Err(_)) | Err(_) => out.unreadable += 1,
            }
        }
        *self = next;
        Ok(out)
    }

    fn versions(&mut self, next: &mut Shelf, folder: &Path) -> (Vec<Version>, usize) {
        let dir = folder.join("versions");
        let Ok((all, _)) = read::entries(&dir, MAX_ENTRIES) else {
            return (Vec::new(), 0);
        };
        let mut ids: Vec<String> = all
            .into_iter()
            .filter(|(name, m)| m.is_dir() && version_ok(name))
            .map(|(name, _)| name)
            .collect();
        ids.sort_by(|a, b| (number(b), b).cmp(&(number(a), a)));
        let more = ids.len().saturating_sub(MAX_VERSIONS);
        ids.truncate(MAX_VERSIONS);
        let versions = ids.into_iter().map(|id| {
            let file = dir.join(&id).join(RECEIPT);
            let seen = &mut self.receipts;
            let r = again(seen, &mut next.receipts, file, MAX_JSON, Receipt::parse);
            Version {
                receipt: r.unwrap_or_else(|e| Err(format!("its receipt: {}", e.why()))),
                id,
            }
        });
        (versions.collect(), more)
    }
}

/// Whether the add-on `m` can go on with a version and run its actions on it.
pub fn made_by(r: &Receipt, m: &Manifest) -> bool {
    r.producer.id == m.id
}

fn in_version(folder: &Path, version: &str, file: &str) -> Result<PathBuf> {
    version_dir(folder, version)
        .and_then(|dir| read::below(&dir, file))
        .map_err(|e| anyhow!("{} can't be opened: {}.", clean(file, 80), e.why()))
}

fn ends_with(file: &str, ends: &[&str]) -> bool {
    let end = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    end.is_some_and(|e| ends.contains(&e.as_str()))
}

/// The file of a version to hand to Windows to open: only a video or picture,
/// an ordinary file inside the version's folder. Ask at the click.
pub fn to_open(folder: &Path, version: &str, file: &str) -> Result<PathBuf> {
    ensure!(
        ends_with(file, &["mp4", "mov", "avi", "mkv", "webm", "png", "jpg"]),
        "{} isn't a video or picture, so Sightline doesn't open it.",
        clean(file, 80)
    );
    let path = in_version(folder, version, file)?;
    read::stamp(&path).map_err(|e| anyhow!("{} can't be opened: {}.", clean(file, 80), e.why()))?;
    for_explorer(path)
}

/// A folder of a render to hand to Windows Explorer, which opens a file with
/// its program: so it has to be a folder now.
pub fn dir_to_open(dir: &Path) -> Result<PathBuf> {
    ensure!(dir.is_dir(), "That folder isn't there any more.");
    for_explorer(dir.to_path_buf())
}

/// Windows Explorer takes a comma for the end of a path, wherever it is: of
/// `x.cmd,y` it would open `x.cmd`. With `=` in it, it opens another folder.
fn for_explorer(path: PathBuf) -> Result<PathBuf> {
    ensure!(
        !path.to_string_lossy().contains([',', '=']),
        "Windows can't open this from here, because there is a comma or a = in its path: {}",
        clean(&path.to_string_lossy(), 300)
    );
    Ok(path)
}

/// A PNG that is small enough to decode.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub png: Vec<u8>,
    pub size: [u32; 2],
}

/// The picture of a version, to be shown.
pub fn picture(folder: &Path, version: &str, file: &str) -> Result<Picture> {
    read_picture(&in_version(folder, version, file)?)
}

/// The newest frame a run names in `progress.json`, inside the render folder.
pub fn latest(folder: &Path, file: &str) -> Result<Picture> {
    let path = read::below(folder, file);
    read_picture(&path.map_err(|e| anyhow!("the newest frame: {}", e.why()))?)
}

fn read_picture(path: &Path) -> Result<Picture> {
    let name = path.to_string_lossy();
    ensure!(ends_with(&name, &["png"]), "only a PNG is shown");
    // The same bytes are checked and decoded.
    let png = read::small(path, MAX_PICTURE).map_err(|e| anyhow!("{}", e.why()))?;
    let size = png_size(&png).context("it isn't a PNG")?;
    ensure!(
        size.iter().all(|s| (1..=MAX_SIDE).contains(s))
            && u64::from(size[0]) * u64::from(size[1]) <= MAX_PIXELS,
        "it is {} x {} pixels, which is too big",
        size[0],
        size[1]
    );
    Ok(Picture { png, size })
}

/// Width and height from the first chunk, `IHDR`
/// (<https://www.w3.org/TR/png-3/#11IHDR>).
fn png_size(png: &[u8]) -> Option<[u32; 2]> {
    let head = png.strip_prefix(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR")?;
    let of = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    Some([of(0)?, of(4)?])
}

/// The file with the random id in a render folder Sightline made.
pub const ID_FILE: &str = "sightline.id";
/// Folders that are remembered, the newest.
const MAX_MADE: usize = 5000;
/// Folders from elsewhere the player said yes to, the newest.
const MAX_MAY: usize = 200;
const KNOWN: u32 = 1;

/// `renders.json`: the render folders Sightline made, and those from
/// elsewhere that the player goes on with all the same. Kept in Sightline's
/// own data, never in a render folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Known {
    version: u32,
    made: Vec<Made>,
    may: Vec<May>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Made {
    folder: String,
    id: String,
    /// The add-on's key.
    key: String,
    /// The SHA-256 of the scenes Sightline saw being made, by version
    /// ([`crate::share`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    scenes: BTreeMap<String, String>,
}

/// What was in a folder when the player was asked about it. A yes holds for
/// that, at that place.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct May {
    folder: String,
    /// The SHA-256 of the three files of the shot.
    shot: Vec<String>,
    versions: BTreeSet<String>,
}

/// Whether going on with a render folder needs a question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trust {
    /// Made here with this add-on. Only such a folder takes a new render, and
    /// only from such a folder anything leaves this PC.
    MadeHere,
    /// From elsewhere, and the player said yes to it as it is.
    May,
    /// Ask first.
    Ask,
}

/// One folder has one place, however its path is written: Windows' own full
/// path, with links resolved and without regard to capitals.
fn place(folder: &Path) -> Result<String> {
    let full =
        fs::canonicalize(folder).with_context(|| format!("looking for {}", folder.display()))?;
    let full = full.to_str().context("the folder's path isn't text")?;
    Ok(full.to_lowercase())
}

const SHOT_FILES: [&str; 3] = ["shot.json", "camera.csv", "players.json"];

impl May {
    /// Take it when the question is put, not when it is answered.
    pub fn of(folder: &Path) -> Result<May> {
        let shot = SHOT_FILES.map(|f| {
            let file = read::below(folder, &format!("shot/{f}"))
                .map_err(|e| anyhow!("the shot's {f}: {}", e.why()))?;
            Ok(hash_file(&file)?.1)
        });
        Ok(May {
            folder: place(folder)?,
            shot: shot.into_iter().collect::<Result<_>>()?,
            versions: versions(folder)?,
        })
    }
}

/// The names of everything in `versions`, also of links and of what isn't
/// listed as a version: an add-on may look at more than Sightline does.
pub(crate) fn versions(folder: &Path) -> Result<BTreeSet<String>> {
    let dir = match read::below(folder, "versions") {
        Err(Cant::Missing) => return Ok(BTreeSet::new()),
        other => other.map_err(|e| anyhow!("the folder's versions: {}", e.why()))?,
    };
    let mut names = BTreeSet::new();
    for e in fs::read_dir(dir).context("the folder's versions")? {
        ensure!(
            names.len() < MAX_ENTRIES,
            "the folder has too many versions"
        );
        names.insert(e?.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

impl Known {
    /// Whether Sightline may go on with `folder` with the add-on `key`. What
    /// can't be read counts as from elsewhere.
    pub fn trust(&self, folder: &Path, key: &Key) -> Trust {
        let Ok(place) = place(folder) else {
            return Trust::Ask;
        };
        if self.made_here(folder, &place, key).is_some() {
            return Trust::MadeHere;
        }
        let Some(may) = self.may.iter().find(|m| m.folder == place) else {
            return Trust::Ask;
        };
        match May::of(folder) {
            // A version that was taken away is no reason to ask.
            Ok(now) if now.shot == may.shot && now.versions.is_subset(&may.versions) => Trust::May,
            _ => Trust::Ask,
        }
    }

    fn made_here(&self, folder: &Path, place: &str, key: &Key) -> Option<&Made> {
        let id = read::small(&folder.join(ID_FILE), 64).unwrap_or_default();
        self.made.iter().find(|m| {
            m.folder == place && m.key == key.as_str() && m.id.as_bytes() == id.as_slice()
        })
    }

    /// The sum of the scene of `version`, if Sightline saw it being made.
    pub fn scene(&self, folder: &Path, key: &Key, version: &str) -> Option<&str> {
        let made = self.made_here(folder, &place(folder).ok()?, key)?;
        made.scenes.get(version).map(String::as_str)
    }

    fn add_made(&mut self, made: Made) {
        self.made.retain(|m| m.folder != made.folder);
        self.may.retain(|m| m.folder != made.folder);
        self.made.push(made);
        let over = self.made.len().saturating_sub(MAX_MADE);
        self.made.drain(..over);
    }

    fn add_may(&mut self, may: May) {
        self.may.retain(|m| m.folder != may.folder);
        self.may.push(may);
        let over = self.may.len().saturating_sub(MAX_MAY);
        self.may.drain(..over);
    }
}

impl Kept for Known {
    const MAX: u64 = 16 * 1024 * 1024;

    fn parse(bytes: &[u8]) -> Result<Known> {
        let k: Known = serde_json::from_slice(bytes)?;
        ensure!(k.version == KNOWN, "it is from another Sightline");
        Ok(k)
    }

    fn write(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&Known {
            version: KNOWN,
            ..self.clone()
        })?)
    }
}

/// `renders.json`. A damaged one counts as empty: then every folder asks.
pub fn known(list: &Path) -> Result<Known> {
    match crate::store::read_soon(list) {
        Stored::Here(k) => Ok(k),
        Stored::Damaged(_) => Ok(Known::default()),
        Stored::Busy(why) => {
            bail!("The list of your renders can't be read just now: {why}")
        }
    }
}

/// Remember in `list` that Sightline made `folder` just now, for `key`. Call
/// it for a folder that is new: one that already has an id is refused.
pub fn remember_made(list: &Path, folder: &Path, key: &Key) -> Result<()> {
    let id = random_id()?;
    let mut file = fs::File::create_new(folder.join(ID_FILE))
        .with_context(|| format!("writing into {}", folder.display()))?;
    std::io::Write::write_all(&mut file, id.as_bytes())?;
    let made = Made {
        folder: place(folder)?,
        id,
        key: key.as_str().to_owned(),
        scenes: BTreeMap::new(),
    };
    crate::store::change(list, |k: &mut Known| k.add_made(made)).map(|_| ())
}

/// Note the sum of a version's scene, or take the note away.
pub(crate) fn note_scene(
    list: &Path,
    folder: &Path,
    version: &str,
    sum: Option<&str>,
) -> Result<()> {
    let place = place(folder)?;
    crate::store::change(list, |k: &mut Known| {
        for m in k.made.iter_mut().filter(|m| m.folder == place) {
            match sum {
                Some(sum) => m.scenes.insert(version.to_owned(), sum.to_owned()),
                None => m.scenes.remove(version),
            };
        }
    })
    .map(|_| ())
}

/// Remember the player's yes to a folder from elsewhere.
pub fn remember_yes(list: &Path, may: May) -> Result<()> {
    crate::store::change(list, |k: &mut Known| k.add_may(may)).map(|_| ())
}

/// Sightline's own run made `version` in a folder the player said yes to: it
/// is no reason to ask again.
pub fn remember_version(list: &Path, folder: &Path, version: &str) -> Result<()> {
    let place = place(folder)?;
    crate::store::change(list, |k: &mut Known| {
        for m in k.may.iter_mut().filter(|m| m.folder == place) {
            m.versions.insert(version.to_owned());
        }
    })
    .map(|_| ())
}

#[cfg(test)]
#[path = "renders_tests.rs"]
mod tests;
