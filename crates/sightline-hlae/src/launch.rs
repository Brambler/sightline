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

/// ReShade injected after HLAE's hook (research §33.4): its `dxgi.dll` in
/// Sightline's tools folder and the folder it takes `ReShade.ini`, its log
/// and presets from (`RESHADE_BASE_PATH_OVERRIDE`). Neither is ever in CS2's
/// folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReShadeLaunch {
    pub dll: PathBuf,
    pub base_dir: PathBuf,
}

/// The environment variable ReShade reads its base folder from
/// (`dll_main.cpp`, `get_base_path`).
pub const RESHADE_BASE_ENV: &str = "RESHADE_BASE_PATH_OVERRIDE";

/// Arguments for `HLAE.exe`.
pub fn hlae_args(installs: &Installs, cmd: &Cs2CommandLine) -> Vec<OsString> {
    hlae_args_with(installs, cmd, None)
}

/// Arguments for `HLAE.exe`, with ReShade as a second hook DLL when given
/// (HLAE injects each `-hookDllPath` in order, research §23.10).
pub fn hlae_args_with(
    installs: &Installs,
    cmd: &Cs2CommandLine,
    reshade: Option<&ReShadeLaunch>,
) -> Vec<OsString> {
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
    if let Some(r) = reshade {
        a.push("-hookDllPath".into());
        a.push(r.dll.clone().into_os_string());
    }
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
    if let Some(r) = reshade {
        let mut env = OsString::from(format!("{RESHADE_BASE_ENV}="));
        env.push(r.base_dir.as_os_str());
        a.push("-addEnv".into());
        a.push(env);
    }
    a
}

/// Run HLAE and wait for it to inject and exit.
pub fn launch(installs: &Installs, cmd: &Cs2CommandLine) -> Result<()> {
    launch_with(installs, cmd, None)
}

/// [`launch`], with ReShade when given. Refused when ReShade's files are
/// inside CS2's install, or a `ReShade.ini` beside `cs2.exe` would take
/// over its configuration (research §33.4).
pub fn launch_with(
    installs: &Installs,
    cmd: &Cs2CommandLine,
    reshade: Option<&ReShadeLaunch>,
) -> Result<()> {
    if let Some(r) = reshade {
        for p in [&r.dll, &r.base_dir] {
            if crate::output::in_game_folder(p, &installs.cs2_exe) {
                bail!("ReShade's files can't be in CS2's folder ({})", p.display());
            }
        }
        if let Some(ini) = crate::reshade::game_ini(&installs.cs2_exe) {
            bail!(
                "Rename or move {} to use depth of field: ReShade would read its settings from \
                 there, so Sightline won't load ReShade while it is there",
                ini.display()
            );
        }
        if !r.dll.is_file() {
            bail!("{} not found; install ReShade again", r.dll.display());
        }
    }
    if cs2_running() {
        bail!("CS2 is already running; close it first so HLAE can start it");
    }
    let status = Command::new(installs.hlae_exe())
        .args(hlae_args_with(installs, cmd, reshade))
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

/// Is a `cs2.exe` process running? Also true when Sightline couldn't tell
/// (`tasklist` failed three times): every caller either starts CS2 or puts
/// its settings back, and neither may happen while one might be running.
pub fn cs2_running() -> bool {
    cs2_pids().map_or(true, |p| !p.is_empty())
}

/// The process ids of every running `cs2.exe`. An error when `tasklist`
/// failed three times in a row (a failed run is never read as "no CS2").
pub fn cs2_pids() -> Result<Vec<u32>> {
    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let out = quiet("tasklist")
            .args(["/FI", "IMAGENAME eq cs2.exe", "/NH", "/FO", "CSV"])
            .output();
        match out {
            Ok(o) => match tasklist_result(o.status.success(), &String::from_utf8_lossy(&o.stdout))
            {
                Ok(p) => return Ok(p),
                Err(e) => last = Some(e),
            },
            Err(e) => last = Some(anyhow::Error::new(e).context("running tasklist")),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("tasklist failed")))
}

/// `tasklist`'s answer: the CS2 process ids, or an error if it failed.
fn tasklist_result(success: bool, out: &str) -> Result<Vec<u32>> {
    if !success {
        bail!("tasklist failed");
    }
    Ok(tasklist_cs2_pids(out))
}

/// `"cs2.exe","1234",...` lines' second field.
fn tasklist_cs2_pids(out: &str) -> Vec<u32> {
    out.lines()
        .filter(|l| l.to_ascii_lowercase().starts_with("\"cs2.exe\""))
        .filter_map(|l| l.split(',').nth(1))
        .filter_map(|f| f.trim_matches('"').parse().ok())
        .collect()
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
    fn reshade_is_a_second_hook_with_its_own_folder() {
        let r = ReShadeLaunch {
            dll: PathBuf::from(r"C:\L\reshade-6.9.1\dxgi.dll"),
            base_dir: PathBuf::from(r"C:\T\session"),
        };
        let a: Vec<String> = hlae_args_with(&installs(), &Cs2CommandLine::new(), Some(&r))
            .into_iter()
            .map(|s| s.into_string().unwrap())
            .collect();
        let hooks: Vec<&str> = a
            .windows(2)
            .filter(|w| w[0] == "-hookDllPath")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(
            hooks,
            [
                r"C:\HLAE\x64\AfxHookSource2.dll",
                r"C:\L\reshade-6.9.1\dxgi.dll"
            ],
            "HLAE's hook first, ReShade second"
        );
        assert_eq!(
            a.last().unwrap(),
            r"RESHADE_BASE_PATH_OVERRIDE=C:\T\session"
        );
        assert!(a.contains(&"-steam -insecure -console -sw -w 1920 -h 1080".to_string()));
        assert_eq!(
            hlae_args_with(&installs(), &Cs2CommandLine::new(), None),
            hlae_args(&installs(), &Cs2CommandLine::new())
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
        assert!(
            tasklist_result(
                true,
                "INFO: No tasks are running which match the specified criteria.\r\n"
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            tasklist_result(false, "").is_err(),
            "a failed tasklist is never read as no CS2"
        );
        assert_eq!(
            tasklist_cs2_pids("\"cs2.exe\",\"1234\",\"Console\",\"1\",\"2,000,000 K\"\r\n"),
            vec![1234]
        );
        assert!(tasklist_cs2_pids("INFO: No tasks are running.\r\n").is_empty());
    }
}
