//! Starting CS2 through HLAE's custom loader (research §4).
//!
//! HLAE has no command line for its CS2 launcher dialog, so Sightline does
//! what `hlae/LaunchCs2.cs` does through the generic custom loader
//! (`hlae/Program.cs`, `ProcessArgsCustomLoader`, L162-223):
//!
//! ```text
//! HLAE.exe -customLoader -noGui -autoStart -noConfig
//!   -hookDllPath <HLAE>\x64\AfxHookSource2.dll
//!   -programPath <CS2>\game\bin\win64\cs2.exe
//!   -cmdLine "<Cs2CommandLine>"
//!   -addEnv SteamPath=<Steam> -addEnv SteamClientLaunch=1
//!   -addEnv SteamGameId=730 -addEnv SteamAppId=730 -addEnv SteamOverlayGameId=730
//! ```
//!
//! - `-noConfig` gives HLAE a fresh config and skips saving it (L325-329,
//!   L436-439), so the user's HLAE settings neither leak in nor change.
//! - With `-addEnv`, HLAE passes its own environment plus those lines
//!   (L408-425), as LaunchCs2 does.
//! - Under `-noGui` HLAE exits once the loader returns: exit code 0 on
//!   success, 1 if loading failed (`return bOk ? 0 : 1`).
//!
//! The game's command line comes only from [`Cs2CommandLine`], which always
//! carries `-insecure`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::Cs2CommandLine;

/// HLAE's installer default (research §4).
pub const DEFAULT_HLAE_DIR: &str = r"C:\Program Files (x86)\HLAE";
/// Where LaunchCs2 reads Steam's folder (`Program.SteamInstallPath`).
pub const STEAM_REG_KEY: &str = r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam";
pub const STEAM_REG_VALUE: &str = "InstallPath";
/// CS2's executable under a Steam library.
pub const CS2_UNDER_STEAM: &str =
    r"steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe";

/// User overrides, from `sightline.local.ron`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InstallPaths {
    pub hlae_dir: Option<PathBuf>,
    pub steam_dir: Option<PathBuf>,
    pub cs2_exe: Option<PathBuf>,
}

/// Found and checked install locations.
#[derive(Clone, Debug, PartialEq)]
pub struct Installs {
    pub hlae_dir: PathBuf,
    pub steam_dir: PathBuf,
    pub cs2_exe: PathBuf,
}

impl Installs {
    /// Use the overrides where given, else HLAE's default folder, Steam's
    /// registry entry and CS2 under Steam's own library. Every file is
    /// checked, and an error names the setting to fix.
    pub fn locate(paths: &InstallPaths) -> Result<Self> {
        let hlae_dir = paths
            .hlae_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from(DEFAULT_HLAE_DIR));
        let steam_dir = match &paths.steam_dir {
            Some(d) => d.clone(),
            None => steam_from_registry()?,
        };
        let cs2_exe = paths
            .cs2_exe
            .clone()
            .unwrap_or_else(|| steam_dir.join(CS2_UNDER_STEAM));
        let found = Self {
            hlae_dir,
            steam_dir,
            cs2_exe,
        };
        for (file, setting) in [
            (found.hlae_exe(), "hlae_dir"),
            (found.hook_dll(), "hlae_dir"),
            (found.cs2_exe.clone(), "cs2_exe"),
        ] {
            if !file.is_file() {
                bail!(
                    "{} not found; set `{setting}` in sightline.local.ron",
                    file.display()
                );
            }
        }
        if !found.steam_dir.is_dir() {
            bail!(
                "Steam folder {} not found; set `steam_dir` in sightline.local.ron",
                found.steam_dir.display()
            );
        }
        Ok(found)
    }

    /// Only CS2's exe, for reading the game's version without needing HLAE
    /// (docs/research.md §13). Checked like [`Installs::locate`].
    pub fn locate_cs2(paths: &InstallPaths) -> Result<PathBuf> {
        let cs2_exe = match (&paths.cs2_exe, &paths.steam_dir) {
            (Some(exe), _) => exe.clone(),
            (None, Some(d)) => d.join(CS2_UNDER_STEAM),
            (None, None) => steam_from_registry()?.join(CS2_UNDER_STEAM),
        };
        if !cs2_exe.is_file() {
            bail!(
                "{} not found; set `cs2_exe` in sightline.local.ron",
                cs2_exe.display()
            );
        }
        Ok(cs2_exe)
    }

    pub fn hlae_exe(&self) -> PathBuf {
        self.hlae_dir.join("HLAE.exe")
    }

    /// `LaunchCs2.GetHookPath` (release build).
    pub fn hook_dll(&self) -> PathBuf {
        self.hlae_dir.join("x64").join("AfxHookSource2.dll")
    }
}

/// Arguments for `HLAE.exe`.
pub fn hlae_args(installs: &Installs, cmd: &Cs2CommandLine) -> Vec<OsString> {
    let mut a: Vec<OsString> = [
        "-customLoader",
        "-noGui",
        "-autoStart",
        "-noConfig",
        "-hookDllPath",
    ]
    .map(OsString::from)
    .to_vec();
    a.push(installs.hook_dll().into_os_string());
    a.push("-programPath".into());
    a.push(installs.cs2_exe.clone().into_os_string());
    a.push("-cmdLine".into());
    a.push(cmd.to_string().into());
    let mut steam = OsString::from("SteamPath=");
    steam.push(installs.steam_dir.as_os_str());
    for env in [
        steam,
        "SteamClientLaunch=1".into(),
        "SteamGameId=730".into(),
        "SteamAppId=730".into(),
        "SteamOverlayGameId=730".into(),
    ] {
        a.push("-addEnv".into());
        a.push(env);
    }
    a
}

/// Run HLAE and wait for it to inject and exit.
pub fn launch(installs: &Installs, cmd: &Cs2CommandLine) -> Result<()> {
    if cs2_running() {
        bail!("CS2 is already running; close it first so HLAE can start it");
    }
    let status = Command::new(installs.hlae_exe())
        .args(hlae_args(installs, cmd))
        .current_dir(&installs.hlae_dir)
        .status()
        .with_context(|| format!("starting {}", installs.hlae_exe().display()))?;
    if !status.success() {
        bail!("HLAE could not start CS2 (exit status {status})");
    }
    Ok(())
}

/// A console tool, without flashing a console window.
/// A command that opens no console window.
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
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

/// Is a `cs2.exe` process running?
pub fn cs2_running() -> bool {
    quiet("tasklist")
        .args(["/FI", "IMAGENAME eq cs2.exe", "/NH", "/FO", "CSV"])
        .output()
        .map(|o| tasklist_has_cs2(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or(false)
}

fn tasklist_has_cs2(out: &str) -> bool {
    out.lines()
        .any(|l| l.to_ascii_lowercase().starts_with("\"cs2.exe\""))
}

fn steam_from_registry() -> Result<PathBuf> {
    let out = quiet("reg")
        .args(["query", STEAM_REG_KEY, "/v", STEAM_REG_VALUE])
        .output()
        .context("running reg query")?;
    parse_reg_sz(&String::from_utf8_lossy(&out.stdout), STEAM_REG_VALUE).with_context(|| {
        format!(
            "Steam not found in the registry ({STEAM_REG_KEY}); set `steam_dir` in sightline.local.ron"
        )
    })
}

/// The value of `name` in `reg query` output
/// (`    InstallPath    REG_SZ    C:\Program Files (x86)\Steam`).
fn parse_reg_sz(out: &str, name: &str) -> Result<PathBuf> {
    for line in out.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(name)
            && let Some((_, value)) = rest.split_once("REG_SZ")
        {
            let value = value.trim();
            if !value.is_empty() {
                return Ok(PathBuf::from(value));
            }
        }
    }
    bail!("no {name} value")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installs() -> Installs {
        Installs {
            hlae_dir: PathBuf::from(r"C:\HLAE"),
            steam_dir: PathBuf::from(r"C:\Steam"),
            cs2_exe: PathBuf::from(r"C:\Steam\cs2.exe"),
        }
    }

    #[test]
    fn hlae_arguments() {
        let a: Vec<String> = hlae_args(&installs(), &Cs2CommandLine::new())
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        assert_eq!(
            a,
            [
                "-customLoader",
                "-noGui",
                "-autoStart",
                "-noConfig",
                "-hookDllPath",
                r"C:\HLAE\x64\AfxHookSource2.dll",
                "-programPath",
                r"C:\Steam\cs2.exe",
                "-cmdLine",
                "-steam -insecure -console -sw -w 1920 -h 1080",
                "-addEnv",
                r"SteamPath=C:\Steam",
                "-addEnv",
                "SteamClientLaunch=1",
                "-addEnv",
                "SteamGameId=730",
                "-addEnv",
                "SteamAppId=730",
                "-addEnv",
                "SteamOverlayGameId=730",
            ]
        );
    }

    #[test]
    fn reads_reg_query_output() {
        let out = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Valve\\Steam\r\n    InstallPath    REG_SZ    C:\\Program Files (x86)\\Steam\r\n\r\n";
        assert_eq!(
            parse_reg_sz(out, "InstallPath").unwrap(),
            PathBuf::from(r"C:\Program Files (x86)\Steam")
        );
        assert!(parse_reg_sz("ERROR: not found", "InstallPath").is_err());
    }

    #[test]
    fn reads_tasklist_output() {
        assert!(tasklist_has_cs2(
            "\"cs2.exe\",\"1234\",\"Console\",\"1\",\"2,000,000 K\"\r\n"
        ));
        assert!(!tasklist_has_cs2(
            "INFO: No tasks are running which match the specified criteria.\r\n"
        ));
    }
}
