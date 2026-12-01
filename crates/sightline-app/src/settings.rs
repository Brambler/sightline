//! Per-user settings in `%APPDATA%\Sightline\settings.ron` (Phases 4-5).
//!
//! The file holds:
//!
//! - `presets`: named copies of a project's render settings (frame rate,
//!   window size, output folder, configs, commands and the rest of the
//!   Record section), so a setup can be reused across projects.
//! - `recent`: the last [`MAX_RECENT`] projects opened or saved, newest
//!   first, for the start screen and File > Open recent.
//! - `demo_folders`: folders the user added to the start screen's "Demos
//!   found" list (CS2's replays folder and Downloads are always searched).
//! - `show_start_screen`, `ui_scale` and `reduce_motion` (Settings >
//!   Interface). Reduce motion turns the on-screen animations off: camera
//!   glides, card and drawer slides, timeline zoom easing, key pops, pulses.
//! - `map_textures`: draw the map's colour textures (View > Map textures,
//!   or the Map tab; Phase 7).
//! - `paths`: install and folder paths set in Settings > Paths. The command
//!   line and `sightline.local.ron` win over them.
//! - `keys`: the actions rebound or unbound in Settings > Keys, each with
//!   its chords (`[]` = unbound); absent means the defaults.
//!
//! Format (RON, version 1; the Phase 5 fields were added without a version
//! change because every field has a default and older builds ignore fields
//! they don't know). A hand-written file can leave anything out:
//!
//! ```ron
//! (
//!     version: 1,
//!     presets: [
//!         (name: "1440p 120", settings: (fps: 120.0, width: 2560, height: 1440)),
//!     ],
//!     recent: [
//!         (path: "C:\\Projects\\ace.sightline", map: Some("de_inferno"), paths: 2, opened: 1764500000),
//!     ],
//!     demo_folders: ["D:\\Demos"],
//!     show_start_screen: true,
//!     ui_scale: 1.0,
//!     reduce_motion: false,
//!     map_textures: true,
//!     paths: (hlae_dir: Some("D:\\HLAE")),
//!     keys: Some((actions: [(Redo, []), (Save, [(key: "F5")])])),
//! )
//! ```
//!
//! A file that doesn't parse, or comes from a newer Sightline, is never
//! overwritten: presets can't be saved until it is fixed or moved away.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use sightline_hlae::render::RenderSettings;

use crate::editor::Notice;

/// The settings file format this build reads and writes.
pub const FORMAT_VERSION: u32 = 1;

/// `%APPDATA%\Sightline\settings.ron`, when `APPDATA` is set.
pub fn default_file() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Sightline").join("settings.ron"))
}

/// How many recent projects are kept.
pub const MAX_RECENT: usize = 10;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub version: u32,
    pub presets: Vec<RenderPreset>,
    pub recent: Vec<RecentProject>,
    pub demo_folders: Vec<PathBuf>,
    pub show_start_screen: bool,
    /// Show the recording options before every render.
    pub ask_before_render: bool,
    pub ui_scale: f32,
    /// Turn the UI's animations off (camera glides, slides, pulses).
    pub reduce_motion: bool,
    /// Draw the map's colour textures, read from CS2's VPKs (Phase 7).
    pub map_textures: bool,
    pub paths: UserPaths,
    pub keys: Option<crate::bindings::KeyOverrides>,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            presets: Vec::new(),
            recent: Vec::new(),
            demo_folders: Vec::new(),
            show_start_screen: true,
            ask_before_render: true,
            ui_scale: 1.0,
            reduce_motion: false,
            map_textures: true,
            paths: UserPaths::default(),
            keys: None,
        }
    }
}

/// A project on the recent list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentProject {
    pub path: PathBuf,
    /// The map's name (the map file's stem), if the project names a map.
    #[serde(default)]
    pub map: Option<String>,
    /// Number of camera paths when it was last opened or saved.
    #[serde(default)]
    pub paths: usize,
    /// When it was last opened or saved, in seconds since 1970 (UTC).
    #[serde(default)]
    pub opened: u64,
}

impl RecentProject {
    /// The name shown for it: the file name without `.sightline`.
    pub fn name(&self) -> String {
        self.path.file_stem().map_or_else(
            || self.path.display().to_string(),
            |s| s.to_string_lossy().into_owned(),
        )
    }
}

/// Paths set in Settings > Paths. Each one is used only when neither the
/// command line nor `sightline.local.ron` gives it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserPaths {
    pub hlae_dir: Option<PathBuf>,
    pub steam_dir: Option<PathBuf>,
    pub cs2_exe: Option<PathBuf>,
    pub source2viewer_cli: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    pub render_dir: Option<PathBuf>,
}

/// Seconds since 1970 now.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// "just now", "5 min ago", "3 h ago", "2 days ago", for the recent list.
pub fn ago(now: u64, then: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..60 => "just now".into(),
        60..3600 => format!("{} min ago", s / 60),
        3600..86_400 => format!("{} h ago", s / 3600),
        86_400..172_800 => "yesterday".into(),
        _ => format!("{} days ago", s / 86_400),
    }
}

/// Whether two paths name the same file (Windows paths ignore case).
pub fn same_file(a: &Path, b: &Path) -> bool {
    a == b || a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// A named copy of the Record section's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RenderPreset {
    pub name: String,
    #[serde(default)]
    pub settings: RenderSettings,
}

#[derive(Deserialize)]
struct VersionOnly {
    #[serde(default)]
    version: u32,
}

impl UserSettings {
    /// Parse the file. The version is checked first, so a newer file gets a
    /// clear message instead of a parse error.
    pub fn from_ron(text: &str) -> Result<Self> {
        let v: VersionOnly = ron::from_str(text).context("not a Sightline settings file")?;
        if v.version > FORMAT_VERSION {
            bail!(
                "settings format {} is newer than this build reads ({FORMAT_VERSION}); update Sightline",
                v.version
            );
        }
        let mut s: Self = ron::from_str(text)?;
        s.version = FORMAT_VERSION;
        Ok(s)
    }

    pub fn to_ron(&self) -> Result<String> {
        let mut text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())?;
        text.push('\n');
        Ok(text)
    }

    pub fn find(&self, name: &str) -> Option<&RenderPreset> {
        let name = name.trim();
        self.presets.iter().find(|p| p.name == name)
    }

    /// Add a preset, or replace the one with the same name. Returns whether
    /// one was replaced.
    pub fn upsert(&mut self, name: &str, settings: RenderSettings) -> Result<bool> {
        let name = name.trim();
        if name.is_empty() {
            bail!("give the preset a name");
        }
        settings
            .validate()
            .with_context(|| format!("preset \"{name}\""))?;
        if let Some(p) = self.presets.iter_mut().find(|p| p.name == name) {
            p.settings = settings;
            return Ok(true);
        }
        self.presets.push(RenderPreset {
            name: name.to_string(),
            settings,
        });
        Ok(false)
    }

    /// Remove the preset with this name. Returns whether there was one.
    pub fn remove(&mut self, name: &str) -> bool {
        let name = name.trim();
        let before = self.presets.len();
        self.presets.retain(|p| p.name != name);
        self.presets.len() != before
    }

    /// Put a project at the top of the recent list (replacing its old
    /// entry), keeping at most [`MAX_RECENT`].
    pub fn touch_recent(&mut self, entry: RecentProject) {
        self.recent.retain(|r| !same_file(&r.path, &entry.path));
        self.recent.insert(0, entry);
        self.recent.truncate(MAX_RECENT);
    }

    /// Take a project off the recent list. Returns whether it was there.
    pub fn remove_recent(&mut self, path: &Path) -> bool {
        let before = self.recent.len();
        self.recent.retain(|r| !same_file(&r.path, path));
        self.recent.len() != before
    }

    /// Add a folder to search for demos. False if it was already there.
    pub fn add_demo_folder(&mut self, dir: PathBuf) -> bool {
        if self.demo_folders.iter().any(|d| same_file(d, &dir)) {
            return false;
        }
        self.demo_folders.push(dir);
        true
    }
}

/// The user's settings file and what was read from it.
#[derive(Resource, Debug)]
pub struct UserSettingsFile {
    pub file: Option<PathBuf>,
    pub settings: UserSettings,
    /// Why the file could not be read. Saving is refused while this is set,
    /// so a file Sightline doesn't understand is never overwritten.
    pub error: Option<String>,
    /// Result of the last save, for the UI.
    pub notice: Option<Notice>,
}

impl UserSettingsFile {
    /// Read the file; a missing file is an empty one.
    pub fn load(file: Option<PathBuf>) -> Self {
        let mut out = Self {
            file,
            settings: UserSettings::default(),
            error: None,
            notice: None,
        };
        let Some(file) = &out.file else {
            out.error = Some("APPDATA is not set, so there is nowhere to keep presets".into());
            return out;
        };
        match std::fs::read_to_string(file) {
            Ok(text) => match UserSettings::from_ron(&text) {
                Ok(s) => out.settings = s,
                Err(e) => out.error = Some(format!("{}: {e:#}", file.display())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => out.error = Some(format!("reading {}: {e}", file.display())),
        }
        out
    }

    /// Write the file: to a temporary file first, then renamed over it.
    pub fn save(&self) -> Result<()> {
        if let Some(e) = &self.error {
            bail!("not saving over a settings file that could not be read ({e})");
        }
        let Some(file) = &self.file else {
            bail!("APPDATA is not set, so there is nowhere to keep presets");
        };
        write_atomic(file, &self.settings.to_ron()?)
    }
}

fn write_atomic(file: &Path, text: &str) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = file.with_extension("ron.tmp");
    std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, file).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sightline-settings-test-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn short_files_fill_in_defaults() {
        let s = UserSettings::from_ron(
            r#"(presets: [(name: "1440p 120", settings: (fps: 120.0, width: 2560, height: 1440))])"#,
        )
        .unwrap();
        assert_eq!(s.version, FORMAT_VERSION);
        let p = s.find(" 1440p 120 ").unwrap();
        assert_eq!((p.settings.width, p.settings.height), (2560, 1440));
        assert_eq!(p.settings.fps, 120.0);
        assert!(p.settings.hide_xray, "unset fields take their defaults");
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(back, s);
        assert!(UserSettings::from_ron("(version: 2)").is_err());
        assert!(UserSettings::from_ron("not ron").is_err());
    }

    #[test]
    fn phase_4_files_get_phase_5_defaults() {
        let s = UserSettings::from_ron("(version: 1, presets: [])").unwrap();
        assert!(s.show_start_screen);
        assert!(
            s.ask_before_render,
            "older files show the recording options"
        );
        assert_eq!(s.ui_scale, 1.0);
        assert!(!s.reduce_motion, "animations stay on for older files");
        assert!(s.map_textures);
        assert!(s.recent.is_empty() && s.demo_folders.is_empty() && s.keys.is_none());
        assert_eq!(s.paths, UserPaths::default());
    }

    #[test]
    fn recent_list_is_newest_first_without_duplicates_and_capped() {
        let mut s = UserSettings::default();
        let entry = |p: &str, t| RecentProject {
            path: PathBuf::from(p),
            map: Some("de_inferno".into()),
            paths: 1,
            opened: t,
        };
        for i in 0..12 {
            s.touch_recent(entry(&format!("C:\\p\\{i}.sightline"), i));
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].opened, 11);
        s.touch_recent(entry("c:\\P\\5.SIGHTLINE", 99));
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!(s.recent[0].opened, 99);
        assert_eq!(s.recent.iter().filter(|r| r.opened == 5).count(), 0);
        assert_eq!(s.recent[0].name(), "5");
        assert!(s.remove_recent(Path::new("C:\\p\\5.sightline")));
        assert!(!s.remove_recent(Path::new("C:\\p\\5.sightline")));
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(back, s);

        assert!(s.add_demo_folder(PathBuf::from("D:\\Demos")));
        assert!(!s.add_demo_folder(PathBuf::from("d:\\demos")));
    }

    #[test]
    fn ago_reads_naturally() {
        assert_eq!(ago(100, 100), "just now");
        assert_eq!(ago(100, 200), "just now");
        assert_eq!(ago(600, 0), "10 min ago");
        assert_eq!(ago(7200, 0), "2 h ago");
        assert_eq!(ago(90_000, 0), "yesterday");
        assert_eq!(ago(3 * 86_400, 0), "3 days ago");
    }

    #[test]
    fn upsert_and_remove_by_name() {
        let mut s = UserSettings::default();
        let fast = RenderSettings {
            fps: 120.0,
            ..RenderSettings::default()
        };
        assert!(!s.upsert("Fast", fast.clone()).unwrap());
        assert!(s.upsert(" Fast ", RenderSettings::default()).unwrap());
        assert_eq!(s.presets.len(), 1);
        assert_eq!(s.find("Fast").unwrap().settings, RenderSettings::default());
        assert!(s.upsert("  ", fast.clone()).is_err());
        let odd = RenderSettings {
            width: 1921,
            ..RenderSettings::default()
        };
        assert!(s.upsert("Odd", odd).is_err(), "invalid settings refused");
        assert!(s.remove("Fast"));
        assert!(!s.remove("Fast"));
        assert!(s.presets.is_empty());
    }

    #[test]
    fn saves_and_loads_and_never_overwrites_a_bad_file() {
        let dir = temp_dir("io");
        let file = dir.join("Sightline").join("settings.ron");

        let mut f = UserSettingsFile::load(Some(file.clone()));
        assert!(f.error.is_none(), "a missing file is an empty one");
        f.settings.upsert("A", RenderSettings::default()).unwrap();
        f.save().unwrap();
        let again = UserSettingsFile::load(Some(file.clone()));
        assert!(again.error.is_none());
        assert_eq!(again.settings, f.settings);

        std::fs::write(&file, "(presets: [oops").unwrap();
        let bad = UserSettingsFile::load(Some(file.clone()));
        assert!(bad.error.is_some());
        assert!(bad.save().is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "(presets: [oops");

        let none = UserSettingsFile::load(None);
        assert!(none.error.is_some() && none.save().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
