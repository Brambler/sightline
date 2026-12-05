//! HLAE's FFmpeg: finding it the way HLAE does, grading the colour of and
//! drawing a crosshair on the frames, turning HLAE's TGA frames into PNG,
//! and turning an image sequence into a video, after CS2 closes
//! (docs/research.md §15, §23.12, §23.13).
//!
//! Sightline never downloads FFmpeg. It uses the one HLAE uses, which on a
//! normal install is the separate "HLAE FFMPEG" package that
//! `<HLAE>\ffmpeg\ffmpeg.ini` points to.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context as _, Result, bail};

use crate::launch::quiet;
use crate::output::{FramesVideo, RenderFormat, Sequence, frame_files_of};
use crate::render::RenderReport;
use sightline_core::ColourGrade;
use sightline_core::grade::{CUBE_SIZE, lut_extension};

/// FFmpeg's output from a frames-to-video run, in the take folder.
pub const LOG: &str = "ffmpeg.log";

/// FFmpeg's output from a TGA-to-PNG run, in the take folder.
pub const PNG_LOG: &str = "ffmpeg-png.log";

/// The `Path` value of section `[Ffmpeg]` in an `ffmpeg.ini`, matched as
/// `GetPrivateProfileString` does: section and key regardless of case,
/// spaces around the value trimmed, and one pair of surrounding quotes
/// removed.
pub fn ini_path(ini: &str) -> Option<String> {
    let mut in_section = false;
    for line in ini.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_section = name.trim().eq_ignore_ascii_case("ffmpeg");
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("path") {
            let v = value.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(v);
            return (!v.is_empty()).then(|| v.to_string());
        }
    }
    None
}

/// The FFmpeg HLAE in `hlae_dir` would use: `ffmpeg\ffmpeg.ini`'s path, else
/// `ffmpeg\bin\ffmpeg.exe`. `None` if that file doesn't exist.
pub fn find_ffmpeg(hlae_dir: &Path) -> Option<PathBuf> {
    let dir = hlae_dir.join("ffmpeg");
    let exe = fs::read_to_string(dir.join("ffmpeg.ini"))
        .ok()
        .and_then(|t| ini_path(t.trim_start_matches('\u{feff}')))
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("bin").join("ffmpeg.exe"));
    exe.is_file().then_some(exe)
}

/// HLAE's `{FRAMERATE}`: `std::to_wstring(double)`, six decimals.
pub fn framerate_arg(fps: f64) -> String {
    format!("{fps:.6}")
}

/// One frames-to-video run.
#[derive(Clone, Debug, PartialEq)]
pub struct FramesToVideo {
    pub ffmpeg: PathBuf,
    pub sequence: Sequence,
    pub fps: f64,
    pub kind: FramesVideo,
    /// The CRF of an MP4 (`RenderSettings::mp4_crf`).
    pub mp4_crf: u8,
    pub output: PathBuf,
}

impl FramesToVideo {
    /// The run for the image sequence in `take` (`take\takeNNNN`); the
    /// video goes in the same folder.
    pub fn for_take(
        ffmpeg: &Path,
        take: &Path,
        fps: f64,
        kind: FramesVideo,
        mp4_crf: u8,
    ) -> Result<Self> {
        let sequence =
            Sequence::find(take).with_context(|| format!("no frames in {}", take.display()))?;
        Ok(Self {
            ffmpeg: ffmpeg.to_path_buf(),
            sequence,
            fps,
            kind,
            mp4_crf,
            output: take.join(format!("video.{}", kind.ext())),
        })
    }

    /// FFmpeg's arguments (research §15).
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-n", "-framerate"]
            .into_iter()
            .map(OsString::from)
            .collect();
        a.push(framerate_arg(self.fps).into());
        a.extend(["-start_number", "0", "-i"].map(OsString::from));
        a.push(
            self.sequence
                .dir
                .join(format!("%05d.{}", self.sequence.ext))
                .into_os_string(),
        );
        a.extend(
            self.kind
                .encoder_args(self.mp4_crf)
                .iter()
                .map(OsString::from),
        );
        a.push(self.output.clone().into_os_string());
        a
    }

    /// Run FFmpeg, its output going to `ffmpeg.log` beside the video, and
    /// wait for it.
    pub fn run(&self) -> Result<PathBuf> {
        run_logged(&self.ffmpeg, self.args(), &self.output.with_file_name(LOG))?;
        if !self.output.is_file() {
            bail!("FFmpeg exited but wrote no {}", self.output.display());
        }
        Ok(self.output.clone())
    }
}

/// Run FFmpeg with `args`, its output going to `log_path`, and wait for it.
fn run_logged(ffmpeg: &Path, args: Vec<OsString>, log_path: &Path) -> Result<()> {
    run_logged_in(ffmpeg, args, log_path, None)
}

/// [`run_logged`] with FFmpeg's working folder set to `dir`.
fn run_logged_in(
    ffmpeg: &Path,
    args: Vec<OsString>,
    log_path: &Path,
    dir: Option<&Path>,
) -> Result<()> {
    let log =
        fs::File::create(log_path).with_context(|| format!("creating {}", log_path.display()))?;
    let err = log.try_clone().context("opening the FFmpeg log")?;
    let mut cmd = quiet(ffmpeg);
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    let status = cmd
        .args(args)
        .stdin(Stdio::null())
        .stdout(log)
        .stderr(err)
        .status()
        .with_context(|| format!("starting {}", ffmpeg.display()))?;
    if !status.success() {
        bail!(
            "FFmpeg failed (exit status {status}); see {}",
            log_path.display()
        );
    }
    Ok(())
}

/// zlib level for the PNGs (`-compression_level`, research §15). FFmpeg's
/// default (zlib's 6) took 2.2 times as long as 3 on 1080p frames, for files
/// 3-15% smaller on the synthetic frames measured (it depends on the
/// picture); PNG is lossless at any level.
pub const PNG_COMPRESSION_LEVEL: u8 = 3;

/// One TGA-to-PNG run: every `%05d.tga` in the take folder becomes a
/// `%05d.png` of the same number beside it (research §15).
#[derive(Clone, Debug, PartialEq)]
pub struct TgaToPng {
    pub ffmpeg: PathBuf,
    pub tga: Sequence,
}

impl TgaToPng {
    /// FFmpeg's arguments (research §15). The image2 demuxer and muxer
    /// both number from `-start_number` (the muxer's default is 1, so it is
    /// given), and `-fps_mode passthrough` writes one PNG per TGA whatever
    /// the timestamps say. `-n` is left out: for an image2 pattern FFmpeg
    /// only checks the literal `%05d.png`, so [`run`](Self::run) checks for
    /// existing PNGs itself.
    pub fn args(&self) -> Vec<OsString> {
        let dir = &self.tga.dir;
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-start_number", "0", "-i"]
            .into_iter()
            .map(OsString::from)
            .collect();
        a.push(dir.join(format!("%05d.{}", self.tga.ext)).into_os_string());
        a.extend(
            [
                "-fps_mode",
                "passthrough",
                "-c:v",
                "png",
                "-compression_level",
                PNG_COMPRESSION_LEVEL.to_string().as_str(),
                "-start_number",
                "0",
            ]
            .map(OsString::from),
        );
        a.push(dir.join("%05d.png").into_os_string());
        a
    }

    /// Convert, then check that there is a PNG for every TGA. Returns the
    /// PNG sequence. Refuses a folder that already has PNG frames, which
    /// FFmpeg would overwrite.
    pub fn run(&self) -> Result<Sequence> {
        let dir = &self.tga.dir;
        if !frame_files_of(dir, "png").is_empty() {
            bail!("{} already has PNG frames", dir.display());
        }
        run_logged(&self.ffmpeg, self.args(), &dir.join(PNG_LOG))?;
        let pngs = frame_files_of(dir, "png");
        let tgas = frame_files_of(dir, &self.tga.ext);
        let same = pngs.len() == tgas.len()
            && pngs
                .iter()
                .zip(&tgas)
                .all(|(p, t)| p.file_stem() == t.file_stem());
        if !same {
            bail!(
                "FFmpeg wrote {} PNGs for {} TGAs; the TGAs are kept",
                pngs.len(),
                tgas.len()
            );
        }
        Sequence::of(dir, "png").context("FFmpeg wrote no PNGs")
    }
}

/// After a checked render recorded for PNG: turn the shot's TGA frames into
/// PNGs and, unless `keep_tga`, delete the TGAs once every PNG is there.
/// The report's sequence becomes the PNGs. Does nothing when the shot has
/// no TGA sequence. The outcome goes into the report (`sequence`,
/// `png_error`, `tga_deleted`); on failure the TGAs stay.
pub fn convert_to_png(report: &mut RenderReport, ffmpeg: Option<&Path>, keep_tga: bool) {
    let Some(tga) = report.sequence.clone().filter(|s| s.ext == "tga") else {
        return;
    };
    let Some(ffmpeg) = ffmpeg else {
        report.png_error = Some("HLAE's FFmpeg wasn't found; the TGAs are kept".to_string());
        return;
    };
    let run = TgaToPng {
        ffmpeg: ffmpeg.to_path_buf(),
        tga,
    };
    match run.run() {
        Ok(png) => {
            report.sequence = Some(png);
            if !keep_tga {
                match delete_frames(&run.tga.dir, &run.tga.ext) {
                    Ok(n) => report.tga_deleted = Some(n),
                    Err(e) => report.png_error = Some(format!("{e:#}")),
                }
            }
        }
        Err(e) => report.png_error = Some(format!("{e:#}")),
    }
}

/// Delete the numbered `ext` frame files in `dir` (nothing else). Returns
/// how many were deleted.
pub fn delete_frames(dir: &Path, ext: &str) -> Result<usize> {
    let files = frame_files_of(dir, ext);
    for f in &files {
        fs::remove_file(f).with_context(|| format!("deleting {}", f.display()))?;
    }
    Ok(files.len())
}

/// After a checked render: make `kind` of video from the shot's image
/// sequence (an MP4 at `mp4_crf`), and with `delete` remove the frames
/// once the video exists.
/// Does nothing when the shot has no sequence or already has a video.
/// The outcome goes into the report (`video`, `video_error`,
/// `frames_deleted`).
pub fn make_video(
    report: &mut RenderReport,
    ffmpeg: Option<&Path>,
    fps: f64,
    kind: FramesVideo,
    mp4_crf: u8,
    delete: bool,
) {
    let (Some(take), Some(seq)) = (report.take.clone(), report.sequence.clone()) else {
        return;
    };
    if report.video.is_some() {
        return;
    }
    let Some(ffmpeg) = ffmpeg else {
        report.video_error = Some("HLAE's FFmpeg wasn't found".to_string());
        return;
    };
    let run = FramesToVideo {
        ffmpeg: ffmpeg.to_path_buf(),
        output: take.join(format!("video.{}", kind.ext())),
        sequence: seq,
        fps,
        kind,
        mp4_crf,
    };
    match run.run() {
        Ok(video) => {
            report.video = Some(video);
            if delete {
                match delete_frames(&run.sequence.dir, &run.sequence.ext) {
                    Ok(n) => report.frames_deleted = Some(n),
                    Err(e) => report.video_error = Some(format!("{e:#}")),
                }
            }
        }
        Err(e) => report.video_error = Some(format!("{e:#}")),
    }
}

/// FFmpeg's log for the retouch pass (grade and crosshair), beside the
/// frames or the video.
pub const RETOUCH_LOG: &str = "ffmpeg-retouch.log";
/// The crosshair image the pass draws, kept beside the frames or video.
pub const CROSSHAIR_SPRITE: &str = "crosshair.tga";
/// The grade's sliders as a 3D LUT, kept beside the frames or video.
pub const GRADE_CUBE: &str = "grade.cube";
/// The user's LUT, copied beside the frames or video as `grade-lut.<ext>`.
pub const GRADE_LUT_STEM: &str = "grade-lut";
/// The folder the pass writes frames into before they replace HLAE's.
const RETOUCH_SCRATCH: &str = "retouch.tmp";

/// What the pass works on.
#[derive(Clone, Debug, PartialEq)]
pub enum RetouchTarget {
    /// An image sequence, rewritten frame by frame in the same format.
    Frames(Sequence),
    /// A video, re-encoded with its HLAE preset's arguments.
    Video {
        video: PathBuf,
        encoder: Vec<String>,
    },
}

impl RetouchTarget {
    /// The folder the frames or the video are in. FFmpeg runs there, so
    /// the LUTs are named without a path (research §23.13).
    pub fn dir(&self) -> PathBuf {
        match self {
            Self::Frames(seq) => seq.dir.clone(),
            Self::Video { video, .. } => video.parent().map(Path::to_path_buf).unwrap_or_default(),
        }
    }
}

/// One retouch pass: the colour grade (`lut3d`, research §23.13), then a
/// still image laid over the middle of every frame (§23.12), in one FFmpeg
/// run.
#[derive(Clone, Debug, PartialEq)]
pub struct Retouch {
    pub ffmpeg: PathBuf,
    /// The crosshair as a TGA with straight alpha ([`CROSSHAIR_SPRITE`]).
    pub sprite: Option<PathBuf>,
    /// LUT files in [`RetouchTarget::dir`], applied in order: the user's,
    /// then [`GRADE_CUBE`]. File names only, without characters a filter
    /// graph would need escaped.
    pub luts: Vec<String>,
    pub target: RetouchTarget,
}

impl Retouch {
    /// `overlay` centres the image (its size and the frame's are even, so
    /// the offsets are whole), repeats it after its one frame
    /// (`eof_action` defaults to `repeat`) and blends in the main input's
    /// own pixel format (`format=auto`).
    const OVERLAY: &'static str = "overlay=x=(W-w)/2:y=(H-h)/2:format=auto";

    /// The filter graph: `lut3d` for each LUT, then the overlay.
    pub fn filter(&self) -> String {
        let grade = self
            .luts
            .iter()
            .map(|l| format!("lut3d=file={l}"))
            .collect::<Vec<_>>()
            .join(",");
        match (self.sprite.is_some(), grade.is_empty()) {
            (true, true) => format!("[0:v][1:v]{}", Self::OVERLAY),
            (true, false) => format!("[0:v]{grade}[g];[g][1:v]{}", Self::OVERLAY),
            (false, _) => format!("[0:v]{grade}"),
        }
    }

    /// Where FFmpeg writes before the result replaces the input: frames in
    /// `retouch.tmp\%05d.<ext>`, a video as `<stem>.retouch.<ext>`.
    pub fn output(&self) -> PathBuf {
        match &self.target {
            RetouchTarget::Frames(seq) => seq
                .dir
                .join(RETOUCH_SCRATCH)
                .join(format!("%05d.{}", seq.ext)),
            RetouchTarget::Video { video, .. } => {
                let ext = video
                    .extension()
                    .map(|e| e.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let stem = video
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "video".to_string());
                video.with_file_name(format!("{stem}.retouch.{ext}"))
            }
        }
    }

    /// FFmpeg's arguments (research §23.12-23.13). Frames keep HLAE's
    /// format: `bgr24`, and for TGA no run-length compression (the targa
    /// encoder's `-rle` defaults to 1).
    pub fn args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin"]
            .into_iter()
            .map(OsString::from)
            .collect();
        match &self.target {
            RetouchTarget::Frames(seq) => {
                a.extend(["-start_number", "0", "-i"].map(OsString::from));
                a.push(seq.dir.join(format!("%05d.{}", seq.ext)).into_os_string());
            }
            RetouchTarget::Video { video, .. } => {
                a.push("-i".into());
                a.push(video.clone().into_os_string());
            }
        }
        if let Some(sprite) = &self.sprite {
            a.push("-i".into());
            a.push(sprite.clone().into_os_string());
        }
        a.push("-filter_complex".into());
        a.push(self.filter().into());
        match &self.target {
            RetouchTarget::Frames(seq) => {
                a.extend(["-fps_mode", "passthrough", "-pix_fmt", "bgr24"].map(OsString::from));
                if seq.ext == "tga" {
                    a.extend(["-rle", "0"].map(OsString::from));
                }
                a.extend(["-start_number", "0"].map(OsString::from));
            }
            RetouchTarget::Video { encoder, .. } => {
                a.extend(encoder.iter().map(OsString::from));
            }
        }
        a.push(self.output().into_os_string());
        a
    }

    /// Run FFmpeg in [`RetouchTarget::dir`], check its output, then put it
    /// in the input's place.
    pub fn run(&self) -> Result<()> {
        let dir = self.target.dir();
        let log = dir.join(RETOUCH_LOG);
        match &self.target {
            RetouchTarget::Frames(seq) => {
                let scratch = seq.dir.join(RETOUCH_SCRATCH);
                if scratch.exists() {
                    fs::remove_dir_all(&scratch)
                        .with_context(|| format!("removing {}", scratch.display()))?;
                }
                fs::create_dir(&scratch)
                    .with_context(|| format!("creating {}", scratch.display()))?;
                run_logged_in(&self.ffmpeg, self.args(), &log, Some(&dir))?;
                let new = frame_files_of(&scratch, &seq.ext);
                let old = frame_files_of(&seq.dir, &seq.ext);
                let same = new.len() == old.len()
                    && new
                        .iter()
                        .zip(&old)
                        .all(|(n, o)| n.file_name() == o.file_name());
                if !same {
                    bail!(
                        "FFmpeg wrote {} frames for {}; the frames are kept as recorded",
                        new.len(),
                        old.len()
                    );
                }
                for (n, o) in new.iter().zip(&old) {
                    fs::rename(n, o).with_context(|| format!("replacing {}", o.display()))?;
                }
                fs::remove_dir_all(&scratch)
                    .with_context(|| format!("removing {}", scratch.display()))?;
            }
            RetouchTarget::Video { video, .. } => {
                let out = self.output();
                if out.exists() {
                    fs::remove_file(&out).with_context(|| format!("removing {}", out.display()))?;
                }
                run_logged_in(&self.ffmpeg, self.args(), &log, Some(&dir))?;
                if !out.is_file() {
                    bail!("FFmpeg exited but wrote no {}", out.display());
                }
                fs::rename(&out, video).with_context(|| {
                    format!("replacing {} with the retouched version", video.display())
                })?;
            }
        }
        Ok(())
    }
}

/// After a checked shot that asked for a colour grade or (POV shots) a
/// drawn crosshair: put them on every frame of its image sequence (before
/// PNGs or a video are made from it), or else re-encode its video with
/// them. `format` is what the shot recorded in (an MP4 is re-encoded at
/// `mp4_crf`) and `frame_height` its height in pixels. Does nothing when neither is asked for or both are
/// done. The outcome goes into the report (`graded`, `grade_error`,
/// `crosshair_drawn`, `crosshair_error`); on failure the frames or video
/// stay as CS2 recorded them.
pub fn retouch(
    report: &mut RenderReport,
    ffmpeg: Option<&Path>,
    format: RenderFormat,
    mp4_crf: u8,
    frame_height: u32,
) {
    let mut crosshair = report.crosshair.clone().filter(|_| !report.crosshair_drawn);
    let mut grade = report.grade.clone().filter(|_| !report.graded);
    if crosshair.is_none() && grade.is_none() {
        return;
    }
    if let Some(c) = crosshair.as_ref().filter(|c| !c.drawable()) {
        report.crosshair_error = Some(match c.style() {
            Some(style) => format!("Sightline doesn't draw the {} style yet", style.label()),
            None => format!("unknown crosshair style {}", c.style),
        });
        crosshair = None;
    }
    let fail = |r: &mut RenderReport, crosshair: bool, grade: bool, e: String| {
        if crosshair {
            r.crosshair_error = Some(e.clone());
        }
        if grade {
            r.grade_error = Some(e);
        }
    };
    if crosshair.is_none() && grade.is_none() {
        return;
    }
    let target = if let Some(seq) = report.sequence.clone() {
        RetouchTarget::Frames(seq)
    } else if let Some(video) = report.video.clone() {
        let Some(encoder) = format.encoder_args(mp4_crf) else {
            return fail(
                report,
                crosshair.is_some(),
                grade.is_some(),
                "the video was recorded with a custom HLAE preset, which Sightline can't \
                 re-encode"
                    .to_string(),
            );
        };
        RetouchTarget::Video { video, encoder }
    } else {
        return;
    };
    let Some(ffmpeg) = ffmpeg else {
        return fail(
            report,
            crosshair.is_some(),
            grade.is_some(),
            "HLAE's FFmpeg wasn't found".to_string(),
        );
    };
    // FFmpeg runs in the take's folder, so its paths must not be relative.
    let target = match target {
        RetouchTarget::Frames(mut seq) => {
            if let Ok(dir) = std::path::absolute(&seq.dir) {
                seq.dir = dir;
            }
            RetouchTarget::Frames(seq)
        }
        RetouchTarget::Video { video, encoder } => RetouchTarget::Video {
            video: std::path::absolute(&video).unwrap_or(video),
            encoder,
        },
    };
    let dir = target.dir();
    let mut luts = Vec::new();
    if let Some(g) = &grade {
        match grade_files(g, &dir) {
            Ok(files) => luts = files,
            Err(e) => {
                report.grade_error = Some(e);
                grade = None;
            }
        }
    }
    let mut sprite = None;
    if let Some(c) = &crosshair {
        let path = dir.join(CROSSHAIR_SPRITE);
        match fs::write(&path, c.sprite(frame_height).tga()) {
            Ok(()) => sprite = Some(path),
            Err(e) => {
                report.crosshair_error = Some(format!("writing {}: {e}", path.display()));
                crosshair = None;
            }
        }
    }
    if sprite.is_none() && luts.is_empty() {
        return;
    }
    let run = Retouch {
        ffmpeg: ffmpeg.to_path_buf(),
        sprite,
        luts,
        target,
    };
    match run.run() {
        Ok(()) => {
            report.crosshair_drawn |= crosshair.is_some();
            report.graded |= grade.is_some();
        }
        Err(e) => fail(
            report,
            crosshair.is_some(),
            grade.is_some(),
            format!("{e:#}"),
        ),
    }
}

/// Write the grade's LUT files into `dir` and return their names in the
/// order `lut3d` applies them: the user's LUT (copied as
/// `grade-lut.<ext>`), then the sliders ([`GRADE_CUBE`]).
fn grade_files(g: &ColourGrade, dir: &Path) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    if let Some(lut) = &g.lut {
        let Some(ext) = lut_extension(lut) else {
            return Err(format!(
                "{} isn't a LUT FFmpeg reads (.cube, .3dl, .dat, .m3d or .csp)",
                lut.display()
            ));
        };
        let name = format!("{GRADE_LUT_STEM}.{ext}");
        fs::copy(lut, dir.join(&name))
            .map_err(|e| format!("copying the LUT {}: {e}", lut.display()))?;
        out.push(name);
    }
    if g.sliders_set() {
        let path = dir.join(GRADE_CUBE);
        fs::write(&path, g.cube(CUBE_SIZE))
            .map_err(|e| format!("writing {}: {e}", path.display()))?;
        out.push(GRADE_CUBE.to_string());
    }
    Ok(out)
}

/// FFmpeg's log for the sound pass, beside the take.
pub const AUDIO_LOG: &str = "ffmpeg-audio.log";

/// One sound pass: `audio.wav` added to a finished video without
/// re-encoding the picture (research §22.6).
#[derive(Clone, Debug, PartialEq)]
pub struct AddAudio {
    pub ffmpeg: PathBuf,
    pub video: PathBuf,
    pub audio: PathBuf,
}

impl AddAudio {
    /// Where FFmpeg writes before the result replaces the video:
    /// `video.sound.<ext>` beside it.
    pub fn output(&self) -> PathBuf {
        let ext = self
            .video
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = self
            .video
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "video".to_string());
        self.video.with_file_name(format!("{stem}.sound.{ext}"))
    }

    /// FFmpeg's arguments (research §22.6). AAC for MP4, the WAV's PCM
    /// copied as it is for AVI and MOV.
    pub fn args(&self) -> Vec<OsString> {
        let mp4 = self
            .video
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4"));
        let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-n", "-i"]
            .into_iter()
            .map(OsString::from)
            .collect();
        a.push(self.video.clone().into());
        a.push("-i".into());
        a.push(self.audio.clone().into());
        for s in ["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"] {
            a.push(s.into());
        }
        let audio: &[&str] = if mp4 {
            &["-c:a", "aac", "-b:a", "192k"]
        } else {
            &["-c:a", "copy"]
        };
        a.extend(audio.iter().map(OsString::from));
        // No `-shortest`: with the video copied it dropped the last 1-2
        // frames (research §22.6).
        a.push(self.output().into());
        a
    }

    /// Run FFmpeg, then put the result in the video's place.
    pub fn run(&self) -> Result<()> {
        let out = self.output();
        if out.exists() {
            fs::remove_file(&out).with_context(|| format!("removing {}", out.display()))?;
        }
        run_logged(
            &self.ffmpeg,
            self.args(),
            &self.video.with_file_name(AUDIO_LOG),
        )?;
        if !out.is_file() {
            bail!("FFmpeg exited but wrote no {}", out.display());
        }
        fs::rename(&out, &self.video).with_context(|| {
            format!(
                "replacing {} with the version with sound",
                self.video.display()
            )
        })?;
        Ok(())
    }
}

/// After the video exists: add HLAE's `audio.wav` to it when the shot
/// asked for sound. Does nothing when sound wasn't asked for, or there is
/// no video or no `audio.wav` (`problems` reports the missing file). The
/// outcome goes into the report (`audio_muxed`, `audio_error`); the WAV is
/// kept.
pub fn add_audio(report: &mut RenderReport, ffmpeg: Option<&Path>) {
    if !report.audio_wanted || report.audio_muxed {
        return;
    }
    let (Some(video), Some(audio)) = (report.video.clone(), report.audio.clone()) else {
        return;
    };
    let Some(ffmpeg) = ffmpeg else {
        report.audio_error = Some("HLAE's FFmpeg wasn't found".to_string());
        return;
    };
    let run = AddAudio {
        ffmpeg: ffmpeg.to_path_buf(),
        video,
        audio,
    };
    match run.run() {
        Ok(()) => report.audio_muxed = true,
        Err(e) => report.audio_error = Some(format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_ini_like_windows_does() {
        let ini =
            "[Ffmpeg]\r\nPath=C:\\Program Files (x86)\\HLAE FFMPEG\\ffmpeg\\bin\\ffmpeg.exe\r\n";
        assert_eq!(
            ini_path(ini).as_deref(),
            Some("C:\\Program Files (x86)\\HLAE FFMPEG\\ffmpeg\\bin\\ffmpeg.exe")
        );
        assert_eq!(
            ini_path("[ffmpeg]\n path = \"D:\\f.exe\" \n").as_deref(),
            Some("D:\\f.exe")
        );
        assert_eq!(ini_path("[Other]\nPath=x\n"), None);
        assert_eq!(ini_path("[Ffmpeg]\nPath=\n"), None);
        assert_eq!(
            ini_path("[Other]\nPath=x\n[FFMPEG]\nPATH=y"),
            Some("y".into())
        );
    }

    #[test]
    fn finds_ffmpeg_through_the_ini_or_the_default() {
        let root = std::env::temp_dir().join(format!("sightline-ffmpeg-{}", std::process::id()));
        let hlae = root.join("HLAE");
        let bin = hlae.join("ffmpeg").join("bin");
        fs::create_dir_all(&bin).unwrap();
        assert_eq!(find_ffmpeg(&hlae), None);
        fs::write(bin.join("ffmpeg.exe"), b"").unwrap();
        assert_eq!(find_ffmpeg(&hlae), Some(bin.join("ffmpeg.exe")));
        let other = root.join("other.exe");
        fs::write(&other, b"").unwrap();
        fs::write(
            hlae.join("ffmpeg").join("ffmpeg.ini"),
            format!("\u{feff}[Ffmpeg]\nPath={}\n", other.display()),
        )
        .unwrap();
        assert_eq!(find_ffmpeg(&hlae), Some(other));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn arguments_match_research() {
        let run = FramesToVideo {
            ffmpeg: "ffmpeg.exe".into(),
            sequence: Sequence {
                dir: PathBuf::from("R:\\01-a\\take\\take0000"),
                frames: 10,
                ext: "tga".into(),
            },
            fps: 60.0,
            kind: FramesVideo::Mp4,
            mp4_crf: 22,
            output: "R:\\01-a\\take\\take0000\\video.mp4".into(),
        };
        let args: Vec<String> = run
            .args()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-hide_banner",
                "-nostdin",
                "-n",
                "-framerate",
                "60.000000",
                "-start_number",
                "0",
                "-i",
                "R:\\01-a\\take\\take0000\\%05d.tga",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-preset",
                "slow",
                "-crf",
                "22",
                "R:\\01-a\\take\\take0000\\video.mp4",
            ]
        );
        let avi = FramesToVideo {
            kind: FramesVideo::Avi,
            ..run
        };
        let a: Vec<String> = avi
            .args()
            .iter()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert_eq!(a[9..11], ["-c:v", "huffyuv"]);
        assert_eq!(framerate_arg(29.97), "29.970000");
    }

    #[test]
    fn png_arguments_match_research() {
        let run = TgaToPng {
            ffmpeg: "ffmpeg.exe".into(),
            tga: Sequence {
                dir: PathBuf::from("R:\\01-a\\take\\take0000"),
                frames: 10,
                ext: "tga".into(),
            },
        };
        let args: Vec<String> = run
            .args()
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "-hide_banner",
                "-nostdin",
                "-start_number",
                "0",
                "-i",
                "R:\\01-a\\take\\take0000\\%05d.tga",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "png",
                "-compression_level",
                "3",
                "-start_number",
                "0",
                "R:\\01-a\\take\\take0000\\%05d.png",
            ]
        );
    }

    #[test]
    fn png_without_ffmpeg_keeps_the_tgas() {
        let tga = Sequence {
            dir: "x/take0000".into(),
            frames: 3,
            ext: "tga".into(),
        };
        let mut r = RenderReport {
            expected_frames: 3,
            take: Some("x".into()),
            sequence: Some(tga.clone()),
            ..Default::default()
        };
        convert_to_png(&mut r, None, false);
        assert_eq!(r.sequence, Some(tga));
        assert_eq!(r.tga_deleted, None);
        assert!(!r.passed());
        // Not a TGA sequence: nothing to do.
        let mut bmp = RenderReport {
            sequence: Some(Sequence {
                dir: "x".into(),
                frames: 3,
                ext: "bmp".into(),
            }),
            ..Default::default()
        };
        convert_to_png(&mut bmp, None, false);
        assert_eq!(bmp.png_error, None);
    }

    #[test]
    fn png_refuses_a_folder_with_pngs() {
        let dir = std::env::temp_dir().join(format!("sightline-png-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("00000.tga"), b"x").unwrap();
        fs::write(dir.join("00000.png"), b"x").unwrap();
        let run = TgaToPng {
            ffmpeg: "no-such-ffmpeg.exe".into(),
            tga: Sequence::of(&dir, "tga").unwrap(),
        };
        let e = run.run().unwrap_err().to_string();
        assert!(e.contains("already has PNG frames"), "{e}");
        assert!(dir.join("00000.tga").is_file());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn deletes_only_frames() {
        let dir = std::env::temp_dir().join(format!("sightline-del-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for n in 0..3 {
            fs::write(dir.join(format!("{n:05}.bmp")), b"x").unwrap();
        }
        fs::write(dir.join("keep.txt"), b"x").unwrap();
        fs::write(dir.join("00000.png"), b"x").unwrap();
        assert_eq!(delete_frames(&dir, "bmp").unwrap(), 3);
        assert!(dir.join("keep.txt").is_file());
        assert!(dir.join("00000.png").is_file(), "only the given type");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sequence_renders_are_checked_by_frame_count() {
        let seq = Sequence {
            dir: "x/take0000".into(),
            frames: 100,
            ext: "tga".into(),
        };
        let mut r = RenderReport {
            frames: 100,
            clock_frames: 100,
            expected_frames: 100,
            take: Some("x".into()),
            sequence: Some(seq.clone()),
            ..Default::default()
        };
        assert!(r.passed(), "{:?}", r.problems());
        r.sequence = Some(Sequence { frames: 90, ..seq });
        assert_eq!(r.problems(), ["90 frame files, expected about 100"]);
        r.sequence = None;
        assert_eq!(
            r.problems(),
            ["no video or frames found in the take folder"]
        );
    }

    #[test]
    fn no_ffmpeg_is_a_problem_but_keeps_the_frames() {
        let mut r = RenderReport {
            expected_frames: 3,
            take: Some("x".into()),
            sequence: Some(Sequence {
                dir: "x/take0000".into(),
                frames: 3,
                ext: "bmp".into(),
            }),
            ..Default::default()
        };
        make_video(&mut r, None, 60.0, FramesVideo::Mp4, 22, true);
        assert_eq!(r.video_error.as_deref(), Some("HLAE's FFmpeg wasn't found"));
        assert_eq!(r.frames_deleted, None);
        assert!(!r.passed());
        let mut plain = RenderReport::default();
        make_video(&mut plain, None, 60.0, FramesVideo::Mp4, 22, true);
        assert_eq!(plain.video_error, None);
    }

    #[test]
    fn sound_pass_args() {
        let run = AddAudio {
            ffmpeg: "ffmpeg.exe".into(),
            video: PathBuf::from("t").join("video.mp4"),
            audio: PathBuf::from("t").join("audio.wav"),
        };
        let out = PathBuf::from("t").join("video.sound.mp4");
        assert_eq!(run.output(), out);
        let want: Vec<OsString> = vec![
            "-hide_banner".into(),
            "-nostdin".into(),
            "-n".into(),
            "-i".into(),
            run.video.clone().into(),
            "-i".into(),
            run.audio.clone().into(),
            "-map".into(),
            "0:v:0".into(),
            "-map".into(),
            "1:a:0".into(),
            "-c:v".into(),
            "copy".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "192k".into(),
            out.into(),
        ];
        assert_eq!(run.args(), want);
        let avi = AddAudio {
            video: PathBuf::from("t").join("video.avi"),
            ..run
        };
        let a = avi.args();
        let i = a.iter().position(|x| x == "-c:a").unwrap();
        assert_eq!(a[i + 1], "copy");
        assert!(!a.iter().any(|x| x == "-shortest"));
        assert_eq!(
            a.last().unwrap(),
            &OsString::from(PathBuf::from("t").join("video.sound.avi"))
        );
    }

    #[test]
    fn sound_pass_only_when_asked_and_possible() {
        let mut r = RenderReport {
            video: Some("t/video.mp4".into()),
            audio: Some("t/audio.wav".into()),
            ..Default::default()
        };
        add_audio(&mut r, None);
        assert_eq!(r.audio_error, None, "sound wasn't asked for");
        r.audio_wanted = true;
        r.audio = None;
        add_audio(&mut r, None);
        assert_eq!(r.audio_error, None, "no audio.wav: problems() says so");
        r.audio = Some("t/audio.wav".into());
        add_audio(&mut r, None);
        assert_eq!(r.audio_error.as_deref(), Some("HLAE's FFmpeg wasn't found"));
        assert!(!r.audio_muxed);
        assert!(!r.passed());
    }

    #[test]
    fn crosshair_args_keep_hlaes_frames() {
        let seq = Sequence {
            dir: PathBuf::from("take0000"),
            frames: 3,
            ext: "tga".into(),
        };
        let run = Retouch {
            ffmpeg: "ffmpeg".into(),
            sprite: Some(PathBuf::from("take0000").join(CROSSHAIR_SPRITE)),
            luts: Vec::new(),
            target: RetouchTarget::Frames(seq),
        };
        let a: Vec<String> = run
            .args()
            .iter()
            .map(|s| s.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            a,
            [
                "-hide_banner",
                "-nostdin",
                "-start_number",
                "0",
                "-i",
                "take0000/%05d.tga",
                "-i",
                "take0000/crosshair.tga",
                "-filter_complex",
                "[0:v][1:v]overlay=x=(W-w)/2:y=(H-h)/2:format=auto",
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "bgr24",
                "-rle",
                "0",
                "-start_number",
                "0",
                "take0000/retouch.tmp/%05d.tga",
            ]
        );

        let run = Retouch {
            target: RetouchTarget::Video {
                video: PathBuf::from("take0000").join("video.mp4"),
                encoder: RenderFormat::Mp4.encoder_args(22).unwrap(),
            },
            ..run
        };
        let a: Vec<String> = run
            .args()
            .iter()
            .map(|s| s.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(&a[2..4], ["-i", "take0000/video.mp4"]);
        assert_eq!(
            &a[8..],
            [
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-preset",
                "slow",
                "-crf",
                "22",
                "take0000/video.retouch.mp4",
            ]
        );
        assert_eq!(RenderFormat::Custom.encoder_args(22), None);
        assert_eq!(RenderFormat::Tga.encoder_args(22), None);
    }

    #[test]
    fn grade_goes_before_the_crosshair() {
        let run = Retouch {
            ffmpeg: "ffmpeg".into(),
            sprite: None,
            luts: vec!["grade-lut.3dl".into(), GRADE_CUBE.into()],
            target: RetouchTarget::Frames(Sequence {
                dir: PathBuf::from("take0000"),
                frames: 3,
                ext: "tga".into(),
            }),
        };
        assert_eq!(
            run.filter(),
            "[0:v]lut3d=file=grade-lut.3dl,lut3d=file=grade.cube"
        );
        let a = run.args();
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1);
        let run = Retouch {
            sprite: Some(CROSSHAIR_SPRITE.into()),
            luts: vec![GRADE_CUBE.into()],
            ..run
        };
        assert_eq!(
            run.filter(),
            "[0:v]lut3d=file=grade.cube[g];[g][1:v]overlay=x=(W-w)/2:y=(H-h)/2:format=auto"
        );
    }

    #[test]
    fn grade_pass_reports_what_stopped_it() {
        let grade = sightline_core::ColourGrade {
            contrast: 1.2,
            ..Default::default()
        };
        let mut r = RenderReport {
            grade: Some(grade.clone()),
            video: Some(PathBuf::from("video.mp4")),
            ..RenderReport::default()
        };
        retouch(&mut r, None, RenderFormat::Custom, 22, 1080);
        assert!(
            r.grade_error
                .as_deref()
                .unwrap()
                .contains("custom HLAE preset")
        );
        assert_eq!(r.crosshair_error, None);
        r.grade_error = None;
        retouch(&mut r, None, RenderFormat::Mp4, 22, 1080);
        assert_eq!(r.grade_error.as_deref(), Some("HLAE's FFmpeg wasn't found"));
        assert!(!r.graded && !r.passed());

        // A file FFmpeg can't read as a LUT stops the grade before FFmpeg.
        let dir = std::env::temp_dir().join(format!("sightline-badlut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let video = dir.join("video.mp4");
        fs::write(&video, b"").unwrap();
        let mut r = RenderReport {
            grade: Some(sightline_core::ColourGrade {
                lut: Some(dir.join("look.png")),
                ..Default::default()
            }),
            video: Some(video),
            ..RenderReport::default()
        };
        retouch(
            &mut r,
            Some(Path::new("ffmpeg-not-run")),
            RenderFormat::Mp4,
            22,
            1080,
        );
        assert!(r.grade_error.as_deref().unwrap().contains("isn't a LUT"));
        assert!(!dir.join(RETOUCH_LOG).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crosshair_pass_reports_what_stopped_it() {
        let mut r = RenderReport {
            crosshair: Some(sightline_core::Crosshair::default()),
            video: Some(PathBuf::from("video.mp4")),
            ..RenderReport::default()
        };
        retouch(&mut r, None, RenderFormat::Custom, 22, 1080);
        assert!(
            r.crosshair_error
                .as_deref()
                .unwrap()
                .contains("custom HLAE preset")
        );
        r.crosshair_error = None;
        retouch(&mut r, None, RenderFormat::Mp4, 22, 1080);
        assert_eq!(
            r.crosshair_error.as_deref(),
            Some("HLAE's FFmpeg wasn't found")
        );
        assert!(!r.crosshair_drawn && !r.passed());
        // No crosshair asked for: nothing happens.
        let mut r = RenderReport::default();
        retouch(&mut r, None, RenderFormat::Mp4, 22, 1080);
        assert_eq!(r.crosshair_error, None);
    }

    /// An uncompressed 24-bit top-down TGA of one colour.
    fn grey_tga(w: u16, h: u16, v: u8) -> Vec<u8> {
        let mut t = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        t.extend_from_slice(&w.to_le_bytes());
        t.extend_from_slice(&h.to_le_bytes());
        t.extend_from_slice(&[24, 0x20]);
        t.resize(18 + usize::from(w) * usize::from(h) * 3, v);
        t
    }

    /// BGR of an uncompressed 24-bit TGA (either row order).
    fn read_tga(t: &[u8]) -> (u32, u32, Vec<[u8; 3]>) {
        assert_eq!((t[1], t[2], t[16]), (0, 2, 24), "uncompressed 24-bit");
        let w = u32::from(u16::from_le_bytes([t[12], t[13]]));
        let h = u32::from(u16::from_le_bytes([t[14], t[15]]));
        let top_down = t[17] & 0x20 != 0;
        let body = &t[18 + usize::from(t[0])..];
        let mut px = vec![[0; 3]; (w * h) as usize];
        for y in 0..h {
            let row = if top_down { y } else { h - 1 - y };
            for x in 0..w {
                let i = ((row * w + x) * 3) as usize;
                px[(y * w + x) as usize] = [body[i], body[i + 1], body[i + 2]];
            }
        }
        (w, h, px)
    }

    /// The frame `px` (BGR, `w` × `h`, `bg` grey) has `c`'s sprite laid
    /// over its middle, within rounding.
    fn assert_drawn(px: &[[u8; 3]], w: u32, h: u32, bg: u8, c: &sightline_core::Crosshair) {
        let s = c.sprite(h);
        let (ox, oy) = ((w - s.width) / 2, (h - s.height) / 2);
        let mut worst = 0;
        for y in 0..h {
            for x in 0..w {
                let want = if (ox..ox + s.width).contains(&x) && (oy..oy + s.height).contains(&y) {
                    let [r, g, b, a] = s.at(x - ox, y - oy);
                    let mix = |c: u8| {
                        ((u32::from(c) * u32::from(a) + u32::from(bg) * (255 - u32::from(a)) + 127)
                            / 255) as u8
                    };
                    [mix(b), mix(g), mix(r)]
                } else {
                    [bg; 3]
                };
                let got = px[(y * w + x) as usize];
                for k in 0..3 {
                    worst = worst.max(got[k].abs_diff(want[k]));
                }
            }
        }
        assert!(worst <= 2, "off by up to {worst}");
        let changed = px.iter().filter(|p| **p != [bg; 3]).count();
        assert!(changed > 50, "only {changed} pixels drawn");
    }

    /// The crosshair pass with HLAE's own FFmpeg, on made-up frames and an
    /// AVI made from them (lossless, so pixels can be compared).
    #[test]
    #[ignore = "needs HLAE's FFmpeg"]
    fn draws_the_crosshair_with_hlaes_ffmpeg() {
        let ffmpeg = find_ffmpeg(Path::new(r"C:\Program Files (x86)\HLAE")).expect("HLAE's FFmpeg");
        let dir = std::env::temp_dir().join(format!("sightline-crosshair-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (w, h, bg) = (320u16, 180u16, 100u8);
        for i in 0..3 {
            fs::write(dir.join(format!("{i:05}.tga")), grey_tga(w, h, bg)).unwrap();
        }
        let crosshair = sightline_core::Crosshair {
            // 180 px frames at 240: three quarters of the size.
            screen_height: 240,
            color: [255, 40, 0, 200],
            t: true,
            dot: true,
            ..sightline_core::Crosshair::default()
        };

        // Frames: rewritten in place, still uncompressed 24-bit TGA.
        let mut r = RenderReport {
            crosshair: Some(crosshair.clone()),
            sequence: Sequence::find(&dir),
            ..RenderReport::default()
        };
        retouch(&mut r, Some(&ffmpeg), RenderFormat::Tga, 22, u32::from(h));
        assert_eq!(r.crosshair_error, None);
        assert!(r.crosshair_drawn);
        assert_eq!(frame_files_of(&dir, "tga").len(), 3);
        assert!(!dir.join(RETOUCH_SCRATCH).exists());
        for i in 0..3 {
            let (fw, fh, px) = read_tga(&fs::read(dir.join(format!("{i:05}.tga"))).unwrap());
            assert_eq!((fw, fh), (u32::from(w), u32::from(h)));
            assert_drawn(&px, fw, fh, bg, &crosshair);
        }

        // Video: an AVI of plain frames, re-encoded with the crosshair.
        let plain = dir.join("plain");
        fs::create_dir(&plain).unwrap();
        for i in 0..3 {
            fs::write(plain.join(format!("{i:05}.tga")), grey_tga(w, h, bg)).unwrap();
        }
        let video = FramesToVideo::for_take(&ffmpeg, &plain, 30.0, FramesVideo::Avi, 22)
            .unwrap()
            .run()
            .unwrap();
        let mut r = RenderReport {
            crosshair: Some(crosshair.clone()),
            video: Some(video.clone()),
            ..RenderReport::default()
        };
        retouch(
            &mut r,
            Some(&ffmpeg),
            RenderFormat::AviLossless,
            22,
            u32::from(h),
        );
        assert_eq!(r.crosshair_error, None);
        assert!(r.crosshair_drawn);
        let out = dir.join("frame.tga");
        let status = quiet(&ffmpeg)
            .args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
            .arg(&video)
            .args(["-frames:v", "1", "-pix_fmt", "bgr24", "-rle", "0"])
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success());
        let (fw, fh, px) = read_tga(&fs::read(&out).unwrap());
        assert_drawn(&px, fw, fh, bg, &crosshair);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// An uncompressed 24-bit top-down TGA whose pixels run through many
    /// colours: BGR `(x * 8, y * 8, (x + y) * 4)`.
    fn ramp_tga(w: u16, h: u16) -> Vec<u8> {
        let mut t = grey_tga(w, h, 0);
        for y in 0..usize::from(h) {
            for x in 0..usize::from(w) {
                let i = 18 + (y * usize::from(w) + x) * 3;
                t[i] = (x * 8).min(255) as u8;
                t[i + 1] = (y * 8).min(255) as u8;
                t[i + 2] = ((x + y) * 4).min(255) as u8;
            }
        }
        t
    }

    #[test]
    #[ignore = "needs HLAE's FFmpeg installed"]
    fn grades_with_hlaes_ffmpeg() {
        let ffmpeg = find_ffmpeg(Path::new(r"C:\Program Files (x86)\HLAE")).expect("HLAE's FFmpeg");
        let dir = std::env::temp_dir().join(format!("sightline-grade-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let take = dir.join("take");
        fs::create_dir_all(&take).unwrap();
        let (w, h) = (32u16, 32u16);
        for i in 0..2 {
            fs::write(take.join(format!("{i:05}.tga")), ramp_tga(w, h)).unwrap();
        }
        // The user's LUT inverts each channel (half a step up, as lut3d
        // truncates); the sliders go after it.
        let lut = dir.join("Invert.CUBE");
        let mut cube = String::from("LUT_3D_SIZE 2\n");
        let (hi, lo) = (1.0 + 0.5 / 255.0, 0.5 / 255.0);
        for b in [hi, lo] {
            for g in [hi, lo] {
                for r in [hi, lo] {
                    cube.push_str(&format!("{r} {g} {b}\n"));
                }
            }
        }
        fs::write(&lut, cube).unwrap();
        let grade = sightline_core::ColourGrade {
            brightness: 0.05,
            contrast: 1.3,
            saturation: 1.4,
            lut: Some(lut),
        };

        let mut r = RenderReport {
            grade: Some(grade.clone()),
            sequence: Sequence::find(&take),
            ..RenderReport::default()
        };
        retouch(&mut r, Some(&ffmpeg), RenderFormat::Tga, 22, u32::from(h));
        assert_eq!(r.grade_error, None);
        assert!(r.graded);
        assert_eq!(frame_files_of(&take, "tga").len(), 2);
        assert!(!take.join(RETOUCH_SCRATCH).exists());
        let (_, _, want) = read_tga(&ramp_tga(w, h));
        for i in 0..2 {
            let (fw, fh, px) = read_tga(&fs::read(take.join(format!("{i:05}.tga"))).unwrap());
            assert_eq!((fw, fh), (u32::from(w), u32::from(h)));
            for (got, src) in px.iter().zip(&want) {
                let rgb = [src[2], src[1], src[0]].map(|c| 1.0 - f64::from(c) / 255.0);
                let [er, eg, eb] = grade.apply(rgb).map(|c| (c * 255.0).round() as i32);
                let worst = [
                    er - i32::from(got[2]),
                    eg - i32::from(got[1]),
                    eb - i32::from(got[0]),
                ]
                .map(i32::abs)
                .into_iter()
                .max()
                .unwrap();
                assert!(
                    worst <= 1,
                    "pixel {src:?}: got {got:?}, want rgb {er} {eg} {eb}"
                );
            }
        }

        // Grade and crosshair together: the grade first, the crosshair exact.
        let both = dir.join("both");
        fs::create_dir(&both).unwrap();
        let (w, h, bg) = (320u16, 180u16, 100u8);
        fs::write(both.join("00000.tga"), grey_tga(w, h, bg)).unwrap();
        let crosshair = sightline_core::Crosshair {
            screen_height: 180,
            color: [0, 255, 0, 255],
            ..sightline_core::Crosshair::default()
        };
        let grade = sightline_core::ColourGrade {
            brightness: 0.1,
            ..Default::default()
        };
        let mut r = RenderReport {
            grade: Some(grade.clone()),
            crosshair: Some(crosshair.clone()),
            sequence: Sequence::find(&both),
            ..RenderReport::default()
        };
        retouch(&mut r, Some(&ffmpeg), RenderFormat::Tga, 22, u32::from(h));
        assert_eq!(
            (r.grade_error.as_deref(), r.crosshair_error.as_deref()),
            (None, None)
        );
        assert!(r.graded && r.crosshair_drawn);
        let graded_bg = (grade.apply([f64::from(bg) / 255.0; 3])[0] * 255.0).round() as u8;
        let (fw, fh, px) = read_tga(&fs::read(both.join("00000.tga")).unwrap());
        assert_drawn(&px, fw, fh, graded_bg, &crosshair);
        fs::remove_dir_all(&dir).unwrap();
    }
}
