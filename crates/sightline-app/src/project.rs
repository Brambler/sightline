//! Project files (`.sightline`) and the edit history.
//!
//! A project is Sightline's own file, written as RON. HLAE never reads it;
//! Phase 3 exports campaths for HLAE separately. Version 6 looks like this:
//!
//! ```ron
//! (
//!     version: 6,
//!     demo: Some("D:/demos/match.dem"),
//!     map: Some("D:/sightline-maps/de_inferno.glb"),
//!     paths: [
//!         (
//!             name: "Path 1",
//!             keys: [
//!                 (tick: 12000.0, pos: (100.0, -250.0, 160.0),
//!                  rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
//!             ],
//!             position_interp: Cubic,
//!             rotation_interp: SCubic,
//!             fov_interp: Cubic,
//!             hold: false,
//!             id: 1,
//!         ),
//!     ],
//!     shots: [
//!         (
//!             id: 1,
//!             name: "POV 1",
//!             player: 76561197960287930,
//!             start: 12000.0,
//!             end: 12320.0,
//!             fps: None,
//!             fov: Some(90.0),
//!             audio: None,
//!         ),
//!         (
//!             name: "Follow 1",
//!             player: 76561197960287930,
//!             start: 13000.0,
//!             end: 13320.0,
//!             follow: Some((back: 45.0, right: 22.0, up: 4.0, smoothing: 0.1)),
//!             id: 2,
//!         ),
//!     ],
//!     list: [
//!         Shot(2),
//!         Folder((id: 1, name: "Opening", items: [Path(1), Shot(1)])),
//!     ],
//!     render: (
//!         fps: 60.0,
//!         preroll_ticks: 128,
//!         preset: Some("afxFfmpegYuv420p"),
//!         commands: [],
//!         quit_after: true,
//!     ),
//!     view: Some((
//!         tick: Some(12000.0),
//!         camera: Some((pos: (0.0, 0.0, 512.0), pitch: 45.0, yaw: 0.0,
//!                       fov: 90.0, speed: 600.0)),
//!         path_camera: false,
//!         path: 0,
//!         key: None,
//!         shot: None,
//!         collapsed: [],
//!     )),
//! )
//! ```
//!
//! - Key times are demo ticks; positions are Source units; rotations are
//!   Source-space quaternions (`sightline_core::CameraKey`).
//! - Relative paths are resolved against the project file's folder when it
//!   is opened.
//! - A file with a newer `version` is refused rather than half-read.
//! - `render` (Phase 3, [`RenderSettings`]) and each of its fields default
//!   when missing, so files written before Phase 3 still load as version 1.
//! - Version 2 (Phase 5) adds `view` ([`ViewState`]): where the session was
//!   looking when it was saved (playhead tick, free camera, Free/Path view,
//!   active path and selected key). It is optional and every field defaults,
//!   so version 1 files open unchanged. View changes alone don't mark the
//!   project unsaved; they are saved with the next Save.
//! - Version 3 (POV shots, plan of 2026-12-02) adds `shots`
//!   ([`sightline_core::PovShot`]): a player's first-person view between
//!   two ticks, the player named by SteamID64, so a project with shots holds
//!   personal data and stays local like the demo. `view.shot` is the selected
//!   shot. Both default, so version 1 and 2 files open unchanged.
//! - The render queue's ticks (UI-5b) are `left_out: true` on a path or a
//!   shot the Render workspace leaves out. Ticked is the default, so the
//!   field is written only when it is `true` and older files open with
//!   everything ticked. It needs no new version.
//! - Version 4 (follow shots, 2026-12-03) adds `follow` to a shot
//!   ([`sightline_core::FollowCamera`]): the camera hangs off the player
//!   instead of looking through their eyes. It is written only on follow
//!   shots, so a version 4 file without follow shots differs from version 3
//!   only in the number; the bump keeps an older build from opening a follow
//!   shot as a POV shot (serde would drop the field it doesn't know).
//! - Version 5 (0.1.7, 2026-12-21) adds the shot list: an `id` on each path
//!   and shot (unique within paths, and within shots; 0 = not given one,
//!   and not written) and `list` ([`ListRow`]), the user's order with
//!   folders, one level deep. It replaces sorting by start tick in the shot
//!   list, the timeline, the Render queue and the batch's recording order.
//!   A file before version 5 has neither: it opens with
//!   ids given in file order and the list in start-tick order, as those
//!   versions showed it ([`Document::from_project`]). [`Document::tidy`]
//!   keeps the list whole. `view.collapsed` lists the collapsed folders.
//!   `names` (`sightline_core::names::PlayerNames`) is the project's own
//!   name for players, SteamID64 to name, sanitised on load and written
//!   only when there are any (research §22.13). A follow camera's `body`
//!   ([`sightline_core::BodyMount`], "Stay on the body after death",
//!   research §30) is new in 0.1.7 too: written only when set, so a file
//!   without such a shot differs only in the number; the bump keeps 0.1.6
//!   from opening one as a shot that ends at the death.
//! - Version 6 (2026-12-29) adds `show_on`
//!   ([`sightline_core::visuals::ShowOn`]) to the project's `visuals`: which
//!   kinds of shot (POV, follow, camera path) show its HUD and kill feed.
//!   Missing means every kind, as before, and it is written only when a kind
//!   is off; a new project starts with POV shots only
//!   ([`Document::new_project`]). The bump keeps 0.1.9 from showing the HUD
//!   on camera paths again and dropping the choice on saving.
//!   It also adds `hide_assists` to the kill feed settings
//!   ([`sightline_core::visuals::KillFeed`]); missing means off, as before.
//!   And it adds `from` ([`sightline_core::visuals::PresetCopy`]) to any
//!   `visuals` copied from a visual preset: what the preset was then, which
//!   tells a customised copy from one whose preset was saved over since
//!   (research §22.13). Renders never read it. Older files have none, and
//!   [`Document::note_origins`] fills it in only where it is certain.
//!
//! Undo/redo is snapshot based: [`History`] keeps whole copies of the camera
//! paths and POV shots (render settings are not undone, except the project's
//! look when a visual preset's button changed it: [`History::commit_look`]).
//! They are small (a few hundred keys at most), so copying is cheaper than
//! getting a command log right.

pub mod preset_update;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use sightline_core::names::PlayerNames;
use sightline_core::preset_link::Place;
use sightline_core::visuals::{VisualPreset, VisualSettings, Visuals};
use sightline_core::{CameraPath, PovShot};
use sightline_hlae::render::RenderSettings;

/// File extension for project files.
pub const EXTENSION: &str = "sightline";
/// The project format this build writes. Older versions are read; newer ones
/// are refused.
pub const FORMAT_VERSION: u32 = 6;
/// Undo steps kept.
pub const HISTORY_LIMIT: usize = 200;

/// The on-disk project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectFile {
    pub version: u32,
    #[serde(default)]
    pub demo: Option<PathBuf>,
    #[serde(default)]
    pub map: Option<PathBuf>,
    #[serde(default)]
    pub paths: Vec<CameraPath>,
    /// Version 3: POV shots.
    #[serde(default)]
    pub shots: Vec<PovShot>,
    #[serde(default)]
    pub render: RenderSettings,
    /// Version 5: the shot list (order and folders, by id). Missing in
    /// older files, which get start-tick order.
    #[serde(default)]
    pub list: Vec<ListRow>,
    /// Version 5: custom player names, SteamID64 to name (personal data,
    /// like the shots). Sanitised on load.
    #[serde(default, skip_serializing_if = "PlayerNames::is_empty")]
    pub names: PlayerNames,
    /// Version 2: the view when the project was saved.
    #[serde(default)]
    pub view: Option<ViewState>,
}

/// Where the session was looking (project version 2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewState {
    /// Playhead, in demo ticks.
    pub tick: Option<f64>,
    pub camera: Option<FreeCamera>,
    /// Looking through the active path (the Free/Path switch).
    pub path_camera: bool,
    /// Active path index.
    pub path: usize,
    /// Selected key on the active path.
    pub key: Option<usize>,
    /// Version 3: selected POV shot.
    pub shot: Option<usize>,
    /// Version 5: the shot list's collapsed folders, by id.
    pub collapsed: Vec<u32>,
}

/// The free camera's pose and settings: Source units and degrees.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FreeCamera {
    pub pos: [f64; 3],
    pub pitch: f64,
    pub yaw: f64,
    pub fov: f64,
    pub speed: f64,
}

#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

impl ProjectFile {
    pub fn new(demo: Option<PathBuf>, map: Option<PathBuf>, paths: Vec<CameraPath>) -> Self {
        Self {
            version: FORMAT_VERSION,
            demo,
            map,
            paths,
            shots: Vec::new(),
            render: RenderSettings::default(),
            list: Vec::new(),
            names: PlayerNames::default(),
            view: None,
        }
    }

    pub fn to_ron(&self) -> Result<String> {
        let mut text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default())?;
        text.push('\n');
        Ok(text)
    }

    /// Parse a project. The version is checked first, so a newer file gets a
    /// clear message instead of a parse error.
    pub fn from_ron(text: &str) -> Result<Self> {
        let v: VersionOnly = ron::from_str(text).context("not a Sightline project")?;
        if v.version > FORMAT_VERSION {
            bail!(
                "project format {} is newer than this build reads ({FORMAT_VERSION}); update Sightline",
                v.version
            );
        }
        let mut p: Self = ron::from_str(text)?;
        p.check_ticks()?;
        p.check_numbers()?;
        for path in &mut p.paths {
            path.normalize();
        }
        for shot in &mut p.shots {
            shot.normalize();
        }
        p.names = p.names.sanitized();
        p.version = FORMAT_VERSION;
        Ok(p)
    }

    /// A file can hold any `f64` as a tick (NaN, infinity, 1e300). Tick
    /// arithmetic everywhere else assumes a whole tick inside `i32`, so the
    /// file is refused here instead of reaching it: every key and shot tick
    /// must be finite and within [`crate::editor::TICK_LIMIT`]. The saved
    /// playhead is only a hint for where to look, so a bad one is dropped.
    fn check_ticks(&mut self) -> Result<()> {
        use crate::editor::tick_in_range;
        // Every edit writes whole key ticks, and no released version wrote
        // anything else, so a key between two ticks is a hand-edited file.
        // It is refused, not rounded: rounding could put two keys on one
        // tick and silently drop one. (A shot's ends are rounded by
        // `PovShot::normalize`: a shot is one range, so nothing can merge.)
        let whole = |t: f64| t.fract() == 0.0;
        for path in &self.paths {
            if let Some(k) = path.keys().iter().find(|k| !tick_in_range(k.tick.0)) {
                bail!(
                    "camera path {:?} has a key at tick {}, which is not a usable tick",
                    path.name,
                    k.tick.0
                );
            }
            if let Some(k) = path.keys().iter().find(|k| !whole(k.tick.0)) {
                bail!(
                    "camera path {:?} has a key at tick {}, between two ticks; \
                     keys must sit on whole ticks",
                    path.name,
                    k.tick.0
                );
            }
        }
        for shot in &self.shots {
            for t in [shot.start.0, shot.end.0] {
                if !tick_in_range(t) {
                    bail!(
                        "POV shot {:?} has a tick {t}, which is not a usable tick",
                        shot.name
                    );
                }
            }
        }
        if let Some(v) = &mut self.view
            && v.tick.is_some_and(|t| !tick_in_range(t))
        {
            v.tick = None;
        }
        Ok(())
    }

    /// A file can also hold NaN or infinity as a key's position, rotation or
    /// FOV, or a POV shot's frame rate or FOV. The wall check, the preview
    /// and renders use them as numbers, so the file is refused, naming the
    /// path and the key's tick, or the shot. (A follow camera's values are
    /// replaced by their defaults on load, `FollowCamera::normalize`.) So is
    /// one with such a number in what a path remembers as an impact shot.
    ///
    /// The visual settings' numbers (a path's, a shot's, the render
    /// settings') and the render frame rate are refused too: undo, the
    /// unsaved mark and the path preview compare the document with `==`
    /// every frame, and NaN never equals itself.
    fn check_numbers(&self) -> Result<()> {
        fn visuals_ok(v: Option<&Visuals>) -> bool {
            // The preset it came from is compared with `==` too.
            v.is_none_or(|v| {
                settings_ok(&v.settings) && v.from.as_ref().is_none_or(|f| settings_ok(&f.settings))
            })
        }
        fn settings_ok(s: &VisualSettings) -> bool {
            let m = &s.viewmodel;
            s.kill_feed
                .lifetime
                .iter()
                .chain(&m.offset)
                .all(|x| x.is_finite())
                && [m.fov, s.sky_brightness]
                    .iter()
                    .chain(&[s.grade.brightness, s.grade.contrast, s.grade.saturation])
                    .chain(&[s.dof.focus, s.dof.blur])
                    .all(|x| x.is_finite())
        }
        for path in &self.paths {
            if !visuals_ok(path.visuals.as_ref()) {
                bail!(
                    "camera path {:?} has a visual setting that is not a number",
                    path.name
                );
            }
        }
        for shot in &self.shots {
            if !visuals_ok(shot.visuals.as_ref()) {
                bail!(
                    "POV shot {:?} has a visual setting that is not a number",
                    shot.name
                );
            }
        }
        if !self.render.fps.is_finite() || !visuals_ok(Some(&self.render.visuals)) {
            bail!("the render settings hold a frame rate or visual setting that is not a number");
        }
        for path in &self.paths {
            if let Some(k) = path.keys().iter().find(|k| {
                let r = k.rot;
                !k.pos
                    .iter()
                    .chain(&[r.w, r.x, r.y, r.z, k.fov])
                    .all(|v| v.is_finite())
            }) {
                bail!(
                    "camera path {:?} has a key at tick {} whose position, rotation or FOV \
                     is not a number",
                    path.name,
                    k.tick.0
                );
            }
            if path.impact().is_some_and(|i| !i.is_finite()) {
                bail!(
                    "camera path {:?} has an impact shot number that is not a number",
                    path.name
                );
            }
        }
        for shot in &self.shots {
            if [shot.fps, shot.fov]
                .iter()
                .flatten()
                .any(|v| !v.is_finite())
            {
                bail!(
                    "POV shot {:?} has a frame rate or FOV that is not a number",
                    shot.name
                );
            }
        }
        Ok(())
    }

    /// Read a project file, resolving every relative path in it against its
    /// folder.
    pub fn read(file: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let mut p = Self::from_ron(&text).with_context(|| format!("reading {}", file.display()))?;
        let dir = file.parent().unwrap_or(Path::new(""));
        for path in p.files_mut() {
            if path.is_relative() && !path.as_os_str().is_empty() {
                *path = dir.join(&*path);
            }
        }
        Ok(p)
    }

    /// Every file and folder the project names.
    pub(crate) fn files_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        let r = &mut self.render;
        let own = self.paths.iter_mut().filter_map(|p| p.visuals.as_mut());
        let shots = self.shots.iter_mut().filter_map(|s| s.visuals.as_mut());
        let looks = std::iter::once(&mut r.visuals).chain(own).chain(shots);
        [&mut self.demo, &mut self.map, &mut r.output_dir]
            .into_iter()
            .flatten()
            .chain(&mut r.configs)
            .chain(looks.flat_map(|v| {
                // The copy of its preset names one too.
                let from = v.from.as_mut().map(|c| &mut c.settings);
                let both = std::iter::once(&mut v.settings).chain(from);
                both.filter_map(|s| s.grade.lut.as_mut())
            }))
    }

    /// Write the project: to a temporary file first, then renamed over the
    /// target, so a failed write never leaves half a project behind.
    pub fn write(&self, file: &Path) -> Result<()> {
        refuse_newer(file)?;
        let text = self.to_ron()?;
        let tmp = file.with_extension(format!("{EXTENSION}.tmp"));
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, file).with_context(|| format!("writing {}", file.display()))?;
        Ok(())
    }
}

/// Refuse to write over a project a newer Sightline wrote (Save as onto
/// it, or Save after a newer build replaced the file): this build would
/// drop what it doesn't know. A file that isn't a readable project is left
/// to the caller's choice, as before.
fn refuse_newer(file: &Path) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Ok(());
    };
    if let Ok(v) = ron::from_str::<VersionOnly>(&text)
        && v.version > FORMAT_VERSION
    {
        bail!(
            "{} was saved by a newer Sightline (project format {}); this build would lose \
             what it doesn't know, so it won't overwrite it. Save under another name",
            file.display(),
            v.version
        );
    }
    Ok(())
}

/// `path` with the `.sightline` extension added when it has none.
pub fn with_extension(path: &Path) -> PathBuf {
    if path.extension().is_some() {
        path.to_path_buf()
    } else {
        path.with_extension(EXTENSION)
    }
}

/// What the user is editing: the camera paths, the POV shots and how to
/// render them.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub paths: Vec<CameraPath>,
    pub shots: Vec<PovShot>,
    pub render: RenderSettings,
    /// Version 5: the shot list's order and folders, by id. Kept whole by
    /// [`Document::tidy`]; read through [`Document::ordered`] and
    /// [`Document::rows`], which tolerate an untidy list for the frame
    /// before it is tidied.
    pub list: Vec<ListRow>,
    /// Version 5: custom player names (`sightline_core::names`), shown
    /// through `hud_preview::shown_name` and used in recordings.
    pub names: PlayerNames,
}

/// A camera path or a POV shot by its index in the document. Indices
/// change when items are added or deleted; [`ListItem`] ids don't.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Item {
    Path(usize),
    Shot(usize),
}

/// A camera path or a POV shot by its stable id (project version 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ListItem {
    Path(u32),
    Shot(u32),
}

/// One top-level row of the shot list (project version 5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ListRow {
    Path(u32),
    Shot(u32),
    Folder(Folder),
}

impl ListRow {
    fn item(&self) -> Option<ListItem> {
        match *self {
            Self::Path(id) => Some(ListItem::Path(id)),
            Self::Shot(id) => Some(ListItem::Shot(id)),
            Self::Folder(_) => None,
        }
    }
}

impl From<ListItem> for ListRow {
    fn from(i: ListItem) -> Self {
        match i {
            ListItem::Path(id) => Self::Path(id),
            ListItem::Shot(id) => Self::Shot(id),
        }
    }
}

/// A folder in the shot list: a name and the items in it, in order. One
/// level only; deleting a folder keeps its items.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub items: Vec<ListItem>,
}

/// A shot-list row as drawn: a folder header, or an item (inside a folder
/// or not). See [`Document::rows`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Folder { id: u32, len: usize },
    Item { item: Item, folder: Option<u32> },
}

/// Where a moved item lands: `index` within the top level (`folder`
/// `None`) or within a folder's items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub folder: Option<u32>,
    pub index: usize,
}

/// Where a path or shot was, to put it back there ([`Document::put_back`]).
#[derive(Clone, Debug, PartialEq)]
pub struct ListPlace {
    /// Its row in the shot list, folder rows counted.
    pub row: usize,
    /// Its index in `paths` or `shots`.
    pub index: usize,
    slot: Slot,
    /// The item before it at the top level or in its folder.
    after: Option<ListItem>,
}

impl Document {
    /// What File > New and a start without a project give.
    /// `Document::default()` is what an old file means instead: the HUD on
    /// every kind of shot.
    pub fn new_project() -> Self {
        Self {
            render: RenderSettings::new_project(),
            ..Self::default()
        }
    }

    /// A document from a project file, its list tidied (a file before
    /// version 5 gets its items in start-tick order).
    pub fn from_project(p: &ProjectFile) -> Self {
        let mut doc = Self {
            paths: p.paths.clone(),
            shots: p.shots.clone(),
            render: p.render.clone(),
            list: p.list.clone(),
            names: p.names.clone(),
        };
        doc.tidy(None);
        doc
    }

    /// Every look the project holds: its own, then the paths' and shots'
    /// that have one.
    pub fn looks(&self) -> impl Iterator<Item = (Place, &Visuals)> {
        let paths = self.paths.iter().filter_map(|p| p.visuals.as_ref());
        let shots = self.shots.iter().filter_map(|s| s.visuals.as_ref());
        std::iter::once((Place::Project, &self.render.visuals))
            .chain(paths.chain(shots).map(|v| (Place::Own, v)))
    }

    pub fn looks_mut(&mut self) -> impl Iterator<Item = (Place, &mut Visuals)> {
        let paths = self.paths.iter_mut().filter_map(|p| p.visuals.as_mut());
        let shots = self.shots.iter_mut().filter_map(|s| s.visuals.as_mut());
        std::iter::once((Place::Project, &mut self.render.visuals))
            .chain(paths.chain(shots).map(|v| (Place::Own, v)))
    }

    /// Note down where the copies of an older file came from, where that is
    /// certain ([`Visuals::note_origin`]). Right after opening, before the
    /// undo history and the unsaved mark start.
    pub fn note_origins(&mut self, presets: &[VisualPreset]) {
        for (place, v) in self.looks_mut() {
            v.note_origin(presets, place);
        }
    }

    pub fn id_of(&self, item: Item) -> Option<ListItem> {
        match item {
            Item::Path(i) => self.paths.get(i).map(|p| ListItem::Path(p.id)),
            Item::Shot(i) => self.shots.get(i).map(|s| ListItem::Shot(s.id)),
        }
    }

    /// The item with this id (the first, if an untidy list has two).
    pub fn find(&self, id: ListItem) -> Option<Item> {
        match id {
            ListItem::Path(id) => self.paths.iter().position(|p| p.id == id).map(Item::Path),
            ListItem::Shot(id) => self.shots.iter().position(|s| s.id == id).map(Item::Shot),
        }
    }

    /// First and last tick: a path's keys or a shot's ends. A path without
    /// keys has none.
    pub fn range(&self, item: Item) -> Option<(sightline_core::Tick, sightline_core::Tick)> {
        match item {
            Item::Path(i) => self.paths.get(i)?.tick_range(),
            Item::Shot(i) => self.shots.get(i).map(|s| (s.start, s.end)),
        }
    }

    /// The shot list as drawn: folders and items in list order. Items the
    /// list doesn't name yet (added this frame) come last.
    pub fn rows(&self) -> Vec<Row> {
        let mut used_paths = vec![false; self.paths.len()];
        let mut used_shots = vec![false; self.shots.len()];
        let mut take = |id: ListItem| -> Option<Item> {
            let (used, i) = match id {
                ListItem::Path(id) => (
                    &mut used_paths,
                    self.paths.iter().position(|p| p.id == id).map(Item::Path),
                ),
                ListItem::Shot(id) => (
                    &mut used_shots,
                    self.shots.iter().position(|s| s.id == id).map(Item::Shot),
                ),
            };
            let item = i?;
            let (Item::Path(n) | Item::Shot(n)) = item;
            (!std::mem::replace(&mut used[n], true)).then_some(item)
        };
        let mut rows = Vec::new();
        for row in &self.list {
            match row {
                ListRow::Folder(f) => {
                    let at = rows.len();
                    rows.push(Row::Folder { id: f.id, len: 0 });
                    for &id in &f.items {
                        if let Some(item) = take(id) {
                            rows.push(Row::Item {
                                item,
                                folder: Some(f.id),
                            });
                        }
                    }
                    let len = rows.len() - at - 1;
                    rows[at] = Row::Folder { id: f.id, len };
                }
                _ => {
                    if let Some(item) = row.item().and_then(&mut take) {
                        rows.push(Row::Item { item, folder: None });
                    }
                }
            }
        }
        let rest = (0..self.paths.len())
            .filter(|&i| !used_paths[i])
            .map(Item::Path)
            .chain(
                (0..self.shots.len())
                    .filter(|&i| !used_shots[i])
                    .map(Item::Shot),
            );
        rows.extend(rest.map(|item| Row::Item { item, folder: None }));
        rows
    }

    /// Every path and shot once, in list order (folders flattened, open or
    /// not).
    pub fn ordered(&self) -> Vec<Item> {
        self.rows()
            .into_iter()
            .filter_map(|r| match r {
                Row::Item { item, .. } => Some(item),
                Row::Folder { .. } => None,
            })
            .collect()
    }

    pub fn folder(&self, id: u32) -> Option<&Folder> {
        self.list.iter().find_map(|r| match r {
            ListRow::Folder(f) if f.id == id => Some(f),
            _ => None,
        })
    }

    fn folder_mut(&mut self, id: u32) -> Option<&mut Folder> {
        self.list.iter_mut().find_map(|r| match r {
            ListRow::Folder(f) if f.id == id => Some(f),
            _ => None,
        })
    }

    /// Make the list whole: every path and shot gets a unique non-zero id
    /// and appears exactly once; ids nothing has any more are dropped
    /// (folders stay, even empty). Items the list doesn't name go right
    /// after `anchor` (the item selected before they were added), else at
    /// the end; an empty list is filled in start-tick order (files before
    /// version 5). Returns whether anything changed.
    pub fn tidy(&mut self, anchor: Option<ListItem>) -> bool {
        let before = (self.list.clone(), self.ids());
        fn fresh(ids: &mut [u32]) {
            let mut next = ids.iter().copied().max().unwrap_or(0);
            let mut seen = std::collections::HashSet::new();
            for id in ids {
                if *id == 0 || !seen.insert(*id) {
                    next += 1;
                    *id = next;
                    seen.insert(next);
                }
            }
        }
        let mut ids: Vec<u32> = self.paths.iter().map(|p| p.id).collect();
        fresh(&mut ids);
        for (p, id) in self.paths.iter_mut().zip(ids) {
            p.id = id;
        }
        let mut ids: Vec<u32> = self.shots.iter().map(|s| s.id).collect();
        fresh(&mut ids);
        for (s, id) in self.shots.iter_mut().zip(ids) {
            s.id = id;
        }
        let mut folder_ids: Vec<u32> = self
            .list
            .iter()
            .filter_map(|r| match r {
                ListRow::Folder(f) => Some(f.id),
                _ => None,
            })
            .collect();
        fresh(&mut folder_ids);
        let mut folder_ids = folder_ids.into_iter();
        for r in &mut self.list {
            if let ListRow::Folder(f) = r {
                f.id = folder_ids.next().expect("one id per folder");
            }
        }

        let paths: std::collections::HashSet<u32> = self.paths.iter().map(|p| p.id).collect();
        let shots: std::collections::HashSet<u32> = self.shots.iter().map(|s| s.id).collect();
        let mut seen = std::collections::HashSet::new();
        let mut keep = |id: &ListItem| {
            let exists = match id {
                ListItem::Path(n) => paths.contains(n),
                ListItem::Shot(n) => shots.contains(n),
            };
            exists && seen.insert(*id)
        };
        self.list.retain_mut(|r| match r {
            ListRow::Folder(f) => {
                f.items.retain(&mut keep);
                true
            }
            _ => r.item().is_some_and(|id| keep(&id)),
        });

        let missing: Vec<ListItem> = self
            .paths
            .iter()
            .map(|p| ListItem::Path(p.id))
            .chain(self.shots.iter().map(|s| ListItem::Shot(s.id)))
            .filter(|id| !seen.contains(id))
            .collect();
        if !missing.is_empty() {
            if self.list.is_empty() {
                self.list = self
                    .by_time(missing)
                    .into_iter()
                    .map(ListRow::from)
                    .collect();
            } else {
                let mut at = anchor.and_then(|a| self.slot_of(a)).map(|mut s| {
                    s.index += 1;
                    s
                });
                for id in missing {
                    match at {
                        Some(ref mut s) => {
                            self.insert_at(*s, id);
                            s.index += 1;
                        }
                        None => self.list.push(id.into()),
                    }
                }
            }
        }
        (self.list.clone(), self.ids()) != before
    }

    fn ids(&self) -> (Vec<u32>, Vec<u32>) {
        (
            self.paths.iter().map(|p| p.id).collect(),
            self.shots.iter().map(|s| s.id).collect(),
        )
    }

    /// `ids` sorted by start tick. Ties keep their order; paths without
    /// keys go last.
    fn by_time(&self, mut ids: Vec<ListItem>) -> Vec<ListItem> {
        ids.sort_by_key(|&id| {
            self.find(id)
                .and_then(|i| self.range(i))
                .map_or(i64::MAX, |(t, _)| i64::from(t.round()))
        });
        ids
    }

    /// Where an item sits in the list.
    pub fn slot_of(&self, id: ListItem) -> Option<Slot> {
        for (index, r) in self.list.iter().enumerate() {
            match r {
                ListRow::Folder(f) => {
                    if let Some(index) = f.items.iter().position(|&i| i == id) {
                        return Some(Slot {
                            folder: Some(f.id),
                            index,
                        });
                    }
                }
                _ if r.item() == Some(id) => {
                    return Some(Slot {
                        folder: None,
                        index,
                    });
                }
                _ => {}
            }
        }
        None
    }

    /// Where an item is now.
    pub fn place_of(&self, id: ListItem) -> Option<ListPlace> {
        let item = self.find(id)?;
        let slot = self.slot_of(id)?;
        let row = self
            .rows()
            .iter()
            .position(|r| matches!(r, Row::Item { item: i, .. } if *i == item))?;
        let before = slot.index.checked_sub(1);
        let after = before.and_then(|i| match slot.folder {
            Some(f) => self.folder(f)?.items.get(i).copied(),
            None => self.list.get(i)?.item(),
        });
        let (Item::Path(index) | Item::Shot(index)) = item;
        Some(ListPlace {
            row,
            index,
            slot,
            after,
        })
    }

    /// Put an item that isn't in the list back: after the item it followed
    /// if that is still there, else at its old index; at the end if its
    /// folder is gone.
    pub fn put_back(&mut self, id: ListItem, place: &ListPlace) {
        self.remove(id);
        let slot = match place.after.and_then(|a| self.slot_of(a)) {
            Some(s) if s.folder == place.slot.folder => Slot {
                index: s.index + 1,
                ..s
            },
            _ if place.slot.folder.is_none_or(|f| self.folder(f).is_some()) => place.slot,
            _ => Slot {
                folder: None,
                index: self.list.len(),
            },
        };
        self.insert_at(slot, id);
    }

    fn insert_at(&mut self, slot: Slot, id: ListItem) {
        match slot.folder.and_then(|f| self.folder_mut(f)) {
            Some(f) => f.items.insert(slot.index.min(f.items.len()), id),
            None => {
                let i = slot.index.min(self.list.len());
                self.list.insert(i, id.into());
            }
        }
    }

    fn remove(&mut self, id: ListItem) -> Option<Slot> {
        let slot = self.slot_of(id)?;
        match slot.folder.and_then(|f| self.folder_mut(f)) {
            Some(f) => {
                f.items.remove(slot.index);
            }
            None => {
                self.list.remove(slot.index);
            }
        }
        Some(slot)
    }

    /// Give `new` (just added, perhaps a copy sharing its source's id) a
    /// fresh id and put it right after `after` in the list.
    pub fn place_after(&mut self, new: Item, after: Item) {
        let Some(anchor) = self.id_of(after) else {
            return;
        };
        match new {
            Item::Path(i) => {
                let next = self.paths.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                if let Some(p) = self.paths.get_mut(i) {
                    p.id = next;
                }
            }
            Item::Shot(i) => {
                let next = self.shots.iter().map(|s| s.id).max().unwrap_or(0) + 1;
                if let Some(s) = self.shots.get_mut(i) {
                    s.id = next;
                }
            }
        }
        self.tidy(Some(anchor));
    }

    /// Move an item to `to` (a slot in the list as it is before the move).
    /// Returns whether the list changed.
    pub fn move_item(&mut self, item: Item, mut to: Slot) -> bool {
        let Some(id) = self.id_of(item) else {
            return false;
        };
        if to.folder.is_some_and(|f| self.folder(f).is_none()) {
            return false;
        }
        let before = self.list.clone();
        let Some(from) = self.remove(id) else {
            return false;
        };
        if from.folder == to.folder && from.index < to.index {
            to.index -= 1;
        }
        self.insert_at(to, id);
        self.list != before
    }

    /// Move an item one row up (`-1`) or down (`1`) among its neighbours.
    /// At a folder's edge it leaves the folder; at the top level it steps
    /// over a folder as one row. Returns whether it moved.
    pub fn move_step(&mut self, item: Item, down: bool) -> bool {
        let Some(slot) = self.id_of(item).and_then(|id| self.slot_of(id)) else {
            return false;
        };
        let to = match slot.folder {
            Some(f) => {
                let len = self.folder(f).map_or(0, |f| f.items.len());
                let at = self
                    .list
                    .iter()
                    .position(|r| matches!(r, ListRow::Folder(x) if x.id == f))
                    .unwrap_or(0);
                if !down && slot.index == 0 {
                    Slot {
                        folder: None,
                        index: at,
                    }
                } else if down && slot.index + 1 == len {
                    Slot {
                        folder: None,
                        index: at + 1,
                    }
                } else {
                    Slot {
                        folder: Some(f),
                        index: if down { slot.index + 2 } else { slot.index - 1 },
                    }
                }
            }
            None => {
                if (!down && slot.index == 0) || (down && slot.index + 1 >= self.list.len()) {
                    return false;
                }
                Slot {
                    folder: None,
                    index: if down { slot.index + 2 } else { slot.index - 1 },
                }
            }
        };
        self.move_item(item, to)
    }

    /// "Folder 1", "Folder 2", …: the first name no folder has.
    pub fn folder_name(&self) -> String {
        (1..)
            .map(|n| format!("Folder {n}"))
            .find(|n| {
                !self
                    .list
                    .iter()
                    .any(|r| matches!(r, ListRow::Folder(f) if f.name == *n))
            })
            .expect("unbounded")
    }

    /// Add an empty folder at the top level, right after the row holding
    /// `after` (the folder it is in, if it is in one), else at the end.
    /// Returns its id.
    pub fn new_folder(&mut self, after: Option<Item>) -> u32 {
        self.tidy(None);
        let id = self
            .list
            .iter()
            .filter_map(|r| match r {
                ListRow::Folder(f) => Some(f.id),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1;
        let at = after
            .and_then(|i| self.id_of(i))
            .and_then(|i| self.slot_of(i))
            .map(|s| match s.folder {
                Some(f) => self.top_index(f) + 1,
                None => s.index + 1,
            })
            .unwrap_or(self.list.len());
        let name = self.folder_name();
        self.list.insert(
            at.min(self.list.len()),
            ListRow::Folder(Folder {
                id,
                name,
                items: Vec::new(),
            }),
        );
        id
    }

    /// A folder's top-level index (the list's length if there is none).
    fn top_index(&self, folder: u32) -> usize {
        self.list
            .iter()
            .position(|r| matches!(r, ListRow::Folder(f) if f.id == folder))
            .unwrap_or(self.list.len())
    }

    /// Rename a folder (trimmed; an empty name is refused). Returns whether
    /// it changed.
    pub fn rename_folder(&mut self, id: u32, name: &str) -> bool {
        let name = name.trim();
        match self.folder_mut(id) {
            Some(f) if !name.is_empty() && f.name != name => {
                f.name = name.to_owned();
                true
            }
            _ => false,
        }
    }

    /// Delete a folder, keeping its items where it was. Returns whether it
    /// existed.
    pub fn delete_folder(&mut self, id: u32) -> bool {
        let at = self.top_index(id);
        let Some(ListRow::Folder(f)) = (at < self.list.len()).then(|| self.list.remove(at)) else {
            return false;
        };
        for (n, item) in f.items.into_iter().enumerate() {
            self.list.insert(at + n, item.into());
        }
        true
    }

    /// Move a folder to `index` in the top level (as it is before the
    /// move). Returns whether the list changed.
    pub fn move_folder(&mut self, id: u32, mut index: usize) -> bool {
        let from = self.top_index(id);
        if from >= self.list.len() {
            return false;
        }
        let before = self.list.clone();
        let row = self.list.remove(from);
        if from < index {
            index -= 1;
        }
        self.list.insert(index.min(self.list.len()), row);
        self.list != before
    }

    /// The items in a folder, as indices.
    pub fn folder_items(&self, id: u32) -> Vec<Item> {
        self.folder(id)
            .map(|f| f.items.iter().filter_map(|&i| self.find(i)).collect())
            .unwrap_or_default()
    }

    /// Put the list in start-tick order once: the top level by each row's
    /// first tick (a folder by its earliest item), each folder's items by
    /// theirs. Paths without keys go last. Returns whether it changed.
    pub fn sort_by_time(&mut self) -> bool {
        self.tidy(None);
        let before = self.list.clone();
        let start = |doc: &Self, id: ListItem| {
            doc.find(id)
                .and_then(|i| doc.range(i))
                .map_or(i64::MAX, |(t, _)| i64::from(t.round()))
        };
        let mut list = std::mem::take(&mut self.list);
        for r in &mut list {
            if let ListRow::Folder(f) = r {
                f.items.sort_by_key(|&id| start(self, id));
            }
        }
        list.sort_by_key(|r| match r {
            ListRow::Folder(f) => f
                .items
                .iter()
                .map(|&id| start(self, id))
                .min()
                .unwrap_or(i64::MAX),
            _ => r.item().map_or(i64::MAX, |id| start(self, id)),
        });
        self.list = list;
        self.list != before
    }
}

/// The part of a [`Document`] that undo and redo step through.
#[derive(Clone, Debug, Default, PartialEq)]
struct Edits {
    paths: Vec<CameraPath>,
    shots: Vec<PovShot>,
    list: Vec<ListRow>,
    names: PlayerNames,
}

impl Edits {
    fn of(doc: &Document) -> Self {
        Self {
            paths: doc.paths.clone(),
            shots: doc.shots.clone(),
            list: doc.list.clone(),
            names: doc.names.clone(),
        }
    }

    fn looks_mut(&mut self) -> impl Iterator<Item = (Place, &mut Visuals)> {
        let paths = self.paths.iter_mut().filter_map(|p| p.visuals.as_mut());
        let shots = self.shots.iter_mut().filter_map(|s| s.visuals.as_mut());
        paths.chain(shots).map(|v| (Place::Own, v))
    }

    fn matches(&self, doc: &Document) -> bool {
        self.paths == doc.paths
            && self.shots == doc.shots
            && self.list == doc.list
            && self.names == doc.names
    }

    fn apply(&self, doc: &mut Document) {
        doc.paths.clone_from(&self.paths);
        doc.shots.clone_from(&self.shots);
        doc.list.clone_from(&self.list);
        doc.names.clone_from(&self.names);
    }

    /// A copy of `doc` with these edits in place.
    fn on(&self, doc: &Document) -> Document {
        let mut doc = doc.clone();
        self.apply(&mut doc);
        doc
    }
}

/// Snapshot undo/redo over [`Document`].
///
/// Edits change the document directly. [`History::commit`] runs once an
/// interaction has settled (no mouse button held, no text field focused) and
/// records the change as one step, so a drag is one undo step, not one per
/// frame.
#[derive(Resource, Debug, Default)]
pub struct History {
    undo: Vec<Step>,
    redo: Vec<Step>,
    committed: Edits,
    /// One up for every settled change, undo and redo included (an add-on's
    /// guard, research §28).
    revision: u64,
    /// One up for every [`History::reset`].
    epoch: u64,
    /// The highest path and shot number any settled state had.
    used: (u32, u32),
}

/// Who made the change a step holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    User,
    /// An add-on (research §28): it may undo and redo its own steps, never
    /// the user's.
    AddOn,
}

/// The document on the other side of a change, and who made the change (on
/// the redo side: who undid it).
#[derive(Debug)]
struct Step {
    edits: Edits,
    by: By,
    look: Option<Box<LookChange>>,
}

/// The project's look before and after a change that is part of a step.
/// Only the changes a visual preset makes are ([`History::commit_look`]);
/// the render settings are otherwise not undone.
#[derive(Debug)]
struct LookChange {
    before: Visuals,
    after: Visuals,
}

impl LookChange {
    /// Put the look back, unless the user changed it since.
    fn undo(&self, doc: &mut Document) {
        if doc.render.visuals == self.after {
            doc.render.visuals.clone_from(&self.before);
        }
    }

    fn redo(&self, doc: &mut Document) {
        if doc.render.visuals == self.before {
            doc.render.visuals.clone_from(&self.after);
        }
    }
}

impl History {
    /// Forget all steps; `doc` becomes the base state (after open or new).
    pub fn reset(&mut self, doc: &Document) {
        self.undo.clear();
        self.redo.clear();
        self.committed = Edits::of(doc);
        self.epoch += 1;
        self.revision = 0;
        self.used = (0, 0);
        self.used = self.highest(doc);
    }

    /// The highest path and shot number, in `doc` or ever settled.
    fn highest(&self, doc: &Document) -> (u32, u32) {
        let paths = doc.paths.iter().map(|p| p.id);
        let shots = doc.shots.iter().map(|s| s.id);
        (
            paths.fold(self.used.0, u32::max),
            shots.fold(self.used.1, u32::max),
        )
    }

    /// Give what was added since the last settled state numbers that nothing
    /// ever had: what an add-on changed is remembered by number (research
    /// §28.8), so a deleted item's number must not come to mean another one.
    /// Nothing changes for an item already in the settled state. False, with
    /// nothing done, if the numbers ran out.
    pub fn number_new(&self, doc: &mut Document) -> bool {
        let old = &self.committed;
        let same = old.paths.len() == doc.paths.len()
            && old.shots.len() == doc.shots.len()
            && (old.paths.iter().zip(&doc.paths)).all(|(a, b)| a.id == b.id)
            && (old.shots.iter().zip(&doc.shots)).all(|(a, b)| a.id == b.id);
        if same {
            return true;
        }
        let known: std::collections::HashSet<ListItem> = (old.paths.iter())
            .map(|p| ListItem::Path(p.id))
            .chain(old.shots.iter().map(|s| ListItem::Shot(s.id)))
            .collect();
        let (mut path, mut shot) = self.highest(doc);
        let room =
            |last: u32, n: usize| u32::try_from(n).is_ok_and(|n| last.checked_add(n).is_some());
        if !room(path, doc.paths.len()) || !room(shot, doc.shots.len()) {
            return false;
        }
        let mut moved = std::collections::HashMap::new();
        for p in &mut doc.paths {
            if p.id == 0 || (p.id <= self.used.0 && !known.contains(&ListItem::Path(p.id))) {
                path += 1;
                moved.insert(ListItem::Path(p.id), ListItem::Path(path));
                p.id = path;
            }
        }
        for s in &mut doc.shots {
            if s.id == 0 || (s.id <= self.used.1 && !known.contains(&ListItem::Shot(s.id))) {
                shot += 1;
                moved.insert(ListItem::Shot(s.id), ListItem::Shot(shot));
                s.id = shot;
            }
        }
        if !moved.is_empty() {
            for row in &mut doc.list {
                match row {
                    ListRow::Folder(f) => {
                        for id in &mut f.items {
                            *id = moved.get(id).copied().unwrap_or(*id);
                        }
                    }
                    _ => {
                        if let Some(id) = row.item().and_then(|id| moved.get(&id)) {
                            *row = (*id).into();
                        }
                    }
                }
            }
        }
        true
    }

    /// Settled changes since the last [`History::reset`].
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Resets since the app started.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether `doc` has no change waiting for [`History::commit`].
    pub fn settled(&self, doc: &Document) -> bool {
        self.committed.matches(doc)
    }

    /// Record the document as a new step if it changed. Returns whether it
    /// did.
    pub fn commit(&mut self, doc: &Document) -> bool {
        self.commit_by(doc, By::User)
    }

    /// [`History::commit`], saying who made the change.
    pub fn commit_by(&mut self, doc: &Document, by: By) -> bool {
        if self.committed.matches(doc) {
            return false;
        }
        self.push(doc, by, None);
        true
    }

    /// [`History::commit`] a change that may include the project's look,
    /// which was `before`: one step for both.
    pub fn commit_look(&mut self, doc: &Document, before: Visuals) -> bool {
        let after = &doc.render.visuals;
        if before == *after {
            return self.commit(doc);
        }
        let after = after.clone();
        self.push(doc, By::User, Some(Box::new(LookChange { before, after })));
        true
    }

    /// Note down which looks are a copy of `p`, in `doc` and in every step
    /// ([`Visuals::note_copy`]), so that undo brings none back that reads as
    /// customised. It is no change of its own.
    pub fn note_copies(&mut self, doc: &mut Document, p: &VisualPreset) {
        let steps = self.undo.iter_mut().chain(&mut self.redo).flat_map(|s| {
            let look = s.look.as_deref_mut().into_iter();
            look.flat_map(|l| [&mut l.before, &mut l.after])
                .map(|v| (Place::Project, v))
                .chain(s.edits.looks_mut())
        });
        let settled = self.committed.looks_mut();
        for (place, v) in doc.looks_mut().chain(settled).chain(steps) {
            v.note_copy(p, place);
        }
    }

    fn push(&mut self, doc: &Document, by: By, look: Option<Box<LookChange>>) {
        self.used = self.highest(doc);
        let edits = std::mem::replace(&mut self.committed, Edits::of(doc));
        self.undo.push(Step { edits, by, look });
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.revision += 1;
    }

    /// Step back. An edit still in progress is committed first, so undo
    /// reverts it.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        self.commit(doc);
        self.back(doc, By::User)
    }

    /// Step back over a change an add-on made; false (nothing changed) when
    /// the last change was the user's or isn't settled.
    pub fn undo_add_on(&mut self, doc: &mut Document) -> bool {
        self.can_undo_add_on(doc) && self.back(doc, By::AddOn)
    }

    fn back(&mut self, doc: &mut Document, by: By) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        let edits = std::mem::replace(&mut self.committed, prev.edits);
        // An add-on may redo only what an add-on undid.
        self.committed.apply(doc);
        if let Some(look) = &prev.look {
            look.undo(doc);
        }
        let look = prev.look;
        self.redo.push(Step { edits, by, look });
        self.revision += 1;
        true
    }

    /// Step forward again. Does nothing while an edit is in progress, since
    /// committing it would clear the redo steps anyway.
    pub fn redo(&mut self, doc: &mut Document) -> bool {
        if !self.committed.matches(doc) {
            return false;
        }
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let edits = std::mem::replace(&mut self.committed, next.edits);
        self.committed.apply(doc);
        if let Some(look) = &next.look {
            look.redo(doc);
        }
        let (by, look) = (next.by, next.look);
        self.undo.push(Step { edits, by, look });
        self.revision += 1;
        true
    }

    /// Step forward over a change an add-on undid.
    pub fn redo_add_on(&mut self, doc: &mut Document) -> bool {
        self.can_redo_add_on(doc) && self.redo(doc)
    }

    pub fn can_undo(&self, doc: &Document) -> bool {
        !self.undo.is_empty() || !self.committed.matches(doc)
    }

    pub fn can_redo(&self, doc: &Document) -> bool {
        !self.redo.is_empty() && self.committed.matches(doc)
    }

    pub fn can_undo_add_on(&self, doc: &Document) -> bool {
        self.settled(doc) && self.undo.last().is_some_and(|s| s.by == By::AddOn)
    }

    pub fn can_redo_add_on(&self, doc: &Document) -> bool {
        self.settled(doc) && self.redo.last().is_some_and(|s| s.by == By::AddOn)
    }

    /// The project as [`Self::undo_add_on`] would leave it; `None` when that
    /// would do nothing.
    pub fn after_undo_add_on(&self, doc: &Document) -> Option<Document> {
        let step = self.undo.last().filter(|_| self.can_undo_add_on(doc))?;
        Some(step.edits.on(doc))
    }

    /// The project as [`Self::redo_add_on`] would leave it.
    pub fn after_redo_add_on(&self, doc: &Document) -> Option<Document> {
        let step = self.redo.last().filter(|_| self.can_redo_add_on(doc))?;
        Some(step.edits.on(doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;
    use sightline_core::interp::{DoubleInterp, QuatInterp};
    use sightline_core::visuals::{HudMode, TakeKind};
    use sightline_core::{CameraKey, QEulerAngles, Tick};

    fn key(tick: i32, x: f64) -> CameraKey {
        CameraKey::from_euler(
            Tick::from_int(tick),
            [x, 2.0, 3.0],
            QEulerAngles::new(10.0, 20.0, 5.0),
            75.0,
        )
    }

    fn sample() -> ProjectFile {
        let mut a = CameraPath::new("Opening");
        for (i, t) in [100, 164, 228, 300].into_iter().enumerate() {
            a.insert(key(t, i as f64 * 10.0));
        }
        let mut b = CameraPath::new("B");
        b.position_interp = DoubleInterp::Linear;
        b.rotation_interp = QuatInterp::SLinear;
        b.hold = true;
        b.insert(key(5, 0.0));
        let mut p = ProjectFile::new(
            Some(PathBuf::from("demos/match.dem")),
            Some(PathBuf::from("D:/maps/de_x.glb")),
            vec![a, b],
        );
        p.shots = vec![PovShot::new(
            "POV 1",
            76_561_197_960_287_930,
            Tick::new(120.0),
            Tick::new(440.0),
        )];
        p.shots[0].fov = Some(100.0);
        p.render.fps = 30.0;
        p.render.commands = vec!["cl_drawhud 0".into()];
        p.view = Some(ViewState {
            tick: Some(150.5),
            camera: Some(FreeCamera {
                pos: [1.0, -2.0, 300.0],
                pitch: 30.0,
                yaw: -90.0,
                fov: 75.0,
                speed: 800.0,
            }),
            path_camera: true,
            path: 1,
            key: Some(0),
            shot: Some(0),
            collapsed: vec![3],
        });
        p
    }

    /// A number that was ever used stays that item's: not after a delete,
    /// not after an undo, and the list keeps the new item's place.
    #[test]
    fn a_new_item_never_takes_an_old_number() {
        let mut doc = Document {
            paths: vec![CameraPath::new("A"), CameraPath::new("B")],
            shots: sample().shots,
            ..Document::default()
        };
        doc.tidy(None);
        let mut h = History::default();
        h.reset(&doc);
        let settle = |h: &mut History, doc: &mut Document, anchor| {
            // Every frame, also while a drag keeps it from being committed.
            for _ in 0..3 {
                doc.tidy(anchor);
                assert!(h.number_new(doc));
            }
            h.commit(doc);
        };
        doc.paths.pop();
        settle(&mut h, &mut doc, None);
        doc.paths.push(CameraPath::new("C"));
        settle(&mut h, &mut doc, Some(ListItem::Path(1)));
        assert_eq!(doc.paths[1].id, 3);
        let at = doc
            .list
            .iter()
            .position(|r| *r == ListRow::Path(1))
            .unwrap();
        assert_eq!(doc.list[at + 1], ListRow::Path(3), "after the anchor");
        assert_eq!(doc.list.len(), 3);
        assert!(h.undo(&mut doc));
        doc.shots.push(doc.shots[0].clone());
        doc.place_after(Item::Shot(1), Item::Shot(0));
        doc.paths.push(CameraPath::new("D"));
        settle(&mut h, &mut doc, None);
        assert_eq!((doc.paths[1].id, doc.shots[1].id), (4, 2));
        // An undone delete brings the item back under its own number.
        doc.paths.remove(0);
        settle(&mut h, &mut doc, None);
        assert!(h.undo(&mut doc));
        settle(&mut h, &mut doc, None);
        let ids: Vec<u32> = doc.paths.iter().map(|p| p.id).collect();
        assert_eq!(ids, [1, 4]);
        // Out of numbers: nothing is done, and nothing panics.
        doc.paths[1].id = u32::MAX;
        h.reset(&doc);
        doc.paths.push(CameraPath::new("E"));
        let was = doc.clone();
        assert!(!h.number_new(&mut doc));
        assert_eq!(doc, was);
    }

    #[test]
    fn round_trips() {
        let p = sample();
        let text = p.to_ron().unwrap();
        assert_eq!(ProjectFile::from_ron(&text).unwrap(), p);
    }

    #[test]
    fn minimal_file_and_sorting() {
        // Only the version is required. Keys out of order (hand-edited) are
        // sorted and deduplicated on load, last one winning.
        let p = ProjectFile::from_ron("(version: 1)").unwrap();
        assert!(p.paths.is_empty() && p.demo.is_none());
        assert_eq!(p.render, RenderSettings::default());
        // Render settings missing some fields (or written before Phase 3).
        let p = ProjectFile::from_ron("(version: 1, render: (fps: 24.0))").unwrap();
        assert_eq!(p.render.fps, 24.0);
        assert_eq!(
            p.render.preroll_ticks,
            RenderSettings::default().preroll_ticks
        );
        let text = r#"(version: 1, paths: [(name: "P", keys: [
            (tick: 20.0, pos: (0.0, 0.0, 0.0), rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
            (tick: 10.0, pos: (1.0, 0.0, 0.0), rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
            (tick: 20.0, pos: (2.0, 0.0, 0.0), rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
        ], position_interp: Linear, rotation_interp: SLinear, fov_interp: Linear, hold: false)])"#;
        let p = ProjectFile::from_ron(text).unwrap();
        let keys = p.paths[0].keys();
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].tick, Tick::new(10.0));
        assert_eq!(keys[1].pos[0], 2.0);
    }

    #[test]
    fn a_key_or_shot_between_ticks_is_refused_on_load() {
        // The reviewer's file: keys at 0.25, 0.4 and 10. Every edit writes
        // whole ticks, so only a hand-edited file holds these; it is refused
        // rather than rounded (0.25 and 0.4 would both become tick 0).
        let keys = |ticks: &[&str]| {
            let keys: String = ticks
                .iter()
                .map(|t| {
                    format!(
                        "(tick: {t}, pos: (0.0, 0.0, 0.0), rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),"
                    )
                })
                .collect();
            format!(
                r#"(version: 4, paths: [(name: "P", keys: [{keys}], position_interp: Linear, rotation_interp: SLinear, fov_interp: Linear, hold: false)])"#
            )
        };
        for bad in [
            &["0.25", "0.4", "10.0"][..],
            &["0.5"],
            &["-3.000001", "4.0"],
        ] {
            let err = ProjectFile::from_ron(&keys(bad))
                .err()
                .unwrap_or_else(|| panic!("{bad:?} was accepted"));
            assert!(
                err.to_string().contains("between two ticks"),
                "{bad:?}: {err}"
            );
        }
        assert!(ProjectFile::from_ron(&keys(&["0.0", "10.0", "-64.0"])).is_ok());
        // A POV shot's ends are rounded instead (one range, nothing to
        // merge), as released versions did.
        let mut f = ProjectFile::new(None, None, Vec::new());
        f.shots
            .push(PovShot::new("S", 7, Tick::new(0.0), Tick::new(64.0)));
        f.shots[0].start = Tick::new(0.4);
        f.shots[0].end = Tick::new(63.6);
        let p = ProjectFile::from_ron(&f.to_ron().unwrap()).unwrap();
        assert_eq!(
            (p.shots[0].start, p.shots[0].end),
            (Tick::new(0.0), Tick::new(64.0))
        );
        // The playhead may sit between ticks.
        let p = ProjectFile::from_ron("(version: 4, view: Some((tick: Some(12.5))))").unwrap();
        assert_eq!(p.view.unwrap().tick, Some(12.5));
    }

    #[test]
    fn a_file_with_a_tick_nothing_can_use_is_refused() {
        let path = |tick: &str| {
            format!(
                r#"(version: 4, paths: [(name: "P", keys: [
                (tick: {tick}, pos: (0.0, 0.0, 0.0), rot: (w: 1.0, x: 0.0, y: 0.0, z: 0.0), fov: 90.0),
            ], position_interp: Linear, rotation_interp: SLinear, fov_interp: Linear, hold: false)])"#
            )
        };
        for bad in [
            "1e300",
            "-1e300",
            "NaN",
            "inf",
            "-inf",
            "2147483649.0",
            "-2147483649.0",
        ] {
            let err = ProjectFile::from_ron(&path(bad))
                .err()
                .unwrap_or_else(|| panic!("tick {bad} was accepted"));
            assert!(
                err.to_string().contains("not a usable tick"),
                "{bad}: {err}"
            );
        }
        // The edges of the range still open.
        for ok in ["2147483647.0", "-2147483647.0", "0.0"] {
            assert!(ProjectFile::from_ron(&path(ok)).is_ok(), "tick {ok}");
        }
        // A POV shot's ends are checked too.
        for (a, b) in [(0.0, 1e300), (f64::NAN, 5.0), (f64::NEG_INFINITY, 5.0)] {
            let mut f = ProjectFile::new(None, None, Vec::new());
            f.shots
                .push(PovShot::new("S", 7, Tick::new(0.0), Tick::new(64.0)));
            f.shots[0].start = Tick::new(a);
            f.shots[0].end = Tick::new(b);
            let err = ProjectFile::from_ron(&f.to_ron().unwrap())
                .err()
                .unwrap_or_else(|| panic!("shot {a}..{b} was accepted"));
            assert!(
                err.to_string().contains("not a usable tick"),
                "{a}..{b}: {err}"
            );
        }
        // The saved playhead is a hint: a bad one is dropped, not fatal.
        for bad in ["1e300", "NaN", "-inf"] {
            let p =
                ProjectFile::from_ron(&format!("(version: 4, view: Some((tick: Some({bad}))))"))
                    .unwrap();
            assert_eq!(p.view.unwrap().tick, None, "{bad}");
        }
    }

    /// A key's position, rotation and FOV, and a POV shot's frame rate and
    /// FOV, are used as numbers by the wall check, the preview and renders:
    /// one that isn't a number (NaN, infinity) refuses the file on load,
    /// naming the path and the key's tick, or the shot.
    #[test]
    fn a_key_or_shot_value_that_is_not_a_number_is_refused_on_load() {
        type Spoil = fn(&mut CameraKey, f64);
        let spoils: [(&str, Spoil); 8] = [
            ("x", |k, v| k.pos[0] = v),
            ("y", |k, v| k.pos[1] = v),
            ("z", |k, v| k.pos[2] = v),
            ("rot w", |k, v| k.rot.w = v),
            ("rot x", |k, v| k.rot.x = v),
            ("rot y", |k, v| k.rot.y = v),
            ("rot z", |k, v| k.rot.z = v),
            ("fov", |k, v| k.fov = v),
        ];
        for (what, spoil) in spoils {
            for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                // A valid path, then one whose key at tick 164 is spoiled,
                // written and read back as a file would be.
                let mut f = sample();
                let mut keys = f.paths[0].keys().to_vec();
                spoil(&mut keys[1], v);
                let mut bad = CameraPath::new("Bad");
                for k in keys {
                    bad.insert(k);
                }
                f.paths.push(bad);
                let text = f.to_ron().unwrap();
                let err = ProjectFile::from_ron(&text)
                    .err()
                    .unwrap_or_else(|| panic!("{what} = {v} was accepted"));
                let msg = err.to_string();
                assert!(
                    msg.contains("\"Bad\"") && msg.contains("164") && msg.contains("not a number"),
                    "{what} = {v}: {msg}"
                );
            }
        }
        // A shot's frame rate and FOV too.
        for v in [f64::NAN, f64::INFINITY] {
            for fov in [false, true] {
                let mut f = sample();
                if fov {
                    f.shots[0].fov = Some(v);
                } else {
                    f.shots[0].fps = Some(v);
                }
                let err = ProjectFile::from_ron(&f.to_ron().unwrap())
                    .err()
                    .unwrap_or_else(|| panic!("shot fov {fov}, {v} was accepted"));
                let msg = err.to_string();
                assert!(
                    msg.contains("\"POV 1\"") && msg.contains("not a number"),
                    "{msg}"
                );
            }
        }
        // The sample itself still opens.
        assert!(ProjectFile::from_ron(&sample().to_ron().unwrap()).is_ok());
    }

    /// Undo and the unsaved mark compare an impact shot's numbers too.
    #[test]
    fn an_impact_number_that_is_not_a_number_is_refused_on_load() {
        use sightline_core::impact::{Framing, Impact, Side};
        let with = |spoil: fn(&mut Framing, f64), v: f64| {
            let mut camera = Framing {
                side: Side::Left,
                angle: 90.0,
                distance: 100.0,
                height: 24.0,
                fov: 60.0,
                before: 0.5,
                after: 1.75,
            };
            spoil(&mut camera, v);
            let mut f = sample();
            let keys = f.paths[0].keys().to_vec();
            let mut path = CameraPath::new("Bad");
            let (kill, victim) = (164, 1);
            path.set_impact(
                Impact {
                    kill,
                    victim,
                    camera,
                },
                &keys,
            );
            f.paths.push(path);
            ProjectFile::from_ron(&f.to_ron().unwrap())
        };
        let good = with(|c, v| c.distance = v, 90.0).unwrap();
        assert_eq!(
            good.paths.last().unwrap().impact().unwrap().camera.distance,
            90.0
        );
        let spoils: [fn(&mut Framing, f64); 6] = [
            |c, v| c.angle = v,
            |c, v| c.distance = v,
            |c, v| c.height = v,
            |c, v| c.fov = v,
            |c, v| c.before = v,
            |c, v| c.after = v,
        ];
        for spoil in spoils {
            for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let msg = with(spoil, v).expect_err("refused").to_string();
                assert!(
                    msg.contains("\"Bad\"") && msg.contains("not a number"),
                    "{msg}"
                );
            }
        }
    }

    /// Undo (`History::commit`), the unsaved mark and the path preview's
    /// samples compare the document with `==` every frame. NaN never equals
    /// itself, so one anywhere in a path, a shot or the render settings would
    /// make every frame an edit. Every such number is refused on load, naming
    /// where it is.
    #[test]
    fn a_visual_or_render_value_that_is_not_a_number_is_refused_on_load() {
        use sightline_core::visuals::{PresetCopy, VisualSettings};
        type Spoil = fn(&mut VisualSettings, f64);
        let spoils: [(&str, Spoil); 11] = [
            ("kill feed lifetime", |s, v| s.kill_feed.lifetime = Some(v)),
            ("viewmodel x", |s, v| s.viewmodel.offset[0] = v),
            ("viewmodel y", |s, v| s.viewmodel.offset[1] = v),
            ("viewmodel z", |s, v| s.viewmodel.offset[2] = v),
            ("viewmodel fov", |s, v| s.viewmodel.fov = v),
            ("sky brightness", |s, v| s.sky_brightness = v),
            ("brightness", |s, v| s.grade.brightness = v),
            ("contrast", |s, v| s.grade.contrast = v),
            ("saturation", |s, v| s.grade.saturation = v),
            ("depth of field focus", |s, v| s.dof.focus = v),
            ("depth of field blur", |s, v| s.dof.blur = v),
        ];
        let refused = |f: &ProjectFile, name: &str, what: &str| {
            let err = ProjectFile::from_ron(&f.to_ron().unwrap())
                .err()
                .unwrap_or_else(|| panic!("{name}: {what} was accepted"));
            let msg = err.to_string();
            assert!(
                msg.contains(name) && msg.contains("not a number"),
                "{name}: {what}: {msg}"
            );
        };
        for (what, spoil) in spoils {
            for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let mut s = VisualSettings::default();
                spoil(&mut s, v);
                let own = Some(Visuals {
                    settings: s.clone(),
                    ..Visuals::default()
                });
                let mut f = sample();
                f.paths[0].visuals = own.clone();
                refused(&f, &format!("{:?}", f.paths[0].name), what);
                let mut f = sample();
                f.shots[0].visuals = own;
                refused(&f, "\"POV 1\"", what);
                let mut f = sample();
                f.render.visuals.settings = s.clone();
                refused(&f, "render settings", what);
                // What its preset was is compared too.
                let mut f = sample();
                f.render.visuals.from = Some(PresetCopy {
                    settings: s,
                    ..PresetCopy::default()
                });
                refused(&f, "render settings", what);
            }
        }
        for v in [f64::NAN, f64::INFINITY] {
            let mut f = sample();
            f.render.fps = v;
            refused(&f, "render settings", "fps");
        }
        // Valid visuals still open.
        let mut f = sample();
        f.paths[0].visuals = Some(Visuals::default());
        f.shots[0].visuals = Some(Visuals::default());
        assert!(ProjectFile::from_ron(&f.to_ron().unwrap()).is_ok());
    }

    #[test]
    fn files_before_version_6_show_the_hud_on_every_kind() {
        for version in 1..=5 {
            for render in [
                "",
                "render: ()",
                "render: (visuals: (settings: (hud: KillFeed, radar: Shown)))",
                "render: (visuals: (preset: Some(\"Frag clip\"), settings: (hud: KillFeed)))",
            ] {
                let text = format!("(version: {version}, {render})");
                let p = ProjectFile::from_ron(&text).unwrap();
                let r = &p.render;
                for kind in TakeKind::ALL {
                    assert_eq!(*r.visuals_of(None, kind), r.visuals.settings, "{text}");
                }
            }
        }
    }

    #[test]
    fn a_new_project_keeps_show_on_when_saved_and_opened() {
        let mut doc = Document::new_project();
        doc.render.visuals.settings.hud = HudMode::KillFeed;
        let save = |doc: &Document| {
            let mut f = ProjectFile::new(None, None, Vec::new());
            f.render = doc.render.clone();
            f.to_ron().unwrap()
        };
        let text = save(&doc);
        assert!(text.contains("version: 6"), "{text}");
        let back = Document::from_project(&ProjectFile::from_ron(&text).unwrap());
        assert_eq!(back, doc);
        let hud = |doc: &Document, kind| doc.render.visuals_of(None, kind).hud;
        assert_eq!(hud(&back, TakeKind::Pov), HudMode::KillFeed);
        assert_eq!(hud(&back, TakeKind::Follow), HudMode::Hidden);
        assert_eq!(hud(&back, TakeKind::Path), HudMode::Hidden);
        // An older project saved by this version still shows it everywhere.
        let mut old = Document::from_project(&ProjectFile::from_ron("(version: 5)").unwrap());
        old.render.visuals.settings.hud = HudMode::KillFeed;
        let text = save(&old);
        assert!(!text.contains("show_on"), "{text}");
        let back = Document::from_project(&ProjectFile::from_ron(&text).unwrap());
        for kind in TakeKind::ALL {
            assert_eq!(hud(&back, kind), HudMode::KillFeed);
        }
    }

    #[test]
    fn version_1_files_open_without_a_view() {
        let p = ProjectFile::from_ron("(version: 1, paths: [])").unwrap();
        assert_eq!(p.view, None);
        assert_eq!(p.version, FORMAT_VERSION);
        // A partial view fills in the rest.
        let p = ProjectFile::from_ron("(version: 2, view: Some((tick: Some(5.0))))").unwrap();
        let v = p.view.unwrap();
        assert_eq!(v.tick, Some(5.0));
        assert!(v.camera.is_none() && !v.path_camera && v.key.is_none());
    }

    #[test]
    fn version_2_files_open_without_shots() {
        let p =
            ProjectFile::from_ron("(version: 2, paths: [], view: Some((key: Some(1))))").unwrap();
        assert!(p.shots.is_empty());
        assert_eq!(p.view.unwrap().shot, None);
        // A hand-edited shot is put in order on load.
        let p = ProjectFile::from_ron(
            "(version: 3, shots: [(name: \"S\", player: 7, start: 90.4, end: 10.0)])",
        )
        .unwrap();
        let s = &p.shots[0];
        assert_eq!(
            (s.start, s.end, s.fps, s.audio),
            (Tick::new(10.0), Tick::new(90.0), None, None)
        );
        assert_eq!(s.follow, None);
    }

    #[test]
    fn a_follow_shot_on_the_body_round_trips() {
        let mut f = ProjectFile::new(None, None, Vec::new());
        let mut shot = PovShot::new("F", 7, Tick::new(0.0), Tick::new(640.0));
        shot.follow = Some(sightline_core::FollowCamera {
            body: Some(sightline_core::BodyMount::Back),
            ..Default::default()
        });
        f.shots.push(shot);
        let text = f.to_ron().unwrap();
        assert!(text.contains("body: Some(Back)"), "{text}");
        let p = ProjectFile::from_ron(&text).unwrap();
        assert_eq!(
            p.shots[0].follow.and_then(|c| c.body),
            Some(sightline_core::BodyMount::Back)
        );
        assert_eq!(p.shots, f.shots);
        // Not staying on the body: no field written, and none read back.
        f.shots[0].follow.as_mut().unwrap().body = None;
        let text = f.to_ron().unwrap();
        assert!(!text.contains("body"), "{text}");
        assert_eq!(ProjectFile::from_ron(&text).unwrap().shots, f.shots);
        // A version 4 follow shot has no body: it ends at the death.
        let p = ProjectFile::from_ron(
            "(version: 4, shots: [(name: \"F\", player: 7, start: 0.0, end: 64.0, \
             follow: Some((back: 60.0)))])",
        )
        .unwrap();
        assert_eq!(p.shots[0].follow.unwrap().body, None);
    }

    #[test]
    fn version_4_files_keep_follow_shots() {
        let p = ProjectFile::from_ron(
            "(version: 4, shots: [(name: \"F\", player: 7, start: 0.0, end: 64.0, \
             follow: Some((back: 60.0, smoothing: 9.0)))])",
        )
        .unwrap();
        let f = p.shots[0].follow.expect("a follow shot");
        // Missing fields default; out of range ones are clamped on load.
        assert_eq!((f.back, f.right, f.up), (60.0, 22.0, 4.0));
        assert_eq!(f.smoothing, sightline_core::pov::MAX_SMOOTHING);
        let again = ProjectFile::from_ron(&p.to_ron().unwrap()).unwrap();
        assert_eq!(again.shots, p.shots);
    }

    #[test]
    fn undo_steps_through_shots() {
        let mut h = History::default();
        let mut doc = doc_with(&[1.0]);
        h.reset(&doc);
        doc.shots
            .push(PovShot::new("S", 7, Tick::new(0.0), Tick::new(64.0)));
        assert!(h.commit(&doc));
        doc.shots[0].end = Tick::new(32.0);
        h.commit(&doc);
        assert!(h.undo(&mut doc));
        assert_eq!(doc.shots[0].end, Tick::new(64.0));
        assert!(h.undo(&mut doc));
        assert!(doc.shots.is_empty());
        assert_eq!(doc.paths, doc_with(&[1.0]).paths, "paths untouched");
        assert!(h.redo(&mut doc));
        assert_eq!(doc.shots.len(), 1);
    }

    #[test]
    fn newer_version_is_refused() {
        let newer = format!("(version: {}, paths: \"anything\")", FORMAT_VERSION + 1);
        let err = ProjectFile::from_ron(&newer).unwrap_err();
        assert!(format!("{err:#}").contains("newer"), "{err:#}");
        assert!(ProjectFile::from_ron("(demo: None)").is_err());
    }

    #[test]
    fn read_resolves_relative_paths_and_write_replaces() {
        let dir = TestDir::new("project");
        let file = dir.join("shot.sightline");
        let p = sample();
        p.write(&file).unwrap();
        p.write(&file).unwrap(); // overwrite an existing file
        let back = ProjectFile::read(&file).unwrap();
        assert_eq!(back.demo, Some(dir.join("demos/match.dem")));
        assert_eq!(back.map, p.map); // already absolute
        assert_eq!(back.paths, p.paths);
        assert_eq!(back.shots, p.shots);
        assert_eq!(back.render, p.render);
        assert!(!dir.join("shot.sightline.tmp").exists());
        // A newer Sightline's file is never written over.
        let newer = dir.join("newer.sightline");
        let text = format!("(version: {}, paths: [])", FORMAT_VERSION + 1);
        std::fs::write(&newer, &text).unwrap();
        let err = p.write(&newer).unwrap_err();
        assert!(err.to_string().contains("newer Sightline"), "{err:#}");
        assert_eq!(std::fs::read_to_string(&newer).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A look and the copy of its preset name the same file, so a relative
    /// one mustn't make an untouched look read as customised.
    #[test]
    fn a_preset_copys_lut_counts_from_the_projects_folder_too() {
        use sightline_core::preset_link::Link;
        let dir = TestDir::new("project-preset-lut");
        let file = dir.join("shot.sightline");
        let mut night = VisualPreset {
            name: "Night".into(),
            settings: VisualSettings::default(),
            show_on: Default::default(),
            id: None,
        };
        night.settings.grade.lut = Some("night.cube".into());
        let mut p = sample();
        p.render.visuals = Visuals::from_preset(&night);
        p.paths[0].visuals = Some(Visuals::own_from_preset(&night));
        p.shots[0].visuals = Some(Visuals::own_from_preset(&night));
        p.write(&file).unwrap();
        let doc = Document::from_project(&ProjectFile::read(&file).unwrap());
        night.settings.grade.lut = Some(dir.join("night.cube"));
        for (place, v) in doc.looks() {
            let from = v.from.as_ref().unwrap();
            assert_eq!(from.settings.grade.lut, night.settings.grade.lut);
            assert_eq!(v.link(std::slice::from_ref(&night), place), Link::Same);
        }
        night.settings.no_flash = true;
        for (place, v) in doc.looks() {
            assert_eq!(v.link(std::slice::from_ref(&night), place), Link::Older);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn everything_a_project_names_counts_from_its_folder() {
        let dir = TestDir::new("project-paths");
        let file = dir.join("shot.sightline");
        let graded = |lut: &str| {
            let mut v = sightline_core::visuals::Visuals::default();
            v.settings.grade.lut = Some(lut.into());
            v
        };
        let mut p = sample();
        p.render.output_dir = Some("renders".into());
        p.render.configs = vec!["my.cfg".into(), "D:/cfg/other.cfg".into()];
        p.render.visuals = graded("all.cube");
        p.paths[0].visuals = Some(graded("path.cube"));
        p.shots[0].visuals = Some(graded("D:/luts/shot.cube"));
        p.write(&file).unwrap();
        let back = ProjectFile::read(&file).unwrap();
        let lut = |v: &sightline_core::visuals::Visuals| v.settings.grade.lut.clone().unwrap();
        assert_eq!(back.render.output_dir, Some(dir.join("renders")));
        assert_eq!(
            back.render.configs,
            [dir.join("my.cfg"), "D:/cfg/other.cfg".into()]
        );
        assert_eq!(lut(&back.render.visuals), dir.join("all.cube"));
        assert_eq!(
            lut(back.paths[0].visuals.as_ref().unwrap()),
            dir.join("path.cube")
        );
        assert_eq!(
            lut(back.shots[0].visuals.as_ref().unwrap()),
            PathBuf::from("D:/luts/shot.cube")
        );
        // None stays none, and an empty one isn't the project's folder.
        p.render.output_dir = Some(PathBuf::new());
        p.write(&file).unwrap();
        let back = ProjectFile::read(&file).unwrap();
        assert_eq!(back.render.output_dir, Some(PathBuf::new()));
    }

    #[test]
    fn extension_is_added_only_when_missing() {
        assert_eq!(
            with_extension(Path::new("a/b")),
            PathBuf::from("a/b.sightline")
        );
        assert_eq!(
            with_extension(Path::new("a/b.ron")),
            PathBuf::from("a/b.ron")
        );
    }

    fn doc_with(xs: &[f64]) -> Document {
        let mut p = CameraPath::new("P");
        for (i, &x) in xs.iter().enumerate() {
            p.insert(key(i as i32 * 10, x));
        }
        Document {
            paths: vec![p],
            ..Document::default()
        }
    }

    #[test]
    fn undo_redo_steps() {
        let mut h = History::default();
        let mut doc = Document::default();
        h.reset(&doc);
        assert!(!h.can_undo(&doc) && !h.can_redo(&doc));

        let one = doc_with(&[1.0]);
        let two = doc_with(&[1.0, 2.0]);
        doc = one.clone();
        assert!(h.commit(&doc));
        assert!(!h.commit(&doc), "no change, no step");
        doc = two.clone();
        h.commit(&doc);

        assert!(h.undo(&mut doc));
        assert_eq!(doc, one);
        assert!(h.undo(&mut doc));
        assert_eq!(doc, Document::default());
        assert!(!h.undo(&mut doc));
        assert!(h.redo(&mut doc));
        assert_eq!(doc, one);

        // A new edit clears the redo steps.
        doc = doc_with(&[9.0]);
        h.commit(&doc);
        assert!(!h.can_redo(&doc));
        assert!(h.undo(&mut doc));
        assert_eq!(doc, one);
    }

    #[test]
    fn undo_reverts_an_uncommitted_edit() {
        // Mid-drag the document differs from the last step; undo commits it
        // and steps back over it, so the drag is undone in one go.
        let mut h = History::default();
        let mut doc = doc_with(&[1.0]);
        h.reset(&doc);
        doc = doc_with(&[5.0]);
        assert!(h.can_undo(&doc));
        assert!(!h.redo(&mut doc), "redo waits for the edit to settle");
        assert!(h.undo(&mut doc));
        assert_eq!(doc, doc_with(&[1.0]));
        assert!(h.redo(&mut doc));
        assert_eq!(doc, doc_with(&[5.0]));
    }

    #[test]
    fn history_is_capped() {
        let mut h = History::default();
        let mut doc = Document::default();
        h.reset(&doc);
        for i in 0..HISTORY_LIMIT + 50 {
            doc = doc_with(&[i as f64]);
            h.commit(&doc);
        }
        let mut steps = 0;
        while h.undo(&mut doc) {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT);
        assert_eq!(doc, doc_with(&[49.0]));
    }

    /// Paths keyed at `paths` (None = no keys) and shots starting at
    /// `shots`, tidied: a file before version 5.
    fn listed(paths: &[Option<i32>], shots: &[i32]) -> Document {
        let mut doc = Document::default();
        for (n, t) in paths.iter().enumerate() {
            let mut p = CameraPath::new(format!("P{n}"));
            if let Some(t) = t {
                p.insert(key(*t, 0.0));
            }
            doc.paths.push(p);
        }
        for (n, &t) in shots.iter().enumerate() {
            doc.shots.push(PovShot::new(
                format!("S{n}"),
                7,
                Tick::from_int(t),
                Tick::from_int(t + 64),
            ));
        }
        doc.tidy(None);
        doc
    }

    use Item::{Path as P, Shot as S};

    #[test]
    fn an_old_file_gets_start_order_and_unique_ids() {
        let doc = listed(&[Some(300), None, Some(100)], &[200, 50]);
        assert_eq!(doc.ordered(), [S(1), P(2), S(0), P(0), P(1)]);
        let mut ids: Vec<u32> = doc.paths.iter().map(|p| p.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 3);
        assert!(ids.iter().all(|&i| i != 0));
        // Tidying a tidy document changes nothing.
        let mut again = doc.clone();
        assert!(!again.tidy(None));
        assert_eq!(again, doc);
    }

    #[test]
    fn version_4_opens_in_start_order_and_version_5_keeps_its_order() {
        let mut f = ProjectFile::new(None, None, Vec::new());
        f.version = 4;
        for t in [500, 100] {
            f.shots.push(PovShot::new(
                "S",
                7,
                Tick::from_int(t),
                Tick::from_int(t + 64),
            ));
        }
        let text = f.to_ron().unwrap();
        let doc = Document::from_project(&ProjectFile::from_ron(&text).unwrap());
        assert_eq!(doc.ordered(), [S(1), S(0)]);
        // Reverse it, save it and read it back: the order holds.
        let mut doc = doc;
        assert!(!doc.sort_by_time());
        assert!(doc.move_step(S(0), false));
        assert_eq!(doc.ordered(), [S(0), S(1)]);
        let mut f = ProjectFile::new(None, None, doc.paths.clone());
        f.shots = doc.shots.clone();
        f.list = doc.list.clone();
        let back = ProjectFile::from_ron(&f.to_ron().unwrap()).unwrap();
        assert_eq!(back.version, FORMAT_VERSION);
        assert_eq!(Document::from_project(&back), doc);
        // A newer file is refused, never half-read.
        let newer = format!("(version: {})", FORMAT_VERSION + 1);
        let err = ProjectFile::from_ron(&newer).unwrap_err();
        assert!(err.to_string().contains("newer"), "{err}");
    }

    #[test]
    fn new_items_go_after_the_anchor_or_at_the_end() {
        let mut doc = listed(&[Some(100), Some(200)], &[300]);
        assert_eq!(doc.ordered(), [P(0), P(1), S(0)]);
        // A new shot with P(0) selected lands right after it.
        doc.shots
            .push(PovShot::new("new", 7, Tick::from_int(5), Tick::from_int(9)));
        let anchor = doc.id_of(P(0));
        assert!(doc.tidy(anchor));
        assert_eq!(doc.ordered(), [P(0), S(1), P(1), S(0)]);
        // With nothing selected it goes last.
        doc.paths.push(CameraPath::new("late"));
        assert!(doc.tidy(None));
        assert_eq!(doc.ordered().last(), Some(&P(2)));
        // A deleted item leaves the list; the rest keep their order.
        doc.paths.remove(0);
        doc.tidy(None);
        assert_eq!(doc.ordered(), [S(1), P(0), S(0), P(1)]);
    }

    #[test]
    fn a_copy_gets_its_own_id_right_after_its_source() {
        let mut doc = listed(&[Some(100), Some(200)], &[]);
        let copy = doc.paths[0].clone();
        doc.paths.insert(1, copy);
        doc.place_after(P(1), P(0));
        assert_ne!(doc.paths[0].id, doc.paths[1].id);
        assert_eq!(doc.ordered(), [P(0), P(1), P(2)]);
    }

    #[test]
    fn moving_steps_and_drops() {
        let mut doc = listed(&[Some(100), Some(200), Some(300)], &[]);
        assert!(!doc.move_step(P(0), false), "already first");
        assert!(!doc.move_step(P(2), true), "already last");
        assert!(doc.move_step(P(0), true));
        assert_eq!(doc.ordered(), [P(1), P(0), P(2)]);
        // Drop P(2) before the first row, then after the last.
        let first = doc.slot_of(doc.id_of(P(1)).unwrap()).unwrap();
        assert!(doc.move_item(P(2), first));
        assert_eq!(doc.ordered(), [P(2), P(1), P(0)]);
        let end = Slot {
            folder: None,
            index: doc.list.len(),
        };
        assert!(doc.move_item(P(2), end));
        assert_eq!(doc.ordered(), [P(1), P(0), P(2)]);
        // Dropping in place changes nothing.
        let here = doc.slot_of(doc.id_of(P(0)).unwrap()).unwrap();
        assert!(!doc.move_item(P(0), here));
        assert!(doc.sort_by_time());
        assert_eq!(doc.ordered(), [P(0), P(1), P(2)]);
    }

    #[test]
    fn folders_hold_items_and_deleting_one_keeps_them() {
        let mut doc = listed(&[Some(100), Some(200), Some(300)], &[]);
        let f = doc.new_folder(Some(P(0)));
        assert_eq!(doc.folder(f).unwrap().name, "Folder 1");
        // P(1) and P(2) into the folder, in that order.
        for p in [P(1), P(2)] {
            let end = doc.folder(f).unwrap().items.len();
            assert!(doc.move_item(
                p,
                Slot {
                    folder: Some(f),
                    index: end
                }
            ));
        }
        assert_eq!(
            doc.rows(),
            [
                Row::Item {
                    item: P(0),
                    folder: None
                },
                Row::Folder { id: f, len: 2 },
                Row::Item {
                    item: P(1),
                    folder: Some(f)
                },
                Row::Item {
                    item: P(2),
                    folder: Some(f)
                },
            ]
        );
        // Moving up from a folder's first item leaves the folder.
        assert!(doc.move_step(P(1), false));
        assert_eq!(doc.folder_items(f), [P(2)]);
        assert_eq!(doc.ordered(), [P(0), P(1), P(2)]);
        // At the top level a step down goes over the folder as one row.
        assert!(doc.move_step(P(1), true));
        assert_eq!(doc.ordered(), [P(0), P(2), P(1)]);
        assert!(doc.rename_folder(f, "  Intro "));
        assert!(!doc.rename_folder(f, "   "));
        assert_eq!(doc.folder(f).unwrap().name, "Intro");
        assert_eq!(doc.folder_name(), "Folder 1");
        // A deleted item leaves its folder; the folder stays, even empty.
        doc.paths.remove(2);
        doc.tidy(None);
        assert!(doc.folder_items(f).is_empty());
        assert!(doc.folder(f).is_some());
        // Deleting the folder keeps what it held, where it was.
        doc.move_item(
            P(1),
            Slot {
                folder: Some(f),
                index: 0,
            },
        );
        assert!(doc.move_folder(f, 0));
        assert!(doc.delete_folder(f));
        assert_eq!(doc.ordered(), [P(1), P(0)]);
        assert!(doc.list.iter().all(|r| !matches!(r, ListRow::Folder(_))));
    }

    #[test]
    fn sort_by_time_sorts_folders_by_their_first_item() {
        let mut doc = listed(&[Some(300), Some(100), Some(200)], &[]);
        assert_eq!(doc.ordered(), [P(1), P(2), P(0)]);
        let f = doc.new_folder(None);
        doc.move_item(
            P(0),
            Slot {
                folder: Some(f),
                index: 0,
            },
        );
        doc.move_item(
            P(1),
            Slot {
                folder: Some(f),
                index: 0,
            },
        );
        doc.move_folder(f, doc.list.len());
        // [P2, Folder[P0, P1]]: sorted, the folder (from tick 100) comes
        // first, and inside it P1 (100) before P0 (300).
        doc.move_item(
            P(0),
            Slot {
                folder: Some(f),
                index: 0,
            },
        );
        assert!(doc.sort_by_time());
        assert_eq!(doc.ordered(), [P(1), P(0), P(2)]);
    }

    #[test]
    fn custom_names_are_saved_sanitised_on_load_and_undone() {
        let mut f = ProjectFile::new(None, None, Vec::new());
        assert!(f.names.set(76_561_197_960_287_930, "Closer"));
        let text = f.to_ron().unwrap();
        let back = ProjectFile::from_ron(&text).unwrap();
        assert_eq!(back.names.get(76_561_197_960_287_930), Some("Closer"));
        // A hand-edited name is cleaned on load; one with nothing left goes.
        let edited = r#"(version: 5, names: {7: "a\"; quit", 8: ";;"})"#;
        let p = ProjectFile::from_ron(edited).unwrap();
        assert_eq!(p.names.iter().collect::<Vec<_>>(), [(7, "a quit")]);
        // Without names nothing is written.
        assert!(
            !ProjectFile::new(None, None, Vec::new())
                .to_ron()
                .unwrap()
                .contains("\n    names:")
        );
        // Renaming is an undo step like any edit.
        let mut doc = Document::from_project(&back);
        let mut h = History::default();
        h.reset(&doc);
        doc.names.reset(76_561_197_960_287_930);
        assert!(h.commit(&doc));
        assert!(h.undo(&mut doc));
        assert_eq!(doc.names.get(76_561_197_960_287_930), Some("Closer"));
    }

    #[test]
    fn a_reorder_is_one_undo_step() {
        let mut doc = listed(&[Some(100), Some(200)], &[]);
        let mut h = History::default();
        h.reset(&doc);
        let before = doc.clone();
        doc.move_step(P(1), false);
        assert!(h.commit(&doc));
        assert!(h.undo(&mut doc));
        assert_eq!(doc, before);
        assert!(h.redo(&mut doc));
        assert_eq!(doc.ordered(), [P(1), P(0)]);
    }

    #[test]
    fn an_add_on_undoes_and_redoes_only_its_own_steps() {
        let mut doc = Document::default();
        let mut h = History::default();
        h.reset(&doc);
        let (epoch, r) = (h.epoch(), h.revision());
        let add = |doc: &mut Document, h: &mut History, by| {
            doc.paths.push(CameraPath::new("p"));
            doc.tidy(None);
            assert!(!h.settled(doc));
            assert!(h.commit_by(doc, by));
        };
        add(&mut doc, &mut h, By::User);
        assert!(!h.undo_add_on(&mut doc), "the user's");
        add(&mut doc, &mut h, By::AddOn);
        add(&mut doc, &mut h, By::AddOn);
        assert_eq!(h.revision(), r + 3);
        assert!(h.undo_add_on(&mut doc) && h.undo_add_on(&mut doc));
        assert!(!h.undo_add_on(&mut doc), "back at the user's change");
        assert_eq!(doc.paths.len(), 1);
        assert!(h.redo_add_on(&mut doc));
        // The user undoes the add-on's change: it stays undone.
        assert!(h.undo(&mut doc));
        assert!(!h.can_redo_add_on(&doc) && !h.redo_add_on(&mut doc));
        assert!(h.redo(&mut doc), "the user can");
        assert_eq!(doc.paths.len(), 2);
        // An edit of the user's on top, settled or not, blocks it.
        assert!(h.undo(&mut doc));
        add(&mut doc, &mut h, By::AddOn);
        doc.paths[0].name = "mine".into();
        assert!(!h.undo_add_on(&mut doc));
        h.commit(&doc);
        assert!(!h.undo_add_on(&mut doc));
        assert_eq!(h.epoch(), epoch);
        h.reset(&doc);
        assert_eq!((h.epoch(), h.revision()), (epoch + 1, 0));
    }

    /// Whether an add-on's undo may run is decided on what it would leave.
    #[test]
    fn what_an_add_ons_undo_or_redo_leaves_is_known_before() {
        let mut doc = Document::default();
        let mut h = History::default();
        h.reset(&doc);
        assert_eq!(h.after_undo_add_on(&doc), None);
        assert_eq!(h.after_redo_add_on(&doc), None);
        doc.paths.push(CameraPath::new("p"));
        doc.tidy(None);
        assert!(h.commit_by(&doc, By::User));
        assert_eq!(h.after_undo_add_on(&doc), None, "the user's");
        let first = doc.clone();
        doc.paths[0].name = "q".into();
        doc.paths.push(CameraPath::new("new"));
        assert!(doc.names.set(7, "Somebody"));
        doc.tidy(None);
        assert!(h.commit_by(&doc, By::AddOn));
        let second = doc.clone();
        let r = h.revision();

        assert_eq!(h.after_undo_add_on(&doc).as_ref(), Some(&first));
        assert_eq!((&doc, h.revision()), (&second, r), "nothing is done yet");
        assert!(h.undo_add_on(&mut doc));
        assert_eq!(doc, first);

        assert_eq!(h.after_redo_add_on(&doc).as_ref(), Some(&second));
        assert_eq!((&doc, h.revision()), (&first, r + 1));
        assert!(h.redo_add_on(&mut doc));
        assert_eq!(doc, second);

        // Not over an edit of the user's that hasn't settled.
        doc.paths[0].name = "mine".into();
        assert_eq!(h.after_undo_add_on(&doc), None);
    }
}
