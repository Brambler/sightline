//! The discovery file, `%LOCALAPPDATA%\Sightline\remote\<pid>.json`, that
//! tells an add-on the port and token (research §28.5 T8). It is written to
//! a temp name and renamed, so a reader never sees half a token; removed
//! when the listener stops; and files left by a crash are removed on the
//! next start once their process is gone.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sightline_remote::{DISCOVERY_DIR, Discovery};

/// `%LOCALAPPDATA%\Sightline\remote`, or `None` without `LOCALAPPDATA`.
pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join(DISCOVERY_DIR))
}

/// Writes `<dir>\<pid>.json` (creating the folder) and returns its path.
pub fn write(dir: &Path, record: &Discovery) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.json", record.pid));
    let temp = dir.join(format!("{}.json.tmp", record.pid));
    let text = serde_json::to_vec_pretty(record).map_err(io::Error::other)?;
    fs::write(&temp, text)?;
    // `fs::rename` replaces an existing file on Windows (MoveFileExW with
    // MOVEFILE_REPLACE_EXISTING).
    if let Err(e) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    Ok(path)
}

/// Removes a discovery file; a missing one is fine.
pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The pid a discovery file (or its temp file) is named for.
fn pid_of(name: &str) -> Option<u32> {
    let stem = name
        .strip_suffix(".json.tmp")
        .or_else(|| name.strip_suffix(".json"))?;
    if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    stem.parse().ok()
}

/// Removes the files in `dir` left by processes that are gone. `alive`
/// answers `Some(true)` or `Some(false)`, or `None` when it can't tell, and
/// then the file is kept (it may be another running Sightline's). Files
/// that aren't named `<pid>.json` are left alone. Returns how many went.
pub fn clean_stale(dir: &Path, own_pid: u32, alive: impl Fn(u32) -> Option<bool>) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(pid_of) else {
            continue;
        };
        if pid == own_pid || alive(pid) != Some(false) {
            continue;
        }
        if entry.file_type().is_ok_and(|t| t.is_file()) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Is process `pid` running? From `tasklist`, like the map import's memory
/// check; `None` if `tasklist` can't be run.
pub fn process_alive(pid: u32) -> Option<bool> {
    let out = sightline_hlae::launch::quiet("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(tasklist_lists(&String::from_utf8_lossy(&out.stdout), pid))
}

/// Does tasklist's CSV output list `pid`? Its "no tasks" message isn't CSV;
/// a task's line is `"name","pid",…`.
fn tasklist_lists(csv: &str, pid: u32) -> bool {
    let want = format!("\"{pid}\"");
    csv.lines()
        .filter(|l| l.starts_with('"'))
        .any(|l| l.split(',').nth(1) == Some(want.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_remote::{PROTOCOL, TOKEN_HEX_LEN, Token};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sightline-discovery-test-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn record(pid: u32) -> Discovery {
        Discovery {
            pid,
            port: 50000,
            token: Token("a".repeat(TOKEN_HEX_LEN)),
            protocol: PROTOCOL,
            app_version: "0.1.6".into(),
        }
    }

    #[test]
    fn write_then_read_then_remove() {
        let dir = scratch("write");
        let path = write(&dir, &record(42)).unwrap();
        assert_eq!(path, dir.join("42.json"));
        assert!(!dir.join("42.json.tmp").exists());
        let back: Discovery = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(back, record(42));
        // Writing again replaces it.
        let mut newer = record(42);
        newer.port = 50001;
        write(&dir, &newer).unwrap();
        let back: Discovery = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(back.port, 50001);
        remove(&path).unwrap();
        assert!(!path.exists());
        remove(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_files_go_live_and_unknown_ones_stay() {
        let dir = scratch("stale");
        fs::create_dir_all(&dir).unwrap();
        for name in [
            "1.json",
            "2.json",
            "3.json.tmp",
            "4.json",
            "7.json",
            "notes.txt",
            "x.json",
        ] {
            fs::write(dir.join(name), "{}").unwrap();
        }
        // 1 and 3 are gone, 2 is alive, 4 can't be told, 7 is our own.
        let alive = |pid| match pid {
            2 => Some(true),
            4 => None,
            _ => Some(false),
        };
        assert_eq!(clean_stale(&dir, 7, alive), 2);
        for (name, kept) in [
            ("1.json", false),
            ("2.json", true),
            ("3.json.tmp", false),
            ("4.json", true),
            ("7.json", true),
            ("notes.txt", true),
            ("x.json", true),
        ] {
            assert_eq!(dir.join(name).exists(), kept, "{name}");
        }
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(clean_stale(&dir, 7, alive), 0);
    }

    #[test]
    fn pids_from_names() {
        assert_eq!(pid_of("123.json"), Some(123));
        assert_eq!(pid_of("123.json.tmp"), Some(123));
        assert_eq!(pid_of(".json"), None);
        assert_eq!(pid_of("-1.json"), None);
        assert_eq!(pid_of("12a.json"), None);
        assert_eq!(pid_of("99999999999.json"), None);
    }

    #[test]
    fn tasklist_output() {
        let line = "\"sightline.exe\",\"1234\",\"Console\",\"1\",\"300,000 K\"\r\n";
        assert!(tasklist_lists(line, 1234));
        assert!(!tasklist_lists(line, 123));
        assert!(!tasklist_lists(
            "INFO: No tasks are running which match the specified criteria.\r\n",
            1234
        ));
    }

    #[test]
    #[cfg(windows)]
    fn this_process_is_alive() {
        assert_eq!(process_alive(std::process::id()), Some(true));
    }
}
