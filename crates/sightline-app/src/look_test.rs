//! Test look (0.1.7, research §34): a short clip of a shot recorded in CS2
//! with its look and again plain, shown in Sightline before the real render.
//!
//! - **Test look** records the selected path or shot, **Test all looks**
//!   every ticked one (a reel). Each take is `sightline_hlae::look_test`'s
//!   window (2 s from the playhead, or from the take's start), recorded twice
//!   in one CS2 launch: with its look, then plain. The run is a render
//!   (`record::run_render` with `StartRender::test`), so it gets the same
//!   checks, the settings guard and the FFmpeg retouch (grade, crosshair);
//!   then each shot's TGAs become small PNGs (`look_test::PreviewFrames`).
//! - While it runs every panel but the Render column is greyed out and
//!   takes no clicks or keys (`veil`); the column shows its progress and
//!   Cancel.
//! - The viewer plays a test over the viewport (Render workspace only):
//!   Look, Plain, or Previous (the last earlier test of the same take, window
//!   and size), with a Wipe between the look and the other. Frames are
//!   decoded one at a time into one Bevy `Image` per side, overwritten in
//!   place, like `splash`.
//! - Every test of this session stays in the Render workspace's list.
//!   Tests live in `%TEMP%\Sightline\look-tests\<pid>-<unix secs>`
//!   (`session_root`), removed when Sightline exits; folders left by a
//!   crash are removed after a day (`preview::remove_stale_sessions`'s
//!   rule). They hold the demo's path and SteamIDs: local only.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, Image, ImageSampler, ImageType};
use bevy::prelude::{
    App, Assets, Handle, IntoScheduleConfigs, MessageWriter, Plugin, Res, ResMut, Resource, Time,
    Update,
};
use bevy::time::Real;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, EguiTextureHandle, egui};
use sightline_core::Tick;
use sightline_core::visuals::{TakeKind, VisualSettings};
use sightline_hlae::look_test::PREVIEW_DIR;
use sightline_hlae::render::{BatchReport, RenderSettings, RenderState, ShotKind};

use crate::camera::ViewportRect;
use crate::demo::{DemoStatus, DemoTimeline};
use crate::menu::Windows;
use crate::playback::Playback;
use crate::project::Document;
use crate::record::{Recorder, RenderScope, RenderStage, StartRender};
use crate::theme;

pub struct LookTestPlugin {
    /// `--test-look` / `--test-all-looks`: test once the demo has loaded.
    pub at_start: Option<RenderScope>,
}

impl Plugin for LookTestPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(LookTests {
            at_start: self.at_start,
            ..LookTests::default()
        })
        .add_systems(
            Update,
            (test_at_start.after(crate::demo::start_loading), collect),
        )
        .add_systems(
            EguiPrimaryContextPass,
            (viewer, veil).chain().after(crate::ui::UiPass),
        );
    }
}

/// This Sightline's test folder, made (and older ones a day stale removed)
/// the first time a test starts.
pub fn session_root() -> anyhow::Result<PathBuf> {
    static SESSION: OnceLock<PathBuf> = OnceLock::new();
    if let Some(dir) = SESSION.get() {
        return Ok(dir.clone());
    }
    let root = sessions_root();
    let dir = sightline_hlae::preview::new_session_dir(&root);
    std::fs::create_dir_all(&dir).map_err(|e| {
        anyhow::anyhow!("could not make the look test folder {}: {e}", dir.display())
    })?;
    let removed =
        sightline_hlae::preview::remove_stale_sessions(&root, std::time::SystemTime::now(), &dir);
    if removed > 0 {
        bevy::log::info!("removed {removed} old look test folder(s)");
    }
    let _ = SESSION.set(dir.clone());
    *MADE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir.clone());
    Ok(dir)
}

/// The folder `session_root` made, for `LookTests`' drop to remove.
static MADE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Where look test sessions go: `%TEMP%\Sightline\look-tests`.
pub fn sessions_root() -> PathBuf {
    std::env::temp_dir().join("Sightline").join("look-tests")
}

/// What the viewer shows (with Wipe, what the look is compared with).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Look,
    Plain,
    Previous,
}

/// One recorded clip: its preview frames in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub frames: Vec<PathBuf>,
    pub fps: f64,
    /// Why there are no frames.
    pub error: Option<String>,
    /// What the render's checks found (the frames may lack part of the
    /// look: depth of field, the grade, the crosshair).
    pub warning: Option<String>,
}

impl Clip {
    /// The frames of a finished shot's preview folder, or why there are
    /// none.
    fn of(state: &RenderState, dir: &Path, fallback_fps: f64) -> Self {
        let fps = match state {
            RenderState::Finished(r) if r.fps > 0.0 => r.fps,
            _ => fallback_fps,
        };
        let warning = match state {
            RenderState::Finished(r) if !r.passed() => Some(r.problems().join("; ")),
            _ => None,
        };
        let error = match state {
            RenderState::Failed(e) => Some(e.clone()),
            RenderState::Running => Some("CS2 closed before it was recorded".into()),
            RenderState::Finished(_) => None,
        };
        if let Some(error) = error {
            return Self {
                frames: Vec::new(),
                fps,
                error: Some(error),
                warning: None,
            };
        }
        let frames = preview_frames(&dir.join(PREVIEW_DIR));
        let expected = match state {
            RenderState::Finished(r) => r.expected_frames,
            _ => 0,
        };
        let error = if frames.is_empty() {
            Some(format!(
                "No preview frames; see {}",
                dir.join(sightline_hlae::look_test::PREVIEW_LOG).display()
            ))
        } else {
            sightline_hlae::look_test::preview_shortfall(frames.len(), expected)
        };
        Self {
            frames,
            fps,
            error,
            warning,
        }
    }
}

/// The PNGs in a preview folder, in order.
fn preview_frames(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
        .collect();
    out.sort();
    out
}

/// What a take was recorded from, to find an earlier test of the same take
/// and to tell whether its look changed since. Ids are never compared
/// (they are reused).
#[derive(Clone, Debug, PartialEq)]
pub struct Frozen {
    /// The path or shot without its name, id, queue tick or visuals.
    pub kind: ShotKind,
    pub window: (Tick, Tick),
    pub size: (u32, u32),
    /// The look it was recorded with.
    pub look: VisualSettings,
    /// The demo it was recorded from (a take of another demo with the same
    /// ticks is never its Previous).
    pub demo: PathBuf,
    /// The frame rate it was recorded at (a POV shot's own, else the
    /// render's): frames of another rate show other moments side by side.
    pub fps: f64,
}

/// A path or shot reduced to what places the camera.
pub fn strip(kind: &ShotKind) -> ShotKind {
    let mut k = kind.clone();
    match &mut k {
        ShotKind::Path(p) => {
            p.name.clear();
            p.id = 0;
            p.left_out = false;
            p.visuals = None;
        }
        ShotKind::Pov(s) => {
            s.name.clear();
            s.id = 0;
            s.left_out = false;
            s.visuals = None;
            s.audio = None;
        }
    }
    k
}

/// One take of a test: its look and plain clips.
#[derive(Clone, Debug, PartialEq)]
pub struct TestTake {
    pub name: String,
    pub frozen: Frozen,
    pub look: Clip,
    pub plain: Clip,
}

/// One test: a take (Test look) or several (Test all looks).
#[derive(Clone, Debug)]
pub struct Test {
    pub label: String,
    pub ended: Instant,
    pub takes: Vec<TestTake>,
    /// Why the whole test failed, or "Cancelled".
    pub error: Option<String>,
}

impl Test {
    pub fn passed(&self) -> bool {
        self.error.is_none()
            && !self.takes.is_empty()
            && self.takes.iter().all(|t| {
                [&t.look, &t.plain]
                    .iter()
                    .all(|c| c.error.is_none() && c.warning.is_none())
            })
    }
}

/// One side of the viewer: a Bevy image shown as an egui texture, its
/// pixels overwritten with each frame.
struct Slot {
    handle: Handle<Image>,
    id: egui::TextureId,
    size: egui::Vec2,
    shown: Option<PathBuf>,
}

#[derive(Resource, Default)]
pub struct LookTests {
    pub tests: Vec<Test>,
    /// The test the viewer shows, and which of its takes.
    pub open: Option<usize>,
    pub take: usize,
    pub view: View,
    pub wipe: bool,
    /// The wipe's divider, 0 (left edge) to 1.
    split: f32,
    clock: f64,
    pub playing: bool,
    slots: [Option<Slot>; 2],
    at_start: Option<RenderScope>,
    /// A test was started from here and hasn't been collected.
    asked: Option<RenderScope>,
    /// Removes the session folder when Sightline exits.
    _cleanup: Cleanup,
}

/// Removes the folder `session_root` made, when dropped with `LookTests`
/// (Sightline exiting).
#[derive(Default)]
struct Cleanup;

impl Drop for Cleanup {
    fn drop(&mut self) {
        let made = MADE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(dir) = made
            && let Err(e) = std::fs::remove_dir_all(&dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            bevy::log::warn!("could not remove {}: {e}", dir.display());
        }
    }
}

impl LookTests {
    /// A test was asked for and hasn't ended (`--screenshot` waits).
    pub fn working(&self) -> bool {
        self.asked.is_some() || self.at_start.is_some()
    }

    /// Start a test of `scope` from the playhead.
    pub fn start(&mut self, scope: RenderScope, start: &mut MessageWriter<StartRender>) {
        self.asked = Some(scope);
        self.open = None;
        start.write(StartRender { scope, test: true });
    }

    fn open_test(&mut self, i: usize) {
        self.open = Some(i);
        self.take = 0;
        self.clock = 0.0;
        self.playing = true;
        if self.view == View::Previous && self.previous(i, 0).is_none() {
            self.view = View::Look;
        }
    }

    /// The last test before `test` with a usable look of the same take,
    /// window and size as its take `take`.
    pub fn previous(&self, test: usize, take: usize) -> Option<&Clip> {
        let want = &self.tests.get(test)?.takes.get(take)?.frozen;
        self.tests[..test].iter().rev().find_map(|t| {
            t.takes
                .iter()
                .find(|k| {
                    k.look.error.is_none()
                        && k.frozen.kind == want.kind
                        && k.frozen.window == want.window
                        && k.frozen.size == want.size
                        && k.frozen.demo == want.demo
                        && k.frozen.fps == want.fps
                })
                .map(|k| &k.look)
        })
    }
}

/// `--test-look`: test once the demo has loaded.
fn test_at_start(
    mut tests: ResMut<LookTests>,
    mut start: MessageWriter<StartRender>,
    mut windows: ResMut<Windows>,
    demo: Option<Res<DemoTimeline>>,
    status: Res<DemoStatus>,
) {
    let Some(scope) = tests.at_start else {
        return;
    };
    match at_start_step(&status, demo.is_some()) {
        AtStart::Wait => {}
        AtStart::Start => {
            tests.at_start = None;
            windows.open_render();
            tests.start(scope, &mut start);
        }
        // Never wait for a demo that won't come (`--screenshot` waits on
        // `busy`): the test ends failed, with the reason.
        AtStart::Fail(error) => {
            tests.at_start = None;
            bevy::log::error!("look test not started: {error}");
            windows.open_render();
            tests.tests.push(Test {
                label: "Test look".into(),
                ended: Instant::now(),
                takes: Vec::new(),
                error: Some(error),
            });
            let i = tests.tests.len() - 1;
            tests.open_test(i);
        }
    }
}

/// The viewer's view and Wipe after a click: Look clicked with Wipe on
/// shows the look alone (Wipe off); Wipe turned on over Look compares it
/// with Plain.
fn wipe_and_view(before: View, wiped: bool, view: View, wipe: bool) -> (View, bool) {
    if view == View::Look && wipe {
        if before != View::Look && wiped {
            return (View::Look, false);
        }
        return (View::Plain, true);
    }
    (view, wipe)
}

/// A test the user cancelled, and nothing else went wrong (a CS2 that
/// didn't close after the cancel still reads as failed).
fn cancelled(error: &str) -> bool {
    matches!(error, "Cancelled" | "Cancelled before CS2 started")
}

/// What `--test-look` does this frame.
#[derive(Debug, PartialEq)]
enum AtStart {
    Wait,
    Start,
    Fail(String),
}

fn at_start_step(status: &DemoStatus, loaded: bool) -> AtStart {
    match status {
        DemoStatus::Ready { .. } if loaded => AtStart::Start,
        DemoStatus::Failed { error, .. } => AtStart::Fail(format!("The demo didn't load: {error}")),
        // `main` refuses `--test-look` without a demo, and one given starts
        // loading before the first frame: no demo here will never come.
        DemoStatus::NoDemo => AtStart::Fail("No demo is open to test".into()),
        _ => AtStart::Wait,
    }
}

/// Take a test that ended from the recorder, keep it and open it.
fn collect(mut rec: ResMut<Recorder>, mut tests: ResMut<LookTests>) {
    let Some(stage) = rec.test_done.take() else {
        return;
    };
    tests.asked = None;
    let test = build_test(&rec, stage);
    match &test.error {
        Some(e) if cancelled(e) => bevy::log::info!("look test cancelled"),
        Some(e) => bevy::log::warn!("look test failed: {e}"),
        None => {
            for t in &test.takes {
                for (side, c) in [("look", &t.look), ("plain", &t.plain)] {
                    if let Some(e) = c.error.as_ref().or(c.warning.as_ref()) {
                        bevy::log::warn!("look test take {} ({side}): {e}", t.name);
                    }
                }
            }
            bevy::log::info!(
                "look test of {} ready: {}",
                test.label,
                if test.passed() {
                    "passed"
                } else {
                    "not passed"
                }
            );
        }
    }
    tests.tests.push(test);
    let i = tests.tests.len() - 1;
    tests.open_test(i);
}

/// A finished or failed run as a test: its takes paired, look then plain.
fn build_test(rec: &Recorder, stage: RenderStage) -> Test {
    let mut test = Test {
        label: rec.label.clone(),
        ended: Instant::now(),
        takes: Vec::new(),
        error: None,
    };
    match stage {
        RenderStage::Finished { report, .. } => {
            test.takes = pair_takes(
                rec.demo(),
                &rec.takes,
                &rec.windows,
                &rec.settings,
                &report,
                rec.settings.fps,
            );
            if test.takes.is_empty() {
                test.error = Some("Nothing was recorded".into());
            }
        }
        RenderStage::Failed { error, .. } => test.error = Some(error),
        _ => test.error = Some("The test didn't finish".into()),
    }
    test
}

/// The frame rate a take records at: a POV shot's own, else the render's
/// (as `RenderBatch` prepares it).
fn take_fps(kind: &ShotKind, settings: &RenderSettings) -> f64 {
    match kind {
        ShotKind::Pov(p) => p.fps.unwrap_or(settings.fps),
        ShotKind::Path(_) => settings.fps,
    }
}

/// Pairs the batch's shots (look, plain, look, plain, … as `takes`) into
/// test takes.
fn pair_takes(
    demo: &Path,
    takes: &[ShotKind],
    windows: &[Option<(Tick, Tick)>],
    settings: &RenderSettings,
    report: &BatchReport,
    fps: f64,
) -> Vec<TestTake> {
    let mut out = Vec::new();
    for i in (0..takes.len().saturating_sub(1)).step_by(2) {
        let (Some(look), Some(plain), Some(Some(window))) =
            (report.shots.get(i), report.shots.get(i + 1), windows.get(i))
        else {
            continue;
        };
        out.push(TestTake {
            name: takes[i].name().to_owned(),
            frozen: Frozen {
                kind: strip(&takes[i]),
                window: *window,
                size: (settings.width, settings.height),
                look: takes[i].visuals_in(settings).into_owned(),
                demo: demo.to_path_buf(),
                fps: take_fps(&takes[i], settings),
            },
            look: Clip::of(&look.state, &look.dir, fps),
            plain: Clip::of(&plain.state, &plain.dir, fps),
        });
    }
    out
}

/// How a tested take stands against the document now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Since {
    Same,
    /// Its look changed: test again to see it.
    LookChanged,
    /// The camera or player changed, or it's gone.
    ShotChanged,
}

/// Whether `frozen` still matches a path or shot of `doc` and its look.
pub fn since(doc: &Document, frozen: &Frozen) -> Since {
    use crate::project::Item;
    let Some(item) = find(doc, frozen) else {
        return Since::ShotChanged;
    };
    let look = match item {
        Item::Path(i) => doc
            .render
            .visuals_of(doc.paths[i].visuals.as_ref(), TakeKind::Path),
        Item::Shot(i) => {
            let s = &doc.shots[i];
            doc.render.visuals_of(s.visuals.as_ref(), s.take_kind())
        }
    };
    if *look == frozen.look {
        Since::Same
    } else {
        Since::LookChanged
    }
}

/// The path or shot of `doc` a test take was recorded from (by what places
/// the camera), preferring one whose look is unchanged.
pub fn find(doc: &Document, frozen: &Frozen) -> Option<crate::project::Item> {
    use crate::project::Item;
    let items = (0..doc.paths.len())
        .map(|i| (Item::Path(i), ShotKind::Path(doc.paths[i].clone())))
        .chain((0..doc.shots.len()).map(|i| (Item::Shot(i), ShotKind::Pov(doc.shots[i].clone()))));
    let mut found = None;
    for (item, k) in items {
        if strip(&k) == frozen.kind {
            if *k.visuals_in(&doc.render) == frozen.look {
                return Some(item);
            }
            found.get_or_insert(item);
        }
    }
    found
}

/// The frame to show `clock` seconds in, looping.
pub fn frame_at(clock: f64, fps: f64, frames: usize) -> usize {
    if frames == 0 || !fps.is_finite() || fps <= 0.0 || !clock.is_finite() {
        return 0;
    }
    ((clock.max(0.0) * fps) as usize) % frames
}

/// Decode a preview PNG into an RGBA8 sRGB image kept in the main world.
fn decode(path: &Path) -> Option<Image> {
    decode_png(&std::fs::read(path).ok()?)
}

/// The same from a PNG's bytes.
pub fn decode_png(bytes: &[u8]) -> Option<Image> {
    let image = Image::from_buffer(
        bytes,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::default(),
    )
    .ok()?;
    let (w, h) = (image.width() as usize, image.height() as usize);
    (image.data.as_ref()?.len() == w * h * 4).then_some(image)
}

/// Show `path` in `slot`: overwritten in place when it fits, else a new
/// image (the first frame, or a test at another size).
fn show_frame(
    slot: &mut Option<Slot>,
    path: &Path,
    images: &mut Assets<Image>,
    contexts: &mut EguiContexts,
) {
    if slot
        .as_ref()
        .is_some_and(|s| s.shown.as_deref() == Some(path))
    {
        return;
    }
    let Some(next) = decode(path) else {
        return;
    };
    if let Some(s) = slot.as_mut()
        && let Some(mut image) = images.get_mut(s.handle.id())
        && image.texture_descriptor.size == next.texture_descriptor.size
        && image.texture_descriptor.format == next.texture_descriptor.format
    {
        image.data = next.data;
        s.shown = Some(path.to_path_buf());
        return;
    }
    if let Some(old) = slot.take() {
        contexts.remove_image(old.handle.id());
        images.remove(old.handle.id());
    }
    let size = egui::vec2(next.width() as f32, next.height() as f32);
    let handle = images.add(next);
    let id = contexts.add_image(EguiTextureHandle::Strong(handle.clone()));
    *slot = Some(Slot {
        handle,
        id,
        size,
        shown: Some(path.to_path_buf()),
    });
}

/// The viewer, over the viewport in the Render workspace.
#[allow(clippy::too_many_arguments)]
fn viewer(
    mut contexts: EguiContexts,
    mut tests: ResMut<LookTests>,
    mut images: ResMut<Assets<Image>>,
    mut start: MessageWriter<StartRender>,
    mut playback: ResMut<Playback>,
    mut sel: ResMut<crate::editor::Selection>,
    rec: Res<Recorder>,
    windows: Res<Windows>,
    rect: Res<ViewportRect>,
    doc: Res<Document>,
    time: Res<Time<Real>>,
) -> bevy::prelude::Result {
    let Some(open) = tests.open else {
        return Ok(());
    };
    if !windows.rendering() || rec.busy() {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?.clone();
    let zoom = ctx.zoom_factor();
    let area = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y) / zoom,
        egui::pos2(rect.max.x, rect.max.y) / zoom,
    );
    if area.width() < 120.0 || area.height() < 120.0 {
        return Ok(());
    }
    let Some(test) = tests.tests.get(open).cloned() else {
        tests.open = None;
        return Ok(());
    };
    let take_i = tests.take.min(test.takes.len().saturating_sub(1));
    let take = test.takes.get(take_i).cloned();
    let previous = tests.previous(open, take_i).cloned();
    if tests.playing {
        tests.clock += time.delta_secs_f64().min(0.1);
        ctx.request_repaint();
    }

    let mut close = false;
    let mut again = false;
    let t = &mut *tests;
    egui::Area::new(egui::Id::new("look-test-viewer"))
        .order(egui::Order::Middle)
        .fixed_pos(area.min)
        .show(&ctx, |ui| {
            ui.set_min_size(area.size());
            ui.set_max_size(area.size());
            ui.painter()
                .rect_filled(area, 0.0, theme::egui_rgb(theme::VIEWPORT));
            // Takes clicks so nothing reaches the 3D view under it.
            ui.allocate_rect(area, egui::Sense::click());
            let inner = area.shrink(12.0);
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
            let ui = &mut ui;

            // Header: what this is, the reel's steps, Close.
            egui::Sides::new().show(
                ui,
                |ui| {
                    ui.label(egui::RichText::new("Test look").font(theme::semibold(15.0)));
                    if let Some(k) = &take {
                        ui.label(&k.name);
                    }
                    if test.takes.len() > 1 {
                        if ui
                            .add_enabled(take_i > 0, egui::Button::new("◀").small())
                            .on_hover_text("Previous shot")
                            .clicked()
                        {
                            t.take = take_i - 1;
                            t.clock = 0.0;
                        }
                        ui.weak(format!("{} of {}", take_i + 1, test.takes.len()));
                        if ui
                            .add_enabled(
                                take_i + 1 < test.takes.len(),
                                egui::Button::new("▶").small(),
                            )
                            .on_hover_text("Next shot")
                            .clicked()
                        {
                            t.take = take_i + 1;
                            t.clock = 0.0;
                        }
                    }
                },
                |ui| {
                    if ui
                        .button("Close")
                        .on_hover_text("Back to the 3D view")
                        .clicked()
                    {
                        close = true;
                    }
                },
            );

            let Some(take) = take else {
                ui.add_space(24.0);
                ui.colored_label(
                    theme::ERROR,
                    test.error.as_deref().unwrap_or("Nothing was recorded"),
                );
                return;
            };

            // Stale banner. Test again tests this take only, once it is
            // found in the document (it may since have moved or gone).
            match since(&doc, &take.frozen) {
                Since::Same => {}
                Since::LookChanged => {
                    ui.horizontal(|ui| {
                        ui.colored_label(theme::WARN, "The look changed since this test.");
                        if ui
                            .button("Test again")
                            .on_hover_text("Record the same 2 s of this shot again with its look as it is now")
                            .clicked()
                        {
                            again = true;
                        }
                    });
                }
                Since::ShotChanged => {
                    ui.colored_label(
                        theme::WARN,
                        "This shot changed or was removed since this test.",
                    );
                }
            }
            for (what, clip) in [("Look", &take.look), ("Plain", &take.plain)] {
                if let Some(w) = &clip.warning {
                    ui.colored_label(theme::WARN, format!("{what}: {w}"))
                        .on_hover_text("The render's checks on this take; the clip may not show the whole look");
                }
            }

            // Controls along the bottom, the picture above them.
            let controls_h = 64.0;
            let pic_area = egui::Rect::from_min_max(
                ui.cursor().min,
                egui::pos2(inner.max.x, inner.max.y - controls_h),
            );
            let other = match t.view {
                View::Plain | View::Look if t.wipe => Some(&take.plain),
                View::Plain => Some(&take.plain),
                View::Previous => previous.as_ref(),
                View::Look => None,
            };
            let main = if t.wipe || t.view == View::Look {
                &take.look
            } else {
                other.unwrap_or(&take.look)
            };
            let n = main.frames.len().max(other.map_or(0, |c| c.frames.len()));
            let frame = frame_at(t.clock, main.fps, n);
            if let Some(p) = main
                .frames
                .get(frame.min(main.frames.len().saturating_sub(1)))
            {
                show_frame(&mut t.slots[0], p, &mut images, &mut contexts);
            }
            let wiping = t.wipe && other.is_some_and(|c| !c.frames.is_empty());
            if wiping
                && let Some(c) = other
                && let Some(p) = c.frames.get(frame.min(c.frames.len() - 1))
            {
                show_frame(&mut t.slots[1], p, &mut images, &mut contexts);
            }
            let size = t.slots[0]
                .as_ref()
                .map_or(egui::vec2(16.0, 9.0), |s| s.size);
            let scale = (pic_area.width() / size.x).min(pic_area.height() / size.y);
            let pic = egui::Rect::from_center_size(pic_area.center(), size * scale);
            let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            let painter = ui.painter_at(pic_area);
            if let Some(err) = &main.error {
                painter.text(
                    pic_area.center(),
                    egui::Align2::CENTER_CENTER,
                    err,
                    egui::FontId::proportional(13.0),
                    theme::ERROR,
                );
            } else if let Some(s) = &t.slots[0] {
                painter.image(s.id, pic, uv, egui::Color32::WHITE);
            }
            if wiping && let Some(s) = &t.slots[1] {
                // The other clip on the left of the divider, the look on
                // the right.
                let x = pic.min.x + pic.width() * t.split;
                let left = egui::Rect::from_min_max(pic.min, egui::pos2(x, pic.max.y));
                let left_uv =
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(t.split, 1.0));
                painter.image(s.id, left, left_uv, egui::Color32::WHITE);
                painter.line_segment(
                    [egui::pos2(x, pic.min.y), egui::pos2(x, pic.max.y)],
                    egui::Stroke::new(2.0, theme::egui_rgb(theme::ACCENT)),
                );
                let handle = egui::Rect::from_center_size(
                    egui::pos2(x, pic.center().y),
                    egui::vec2(18.0, pic.height()),
                );
                let r = ui.interact(handle, ui.id().with("wipe"), egui::Sense::drag());
                if let Some(p) = r.interact_pointer_pos() {
                    t.split = ((p.x - pic.min.x) / pic.width()).clamp(0.0, 1.0);
                }
                let r = r.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                let _ = r;
                let tag = |at: egui::Pos2, align, text: &str| {
                    let font = egui::FontId::proportional(12.0);
                    let g = painter.layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE);
                    let r = align_rect(align, at, g.size()).expand(4.0);
                    painter.rect_filled(r, 3, egui::Color32::from_black_alpha(160));
                    painter.galley(r.min + egui::vec2(4.0, 4.0), g, egui::Color32::WHITE);
                };
                let what = if t.view == View::Previous {
                    "Previous"
                } else {
                    "Plain"
                };
                tag(
                    pic.left_top() + egui::vec2(8.0, 8.0),
                    egui::Align2::LEFT_TOP,
                    what,
                );
                tag(
                    pic.right_top() + egui::vec2(-8.0, 8.0),
                    egui::Align2::RIGHT_TOP,
                    "Look",
                );
            }

            // Controls.
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(
                egui::pos2(inner.min.x, inner.max.y - controls_h + 8.0),
                inner.max,
            )));
            ui.horizontal(|ui| {
                let label = if t.playing { "Pause" } else { "Play" };
                if ui.button(label).clicked() {
                    t.playing = !t.playing;
                }
                let mut f = frame;
                let last = n.saturating_sub(1);
                let r = ui.add(
                    egui::Slider::new(&mut f, 0..=last)
                        .show_value(false)
                        .clamping(egui::SliderClamping::Always),
                );
                if r.changed() && main.fps > 0.0 {
                    t.playing = false;
                    t.clock = (f as f64 + 0.5) / main.fps;
                }
                ui.weak(format!("frame {} / {}", frame + 1, n.max(1)));
            });
            ui.horizontal(|ui| {
                let mut options = vec![
                    (View::Look, "Look", "The take with its look"),
                    (
                        View::Plain,
                        "Plain",
                        "The same take with no look: the game as it is",
                    ),
                ];
                if previous.is_some() {
                    options.push((
                        View::Previous,
                        "Previous",
                        "The look of the last test of this take",
                    ));
                }
                let (view, wipe) = (t.view, t.wipe);
                crate::widgets::segmented(ui, &mut t.view, &options);
                ui.checkbox(&mut t.wipe, "Wipe").on_hover_text(
                    "Split the picture: Plain (or Previous) on the left, the look on the right",
                );
                (t.view, t.wipe) = wipe_and_view(view, wipe, t.view, t.wipe);
            });
        });
    if close {
        tests.open = None;
    }
    if again
        && let Some(k) = tests.tests[open].takes.get(take_i)
        && let Some(item) = find(&doc, &k.frozen)
    {
        let tick = k.frozen.window.0;
        match item {
            crate::project::Item::Path(i) => *sel = crate::editor::Selection::path_key(i, None),
            crate::project::Item::Shot(i) => sel.select_shot(i),
        }
        playback.playing = false;
        playback.tick = tick;
        tests.start(RenderScope::Selected, &mut start);
    }
    Ok(())
}

fn align_rect(align: egui::Align2, at: egui::Pos2, size: egui::Vec2) -> egui::Rect {
    align.anchor_size(at, size)
}

/// The window's rect for the Render column, stored by `ui::render_panel`
/// each frame it draws, so the veil can leave it uncovered.
pub fn set_column(ctx: &egui::Context, rect: egui::Rect) {
    // Read before `data_mut`: egui's context lock isn't re-entrant.
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(column_id(), (rect, pass)));
}

fn column_id() -> egui::Id {
    egui::Id::new("look-test-column")
}

/// The parts of `screen` outside `column`: left of it, above and below it.
pub fn veil_rects(screen: egui::Rect, column: Option<egui::Rect>) -> Vec<egui::Rect> {
    let Some(c) = column
        .map(|c| c.intersect(screen))
        .filter(|c| c.is_positive())
    else {
        return vec![screen];
    };
    let out = [
        egui::Rect::from_min_max(screen.min, egui::pos2(c.min.x, screen.max.y)),
        egui::Rect::from_min_max(egui::pos2(c.max.x, screen.min.y), screen.max),
        egui::Rect::from_min_max(
            egui::pos2(c.min.x, screen.min.y),
            egui::pos2(c.max.x, c.min.y),
        ),
        egui::Rect::from_min_max(
            egui::pos2(c.min.x, c.max.y),
            egui::pos2(c.max.x, screen.max.y),
        ),
    ];
    out.into_iter().filter(|r| r.is_positive()).collect()
}

/// While a test runs: every panel but the Render column greyed out, taking
/// clicks and keys (a focused widget keeps the hotkeys off).
fn veil(mut contexts: EguiContexts, rec: Res<Recorder>) -> bevy::prelude::Result {
    if !(rec.busy() && rec.test) {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?.clone();
    let pass = ctx.cumulative_pass_nr();
    let column = ctx
        .data(|d| d.get_temp::<(egui::Rect, u64)>(column_id()))
        .filter(|(_, at)| pass.saturating_sub(*at) <= 1)
        .map(|(r, _)| r);
    let screen = ctx.content_rect();
    let pieces = veil_rects(screen, column);
    for (i, r) in pieces.iter().enumerate() {
        egui::Area::new(egui::Id::new(("look-test-veil", i)))
            .order(egui::Order::Foreground)
            .fixed_pos(r.min)
            .show(&ctx, |ui| {
                let resp = ui.allocate_rect(*r, egui::Sense::click_and_drag());
                ui.painter()
                    .rect_filled(*r, 0.0, egui::Color32::from_black_alpha(150));
                if i == 0 {
                    resp.request_focus();
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            resp.id,
                            egui::EventFilter {
                                tab: true,
                                horizontal_arrows: true,
                                vertical_arrows: true,
                                escape: true,
                            },
                        );
                    });
                    if r.width() > 260.0 && r.height() > 80.0 {
                        ui.painter().text(
                            r.center(),
                            egui::Align2::CENTER_CENTER,
                            "Testing the look in CS2. Sightline is paused until it's done.",
                            egui::FontId::proportional(14.0),
                            theme::egui_rgb(theme::TEXT),
                        );
                    }
                }
            });
    }
    Ok(())
}

/// The Render workspace's list of this session's tests; a click opens one.
pub fn list(ui: &mut egui::Ui, tests: &mut LookTests, busy: bool) {
    if tests.tests.is_empty() {
        ui.weak("Test look records 2 s of a shot in CS2, with its look and plain, to check here.");
        return;
    }
    let mut pick = None;
    for (i, t) in tests.tests.iter().enumerate().rev() {
        let (dot, what) = match &t.error {
            Some(e) if cancelled(e) => (theme::egui_rgb(theme::MUTED), "cancelled"),
            Some(_) => (theme::ERROR, "failed"),
            None if t.passed() => (theme::OK, ""),
            None => (theme::WARN, "check"),
        };
        let mins = t.ended.elapsed().as_secs() / 60;
        let when = if mins == 0 {
            "just now".to_owned()
        } else {
            format!("{mins} min ago")
        };
        let detail = if what.is_empty() {
            when
        } else {
            format!("{what} · {when}")
        };
        let on = tests.open == Some(i);
        let r = ui
            .add_enabled_ui(!busy, |ui| {
                ui.horizontal(|ui| {
                    let (d, _) =
                        ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
                    ui.painter().circle_filled(d.center(), 3.5, dot);
                    let r = ui.selectable_label(on, &t.label);
                    ui.weak(detail);
                    r
                })
                .inner
            })
            .inner;
        let r = match &t.error {
            Some(e) => r.on_hover_text(e),
            None => r.on_hover_text("Show this test"),
        };
        if r.clicked() {
            pick = Some(i);
        }
    }
    if let Some(i) = pick {
        tests.open_test(i);
    }
}

/// Whether `items` (a render checklist) stop a test: its red lines, but
/// the render folder and its free space don't matter to a test (it records
/// into the temp folder and checks its own space), and two depths of field
/// only matter to the reel (`reel`: Test all looks).
fn blocks_test(i: &crate::ui::CheckItem, reel: bool) -> bool {
    use crate::ui::Fix;
    i.blocks() && i.fix != Some(Fix::ChooseFolder) && (reel || i.fix != Some(Fix::RenderSelected))
}

/// What the disabled button says when the shown checklist already lists
/// the lines that stop a test.
const RED_LINES: &str = "Fix the red lines above first";

/// Why `items` stop a test, if they do. When `shown` (the checklist on
/// screen, the queue's) lists every one of those lines, "Fix the red lines
/// above first"; otherwise (the selection's own problem, under a green or
/// different queue) the lines themselves.
pub fn blocked_reason(
    items: &[crate::ui::CheckItem],
    reel: bool,
    shown: &[crate::ui::CheckItem],
) -> Option<String> {
    let lines: Vec<&str> = items
        .iter()
        .filter(|i| blocks_test(i, reel))
        .map(|i| i.text.as_str())
        .collect();
    if lines.is_empty() {
        None
    } else if lines
        .iter()
        .all(|l| shown.iter().any(|s| s.blocks() && s.text == *l))
    {
        Some(RED_LINES.into())
    } else {
        Some(lines.join("; "))
    }
}

/// Test look and Test all looks, under Start render. Returns the scope to
/// test when one is pressed. `queue`: the checklist of the ticked paths and
/// shots (Test all looks); `selected`: the same checks for the selected
/// path or shot alone (`ui::selected_scope`), so other shots' problems
/// never block Test look. `one`: a path or shot is selected; `all`:
/// something is ticked.
pub fn buttons(
    ui: &mut egui::Ui,
    (queue, selected): (&[crate::ui::CheckItem], &[crate::ui::CheckItem]),
    ffmpeg: bool,
    one: bool,
    all: bool,
) -> Option<RenderScope> {
    use crate::ui::Fix;
    let red = |reel: bool| {
        if reel {
            blocked_reason(queue, true, queue)
        } else {
            blocked_reason(selected, false, queue)
        }
    };
    // A demo Sightline can't read (opened from its saved copy) gives the
    // checklist line's reason; no demo at all, `blocker`'s.
    let demo_ready = !queue.iter().any(|i| i.fix == Some(Fix::OpenDemo));
    let demo_why = queue
        .iter()
        .find(|i| i.fix == Some(Fix::OpenDemo))
        .and_then(|i| i.tip.clone());
    let mut out = None;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
        for (scope, label, any, tip) in [
            (
                RenderScope::Selected,
                "Test look",
                one,
                "Record 2 s of the selected path or shot in CS2 from the playhead, with its look \
                 and plain, and show them here. Sightline waits while CS2 records",
            ),
            (
                RenderScope::Queued,
                "Test all looks",
                all,
                "Record 2 s of every ticked path and shot in one CS2 launch, each with its look \
                 and plain, and step through them here",
            ),
        ] {
            let why = demo_why
                .clone()
                .or_else(|| blocker(red(scope == RenderScope::Queued), ffmpeg, any, demo_ready));
            let r = ui
                .add_enabled(
                    why.is_none(),
                    egui::Button::new(label).min_size(egui::vec2(w, theme::BUTTON_HEIGHT)),
                )
                .on_hover_text(tip);
            let r = match why {
                Some(why) => r.on_disabled_hover_text(why),
                None => r,
            };
            if r.clicked() {
                out = Some(scope);
            }
        }
    });
    out
}

/// Cancel, in the Render column's progress while a test runs.
pub fn cancel_button(ui: &mut egui::Ui, rec: &Recorder) {
    if !rec.test {
        return;
    }
    let cancelling = rec.cancelling();
    let label = if cancelling {
        "Cancelling…"
    } else {
        "Cancel"
    };
    if ui
        .add_enabled(!cancelling, egui::Button::new(label))
        .on_hover_text("Stop the test: CS2 closes and its settings go back")
        .clicked()
    {
        rec.cancel();
    }
}

/// Why Test look can't start, if it can't. `blocked` is why the render
/// checklist's red lines that matter to a test stop it (`blocked_reason`).
pub fn blocker(
    blocked: Option<String>,
    ffmpeg: bool,
    any: bool,
    demo_ready: bool,
) -> Option<String> {
    if !demo_ready {
        Some("Open a demo first".into())
    } else if !any {
        Some("Select a camera path or a shot first".into())
    } else if !ffmpeg {
        Some(crate::record::TEST_NEEDS_FFMPEG.into())
    } else {
        blocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::{CameraKey, CameraPath, PovShot, QEulerAngles};
    use sightline_hlae::render::{RenderReport, ShotResult};

    fn shot(start: f64, end: f64) -> PovShot {
        PovShot::new(
            "Shot",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick(start),
            Tick(end),
        )
    }

    fn path() -> CameraPath {
        let mut p = CameraPath::new("Path");
        for t in [100.0, 300.0] {
            p.insert(CameraKey::from_euler(
                Tick(t),
                [t, 0.0, 64.0],
                QEulerAngles::new(0.0, 0.0, 0.0),
                90.0,
            ));
        }
        p
    }

    fn frozen(kind: &ShotKind, window: (f64, f64)) -> Frozen {
        Frozen {
            kind: strip(kind),
            window: (Tick(window.0), Tick(window.1)),
            size: (1920, 1080),
            look: VisualSettings::default(),
            demo: PathBuf::from("a.dem"),
            fps: 60.0,
        }
    }

    fn take(kind: &ShotKind, window: (f64, f64), ok: bool) -> TestTake {
        let clip = Clip {
            frames: vec![PathBuf::from("00000.png")],
            fps: 30.0,
            error: (!ok).then(|| "failed".into()),
            warning: None,
        };
        TestTake {
            name: kind.name().to_owned(),
            frozen: frozen(kind, window),
            look: clip.clone(),
            plain: clip,
        }
    }

    fn test(takes: Vec<TestTake>) -> Test {
        Test {
            label: "t".into(),
            ended: Instant::now(),
            takes,
            error: None,
        }
    }

    #[test]
    fn frames_loop_at_the_clip_rate() {
        assert_eq!(frame_at(0.0, 30.0, 60), 0);
        assert_eq!(frame_at(0.5, 30.0, 60), 15);
        assert_eq!(frame_at(2.0, 30.0, 60), 0);
        assert_eq!(frame_at(2.1, 30.0, 60), 3);
        assert_eq!(frame_at(1.0, 0.0, 60), 0);
        assert_eq!(frame_at(1.0, 30.0, 0), 0);
        assert_eq!(frame_at(f64::NAN, 30.0, 10), 0);
    }

    #[test]
    fn strip_keeps_only_what_places_the_camera() {
        let mut a = shot(10.0, 200.0);
        a.id = 4;
        a.name = "Mine".into();
        a.left_out = true;
        let mut b = shot(10.0, 200.0);
        b.id = 9;
        assert_eq!(strip(&ShotKind::Pov(a.clone())), strip(&ShotKind::Pov(b)));
        let mut moved = a.clone();
        moved.start = Tick(11.0);
        assert_ne!(strip(&ShotKind::Pov(a)), strip(&ShotKind::Pov(moved)));
    }

    #[test]
    fn previous_is_the_last_earlier_test_of_the_same_take_and_window() {
        let p = ShotKind::Path(path());
        let s = ShotKind::Pov(shot(10.0, 400.0));
        let mut tests = LookTests::default();
        tests.tests.push(test(vec![take(&p, (100.0, 228.0), true)]));
        tests.tests.push(test(vec![take(&s, (10.0, 138.0), true)]));
        tests.tests.push(test(vec![take(&p, (150.0, 278.0), true)]));
        tests
            .tests
            .push(test(vec![take(&p, (100.0, 228.0), false)]));
        tests.tests.push(test(vec![take(&p, (100.0, 228.0), true)]));
        // The newest matching earlier test with a usable look: test 0
        // (test 3 failed, test 2's window differs, test 1 is another shot).
        assert!(tests.previous(4, 0).is_some());
        assert!(tests.previous(0, 0).is_none());
        assert!(tests.previous(2, 0).is_none());
        assert!(tests.previous(1, 0).is_none());
        assert!(tests.previous(9, 0).is_none());
        // The same take and window of another demo is never its Previous.
        let mut other = test(vec![take(&p, (100.0, 228.0), true)]);
        other.takes[0].frozen.demo = PathBuf::from("b.dem");
        tests.tests.push(other);
        assert!(tests.previous(5, 0).is_none());
        // Nor one recorded at another frame rate (its frames are other
        // moments): Previous isn't offered.
        let mut faster = test(vec![take(&p, (100.0, 228.0), true)]);
        faster.takes[0].frozen.fps = 120.0;
        tests.tests.push(faster);
        assert!(tests.previous(6, 0).is_none());
        assert!(tests.previous(4, 0).is_some(), "same rate still matches");
    }

    #[test]
    fn a_takes_rate_is_its_shots_own_else_the_renders() {
        let settings = RenderSettings {
            fps: 60.0,
            ..RenderSettings::default()
        };
        let mut fast = shot(10.0, 400.0);
        fast.fps = Some(240.0);
        assert_eq!(take_fps(&ShotKind::Pov(fast), &settings), 240.0);
        assert_eq!(take_fps(&ShotKind::Pov(shot(10.0, 400.0)), &settings), 60.0);
        assert_eq!(take_fps(&ShotKind::Path(path()), &settings), 60.0);
    }

    #[test]
    fn since_tells_a_changed_look_from_a_changed_shot() {
        let mut doc = Document::default();
        doc.paths.push(path());
        let k = ShotKind::Path(doc.paths[0].clone());
        let f = frozen(&k, (100.0, 228.0));
        assert_eq!(since(&doc, &f), Since::Same);
        doc.render.visuals.settings.hud = sightline_core::visuals::HudMode::KillFeed;
        assert_eq!(since(&doc, &f), Since::LookChanged);
        doc.paths[0].name = "Renamed".into();
        assert_eq!(since(&doc, &f), Since::LookChanged);
        assert_eq!(find(&doc, &f), Some(crate::project::Item::Path(0)));
        doc.paths.clear();
        assert_eq!(since(&doc, &f), Since::ShotChanged);
        assert_eq!(find(&doc, &f), None);
    }

    #[test]
    fn show_on_counts_as_a_changed_look_only_where_it_changes_one() {
        use sightline_core::visuals::{HudMode, ShowOn, Visuals};
        let mut doc = Document::default();
        doc.paths.push(path());
        doc.shots.push(shot(10.0, 400.0));
        let feed = |k: ShotKind, window| {
            let mut f = frozen(&k, window);
            f.look.hud = HudMode::KillFeed;
            f
        };
        let on_path = feed(ShotKind::Path(doc.paths[0].clone()), (100.0, 228.0));
        let on_shot = feed(ShotKind::Pov(doc.shots[0].clone()), (10.0, 138.0));
        doc.render.visuals.settings.hud = HudMode::KillFeed;
        assert_eq!(since(&doc, &on_path), Since::Same);
        // Paths off: the path's look changed, the POV shot's didn't.
        doc.render.visuals.show_on = ShowOn::NEW_PROJECT;
        assert_eq!(since(&doc, &on_path), Since::LookChanged);
        assert_eq!(since(&doc, &on_shot), Since::Same);
        // With its own look the path doesn't follow the switch.
        doc.paths[0].visuals = Some(Visuals {
            settings: doc.render.visuals.settings.clone(),
            ..Visuals::default()
        });
        assert_eq!(since(&doc, &on_path), Since::Same);
    }

    #[test]
    fn a_take_whose_checks_failed_is_not_shown_as_passed() {
        let s = ShotKind::Pov(shot(10.0, 400.0));
        let mut t = test(vec![take(&s, (10.0, 138.0), true)]);
        assert!(t.passed());
        t.takes[0].look.warning = Some("depth of field: ReShade didn't load".into());
        assert!(!t.passed());
        let report = RenderReport {
            dof_error: Some("ReShade didn't load".into()),
            ..RenderReport::default()
        };
        let clip = Clip::of(
            &RenderState::Finished(Box::new(report)),
            Path::new("missing"),
            30.0,
        );
        assert!(clip.warning.is_some());
    }

    #[test]
    fn a_take_with_too_few_previews_fails_with_the_reason() {
        let dir = crate::test_dir::TestDir::new("look-test-short");
        let previews = dir.join(PREVIEW_DIR);
        std::fs::create_dir_all(&previews).unwrap();
        for i in 0..10 {
            std::fs::write(previews.join(format!("{i:05}.png")), b"png").unwrap();
        }
        let finished = |expected_frames| {
            RenderState::Finished(Box::new(RenderReport {
                fps: 60.0,
                expected_frames,
                ..RenderReport::default()
            }))
        };
        let short = Clip::of(&finished(124), &dir, 60.0);
        assert!(
            short
                .error
                .as_deref()
                .is_some_and(|e| e.contains("10 preview frames of the 124")),
            "{:?}",
            short.error
        );
        let whole = Clip::of(&finished(10), &dir, 60.0);
        assert_eq!(whole.error, None);
        assert_eq!(whole.frames.len(), 10);
        // A preview conversion that failed fails the take with its reason.
        let failed = Clip::of(
            &RenderState::Failed("Preview frames failed: FFmpeg exited 1".into()),
            &dir,
            60.0,
        );
        assert!(
            failed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("FFmpeg exited"))
        );
    }

    #[test]
    fn look_clicked_while_wiping_shows_the_look_alone() {
        // Look clicked with Wipe on: the look, no wipe.
        assert_eq!(
            wipe_and_view(View::Plain, true, View::Look, true),
            (View::Look, false)
        );
        // Wipe turned on over Look: compared with Plain.
        assert_eq!(
            wipe_and_view(View::Look, false, View::Look, true),
            (View::Plain, true)
        );
        assert_eq!(
            wipe_and_view(View::Plain, true, View::Previous, true),
            (View::Previous, true)
        );
    }

    #[test]
    fn a_test_at_start_ends_failed_when_the_demo_doesnt_load() {
        let failed = DemoStatus::Failed {
            path: PathBuf::from("x.dem"),
            error: "not a demo".into(),
        };
        assert_eq!(
            at_start_step(&failed, false),
            AtStart::Fail("The demo didn't load: not a demo".into())
        );
        assert_eq!(
            at_start_step(&DemoStatus::NoDemo, false),
            AtStart::Fail("No demo is open to test".into())
        );
        let loading = DemoStatus::Loading {
            path: PathBuf::from("x.dem"),
            started: Instant::now(),
            job: None,
        };
        assert_eq!(at_start_step(&loading, false), AtStart::Wait);
    }

    #[test]
    fn takes_pair_look_then_plain() {
        let s = ShotKind::Pov(shot(10.0, 400.0));
        let plain = sightline_hlae::look_test::plain(&s);
        let finished = |fps| {
            RenderState::Finished(Box::new(RenderReport {
                fps,
                ..RenderReport::default()
            }))
        };
        let report = BatchReport {
            shots: vec![
                ShotResult {
                    name: "a".into(),
                    dir: PathBuf::from("missing-a"),
                    state: finished(60.0),
                },
                ShotResult {
                    name: "b".into(),
                    dir: PathBuf::from("missing-b"),
                    state: RenderState::Failed("no frames".into()),
                },
            ],
            ..BatchReport::default()
        };
        let w = Some((Tick(10.0), Tick(138.0)));
        let settings = RenderSettings::default();
        let out = pair_takes(
            Path::new("a.dem"),
            &[s.clone(), plain],
            &[w, w],
            &settings,
            &report,
            30.0,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Shot");
        assert_eq!(out[0].look.fps, 60.0);
        // No preview folder: the look says so; the plain one has CS2's reason.
        assert!(
            out[0]
                .look
                .error
                .as_deref()
                .is_some_and(|e| e.contains("No preview"))
        );
        assert_eq!(out[0].plain.error.as_deref(), Some("no frames"));
        assert_eq!(out[0].frozen.kind, strip(&s));
        assert_eq!(out[0].frozen.size, (settings.width, settings.height));
        // The shot's own rate, else the render's.
        assert_eq!(out[0].frozen.fps, take_fps(&s, &settings));
    }

    #[test]
    fn the_veil_leaves_the_render_column_open() {
        let screen = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1000.0, 800.0));
        let column = egui::Rect::from_min_max(egui::pos2(700.0, 40.0), egui::pos2(1000.0, 600.0));
        let pieces = veil_rects(screen, Some(column));
        assert_eq!(pieces.len(), 3);
        let area: f32 = pieces.iter().map(|r| r.area()).sum();
        assert_eq!(area, screen.area() - column.area());
        for p in &pieces {
            assert!(!p.intersects(column.shrink(0.5)));
        }
        assert_eq!(veil_rects(screen, None), vec![screen]);
    }

    #[test]
    fn blocker_says_why() {
        assert!(blocker(None, true, true, true).is_none());
        assert!(blocker(None, false, true, true).unwrap().contains("FFmpeg"));
        assert_eq!(
            blocker(Some("Short needs 1 more key".into()), true, true, true).as_deref(),
            Some("Short needs 1 more key")
        );
        assert!(blocker(None, true, false, true).is_some());
        assert!(blocker(None, true, true, false).is_some());
    }

    #[test]
    fn a_blocked_selection_names_its_own_lines_when_the_queue_doesnt_show_them() {
        use crate::ui::{CheckItem, Fix};
        use crate::widgets::Dot;
        let line = |dot, text: &str, fix| CheckItem {
            dot,
            text: text.into(),
            tip: None,
            fix,
        };
        let short = line(Dot::Error, "Short needs 1 more key", Some(Fix::ShowPath(0)));
        let selected = [short.clone()];
        // A green queue: the selection's own line, named.
        let green = [line(Dot::Ok, "1 path ready", None)];
        assert_eq!(
            blocked_reason(&selected, false, &green).as_deref(),
            Some("Short needs 1 more key")
        );
        // A queue showing other red lines: still named.
        let other = [line(Dot::Error, "Other needs 2 more keys", None)];
        assert_eq!(
            blocked_reason(&selected, false, &other).as_deref(),
            Some("Short needs 1 more key")
        );
        // The queue shows it already: point there.
        let shown = [short.clone(), other[0].clone()];
        assert_eq!(
            blocked_reason(&selected, false, &shown).as_deref(),
            Some(RED_LINES)
        );
        // Lines that don't matter to a test, and none at all: not blocked.
        let folder = [line(Dot::Error, "In CS2's folder", Some(Fix::ChooseFolder))];
        assert_eq!(blocked_reason(&folder, false, &green), None);
        assert_eq!(blocked_reason(&green, true, &green), None);
    }
}
