//! ReShade with HLAE's ReShade_advancedfx add-on, for depth of field in CS2
//! (research §33).
//!
//! - **Where it lives.** Everything is in Sightline's tools folder,
//!   `%LOCALAPPDATA%\Sightline\tools\reshade-<version>\`: `dxgi.dll`
//!   (ReShade's `ReShade64.dll` under the name that makes ReShade use its own
//!   folder, §33.4), `addons\ReShade_advancedfx.addon` and `shaders\`. Nothing
//!   is ever written to CS2's folder, and ReShade is never installed for
//!   CS2 the way its setup would.
//! - **How it loads.** HLAE injects it as a second `-hookDllPath`, and each
//!   launch gets its own folder for `ReShade.ini`, the log and the presets,
//!   named through `RESHADE_BASE_PATH_OVERRIDE` ([`crate::launch::ReShadeLaunch`]).
//! - **What is verified.** reshade.me publishes no hashes, and the add-on's
//!   release has no GitHub digest, so every file Sightline downloads has a
//!   size and SHA-256 pinned here for the one version Sightline supports
//!   (research §33.1-§33.3). A file that doesn't match is deleted and never
//!   used; an update of ReShade comes with a Sightline release.
//! - **Unpacking.** ReShade's setup is never run: the zip appended to it is
//!   found the way the setup finds it (§33.2) and `ReShade64.dll` is taken out
//!   with Windows' own `tar.exe`.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use ring::digest;
use serde::{Deserialize, Serialize};

use sightline_core::visuals::DepthOfField;

use crate::launch::quiet;

/// The ReShade version Sightline installs (research §33.1).
pub const VERSION: &str = "6.9.1";
/// The ReShade_advancedfx add-on version (research §33.3).
pub const ADDON_VERSION: &str = "1.4.1";

/// A file Sightline downloads, pinned by size and SHA-256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pinned {
    pub name: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// ReShade's setup with full add-on support (§33.1). Never run.
pub const SETUP: Pinned = Pinned {
    name: "ReShade_Setup_6.9.1_Addon.exe",
    url: "https://reshade.me/downloads/ReShade_Setup_6.9.1_Addon.exe",
    size: 4_426_008,
    sha256: "bbc176d567b1c4f68b91f1362fb24f3f607104a494f431d99427c2d819551f5a",
};

/// `ReShade64.dll` as it comes out of [`SETUP`]'s archive.
pub const RESHADE_DLL: Pinned = Pinned {
    name: "ReShade64.dll",
    url: "",
    size: 5_757_440,
    sha256: "df86e94e6ed75c8cc19866a33064ca6467e6122f8bcdb595f8d234241540852b",
};

/// HLAE's add-on release (§33.3).
pub const ADDON_ZIP: Pinned = Pinned {
    name: "ReShade_advancedfx_1_4_1.zip",
    url: "https://github.com/advancedfx/ReShade_advancedfx/releases/download/v1.4.1/ReShade_advancedfx_1_4_1.zip",
    size: 33_279,
    sha256: "54cad3ae31d67164bf0d9c7c608c6291d10ffff949fe98dafb2afe1830ac29ad",
};

/// The 64-bit add-on in [`ADDON_ZIP`].
pub const ADDON: Pinned = Pinned {
    name: "x64/ReShade_advancedfx.addon",
    url: "",
    size: 35_840,
    sha256: "3b2e7c9f751551de75afb94a69bb5ee972380afc797fb196e9cd281113b70e74",
};

/// The DOF shader and the header it includes, at pinned commits (§33.6).
pub const SHADERS: [Pinned; 2] = [
    Pinned {
        name: "CinematicDOF.fx",
        url: "https://raw.githubusercontent.com/FransBouma/OtisFX/193aa0bf07ee82fbd5f142b5b813b19c5d169745/Shaders/CinematicDOF.fx",
        size: 78_183,
        sha256: "742f65b37c015ceb54cb8abaf522055203885ca3838a0cae0a13a25d30af05d2",
    },
    Pinned {
        name: "ReShade.fxh",
        url: "https://raw.githubusercontent.com/crosire/reshade-shaders/fd0022170615ce0d8162d219bff07232fa6dd84f/Shaders/ReShade.fxh",
        size: 4_250,
        sha256: "6dabfbbaf968c3871905d2ea17f96572ff7b1cec01310b5d0e5252b66b30174f",
    },
];

/// The name ReShade gets in the tools folder (§33.4).
pub const DLL_NAME: &str = "dxgi.dll";
const ADDON_NAME: &str = "ReShade_advancedfx.addon";
const MARKER: &str = "installed.json";
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;

/// `%LOCALAPPDATA%\Sightline\tools`.
pub fn default_tools_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Sightline")
        .join("tools")
}

/// `<tools>\reshade-<VERSION>`.
pub fn install_dir(tools: &Path) -> PathBuf {
    tools.join(format!("reshade-{VERSION}"))
}

/// What `installed.json` records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub reshade: String,
    pub addon: String,
    pub dll_sha256: String,
}

/// An installed ReShade, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub dir: PathBuf,
    pub version: String,
    pub addon_version: String,
}

impl Installed {
    /// ReShade, as `dxgi.dll`.
    pub fn dll(&self) -> PathBuf {
        self.dir.join(DLL_NAME)
    }
    /// The folder ReShade loads add-ons from (only ReShade_advancedfx).
    pub fn addon_dir(&self) -> PathBuf {
        self.dir.join("addons")
    }
    pub fn shader_dir(&self) -> PathBuf {
        self.dir.join("shaders")
    }

    /// The install in `tools`, if its record and every file's size and
    /// SHA-256 match the pins. A file that changed since is "not installed".
    pub fn find(tools: &Path) -> Option<Installed> {
        Self::check(&install_dir(tools)).ok()
    }

    /// Check an install folder (record, sizes, hashes).
    pub fn check(dir: &Path) -> Result<Installed> {
        let record: Record = serde_json::from_str(
            &fs::read_to_string(dir.join(MARKER)).context("no install record")?,
        )
        .context("reading the install record")?;
        let inst = Installed {
            dir: dir.to_path_buf(),
            version: record.reshade.clone(),
            addon_version: record.addon.clone(),
        };
        ensure!(
            record.reshade == VERSION && record.addon == ADDON_VERSION,
            "ReShade {} with add-on {} is installed; Sightline uses {VERSION} with {ADDON_VERSION}",
            record.reshade,
            record.addon
        );
        check_file(&inst.dll(), &RESHADE_DLL)?;
        check_file(&inst.addon_dir().join(ADDON_NAME), &ADDON)?;
        for s in &SHADERS {
            check_file(&inst.shader_dir().join(s.name), s)?;
        }
        Ok(inst)
    }
}

/// What a version check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Installed and verified.
    Installed(Installed),
    /// An install folder exists but doesn't verify (the reason).
    Broken(String),
    NotInstalled,
}

/// The state of the install in `tools`.
pub fn state(tools: &Path) -> State {
    let dir = install_dir(tools);
    if !dir.join(MARKER).is_file() {
        return State::NotInstalled;
    }
    match Installed::check(&dir) {
        Ok(i) => State::Installed(i),
        Err(e) => State::Broken(format!("{e:#}")),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_file(path: &Path) -> Result<(u64, String)> {
    let mut f = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut sha = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 256 * 1024];
    let mut n = 0u64;
    loop {
        let k = f.read(&mut buf)?;
        if k == 0 {
            break;
        }
        n += k as u64;
        sha.update(&buf[..k]);
    }
    Ok((n, hex(sha.finish().as_ref())))
}

/// A file's size and SHA-256 against its pin.
pub fn check_file(path: &Path, pin: &Pinned) -> Result<()> {
    let (size, sha) = sha256_file(path)?;
    ensure!(
        size == pin.size,
        "{} is {size} bytes, expected {}",
        path.display(),
        pin.size
    );
    ensure!(
        sha == pin.sha256,
        "{}'s SHA-256 doesn't match the one Sightline expects",
        path.display()
    );
    Ok(())
}

/// Download progress: bytes so far and the total of every download.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// The bytes every download adds up to.
pub fn download_total() -> u64 {
    SETUP.size + ADDON_ZIP.size + SHADERS.iter().map(|s| s.size).sum::<u64>()
}

/// Download, verify and unpack ReShade, the add-on and the shaders into
/// `<tools>\reshade-<VERSION>`.
///
/// Everything happens in a new folder beside it (`…part-<pid>`), each
/// download in its own new subfolder; only once every file matches its pin is
/// the folder moved into place. An older install of the same version is
/// replaced only if it carries Sightline's record. On any failure the new
/// folder is removed and nothing is left to load.
pub fn install(tools: &Path, progress: Progress<'_>, cancel: &AtomicBool) -> Result<Installed> {
    fs::create_dir_all(tools).with_context(|| format!("creating {}", tools.display()))?;
    let target = install_dir(tools);
    let stage = tools.join(format!("reshade-{VERSION}.part-{}", std::process::id()));
    if stage.exists() {
        // Only this process names a folder so; one left by a crash of the same
        // pid is ours.
        fs::remove_dir_all(&stage).with_context(|| format!("clearing {}", stage.display()))?;
    }
    fs::create_dir(&stage).with_context(|| format!("creating {}", stage.display()))?;
    let result = install_into(&stage, progress, cancel).and_then(|()| {
        if target.exists() {
            ensure!(
                target.join(MARKER).is_file(),
                "{} exists but wasn't made by Sightline; move it away first",
                target.display()
            );
            let old = tools.join(format!("reshade-{VERSION}.old-{}", std::process::id()));
            fs::rename(&target, &old).context("moving the old install aside")?;
            if let Err(e) = fs::rename(&stage, &target) {
                let _ = fs::rename(&old, &target);
                return Err(e).context("moving the new install into place");
            }
            let _ = fs::remove_dir_all(&old);
        } else {
            fs::rename(&stage, &target).context("moving the new install into place")?;
        }
        Installed::check(&target)
    });
    if result.is_err() && stage.exists() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn install_into(stage: &Path, progress: Progress<'_>, cancel: &AtomicBool) -> Result<()> {
    let agent = crate::update::agent(Duration::from_secs(30 * 60));
    let total = download_total();
    let mut done = 0u64;
    let mut fetch = |pin: &Pinned, sub: &str| -> Result<PathBuf> {
        let dir = stage.join(sub);
        fs::create_dir_all(&dir)?;
        let path = dir.join(pin.name);
        download(&agent, pin, &path, cancel, &mut |n| {
            progress(done + n, total)
        })?;
        done += pin.size;
        Ok(path)
    };
    let setup = fetch(&SETUP, "download-setup")?;
    let addon_zip = fetch(&ADDON_ZIP, "download-addon")?;
    let mut shader_files = Vec::new();
    for s in &SHADERS {
        shader_files.push((s, fetch(s, "download-shaders")?));
    }

    // ReShade: the archive appended to the setup (§33.2).
    let bytes = fs::read(&setup)?;
    let at = archive_offset(&bytes).context("ReShade's setup has no archive")?;
    let zip = stage.join("download-setup").join("setup.zip");
    fs::write(&zip, &bytes[at..])?;
    drop(bytes);
    let out = stage.join("extract-setup");
    fs::create_dir(&out)?;
    extract(&zip, RESHADE_DLL.name, &out)?;
    check_file(&out.join(RESHADE_DLL.name), &RESHADE_DLL)?;
    fs::rename(out.join(RESHADE_DLL.name), stage.join(DLL_NAME))?;

    // The add-on.
    let out = stage.join("extract-addon");
    fs::create_dir(&out)?;
    extract(&addon_zip, ADDON.name, &out)?;
    let addon = out.join(ADDON.name);
    check_file(&addon, &ADDON)?;
    fs::create_dir(stage.join("addons"))?;
    fs::rename(&addon, stage.join("addons").join(ADDON_NAME))?;

    fs::create_dir(stage.join("shaders"))?;
    for (s, p) in shader_files {
        fs::rename(&p, stage.join("shaders").join(s.name))?;
    }
    for sub in [
        "download-setup",
        "download-addon",
        "download-shaders",
        "extract-setup",
        "extract-addon",
    ] {
        let _ = fs::remove_dir_all(stage.join(sub));
    }
    let record = Record {
        reshade: VERSION.into(),
        addon: ADDON_VERSION.into(),
        dll_sha256: RESHADE_DLL.sha256.into(),
    };
    fs::write(stage.join(MARKER), serde_json::to_string_pretty(&record)?)?;
    Ok(())
}

fn download(
    agent: &ureq::Agent,
    pin: &Pinned,
    path: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<()> {
    ensure!(pin.size <= MAX_DOWNLOAD, "{} is too big", pin.name);
    let resp = agent
        .get(pin.url)
        .call()
        .with_context(|| format!("downloading {}", pin.name))?;
    let mut body = resp
        .into_body()
        .into_with_config()
        .limit(pin.size + 1)
        .reader();
    let part = path.with_extension("part");
    let mut file = fs::File::create(&part)?;
    let mut sha = digest::Context::new(&digest::SHA256);
    let mut got = 0u64;
    let mut buf = vec![0; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        let n = body
            .read(&mut buf)
            .with_context(|| format!("downloading {}", pin.name))?;
        if n == 0 {
            break;
        }
        got += n as u64;
        ensure!(got <= pin.size, "{} is bigger than expected", pin.name);
        sha.update(&buf[..n]);
        file.write_all(&buf[..n])?;
        progress(got);
    }
    file.sync_all().ok();
    drop(file);
    let ok = got == pin.size && hex(sha.finish().as_ref()) == pin.sha256;
    if !ok {
        let _ = fs::remove_file(&part);
        bail!(
            "{} didn't verify ({got} bytes; expected {} bytes and Sightline's pinned SHA-256)",
            pin.name,
            pin.size
        );
    }
    fs::rename(&part, path)?;
    Ok(())
}

/// Where the zip appended to ReShade's setup starts: the first 512-byte
/// block that starts with `PK\x03\x04` and whose next 26 bytes are not all
/// zero (`setup/MainWindow.xaml.cs`, `InstallStep_InstallReShadeModule`).
pub fn archive_offset(exe: &[u8]) -> Option<usize> {
    exe.chunks(512).enumerate().find_map(|(i, block)| {
        (block.len() >= 30 && block[..4] == *b"PK\x03\x04" && block[4..30].iter().any(|&b| b != 0))
            .then_some(i * 512)
    })
}

/// Take one entry out of a zip with Windows' `tar.exe` (bsdtar; it checks
/// each entry's CRC). The caller checks the result against its pin.
fn extract(zip: &Path, entry: &str, out: &Path) -> Result<()> {
    let tar = std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("tar.exe"));
    let o = quiet(tar)
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(out)
        .arg(entry)
        .output()
        .context("running tar.exe")?;
    ensure!(
        o.status.success(),
        "tar.exe couldn't unpack {entry}: {}",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(())
}

/// Does a `ReShade.ini` sit beside `cs2.exe`? Its `[INSTALL] BasePath` would
/// take ReShade's config from anywhere (§33.4), so Sightline refuses to load
/// ReShade while one is there. Read-only: Sightline never writes or removes
/// anything in CS2's folder.
pub fn game_ini(cs2_exe: &Path) -> Option<PathBuf> {
    let ini = cs2_exe.parent()?.join("ReShade.ini");
    ini.is_file().then_some(ini)
}

// ---------------------------------------------------------------------------
// Per-launch configuration.

/// CS2's projection near plane in Source units, measured from HLAE's depth
/// in §33.7.
pub const NEAR_PLANE: f64 = 6.5;
/// CS2's projection far plane in Source units, measured in §33.7 (it only
/// matters for focus far away).
pub const FAR_CLIP: f64 = 26_000.0;
/// Metres per Source unit Sightline assumes for CinematicDOF's lens model
/// (one unit taken as one inch: a standing player, 72 u, is 1.83 m).
pub const METRES_PER_UNIT: f64 = 0.0254;
/// `RESHADE_DEPTH_LINEARIZATION_FAR_PLANE` Sightline sets: chosen so that
/// CinematicDOF's "depth × 1000 = metres" roughly holds,
/// `F = 1 + 1000 / (metres per unit × near plane)` (within a few per cent
/// from 100 to 2000 u; §33.5). The focus is exact regardless
/// ([`focus_plane`]).
pub const FAR_PLANE: f64 = 6058.0;
/// The focus distances CinematicDOF can reach with these planes: its
/// `ManualFocusPlane` 0.1-150 inverted through [`focus_plane`] (§33.5).
pub const FOCUS_RANGE_UNITS: std::ops::RangeInclusive<f64> = 10.5..=5_480.0;

/// HLAE's raw depth (mode 0) of a point `units` in front of the camera:
/// `(1 − n/z) / (1 − n/f)` (§33.5).
pub fn raw_depth(units: f64) -> f64 {
    (1.0 - NEAR_PLANE / units) / (1.0 - NEAR_PLANE / FAR_CLIP)
}

/// `ReShade.fxh`'s linearised depth of a raw depth with [`FAR_PLANE`].
pub fn linear_depth(raw: f64) -> f64 {
    raw / (FAR_PLANE - raw * (FAR_PLANE - 1.0))
}

/// The `ManualFocusPlane` that focuses CinematicDOF at `units` Source units
/// from the camera: 1000 × the linearised depth the shader will read there
/// (§33.6), within the shader's 0.1-150.
pub fn focus_plane(units: f64) -> f64 {
    if units.is_nan() || units <= NEAR_PLANE {
        return 0.1;
    }
    // Past the far clip the depth buffer holds 1 (cleared), never more.
    let raw = raw_depth(units.min(FAR_CLIP)).min(1.0);
    (1000.0 * linear_depth(raw)).clamp(0.1, 150.0)
}

/// CinematicDOF's values for one preset (§33.6).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CinematicDof {
    /// Focus on the frame's centre instead of [`CinematicDof::focus_plane`].
    pub auto_focus: bool,
    pub focus_plane: f64,
    pub focal_length: f64,
    pub f_number: f64,
    pub far_max_blur: f64,
    pub near_max_blur: f64,
    pub quality: f64,
}

/// A preset running one technique of one effect file with no settings, for
/// probes.
pub fn technique_preset(technique: &str, file: &str) -> String {
    format!("Techniques={technique}@{file}\nTechniqueSorting={technique}@{file}\n")
}

impl CinematicDof {
    /// The lens for a shot's [`DepthOfField`]: a 100 mm lens focused at
    /// its distance, the blur from f/8 (0) to f/1.4 (1) on a log scale,
    /// CinematicDOF's far blur cap as checked in §33.7, and no near blur:
    /// everything nearer than the focus, the gun included, stays sharp
    /// (the owner's choice after §33.12's test, 2026-12-21).
    pub fn for_setting(dof: &DepthOfField) -> Self {
        let d = dof.sanitized();
        Self {
            auto_focus: false,
            focus_plane: focus_plane(d.focus),
            focal_length: 100.0,
            f_number: 8.0 * (1.4f64 / 8.0).powf(d.blur),
            far_max_blur: 4.0,
            near_max_blur: 0.0,
            quality: 12.0,
        }
    }

    /// The preset `.ini` (ReShade's format: the technique list at the top,
    /// then one section per effect file).
    pub fn preset(&self) -> String {
        let b = |v: bool| if v { 1 } else { 0 };
        format!(
            "{}\n[CinematicDOF.fx]\nUseAutoFocus={}\nUseMouseDrivenAutoFocus=0\nAutoFocusPoint=0.500000,0.500000\n\
             ManualFocusPlane={:.6}\nFocalLength={:.6}\nFNumber={:.6}\nFarPlaneMaxBlur={:.6}\n\
             NearPlaneMaxBlur={:.6}\nBlurQuality={:.6}\nShowOutOfFocusPlaneOnMouseDown=0\nShowFocusingOverlay=0\n",
            technique_preset("CinematicDOF", "CinematicDOF.fx"),
            b(self.auto_focus),
            self.focus_plane,
            self.focal_length,
            self.f_number,
            self.far_max_blur,
            self.near_max_blur,
            self.quality,
        )
    }
}

/// One launch's `ReShade.ini`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionConfig {
    /// The session folder (ReShade's base path).
    pub base: PathBuf,
    pub addon_dir: PathBuf,
    /// Where effects (and their textures) are looked for, in order.
    pub effect_dirs: Vec<PathBuf>,
    /// The preset loaded at start.
    pub preset: PathBuf,
}

/// A path in a ReShade list value: a comma is written twice
/// (`ini_file.cpp`, "Treat ',,' as an escaped comma").
fn ini_path(p: &Path) -> String {
    crate::output::strip_verbatim(p)
        .to_string_lossy()
        .replace(',', ",,")
}

impl SessionConfig {
    pub fn for_install(base: &Path, inst: &Installed, preset: &Path) -> Self {
        Self {
            base: base.to_path_buf(),
            addon_dir: inst.addon_dir(),
            effect_dirs: vec![inst.shader_dir()],
            preset: preset.to_path_buf(),
        }
    }

    /// The `ReShade.ini` text (keys from `runtime.cpp`, `runtime_gui.cpp`,
    /// `addon_manager.cpp` and `dll_main.cpp` at v6.9.1; research §33.4,
    /// §33.11). No preset shortcuts and every key unbound: the values are
    /// fixed for the launch. `Logging=1` keeps `ReShade.log`, which the render
    /// report reads, even when `RESHADE_DISABLE_LOGGING` is set.
    pub fn ini(&self) -> String {
        let list = |v: &[PathBuf]| v.iter().map(|p| ini_path(p)).collect::<Vec<_>>().join(",");
        format!(
            "[INSTALL]\nLogging=1\n\n\
             [ADDON]\nAddonPath={addons}\nDisabledAddons=Generic Depth\n\n\
             [GENERAL]\nEffectSearchPaths={effects}\nTextureSearchPaths={effects}\n\
             IntermediateCachePath={cache}\nPresetPath={preset}\nStartupPresetPath={preset}\n\
             PreprocessorDefinitions=RESHADE_DEPTH_INPUT_IS_REVERSED=0,RESHADE_DEPTH_LINEARIZATION_FAR_PLANE={far}\n\
             SkipLoadingDisabledEffects=1\nPerformanceMode=0\nPresetTransitionDuration=0\n\
             PresetShortcutKeys=\nPresetShortcutPaths=\n\n\
             [INPUT]\nKeyEffects=0,0,0,0\nKeyNextPreset=0,0,0,0\nKeyPreviousPreset=0,0,0,0\nKeyReload=0,0,0,0\nKeyScreenshot=0,0,0,0\n\n\
             [OVERLAY]\nTutorialProgress=4\nShowPresetTransitionMessage=0\nShowScreenshotMessage=0\n\
             ShowFPS=0\nShowClock=0\nShowFrameTime=0\nShowPresetName=0\nAutoSavePreset=0\n",
            addons = ini_path(&self.addon_dir),
            effects = list(&self.effect_dirs),
            cache = ini_path(&self.base.join("cache")),
            preset = ini_path(&self.preset),
            far = FAR_PLANE as u32,
        )
    }

    /// Write `ReShade.ini` into the session folder.
    pub fn write(&self) -> Result<()> {
        fs::create_dir_all(&self.base)?;
        write_atomic(&self.base.join("ReShade.ini"), &self.ini())
    }
}

/// One CS2 launch's ReShade folder `base` (a new or empty folder Sightline
/// owns, never in CS2's install): `ReShade.ini` and the preset with `dof`'s
/// values, fixed for the launch (research §33.9). Returns what
/// [`crate::launch::launch_with`] needs.
pub fn prepare_session(
    base: &Path,
    inst: &Installed,
    dof: &DepthOfField,
) -> Result<crate::launch::ReShadeLaunch> {
    let presets = base.join("presets");
    fs::create_dir_all(&presets).with_context(|| format!("creating {}", presets.display()))?;
    let preset = presets.join("dof.ini");
    write_atomic(&preset, &CinematicDof::for_setting(dof).preset())?;
    SessionConfig::for_install(base, inst, &preset).write()?;
    Ok(crate::launch::ReShadeLaunch {
        dll: inst.dll(),
        base_dir: base.to_path_buf(),
    })
}

/// The add-on's name as ReShade logs it (`addon_manager.cpp` L537 at v6.9.1).
pub const ADDON_LOG_NAME: &str = "ReShade_advancedfx";
/// The effect a depth of field shot needs.
pub const EFFECT_FILE: &str = "CinematicDOF.fx";
/// The most read from one log file.
const MAX_LOG: u64 = 16 << 20;

/// Is `line` a message about [`EFFECT_FILE`] starting with `what`, e.g.
/// `Successfully compiled '<path>\CinematicDOF.fx' in 0.46 s.`? The path is
/// matched by its last component, so an apostrophe elsewhere in it doesn't
/// matter.
fn about_effect(line: &str, what: &str) -> bool {
    let Some(at) = line.find(what) else {
        return false;
    };
    let rest = line[at + what.len()..].to_ascii_lowercase();
    let name = format!("{}'", EFFECT_FILE.to_ascii_lowercase());
    rest.match_indices(&name)
        .any(|(i, _)| i == 0 || matches!(rest.as_bytes()[i - 1], b'\\' | b'/'))
}

/// What a launch's `ReShade.log` says about depth of field: `Ok` once HLAE's
/// add-on registered and CinematicDOF compiled, with no failure logged for
/// either (research §33.11). The messages are ReShade 6.9.1's:
/// `Registered add-on "…"`, `Failed to register add-on`, `Failed to load
/// add-on` (`addon_manager.cpp`), `Successfully compiled '…'` and `Failed to
/// compile '…'` (`runtime.cpp` L2155-2167). CinematicDOF's missing textures
/// are logged as errors too (§33.6) and don't count.
pub fn check_log(log: &str) -> std::result::Result<(), String> {
    let registered = format!("Registered add-on \"{ADDON_LOG_NAME}\"");
    let mut addon = false;
    let mut compiled = false;
    for line in log.lines() {
        if line.contains("Failed to register add-on") || line.contains("Failed to load add-on") {
            return Err("ReShade couldn't load HLAE's add-on".into());
        }
        if about_effect(line, "Failed to compile '") {
            return Err(format!("ReShade couldn't compile {EFFECT_FILE}"));
        }
        addon |= line.contains(&registered);
        compiled |= about_effect(line, "Successfully compiled '");
    }
    if log.trim().is_empty() {
        return Err("ReShade's log is empty: it didn't load".into());
    }
    if !addon {
        return Err("ReShade loaded but HLAE's add-on didn't register".into());
    }
    if !compiled {
        return Err(format!("ReShade didn't compile {EFFECT_FILE}"));
    }
    Ok(())
}

/// [`check_log`] on the `ReShade.log` in a launch's ReShade folder (`base`,
/// the one [`prepare_session`] wrote). ReShade writes it through
/// (`FILE_FLAG_WRITE_THROUGH`) and shares it for reading (`dll_log.cpp`
/// L40), so it can be read while CS2 still runs. If that name is taken it
/// tries `ReShade.log1` to `.log10` (`dll_main.cpp` L161-174); those are
/// read too.
pub fn check_session_log(base: &Path) -> std::result::Result<(), String> {
    let names = std::iter::once("ReShade.log".to_owned())
        .chain((1..=10).map(|i| format!("ReShade.log{i}")));
    let mut text = String::new();
    let mut found = false;
    for name in names {
        let Ok(f) = fs::File::open(base.join(name)) else {
            continue;
        };
        found = true;
        let mut bytes = Vec::new();
        if let Err(e) = f.take(MAX_LOG).read_to_end(&mut bytes) {
            return Err(format!("couldn't read ReShade's log: {e}"));
        }
        text.push_str(&String::from_utf8_lossy(&bytes));
        text.push('\n');
    }
    if !found {
        return Err("ReShade wrote no log, so it didn't load".into());
    }
    check_log(&text)
}

/// Write a file through a temp file and a rename, so ReShade never reads half
/// of it.
pub fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_holds_the_ini_and_the_preset() {
        let dir = crate::test_dir::TestDir::new("reshade-session");
        let inst = Installed {
            dir: dir.join("tools").join("reshade-6.9.1"),
            version: VERSION.into(),
            addon_version: ADDON_VERSION.into(),
        };
        let base = dir.join("session");
        let dof = DepthOfField {
            on: true,
            focus: 87.5,
            blur: 1.0,
        };
        let launch = prepare_session(&base, &inst, &dof).unwrap();
        assert_eq!(launch.dll, inst.dll());
        assert_eq!(launch.base_dir, base);
        let ini = fs::read_to_string(base.join("ReShade.ini")).unwrap();
        assert!(ini.contains("dof.ini"), "{ini}");
        assert!(ini.contains("PresetShortcutKeys=\n"), "no shortcuts: {ini}");
        assert!(ini.starts_with("[INSTALL]\nLogging=1\n"), "{ini}");
        let preset = fs::read_to_string(base.join("presets").join("dof.ini")).unwrap();
        assert!(preset.contains("FNumber=1.400000") && preset.contains("UseAutoFocus=0"));
    }

    /// A real render's `ReShade.log` (2026-12-21, research §33.7), paths
    /// replaced by `<path>` and the hook and device lines left out.
    const RENDER_LOG: &str = include_str!("../../../fixtures/reshade/render-log.txt");

    #[test]
    fn a_real_log_confirms_depth_of_field() {
        assert_eq!(check_log(RENDER_LOG), Ok(()));
        // Before CS2 quits: the end of the log isn't there yet.
        let running: String = RENDER_LOG
            .lines()
            .take_while(|l| !l.contains("Exiting"))
            .filter(|l| !l.contains("Unregistered"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(check_log(&running), Ok(()));
        // An apostrophe in the folder, a warning compile, forward slashes.
        let odd: String = RENDER_LOG
            .lines()
            .filter(|l| !l.contains("permutation"))
            .map(|l| format!("{l}\n"))
            .collect::<String>()
            .replace(
                "'<path>\\CinematicDOF.fx' in",
                "'C:\\O'Neil/CinematicDOF.fx' in",
            )
            .replace(" in 0.459000 s.", " in 0.459000 s with warnings:");
        assert!(odd.contains("O'Neil/CinematicDOF.fx' in 0.459000 s with warnings:"));
        assert_eq!(check_log(&odd), Ok(()));
    }

    #[test]
    fn a_log_without_the_add_on_or_the_effect_fails() {
        let no_addon: String = RENDER_LOG
            .lines()
            .filter(|l| !l.contains("Registered add-on"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(check_log(&no_addon).unwrap_err().contains("add-on"));
        let not_compiled: String = RENDER_LOG
            .lines()
            .filter(|l| !l.contains("Successfully compiled"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(
            check_log(&not_compiled)
                .unwrap_err()
                .contains("didn't compile")
        );
        let failed = RENDER_LOG.replacen(
            "Successfully compiled '<path>\\CinematicDOF.fx' permutation in 0.286000 s.",
            "Failed to compile '<path>\\CinematicDOF.fx' permutation!",
            1,
        );
        assert_ne!(failed, RENDER_LOG);
        assert!(check_log(&failed).unwrap_err().contains("couldn't compile"));
        let addon_failed = format!(
            "{RENDER_LOG}12:00:00:000 [ 1] | ERROR | Failed to load add-on from '<path>\\ReShade_advancedfx.addon' with error code 126!\n"
        );
        assert!(
            check_log(&addon_failed)
                .unwrap_err()
                .contains("couldn't load")
        );
        // Another effect, or a name that only ends the same way, isn't it.
        let other = RENDER_LOG.replace("\\CinematicDOF.fx'", "\\MyCinematicDOF.fx'");
        assert!(check_log(&other).is_err());
        assert!(check_log("").is_err());
        // Missing textures alone are not a failure (they are in the log above).
        assert!(RENDER_LOG.contains("was not found in any of the texture search paths"));
    }

    #[test]
    fn the_session_log_is_read_from_the_launch_folder() {
        let dir = crate::test_dir::TestDir::new("reshade-log");
        assert!(check_session_log(&dir).unwrap_err().contains("no log"));
        fs::write(dir.join("ReShade.log"), "").unwrap();
        fs::write(dir.join("ReShade.log1"), RENDER_LOG).unwrap();
        assert_eq!(check_session_log(&dir), Ok(()));
        fs::remove_file(dir.join("ReShade.log1")).unwrap();
        assert!(check_session_log(&dir).unwrap_err().contains("empty"));
    }

    #[test]
    fn the_archive_is_found_as_the_setup_finds_it() {
        let mut exe = vec![0u8; 2048];
        // A PK header with zeros after it doesn't count.
        exe[512..516].copy_from_slice(b"PK\x03\x04");
        exe[1024..1028].copy_from_slice(b"PK\x03\x04");
        exe[1030] = 8;
        assert_eq!(archive_offset(&exe), Some(1024));
        // Not on a block boundary: not found.
        let mut exe = vec![0u8; 2048];
        exe[100..104].copy_from_slice(b"PK\x03\x04");
        exe[106] = 1;
        assert_eq!(archive_offset(&exe), None);
    }

    #[test]
    fn the_session_ini_points_everything_outside_the_game() {
        let c = SessionConfig {
            base: PathBuf::from(r"C:\T\s"),
            addon_dir: PathBuf::from(r"C:\L\reshade-6.9.1\addons"),
            effect_dirs: vec![
                PathBuf::from(r"C:\L\reshade-6.9.1\shaders"),
                PathBuf::from(r"C:\a,b"),
            ],
            preset: PathBuf::from(r"\\?\C:\T\s\dof.ini"),
        };
        let ini = c.ini();
        assert!(ini.contains(r"AddonPath=C:\L\reshade-6.9.1\addons"));
        assert!(ini.contains(r"EffectSearchPaths=C:\L\reshade-6.9.1\shaders,C:\a,,b"));
        assert!(ini.contains(r"PresetPath=C:\T\s\dof.ini"));
        assert!(ini.contains("DisabledAddons=Generic Depth"));
        assert!(ini.contains("TutorialProgress=4"));
        assert!(ini.contains("PresetShortcutKeys=\nPresetShortcutPaths=\n"));
        assert!(ini.contains("KeyNextPreset=0,0,0,0"));
        assert!(ini.contains("RESHADE_DEPTH_INPUT_IS_REVERSED=0"));
    }

    #[test]
    fn the_preset_turns_mouse_focus_off() {
        let p = CinematicDof {
            auto_focus: false,
            focus_plane: 12.5,
            focal_length: 100.0,
            f_number: 2.8,
            far_max_blur: 1.0,
            near_max_blur: 1.0,
            quality: 7.0,
        }
        .preset();
        assert!(p.starts_with("Techniques=CinematicDOF@CinematicDOF.fx\n"));
        assert!(p.contains("UseMouseDrivenAutoFocus=0"));
        assert!(p.contains("UseAutoFocus=0"));
        assert!(p.contains("ManualFocusPlane=12.500000"));
    }

    #[test]
    fn focus_maps_source_units_to_metres_near_the_camera() {
        // 1000 × linear depth is close to the distance in metres (1 u =
        // 1 inch): it counts from the near plane, so it is short by about
        // n/z close up, and bends a little far away.
        for units in [100.0, 300.0, 800.0, 2000.0] {
            let m = focus_plane(units);
            let want = units * METRES_PER_UNIT;
            let slack = NEAR_PLANE / units + 0.03;
            assert!(
                (m - want).abs() / want < slack,
                "{units} u: {m} m, want {want}"
            );
        }
        assert_eq!(focus_plane(0.0), 0.1);
        assert_eq!(focus_plane(f64::NAN), 0.1);
        assert_eq!(focus_plane(1e9), 150.0);
        // Sightline's offered range is inside what CinematicDOF can reach.
        let (lo, hi) = sightline_core::visuals::DOF_FOCUS_RANGE.into_inner();
        assert!(FOCUS_RANGE_UNITS.contains(&lo) && FOCUS_RANGE_UNITS.contains(&hi));
        let lens = CinematicDof::for_setting(&DepthOfField {
            on: true,
            focus: 87.5,
            blur: 1.0,
        });
        assert!((lens.f_number - 1.4).abs() < 1e-9 && (lens.focus_plane - 2.06).abs() < 0.01);
        // No near blur, so the gun stays sharp (§33.12), written exactly 0:
        // CinematicDOF tests `NearPlaneMaxBlur != 0`.
        assert_eq!(lens.near_max_blur, 0.0);
        assert!(lens.preset().contains("\nNearPlaneMaxBlur=0.000000\n"));
        assert!((CinematicDof::for_setting(&DepthOfField::default()).f_number - 3.35).abs() < 0.01);
        // The ends of the reachable range sit just inside the shader's.
        let (lo, hi) = FOCUS_RANGE_UNITS.into_inner();
        assert!(focus_plane(lo) > 0.1 && focus_plane(lo) < 0.11);
        assert!(focus_plane(hi) < 150.0 && focus_plane(hi) > 149.0);
        // Measured in §33.7: the floor 150 u away read 0.9569175, 400 u 0.984.
        assert!((raw_depth(150.0) - 0.9569175).abs() < 2e-4);
        assert!((raw_depth(400.0) - 0.9840).abs() < 2e-4);
    }

    /// Downloads, verifies and unpacks the pinned files into a temp folder.
    /// Needs the internet; run with `--ignored`.
    #[test]
    #[ignore]
    fn installs_the_pinned_reshade() {
        let dir = crate::test_dir::TestDir::new("reshade-install");
        let mut last = 0;
        let inst = install(&dir, &mut |n, _| last = n, &AtomicBool::new(false)).unwrap();
        assert_eq!(last, download_total());
        assert_eq!(state(&dir), State::Installed(inst.clone()));
        // A changed file no longer counts as installed.
        fs::write(inst.shader_dir().join("ReShade.fxh"), "x").unwrap();
        assert!(matches!(state(&dir), State::Broken(_)));
    }
}
