//! Nothing Sightline uses may depend on the folder it was started from.
//!
//! [`begin`] is the first thing `main` does:
//!
//! - [`limit_libraries`]: from then on a library asked for by name only comes
//!   from Sightline's own folder or from Windows. It counts for this process
//!   only, not for programs it starts. For the libraries needed before
//!   `main`, the linker sets the same (`build.rs`).
//! - [`leave`] goes to Sightline's own folder, at the start and after each
//!   file dialog.
//!
//! Sources: docs/research.md §20.8.

use std::ffi::OsString;

use anyhow::{Context, Result};

use crate::config::Args;

/// Before anything else: limit where libraries come from, read the command
/// line for the folder Sightline was started from, and leave that folder.
pub fn begin(args: impl IntoIterator<Item = OsString>) -> Result<Args> {
    limit_libraries()?;
    let args = Args::parse(args)?.absolute()?;
    leave()?;
    Ok(args)
}

/// Libraries by name only from Sightline's own folder, from Windows' system
/// folder, or from folders added on purpose.
#[cfg(windows)]
#[allow(unsafe_code)] // The one call into Windows that has no safe wrapper.
fn limit_libraries() -> Result<()> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn SetDefaultDllDirectories(flags: u32) -> i32;
    }
    const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS: u32 = 0x1000;
    if SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_DEFAULT_DIRS) == 0 {
        return Err(std::io::Error::last_os_error()).context("limiting where libraries come from");
    }
    Ok(())
}

#[cfg(not(windows))]
fn limit_libraries() -> Result<()> {
    Ok(())
}

/// Go to the folder Sightline's own program is in.
pub fn leave() -> Result<()> {
    let exe = std::env::current_exe().context("finding Sightline's own folder")?;
    let dir = exe.parent().context("finding Sightline's own folder")?;
    std::env::set_current_dir(dir).with_context(|| format!("opening {}", dir.display()))
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use crate::test_dir::TestDir;

    /// One of Windows' own small libraries under a name nothing else has.
    const LIBRARY: &str = "sightline-stand-in.dll";
    const CHILD: &str = "SIGHTLINE_TEST_BEGIN";

    #[allow(unsafe_code)] // A test's own library, which does nothing.
    fn loads(name: &str) -> bool {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryW(name: *const u16) -> isize;
        }
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a string that ends in 0 and lives through the call.
        unsafe { LoadLibraryW(name.as_ptr()) != 0 }
    }

    /// What `begin` changes counts for a whole process, so it gets one of its
    /// own.
    #[test]
    fn begin_leaves_the_folder_and_its_libraries() {
        let dir = TestDir::new("folder-begin");
        let system = std::env::var("SystemRoot").unwrap();
        let from = Path::new(&system).join("System32").join("version.dll");
        std::fs::copy(from, dir.join(LIBRARY)).unwrap();
        for begin in ["no", "yes"] {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "folder::tests::in_a_process_of_its_own"])
                .args(["--ignored", "--nocapture"])
                .env(CHILD, begin)
                .current_dir(&*dir)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
        }
    }

    #[test]
    #[ignore = "started by begin_leaves_the_folder_and_its_libraries"]
    fn in_a_process_of_its_own() {
        let Ok(begin) = std::env::var(CHILD) else {
            return;
        };
        let was = std::env::current_dir().unwrap();
        if begin == "no" {
            // So the other half shows something.
            assert!(loads(LIBRARY));
            return;
        }
        let args = super::begin(["--demo".into(), "x.dem".into()]).unwrap();
        assert_eq!(args.demo, Some(was.join("x.dem")));
        let own = std::env::current_exe().unwrap();
        let now = std::env::current_dir().unwrap();
        assert_eq!(now, own.parent().unwrap());
        // Also when that folder is the current one again, as after a dialog.
        std::env::set_current_dir(&was).unwrap();
        assert!(!loads(LIBRARY));
        assert!(loads("version.dll"));
    }
}
