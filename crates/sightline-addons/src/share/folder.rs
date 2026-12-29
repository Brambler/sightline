//! A render folder while Sightline works in it, and what a sharing add-on
//! has in it: `.sent\<version>-<random>\`, one folder for each job.
//!
//! | | |
//! |---|---|
//! | `sightline-folder.json` | The marker: Sightline made this folder, for this version, job and drawing code |
//! | `job.json` | A copy, to tell later what the pictures are of |
//! | `sightline.lock` | The add-on's standard input, open while anything of it works |
//! | `request.json` | Only while a run is on: it has full paths of this PC |
//! | `out\` | The add-on's own: pictures, records and its notes |
//!
//! Sightline goes into `.sent` only in a render folder it made itself: in one
//! from elsewhere the marker proves nothing.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};

use super::draw::sign;
use super::job::{Held, JOB, Job, MAX_JOB, is_sum};
use crate::fetch::{CANCELLED, sha256};
use crate::install::{MARK, delete_all, name_of, random_id, write_new};
use crate::read::{self, Cant};
use crate::render::{BUSY_WORDS, CANCEL, LOCK, Outcome, alone, receipt, version_ok};

/// Open for as long as Sightline works in the folder, over all the steps of
/// a shared render. (`sightline.lock` is open while one program works.)
const SHARE: &str = "sightline.share";
const SENT: &str = ".sent";
const FORMAT: &str = "sightline-sent-folder";
const OUT: &str = "out";
pub(super) const REQUEST: &str = "request.json";
const MAX_SENT: usize = 200;
/// How long an earlier run has to stop, and everything of the add-on's to
/// end after its program.
const STOPPING: Duration = Duration::from_secs(45);
const ENDING: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Mark {
    format: String,
    /// The folder's own name, so that a copy proves nothing elsewhere.
    folder: String,
    version: String,
    job_sha256: String,
    drawing: String,
}

/// One job's folder in `.sent`.
#[derive(Debug)]
pub struct Sent {
    dir: PathBuf,
    mark: Mark,
    /// Its standard input file, while Sightline has it.
    lock: Option<File>,
}

impl Sent {
    pub fn version(&self) -> &str {
        &self.mark.version
    }

    pub fn drawing(&self) -> &str {
        &self.mark.drawing
    }

    /// Its `out`, which isn't a link, made if it is gone.
    pub fn out(&self) -> Result<PathBuf> {
        let out = self.dir.join(OUT);
        match read::entries(&out, 0) {
            Err(Cant::Missing) => fs::create_dir(&out)?,
            other => drop(other.map_err(|e| anyhow!("{}: {}.", out.display(), e.why()))?),
        }
        Ok(out)
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The job its pictures are of. `None`: missing or damaged, so there is
    /// nothing to take in.
    pub fn job(&self) -> Result<Option<Job>> {
        match read::small(&self.dir.join(JOB), MAX_JOB) {
            Err(Cant::Busy(why)) => Err(anyhow!("An earlier render's job: {why}.")),
            Err(_) => Ok(None),
            Ok(raw) if sha256(&raw) != self.mark.job_sha256 => Ok(None),
            Ok(raw) => Ok(Job::parse(&raw).ok()),
        }
    }

    /// The file is given to the program that is started now.
    pub(super) fn lend_lock(&mut self) -> Result<File> {
        self.lock.take().context(BUSY_WORDS)
    }

    /// The program has ended: wait until nothing it started has the file any
    /// more.
    pub fn settle(&mut self) -> Result<()> {
        let until = Instant::now() + ENDING;
        while self.lock.is_none() {
            self.lock = alone(&self.dir.join(LOCK))?;
            ensure!(
                self.lock.is_some() || Instant::now() < until,
                "Something of the render on the other computers hasn't ended. The pictures that \
                 came are kept. Go on with it in a minute."
            );
            if self.lock.is_none() {
                std::thread::sleep(LOOK);
            }
        }
        Ok(())
    }

    /// Ask for an end, never through a link.
    fn cancel(&self) {
        sign(&self.dir.join(OUT), CANCEL);
    }
}

/// A render folder that is Sightline's to work in until this is dropped.
/// **Every run in a render folder is started with one of these at hand**;
/// `sightline.lock` alone is free between the steps of a shared render.
#[derive(Debug)]
pub struct Folder {
    dir: PathBuf,
    sent: Vec<Sent>,
    _share: File,
}

impl Folder {
    /// `shared`: look at what was sent from it. Only in a folder Sightline
    /// made ([`crate::renders::Trust::MadeHere`]), and only if this Sightline
    /// offers sharing.
    pub fn take(dir: &Path, shared: bool) -> Result<Folder> {
        let share = alone(&dir.join(SHARE))?.context(BUSY_WORDS)?;
        let sent = if shared { sent_in(dir)? } else { Vec::new() };
        Ok(Folder {
            dir: dir.to_path_buf(),
            sent,
            _share: share,
        })
    }

    /// Whether a sharing add-on of an earlier run still works here: a
    /// Sightline that crashed doesn't end it. It is asked to stop.
    pub fn stop_earlier(&mut self, cancelled: &dyn Fn() -> bool) -> Result<()> {
        let until = Instant::now() + STOPPING;
        for s in &mut self.sent {
            loop {
                s.lock = alone(&s.dir.join(LOCK))?;
                if s.lock.is_some() {
                    break;
                }
                ensure!(!cancelled(), CANCELLED);
                ensure!(
                    Instant::now() < until,
                    "An earlier render of this clip is still ending. Try again in a minute. If \
                     that doesn't help, restart the PC."
                );
                s.cancel();
                std::thread::sleep(LOOK);
            }
        }
        Ok(())
    }

    /// The jobs of `version`, by their place in [`Folder::sent`].
    pub fn of(&self, version: &str) -> Vec<usize> {
        let all = self.sent.iter().enumerate();
        all.filter(|(_, s)| s.mark.version == version)
            .map(|(n, _)| n)
            .collect()
    }

    pub fn sent(&mut self, n: usize) -> &mut Sent {
        &mut self.sent[n]
    }

    /// The folder for this job, with what an earlier run left in it, or a new
    /// one.
    pub fn for_job(&mut self, version: &str, job: &Held) -> Result<usize> {
        ensure!(version_ok(version), "that isn't a version's name");
        let there = self.sent.iter().position(|s| {
            let m = &s.mark;
            (m.version.as_str(), &m.job_sha256, &m.drawing)
                == (version, &job.job_sha256, &job.packed.drawing)
        });
        if let Some(n) = there {
            // Deleted or damaged, but these are the same bytes.
            if self.sent[n].job()?.is_none() {
                let file = self.sent[n].dir.join(JOB);
                let _ = fs::remove_file(&file);
                write_new(&file, &job.raw)?;
            }
            return Ok(n);
        }
        // Or its files' paths would be longer than `read::below` takes.
        ensure!(
            version.len() <= 100,
            "This version's name is too long to share its render."
        );
        let folder = format!("{version}-{}", &random_id()?[..12]);
        let above = self.dir.join(SENT);
        match read::below(&self.dir, SENT) {
            Ok(_) => {}
            Err(Cant::Missing) => {
                fs::create_dir(&above).with_context(|| format!("creating {}", above.display()))?
            }
            Err(e) => return Err(anyhow!("{}: {}.", above.display(), e.why())),
        }
        let dir = above.join(&folder);
        let mark = Mark {
            format: FORMAT.into(),
            folder,
            version: version.to_owned(),
            job_sha256: job.job_sha256.clone(),
            drawing: job.packed.drawing.clone(),
        };
        fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        write_new(&dir.join(MARK), &serde_json::to_vec(&mark)?)?;
        write_new(&dir.join(JOB), &job.raw)?;
        fs::create_dir(dir.join(OUT))?;
        let lock = alone(&dir.join(LOCK))?;
        self.sent.push(Sent { dir, mark, lock });
        Ok(self.sent.len() - 1)
    }

    /// Delete one job's folder. Only with its marker, read again now, which
    /// goes last, and only while nobody works in it.
    pub fn delete(&mut self, n: usize) -> Result<()> {
        let s = &mut self.sent[n];
        ensure!(s.lock.is_some(), BUSY_WORDS);
        let now = mark_of(&self.dir, &name_of(&s.dir))?;
        ensure!(
            now.as_ref() == Some(&s.mark),
            "{} has changed, so Sightline leaves it alone",
            s.dir.display()
        );
        // Or it would be in the way itself.
        s.lock = None;
        delete_all(&s.dir, MARK)?;
        self.sent.remove(n);
        // Only if that was the last.
        let _ = fs::remove_dir(self.dir.join(SENT));
        Ok(())
    }

    /// Delete the folders of versions that are done, or aren't there any
    /// more. What can't be read just now stays.
    pub fn tidy(&mut self) {
        for n in (0..self.sent.len()).rev() {
            let version = self.sent[n].mark.version.clone();
            let over = match read::below(&self.dir, &format!("versions/{version}")) {
                Err(Cant::Missing) => true,
                Err(_) => false,
                Ok(_) => receipt(&self.dir, &version).is_ok_and(|r| r.status == Outcome::Done),
            };
            if over {
                let _ = self.delete(n);
            }
        }
    }
}

/// The marker of one folder in `.sent`. `None`: it isn't Sightline's.
fn mark_of(dir: &Path, name: &str) -> Result<Option<Mark>> {
    let file = read::below(dir, &format!("{SENT}/{name}/{MARK}"));
    let bytes = match file.and_then(|f| read::small(&f, 4096)) {
        Err(Cant::Busy(why)) => return Err(anyhow!("{SENT}\\{name}: {why}.")),
        Err(_) => return Ok(None),
        Ok(bytes) => bytes,
    };
    let mark = serde_json::from_slice::<Mark>(&bytes).ok();
    Ok(mark.filter(|m| {
        m.format == FORMAT
            && m.folder == name
            && version_ok(&m.version)
            && is_sum(&m.job_sha256)
            && is_sum(&m.drawing)
    }))
}

fn sent_in(dir: &Path) -> Result<Vec<Sent>> {
    let above = dir.join(SENT);
    let all = match read::entries(&above, MAX_SENT) {
        Err(Cant::Missing) => return Ok(Vec::new()),
        other => {
            other
                .map_err(|e| anyhow!("{}: {}.", above.display(), e.why()))?
                .0
        }
    };
    let mut out = Vec::new();
    for (name, meta) in all {
        if meta.is_dir()
            && let Some(mark) = mark_of(dir, &name)?
        {
            out.push(Sent {
                dir: above.join(name),
                mark,
                lock: None,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "folder_tests.rs"]
mod tests;
