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
//! - `show_start_screen`, `startup_animation`, `ui_scale` and
//!   `reduce_motion` (Settings > Interface). Reduce motion turns the
//!   on-screen animations off: camera glides, card and drawer slides,
//!   timeline zoom easing, key pops, pulses, and the startup animation.
//! - `map_textures`: draw the map's colour textures (View > Map textures,
//!   or the Map tab; Phase 7).
//! - `onboarding_done`: the getting-started tour was finished, skipped or
//!   turned down, so the start screen stops offering it (`onboarding`).
//! - `check_for_updates` (Settings > Interface, default on): ask GitHub for
//!   Sightline's latest release at startup, at most once a day
//!   (`last_update_check`, Unix seconds). `skipped_version` is a release the
//!   user chose to skip; `installing_update` is the version handed to the
//!   installer, checked on the next start (`app_update`).
//! - `missing_map` (`Ask`, `Import` or `Grid`; Settings > Interface, default
//!   `Ask`): what to do when a loaded demo's map isn't in the map folder
//!   (`loading`).
//! - `always_replace_paste` (Settings > Interface, default off): pasting
//!   keys onto ticks that already hold keys replaces them without asking
//!   (the toast says so and Undo puts them back). The paste prompt's
//!   "Always replace" box, offered from the second Replace, turns it on.
//! - `guides` (Show ▾ > Guides; the G key turns them on and off): which
//!   composition guides show over camera frames (`guides::Guides`, every
//!   field defaulted). `player_names` (Show ▾, default off): names over
//!   players in the viewport (`names`).
//! - `timeline_height` (0.1.7): the timeline's height in points after its
//!   top edge was dragged; `None` (the default) fits its tracks. Clamped to
//!   the window when used, so a bad value can't hide the viewport.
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
//!     startup_animation: true,
//!     ui_scale: 1.0,
//!     reduce_motion: false,
//!     map_textures: true,
//!     onboarding_done: false,
//!     check_for_updates: true,
//!     last_update_check: 1764500000,
//!     skipped_version: None,
//!     installing_update: None,
//!     missing_map: Ask,
//!     always_replace_paste: false,
//!     guides: (on: true, thirds: true, mask: Some(Scope)),
//!     player_names: false,
//!     timeline_height: Some(320.0),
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
use sightline_core::visuals::{VisualPreset, VisualSettings, built_in_presets};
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
    /// The user's own visual presets (Phase D); the built-in ones are not
    /// stored.
    pub visual_presets: Vec<VisualPreset>,
    pub recent: Vec<RecentProject>,
    pub demo_folders: Vec<PathBuf>,
    pub show_start_screen: bool,
    /// Play the logo animation at launch (`splash`).
    pub startup_animation: bool,
    /// Show the recording options before every render.
    pub ask_before_render: bool,
    pub ui_scale: f32,
    /// Turn the UI's animations off (camera glides, slides, pulses).
    pub reduce_motion: bool,
    /// Draw the map's colour textures, read from CS2's VPKs (Phase 7).
    pub map_textures: bool,
    /// The getting-started tour was taken or turned down (`onboarding`):
    /// the start screen stops offering it.
    pub onboarding_done: bool,
    /// Ask GitHub for Sightline's latest release at startup (`app_update`).
    pub check_for_updates: bool,
    /// When the startup check last asked GitHub (Unix seconds; 0 = never).
    pub last_update_check: u64,
    /// A release the user chose to skip: the startup check stays quiet
    /// about it (Help > Check for updates still shows it).
    pub skipped_version: Option<String>,
    /// The version handed to the installer before Sightline closed; the
    /// next start says whether it installed, then clears it.
    pub installing_update: Option<String>,
    /// What to do when a demo's map isn't in the map folder (`loading`).
    pub missing_map: MissingMap,
    /// Paste keys over keys already on those ticks without asking
    /// (`editor::paste`; the toast says so and Undo puts them back).
    pub always_replace_paste: bool,
    /// Composition guides (Show ▾ > Guides, `guides`).
    pub guides: crate::guides::Guides,
    /// Names over players in the viewport (Show ▾ > Player names, `names`).
    pub player_names: bool,
    /// Play in CS2's options (Settings > Preview, research §27.6).
    pub preview: sightline_hlae::preview::PreviewOptions,
    /// The timeline's height in points, set by dragging its top edge
    /// (`timeline::clamp_height`); `None` fits the tracks, as before 0.1.7.
    pub timeline_height: Option<f32>,
    pub paths: UserPaths,
    pub keys: Option<crate::bindings::KeyOverrides>,
}

/// What Sightline does when a loaded demo's map has no `.glb` yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissingMap {
    /// Show the missing-map prompt.
    #[default]
    Ask,
    /// Import it from CS2 without asking (the prompt still shows when the
    /// CLI or CS2 can't be found).
    Import,
    /// Draw the ground grid, with no prompt.
    Grid,
}

impl MissingMap {
    pub const ALL: [MissingMap; 3] = [Self::Ask, Self::Import, Self::Grid];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask me",
            Self::Import => "Import it from CS2",
            Self::Grid => "Use the grid",
        }
    }
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            presets: Vec::new(),
            visual_presets: Vec::new(),
            recent: Vec::new(),
            demo_folders: Vec::new(),
            show_start_screen: true,
            startup_animation: true,
            ask_before_render: true,
            ui_scale: 1.0,
            reduce_motion: false,
            map_textures: true,
            onboarding_done: false,
            check_for_updates: true,
            last_update_check: 0,
            skipped_version: None,
            installing_update: None,
            missing_map: MissingMap::Ask,
            always_replace_paste: false,
            guides: crate::guides::Guides::default(),
            player_names: false,
            preview: sightline_hlae::preview::PreviewOptions::default(),
            timeline_height: None,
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

    /// The built-in visual presets, then the user's.
    pub fn all_visual_presets(&self) -> Vec<VisualPreset> {
        let mut all = built_in_presets();
        all.extend(self.visual_presets.iter().cloned());
        all
    }

    /// Add a visual preset, or replace the user's one with the same name.
    /// Built-in names are refused. Returns the trimmed name.
    pub fn upsert_visual(&mut self, name: &str, settings: VisualSettings) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            bail!("give the preset a name");
        }
        if built_in_presets()
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(name))
        {
            bail!("\"{name}\" is a built-in preset; pick another name");
        }
        match self.visual_presets.iter_mut().find(|p| p.name == name) {
            Some(p) => p.settings = settings,
            None => self.visual_presets.push(VisualPreset {
                name: name.to_string(),
                settings,
            }),
        }
        Ok(name.to_string())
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

    /// Move preset `from` into gap `gap` of the list (0 is before the first
    /// preset, `len` after the last), the order the preset dropdowns show.
    /// Returns whether the order changed.
    pub fn move_preset(&mut self, from: usize, gap: usize) -> bool {
        let n = self.presets.len();
        if from >= n || gap > n {
            return false;
        }
        let to = if gap > from { gap - 1 } else { gap };
        if to == from {
            return false;
        }
        let p = self.presets.remove(from);
        self.presets.insert(to, p);
        true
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
    use crate::test_dir::TestDir;

    fn temp_dir(name: &str) -> TestDir {
        TestDir::new(&format!("settings-test-{name}"))
    }

    #[test]
    fn visual_presets_are_kept_beside_the_built_in_ones() {
        let mut s = UserSettings::default();
        let mut v = VisualSettings {
            sky: sightline_core::visuals::Sky::Off,
            ..VisualSettings::default()
        };
        assert!(s.upsert_visual(" clean ", v.clone()).is_err());
        assert!(s.upsert_visual("  ", v.clone()).is_err());
        assert_eq!(s.upsert_visual(" Night ", v.clone()).unwrap(), "Night");
        v.no_fog = true;
        s.upsert_visual("Night", v.clone()).unwrap();
        assert_eq!(s.visual_presets.len(), 1);
        let all = s.all_visual_presets();
        assert_eq!(all.len(), built_in_presets().len() + 1);
        assert_eq!(all.last().unwrap().settings, v);
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn presets_move_into_a_gap() {
        let mut s = UserSettings::default();
        for n in ["a", "b", "c", "d"] {
            s.upsert(n, RenderSettings::default()).unwrap();
        }
        let order = |s: &UserSettings| {
            s.presets
                .iter()
                .map(|p| p.name.as_str())
                .collect::<String>()
        };
        assert!(s.move_preset(0, 2), "a into the gap between b and c");
        assert_eq!(order(&s), "bacd");
        assert!(s.move_preset(3, 0), "d to the top");
        assert_eq!(order(&s), "dbac");
        assert!(s.move_preset(0, 4), "d to the bottom");
        assert_eq!(order(&s), "bacd");
        // Dropping next to itself, or out of range, changes nothing.
        assert!(!s.move_preset(1, 1));
        assert!(!s.move_preset(1, 2));
        assert!(!s.move_preset(4, 0));
        assert!(!s.move_preset(0, 5));
        assert_eq!(order(&s), "bacd");
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(order(&back), "bacd", "the order is saved");
    }

    #[test]
    fn timeline_height_round_trips_and_old_files_lack_it() {
        let s = UserSettings::from_ron("(timeline_height: Some(320.0))").unwrap();
        assert_eq!(s.timeline_height, Some(320.0));
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(back.timeline_height, Some(320.0));
        assert_eq!(
            UserSettings::from_ron("(version: 1)")
                .unwrap()
                .timeline_height,
            None
        );
    }

    #[test]
    fn always_replace_paste_round_trips_and_old_files_lack_it() {
        let s = UserSettings::from_ron("(always_replace_paste: true)").unwrap();
        assert!(s.always_replace_paste);
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert!(back.always_replace_paste);
        assert_eq!(back, s);
        // A file written before the setting existed asks, as before.
        let old = UserSettings::from_ron("(version: 1)").unwrap();
        assert!(!old.always_replace_paste);
        assert!(!UserSettings::default().always_replace_paste);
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
        assert!(
            p.settings.visuals.settings.hide_xray,
            "unset fields take their defaults"
        );
        assert!(s.visual_presets.is_empty());
        let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
        assert_eq!(back, s);
        assert!(UserSettings::from_ron("(version: 2)").is_err());
        assert!(UserSettings::from_ron("not ron").is_err());
    }

    #[test]
    fn phase_4_files_get_phase_5_defaults() {
        let s = UserSettings::from_ron("(version: 1, presets: [])").unwrap();
        assert!(s.show_start_screen);
        assert!(s.startup_animation, "the animation plays for older files");
        assert!(
            s.ask_before_render,
            "older files show the recording options"
        );
        assert_eq!(s.ui_scale, 1.0);
        assert!(!s.reduce_motion, "animations stay on for older files");
        assert!(s.map_textures);
        assert!(!s.onboarding_done, "older files are offered the tour once");
        assert!(s.check_for_updates, "older files check for updates");
        assert_eq!(s.last_update_check, 0);
        assert!(s.skipped_version.is_none() && s.installing_update.is_none());
        assert!(
            !s.always_replace_paste,
            "older files still ask before replacing"
        );
        assert!(s.recent.is_empty() && s.demo_folders.is_empty() && s.keys.is_none());
        assert_eq!(s.paths, UserPaths::default());
        assert_eq!(
            s.missing_map,
            MissingMap::Ask,
            "older files get the prompt, not a silent import"
        );
    }

    #[test]
    fn missing_map_round_trips_and_old_files_still_load() {
        for choice in MissingMap::ALL {
            let s = UserSettings {
                missing_map: choice,
                ..UserSettings::default()
            };
            let back = UserSettings::from_ron(&s.to_ron().unwrap()).unwrap();
            assert_eq!(back.missing_map, choice);
            assert_eq!(back, s);
        }
        let s = UserSettings::from_ron("(version: 1, missing_map: Grid)").unwrap();
        assert_eq!(s.missing_map, MissingMap::Grid);
        let s = UserSettings::from_ron("(version: 1, missing_map: Import)").unwrap();
        assert_eq!(s.missing_map, MissingMap::Import);
        // A file from before the setting existed parses and keeps its data.
        let s = UserSettings::from_ron("(version: 1, ui_scale: 1.5, show_start_screen: false)")
            .unwrap();
        assert_eq!(s.missing_map, MissingMap::Ask);
        assert_eq!(s.ui_scale, 1.5);
        assert!(!s.show_start_screen);
        // A newer file is still refused (so it is never overwritten).
        assert!(UserSettings::from_ron("(version: 2, missing_map: Grid)").is_err());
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
