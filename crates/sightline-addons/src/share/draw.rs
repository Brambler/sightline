//! The sharing add-on's program at work: `share draw <request file>`.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::folder::{REQUEST, Sent};
use super::job::{Held, Input};
use super::{MAX_COMPUTERS, On, computer_id};
use crate::install::{self, Addons, Installed, unique, write_new};
use crate::read;
use crate::render::{CANCEL, Progress, ended};
use crate::run::{Rules, end, work};
use crate::text::clean;

const REQUEST_FORMAT: &str = "sightline-share-request";
const STATUS_FORMAT: &str = "sightline-share-status";
const STATUS: &str = "status.json";
const FINISH_HERE: &str = "finish-here";
const MAX_REQUEST: usize = 8 * 1024 * 1024;
const MAX_STATUS: u64 = 64 * 1024;
/// How long it may say nothing: before its first status, and after it.
const FIRST: Duration = Duration::from_secs(90);
const NEXT: Duration = Duration::from_secs(30);

#[derive(Serialize)]
struct Request<'a> {
    format: &'static str,
    request: u32,
    job: &'a Path,
    job_sha256: &'a str,
    files: &'a [Input],
    drawing: &'a str,
    way: &'a str,
    out: &'a Path,
    frames: &'a [u32],
    on: &'a On,
}

/// `out\status.json`. Unknown fields are ignored.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Status {
    format: String,
    version: u32,
    run: String,
    /// Seconds since 1970.
    at: f64,
    pub state: DrawState,
    #[serde(default)]
    pub text: String,
    /// Frames that are drawn, also those that still wait to be compared.
    pub done: u64,
    pub of: u64,
    #[serde(default)]
    pub left: Option<f64>,
    /// Nobody else can go on just now, so this PC may finish it.
    #[serde(default)]
    pub finish_here: bool,
    #[serde(default)]
    pub computers: Vec<Helper>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DrawState {
    Drawing,
    Done,
    Cancelled,
    Failed,
}

/// One that draws.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Helper {
    /// [`THIS_PC`](super::THIS_PC) for this one.
    pub id: String,
    pub name: String,
    pub state: HelperState,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub done: u64,
    /// For one picture.
    #[serde(default)]
    pub seconds: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperState {
    Starting,
    Drawing,
    Waiting,
    Finished,
    Problem,
    #[serde(rename = "not answering")]
    NotAnswering,
    #[serde(rename = "left out")]
    LeftOut,
}

impl Status {
    pub(super) fn parse(bytes: &[u8]) -> Option<Status> {
        let mut s: Status = serde_json::from_slice(bytes).ok()?;
        let time = |t: Option<f64>| t.filter(|t| t.is_finite() && *t >= 0.0);
        if s.format != STATUS_FORMAT
            || s.version != 1
            || s.computers.len() > MAX_COMPUTERS + 1
            || !s.computers.iter().all(|c| computer_id(&c.id))
        {
            return None;
        }
        s.text = clean(&s.text, 300);
        s.done = s.done.min(s.of);
        s.left = time(s.left);
        for c in &mut s.computers {
            c.name = clean(&c.name, 40);
            c.text = clean(&c.text, 300);
            c.seconds = time(c.seconds);
        }
        Some(s)
    }

    /// In a renderer's words, for how it [ended].
    fn as_progress(&self) -> Progress {
        let status = match self.state {
            DrawState::Drawing => "working",
            DrawState::Done => "done",
            DrawState::Cancelled => "cancelled",
            DrawState::Failed => "failed",
        };
        Progress {
            status: status.into(),
            message: self.text.clone(),
            ..Progress::default()
        }
    }
}

/// Make the empty file `name` in `out`, never through a link.
pub(super) fn sign(out: &Path, name: &str) {
    if read::entries(out, 0).is_ok() {
        let _ = File::create_new(out.join(name));
    }
}

/// The program at work.
#[derive(Debug)]
pub struct Draw {
    child: Child,
    out: PathBuf,
    request: PathBuf,
    id: String,
    cancel: bool,
    here: bool,
    /// When it said something new, or was started.
    heard: Instant,
    /// Its files stay where they are while it runs.
    _turn: install::Held,
    pub status: Option<Status>,
}

impl Draw {
    /// Have `frames` of `job` drawn into `sent`.
    pub(super) fn start(
        a: &Addons,
        i: &Installed,
        rules: &Rules,
        job: &Held,
        sent: &mut Sent,
        on: &On,
    ) -> Result<Draw> {
        on.check()?;
        let turn = a.run_turn(&i.key)?;
        let out = sent.out()?;
        let bytes = serde_json::to_vec_pretty(&Request {
            format: REQUEST_FORMAT,
            request: 2,
            job: &job.dir,
            job_sha256: &job.job_sha256,
            files: &job.files,
            drawing: &job.packed.drawing,
            way: &on.way,
            out: &out,
            frames: &job.packed.missing,
            on,
        })?;
        ensure!(
            bytes.len() <= MAX_REQUEST,
            "the render is too large to share"
        );
        let request = sent.dir().join(REQUEST);
        // Of a run that was cut short.
        let _ = fs::remove_file(&request);
        let id = unique("run");
        let args = ["share", "draw"].map(OsStr::new);
        let args = [args[0], args[1], request.as_os_str()];
        let child = work(rules, a, i, &args, &a.data_dir(&i.key), &id, || {
            write_new(&request, &bytes)?;
            Ok(Stdio::from(sent.lend_lock()?))
        });
        if child.is_err() {
            let _ = fs::remove_file(&request);
        }
        Ok(Draw {
            child: child?,
            out,
            request,
            id,
            cancel: false,
            here: false,
            heard: Instant::now(),
            _turn: turn,
            status: None,
        })
    }

    /// Ask it to stop. It is cancelled once [`Draw::poll`] says so.
    pub fn cancel(&mut self) {
        self.cancel = true;
    }

    /// Have the rest drawn on this PC.
    pub fn finish_here(&mut self) {
        self.here = true;
    }

    /// It has said nothing for so long that the player may end it.
    pub fn silent(&self) -> bool {
        let most = if self.status.is_some() { NEXT } else { FIRST };
        self.heard.elapsed() >= most
    }

    /// How it stands: `None` while it works, else how it ended. Call it a few
    /// times a second.
    pub fn poll(&mut self) -> Option<Result<String>> {
        // First the exit, then the file: what is read after the program
        // ended is its last word.
        let exit = self.child.try_wait();
        let new = read::small(&self.out.join(STATUS), MAX_STATUS).ok();
        let new = new.and_then(|b| Status::parse(&b));
        if let Some(new) = new.filter(|s| s.run == self.id)
            && self.status.as_ref() != Some(&new)
        {
            self.heard = Instant::now();
            self.status = Some(new);
        }
        match exit {
            Ok(None) => {
                // Only after its first word, because it clears old ones away
                // before that; and again if that was this one.
                if self.status.is_some() {
                    for (wanted, name) in [(self.cancel, CANCEL), (self.here, FINISH_HERE)] {
                        if wanted && !self.out.join(name).exists() {
                            sign(&self.out, name);
                        }
                    }
                }
                None
            }
            Ok(Some(code)) => {
                let _ = fs::remove_file(&self.request);
                let last = self.status.as_ref().map(Status::as_progress);
                Some(ended(&last.unwrap_or_default(), code.code()))
            }
            Err(e) => Some(Err(e).context("following the add-on")),
        }
    }

    /// End it now, for one that doesn't stop when asked, with everything it
    /// started, whatever it says.
    pub fn force(&mut self) {
        end(&mut self.child);
    }
}
