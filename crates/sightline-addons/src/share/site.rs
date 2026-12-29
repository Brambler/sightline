//! A render folder while a renderer works in it, and a render that other
//! computers draw, from its scene to its clip.
//!
//! | | | |
//! |---|---|---|
//! | 1 | renderer | `pack`: the scene, if there is none yet, and a job of it |
//! | 2 | Sightline | checks the job and holds its files |
//! | 3 | sharing add-on | `share draw` |
//! | 4 | Sightline | checks what came back and copies the good pictures |
//! | 5 | renderer | `collect`: takes them into the version |
//! | 6 | renderer | `finish`: the clip |

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use super::draw::Draw;
use super::folder::Folder;
use super::job::{Came, Shot, check, clear, take_in};
use super::scene::{Watch, is_noted};
use super::{On, draws_for};
use crate::fetch::CANCELLED;
use crate::install::{Addons, Installed};
use crate::render::{self, LOCK, Request, Run, Task, alone, receipt};
use crate::renders::{Trust, known};
use crate::run::Rules;

const NOT_OURS: &str = "This version can only be drawn on this PC, because its scene wasn't made \
    by Sightline here or was changed since. Pick only This PC, or make a new version.";
/// How long what a renderer started may go on after it.
const ENDING: Duration = Duration::from_secs(60);

/// What a run of the renderer is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// A render as always, or the end of a shared one.
    Render,
    Pack,
    /// Pictures that were drawn are taken in, also after a cancel: that one
    /// isn't meant for this run, only a later one is.
    Collect,
}

/// Follows the programs that a [`Site`] starts, each to its end.
pub trait Follow {
    /// Call `each` whenever the run was looked at.
    fn run(&mut self, step: Step, run: &mut Run, each: &mut dyn FnMut(&Run)) -> Result<String>;
    fn draw(&mut self, draw: &mut Draw) -> Result<String>;
    /// The player has pressed Cancel since the render began.
    fn cancelled(&self) -> bool;
}

/// A run of the renderer that has ended.
#[derive(Debug)]
pub struct Ran {
    pub words: Result<String>,
    /// The version it was for, or made.
    pub version: Option<String>,
    /// The sum of its scene, if that may go to other computers.
    pub note: Result<Option<String>>,
}

/// A render folder that is Sightline's to work in until this is dropped.
pub struct Site<'a> {
    addons: &'a Addons,
    rules: &'a Rules<'a>,
    renderer: &'a Installed,
    /// `renders.json`.
    list: &'a Path,
    dir: PathBuf,
    folder: Folder,
    made_here: bool,
    /// This Sightline offers sharing. What the renderer's manifest and the
    /// folder say about it counts only then.
    offered: bool,
}

impl<'a> Site<'a> {
    /// Take `dir`, and see to it that nothing of an earlier render works in
    /// it any more. That can take 45 seconds.
    pub fn open(
        addons: &'a Addons,
        rules: &'a Rules<'a>,
        renderer: &'a Installed,
        list: &'a Path,
        dir: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Site<'a>> {
        let made_here = known(list)?.trust(dir, &renderer.key) == Trust::MadeHere;
        let offered = rules.sockets.has("share", 2);
        let mut folder = Folder::take(dir, made_here && offered)?;
        folder.stop_earlier(cancelled)?;
        Ok(Site {
            addons,
            rules,
            renderer,
            list,
            dir: dir.to_path_buf(),
            folder,
            made_here,
            offered,
        })
    }

    /// One run of the renderer, with an eye on the scenes.
    pub fn run(&mut self, step: Step, request: &Request, follow: &mut dyn Follow) -> Result<Ran> {
        let given = request.task.version().map(str::to_owned);
        let makes = step != Step::Collect;
        let key = &self.renderer.key;
        // A render goes on without a note; only sharing it needs one.
        let mut watch = Watch::before(self.list, &self.dir, key, given.as_deref(), makes);
        let mut run = render::start(self.addons, self.renderer, self.rules, request)?;
        let words = follow.run(step, &mut run, &mut |run| {
            let version = given.as_deref().or(run.progress.version.as_deref());
            if let Ok(Some(w)) = &mut watch
                && let Err(e) = w.look(version)
            {
                watch = Err(e);
            }
        });
        let version = given.or(run.progress.version);
        let note = watch.and_then(|w| {
            let Some(mut w) = w else { return Ok(None) };
            w.after(version.as_deref())?;
            Ok(w.note().map(str::to_owned))
        });
        // It may be done now, and nothing of it waits any more.
        if step == Step::Render && words.is_ok() && version.is_some() && self.shares() {
            self.folder.tidy();
        }
        Ok(Ran {
            words,
            version,
            note,
        })
    }

    /// Wait until nothing the renderer started works in the folder any more.
    fn quiet(&self) -> Result<()> {
        let until = Instant::now() + ENDING;
        while alone(&self.dir.join(LOCK))?.is_none() {
            ensure!(
                Instant::now() < until,
                "Something {} started hasn't ended. Try again in a minute.",
                self.renderer.manifest.name
            );
        }
        Ok(())
    }

    fn shares(&self) -> bool {
        let its = self.renderer.manifest.renderer.as_ref();
        self.offered && its.is_some_and(|r| r.shares())
    }

    /// Bring in what other computers drew of `version` before an earlier
    /// render was cut short. Call it before the version is finished.
    pub fn leftovers(
        &mut self,
        version: &str,
        paths: &render::Paths,
        follow: &mut dyn Follow,
    ) -> Result<()> {
        if self.shares() {
            self.folder.tidy();
            for n in self.folder.of(version) {
                self.bring(n, paths, follow)?;
            }
        }
        Ok(())
    }

    /// Steps 4 and 5 for the `n`th job.
    fn bring(&mut self, n: usize, paths: &render::Paths, follow: &mut dyn Follow) -> Result<Came> {
        let sent = self.folder.sent(n);
        let Some(job) = sent.job()? else {
            return Ok(Came::default());
        };
        let (out, version) = (sent.out()?, sent.version().to_owned());
        let scratch = self.addons.scratch(&self.renderer.key)?;
        let from = scratch.folder("from")?;
        let came = take_in(&out, &job, sent.drawing(), &from)?;
        if !came.good.is_empty() {
            let mut request = Request::new(&self.dir, Task::Collect { version, from });
            request.paths = paths.clone();
            self.run(Step::Collect, &request, follow)?.words?;
            self.quiet()?;
        }
        clear(&out, &came)?;
        Ok(came)
    }

    /// The whole render: `request` as this PC alone would get it, a `make` or
    /// a `finish`. `on` draws, through `sharer`.
    pub fn share(
        &mut self,
        request: &Request,
        sharer: &Installed,
        on: &On,
        follow: &mut dyn Follow,
    ) -> Result<String> {
        ensure!(
            draws_for(sharer, self.renderer),
            "{} doesn't draw for {}.",
            sharer.manifest.name,
            self.renderer.manifest.name
        );
        on.check()?;
        ensure!(self.made_here, NOT_OURS);
        let shot = Shot::of(&self.dir)?;
        // Nobody updates or removes either of them until the end.
        let _turns = (
            self.addons.run_turn(&self.renderer.key)?,
            self.addons.run_turn(&sharer.key)?,
        );
        let mut request = match &request.task {
            Task::Make | Task::Finish { .. } => request.clone(),
            _ => bail!("that can't be shared"),
        };
        if let Task::Finish { version } = &request.task {
            let key = &self.renderer.key;
            ensure!(is_noted(self.list, &self.dir, key, version)?, NOT_OURS);
            let version = version.clone();
            self.leftovers(&version, &request.paths, follow)?;
        }
        let mut again = false;
        let mut bad = 0;
        loop {
            let (version, came) = self.once(&request, &shot, sharer, on, follow)?;
            // The rest is as for a version that is there.
            let paths = std::mem::take(&mut request.paths);
            let task = Task::Finish {
                version: version.clone(),
            };
            request = Request::new(&self.dir, task);
            request.paths = paths;
            let Some((drawn, came)) = came else { break };
            bad += came.bad.len();
            ensure!(!follow.cancelled(), CANCELLED);
            let frames = receipt(&self.dir, &version)?.frames;
            if frames.done == frames.of {
                break;
            }
            drawn?;
            ensure!(
                !again,
                "{} pictures are still missing, although they were drawn. Try again, or pick \
                 only This PC.",
                frames.of - frames.done
            );
            again = true;
        }
        ensure!(!follow.cancelled(), CANCELLED);
        self.still(sharer)?;
        let words = self.run(Step::Render, &request, follow)?.words?;
        Ok(match bad {
            0 => words,
            n => format!("{words} Pictures that came back and couldn't be used: {n}.")
                .trim_start()
                .to_owned(),
        })
    }

    /// Steps 1 to 5. Returns the version, and, unless it lacked nothing, how
    /// the drawing ended and what came of it.
    #[allow(clippy::type_complexity)]
    fn once(
        &mut self,
        request: &Request,
        shot: &Shot,
        sharer: &Installed,
        on: &On,
        follow: &mut dyn Follow,
    ) -> Result<(String, Option<(Result<String>, Came)>)> {
        // Dropped after everything that is open in it.
        let scratch = self.addons.scratch(&self.renderer.key)?;
        let into = scratch.folder("into")?;
        let mut pack = request.clone();
        pack.task = Task::Pack {
            version: request.task.version().map(str::to_owned),
            into: into.clone(),
            way: on.way.clone(),
        };
        self.still(sharer)?;
        let ran = self.run(Step::Pack, &pack, follow)?;
        ran.words?;
        let version = ran
            .version
            .context("The add-on didn't say which version it packed.")?;
        self.quiet()?;
        let note = ran.note?.context(NOT_OURS)?;
        let job = check(&into, shot, &note, &on.way)
            .context("The scene wasn't sent to the other computers")?;
        if job.packed.missing.is_empty() {
            return Ok((version, None));
        }
        let n = self.folder.for_job(&version, &job)?;
        ensure!(!follow.cancelled(), CANCELLED);
        self.still(sharer)?;
        let sent = self.folder.sent(n);
        let drawn = Draw::start(self.addons, sharer, self.rules, &job, sent, on)
            .and_then(|mut draw| follow.draw(&mut draw));
        // Whatever it said: nobody may write there any more.
        sent.settle()?;
        let missing = job.packed.missing.clone();
        drop(job);
        drop(scratch);
        let came = self.bring(n, &request.paths, follow)?;
        if drawn.is_ok() && missing.iter().all(|f| came.good.contains(f)) {
            // What stays goes with `tidy`.
            let _ = self.folder.delete(n);
        }
        Ok((version, Some((drawn, came))))
    }

    /// Both add-ons are still those the player picked, switched on and not
    /// stopped.
    fn still(&self, sharer: &Installed) -> Result<()> {
        for i in [self.renderer, sharer] {
            let now = self.rules.ready(self.addons, &i.key)?;
            ensure!(
                now.stamp == i.stamp && now.manifest == i.manifest,
                "{} was replaced meanwhile. Start again.",
                i.manifest.name
            );
        }
        Ok(())
    }
}
