//! Starting an add-on's program. [`Rules::command`] is the only place that
//! does, and it checks the files again each time.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::catalog::Catalog;
use crate::install::{Addons, Found, Held, Installed, Problem};
use crate::key::Key;
use crate::manifest::{Fit, Sockets};
use crate::unpack::system;

/// Where an add-on may write what should stay, and what can go.
pub const DATA_VAR: &str = "SIGHTLINE_ADDON_DATA";
pub const CACHE_VAR: &str = "SIGHTLINE_ADDON_CACHE";
/// Which run of the renderer this is. It goes into `progress.json`.
pub const RUN_VAR: &str = "SIGHTLINE_ADDON_RUN";
/// Longest answer on stdout.
const MAX_ANSWER: u64 = 256 * 1024;
/// How long the end of its stderr may take once it has ended.
const MOMENT: Duration = Duration::from_millis(500);

/// A command that opens no console window.
pub fn quiet(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// What decides whether an add-on may run.
#[derive(Clone, Copy)]
pub struct Rules<'a> {
    pub sockets: &'a Sockets,
    /// The list as it is now, for the versions it stopped. Asked again right
    /// before each start.
    pub list: &'a (dyn Fn() -> Option<Arc<Catalog>> + Sync),
}

impl Rules<'_> {
    pub(crate) fn may_run(&self, i: &Installed) -> Result<()> {
        let list = (self.list)();
        ensure!(
            list.is_some() || i.key.is_local(),
            "{} wasn't started: without the list of add-ons nobody can tell whether it was \
             stopped.",
            i.manifest.name
        );
        let m = &i.manifest;
        if let Some(why) =
            list.and_then(|l| Some(l.stopped(&m.id, i.repo(), m.version)?.to_owned()))
        {
            bail!("{} was stopped: {why}", m.name);
        }
        ensure!(
            self.sockets.fits(&i.manifest) == Fit::Fits,
            "{} and this Sightline don't fit together. Update it, or Sightline.",
            i.manifest.name
        );
        Ok(())
    }

    /// The install `i` as it is now: files checked just now, switched on, not
    /// stopped, fits this Sightline. Nothing can replace it or change its
    /// switches while the lock is held. `even_off`: also when it is switched
    /// off.
    pub(crate) fn checked(
        &self,
        a: &Addons,
        i: &Installed,
        even_off: bool,
    ) -> Result<(Held, Installed)> {
        let held = a.brief(&i.key)?;
        let now = check(a, &i.key)?;
        ensure!(
            even_off || a.state(&i.key).on,
            "{} is switched off.",
            i.manifest.name
        );
        ensure!(
            now.stamp == i.stamp && now.manifest == i.manifest,
            "{} was replaced just now. Try again.",
            i.manifest.name
        );
        // After all the waiting, and before anything is made for it.
        self.may_run(&now)?;
        Ok((held, now))
    }

    /// Start the add-on's program, [checked](Rules::checked) right before.
    /// `prepare` runs after the checks. `even_off`: also when it is switched
    /// off, which only taking its setup out again may.
    pub(crate) fn spawn(
        &self,
        a: &Addons,
        i: &Installed,
        even_off: bool,
        prepare: impl FnOnce(&mut Command) -> Result<()>,
    ) -> Result<Child> {
        let (_held, now) = self.checked(a, i, even_off)?;
        let data = a.data_dir(&i.key);
        a.make(&data)?;
        let cache = a.make_cache(&i.key)?;
        let mut c = quiet(now.program());
        c.env(DATA_VAR, &data)
            .env(CACHE_VAR, &cache)
            .current_dir(&data)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        prepare(&mut c)?;
        c.spawn().map_err(|e| start_error(&i.manifest.name, &e))
    }

    /// The installed add-on, if it is switched on and may run.
    pub fn ready(&self, a: &Addons, key: &Key) -> Result<Installed> {
        let found = Found {
            installed: a.check(key),
            state: a.state(key),
            key: key.clone(),
        };
        self.may_use(&found).cloned()
    }

    /// The same for one that was looked at before: good for showing whether
    /// it can be used, not for starting it.
    pub fn may_use<'a>(&self, f: &'a Found) -> Result<&'a Installed> {
        let i = usable(&f.installed)?;
        ensure!(f.state.on, "{} is switched off.", i.manifest.name);
        self.may_run(i)?;
        Ok(i)
    }
}

fn check(a: &Addons, key: &Key) -> Result<Installed> {
    usable(&a.check(key)).cloned()
}

fn usable(i: &Result<Installed, Problem>) -> Result<&Installed> {
    match i {
        Ok(i) => Ok(i),
        Err(Problem::Missing) => bail!("That add-on isn't installed any more."),
        Err(Problem::Changed { name, why, .. }) => bail!(
            "{name} has changed since it was installed ({why}), so it wasn't started. \
             Repair it in Settings > Add-ons."
        ),
    }
}

/// What Windows said when a program couldn't be started, in plain words. The
/// numbers are from the Windows SDK's `winerror.h`; that Smart App Control
/// answers with 4551 is documented for its policies but hasn't been seen
/// here.
pub fn start_error(name: &str, e: &std::io::Error) -> anyhow::Error {
    match e.raw_os_error() {
        // ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION, ERROR_ACCESS_DISABLED_BY_POLICY
        Some(4551 | 1260) => anyhow::anyhow!(
            "Windows blocked {name}. Smart App Control, or a rule on this PC, doesn't allow it. \
             Sightline can't change that."
        ),
        // ERROR_VIRUS_INFECTED
        Some(225) => anyhow::anyhow!("Windows' virus protection blocked {name}."),
        _ => anyhow::anyhow!("{name} couldn't be started: {e}"),
    }
}

/// End a program and what it started. `taskkill` reaches the children;
/// without it at least the program itself goes.
pub fn end(child: &mut Child) {
    if let Ok(taskkill) = system("taskkill.exe") {
        let _ = quiet(taskkill)
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// What a program answered.
pub(crate) struct Said {
    pub out: Vec<u8>,
    /// What it wrote to stderr, if that was wanted and came.
    pub err: Vec<u8>,
    /// Its exit code.
    pub code: Option<i32>,
}

/// How a program is asked.
#[derive(Clone, Copy)]
pub(crate) struct Asking<'a> {
    pub args: &'a [&'a str],
    /// What it gets as its standard input, at most a few hundred bytes;
    /// without it that is empty.
    pub line: Option<&'a str>,
    /// Also when it is switched off ([`Rules::spawn`]).
    pub even_off: bool,
    /// Read its stderr too.
    pub errors: bool,
    pub time: Duration,
}

/// Run the program and return what it said: at most [`MAX_ANSWER`] bytes,
/// within the time; past either it is ended.
pub(crate) fn ask(rules: &Rules, a: &Addons, i: &Installed, how: Asking) -> Result<Said> {
    let name = &i.manifest.name;
    let mut child = rules.spawn(a, i, how.even_off, |c| {
        c.args(how.args).stdout(Stdio::piped());
        if how.line.is_some() {
            c.stdin(Stdio::piped());
        }
        if how.errors {
            c.stderr(Stdio::piped());
        }
        Ok(())
    })?;
    let until = Instant::now() + how.time;
    if let (Some(line), Some(mut to)) = (how.line, child.stdin.take()) {
        // It fits into the pipe, so this doesn't wait for the program, and
        // closing it is the end of the input. One that doesn't read it has
        // to say so in its answer.
        let _ = to.write_all(format!("{line}\n").as_bytes());
    }
    let out = all_of(child.stdout.take().context("no stdout")?);
    let err = child.stderr.take().map(all_of);
    let answer = match out.recv_timeout(how.time) {
        Ok(Ok(bytes)) if bytes.len() as u64 > MAX_ANSWER => Err("answered with too much"),
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(_)) => Err("couldn't be read"),
        Err(_) => Err("didn't answer in time"),
    };
    // It answered; let it finish by itself.
    if let Ok(out) = &answer {
        while Instant::now() < until {
            if let Some(status) = child.try_wait()? {
                let err = err.and_then(|e| e.recv_timeout(MOMENT).ok()?.ok());
                return Ok(Said {
                    out: out.clone(),
                    err: err.unwrap_or_default(),
                    code: status.code(),
                });
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    end(&mut child);
    bail!(
        "{name} {}.",
        answer.err().unwrap_or("didn't finish in time")
    )
}

/// Read a pipe to its end, or to one byte more than [`MAX_ANSWER`]. The
/// thread isn't joined: something the add-on started can keep the pipe open
/// after it is gone.
fn all_of(from: impl Read + Send + 'static) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (send, got) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let r = from.take(MAX_ANSWER + 1).read_to_end(&mut bytes);
        let _ = send.send(r.map(|_| bytes));
    });
    got
}

/// Start the program for work that takes a while, below normal priority so
/// the PC stays usable. `prepare` runs once it is sure to be started, and
/// gives what the program gets as its standard input.
pub(crate) fn work(
    rules: &Rules,
    a: &Addons,
    i: &Installed,
    args: &[&OsStr],
    cwd: &Path,
    id: &str,
    prepare: impl FnOnce() -> Result<Stdio>,
) -> Result<Child> {
    rules.spawn(a, i, false, |c| {
        c.args(args).current_dir(cwd).env(RUN_VAR, id);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
        }
        c.stdin(prepare()?);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_windows_blocks_is_said_to_be_blocked() {
        let says = |code| start_error("Tool", &std::io::Error::from_raw_os_error(code)).to_string();
        for code in [4551, 1260] {
            let s = says(code);
            assert!(s.contains("Windows blocked Tool"), "{s}");
            assert!(s.contains("Smart App Control"), "{s}");
        }
        assert!(says(225).contains("virus protection blocked Tool"));
        // Any other keeps Windows' own words.
        let s = says(2);
        assert!(s.starts_with("Tool couldn't be started: "), "{s}");
        assert!(s.contains("os error 2"), "{s}");
    }
}
