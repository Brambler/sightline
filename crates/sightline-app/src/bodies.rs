//! Captured bodies: a follow camera that stays on a dead player's ragdoll
//! (research §30).
//!
//! The demo holds no ragdoll, so a body is captured in CS2: "Capture body
//! in CS2" in a follow shot's card plays that death through HLAE and logs
//! the dead pawn's attachments ([`sightline_hlae::body`]). The tracks are
//! cached per demo beside the timeline ([`sightline_demo::ragdoll`]),
//! loaded when a demo opens, drawn as a rough body (head, back, hand, hip)
//! while the playhead is on them, and ridden by a follow shot's preview
//! after the death ([`editor::shot_pose_with`]). The render script follows the
//! real body in CS2, which lands within about 12 u of a capture (§30.3).
//!
//! [`DemoBodies`] is shared with the egui code through egui temp data
//! ([`share`]/[`shown`]), as the sky list is.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail};
use bevy::prelude::{
    Alpha, App, Gizmos, IntoScheduleConfigs, Isometry3d, Plugin, Res, ResMut, Resource, Update,
    resource_exists, resource_exists_and_changed,
};
use bevy_egui::egui;
use sightline_core::Tick;
use sightline_demo::default_cache_dir;
use sightline_demo::ragdoll::{
    self, ATTACHMENTS, BACK, Bodies, BodyFrame, BodyTrack, HAND, HEAD, HIP, Points,
};
use sightline_hlae::body::{BodyJob, CapturedBody, LEAD_TICKS, end_reason, run_capture};
use sightline_hlae::launch::{InstallPaths, Installs};

use crate::demo::{AppConfig, DemoStatus, DemoTimeline};
use crate::editor;
use crate::playback::Playback;
use crate::scene::{SceneView, world_pos};
use crate::theme;

const DATA_ID: &str = "sightline-bodies";

/// What the app knows about captured bodies for the open demo.
#[derive(Default)]
pub struct BodyState {
    pub bodies: Bodies,
    /// The open demo and the cache folder its bodies live in.
    demo: Option<(PathBuf, PathBuf)>,
    /// A capture asked for by the UI: (player, death tick).
    request: Option<(u16, i32)>,
    /// The death being captured.
    pub capturing: Option<(u16, i32)>,
    /// What the last capture did.
    pub notice: Option<String>,
    /// The last capture was refused because HLAE is older than
    /// `update::MIN_VERSION`: the body card offers "Update HLAE".
    pub hlae_too_old: bool,
}

/// Shared between the systems and the egui code.
#[derive(Resource, Clone, Default)]
pub struct DemoBodies(Arc<Mutex<BodyState>>);

impl DemoBodies {
    pub fn lock(&self) -> MutexGuard<'_, BodyState> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Ask for the body of `player` after the death at `death` to be
    /// captured. Refused (false) while another capture runs.
    pub fn request(&self, player: u16, death: i32) -> bool {
        let mut s = self.lock();
        if s.capturing.is_some() || s.request.is_some() {
            return false;
        }
        s.request = Some((player, death));
        s.notice = None;
        s.hlae_too_old = false;
        true
    }
}

/// Hands the bodies to the egui code for this pass.
pub fn share(ctx: &egui::Context, bodies: &DemoBodies) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(DATA_ID), bodies.clone()));
}

/// The bodies as the egui code last saw them.
pub fn shown(ctx: &egui::Context) -> DemoBodies {
    ctx.data(|d| d.get_temp(egui::Id::new(DATA_ID)))
        .unwrap_or_default()
}

type CaptureResult = Result<Vec<Result<CapturedBody>>>;

/// A running capture: what it captures, for which demo, and its thread.
struct Running {
    player: u16,
    death: i32,
    rate: f64,
    /// The demo and cache folder it was started for: the body is saved
    /// there even if another demo is open by the time it finishes.
    demo: PathBuf,
    cache: PathBuf,
    thread: JoinHandle<CaptureResult>,
}

/// The capture thread, if one runs.
#[derive(Resource, Default)]
pub struct CaptureJob(Option<Running>);

impl CaptureJob {
    /// A capture is running: CS2 is open, or its settings aren't back yet.
    pub fn running(&self) -> bool {
        self.0.is_some()
    }
}

pub struct BodiesPlugin;

impl Plugin for BodiesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DemoBodies>()
            .init_resource::<CaptureJob>()
            .add_systems(
                Update,
                (
                    load_bodies.run_if(resource_exists_and_changed::<DemoTimeline>),
                    start_capture.run_if(resource_exists::<DemoTimeline>),
                    finish_capture,
                    draw_bodies.run_if(resource_exists::<DemoTimeline>),
                ),
            );
    }
}

fn cache_dir(cfg: &AppConfig) -> Option<PathBuf> {
    cfg.0.cache_dir.clone().or_else(default_cache_dir)
}

/// A demo just loaded: read its captured bodies.
fn load_bodies(status: Res<DemoStatus>, cfg: Res<AppConfig>, bodies: Res<DemoBodies>) {
    let mut s = bodies.lock();
    s.bodies = Bodies::default();
    s.demo = None;
    s.notice = None;
    s.hlae_too_old = false;
    let (DemoStatus::Ready { path, .. }, Some(dir)) = (&*status, cache_dir(&cfg)) else {
        return;
    };
    match ragdoll::load(&dir, path) {
        Ok(b) => s.bodies = b,
        Err(e) => bevy::log::warn!("captured bodies not read: {e:#}"),
    }
    s.demo = Some((path.clone(), dir));
}

/// Start a capture the UI asked for, on its own thread.
fn start_capture(
    demo: Res<DemoTimeline>,
    status: Res<DemoStatus>,
    cfg: Res<AppConfig>,
    bodies: Res<DemoBodies>,
    recorder: Res<crate::record::Recorder>,
    preview: Res<crate::preview::Preview>,
    mut job: ResMut<CaptureJob>,
) {
    let mut s = bodies.lock();
    let Some((player, death)) = s.request.take() else {
        return;
    };
    if job.0.is_some() {
        return;
    }
    if let Some(why) = status.recording_refusal() {
        s.notice = Some(why.into());
        return;
    }
    // One CS2 at a time, and one settings guard: a render owns the game
    // until it has put the settings back.
    if recorder.busy() {
        s.notice = Some("A render is running; capture the body once it has finished".into());
        return;
    }
    if preview.alive() {
        s.notice = Some("Close the Play in CS2 window first".into());
        return;
    }
    if crate::preview::recovering() {
        s.notice = Some(
            "Sightline is putting back CS2's settings from an earlier session; \
             try again in a moment"
                .into(),
        );
        return;
    }
    let tl = &demo.0;
    let made = (|| -> Result<(PathBuf, PathBuf, BodyJob)> {
        let (path, cache) = s.demo.clone().context("no demo is open")?;
        let steamid = tl
            .players
            .get(usize::from(player))
            .and_then(|p| p.steamid)
            .context("bots have no SteamID, so their bodies can't be captured")?;
        Ok((
            path,
            cache,
            BodyJob {
                steamid,
                death_tick: death,
                from_tick: (death - LEAD_TICKS).max(0),
                until_tick: editor::body_end(tl, death),
            },
        ))
    })();
    let (path, cache, body_job) = match made {
        Ok(m) => m,
        Err(e) => {
            s.notice = Some(format!("{e:#}"));
            return;
        }
    };
    let installs = cfg.0.installs.clone();
    let rate = tl.tick_rate().hz();
    s.capturing = Some((player, death));
    let demo = path.clone();
    job.0 = Some(Running {
        player,
        death,
        rate,
        demo,
        cache,
        thread: std::thread::spawn(move || capture(&installs, &path, rate, &body_job)),
    });
}

fn capture(
    installs: &InstallPaths,
    demo: &std::path::Path,
    rate: f64,
    job: &BodyJob,
) -> CaptureResult {
    let installs = Installs::locate(installs)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = sightline_hlae::body::capture_dir(&std::env::temp_dir().join("Sightline"), stamp);
    // Before the capture's own, so what it did with an earlier copy is told.
    let pending = sightline_hlae::guard::default_pending_dir();
    crate::preview::note_recovery(sightline_hlae::guard::recover_before_launch(&pending)?);
    let out = run_capture(
        &installs,
        demo,
        rate,
        &ATTACHMENTS,
        std::slice::from_ref(job),
        &dir,
        &pending,
    );
    if out.is_err() {
        crate::preview::put_back_when_closed();
    }
    // The folder's script names the player's SteamID; nothing is kept.
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// The capture thread finished: keep the body and save the cache.
fn finish_capture(bodies: Res<DemoBodies>, mut job: ResMut<CaptureJob>) {
    if !job.0.as_ref().is_some_and(|j| j.thread.is_finished()) {
        return;
    }
    let Some(run) = job.0.take() else {
        return;
    };
    let result = run
        .thread
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the capture thread failed")));
    let mut s = bodies.lock();
    s.capturing = None;
    let (player, death, rate) = (run.player, run.death, run.rate);
    let track = result
        .and_then(|mut v| v.pop().context("no result")?)
        .and_then(|c| track_of(player, death, c));
    s.hlae_too_old = track
        .as_ref()
        .is_err_and(sightline_hlae::update::is_too_old);
    s.notice = Some(match track {
        Ok((track, why)) => {
            let secs = track
                .end_tick()
                .map_or(0.0, |e| (e - f64::from(death)).max(0.0));
            let shown = matches!(&s.demo, Some((d, c)) if *d == run.demo && *c == run.cache);
            let saved = if shown {
                s.bodies.insert(track);
                ragdoll::save(&run.cache, &run.demo, &s.bodies)
            } else {
                // Another demo is open now: the body goes into its own
                // demo's cache, and the shown bodies stay as they are.
                save_elsewhere(&run.cache, &run.demo, track)
            };
            let saved = saved
                .map_err(|e| format!(" (not saved: {e:#})"))
                .err()
                .unwrap_or_default();
            let other = if shown {
                ""
            } else {
                " It belongs to the demo that was open when it started"
            };
            format!(
                "Body captured: {:.1} s after the death, {why}{saved}.{other}",
                secs / rate
            )
        }
        Err(e) => format!("Capture failed: {e:#}"),
    });
}

/// Add `track` to `demo`'s cached bodies in `cache`.
fn save_elsewhere(cache: &std::path::Path, demo: &std::path::Path, track: BodyTrack) -> Result<()> {
    let mut bodies = ragdoll::load(cache, demo)?;
    bodies.insert(track);
    ragdoll::save(cache, demo, &bodies)
}

/// A capture's logs as a cached track.
fn track_of(player: u16, death: i32, c: CapturedBody) -> Result<(BodyTrack, &'static str)> {
    let eye = c
        .eye
        .context("the player wasn't seen alive before the death")?;
    if c.frames.is_empty() {
        bail!("no frame of the body was logged ({})", end_reason(&c.end));
    }
    let f32s = |p: [f64; 3]| p.map(|v| v as f32);
    let pts = |v: &[Option<[f64; 3]>]| -> Points {
        std::array::from_fn(|k| v.get(k).copied().flatten().map(f32s))
    };
    Ok((
        BodyTrack {
            player,
            death_tick: death,
            eye: f32s(eye),
            alive: pts(&c.alive),
            frames: c
                .frames
                .iter()
                .map(|(tick, p)| BodyFrame {
                    tick: *tick,
                    points: pts(p),
                })
                .collect(),
        },
        end_reason(&c.end),
    ))
}

/// The bones of the rough body: pairs of [`ATTACHMENTS`] joined by a line.
const LINKS: [(usize, usize); 3] = [(HEAD, BACK), (BACK, HIP), (BACK, HAND)];

/// Each captured body the playhead is on: a dimmed stick figure in the
/// team's colour, from the head to the back, hip and hand.
fn draw_bodies(
    demo: Res<DemoTimeline>,
    playback: Res<Playback>,
    view: Res<SceneView>,
    bodies: Res<DemoBodies>,
    mut gizmos: Gizmos,
) {
    if !view.dead_players {
        return;
    }
    let tl = &demo.0;
    let tick = playback.tick.0;
    let s = bodies.lock();
    for t in &s.bodies.tracks {
        let (Some(a), Some(b)) = (t.start_tick(), t.end_tick()) else {
            continue;
        };
        if tick < a || tick > b {
            continue;
        }
        let team = tl
            .death_of(t.player, t.death_tick, Tick::new(f64::from(t.death_tick)))
            .map(|d| d.team)
            .unwrap_or_default();
        let colour = theme::team_arrow(team).with_alpha(0.8);
        let p = t.points(tick);
        for (i, j) in LINKS {
            if let (Some(x), Some(y)) = (p[i], p[j]) {
                gizmos.line(world_pos(x), world_pos(y), colour);
            }
        }
        if let Some(h) = p[HEAD] {
            let r = sightline_core::coords::source_len_to_world(5.0) as f32;
            gizmos.sphere(Isometry3d::from_translation(world_pos(h)), r, colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn captured() -> CapturedBody {
        CapturedBody {
            eye: Some([0.0, 0.0, 64.0]),
            alive: vec![Some([0.0, 0.0, 60.0]); 8],
            frames: vec![
                (1000.0, vec![Some([1.0, 2.0, 3.0]); 8]),
                (1001.0, vec![None; 8]),
            ],
            end: "time".into(),
        }
    }

    #[test]
    fn a_capture_becomes_a_track() {
        let (t, why) = track_of(2, 1000, captured()).unwrap();
        assert_eq!(why, "captured to the end");
        assert_eq!((t.player, t.death_tick), (2, 1000));
        assert_eq!(t.eye, [0.0, 0.0, 64.0]);
        assert_eq!(t.alive[HEAD], Some([0.0, 0.0, 60.0]));
        assert_eq!(t.frames.len(), 2);
        assert_eq!(t.frames[1].points[BACK], None);
        assert_eq!(t.mount(HEAD, 1000.0), Some([1.0, 2.0, 7.0]));
    }

    #[test]
    fn a_capture_without_the_living_player_or_frames_is_refused() {
        let mut c = captured();
        c.eye = None;
        assert!(track_of(0, 1000, c).is_err());
        let mut c = captured();
        c.frames.clear();
        c.end = "lost".into();
        let e = track_of(0, 1000, c).unwrap_err().to_string();
        assert!(e.contains("the body was lost"), "{e}");
    }

    #[test]
    fn a_body_for_another_demo_goes_into_that_demos_cache() {
        let dir = crate::test_dir::TestDir::new("bodies-elsewhere");
        let demo = dir.join("a.dem");
        std::fs::write(&demo, b"demo").unwrap();
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let (t1, _) = track_of(2, 1000, captured()).unwrap();
        let (t2, _) = track_of(3, 2000, captured()).unwrap();
        save_elsewhere(&cache, &demo, t1).unwrap();
        save_elsewhere(&cache, &demo, t2).unwrap();
        let b = ragdoll::load(&cache, &demo).unwrap();
        assert!(b.find(2, 1000).is_some() && b.find(3, 2000).is_some());
    }

    #[test]
    fn one_capture_at_a_time() {
        let b = DemoBodies::default();
        assert!(b.request(1, 100));
        assert!(!b.request(2, 200));
        b.lock().request = None;
        b.lock().capturing = Some((1, 100));
        assert!(!b.request(2, 200));
    }
}
