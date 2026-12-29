//! Sightline's log, also written to a file (owner, 2026-12-21), so the
//! installed `windowed` build, which has no console, still leaves a log a
//! user can send.
//!
//! One file per run, `%LOCALAPPDATA%\Sightline\logs\sightline-<YYYYMMDD-HHMMSS>-<pid>.log`
//! (the time is UTC; the process id keeps two Sightlines started in the same
//! second apart). At startup the newest [`KEEP`] are kept and older ones
//! removed; only files named that way, in that folder, are ever removed.
//!
//! It is Bevy's own logger: [`layer`] is the `LogPlugin::custom_layer`, a
//! `tracing_subscriber::fmt` layer without ANSI colours writing to the file.
//! Bevy adds it beneath its `EnvFilter`, so the file gets exactly what the
//! console gets (Bevy's default filter plus `RUST_LOG`); the console is
//! unchanged (research §32). No new dependency: `tracing_subscriber` comes
//! re-exported by `bevy::log`.
//!
//! If the folder can't be made or the file can't be opened, Sightline goes
//! on without a file and logs a warning once the logger is up ([`report`]).
//!
//! **Panics** (owner, 2026-12-21: a crash is why a user sends a log): with a
//! file open, [`log_panics`] chains a panic hook that logs the message,
//! where, the thread and a backtrace through `error!` (so into the file,
//! redacted like every line), then calls the hook before it (Bevy's or
//! std's, which still prints to stderr).
//!
//! **Personal data:** the log stays local and is never published. Log lines
//! name players by their index, never by name or SteamID; a demo's path may
//! appear (AGENTS.md, personal data). A Steam account folder in a path
//! (`userdata\<account>\`, CS2's settings files) converts straight to the
//! user's SteamID64, so the file's writer replaces its number with
//! `<account>` in every line ([`redact_accounts`]).
//!
//! The file is opened without delete sharing, so another Sightline's
//! retention can't remove a log still being written ([`prune`] skips it).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::log::BoxedLayer;
use bevy::log::tracing_subscriber;
use bevy::prelude::{App, Res, Resource, error, info, warn};

/// Log files kept at startup, this run's included.
pub const KEEP: usize = 10;

const PREFIX: &str = "sightline-";
const SUFFIX: &str = ".log";

/// `%LOCALAPPDATA%\Sightline\logs`, else the temp folder's `Sightline\logs`.
pub fn logs_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Sightline")
        .join("logs")
}

/// This run's log file name: `sightline-<YYYYMMDD-HHMMSS>-<pid>.log`, the
/// time `unix_secs` in UTC.
pub fn file_name(unix_secs: u64, pid: u32) -> String {
    let (y, mo, d, h, mi, s) = utc(unix_secs);
    format!("{PREFIX}{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}-{pid}{SUFFIX}")
}

/// What a log file's name says, for ordering: (date, time, pid). `None` for
/// any other name, which is never touched.
fn parse_name(name: &str) -> Option<(u32, u32, u32)> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
    let mut parts = rest.split('-');
    let (date, time, pid) = (parts.next()?, parts.next()?, parts.next()?);
    let digits = |s: &str, n: usize| {
        (s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    let pid_ok = !pid.is_empty() && pid.len() <= 10 && pid.bytes().all(|b| b.is_ascii_digit());
    if parts.next().is_some() || !pid_ok {
        return None;
    }
    Some((digits(date, 8)?, digits(time, 6)?, pid.parse().ok()?))
}

/// Remove all but the newest `keep` log files in `dir` (newest by the time
/// in their names, then the process id). Other files and folders are left
/// alone, and so is a log another Sightline still has open (it can't be
/// deleted). Returns how many were removed.
pub fn prune(dir: &Path, keep: usize) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut logs: Vec<((u32, u32, u32), PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| Some((parse_name(&e.file_name().to_string_lossy())?, e.path())))
        .collect();
    logs.sort_by_key(|l| std::cmp::Reverse(l.0));
    logs.iter()
        .skip(keep)
        .filter(|(_, p)| fs::remove_file(p).is_ok())
        .count()
}

/// Make `dir` and a new log file in it for this run.
/// Never over an existing file; on Windows shared for reading and writing
/// but not deleting, so it can't be removed while this run writes it.
pub fn open(dir: &Path, unix_secs: u64, pid: u32) -> std::io::Result<(PathBuf, File)> {
    fs::create_dir_all(dir)?;
    let path = dir.join(file_name(unix_secs, pid));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, without FILE_SHARE_DELETE.
        options.share_mode(0x1 | 0x2);
    }
    let file = options.open(&path)?;
    Ok((path, file))
}

/// Replace the number in every Steam account folder in `text`
/// (`userdata\<digits>`, or with `/`, any case, whatever follows but a
/// letter) with `<account>`.
pub fn redact_accounts(text: &str) -> std::borrow::Cow<'_, str> {
    const KEY: &str = "userdata";
    let lower = text.to_ascii_lowercase();
    if !lower.contains(KEY) {
        return text.into();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(at) = lower[from..].find(KEY).map(|i| i + from) {
        let sep = at + KEY.len();
        from = sep;
        if !matches!(bytes.get(sep), Some(b'\\' | b'/')) {
            continue;
        }
        let digits = bytes[sep + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        let end = sep + 1 + digits;
        if digits == 0 || bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
            continue;
        }
        out.push_str(&text[last..sep + 1]);
        out.push_str("<account>");
        last = end;
        from = end;
    }
    out.push_str(&text[last..]);
    out.into()
}

/// The log file's writer: one event at a time, Steam account numbers
/// replaced ([`redact_accounts`]).
struct Redacted(Mutex<File>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Redacted {
    type Writer = RedactedLine<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactedLine(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// `fmt` formats each event whole and writes it at once, so each `write`
/// is a whole line.
struct RedactedLine<'a>(MutexGuard<'a, File>);

impl Write for RedactedLine<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let text = String::from_utf8_lossy(buf);
        self.0.write_all(redact_accounts(&text).as_bytes())?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// What became of this run's log file, for [`report`].
#[derive(Resource, Debug)]
pub struct LogFile {
    pub path: Result<PathBuf, String>,
    /// Older log files removed at startup.
    pub removed: usize,
}

/// `LogPlugin::custom_layer`: this run's log file, or none if it can't be
/// opened (the reason is kept for [`report`]).
pub fn layer(app: &mut App) -> Option<BoxedLayer> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = logs_dir();
    let (record, layer) = file_layer(&dir, now, std::process::id());
    if layer.is_some() {
        log_panics();
    }
    app.insert_resource(record);
    layer
}

/// Log every panic through `error!` (so into the file) before the hook that
/// was set before this one runs.
fn log_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let line = panic_line(
            payload_text(info.payload()),
            info.location().map(ToString::to_string).as_deref(),
            thread.name(),
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        error!(target: "panic", "{line}");
        before(info);
    }));
}

/// A panic's message: its `&str` or `String` payload, else a placeholder.
fn payload_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

/// The logged line for a panic.
fn panic_line(message: &str, at: Option<&str>, thread: Option<&str>, backtrace: &str) -> String {
    format!(
        "Sightline panicked in thread '{}' at {}: {message}\nbacktrace:\n{backtrace}",
        thread.unwrap_or("<unnamed>"),
        at.unwrap_or("an unknown place"),
    )
}

/// [`layer`] for a given folder, time and process id.
fn file_layer(dir: &Path, unix_secs: u64, pid: u32) -> (LogFile, Option<BoxedLayer>) {
    match open(dir, unix_secs, pid) {
        Ok((path, file)) => {
            let removed = prune(dir, KEEP);
            let layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(Redacted(Mutex::new(file)));
            (
                LogFile {
                    path: Ok(path),
                    removed,
                },
                Some(Box::new(layer)),
            )
        }
        Err(e) => (
            LogFile {
                path: Err(format!("{}: {e}", dir.display())),
                removed: 0,
            },
            None,
        ),
    }
}

/// Once the logger is up: say where the log goes, or why there is no file.
pub fn report(file: Option<Res<LogFile>>) {
    match file.as_deref().map(|f| (&f.path, f.removed)) {
        Some((Ok(p), removed)) => {
            info!("log file: {}", p.display());
            if removed > 0 {
                info!("removed {removed} older log file(s)");
            }
        }
        Some((Err(why), _)) => warn!("no log file this run: {why}"),
        None => {}
    }
}

/// Unix seconds as UTC (year, month, day, hour, minute, second), from
/// Howard Hinnant's `civil_from_days`.
pub fn utc(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn a_log_file_is_named_by_its_utc_time_and_process_id() {
        assert_eq!(file_name(0, 1), "sightline-19700101-000000-1.log");
        // 2026-12-21 09:30:05 UTC.
        assert_eq!(
            file_name(1_797_845_405, 4321),
            "sightline-20261221-093005-4321.log"
        );
        // A leap day.
        assert_eq!(
            file_name(1_709_251_199, 7),
            "sightline-20240229-235959-7.log"
        );
        assert_eq!(
            parse_name("sightline-20261221-093005-4321.log"),
            Some((20_261_221, 93_005, 4321))
        );
        for other in [
            "sightline-20261221-093005.log",
            "sightline-2026122-093005-1.log",
            "sightline-20261221-093005-1.log.bak",
            "sightline-20261221-093005-x.log",
            "sightline-20261221-093005-1-2.log",
            "notes.txt",
            "Sightline-20261221-093005-1.log",
        ] {
            assert_eq!(parse_name(other), None, "{other}");
        }
    }

    #[test]
    fn the_newest_ten_logs_are_kept_and_nothing_else_is_touched() {
        let dir = TestDir::new("log-prune");
        let names: Vec<String> = (0..12u64)
            .map(|i| file_name(1_798_000_000 + i * 60, 100))
            .collect();
        for n in &names {
            fs::write(dir.join(n), "x").unwrap();
        }
        fs::write(dir.join("readme.txt"), "keep me").unwrap();
        fs::create_dir(dir.join("sightline-20000101-000000-1.log")).unwrap();
        assert_eq!(prune(&dir, KEEP), 2);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(dir.join(n).is_file(), i >= 2, "{n}");
        }
        assert!(dir.join("readme.txt").is_file());
        assert!(dir.join("sightline-20000101-000000-1.log").is_dir());
        assert_eq!(prune(&dir, KEEP), 0);
    }

    #[test]
    fn steam_account_numbers_never_reach_the_file() {
        let line = r"put back C:\Steam\userdata\123456789\730\local\cfg\cs2_video.txt";
        assert_eq!(
            redact_accounts(line),
            r"put back C:\Steam\userdata\<account>\730\local\cfg\cs2_video.txt"
        );
        assert_eq!(
            redact_accounts("a/UserData/42/730 and userdata\\7\\x"),
            "a/UserData/<account>/730 and userdata\\<account>\\x"
        );
        // Not an account folder: left as written.
        for same in [
            "userdata",
            "userdata\\",
            "userdata\\abc\\",
            "my_userdata_7",
            "userdata7\\",
        ] {
            assert_eq!(redact_accounts(same), same);
        }
        assert_eq!(redact_accounts("userdata/99"), "userdata/<account>");
        assert_eq!(
            redact_accounts(r"couldn't open the folder C:\Steam\userdata\99. So CS2"),
            r"couldn't open the folder C:\Steam\userdata\<account>. So CS2"
        );

        // Through the writer.
        let dir = TestDir::new("log-redact");
        let (path, file) = open(&dir, 0, 1).unwrap();
        let w = Redacted(Mutex::new(file));
        use tracing_subscriber::fmt::MakeWriter;
        w.make_writer().write_all(line.as_bytes()).unwrap();
        drop(w);
        let written = fs::read_to_string(&path).unwrap();
        assert!(
            !written.contains("123456789") && written.contains("<account>"),
            "{written}"
        );
    }

    #[test]
    fn a_panic_is_logged_with_its_message_place_thread_and_backtrace() {
        let s: Box<dyn std::any::Any + Send> = Box::new("index out of range");
        assert_eq!(payload_text(s.as_ref()), "index out of range");
        let s: Box<dyn std::any::Any + Send> = Box::new(String::from("formatted 7"));
        assert_eq!(payload_text(s.as_ref()), "formatted 7");
        let s: Box<dyn std::any::Any + Send> = Box::new(7_u32);
        assert_eq!(payload_text(s.as_ref()), "(no message)");
        let line = panic_line(
            "boom",
            Some(r"src\ui.rs:12:5"),
            Some("main"),
            "   0: sightline::ui::draw",
        );
        assert!(
            line.starts_with(r"Sightline panicked in thread 'main' at src\ui.rs:12:5: boom"),
            "{line}"
        );
        assert!(
            line.ends_with("backtrace:\n   0: sightline::ui::draw"),
            "{line}"
        );
        let line = panic_line("boom", None, None, "");
        assert!(line.contains("'<unnamed>' at an unknown place"), "{line}");
        // A Steam account folder in a panic message is redacted like any line.
        let line = panic_line(r"reading C:\Steam\userdata\123\730", None, None, "");
        assert!(!redact_accounts(&line).contains("123"));
    }

    #[cfg(windows)]
    #[test]
    fn a_log_still_open_is_never_pruned() {
        let dir = TestDir::new("log-open");
        let (open_path, _file) = open(&dir, 0, 1).unwrap();
        let (closed, file) = open(&dir, 1, 1).unwrap();
        drop(file);
        assert_eq!(prune(&dir, 0), 1);
        assert!(open_path.is_file() && !closed.exists());
    }

    #[test]
    fn a_folder_that_cant_be_made_means_no_file_and_a_reason() {
        let dir = TestDir::new("log-unwritable");
        // A file where the folder should be.
        let blocked = dir.join("logs");
        fs::write(&blocked, "not a folder").unwrap();
        let (record, layer) = file_layer(&blocked, 0, 1);
        assert!(layer.is_none());
        let why = record.path.unwrap_err();
        assert!(why.contains("logs"), "{why}");
        // A folder that can: the file is there, opened once.
        let ok = dir.join("ok");
        let (record, layer) = file_layer(&ok, 0, 1);
        assert!(layer.is_some());
        assert!(record.path.unwrap().is_file());
        let (again, _) = file_layer(&ok, 0, 1);
        assert!(again.path.is_err(), "never written over");
    }
}
