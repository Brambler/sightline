//! What a render writes: the output formats offered in the Render tab, the
//! size of image-sequence frames and the frame files themselves
//! (docs/research.md §15).
//!
//! A format is a view of [`RenderSettings`]: the HLAE recording preset plus,
//! for image sequences, the [`ImageType`]. HLAE writes only TGA and BMP
//! (`mirv_streams record format tga|bmp`); PNG is recorded as TGA and
//! converted by HLAE's FFmpeg after CS2 closes (`crate::ffmpeg`). Nothing
//! else is stored for it, so a project with a hand-typed preset keeps it
//! (shown as [`RenderFormat::Custom`]).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sightline_core::path::CameraPath;
use sightline_core::time::TickRate;

use crate::render::{RenderSettings, expected_frames};
use crate::script::LEAD_IN_FRAMES;

/// HLAE's image-sequence preset (`CClassicRecordingSettings`).
pub const CLASSIC_PRESET: &str = "afxClassic";

/// The formats the Render tab lists, and `Custom` for any other preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderFormat {
    Mp4,
    Mp4Lossless,
    AviLossless,
    ProRes422Hq,
    Tga,
    Bmp,
    /// Recorded as TGA, converted to PNG after CS2 closes.
    Png,
    /// A preset typed by hand, or none (whatever HLAE or the configs set).
    Custom,
}

impl RenderFormat {
    /// Every format in the order the Render tab lists them.
    pub const ALL: [Self; 8] = [
        Self::Mp4,
        Self::Mp4Lossless,
        Self::AviLossless,
        Self::ProRes422Hq,
        Self::Tga,
        Self::Bmp,
        Self::Png,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 (H.264)",
            Self::Mp4Lossless => "MP4 lossless",
            Self::AviLossless => "AVI lossless (Huffyuv)",
            Self::ProRes422Hq => "ProRes 422 HQ (MOV)",
            Self::Tga => "Image sequence (TGA)",
            Self::Bmp => "Image sequence (BMP)",
            Self::Png => "Image sequence (PNG)",
            Self::Custom => "Custom HLAE preset",
        }
    }

    /// The HLAE recording preset; `None` for `Custom`.
    pub fn preset(self) -> Option<&'static str> {
        Some(match self {
            Self::Mp4 => "afxFfmpegYuv420p",
            Self::Mp4Lossless => "afxFfmpegLosslessFast",
            Self::AviLossless => "afxFfmpegHuffyuv",
            Self::ProRes422Hq => "afxFfmpegProres422HQ",
            Self::Tga | Self::Bmp | Self::Png => CLASSIC_PRESET,
            Self::Custom => return None,
        })
    }

    /// The format `settings` records in.
    pub fn of(settings: &RenderSettings) -> Self {
        let Some(preset) = settings.preset.as_deref() else {
            return Self::Custom;
        };
        if preset == CLASSIC_PRESET {
            return match settings.image_type {
                ImageType::Tga => Self::Tga,
                ImageType::Bmp => Self::Bmp,
                ImageType::Png => Self::Png,
            };
        }
        Self::ALL
            .into_iter()
            .find(|f| f.preset() == Some(preset))
            .unwrap_or(Self::Custom)
    }

    /// Make `settings` record in this format. `Custom` keeps the preset
    /// text so it can be edited.
    pub fn apply(self, settings: &mut RenderSettings) {
        match self {
            Self::Tga => settings.image_type = ImageType::Tga,
            Self::Bmp => settings.image_type = ImageType::Bmp,
            Self::Png => settings.image_type = ImageType::Png,
            _ => {}
        }
        if let Some(p) = self.preset() {
            settings.preset = Some(p.to_string());
        }
    }

    /// An image sequence rather than a video.
    pub fn is_sequence(self) -> bool {
        matches!(self, Self::Tga | Self::Bmp | Self::Png)
    }

    /// FFmpeg's encoder arguments of a video preset, copied from HLAE's
    /// (research §15), for re-encoding its video with the crosshair drawn
    /// on (research §23.12). MP4 is at `mp4_crf` ([`mp4_encoder_args`]).
    /// `None` for image sequences and `Custom`.
    pub fn encoder_args(self, mp4_crf: u8) -> Option<Vec<String>> {
        let args: &[&str] = match self {
            Self::Mp4 => return Some(mp4_encoder_args(mp4_crf)),
            Self::Mp4Lossless => &["-c:v", "libx264rgb", "-preset", "ultrafast", "-crf", "0"],
            Self::AviLossless => return Some(FramesVideo::Avi.encoder_args(mp4_crf)),
            Self::ProRes422Hq => &[
                "-c:v",
                "prores_ks",
                "-profile:v",
                "3",
                "-pix_fmt",
                "yuv422p10le",
            ],
            _ => return None,
        };
        Some(args.iter().map(|a| a.to_string()).collect())
    }
}

/// The CRF of HLAE's `afxFfmpegYuv420p`, and so the MP4 quality Sightline
/// records at unless told otherwise (research §15.1).
pub const HLAE_MP4_CRF: u8 = 22;
/// The CRFs the MP4 quality takes. libx264's 8-bit scale is 0-51; 0 would
/// be lossless only in the High 4:4:4 Predictive profile, which yuv420p
/// doesn't give, so lossless stays the "MP4 lossless" format (research
/// §15.1).
pub const MP4_CRF_RANGE: std::ops::RangeInclusive<u8> = 1..=51;
/// The MP4 quality choices the Output tab offers, best last. Any other CRF
/// in [`MP4_CRF_RANGE`] shows as Custom.
pub const MP4_QUALITY_LEVELS: [(&str, u8); 3] =
    [("Standard", HLAE_MP4_CRF), ("High", 18), ("Very high", 14)];

/// The MP4 quality's name in the Output tab: one of
/// [`MP4_QUALITY_LEVELS`], else "Custom".
pub fn mp4_quality_label(crf: u8) -> &'static str {
    MP4_QUALITY_LEVELS
        .iter()
        .find(|(_, c)| *c == crf)
        .map_or("Custom", |(l, _)| l)
}

/// FFmpeg's encoder arguments for an MP4 at `crf`: HLAE's
/// `afxFfmpegYuv420p` with its `-crf 22` replaced.
pub fn mp4_encoder_args(crf: u8) -> Vec<String> {
    let crf = crf.to_string();
    [
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-preset", "slow", "-crf", &crf,
    ]
    .iter()
    .map(|a| a.to_string())
    .collect()
}

/// The HLAE recording setting for an MP4 at `crf`, when it isn't HLAE's
/// own CRF: its name and the command that adds it
/// (`mirv_streams settings add ffmpeg <name> "<options>"`, research
/// §15.1). HLAE refuses names starting with `afx` and a second setting of
/// the same name; the name carries the CRF, so one already there from an
/// earlier batch in the same game is the same setting. Like HLAE's own, it
/// writes `video.mp4` in the take folder (`ADVANCEDFX_FFMPEG_DEFAULT_PATH`).
pub fn mp4_setting(crf: u8) -> Option<(String, String)> {
    if crf == HLAE_MP4_CRF {
        return None;
    }
    let name = format!("sightlineMp4Crf{crf}");
    let command = format!(
        "mirv_streams settings add ffmpeg {name} \"{} {{QUOTE}}{{AFX_OUTPUT_FILE}}{{QUOTE}}\"",
        mp4_encoder_args(crf).join(" ")
    );
    Some((name, command))
}

/// The image type of an image sequence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageType {
    #[default]
    Tga,
    Bmp,
    /// HLAE has no PNG writer: recorded as TGA, then converted by HLAE's
    /// FFmpeg after CS2 closes (research §15).
    Png,
}

impl ImageType {
    /// The file extension of the finished frames.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Tga => "tga",
            Self::Bmp => "bmp",
            Self::Png => "png",
        }
    }

    /// What HLAE records (`mirv_streams record format <recorded>`).
    pub fn recorded(self) -> Self {
        match self {
            Self::Png => Self::Tga,
            t => t,
        }
    }

    /// Bytes a frame takes on disk at the render's peak. HLAE writes the
    /// screen stream as 24-bit BGR, uncompressed (research §15). PNG is
    /// recorded as TGA, and a shot's TGAs stay until all its PNGs are written
    /// (`ffmpeg::convert_to_png`), so a PNG frame counts its TGA twice: the
    /// PNG holds the same pixels and is at most about that size (a 1080p
    /// game frame came out at 3.4 MB of the TGA's 6.2 MB, research §25).
    /// Saturates: a project file can hold any size, and the estimate is
    /// drawn before the size is checked.
    pub fn frame_bytes(self, width: u32, height: u32) -> u64 {
        let (w, h) = (u64::from(width), u64::from(height));
        // 18-byte header, then the pixels packed.
        let tga = w.saturating_mul(h).saturating_mul(3).saturating_add(18);
        match self {
            Self::Tga => tga,
            Self::Png => tga.saturating_mul(2),
            // 14 + 40 bytes of headers, then rows padded to 4 bytes.
            Self::Bmp => ((w * 24).div_ceil(32) * 4)
                .saturating_mul(h)
                .saturating_add(54),
        }
    }
}

/// The video made from an image sequence after CS2 closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FramesVideo {
    /// H.264, as HLAE's `afxFfmpegYuv420p`.
    Mp4,
    /// Huffyuv, as HLAE's `afxFfmpegHuffyuv`.
    Avi,
}

impl FramesVideo {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "MP4 (H.264)",
            Self::Avi => "AVI lossless (Huffyuv)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Avi => "avi",
        }
    }

    /// FFmpeg's encoder arguments, copied from HLAE's preset; MP4 at
    /// `mp4_crf`.
    pub fn encoder_args(self, mp4_crf: u8) -> Vec<String> {
        match self {
            Self::Mp4 => mp4_encoder_args(mp4_crf),
            Self::Avi => vec!["-c:v".to_string(), "huffyuv".to_string()],
        }
    }
}

/// Frames a render of `paths` records, lead-in included: the frame count
/// the receipt check expects for each shot, summed.
pub fn batch_frames(paths: &[CameraPath], rate: TickRate, fps: f64) -> usize {
    paths
        .iter()
        .filter_map(|p| p.tick_range())
        .map(|(first, last)| {
            let start = rate.seconds(first) - LEAD_IN_FRAMES / fps;
            expected_frames(start, rate.seconds(last), fps)
        })
        .sum()
}

/// Bytes an image-sequence render of `frames` frames needs; `None` for a
/// video format, whose size depends on the picture.
pub fn estimate_bytes(settings: &RenderSettings, frames: usize) -> Option<u64> {
    RenderFormat::of(settings).is_sequence().then(|| {
        settings
            .image_type
            .frame_bytes(settings.width, settings.height)
            .saturating_mul(frames as u64)
    })
}

/// A frame file: a number of at least 5 digits, then `.tga` or `.bmp`
/// (HLAE's) or `.png` (Sightline's conversion).
pub fn is_frame_file(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    stem.len() >= 5
        && stem.bytes().all(|b| b.is_ascii_digit())
        && ["tga", "bmp", "png"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
}

/// The frame files in `dir`, sorted by name.
pub fn frame_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file() && is_frame_file(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

/// The frame files in `dir` with extension `ext`, sorted by name.
pub fn frame_files_of(dir: &Path, ext: &str) -> Vec<PathBuf> {
    frame_files(dir)
        .into_iter()
        .filter(|f| {
            f.extension()
                .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
        })
        .collect()
}

/// A take's image sequence: its folder, frame count and extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub dir: PathBuf,
    pub frames: usize,
    pub ext: String,
}

impl Sequence {
    /// The image sequence in `take` (`take\takeNNNN`), if it has frames.
    /// HLAE's screen recording has no stream folder of its own: its
    /// `{STREAM_PATH}` is the take folder (research §15).
    pub fn find(take: &Path) -> Option<Self> {
        let dir = take.to_path_buf();
        let files = frame_files(&dir);
        let ext = files
            .first()?
            .extension()?
            .to_string_lossy()
            .to_ascii_lowercase();
        Some(Self {
            dir,
            frames: files.len(),
            ext,
        })
    }

    /// The `ext` frames in `take`, if there are any.
    pub fn of(take: &Path, ext: &str) -> Option<Self> {
        let frames = frame_files_of(take, ext).len();
        (frames > 0).then(|| Self {
            dir: take.to_path_buf(),
            frames,
            ext: ext.to_ascii_lowercase(),
        })
    }
}

/// Bytes free on the volume that holds `dir`, from `volumes` (mount point,
/// free bytes). The longest mount point that holds `dir` wins, matched on
/// whole folder names (`C:\Mnt\d` doesn't hold `C:\Mnt\data`); Windows
/// paths compare without regard to case. Give it a resolved path
/// ([`volume_dir`]), or a junction is judged by the drive it sits on.
pub fn free_space_for(dir: &Path, volumes: &[(PathBuf, u64)]) -> Option<u64> {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .to_ascii_lowercase()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_string()
    };
    let dir = norm(dir);
    volumes
        .iter()
        .filter_map(|(mount, free)| {
            let m = norm(mount);
            let holds = !m.is_empty()
                && dir
                    .strip_prefix(&m)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'));
            holds.then_some((m.len(), *free))
        })
        .max_by_key(|&(len, _)| len)
        .map(|(_, free)| free)
}

/// `path` without Windows' `\\?\` prefix (`\\?\UNC\host\share` becomes
/// `\\host\share`), which `std::fs::canonicalize` adds and the volume list
/// (`sysinfo`'s mount points) never has.
pub fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// The real folder that holds `dir` (or its nearest parent that exists),
/// with junctions and links followed, so a folder on C: that points to D: is
/// judged by D:'s free space. `None` when it can't be resolved; the disk rule
/// then refuses, with that reason.
pub fn volume_dir(dir: &Path) -> Option<PathBuf> {
    let near = existing_ancestor(dir)?;
    std::fs::canonicalize(&near)
        .ok()
        .map(|p| strip_verbatim(&p))
}

/// `dir`, or its nearest parent that exists (render folders are made only
/// when a render starts).
pub fn existing_ancestor(dir: &Path) -> Option<PathBuf> {
    let abs = std::path::absolute(dir).ok()?;
    abs.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf)
}

/// CS2's install folder (`...\Counter-Strike Global Offensive`), from
/// `cs2.exe`'s path (`<install>\game\bin\win64\cs2.exe`).
pub fn game_folder(cs2_exe: &Path) -> Option<PathBuf> {
    cs2_exe
        .ancestors()
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("game"))
        })
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// `dir` is CS2's install folder or inside it. Renders never go there.
pub fn in_game_folder(dir: &Path, cs2_exe: &Path) -> bool {
    let Some(game) = game_folder(cs2_exe) else {
        return false;
    };
    let norm = |p: &Path| {
        std::path::absolute(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_ascii_lowercase()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_string()
    };
    let (d, g) = (norm(dir), norm(&game));
    d == g || d.starts_with(&format!("{g}\\"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sightline_core::path::CameraKey;
    use sightline_core::quat::QEulerAngles;
    use sightline_core::time::Tick;

    #[test]
    fn spots_the_game_folder() {
        let exe = Path::new(
            r"D:\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe",
        );
        let game = Path::new(r"D:\Steam\steamapps\common\Counter-Strike Global Offensive");
        assert_eq!(game_folder(exe).as_deref(), Some(game));
        assert!(in_game_folder(game, exe));
        assert!(in_game_folder(&game.join("game").join("csgo"), exe));
        assert!(in_game_folder(
            Path::new(r"d:/steam/steamapps/common/counter-strike global offensive/x"),
            exe
        ));
        assert!(!in_game_folder(
            Path::new(r"D:\Steam\steamapps\common\Counter-Strike Global Offensive2"),
            exe
        ));
        assert!(!in_game_folder(Path::new(r"D:\Renders"), exe));
        assert!(!in_game_folder(
            Path::new(r"D:\Renders"),
            Path::new("cs2.exe")
        ));
    }

    #[test]
    fn formats_round_trip_through_settings() {
        for f in RenderFormat::ALL {
            let mut s = RenderSettings::default();
            f.apply(&mut s);
            if f == RenderFormat::Custom {
                // Custom keeps whatever preset was there.
                assert_eq!(RenderFormat::of(&s), RenderFormat::Mp4);
            } else {
                assert_eq!(RenderFormat::of(&s), f, "{f:?}");
                s.validate().unwrap();
            }
        }
        let mut s = RenderSettings::default();
        assert_eq!(RenderFormat::of(&s), RenderFormat::Mp4, "the default");
        s.preset = Some("afxFfmpegProres4444".into());
        assert_eq!(RenderFormat::of(&s), RenderFormat::Custom);
        s.preset = None;
        assert_eq!(RenderFormat::of(&s), RenderFormat::Custom);
    }

    #[test]
    fn presets_are_hlaes() {
        // research §15: names from shared/RecordingSettings.cpp at d732556b.
        let names: Vec<_> = RenderFormat::ALL
            .iter()
            .filter_map(|f| f.preset())
            .collect();
        assert_eq!(
            names,
            [
                "afxFfmpegYuv420p",
                "afxFfmpegLosslessFast",
                "afxFfmpegHuffyuv",
                "afxFfmpegProres422HQ",
                "afxClassic",
                "afxClassic",
                "afxClassic",
            ]
        );
        assert_eq!(
            RenderFormat::Mp4.preset(),
            Some(crate::render::DEFAULT_PRESET)
        );
    }

    #[test]
    fn mp4_quality_follows_hlaes_preset() {
        // HLAE's afxFfmpegYuv420p options (research §15.1), CRF swapped.
        assert_eq!(
            mp4_encoder_args(HLAE_MP4_CRF).join(" "),
            "-c:v libx264 -pix_fmt yuv420p -preset slow -crf 22"
        );
        assert_eq!(mp4_encoder_args(14)[7], "14");
        assert_eq!(
            RenderFormat::Mp4.encoder_args(18),
            Some(mp4_encoder_args(18))
        );
        assert_eq!(FramesVideo::Mp4.encoder_args(18), mp4_encoder_args(18));
        // Lossless formats ignore it.
        assert_eq!(
            RenderFormat::AviLossless.encoder_args(18),
            RenderFormat::AviLossless.encoder_args(30)
        );
        // HLAE's own CRF needs no setting; any other adds one, never
        // named afx… (HLAE refuses those).
        assert_eq!(mp4_setting(HLAE_MP4_CRF), None);
        let (name, add) = mp4_setting(18).unwrap();
        assert_eq!(name, "sightlineMp4Crf18");
        assert_eq!(
            add,
            "mirv_streams settings add ffmpeg sightlineMp4Crf18 \
             \"-c:v libx264 -pix_fmt yuv420p -preset slow -crf 18 \
             {QUOTE}{AFX_OUTPUT_FILE}{QUOTE}\""
        );
        // Labels.
        assert_eq!(mp4_quality_label(22), "Standard");
        assert_eq!(mp4_quality_label(14), "Very high");
        assert_eq!(mp4_quality_label(20), "Custom");
        for (_, crf) in MP4_QUALITY_LEVELS {
            assert!(MP4_CRF_RANGE.contains(&crf));
        }
    }

    #[test]
    fn frame_sizes_match_hlaes_writers() {
        assert_eq!(ImageType::Tga.frame_bytes(1920, 1080), 6_220_818);
        assert_eq!(ImageType::Bmp.frame_bytes(1920, 1080), 6_220_854);
        // A row of 3 pixels is 9 bytes, padded to 12.
        assert_eq!(ImageType::Bmp.frame_bytes(3, 2), 54 + 12 * 2);
        assert_eq!(ImageType::Tga.frame_bytes(3, 2), 18 + 18);
        // PNG needs room for the TGA it is recorded as and the PNG beside it.
        assert_eq!(ImageType::Png.frame_bytes(1920, 1080), 2 * 6_220_818);
        // A size from a bad project file saturates instead of overflowing.
        for t in [ImageType::Tga, ImageType::Bmp, ImageType::Png] {
            assert_eq!(t.frame_bytes(u32::MAX, u32::MAX), u64::MAX);
        }
        assert_eq!(ImageType::Png.recorded(), ImageType::Tga);
        assert_eq!(ImageType::Bmp.recorded(), ImageType::Bmp);
        assert_eq!(ImageType::Png.ext(), "png");
    }

    #[test]
    fn estimate_only_for_sequences() {
        let mut s = RenderSettings::default();
        assert_eq!(estimate_bytes(&s, 100), None);
        RenderFormat::Tga.apply(&mut s);
        assert_eq!(estimate_bytes(&s, 100), Some(622_081_800));
        RenderFormat::Bmp.apply(&mut s);
        assert_eq!(estimate_bytes(&s, 1), Some(6_220_854));
    }

    #[test]
    fn batch_frames_add_up_with_lead_in() {
        let rate = TickRate::new(64.0).unwrap();
        let key = |t: i32| {
            CameraKey::from_euler(Tick::from_int(t), [0.0; 3], QEulerAngles::default(), 90.0)
        };
        let mut a = CameraPath::new("a");
        a.insert(key(0));
        a.insert(key(64)); // 1 s
        let mut b = CameraPath::new("b");
        b.insert(key(640));
        b.insert(key(768)); // 2 s
        // 1 s at 60 fps: 60 steps + the first frame + 3 lead-in frames.
        assert_eq!(batch_frames(std::slice::from_ref(&a), rate, 60.0), 64);
        assert_eq!(
            batch_frames(&[a, b, CameraPath::new("empty")], rate, 60.0),
            64 + 124
        );
    }

    #[test]
    fn frame_file_names() {
        assert!(is_frame_file("00000.tga"));
        assert!(is_frame_file("12345.BMP"));
        assert!(is_frame_file("123456.tga"));
        assert!(!is_frame_file("0001.tga"));
        assert!(!is_frame_file("video.mp4"));
        assert!(!is_frame_file("0000a.tga"));
        assert!(is_frame_file("00000.png"));
        assert!(!is_frame_file("00000.jpg"));
    }

    #[test]
    fn finds_a_sequence_and_counts_it() {
        let dir = std::env::temp_dir().join(format!("sightline-seq-{}", std::process::id()));
        let other = dir.join("other");
        fs::create_dir_all(&other).unwrap();
        assert_eq!(Sequence::find(&dir), None);
        fs::write(other.join("00000.tga"), b"x").unwrap();
        assert_eq!(Sequence::find(&dir), None, "only the take folder itself");
        for n in 0..3 {
            fs::write(dir.join(format!("{n:05}.tga")), b"x").unwrap();
        }
        fs::write(dir.join("audio.wav"), b"x").unwrap();
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        let s = Sequence::find(&dir).unwrap();
        assert_eq!((s.frames, s.ext.as_str(), s.dir), (3, "tga", dir.clone()));
        fs::write(dir.join("00000.png"), b"x").unwrap();
        assert_eq!(Sequence::of(&dir, "png").map(|s| s.frames), Some(1));
        assert_eq!(Sequence::of(&dir, "TGA").map(|s| s.frames), Some(3));
        assert_eq!(Sequence::of(&dir, "bmp"), None);
        assert_eq!(frame_files_of(&dir, "tga").len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn free_space_picks_the_longest_mount() {
        let vols = vec![
            (PathBuf::from("C:\\"), 10),
            (PathBuf::from("D:\\"), 20),
            (PathBuf::from("C:\\Mounted\\"), 30),
        ];
        assert_eq!(free_space_for(Path::new("c:\\Users\\x"), &vols), Some(10));
        assert_eq!(
            free_space_for(Path::new("C:\\Mounted\\renders"), &vols),
            Some(30)
        );
        assert_eq!(free_space_for(Path::new("D:/renders"), &vols), Some(20));
        assert_eq!(free_space_for(Path::new("E:\\x"), &vols), None);
    }

    #[test]
    fn a_mount_point_matches_whole_folder_names_only() {
        let vols = vec![
            (PathBuf::from("C:\\"), 10),
            (PathBuf::from("C:\\Mnt\\d"), 30),
            (PathBuf::from("C:\\Mnt\\e\\"), 40),
        ];
        // `C:\Mnt\data` is on C:, not on the volume mounted at `C:\Mnt\d`.
        assert_eq!(free_space_for(Path::new("c:\\mnt\\data"), &vols), Some(10));
        assert_eq!(free_space_for(Path::new("C:\\MNT\\D"), &vols), Some(30));
        assert_eq!(
            free_space_for(Path::new("C:\\Mnt\\d\\maps"), &vols),
            Some(30)
        );
        assert_eq!(free_space_for(Path::new("C:\\Mnt\\e"), &vols), Some(40));
        assert_eq!(free_space_for(Path::new("C:\\Mnt\\ex"), &vols), Some(10));
        assert_eq!(free_space_for(Path::new("C:"), &vols), Some(10));
    }

    #[test]
    fn a_resolved_path_finds_its_volume() {
        // `canonicalize` gives `\\?\` paths; the volume list has none.
        assert_eq!(
            strip_verbatim(Path::new("\\\\?\\D:\\Sightline\\maps")),
            PathBuf::from("D:\\Sightline\\maps")
        );
        assert_eq!(
            strip_verbatim(Path::new("\\\\?\\UNC\\host\\share\\maps")),
            PathBuf::from("\\\\host\\share\\maps")
        );
        assert_eq!(
            strip_verbatim(Path::new("D:\\maps")),
            PathBuf::from("D:\\maps")
        );
        // A folder on C: that is a junction to D: resolves to D:, and is
        // judged by D:'s free space.
        let vols = vec![(PathBuf::from("C:\\"), 100), (PathBuf::from("D:\\"), 1)];
        let resolved = strip_verbatim(Path::new("\\\\?\\D:\\real\\maps"));
        assert_eq!(free_space_for(&resolved, &vols), Some(1));
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_judged_by_the_folder_it_points_to() {
        let root = std::env::temp_dir().join(format!("sightline-junction-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let real = root.join("real");
        fs::create_dir_all(&real).unwrap();
        let link = root.join("link");
        let made = crate::launch::quiet("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(&real)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let got = volume_dir(&link.join("not-yet"));
        let want = strip_verbatim(&fs::canonicalize(&real).unwrap());
        // Remove the junction itself first, never what it points to.
        fs::remove_dir(&link).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(got, Some(want));
    }
}
