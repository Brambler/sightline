//! Starts the real program in a folder with a config file in it. The file is
//! damaged and the options need a demo, so the program ends before it opens a
//! window either way; what it says shows whether it read the file.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_sightline"))
        .args(args)
        .current_dir(dir)
        .env("APPDATA", dir.join("roaming"))
        .env("LOCALAPPDATA", dir.join("local"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The option the linker got in `build.rs`, read from the program:
/// `DependentLoadFlags` in its load configuration
/// (<https://learn.microsoft.com/en-us/windows/win32/debug/pe-format>, and
/// `IMAGE_LOAD_CONFIG_DIRECTORY64` in winnt.h).
#[cfg(all(windows, target_env = "msvc", target_pointer_width = "64"))]
#[test]
fn libraries_needed_at_the_start_have_the_limit_too() {
    let exe = std::fs::read(env!("CARGO_BIN_EXE_sightline")).unwrap();
    let u16_at = |at: usize| u16::from_le_bytes(exe[at..at + 2].try_into().unwrap());
    let u32_at = |at: usize| u32::from_le_bytes(exe[at..at + 4].try_into().unwrap()) as usize;
    let pe = u32_at(0x3c);
    assert_eq!(&exe[pe..pe + 4], b"PE\0\0");
    let (sections, optional) = (u16_at(pe + 6), pe + 24);
    assert_eq!(u16_at(optional), 0x20b, "64 bit");
    // Data directory 10, then the section its address is in.
    let rva = u32_at(optional + 112 + 10 * 8);
    let table = optional + usize::from(u16_at(pe + 20));
    let config = (0..usize::from(sections))
        .map(|i| table + i * 40)
        .find_map(|s| {
            let (size, from, raw) = (u32_at(s + 16), u32_at(s + 12), u32_at(s + 20));
            (from..from + size).contains(&rva).then(|| rva - from + raw)
        })
        .expect("a load configuration");
    assert_eq!(u16_at(config + 0x4e), 0xa00);
    // And the C runtime is built in (`.cargo/config.toml`).
    let wants = |name: &[u8]| {
        exe.windows(name.len())
            .any(|w| w.eq_ignore_ascii_case(name))
    };
    assert!(!wants(b"vcruntime140"));
    assert!(wants(b"kernel32.dll"));
}

#[test]
fn a_config_file_in_the_folder_is_left_alone() {
    let dir = std::env::temp_dir().join(format!("sightline-started-in-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let dir = Folder(dir);
    std::fs::write(dir.0.join("sightline.local.ron"), "not a config file").unwrap();

    let said = run(&dir.0, &["--render"]);
    assert!(said.contains("--render needs a demo"), "{said}");
    // Named, it is read, also by a name relative to that folder.
    let said = run(&dir.0, &["--render", "--config", "sightline.local.ron"]);
    assert!(
        said.contains("reading") && said.contains("sightline.local.ron"),
        "{said}"
    );
}
