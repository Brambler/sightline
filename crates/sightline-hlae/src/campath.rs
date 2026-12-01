//! HLAE campath XML: the writer Sightline exports with, and a reader for the
//! files HLAE saves (the round-trip test and the render receipts).
//!
//! The layout is `CamPath::Save` / `CamPath::Load` in HLAE's
//! `shared/CamPath.cpp` (L399-478 and from L480), recorded in
//! `docs/research.md` §1:
//!
//! - root `<campath>` with `positionInterp`, `rotationInterp`, `fovInterp`,
//!   `offset` and `hold` attributes;
//! - `<points>` holding a fixed comment, then one `<p>` per key with
//!   `t x y z fov rx ry rz qw qx qy qz` (`rx` roll, `ry` pitch, `rz` yaw);
//! - numbers as `%f` (six decimals, no exponent).
//!
//! On load the quaternion wins when all four parts are there; otherwise the
//! Euler angles are used. Missing `x y z` read as 0, `fov` as 90, angles
//! as 0; `t` is required.
//!
//! Time: HLAE's demo time is `(demo tick + interpolation) / 64`, with 64
//! fixed in `AfxHookSource2/MirvTime.cpp` (`interval_per_tick_get`). The
//! render script sets the campath offset so campath time equals that demo
//! time, so keys are written at `t = tick / 64` (research §5).

use std::fmt::Write as _;

use sightline_core::interp::{DoubleInterp, QuatInterp};
use sightline_core::{CameraKey, CameraPath, QEulerAngles, Quaternion, Tick, TickRate};

/// HLAE's demo clock rate (`MirvTime.cpp`, `interval_per_tick_get`).
pub const HLAE_TICK_RATE: f64 = 64.0;

/// The comment `CamPath::Save` puts at the top of `<points>`.
const POINTS_COMMENT: &str = "Points are in Quake coordinates, meaning x=forward, y=left, z=up and rotation order is first rx, then ry and lastly rz.\n\
Rotation direction follows the right-hand grip rule.\n\
rx (roll), ry (pitch), rz(yaw) are the Euler angles in degrees.\n\
qw, qx, qy, qz are the quaternion values.\n\
When read it is sufficient that either rx, ry, rz OR qw, qx, qy, qz are present.\n\
If both are present then qw, qx, qy, qz take precedence.";

#[derive(Debug, PartialEq)]
pub enum CampathError {
    /// HLAE's demo clock is 64 Hz; a path at another rate would play at
    /// the wrong times.
    TickRate(f64),
    /// No keys to export.
    Empty,
    /// The file isn't a campath HLAE would load.
    Parse(String),
}

impl std::fmt::Display for CampathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TickRate(hz) => write!(
                f,
                "the demo runs at {hz} ticks/s, but HLAE's demo clock is fixed at {HLAE_TICK_RATE}"
            ),
            Self::Empty => write!(f, "the camera path has no keyframes"),
            Self::Parse(m) => write!(f, "not a campath file: {m}"),
        }
    }
}

impl std::error::Error for CampathError {}

pub fn double_interp_name(i: DoubleInterp) -> &'static str {
    match i {
        DoubleInterp::Linear => "linear",
        DoubleInterp::Cubic => "cubic",
    }
}

pub fn quat_interp_name(i: QuatInterp) -> &'static str {
    match i {
        QuatInterp::SLinear => "sLinear",
        QuatInterp::SCubic => "sCubic",
    }
}

/// `%f`, as `double2xml` writes numbers. `-0.000000` is kept as HLAE's
/// printf would print it.
fn num(v: f64) -> String {
    format!("{v:.6}")
}

/// One `<p>` as HLAE writes it.
fn point(out: &mut String, t: f64, pos: [f64; 3], rot: Quaternion, fov: f64) {
    let a = rot.to_euler();
    let _ = writeln!(
        out,
        "\t\t<p t=\"{}\" x=\"{}\" y=\"{}\" z=\"{}\" fov=\"{}\" rx=\"{}\" ry=\"{}\" rz=\"{}\" qw=\"{}\" qx=\"{}\" qy=\"{}\" qz=\"{}\"/>",
        num(t),
        num(pos[0]),
        num(pos[1]),
        num(pos[2]),
        num(fov),
        num(a.roll),
        num(a.pitch),
        num(a.yaw),
        num(rot.w),
        num(rot.x),
        num(rot.y),
        num(rot.z),
    );
}

/// Export a camera path as campath XML. Interpolation attributes are always
/// written, so the file doesn't depend on HLAE's defaults; `offset` is left
/// out (0), since the render script sets it at render time.
pub fn write_campath(path: &CameraPath, rate: TickRate) -> Result<String, CampathError> {
    if rate.hz() != HLAE_TICK_RATE {
        return Err(CampathError::TickRate(rate.hz()));
    }
    if path.keys().is_empty() {
        return Err(CampathError::Empty);
    }
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    let _ = write!(
        out,
        "<campath positionInterp=\"{}\" rotationInterp=\"{}\" fovInterp=\"{}\"",
        double_interp_name(path.position_interp),
        quat_interp_name(path.rotation_interp),
        double_interp_name(path.fov_interp),
    );
    if path.hold {
        out.push_str(" hold=\"\"");
    }
    out.push_str(">\n\t<points>\n");
    let _ = writeln!(out, "\t\t<!--{POINTS_COMMENT}-->");
    for k in path.keys() {
        point(&mut out, rate.seconds(k.tick), k.pos, k.rot, k.fov);
    }
    out.push_str("\t</points>\n</campath>\n");
    Ok(out)
}

/// One `<p>` read back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CampathPoint {
    pub t: f64,
    pub pos: [f64; 3],
    pub rot: Quaternion,
    pub fov: f64,
    pub selected: bool,
}

/// A campath file read back. Interpolation fields are `None` when the
/// attribute is missing or `default`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CampathFile {
    pub position_interp: Option<DoubleInterp>,
    pub rotation_interp: Option<QuatInterp>,
    pub fov_interp: Option<DoubleInterp>,
    pub offset: f64,
    pub hold: bool,
    pub points: Vec<CampathPoint>,
}

impl CampathFile {
    /// As a Sightline path, `tick = t * 64`. Missing interpolation reads
    /// as HLAE's default (cubic / sCubic).
    pub fn to_camera_path(&self, name: &str) -> CameraPath {
        let rate = TickRate::new(HLAE_TICK_RATE).expect("64 is a valid rate");
        let mut p = CameraPath::new(name);
        p.position_interp = self.position_interp.unwrap_or_default();
        p.rotation_interp = self.rotation_interp.unwrap_or_default();
        p.fov_interp = self.fov_interp.unwrap_or_default();
        p.hold = self.hold;
        for q in &self.points {
            let Tick(t) = rate.ticks(q.t);
            p.insert(CameraKey {
                tick: Tick(t),
                pos: q.pos,
                rot: q.rot,
                fov: q.fov,
            });
        }
        p
    }
}

/// Remove `<!-- ... -->` comments.
fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        match rest[i..].find("-->") {
            Some(j) => rest = &rest[i + j + 3..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Attributes of one tag body (the text between the tag name and `>`).
fn attributes(body: &str) -> Result<Vec<(String, String)>, CampathError> {
    let mut out = Vec::new();
    let mut rest = body.trim_start();
    while !rest.is_empty() && !rest.starts_with('/') && !rest.starts_with('?') {
        let name_end = rest
            .find(|c: char| c == '=' || c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(rest.len());
        let name = rest[..name_end].to_string();
        rest = rest[name_end..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            // A bare name; RapidXML wouldn't print one, but Load only checks
            // presence, so accept it.
            out.push((name, String::new()));
            continue;
        };
        let after_eq = after_eq.trim_start();
        let quote = after_eq
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
            .ok_or_else(|| CampathError::Parse(format!("attribute {name} has no quoted value")))?;
        let value_end = after_eq[1..]
            .find(quote)
            .ok_or_else(|| CampathError::Parse(format!("attribute {name} is not closed")))?;
        out.push((name, after_eq[1..1 + value_end].to_string()));
        rest = after_eq[1 + value_end + 1..].trim_start();
    }
    Ok(out)
}

/// Every `<name ...>` tag body in `s`.
fn tags<'a>(s: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!("<{name}");
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let boundary = after.chars().next();
        if matches!(boundary, Some(c) if c.is_whitespace() || c == '/' || c == '>') {
            let end = after.find('>').unwrap_or(after.len());
            out.push(&after[..end]);
            rest = &after[end..];
        } else {
            rest = after;
        }
    }
    out
}

fn parse_num(name: &str, v: &str) -> Result<f64, CampathError> {
    v.trim()
        .parse::<f64>()
        .map_err(|_| CampathError::Parse(format!("{name}=\"{v}\" is not a number")))
}

fn parse_double_interp(v: &str) -> Result<Option<DoubleInterp>, CampathError> {
    match v.to_ascii_lowercase().as_str() {
        "default" => Ok(None),
        "linear" => Ok(Some(DoubleInterp::Linear)),
        "cubic" => Ok(Some(DoubleInterp::Cubic)),
        _ => Err(CampathError::Parse(format!("unknown interpolation {v}"))),
    }
}

fn parse_quat_interp(v: &str) -> Result<Option<QuatInterp>, CampathError> {
    match v.to_ascii_lowercase().as_str() {
        "default" => Ok(None),
        "slinear" => Ok(Some(QuatInterp::SLinear)),
        "scubic" => Ok(Some(QuatInterp::SCubic)),
        _ => Err(CampathError::Parse(format!("unknown interpolation {v}"))),
    }
}

/// Read campath XML the way `CamPath::Load` does.
pub fn read_campath(xml: &str) -> Result<CampathFile, CampathError> {
    let xml = strip_comments(xml);
    let root = tags(&xml, "campath")
        .into_iter()
        .next()
        .ok_or_else(|| CampathError::Parse("no <campath> element".into()))?;
    let mut file = CampathFile::default();
    for (name, value) in attributes(root)? {
        match name.as_str() {
            "positionInterp" => file.position_interp = parse_double_interp(&value)?,
            "rotationInterp" => file.rotation_interp = parse_quat_interp(&value)?,
            "fovInterp" => file.fov_interp = parse_double_interp(&value)?,
            "offset" => file.offset = parse_num("offset", &value)?,
            "hold" => file.hold = true,
            _ => {}
        }
    }
    for body in tags(&xml, "p") {
        let mut t = None;
        let mut pos = [0.0; 3];
        let mut fov = sightline_core::path::DEFAULT_FOV;
        let (mut roll, mut pitch, mut yaw) = (0.0, 0.0, 0.0);
        let mut q: [Option<f64>; 4] = [None; 4];
        let mut selected = false;
        for (name, value) in attributes(body)? {
            match name.as_str() {
                "t" => t = Some(parse_num("t", &value)?),
                "x" => pos[0] = parse_num("x", &value)?,
                "y" => pos[1] = parse_num("y", &value)?,
                "z" => pos[2] = parse_num("z", &value)?,
                "fov" => fov = parse_num("fov", &value)?,
                "rx" => roll = parse_num("rx", &value)?,
                "ry" => pitch = parse_num("ry", &value)?,
                "rz" => yaw = parse_num("rz", &value)?,
                "qw" => q[0] = Some(parse_num("qw", &value)?),
                "qx" => q[1] = Some(parse_num("qx", &value)?),
                "qy" => q[2] = Some(parse_num("qy", &value)?),
                "qz" => q[3] = Some(parse_num("qz", &value)?),
                "selected" => selected = true,
                _ => {}
            }
        }
        let t = t.ok_or_else(|| CampathError::Parse("a <p> has no t".into()))?;
        let rot = match q {
            [Some(w), Some(x), Some(y), Some(z)] => Quaternion { w, x, y, z },
            _ => Quaternion::from_euler(QEulerAngles { pitch, yaw, roll }),
        };
        file.points.push(CampathPoint {
            t,
            pos,
            rot,
            fov,
            selected,
        });
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate() -> TickRate {
        TickRate::CS2_DEMO
    }

    /// The four keys of the research §1 example.
    fn example() -> CameraPath {
        let mut p = CameraPath::new("example");
        for (t, pos, pitch, yaw, fov) in [
            (100.0, [-1660.0, 400.0, 160.0], 10.0, 45.0, 90.0),
            (101.0, [-1500.0, 520.0, 170.0], 8.0, 30.0, 90.0),
            (102.5, [-1320.0, 580.0, 180.0], 5.0, 10.0, 80.0),
            (104.0, [-1180.0, 560.0, 175.0], 3.0, -15.0, 75.0),
        ] {
            p.insert(CameraKey::from_euler(
                rate().ticks(t),
                pos,
                QEulerAngles {
                    pitch,
                    yaw,
                    roll: 0.0,
                },
                fov,
            ));
        }
        p
    }

    #[test]
    fn writes_hlae_layout() {
        let xml = write_campath(&example(), rate()).unwrap();
        let lines: Vec<&str> = xml.lines().collect();
        assert_eq!(lines[0], "<?xml version=\"1.0\" encoding=\"utf-8\"?>");
        assert_eq!(
            lines[1],
            "<campath positionInterp=\"cubic\" rotationInterp=\"sCubic\" fovInterp=\"cubic\">"
        );
        assert_eq!(lines[2], "\t<points>");
        assert!(lines[3].starts_with("\t\t<!--Points are in Quake coordinates"));
        // The research §1 example's first point, quaternion computed with
        // HLAE's formula.
        // Roll comes back from the quaternion as a tiny negative, which `%f`
        // prints as -0.000000 here and in HLAE's printf alike.
        let first = lines.iter().find(|l| l.starts_with("\t\t<p ")).unwrap();
        assert_eq!(
            first.replace("rx=\"-0.000000\"", "rx=\"0.000000\""),
            "\t\t<p t=\"100.000000\" x=\"-1660.000000\" y=\"400.000000\" z=\"160.000000\" fov=\"90.000000\" rx=\"0.000000\" ry=\"10.000000\" rz=\"45.000000\" qw=\"0.920364\" qx=\"-0.033353\" qy=\"0.080521\" qz=\"0.381227\"/>"
        );
        assert!(xml.ends_with("\t</points>\n</campath>\n"));
    }

    #[test]
    fn hold_and_interp_attributes() {
        let mut p = example();
        p.hold = true;
        p.position_interp = DoubleInterp::Linear;
        p.rotation_interp = QuatInterp::SLinear;
        let xml = write_campath(&p, rate()).unwrap();
        assert!(xml.contains(
            "<campath positionInterp=\"linear\" rotationInterp=\"sLinear\" fovInterp=\"cubic\" hold=\"\">"
        ));
        let back = read_campath(&xml).unwrap();
        assert!(back.hold);
        assert_eq!(back.position_interp, Some(DoubleInterp::Linear));
        assert_eq!(back.rotation_interp, Some(QuatInterp::SLinear));
        assert_eq!(back.fov_interp, Some(DoubleInterp::Cubic));
    }

    #[test]
    fn round_trips() {
        let p = example();
        let back = read_campath(&write_campath(&p, rate()).unwrap())
            .unwrap()
            .to_camera_path("example");
        assert_eq!(back.keys().len(), p.keys().len());
        for (a, b) in p.keys().iter().zip(back.keys()) {
            assert!((a.tick.0 - b.tick.0).abs() < 1e-4);
            for i in 0..3 {
                assert!((a.pos[i] - b.pos[i]).abs() < 1e-6);
            }
            // The file holds 6 decimals, so the quaternion read back is unit to ~1e-6.
            assert!((a.rot.dot(b.rot).abs() - 1.0).abs() < 1e-5);
            assert!((a.fov - b.fov).abs() < 1e-6);
        }
    }

    #[test]
    fn refuses_other_tick_rates_and_empty_paths() {
        let r = TickRate::new(128.0).unwrap();
        assert_eq!(
            write_campath(&example(), r),
            Err(CampathError::TickRate(128.0))
        );
        assert_eq!(
            write_campath(&CameraPath::new("e"), rate()),
            Err(CampathError::Empty)
        );
    }

    #[test]
    fn reads_like_hlae_load() {
        // Defaults when attributes are missing; Euler angles when the
        // quaternion is partial; case-insensitive interpolation names;
        // `default` means unset.
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<campath positionInterp="LINEAR" rotationInterp="default" offset="12.5">
  <points>
    <!-- <p t="999"/> inside a comment is ignored -->
    <p t="1.5"/>
    <p t="2" x="1" y="2" z="3" fov="70" rx="0" ry="0" rz="90" qw="1" selected=""/>
  </points>
</campath>"#;
        let f = read_campath(xml).unwrap();
        assert_eq!(f.position_interp, Some(DoubleInterp::Linear));
        assert_eq!(f.rotation_interp, None);
        assert_eq!(f.fov_interp, None);
        assert_eq!(f.offset, 12.5);
        assert!(!f.hold);
        assert_eq!(f.points.len(), 2);
        assert_eq!(f.points[0].t, 1.5);
        assert_eq!(f.points[0].pos, [0.0; 3]);
        assert_eq!(f.points[0].fov, 90.0);
        assert_eq!(f.points[0].rot, Quaternion::default());
        let yaw90 = Quaternion::from_euler(QEulerAngles {
            pitch: 0.0,
            yaw: 90.0,
            roll: 0.0,
        });
        assert_eq!(f.points[1].rot, yaw90);
        assert!(f.points[1].selected);
        assert_eq!(f.points[1].pos, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn rejects_non_campaths() {
        assert!(read_campath("<foo/>").is_err());
        assert!(read_campath("<campath><points><p x=\"1\"/></points></campath>").is_err());
        assert!(read_campath("<campath><points><p t=\"x\"/></points></campath>").is_err());
    }
}
