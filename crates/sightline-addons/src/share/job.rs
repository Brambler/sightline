//! What a renderer packs for other computers, and what comes back from
//! them. Sightline believes neither: it opens every packed file itself, so
//! that nobody can change it any more, works out the sums from those open
//! files, and lets nothing leave this PC but a scene it has noted with the
//! pictures beside it. What comes back is foreign, picture by picture.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::fetch::{sha256, sum_of};
use crate::install::name_of;
use crate::read::{self, Cant};
use crate::text::{clean, device};
use crate::unpack::points_elsewhere;

use super::is_way;

const JOB_FORMAT: &str = "sightline-render-job";
const PACKED_FORMAT: &str = "sightline-share-packed";
pub(super) const JOB: &str = "job.json";
const PACKED: &str = "packed.json";
const INPUTS: &str = "inputs";
pub(super) const MAX_JOB: u64 = 4 * 1024 * 1024;
const MAX_PACKED: u64 = 1024 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_FOLDERS: usize = 2_000;
const MAX_PARTS: usize = 8;
const MAX_FRAMES: usize = 100_000;
const MAX_DOTS: u64 = 8192 * 4320;
const MAX_RECORD: u64 = 64 * 1024;
const MAX_SHOT: u64 = 64 * 1024 * 1024;
/// What may lie beside the scene, and how each kind begins: PNG
/// (<https://www.w3.org/TR/png-3/#5PNG-file-signature>), JPEG (SOI and the
/// next marker), OpenEXR (magic number 20000630) and Radiance.
const PICTURES: [(&str, &[&[u8]]); 5] = [
    ("png", &[b"\x89PNG\r\n\x1a\n"]),
    ("jpg", &[b"\xff\xd8\xff"]),
    ("jpeg", &[b"\xff\xd8\xff"]),
    ("exr", &[b"\x76\x2f\x31\x01"]),
    ("hdr", &[b"#?RADIANCE", b"#?RGBE"]),
];

/// A SHA-256 as both sides write it.
pub(super) fn is_sum(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// One file of a job.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    /// `inputs/…`.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

/// `job.json`. It goes to the other computers as it is, so nothing is in it
/// that isn't here.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    format: String,
    version: u32,
    pub blender: String,
    pub engine: String,
    /// The way every picture of it is drawn.
    pub way: String,
    pub scene: String,
    pub frames_id: String,
    /// All frames of the shot, in the order the renderer wants them.
    pub frames: Vec<u32>,
    pub fps: u32,
    pub size: [u32; 2],
    pub inputs: Vec<Input>,
}

/// The shot a job has to be of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shot {
    pub frames: u32,
    pub fps: u32,
    pub size: [u32; 2],
}

impl Shot {
    /// The one in a render folder.
    pub fn of(folder: &Path) -> Result<Shot> {
        #[derive(Deserialize)]
        struct Doc {
            time: Time,
            size: [u32; 2],
        }
        #[derive(Deserialize)]
        struct Time {
            fps: u32,
            frames: u32,
        }
        let doc = read::below(folder, "shot/shot.json").and_then(|f| read::small(&f, MAX_SHOT));
        let doc = doc.map_err(|e| anyhow!("The shot can't be read: {}.", e.why()))?;
        let doc: Doc = serde_json::from_slice(&doc).context("reading the shot")?;
        Ok(Shot {
            frames: doc.time.frames,
            fps: doc.time.fps,
            size: doc.size,
        })
    }
}

/// `inputs/…`, in names every system reads the same way.
fn good_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    (2..=MAX_PARTS).contains(&parts.len())
        && parts[0] == INPUTS
        && parts.iter().all(|p| {
            (1..=100).contains(&p.len())
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                && !p.starts_with(['.', '-'])
                && !p.ends_with('.')
                && !device(p)
        })
}

/// Three numbers of at most three digits.
fn good_blender(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| (1..=3).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

impl Job {
    /// Every value has to be what the contract allows.
    pub fn parse(bytes: &[u8]) -> Result<Job> {
        ensure!(bytes.len() as u64 <= MAX_JOB, "the job is too long");
        // A list would be read as the fields in their order.
        ensure!(bytes.starts_with(b"{"), "the job isn't one");
        let j: Job = serde_json::from_slice(bytes).context("reading the job")?;
        ensure!(
            j.format == JOB_FORMAT && j.version == 2,
            "that isn't a job this Sightline knows"
        );
        ensure!(good_blender(&j.blender), "the job names no Blender");
        ensure!(
            matches!(j.engine.as_str(), "cycles" | "eevee"),
            "the job names no engine"
        );
        ensure!(is_way(&j.way), "the job doesn't say how it is drawn");
        ensure!(is_sum(&j.frames_id), "the job's frames_id isn't a sum");
        ensure!((1..=1000).contains(&j.fps), "the job's fps can't be right");
        let once: BTreeSet<u32> = j.frames.iter().copied().collect();
        ensure!(
            (1..=MAX_FRAMES).contains(&j.frames.len())
                && once.len() == j.frames.len()
                && !once.contains(&0),
            "the job's frames can't be right"
        );
        let [w, h] = j.size;
        ensure!(
            w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_DOTS,
            "the job's size can't be right"
        );
        j.check_inputs()?;
        Ok(j)
    }

    fn check_inputs(&self) -> Result<()> {
        ensure!(
            (1..=MAX_FILES).contains(&self.inputs.len()),
            "the job has no files, or too many"
        );
        let mut files = BTreeSet::new();
        let mut folders = BTreeSet::new();
        let mut sizes = BTreeMap::new();
        for i in &self.inputs {
            let shown = || clean(&i.path, 80);
            ensure!(
                good_path(&i.path) && is_sum(&i.sha256),
                "the job lists {:?} wrongly",
                shown()
            );
            ensure!(
                *sizes.entry(&i.sha256).or_insert(i.size) == i.size,
                "the job gives one file two sizes"
            );
            let path = i.path.to_ascii_lowercase();
            for (at, _) in path.match_indices('/') {
                folders.insert(path[..at].to_owned());
            }
            ensure!(files.insert(path), "the job lists {:?} twice", shown());
        }
        ensure!(
            files.is_disjoint(&folders),
            "a file of the job is also a folder"
        );
        ensure!(folders.len() <= MAX_FOLDERS, "the job has too many folders");
        ensure!(
            self.scene.ends_with(".blend") && self.inputs.iter().any(|i| i.path == self.scene),
            "the job's scene isn't one of its files"
        );
        Ok(())
    }

    fn check_shot(&self, shot: &Shot) -> Result<()> {
        // Each is there once and none is 0, so this is 1 to the last.
        let last = self.frames.iter().max().copied().unwrap_or(0);
        ensure!(
            self.frames.len() == shot.frames as usize && last == shot.frames,
            "the job has other frames than the shot"
        );
        ensure!(
            self.fps == shot.fps,
            "the job has another fps than the shot"
        );
        ensure!(
            self.size[0] <= shot.size[0] && self.size[1] <= shot.size[1],
            "the job is larger than the shot"
        );
        Ok(())
    }
}

/// `packed.json`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Packed {
    format: String,
    version: u32,
    /// Stands for the renderer's code that can change a picture.
    pub drawing: String,
    /// The version's, which is the job's too.
    way: String,
    /// What the version still lacks.
    pub missing: Vec<u32>,
}

impl Packed {
    fn parse(bytes: &[u8], job: &Job) -> Result<Packed> {
        let p: Packed = serde_json::from_slice(bytes).context("reading packed.json")?;
        ensure!(
            p.format == PACKED_FORMAT && p.version == 2,
            "packed.json isn't one this Sightline knows"
        );
        ensure!(is_sum(&p.drawing), "packed.json's drawing isn't a sum");
        ensure!(
            p.way == job.way,
            "packed.json and the job are drawn in different ways"
        );
        let all: BTreeSet<u32> = job.frames.iter().copied().collect();
        let missing: BTreeSet<u32> = p.missing.iter().copied().collect();
        ensure!(
            missing.len() == p.missing.len() && missing.is_subset(&all),
            "packed.json misses frames the shot hasn't got"
        );
        Ok(p)
    }
}

/// A packed job that was checked. As long as it lives nobody can change,
/// rename or delete one of its files; anybody can read them.
#[derive(Debug)]
pub struct Held {
    /// Where `job.json` and `inputs` are.
    pub dir: PathBuf,
    pub packed: Packed,
    /// The bytes of `job.json`.
    pub raw: Vec<u8>,
    pub job_sha256: String,
    /// What Sightline read, not what the job says; the two are the same.
    pub files: Vec<Input>,
    _open: Vec<File>,
}

/// Open an ordinary file so that nobody else can write, rename or delete it.
fn hold(path: &Path) -> Result<File> {
    let mut o = File::options();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT
        o.share_mode(1).custom_flags(0x0020_0000);
    }
    let shown = || clean(&name_of(path), 80);
    let f = o
        .open(path)
        .with_context(|| format!("opening {}", shown()))?;
    // Of what was opened, not of what has the name now.
    let m = f.metadata()?;
    ensure!(
        m.is_file() && !points_elsewhere(&m),
        "{} isn't an ordinary file",
        shown()
    );
    Ok(f)
}

/// The whole of a small file that is held.
fn all_of(f: &mut File, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    f.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "a file of the job is too long");
    Ok(bytes)
}

/// Whether the file begins as its name ends. Leaves it at its beginning.
fn is_picture(path: &str, f: &mut File) -> Result<bool> {
    let end = path.rsplit_once('.').map_or("", |(_, e)| e);
    let kind = PICTURES.iter().find(|(e, _)| end.eq_ignore_ascii_case(e));
    let Some((_, starts)) = kind else {
        return Ok(false);
    };
    let mut head = Vec::new();
    f.take(16).read_to_end(&mut head)?;
    f.rewind()?;
    Ok(starts.iter().any(|s| head.starts_with(s)))
}

/// The names in a folder, which holds nothing else than `only`.
fn holds_only(dir: &Path, only: &[&str]) -> Result<()> {
    for e in fs::read_dir(dir)? {
        let name = e?.file_name();
        ensure!(
            name.to_str().is_some_and(|n| only.contains(&n)),
            "there is something in the job that doesn't belong there: {}",
            clean(&name.to_string_lossy(), 80)
        );
    }
    Ok(())
}

/// Check what `pack` left in `into` and hold it. `scene` is the sum Sightline
/// has noted for the version's scene, `way` how it was asked to be drawn.
pub fn check(into: &Path, shot: &Shot, scene: &str, way: &str) -> Result<Held> {
    holds_only(into, &[PACKED, "job"])?;
    let dir = into.join("job");
    ensure!(
        !points_elsewhere(&fs::symlink_metadata(&dir)?),
        "the job is a link"
    );
    holds_only(&dir, &[JOB, INPUTS])?;
    let mut open = vec![hold(&dir.join(JOB))?, hold(&into.join(PACKED))?];
    let raw = all_of(&mut open[0], MAX_JOB)?;
    let job = Job::parse(&raw)?;
    job.check_shot(shot)?;
    ensure!(
        job.way == way,
        "the job is for computers that draw in another way than those you picked"
    );
    let packed = Packed::parse(&all_of(&mut open[1], MAX_PACKED)?, &job)?;

    let mut files = Vec::new();
    let mut folders = 0;
    let mut todo = vec![(dir.join(INPUTS), INPUTS.to_owned())];
    while let Some((at, name)) = todo.pop() {
        folders += 1;
        ensure!(folders <= MAX_FOLDERS, "the job has too many folders");
        ensure!(
            !points_elsewhere(&fs::symlink_metadata(&at)?),
            "there is a link in the job: {}",
            clean(&name, 80)
        );
        for e in fs::read_dir(&at)? {
            let e = e?;
            let part = e.file_name().into_string();
            let part = part.map_err(|_| anyhow!("a file of the job has a name that isn't text"))?;
            let path = format!("{name}/{part}");
            ensure!(
                good_path(&path),
                "the job has a file with a name that isn't allowed: {}",
                clean(&path, 80)
            );
            if e.metadata()?.is_dir() {
                todo.push((e.path(), path));
                continue;
            }
            ensure!(files.len() < MAX_FILES, "the job has too many files");
            let mut f = hold(&e.path())?;
            ensure!(
                path == job.scene || is_picture(&path, &mut f)?,
                "{} isn't a picture. Only the scene and pictures can go to other computers.",
                clean(&path, 80)
            );
            let (size, sum) = sum_of(&mut f)?;
            files.push(Input {
                path,
                size,
                sha256: sum,
            });
            open.push(f);
        }
    }
    files.sort();
    let mut listed = job.inputs.clone();
    listed.sort();
    ensure!(files == listed, "the job lists other files than it holds");
    let its = files.iter().find(|f| f.path == job.scene);
    ensure!(
        its.is_some_and(|f| f.sha256 == scene),
        "the scene in the job isn't the one that was made here"
    );
    Ok(Held {
        dir,
        job_sha256: sha256(&raw),
        packed,
        raw,
        files,
        _open: open,
    })
}

/// What a picture's record has to say. More in it is between the two
/// add-ons.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Record {
    frame: u32,
    sha256: String,
    frames_id: String,
    drawing: String,
    way: String,
    drawn_with: String,
}

/// A PNG of 8 bits, RGB, not interlaced, exactly `size`, by its first chunk
/// (<https://www.w3.org/TR/png-3/#11IHDR>).
fn is_frame(png: &[u8], size: [u32; 2]) -> bool {
    let mut head = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    head.extend(size[0].to_be_bytes());
    head.extend(size[1].to_be_bytes());
    head.extend([8, 2, 0, 0, 0]);
    png.starts_with(&head)
}

/// The largest a frame can be: unpacked, a tenth more and 1 MB.
fn largest([w, h]: [u32; 2]) -> u64 {
    u64::from(h) * (1 + 3 * u64::from(w)) * 11 / 10 + (1 << 20)
}

fn picture_name(frame: u32) -> String {
    format!("frames/{frame:06}.png")
}

fn record_name(frame: u32) -> String {
    format!("records/{frame:06}.json")
}

/// What came back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Came {
    /// Copied for `collect`.
    pub good: BTreeSet<u32>,
    /// Had a record and can't be used.
    pub bad: BTreeSet<u32>,
}

/// Look through `out` for the job's frames that have a record, and copy the
/// good ones into the empty folder `from`. One without a record waits for
/// something and is left alone.
pub fn take_in(out: &Path, job: &Job, drawing: &str, from: &Path) -> Result<Came> {
    let mut came = Came::default();
    for dir in ["frames", "records"] {
        fs::create_dir(from.join(dir))?;
    }
    for &n in &job.frames {
        let of = |name: &str, max| read::below(out, name).and_then(|f| read::small(&f, max));
        let record = match of(&record_name(n), MAX_RECORD) {
            Err(Cant::Missing) => continue,
            other => other,
        };
        let picture = of(&picture_name(n), largest(job.size));
        // What is only held just now is no reason to draw it again.
        for r in [&record, &picture] {
            if let Err(Cant::Busy(why)) = r {
                bail!("Picture {n} came back, and {why}.");
            }
        }
        let (Ok(record), Ok(picture)) = (record, picture) else {
            came.bad.insert(n);
            continue;
        };
        let fits = serde_json::from_slice::<Record>(&record).is_ok_and(|r| {
            r.frame == n
                && r.frames_id == job.frames_id
                && r.drawing == drawing
                && r.way == job.way
                && is_sum(&r.drawn_with)
                && r.sha256 == sha256(&picture)
        });
        if !fits || !is_frame(&picture, job.size) {
            came.bad.insert(n);
            continue;
        }
        for (name, bytes) in [(picture_name(n), &picture), (record_name(n), &record)] {
            let to = from.join(&name);
            File::create_new(&to)
                .and_then(|mut f| std::io::Write::write_all(&mut f, bytes))
                .with_context(|| format!("Copying the picture {n} that came back"))?;
        }
        came.good.insert(n);
    }
    Ok(came)
}

/// Delete the pairs that [`take_in`] looked at, the record first: without it
/// a picture doesn't count.
pub fn clear(out: &Path, came: &Came) -> Result<()> {
    for &n in came.good.union(&came.bad) {
        for name in [record_name(n), picture_name(n)] {
            let file = match read::below(out, &name) {
                Err(Cant::Missing) => continue,
                other => other.map_err(|e| anyhow!("picture {n}: {}", e.why()))?,
            };
            match fs::remove_file(&file) {
                Err(e) if e.kind() != ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("deleting {}", file.display()));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "job_tests.rs"]
pub mod tests;
