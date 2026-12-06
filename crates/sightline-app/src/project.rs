//! Project files (`.sightline`) and the edit history.
//!
//! A project is Sightline's own file, written as RON. HLAE never reads it;
//! Phase 3 exports campaths for HLAE separately. Version 4 looks like this:
//!
//! ```ron
//! (
//!     version: 4,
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
//!         ),
//!     ],
//!     shots: [
//!         (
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
//!         ),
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
//!     )),
//! )
//! ```
//!
//! - Key times are demo ticks; positions are Source units; rotations are
//!   Source-space quaternions (`sightline_core::CameraKey`).
//! - Relative `demo` and `map` paths are resolved against the project
//!   file's folder.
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
//!
//! Undo/redo is snapshot based: [`History`] keeps whole copies of the camera
//! paths and POV shots (render settings are not undone; they are a handful of fields). They are small (a few hundred keys at most), so copying is cheaper
//! than getting a command log right.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use bevy::prelude::Resource;
use serde::{Deserialize, Serialize};
use sightline_core::visuals::Visuals;
use sightline_core::{CameraPath, PovShot};
use sightline_hlae::render::RenderSettings;

/// File extension for project files.
pub const EXTENSION: &str = "sightline";
/// The project format this build writes. Older versions are read; newer ones
/// are refused.
pub const FORMAT_VERSION: u32 = 4;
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
    /// replaced by their defaults on load, `FollowCamera::normalize`.)
    ///
    /// The visual settings' numbers (a path's, a shot's, the render
    /// settings') and the render frame rate are refused too: undo, the
    /// unsaved mark and the path preview compare the document with `==`
    /// every frame, and NaN never equals itself.
    fn check_numbers(&self) -> Result<()> {
        fn visuals_ok(v: Option<&Visuals>) -> bool {
            v.is_none_or(|v| {
                let s = &v.settings;
                let m = &s.viewmodel;
                s.kill_feed
                    .lifetime
                    .iter()
                    .chain(&m.offset)
                    .all(|x| x.is_finite())
                    && [m.fov, s.sky_brightness]
                        .iter()
                        .chain(&[s.grade.brightness, s.grade.contrast, s.grade.saturation])
                        .all(|x| x.is_finite())
            })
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

    /// Read a project file, resolving relative paths against its folder.
    pub fn read(file: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let mut p = Self::from_ron(&text).with_context(|| format!("reading {}", file.display()))?;
        let dir = file.parent().unwrap_or(Path::new(""));
        for slot in [&mut p.demo, &mut p.map] {
            if let Some(path) = slot
                && path.is_relative()
            {
                *path = dir.join(&*path);
            }
        }
        Ok(p)
    }

    /// Write the project: to a temporary file first, then renamed over the
    /// target, so a failed write never leaves half a project behind.
    pub fn write(&self, file: &Path) -> Result<()> {
        let text = self.to_ron()?;
        let tmp = file.with_extension(format!("{EXTENSION}.tmp"));
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, file).with_context(|| format!("writing {}", file.display()))?;
        Ok(())
    }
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
}

/// The part of a [`Document`] that undo and redo step through.
#[derive(Clone, Debug, Default, PartialEq)]
struct Edits {
    paths: Vec<CameraPath>,
    shots: Vec<PovShot>,
}

impl Edits {
    fn of(doc: &Document) -> Self {
        Self {
            paths: doc.paths.clone(),
            shots: doc.shots.clone(),
        }
    }

    fn matches(&self, doc: &Document) -> bool {
        self.paths == doc.paths && self.shots == doc.shots
    }

    fn apply(&self, doc: &mut Document) {
        doc.paths.clone_from(&self.paths);
        doc.shots.clone_from(&self.shots);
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
    undo: Vec<Edits>,
    redo: Vec<Edits>,
    committed: Edits,
}

impl History {
    /// Forget all steps; `doc` becomes the base state (after open or new).
    pub fn reset(&mut self, doc: &Document) {
        self.undo.clear();
        self.redo.clear();
        self.committed = Edits::of(doc);
    }

    /// Record the document as a new step if it changed. Returns whether it
    /// did.
    pub fn commit(&mut self, doc: &Document) -> bool {
        if self.committed.matches(doc) {
            return false;
        }
        let prev = std::mem::replace(&mut self.committed, Edits::of(doc));
        self.undo.push(prev);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    /// Step back. An edit still in progress is committed first, so undo
    /// reverts it.
    pub fn undo(&mut self, doc: &mut Document) -> bool {
        self.commit(doc);
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.committed, prev);
        self.redo.push(cur);
        self.committed.apply(doc);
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
        let cur = std::mem::replace(&mut self.committed, next);
        self.undo.push(cur);
        self.committed.apply(doc);
        true
    }

    pub fn can_undo(&self, doc: &Document) -> bool {
        !self.undo.is_empty() || !self.committed.matches(doc)
    }

    pub fn can_redo(&self, doc: &Document) -> bool {
        !self.redo.is_empty() && self.committed.matches(doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::interp::{DoubleInterp, QuatInterp};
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
        });
        p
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

    /// Undo (`History::commit`), the unsaved mark and the path preview's
    /// samples compare the document with `==` every frame. NaN never equals
    /// itself, so one anywhere in a path, a shot or the render settings would
    /// make every frame an edit. Every such number is refused on load, naming
    /// where it is.
    #[test]
    fn a_visual_or_render_value_that_is_not_a_number_is_refused_on_load() {
        use sightline_core::visuals::VisualSettings;
        type Spoil = fn(&mut VisualSettings, f64);
        let spoils: [(&str, Spoil); 9] = [
            ("kill feed lifetime", |s, v| s.kill_feed.lifetime = Some(v)),
            ("viewmodel x", |s, v| s.viewmodel.offset[0] = v),
            ("viewmodel y", |s, v| s.viewmodel.offset[1] = v),
            ("viewmodel z", |s, v| s.viewmodel.offset[2] = v),
            ("viewmodel fov", |s, v| s.viewmodel.fov = v),
            ("sky brightness", |s, v| s.sky_brightness = v),
            ("brightness", |s, v| s.grade.brightness = v),
            ("contrast", |s, v| s.grade.contrast = v),
            ("saturation", |s, v| s.grade.saturation = v),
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
                    preset: None,
                    settings: s.clone(),
                });
                let mut f = sample();
                f.paths[0].visuals = own.clone();
                refused(&f, &format!("{:?}", f.paths[0].name), what);
                let mut f = sample();
                f.shots[0].visuals = own;
                refused(&f, "\"POV 1\"", what);
                let mut f = sample();
                f.render.visuals.settings = s;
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
        let err = ProjectFile::from_ron("(version: 5, paths: \"anything\")").unwrap_err();
        assert!(format!("{err:#}").contains("newer"), "{err:#}");
        assert!(ProjectFile::from_ron("(demo: None)").is_err());
    }

    #[test]
    fn read_resolves_relative_paths_and_write_replaces() {
        let dir = std::env::temp_dir().join(format!("sightline-project-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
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
        std::fs::remove_dir_all(&dir).unwrap();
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
}
