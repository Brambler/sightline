//! Test look (0.1.7, research §34): a short recording in CS2 of a shot with
//! its whole look, and a plain copy to compare against, made through the
//! same render path as a real render so the frames are what the render
//! makes (depth of field, the colour grade and a drawn crosshair included).
//!
//! A test records [`SECONDS`] of each take inside its range
//! ([`window`]), twice in one CS2 launch: with the take's look, then
//! [`plain`]. A camera path keeps its whole campath (cutting keys would
//! change HLAE's cubic), and only the recorded window moves
//! (`RenderJob::set_window`). A follow shot always starts at its own start,
//! because its aim is smoothed from there and a body mount needs the
//! player alive first (research §24, §30).
//!
//! After CS2 closes, each shot's TGAs are retouched like a render's, then
//! scaled down to [`PREVIEW_WIDTH`] PNGs for Sightline to play
//! ([`PreviewFrames`]), and the TGAs are deleted.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sightline_core::time::{Tick, TickRate};
use sightline_core::visuals::{VisualSettings, Visuals};

use crate::output::{RenderFormat, Sequence, frame_files_of};
use crate::render::{RenderJob, RenderSettings, ShotKind};

/// Seconds a test records of each take.
pub const SECONDS: f64 = 2.0;

/// Width of the frames Sightline plays back (never wider than recorded).
pub const PREVIEW_WIDTH: u32 = 960;

/// The folder under a shot folder that holds its preview PNGs.
pub const PREVIEW_DIR: &str = "preview";

/// FFmpeg's log for the preview frames, in the shot folder.
pub const PREVIEW_LOG: &str = "ffmpeg-preview.log";

/// What a plain copy's name ends with.
pub const PLAIN_SUFFIX: &str = " (plain)";

/// The part of `kind` a test records: [`SECONDS`] from the playhead when it
/// is inside the take, else from the take's start; moved back to fit
/// before the take's end; the whole take when it is shorter. A follow shot
/// always starts at its own start. Whole ticks. `None` for a path without
/// keys.
pub fn window(kind: &ShotKind, playhead: Tick, rate: TickRate) -> Option<(Tick, Tick)> {
    let (lo, hi) = match kind {
        ShotKind::Path(p) => p.tick_range()?,
        ShotKind::Pov(s) => (s.start, s.end),
    };
    let (lo, hi) = (lo.0.round(), hi.0.round());
    if !(lo.is_finite() && hi.is_finite()) || hi < lo {
        return None;
    }
    let len = rate.ticks_in(SECONDS).round().max(1.0);
    let follow = matches!(kind, ShotKind::Pov(s) if s.is_follow());
    let at = playhead.0.round();
    let mut start = if !follow && at >= lo && at < hi {
        at
    } else {
        lo
    };
    if start + len > hi {
        start = (hi - len).max(lo);
    }
    if follow {
        start = lo;
    }
    Some((Tick(start), Tick((start + len).min(hi))))
}

/// `kind` with Sightline's default look instead of its own: no depth of
/// field, no colour grade, the game's crosshair. Named "<name> (plain)".
pub fn plain(kind: &ShotKind) -> ShotKind {
    let look = Some(Visuals {
        preset: None,
        settings: VisualSettings::default(),
    });
    let mut k = kind.clone();
    match &mut k {
        ShotKind::Path(p) => {
            p.name.push_str(PLAIN_SUFFIX);
            p.visuals = look;
        }
        ShotKind::Pov(s) => {
            s.name.push_str(PLAIN_SUFFIX);
            s.visuals = look;
        }
    }
    k
}

/// `kind` for a test: no sound.
pub fn silent(kind: &ShotKind) -> ShotKind {
    let mut k = kind.clone();
    if let ShotKind::Pov(s) = &mut k {
        s.audio = Some(false);
    }
    k
}

/// The takes a test records, in order: each of `kinds` with its look, then
/// plain, over its [`window`]. Kinds without a window are left out.
pub fn takes(kinds: &[ShotKind], playhead: Tick, rate: TickRate) -> Vec<(ShotKind, (Tick, Tick))> {
    let mut out = Vec::new();
    for k in kinds {
        let Some(w) = window(k, playhead, rate) else {
            continue;
        };
        let look = silent(k);
        let bare = plain(&look);
        out.push((look, w));
        out.push((bare, w));
    }
    out
}

/// The render settings a test records with: the render's own size, frame
/// rate, configs, commands and look, as a TGA sequence (so the colour grade
/// and a drawn crosshair go on as in a render), without sound, PNGs or a
/// video, and CS2 quitting when done.
pub fn settings(render: &RenderSettings) -> RenderSettings {
    let mut s = render.clone();
    RenderFormat::Tga.apply(&mut s);
    s.frames_video = None;
    s.delete_frames = false;
    s.keep_tga = false;
    s.path_audio = false;
    s.quit_after = true;
    s.output_dir = None;
    s
}

/// About how many bytes the TGAs of a prepared look test's `takes` take
/// before they are turned into previews: each take's own frames (at its own
/// frame rate, which a POV shot may set; lead-in included, plus
/// [`SLACK_FRAMES`]) at 3 bytes a pixel of the launch's size. A take with a
/// colour grade or a drawn crosshair is retouched into a scratch copy of its
/// frames beside them (`ffmpeg::Retouch`, `retouch.tmp`), one take at a
/// time after CS2 closes, so the largest such take is counted once more.
pub fn tga_bytes(settings: &RenderSettings, takes: &[RenderJob]) -> u64 {
    let pixel_bytes = u64::from(settings.width) * u64::from(settings.height) * 3;
    let bytes =
        |t: &RenderJob| (t.expected_frames() as u64 + SLACK_FRAMES).saturating_mul(pixel_bytes);
    let recorded = takes.iter().map(bytes).fold(0u64, u64::saturating_add);
    let scratch = takes
        .iter()
        .filter(|t| t.retouches())
        .map(bytes)
        .max()
        .unwrap_or(0);
    recorded.saturating_add(scratch)
}

/// Frames a take's count may differ from [`RenderJob::expected_frames`] by
/// (rounding at either end): the estimate counts them extra, and a take
/// with fewer previews than its expected frames less these is short
/// ([`preview_shortfall`]).
pub const SLACK_FRAMES: u64 = 2;

/// Why a take's previews fall short: fewer than its expected frames (lead-in
/// included, as the receipt check counts them) less [`SLACK_FRAMES`].
pub fn preview_shortfall(previews: usize, expected: usize) -> Option<String> {
    (previews as u64 + SLACK_FRAMES < expected as u64)
        .then(|| format!("Only {previews} preview frames of the {expected} expected"))
}

/// Turns a shot's recorded frames into its preview PNGs (`preview\`,
/// numbered from 0) at [`PREVIEW_WIDTH`], then deletes the recorded frames.
pub struct PreviewFrames {
    pub ffmpeg: PathBuf,
    /// The recorded (and retouched) frames.
    pub frames: Sequence,
    /// The shot folder; the PNGs go in its [`PREVIEW_DIR`].
    pub shot_dir: PathBuf,
}

impl PreviewFrames {
    pub fn out_dir(&self) -> PathBuf {
        self.shot_dir.join(PREVIEW_DIR)
    }

    /// FFmpeg's arguments: the frames in order, scaled to at most
    /// [`PREVIEW_WIDTH`] wide (even height, aspect kept), one PNG per frame.
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-start_number", "0", "-i"]
            .into_iter()
            .map(OsString::from)
            .collect();
        a.push(
            self.frames
                .dir
                .join(format!("%05d.{}", self.frames.ext))
                .into_os_string(),
        );
        let scale = format!("scale='min({PREVIEW_WIDTH},iw)':-2:flags=bicubic");
        a.extend(
            [
                "-vf",
                scale.as_str(),
                "-fps_mode",
                "passthrough",
                "-c:v",
                "png",
                "-compression_level",
                "1",
                "-start_number",
                "0",
            ]
            .map(OsString::from),
        );
        a.push(self.out_dir().join("%05d.png").into_os_string());
        a
    }

    /// Writes the previews and deletes the recorded frames once there is a
    /// preview for each. Returns how many previews there are.
    pub fn run(&self) -> Result<usize> {
        let out = self.out_dir();
        std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
        if !frame_files_of(&out, "png").is_empty() {
            bail!("{} already has preview frames", out.display());
        }
        crate::ffmpeg::run_logged(&self.ffmpeg, self.args(), &self.shot_dir.join(PREVIEW_LOG))?;
        let made = frame_files_of(&out, "png").len();
        if made == 0 || made != self.frames.frames {
            bail!(
                "FFmpeg wrote {made} preview frames for {} recorded frames",
                self.frames.frames
            );
        }
        crate::ffmpeg::delete_frames(&self.frames.dir, &self.frames.ext)?;
        Ok(made)
    }
}

/// The preview PNGs of a shot folder, in order.
pub fn preview_frames(shot_dir: &Path) -> Vec<PathBuf> {
    frame_files_of(&shot_dir.join(PREVIEW_DIR), "png")
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::path::{CameraKey, CameraPath};
    use sightline_core::pov::{FollowCamera, PovShot};
    use sightline_core::quat::QEulerAngles;

    const RATE: TickRate = TickRate::CS2_DEMO;

    fn pov(start: f64, end: f64) -> ShotKind {
        ShotKind::Pov(PovShot::new(
            "Shot",
            sightline_core::pov::STEAMID64_BASE + 22,
            Tick(start),
            Tick(end),
        ))
    }

    #[test]
    fn the_window_starts_at_the_playhead_inside_the_take() {
        // 64 Hz: 2 s is 128 ticks.
        assert_eq!(
            window(&pov(1000.0, 2000.0), Tick(1200.4), RATE),
            Some((Tick(1200.0), Tick(1328.0)))
        );
        // Outside the take: from its start.
        assert_eq!(
            window(&pov(1000.0, 2000.0), Tick(50.0), RATE),
            Some((Tick(1000.0), Tick(1128.0)))
        );
        assert_eq!(
            window(&pov(1000.0, 2000.0), Tick(2000.0), RATE),
            Some((Tick(1000.0), Tick(1128.0)))
        );
        // Near the end: moved back to fit.
        assert_eq!(
            window(&pov(1000.0, 2000.0), Tick(1950.0), RATE),
            Some((Tick(1872.0), Tick(2000.0)))
        );
        // A short take: all of it.
        assert_eq!(
            window(&pov(1000.0, 1050.0), Tick(1020.0), RATE),
            Some((Tick(1000.0), Tick(1050.0)))
        );
    }

    #[test]
    fn a_follow_shot_is_tested_from_its_start() {
        let ShotKind::Pov(mut s) = pov(1000.0, 2000.0) else {
            unreachable!()
        };
        s.follow = Some(FollowCamera::default());
        assert_eq!(
            window(&ShotKind::Pov(s), Tick(1500.0), RATE),
            Some((Tick(1000.0), Tick(1128.0)))
        );
    }

    #[test]
    fn a_path_window_lies_inside_its_keys() {
        let mut p = CameraPath::new("Path");
        for t in [500.0, 900.0] {
            p.insert(CameraKey::from_euler(
                Tick(t),
                [0.0, 0.0, 64.0],
                QEulerAngles::new(0.0, 0.0, 0.0),
                90.0,
            ));
        }
        let path = ShotKind::Path(p);
        assert_eq!(
            window(&path, Tick(600.0), RATE),
            Some((Tick(600.0), Tick(728.0)))
        );
        let empty = ShotKind::Path(CameraPath::new("Empty"));
        assert_eq!(window(&empty, Tick(600.0), RATE), None);
    }

    #[test]
    fn each_take_is_recorded_with_its_look_then_plain() {
        let ShotKind::Pov(mut s) = pov(1000.0, 2000.0) else {
            unreachable!()
        };
        let mut v = VisualSettings::default();
        v.dof.on = true;
        s.visuals = Some(Visuals {
            preset: None,
            settings: v,
        });
        let t = takes(&[ShotKind::Pov(s), pov(3000.0, 3100.0)], Tick(1100.0), RATE);
        let names: Vec<&str> = t.iter().map(|(k, _)| k.name()).collect();
        assert_eq!(names, ["Shot", "Shot (plain)", "Shot", "Shot (plain)"]);
        let ShotKind::Pov(look) = &t[0].0 else {
            unreachable!()
        };
        assert!(look.visuals.as_ref().unwrap().settings.dof.on);
        assert_eq!(look.audio, Some(false));
        let ShotKind::Pov(plain) = &t[1].0 else {
            unreachable!()
        };
        assert_eq!(
            plain.visuals.as_ref().unwrap().settings,
            VisualSettings::default()
        );
        assert_eq!(plain.audio, Some(false));
        assert_eq!(t[0].1, t[1].1);
        assert_eq!(t[2].1, (Tick(3000.0), Tick(3100.0)));
    }

    #[test]
    fn a_test_records_a_tga_sequence_without_sound() {
        let r = RenderSettings {
            frames_video: Some(crate::output::FramesVideo::Mp4),
            path_audio: true,
            quit_after: false,
            width: 2560,
            height: 1440,
            ..RenderSettings::default()
        };
        let s = settings(&r);
        assert_eq!(RenderFormat::of(&s), RenderFormat::Tga);
        assert_eq!(s.frames_video, None);
        assert!(!s.path_audio && s.quit_after);
        assert_eq!((s.width, s.height, s.fps), (2560, 1440, r.fps));
        assert_eq!(s.visuals, r.visuals);
    }

    #[test]
    fn a_take_with_too_few_previews_is_short() {
        assert_eq!(preview_shortfall(124, 124), None);
        assert_eq!(preview_shortfall(122, 124), None, "within the slack");
        let short = preview_shortfall(121, 124).unwrap();
        assert!(short.contains("121") && short.contains("124"), "{short}");
        assert!(preview_shortfall(0, 124).is_some());
    }

    #[test]
    fn previews_are_scaled_pngs_numbered_from_zero() {
        let p = PreviewFrames {
            ffmpeg: PathBuf::from("ffmpeg.exe"),
            frames: Sequence {
                dir: PathBuf::from(r"C:\t\01-Shot\take\take0000"),
                frames: 64,
                ext: "tga".into(),
            },
            shot_dir: PathBuf::from(r"C:\t\01-Shot"),
        };
        let a: Vec<String> = p
            .args()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(a[5], r"C:\t\01-Shot\take\take0000\%05d.tga");
        assert!(a.contains(&"scale='min(960,iw)':-2:flags=bicubic".to_string()));
        assert_eq!(a.last().unwrap(), r"C:\t\01-Shot\preview\%05d.png");
    }

    /// Runs the preview step with a real FFmpeg on a copy of a recorded
    /// take (`SIGHTLINE_TEST_FFMPEG`, `SIGHTLINE_TEST_TAKE`: a `take0000`
    /// folder of TGAs; it is copied, never changed).
    #[test]
    #[ignore = "needs FFmpeg and a recorded take"]
    fn real_ffmpeg_makes_previews_and_removes_the_tgas() {
        let ffmpeg = PathBuf::from(std::env::var("SIGHTLINE_TEST_FFMPEG").unwrap());
        let take = PathBuf::from(std::env::var("SIGHTLINE_TEST_TAKE").unwrap());
        let dir = crate::test_dir::TestDir::new("look-test-ffmpeg");
        let copy = dir.join("take").join("take0000");
        std::fs::create_dir_all(&copy).unwrap();
        for e in std::fs::read_dir(&take).unwrap().flatten() {
            if e.path().extension().is_some_and(|x| x == "tga") {
                std::fs::copy(e.path(), copy.join(e.file_name())).unwrap();
            }
        }
        let frames = Sequence::find(&copy).unwrap();
        let n = frames.frames;
        let run = PreviewFrames {
            ffmpeg,
            frames,
            shot_dir: dir.to_path_buf(),
        };
        assert_eq!(run.run().unwrap(), n);
        let pngs = frame_files_of(&run.out_dir(), "png");
        assert_eq!(pngs.len(), n);
        assert!(pngs[0].ends_with("00000.png"));
        assert!(frame_files_of(&copy, "tga").is_empty());
        println!("{n} previews in {}", run.out_dir().display());
    }
}
