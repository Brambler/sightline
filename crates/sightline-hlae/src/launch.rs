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
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::Cs2CommandLine;
use crate::console_port::check_after_launch;
use crate::guard::{SettingsGuard, clear_pending, note_other_cs2, touch_pending};

/// HLAE's installer default (research §4).
pub const DEFAULT_HLAE_DIR: &str = r"C:\Program Files (x86)\HLAE";
/// Where LaunchCs2 reads Steam's folder (`Program.SteamInstallPath`).
pub const STEAM_REG_KEY: &str = r"HKLM\SOFTWARE\WOW6432Node\Valve\Steam";
pub const STEAM_REG_VALUE: &str = "InstallPath";
/// CS2's executable under a Steam library.
pub const CS2_UNDER_STEAM: &str =
    r"steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe";

/// User overrides, from Settings > Paths or the `--config` file.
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
            (found.hlae_exe(), "the HLAE folder"),
            (found.hook_dll(), "the HLAE folder"),
            (found.cs2_exe.clone(), "cs2.exe"),
        ] {
            if !file.is_file() {
                bail!(
                    "{} not found; set {setting} in Settings > Paths",
                    file.display()
                );
            }
        }
        if !found.steam_dir.is_dir() {
            bail!(
                "Steam folder {} not found; set the Steam folder in Settings > Paths",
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
                "{} not found; set cs2.exe in Settings > Paths",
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

/// Run HLAE and wait for it to inject and exit. For the dev probes, which
/// keep their copy of CS2's settings in memory (`guard`): after a failure
/// that may have left a CS2 open, this waits for it to close and puts them
/// back. The app uses [`launch_with`].
pub fn launch(installs: &Installs, cmd: &Cs2CommandLine, guard: &SettingsGuard) -> Result<()> {
    check_launch(installs, None)?;
    let ran = run_hlae(hlae_command(installs, cmd, None), None, cs2_pids, |p, _| {
        parent_of(p)
    });
    if ran.as_ref().map_or_else(|f| f.hlae_ran, |()| true) {
        check_after_launch();
    }
    ran.map_err(|f| {
        if f.hlae_ran {
            println!("HLAE failed; close CS2 if it is open, so its settings can be put back");
            while cs2_running() {
                std::thread::sleep(HLAE_LOOK);
            }
            if let Err(e) = guard.restore(true) {
                println!("could not put CS2's settings back: {e:#}");
            }
        }
        f.error
    })
}

/// [`launch`], with ReShade when given. Refused when ReShade's files are
/// inside CS2's install, or a `ReShade.ini` beside `cs2.exe` would take
/// over its configuration (research §33.4).
///
/// `pending` is the copy of CS2's settings on disk (`guard`). If HLAE never
/// ran, nothing changed and the copy goes. **If HLAE ran and failed, it may
/// have left a CS2 running without its hook** (research §27.11), which saves
/// its settings as it quits: the copy stays, for the caller to have put back
/// once no CS2 runs (`guard::wait_tick`).
pub fn launch_with(
    installs: &Installs,
    cmd: &Cs2CommandLine,
    reshade: Option<&ReShadeLaunch>,
    pending: &Path,
) -> Result<()> {
    let ran = match check_launch(installs, reshade) {
        Ok(()) => run_hlae(
            hlae_command(installs, cmd, reshade),
            Some(pending),
            cs2_pids,
            |p, _| parent_of(p),
        ),
        Err(error) => Err(LaunchFailure {
            hlae_ran: false,
            error,
        }),
    };
    if ran.as_ref().map_or_else(|f| f.hlae_ran, |()| true) {
        check_after_launch();
    }
    ran.map_err(|f| settle_failure(f, pending))
}

/// A launch that failed. `hlae_ran`: HLAE was started, so a CS2 may be left.
#[derive(Debug)]
struct LaunchFailure {
    hlae_ran: bool,
    error: anyhow::Error,
}

/// Drop the copy of CS2's settings only if HLAE never ran.
fn settle_failure(f: LaunchFailure, pending: &Path) -> anyhow::Error {
    if !f.hlae_ran {
        let _ = clear_pending(pending);
    }
    f.error
}

fn check_launch(installs: &Installs, reshade: Option<&ReShadeLaunch>) -> Result<()> {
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
    Ok(())
}

fn hlae_command(
    installs: &Installs,
    cmd: &Cs2CommandLine,
    reshade: Option<&ReShadeLaunch>,
) -> Command {
    let mut c = Command::new(installs.hlae_exe());
    c.args(hlae_args_with(installs, cmd, reshade))
        .current_dir(&installs.hlae_dir);
    c
}

/// How often [`run_hlae`] looks for the CS2 HLAE started.
const HLAE_LOOK: Duration = Duration::from_secs(2);

/// Run `hlae` to its end. While it runs, the CS2 it started is noted in
/// `pending`'s record: HLAE stays open behind an error window until the user
/// closes it, and CS2 runs meanwhile. Only a CS2 whose parent is this HLAE is
/// noted as Sightline's; any other is the player's own, and noted as that
/// (`guard::note_other_cs2`). None is ended. `cs2` gives the running CS2s'
/// process ids, `parent` a process's parent ([`parent_of`]); it is given
/// HLAE's id too, for the tests.
fn run_hlae(
    mut hlae: Command,
    pending: Option<&Path>,
    mut cs2: impl FnMut() -> Result<Vec<u32>>,
    mut parent: impl FnMut(u32, u32) -> Result<u32>,
) -> std::result::Result<(), LaunchFailure> {
    let mut child = match hlae.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Err(LaunchFailure {
                hlae_ran: false,
                error: anyhow::Error::new(e)
                    .context(format!("starting {}", hlae.get_program().display())),
            });
        }
    };
    // Still open while we hold `child`, so no other process has its number.
    let hlae_pid = child.id();
    let mut ours = None;
    let mut others: Vec<u32> = Vec::new();
    let mut unknown: Vec<u32> = Vec::new();
    let mut look = || {
        let running = cs2();
        if let (Ok(pids), Some(dir)) = (&running, pending) {
            for &p in pids {
                if ours == Some(p) || others.contains(&p) {
                    continue;
                }
                unknown.retain(|u| *u != p);
                match parent(p, hlae_pid) {
                    Ok(h) if h == hlae_pid => ours = Some(p),
                    Ok(_) if note_other_cs2(dir).is_ok() => others.push(p),
                    // Not noted, or can't tell: again at the next look, and
                    // below.
                    _ => unknown.push(p),
                }
            }
            if ours.is_some_and(|p| pids.contains(&p)) {
                let _ = touch_pending(dir, ours);
            }
        }
        // "Can't tell" counts as open.
        running.map_or(true, |p| !p.is_empty())
    };
    let mut looked = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => break anyhow::anyhow!("HLAE could not start CS2 ({s})"),
            Ok(None) => {}
            Err(e) => break anyhow::Error::new(e).context("waiting for HLAE"),
        }
        if looked.elapsed() >= HLAE_LOOK {
            look();
            looked = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let error = if look() && pending.is_some() {
        anyhow::anyhow!(
            "{error:#}. CS2 may be open without it: close CS2 while Sightline is open, and \
             Sightline puts its settings back"
        )
    } else {
        error
    };
    if let (false, Some(dir)) = (unknown.is_empty(), pending) {
        let _ = note_other_cs2(dir);
    }
    Err(LaunchFailure {
        hlae_ran: true,
        error,
    })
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

/// How long Windows may take to name a process's parent. The launch waits
/// for it, so past this it counts as "can't tell".
const PARENT_WAIT: Duration = Duration::from_secs(5);

/// The id of the process that started process `pid`, from Windows.
fn parent_of(pid: u32) -> Result<u32> {
    parent_within(pid, PARENT_WAIT)
}

/// [`parent_of`], giving Windows up to `wait` to answer.
fn parent_within(pid: u32, wait: Duration) -> Result<u32> {
    about_process(pid, "ParentProcessId", wait)?
        .and_then(|p| p.parse().ok())
        .context("asking which program started CS2")
}

/// One property of process `pid` (`Win32_Process`), or an error after `wait`.
fn about_process(pid: u32, property: &str, wait: Duration) -> Result<Option<String>> {
    let mut ask = quiet("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(format!(
            "$p = Get-CimInstance Win32_Process -Filter 'ProcessId={pid}' -ErrorAction Stop; \
             if ($p) {{ '=' + $p.{property} }} else {{ 'none' }}"
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("asking which program started CS2")?;
    let began = Instant::now();
    while ask.try_wait()?.is_none() {
        if began.elapsed() >= wait {
            let _ = ask.kill();
            let _ = ask.wait();
            bail!("Windows didn't say which program started CS2");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = ask.wait_with_output()?;
    let out = String::from_utf8_lossy(&out.stdout);
    match out.trim() {
        "none" => Ok(None),
        o => {
            let o = o.strip_prefix('=');
            Ok(Some(
                o.context("Windows didn't say anything about it")?
                    .to_owned(),
            ))
        }
    }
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
            "Steam not found in the registry ({STEAM_REG_KEY}); set the Steam folder in Settings > Paths"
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
    use crate::guard::{Waited, wait_tick};
    use crate::test_dir::TestDir;
    use std::cell::Cell;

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
                "-steam -insecure -novconsole -console -sw -w 1920 -h 1080",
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
        assert!(
            a.contains(&"-steam -insecure -novconsole -console -sw -w 1920 -h 1080".to_string())
        );
        assert_eq!(
            hlae_args_with(&installs(), &Cs2CommandLine::new(), None),
            hlae_args(&installs(), &Cs2CommandLine::new())
        );
    }

    /// Stands in for HLAE: ends with `code`, after about `secs` seconds.
    fn stand_in(code: i32, secs: u32) -> Command {
        let mut c = quiet("cmd");
        c.arg("/c");
        if secs > 0 {
            c.args([
                "ping",
                "-n",
                &(secs + 1).to_string(),
                "127.0.0.1",
                ">nul",
                "&",
            ]);
        }
        c.args(["exit", &code.to_string()]);
        c.stdout(Stdio::null());
        c
    }

    /// HLAE fails after `secs` seconds. `cs2` gives the CS2s at each look
    /// (from 1), `parent` who started one, given HLAE's own id.
    fn failing(
        secs: u32,
        pending: &Path,
        cs2: impl Fn(u32) -> Vec<u32>,
        parent: impl Fn(u32, u32) -> Result<u32>,
    ) -> LaunchFailure {
        let look = Cell::new(0);
        run_hlae(
            stand_in(1, secs),
            Some(pending),
            || {
                look.set(look.get() + 1);
                Ok(cs2(look.get()))
            },
            parent,
        )
        .unwrap_err()
    }

    /// A Steam folder with one settings file and its copy in `guard`.
    fn kept_settings(root: &Path) -> (PathBuf, PathBuf) {
        let cfg = root.join("steam/userdata/1/730/local/cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let video = cfg.join(crate::guard::VIDEO);
        std::fs::write(&video, "user video").unwrap();
        let pending = root.join("guard");
        SettingsGuard::snapshot(&root.join("steam"))
            .unwrap()
            .persist(&pending, "render", None)
            .unwrap();
        (video, pending)
    }

    #[test]
    fn a_launch_that_never_ran_hlae_drops_the_copy_and_changes_nothing() {
        let root = TestDir::new("launch-never");
        let (video, pending) = kept_settings(&root);
        let missing = Command::new(root.join("HLAE.exe"));
        let f = run_hlae(
            missing,
            Some(&pending),
            || panic!("no look"),
            |_, _| panic!("no look"),
        )
        .unwrap_err();
        assert!(!f.hlae_ran);
        let e = settle_failure(f, &pending);
        assert!(format!("{e:#}").contains("starting"), "{e:#}");
        assert!(!pending.exists());
        assert_eq!(std::fs::read_to_string(video).unwrap(), "user video");
    }

    #[test]
    fn settings_come_back_when_hlae_fails_and_leaves_cs2_running() {
        let root = TestDir::new("launch-left");
        let (video, pending) = kept_settings(&root);
        let f = failing(1, &pending, |_| vec![42], |_, hlae| Ok(hlae));
        assert!(f.hlae_ran);
        let e = settle_failure(f, &pending);
        assert!(format!("{e:#}").contains("close CS2"), "{e:#}");
        let (_, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!(record.cs2_pid, Some(42), "so the waiter keeps it touched");

        // CS2 stays open, then writes its settings as it quits.
        let stamp = record.created;
        assert_eq!(
            wait_tick(&pending, stamp, || Ok(vec![42])).unwrap(),
            Waited::Touched
        );
        std::fs::write(&video, "cs2 video").unwrap();
        let Waited::Recovered(r) = wait_tick(&pending, stamp, || Ok(Vec::new())).unwrap() else {
            panic!("put back")
        };
        assert_eq!(r.restored, vec![video.clone()]);
        assert_eq!(std::fs::read_to_string(video).unwrap(), "user video");
        assert!(!pending.exists());
    }

    #[test]
    fn a_cs2_seen_only_while_hlae_shows_its_error_is_noted_too() {
        let root = TestDir::new("launch-window");
        let (_, pending) = kept_settings(&root);
        let (_, early) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        // Open at the first look, closed by the last.
        let open_once = |look| if look == 1 { vec![42] } else { Vec::new() };
        let f = failing(4, &pending, open_once, |_, hlae| Ok(hlae));
        assert!(!format!("{:#}", f.error).contains("close CS2"));
        settle_failure(f, &pending);
        let (_, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!(record.cs2_pid, Some(42));
        assert!(record.seen > early.seen, "and when it was seen");
        assert!(!record.other_cs2);
    }

    #[test]
    fn a_players_own_cs2_is_never_taken_for_hlaes() {
        let root = TestDir::new("launch-players");
        let (video, pending) = kept_settings(&root);
        // HLAE made no CS2; the player opened one behind its error window.
        let f = failing(3, &pending, |_| vec![8], |_, hlae| Ok(hlae + 1));
        settle_failure(f, &pending);
        let (_, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!((record.cs2_pid, record.other_cs2), (None, true));
        std::fs::write(&video, "the player's change").unwrap();
        let done = wait_tick(&pending, record.created, || Ok(Vec::new())).unwrap();
        let Waited::Recovered(r) = done else {
            panic!("settled")
        };
        assert_eq!(r.kept, vec![video.clone()]);
        assert_eq!(
            std::fs::read_to_string(&video).unwrap(),
            "the player's change"
        );

        // Windows can't say who started it: no id is noted, and it counts as
        // the player's.
        let root = TestDir::new("launch-unknown");
        let (_, pending) = kept_settings(&root);
        let f = failing(1, &pending, |_| vec![8], |_, _| bail!("no answer"));
        settle_failure(f, &pending);
        let (_, record) = SettingsGuard::load_pending(&pending).unwrap().unwrap();
        assert_eq!((record.cs2_pid, record.other_cs2), (None, true));
    }

    #[test]
    fn windows_says_which_process_started_another() {
        // GitHub's machines need about as long as PARENT_WAIT for the answer,
        // so the test gives them more. It is about the answer, not the wait.
        let mut child = quiet("ping")
            .args(["-n", "91", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let parent = parent_within(child.id(), Duration::from_secs(60));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(parent.unwrap(), std::process::id());
    }

    #[test]
    fn hlae_that_works_leaves_the_copy_for_the_session() {
        let root = TestDir::new("launch-works");
        let (_, pending) = kept_settings(&root);
        run_hlae(
            stand_in(0, 0),
            Some(&pending),
            || Ok(Vec::new()),
            |_, _| panic!("no CS2"),
        )
        .unwrap();
        assert!(SettingsGuard::load_pending(&pending).unwrap().is_some());
        // Can't tell whether a CS2 is left: treated as open, copy kept.
        let cant = || bail!("tasklist");
        let f = run_hlae(stand_in(1, 0), Some(&pending), cant, |_, _| panic!("no id")).unwrap_err();
        assert!(format!("{:#}", settle_failure(f, &pending)).contains("close CS2"));
        assert!(SettingsGuard::load_pending(&pending).unwrap().is_some());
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
