//! Who is connected (research §28.5): which installed add-on, and whether
//! it may be let in at all.
//!
//! The proof of the token only shows that a client could read the discovery
//! file. So after a good hello the channel asks the OS which process owns the
//! client's end of the socket, where its program is and when it started, and
//! compares that with the add-ons that may connect now ([`Live`]): the same
//! path, started after that install, the same size and SHA-256. Anything
//! else is turned away with a [`Shut`] and hears nothing of the demo.
//! Nothing the client sends (its `client` name, …) takes part.
//!
//! **Why the start time.** After an update, Windows still gives a running old
//! program the path it was started from, where the new file now is, and the
//! hash is that file's. Only when it started tells them apart.
//!
//! Evidence on Windows (all through `std::process`, since the workspace
//! forbids `unsafe`):
//! - `netstat -ano -p TCP`: the owning PID of the connection row whose
//!   local address is the client's end and whose foreign address is ours.
//!   Exactly one row must match.
//! - PowerShell `Get-CimInstance Win32_Process -Filter "ProcessId=<pid>"`:
//!   `ExecutablePath` and `CreationDate`. A process created after the
//!   connection was accepted is a reused PID and is refused.
//! - The file is opened without write or delete sharing, hashed with ring,
//!   then `netstat` is asked again: the same PID must still own the row.
//!
//! Only integers Sightline produced are passed to those programs, by full
//! path under `%SystemRoot%\System32`, with no window, under one deadline
//! for everything, and their output is capped.
//!
//! Limits (not solved here): a program running as the same Windows user can
//! write into the add-ons folder, start the installed program with its own
//! arguments, or write into its memory, so this protects against other
//! add-ons and stray clients, not against malware already running as the user.
//! Starting CS2 is still approved in Sightline each time.

use std::io::{self, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use sightline_addons::live::{Ask, Live, LiveProgram};
use sightline_remote::{Refusal, RefusalKind};

use super::text::hex;

/// The largest program file hashed.
pub const MAX_EXE_BYTES: u64 = 512 << 20;

/// What an add-on may do beyond looking. Read from the list again at every
/// request, so a switch counts from the next one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grants {
    /// Send player names, custom names and SteamIDs.
    pub names: bool,
    /// Move the playhead and the camera.
    pub steer: bool,
    /// Change paths, keys and shots.
    pub edit: bool,
}

impl Grants {
    /// Editing includes moving.
    pub fn allows(self, ask: Ask) -> bool {
        match ask {
            Ask::Move => self.steer || self.edit,
            Ask::Edit => self.edit,
        }
    }
}

/// The installed program a connection was shown to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    /// [`LiveProgram::install`]: another one after every update and repair,
    /// so an open connection never outlives its install.
    pub install: String,
    program: PathBuf,
}

#[cfg(test)]
impl Verified {
    /// The program of [`super::live::test_program`].
    pub fn test(install: &str) -> Self {
        Self {
            install: install.into(),
            program: super::live::test_program(install).program,
        }
    }
}

/// Why a program isn't let in. The add-on goes by the code
/// (`sightline_remote`, "Who is let in").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shut {
    /// A withdrawn older copy still runs, of this install.
    OldCopyRuns(String),
    /// Started before this install.
    RestartNeeded(String),
    /// The file isn't the one of this install.
    Changed(String),
    NotInstalled,
    /// It is being installed, or wasn't checked yet.
    Unchecked,
    /// The check itself failed.
    Failed(Why),
}

impl Shut {
    /// For the log.
    pub fn why(&self) -> String {
        match self {
            Self::Failed(why) => format!("{why:?}"),
            _ => self.refusal().code,
        }
    }

    pub fn refusal(&self) -> Refusal {
        use RefusalKind::{Internal, Unauthorized};
        let (kind, code, text) = match self {
            Self::OldCopyRuns(_) => (
                Unauthorized,
                "old_copy_runs",
                "an older copy of this add-on is still running",
            ),
            Self::RestartNeeded(_) => (
                Unauthorized,
                "restart_needed",
                "this copy was started before the add-on was updated",
            ),
            Self::Changed(_) => (
                Unauthorized,
                "changed",
                "this program isn't the one that was installed",
            ),
            Self::NotInstalled => (
                Unauthorized,
                "not_installed",
                "this program isn't an add-on that is on",
            ),
            Self::Unchecked | Self::Failed(_) => (
                Internal,
                "not_checked",
                "Sightline couldn't check this add-on",
            ),
        };
        Refusal::coded(kind, code, text)
    }
}

/// The installed program `who` is, while it may still connect.
pub fn find<'a>(live: &'a Live, who: &Verified) -> Result<&'a LiveProgram, Shut> {
    match live.programs.iter().find(|p| p.install == who.install) {
        Some(p) if p.old_runs => Err(Shut::OldCopyRuns(p.install.clone())),
        Some(p) => Ok(p),
        // On its way to another version, or gone.
        None if live
            .unchecked
            .iter()
            .any(|p| path_key(p) == path_key(&who.program)) =>
        {
            Err(Shut::Unchecked)
        }
        None => Err(Shut::NotInstalled),
    }
}

/// What it may do.
pub fn grants(p: &LiveProgram) -> Grants {
    Grants {
        names: p.may_names,
        steer: p.may_move,
        edit: p.may_edit,
    }
}

/// A process the OS says owns a socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessFacts {
    pub path: PathBuf,
    pub created: SystemTime,
}

/// Why the check failed (logged, never sent).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    NoList,
    NoOwner,
    Ambiguous,
    OwnProcess,
    NoProcess,
    TooYoung,
    Unreadable,
    OwnerChanged,
    Deadline,
    Unsupported,
}

/// What the OS says. Behind a trait so the checks are tested with fakes.
pub trait Evidence: Send + Sync {
    /// The PID owning the TCP connection from `client` (its local end) to
    /// `server`. `Err(Ambiguous)` unless exactly one row matches.
    fn socket_owner(
        &self,
        client: SocketAddr,
        server: SocketAddr,
        deadline: Instant,
    ) -> Result<u32, Why>;
    fn process(&self, pid: u32, deadline: Instant) -> Result<ProcessFacts, Why>;
    /// SHA-256 (hex) and length of the file, read without letting anyone
    /// write or delete it meanwhile.
    fn hash(&self, path: &Path) -> Result<(String, u64), Why> {
        hash_file(path, MAX_EXE_BYTES).map_err(|_| Why::Unreadable)
    }
    /// Comparable form of a path.
    fn key(&self, path: &Path) -> String {
        path_key(path)
    }
}

/// Which installed program is on the other end of a connection.
/// `accepted` is when the connection was accepted.
pub fn verify(
    ev: &dyn Evidence,
    live: &Live,
    client: SocketAddr,
    server: SocketAddr,
    accepted: SystemTime,
    deadline: Instant,
) -> Result<Verified, Shut> {
    let failed = |why| Err(Shut::Failed(why));
    let late = || Instant::now() >= deadline;
    if !client.ip().is_loopback() || !server.ip().is_loopback() {
        return failed(Why::NoOwner);
    }
    let pid = ev
        .socket_owner(client, server, deadline)
        .map_err(Shut::Failed)?;
    if pid == std::process::id() {
        return failed(Why::OwnProcess);
    }
    if pid <= 4 {
        return failed(Why::NoOwner);
    }
    if late() {
        return failed(Why::Deadline);
    }
    let facts = ev.process(pid, deadline).map_err(Shut::Failed)?;
    let key = ev.key(&facts.path);
    if key.is_empty() {
        return failed(Why::NoProcess);
    }
    let Some(p) = live.programs.iter().find(|p| ev.key(&p.program) == key) else {
        return Err(if live.unchecked.iter().any(|u| ev.key(u) == key) {
            Shut::Unchecked
        } else {
            Shut::NotInstalled
        });
    };
    if p.old_runs {
        return Err(Shut::OldCopyRuns(p.install.clone()));
    }
    // Before the file is hashed: that one is the new version's, whoever runs.
    // A start in the future means the clock was set back since, so there is
    // no telling.
    if facts.created <= p.since || facts.created > SystemTime::now() {
        return Err(Shut::RestartNeeded(p.install.clone()));
    }
    // The PID was handed on after the connection was made.
    if facts.created > accepted {
        return failed(Why::TooYoung);
    }
    if late() {
        return failed(Why::Deadline);
    }
    let (sha, size) = ev.hash(&facts.path).map_err(Shut::Failed)?;
    if late() {
        return failed(Why::Deadline);
    }
    // The same process still holds the connection (it didn't exit and
    // hand its PID on while the file was hashed).
    let owner = ev.socket_owner(client, server, deadline);
    if owner.map_err(Shut::Failed)? != pid {
        return failed(Why::OwnerChanged);
    }
    if p.size != size || p.sha256 != sha {
        return Err(Shut::Changed(p.install.clone()));
    }
    Ok(Verified {
        install: p.install.clone(),
        program: p.program.clone(),
    })
}

/// SHA-256 (lowercase hex) and length of a file of at most `max` bytes.
/// On Windows the file is opened sharing reads only, so it can't be
/// written, renamed or deleted while it is hashed.
pub fn hash_file(path: &Path, max: u64) -> io::Result<(String, u64)> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only.
        opts.share_mode(0x1);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err(io::Error::other("not a file, or too large"));
    }
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut read = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let mut r = file.take(max + 1);
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        ctx.update(&buf[..n]);
    }
    if read > max || read != meta.len() {
        return Err(io::Error::other("the file changed while it was read"));
    }
    Ok((hex(ctx.finish().as_ref()), read))
}

/// `\\?\C:\x` → `C:\x`, `\\?\UNC\s\x` → `\\s\x`.
fn plain(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// A path in a form two spellings of one file share: canonical where the
/// file exists (links, `..` and short names resolved), without the
/// verbatim prefix, backslashes, case folded as Windows does for ASCII.
pub fn path_key(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        return String::new();
    }
    let p = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = plain(&p).to_string_lossy().replace('/', "\\");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// The real evidence for this OS.
pub fn system() -> std::sync::Arc<dyn Evidence> {
    std::sync::Arc::new(System)
}

struct System;

#[cfg(windows)]
impl Evidence for System {
    fn socket_owner(
        &self,
        client: SocketAddr,
        server: SocketAddr,
        deadline: Instant,
    ) -> Result<u32, Why> {
        let exe = system32("NETSTAT.EXE").ok_or(Why::Unsupported)?;
        let out = run(&exe, &["-ano", "-p", "TCP"], deadline, 8 << 20)?;
        owner_from_netstat(&String::from_utf8_lossy(&out), client, server)
    }

    fn process(&self, pid: u32, deadline: Instant) -> Result<ProcessFacts, Why> {
        let exe = system32(r"WindowsPowerShell\v1.0\powershell.exe").ok_or(Why::Unsupported)?;
        let script = process_script(pid);
        let out = run(
            &exe,
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Restricted",
                "-Command",
                &script,
            ],
            deadline,
            64 * 1024,
        )?;
        facts_from_powershell(&String::from_utf8_lossy(&out))
    }
}

/// `pid` is the only value put in, and it is a number. Only what PowerShell's
/// Constrained Language Mode allows, which a company's policy can switch on:
/// no methods but those of its core types, such as `DateTime`
/// (<https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_language_modes>).
#[cfg(windows)]
fn process_script(pid: u32) -> String {
    format!(
        "$p = Get-CimInstance -ClassName Win32_Process -Filter 'ProcessId={pid}'; \
         if ($p -and $p.ExecutablePath -and $p.CreationDate) {{ \
         $p.CreationDate.ToFileTimeUtc(); $s = $p.ExecutablePath; \
         -join $(for ($i = 0; $i -lt $s.Length; $i++) {{ '{{0:x4}}' -f [int]$s[$i] }}) }}"
    )
}

#[cfg(not(windows))]
impl Evidence for System {
    fn socket_owner(&self, _: SocketAddr, _: SocketAddr, _: Instant) -> Result<u32, Why> {
        Err(Why::Unsupported)
    }
    fn process(&self, _: u32, _: Instant) -> Result<ProcessFacts, Why> {
        Err(Why::Unsupported)
    }
}

#[cfg(windows)]
fn system32(rel: &str) -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot")?;
    let p = PathBuf::from(root).join("System32").join(rel);
    p.is_file().then_some(p)
}

/// Runs a program with no window and no input; its output (at most `cap`
/// bytes) if it exits successfully before `deadline`, else it is killed.
#[cfg(windows)]
fn run(exe: &Path, args: &[&str], deadline: Instant, cap: u64) -> Result<Vec<u8>, Why> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|_| Why::Unsupported)?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Why::Unsupported);
    };
    // Read on another thread so a full pipe can't stall the child while
    // this one watches the deadline.
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::Builder::new()
        .name("sightline-remote-evidence".into())
        .spawn(move || {
            let mut out = Vec::new();
            let r = (&mut stdout).take(cap + 1).read_to_end(&mut out);
            let _ = tx.send(r.ok().filter(|_| out.len() as u64 <= cap).map(|_| out));
        });
    if reader.is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Why::Unsupported);
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => break None,
        }
    };
    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Why::Deadline);
    };
    let wait = deadline.saturating_duration_since(Instant::now());
    let out = rx
        .recv_timeout(wait.max(Duration::from_millis(50)))
        .ok()
        .flatten();
    match out {
        Some(out) if status.success() => Ok(out),
        _ => Err(Why::NoProcess),
    }
}

/// The PID on the one `netstat -ano` row from `client` to `server`.
pub fn owner_from_netstat(text: &str, client: SocketAddr, server: SocketAddr) -> Result<u32, Why> {
    let mut found = None;
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        // Proto, Local, Foreign, State, PID.
        if f.len() != 5 || !f[0].eq_ignore_ascii_case("TCP") {
            continue;
        }
        let (Ok(local), Ok(foreign)) = (f[1].parse::<SocketAddr>(), f[2].parse::<SocketAddr>())
        else {
            continue;
        };
        if local != client || foreign != server {
            continue;
        }
        let pid = f[4].parse::<u32>().map_err(|_| Why::Ambiguous)?;
        if found.replace(pid).is_some() {
            return Err(Why::Ambiguous);
        }
    }
    found.ok_or(Why::NoOwner)
}

/// FILETIME (100 ns since 1601) and the UTF-16 path in hex, one per line.
pub fn facts_from_powershell(text: &str) -> Result<ProcessFacts, Why> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let (Some(time), Some(path), None) = (lines.next(), lines.next(), lines.next()) else {
        return Err(Why::NoProcess);
    };
    let ft: u64 = time.parse().map_err(|_| Why::NoProcess)?;
    let created = filetime(ft).ok_or(Why::NoProcess)?;
    let units = unhex(path).ok_or(Why::NoProcess)?;
    let path = String::from_utf16(&units).map_err(|_| Why::NoProcess)?;
    if path.is_empty() || path.contains('\0') {
        return Err(Why::NoProcess);
    }
    Ok(ProcessFacts {
        path: PathBuf::from(path),
        created,
    })
}

fn unhex(s: &str) -> Option<Vec<u16>> {
    if !s.len().is_multiple_of(4) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(4)
        .map(|i| u16::from_str_radix(s.get(i..i + 4)?, 16).ok())
        .collect()
}

fn filetime(ft: u64) -> Option<SystemTime> {
    const UNIX_AT: u64 = 11_644_473_600 * 10_000_000;
    let since = ft.checked_sub(UNIX_AT)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_nanos(since.checked_mul(100)?))
}

#[cfg(test)]
mod tests {
    use super::super::live::test_program;
    use super::*;
    use std::sync::Mutex;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    /// Answers from a script; `owners` is popped per `socket_owner` call.
    struct Fake {
        owners: Mutex<Vec<Result<u32, Why>>>,
        facts: Result<ProcessFacts, Why>,
        hash: Result<(String, u64), Why>,
    }

    impl Evidence for Fake {
        fn socket_owner(&self, _: SocketAddr, _: SocketAddr, _: Instant) -> Result<u32, Why> {
            let mut o = self.owners.lock().unwrap();
            if o.is_empty() {
                Err(Why::NoOwner)
            } else {
                o.remove(0)
            }
        }
        fn process(&self, _: u32, _: Instant) -> Result<ProcessFacts, Why> {
            self.facts.clone()
        }
        fn hash(&self, _: &Path) -> Result<(String, u64), Why> {
            self.hash.clone()
        }
        fn key(&self, p: &Path) -> String {
            p.to_string_lossy().to_lowercase()
        }
    }

    fn sha(c: char) -> String {
        std::iter::repeat_n(c, 64).collect()
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    /// Installed at 1000; the connection came at 2000.
    fn program() -> LiveProgram {
        test_program(&"ab".repeat(16))
    }

    fn list() -> Live {
        Live {
            programs: vec![program()],
            unchecked: vec![r"C:\AddOns\b\new.exe".into()],
        }
    }

    /// Everything right: started at 1500.
    fn fake() -> Fake {
        Fake {
            owners: Mutex::new(vec![Ok(4242), Ok(4242)]),
            facts: Ok(ProcessFacts {
                path: r"c:\addons\A\LIVE.exe".into(),
                created: at(1500),
            }),
            hash: Ok((sha('a'), 10)),
        }
    }

    fn started(path: &str, created: SystemTime) -> Fake {
        Fake {
            facts: Ok(ProcessFacts {
                path: path.into(),
                created,
            }),
            ..fake()
        }
    }

    fn check(f: &Fake, live: &Live) -> Result<Verified, Shut> {
        let deadline = Instant::now() + Duration::from_secs(5);
        verify(f, live, addr(50000), addr(60000), at(2000), deadline)
    }

    fn id() -> String {
        program().install
    }

    #[test]
    fn the_installed_program_is_let_in() {
        let who = check(&fake(), &list()).unwrap();
        assert_eq!(who.install, id());
        assert_eq!(find(&list(), &who).unwrap().name, "Assistant");
    }

    /// The right path and the right file, but the process is older than this
    /// install: it runs the version before.
    #[test]
    fn a_copy_from_before_the_update_has_to_be_restarted() {
        let path = r"C:\AddOns\a\live.exe";
        let restart = Err(Shut::RestartNeeded(id()));
        assert_eq!(check(&started(path, at(999)), &list()), restart);
        assert_eq!(check(&started(path, at(1000)), &list()), restart);
        assert!(check(&started(path, at(1001)), &list()).is_ok());
        // The clock was set back since it started.
        let ahead = SystemTime::now() + Duration::from_secs(3600);
        assert_eq!(check(&started(path, ahead), &list()), restart);
        // Decided without the file, which can't always be read then.
        let f = Fake {
            hash: Err(Why::Unreadable),
            ..started(path, at(999))
        };
        assert_eq!(check(&f, &list()), restart);
    }

    #[test]
    fn a_withdrawn_copy_that_runs_shuts_everybody_out() {
        let mut live = list();
        live.programs[0].old_runs = true;
        let shut = Shut::OldCopyRuns(id());
        assert_eq!(check(&fake(), &live), Err(shut.clone()));
        // Before anything else about it is looked at.
        let old = started(r"C:\AddOns\a\live.exe", at(999));
        assert_eq!(check(&old, &live), Err(shut.clone()));
        // And one that is connected already.
        let who = check(&fake(), &list()).unwrap();
        assert_eq!(find(&live, &who), Err(shut));
    }

    #[test]
    fn another_file_or_another_program_is_turned_away() {
        for hash in [(sha('b'), 10), (sha('a'), 11)] {
            let f = Fake {
                hash: Ok(hash),
                ..fake()
            };
            assert_eq!(check(&f, &list()), Err(Shut::Changed(id())));
        }
        let other = started(r"C:\Other\live.exe", at(1500));
        assert_eq!(check(&other, &list()), Err(Shut::NotInstalled));
        let new = started(r"C:\AddOns\b\new.exe", at(1500));
        assert_eq!(check(&new, &list()), Err(Shut::Unchecked));
        assert_eq!(check(&fake(), &Live::default()), Err(Shut::NotInstalled));
    }

    #[test]
    fn a_check_that_fails_lets_nobody_in() {
        let owners = |o: Vec<Result<u32, Why>>| Fake {
            owners: Mutex::new(o),
            ..fake()
        };
        let own = std::process::id();
        for (f, why) in [
            (owners(vec![Err(Why::NoOwner)]), Why::NoOwner),
            (owners(vec![Err(Why::Ambiguous)]), Why::Ambiguous),
            (owners(vec![Ok(own)]), Why::OwnProcess),
            (owners(vec![Ok(4)]), Why::NoOwner),
            (owners(vec![Ok(4242), Ok(5555)]), Why::OwnerChanged),
            // A PID handed on after the connection was accepted.
            (started(r"C:\AddOns\a\live.exe", at(2001)), Why::TooYoung),
            (started("", at(1500)), Why::NoProcess),
            (
                Fake {
                    facts: Err(Why::Deadline),
                    ..fake()
                },
                Why::Deadline,
            ),
            (
                Fake {
                    hash: Err(Why::Unreadable),
                    ..fake()
                },
                Why::Unreadable,
            ),
        ] {
            assert_eq!(check(&f, &list()), Err(Shut::Failed(why)));
        }
        let now = Instant::now();
        let r = verify(&fake(), &list(), addr(1), addr(2), at(2000), now);
        assert_eq!(r, Err(Shut::Failed(Why::Deadline)));
    }

    #[test]
    fn an_install_that_went_takes_its_connection_along() {
        let who = check(&fake(), &list()).unwrap();
        let mut live = list();
        // Updated: the same path, another install.
        live.programs[0].install = "cd".repeat(16);
        assert_eq!(find(&live, &who), Err(Shut::NotInstalled));
        // While it is being updated.
        live.programs.clear();
        live.unchecked.push(program().program);
        assert_eq!(find(&live, &who), Err(Shut::Unchecked));
    }

    #[test]
    fn each_switch_alone() {
        let on = |f: fn(&mut LiveProgram)| {
            let mut p = program();
            f(&mut p);
            let g = grants(&p);
            (g.allows(Ask::Move), g.allows(Ask::Edit), g.names)
        };
        assert_eq!(grants(&program()), Grants::default());
        assert_eq!(on(|p| p.may_move = true), (true, false, false));
        assert_eq!(on(|p| p.may_edit = true), (true, true, false));
        assert_eq!(on(|p| p.may_names = true), (false, false, true));
    }

    /// The codes both sides agreed on (`sightline_remote`, "Who is let in").
    #[test]
    fn the_codes_are_the_agreed_ones() {
        use RefusalKind::{Internal, Unauthorized};
        let i = String::new;
        for (shut, kind, code) in [
            (Shut::OldCopyRuns(i()), Unauthorized, "old_copy_runs"),
            (Shut::RestartNeeded(i()), Unauthorized, "restart_needed"),
            (Shut::Changed(i()), Unauthorized, "changed"),
            (Shut::NotInstalled, Unauthorized, "not_installed"),
            (Shut::Unchecked, Internal, "not_checked"),
            (Shut::Failed(Why::Deadline), Internal, "not_checked"),
        ] {
            let r = shut.refusal();
            assert_eq!((r.kind, r.code.as_str()), (kind, code));
        }
    }

    #[test]
    fn netstat_rows_are_matched_exactly() {
        let text = "\r\nActive Connections\r\n\r\n  Proto  Local Address          Foreign Address        State           PID\r\n  \
            TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1796\r\n  \
            TCP    127.0.0.1:60000        127.0.0.1:50000        ESTABLISHED     111\r\n  \
            TCP    127.0.0.1:50000        127.0.0.1:60000        ESTABLISHED     4242\r\n  \
            TCP    127.0.0.1:50001        127.0.0.1:60000        ESTABLISHED     999\r\n  \
            TCP    [::1]:50000            [::1]:60000            ESTABLISHED     1\r\n";
        assert_eq!(owner_from_netstat(text, addr(50000), addr(60000)), Ok(4242));
        assert_eq!(
            owner_from_netstat(text, addr(50002), addr(60000)),
            Err(Why::NoOwner)
        );
        let twice = format!(
            "{text}  TCP    127.0.0.1:50000        127.0.0.1:60000        TIME_WAIT       0\r\n"
        );
        assert_eq!(
            owner_from_netstat(&twice, addr(50000), addr(60000)),
            Err(Why::Ambiguous)
        );
        let bad = "  TCP    127.0.0.1:50000        127.0.0.1:60000        ESTABLISHED     x\r\n";
        assert_eq!(
            owner_from_netstat(bad, addr(50000), addr(60000)),
            Err(Why::Ambiguous)
        );
    }

    #[test]
    fn powershell_output_is_read_strictly() {
        // 2020-01-01T00:00:00Z and "C:\Program Files\é.exe".
        let path = r"C:\Program Files\é語😀.exe";
        let coded: String = path.encode_utf16().map(|u| format!("{u:04x}")).collect();
        let ok = format!("132223104000000000\r\n{coded}\r\n");
        let f = facts_from_powershell(&ok).unwrap();
        assert_eq!(f.path, PathBuf::from(path));
        assert_eq!(
            f.created,
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800)
        );
        for bad in [
            String::new(),
            "132223104000000000\r\n".into(),
            format!("x\r\n{coded}\r\n"),
            format!("132223104000000000\r\n{coded}\r\nextra\r\n"),
            "132223104000000000\r\n004!\r\n".into(),
            "132223104000000000\r\n+041\r\n".into(),
            "132223104000000000\r\n00410\r\n".into(),
            "132223104000000000\r\n0000\r\n".into(),
            // Half of a pair.
            "132223104000000000\r\nd83d\r\n".into(),
            "1\r\n0041\r\n".into(),
        ] {
            assert!(facts_from_powershell(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn files_are_hashed_and_capped() {
        let dir = std::env::temp_dir().join(format!("sightline-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("addon.exe");
        std::fs::write(&f, b"abc").unwrap();
        let (h, n) = hash_file(&f, 100).unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            h,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(hash_file(&f, 2).is_err());
        assert!(hash_file(&dir, 100).is_err());
        // Two spellings of one file have one key.
        let other = dir.join(".").join("ADDON.EXE");
        if cfg!(windows) {
            assert_eq!(path_key(&other), path_key(&f));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real OS evidence, on this test process's own connection:
    /// `cargo test -p sightline-app real_evidence -- --ignored --nocapture`.
    #[cfg(windows)]
    #[test]
    #[ignore = "runs netstat and PowerShell"]
    fn real_evidence_finds_this_process() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let (mine, theirs) = (client.local_addr().unwrap(), client.peer_addr().unwrap());
        let ev = system();
        let t = Instant::now();
        let deadline = t + Duration::from_secs(20);
        let pid = ev.socket_owner(mine, theirs, deadline).unwrap();
        let netstat = t.elapsed();
        assert_eq!(pid, std::process::id());
        let facts = ev.process(pid, deadline).unwrap();
        let cim = t.elapsed() - netstat;
        // The same where a policy restricts PowerShell.
        let shell = system32(r"WindowsPowerShell\v1.0\powershell.exe").unwrap();
        let script = format!(
            "$ExecutionContext.SessionState.LanguageMode = 'ConstrainedLanguage'; {}",
            process_script(pid)
        );
        let args = [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ];
        let out = run(&shell, &args, deadline, 64 * 1024).unwrap();
        let same = facts_from_powershell(&String::from_utf8_lossy(&out)).unwrap();
        assert_eq!((&same.path, same.created), (&facts.path, facts.created));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(ev.key(&facts.path), path_key(&exe));
        assert!(facts.created <= SystemTime::now());
        let (sha, size) = ev.hash(&facts.path).unwrap();
        assert_eq!((sha, size), hash_file(&exe, MAX_EXE_BYTES).unwrap());
        println!(
            "netstat {netstat:?}, process {cim:?}, all {:?}",
            t.elapsed()
        );
    }
}
