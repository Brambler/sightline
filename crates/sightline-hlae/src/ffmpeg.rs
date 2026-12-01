//! HLAE's FFmpeg: finding it the way HLAE does, turning HLAE's TGA frames
//! into PNG, and turning an image sequence into a video, after CS2 closes
//! (docs/research.md §15).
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
use crate::output::{FramesVideo, Sequence, frame_files_of};
use crate::render::RenderReport;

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
    pub output: PathBuf,
}

impl FramesToVideo {
    /// The run for the image sequence in `take` (`take\takeNNNN`); the
    /// video goes in the same folder.
    pub fn for_take(ffmpeg: &Path, take: &Path, fps: f64, kind: FramesVideo) -> Result<Self> {
        let sequence =
            Sequence::find(take).with_context(|| format!("no frames in {}", take.display()))?;
        Ok(Self {
            ffmpeg: ffmpeg.to_path_buf(),
            sequence,
            fps,
            kind,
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
        a.extend(self.kind.encoder_args().iter().map(OsString::from));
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
    let log =
        fs::File::create(log_path).with_context(|| format!("creating {}", log_path.display()))?;
    let err = log.try_clone().context("opening the FFmpeg log")?;
    let status = quiet(ffmpeg)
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
/// sequence, and with `delete` remove the frames once the video exists.
/// Does nothing when the shot has no sequence or already has a video.
/// The outcome goes into the report (`video`, `video_error`,
/// `frames_deleted`).
pub fn make_video(
    report: &mut RenderReport,
    ffmpeg: Option<&Path>,
    fps: f64,
    kind: FramesVideo,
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
        make_video(&mut r, None, 60.0, FramesVideo::Mp4, true);
        assert_eq!(r.video_error.as_deref(), Some("HLAE's FFmpeg wasn't found"));
        assert_eq!(r.frames_deleted, None);
        assert!(!r.passed());
        let mut plain = RenderReport::default();
        make_video(&mut plain, None, 60.0, FramesVideo::Mp4, true);
        assert_eq!(plain.video_error, None);
    }
}
