//! Windows resources for `sightline.exe`: the icon Explorer, the taskbar
//! pin and Settings > Apps show, and the version block on the file's
//! Properties > Details tab.
//!
//! Writes a resource script into `OUT_DIR` and compiles and links it with
//! `embed-resource` (rc.exe from the Windows SDK on MSVC). The icon is the
//! checked-in `assets/branding/sightline.ico` (made by
//! `tools/installer/make-icon.ps1`); the version is this crate's. On other
//! targets `embed-resource` does nothing. Sources: docs/research.md §20.6.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // CARGO_MANIFEST_DIR is crates/sightline-app; no canonicalize(), whose
    // \\?\ prefix rc.exe would not read.
    let icon = manifest
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .join("assets")
        .join("branding")
        .join("sightline.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", icon.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    assert!(icon.is_file(), "missing {}", icon.display());
    let version = Version::from_env();
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out.join("sightline.rc");
    fs::write(&rc, resource_script(&icon.display().to_string(), &version))
        .unwrap_or_else(|e| panic!("{}: {e}", rc.display()));

    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap_or_else(|e| panic!("resource script {}: {e}", rc.display()));
}

/// The crate's version as VERSIONINFO wants it: four 16-bit numbers.
struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    text: String,
}

impl Version {
    fn from_env() -> Self {
        let part = |name: &str| -> u16 {
            env::var(name)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{name} is not a number below 65536"))
        };
        Version {
            major: part("CARGO_PKG_VERSION_MAJOR"),
            minor: part("CARGO_PKG_VERSION_MINOR"),
            patch: part("CARGO_PKG_VERSION_PATCH"),
            text: env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION"),
        }
    }
}

/// An rc.exe resource script: icon 1 (the lowest id, so the one Explorer
/// shows) and a VERSIONINFO block. Numbers instead of winver.h's names:
/// VS_FFI_FILEFLAGSMASK 0x3F, VOS_NT_WINDOWS32 0x40004, VFT_APP 0x1.
/// Strings are US English, Unicode (0409, 04B0; Translation 0x409, 1200).
fn resource_script(icon: &str, v: &Version) -> String {
    let icon = rc_string(icon);
    let numbers = format!("{},{},{},0", v.major, v.minor, v.patch);
    let text = rc_string(&v.text);
    format!(
        r#"1 ICON "{icon}"

1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3FL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Sightline"
            VALUE "FileDescription", "Sightline"
            VALUE "FileVersion", "{text}"
            VALUE "InternalName", "sightline"
            VALUE "OriginalFilename", "sightline.exe"
            VALUE "ProductName", "Sightline"
            VALUE "ProductVersion", "{text}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x409, 1200
    END
END
"#
    )
}

/// rc.exe strings are C-like, so backslashes are doubled. (Windows paths and
/// Cargo versions hold no double quotes.)
fn rc_string(s: &str) -> String {
    s.replace('\\', "\\\\")
}
