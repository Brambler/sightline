//! What a render shows besides the scene: HUD, kill feed, viewmodel, the
//! look of the map and the things hidden while recording (research §17,
//! §22.3-22.5, §22.13).
//!
//! This is data only. `sightline_hlae::render::look` turns it into the cvars
//! and HLAE commands a shot sets, and puts back after it. It lives here, not
//! in `sightline-hlae`, because camera paths and POV shots carry their own
//! [`Visuals`].
//!
//! A [`VisualPreset`] never holds a player: "highlight the POV player" and
//! "only their kills" are resolved from the shot when it renders.

use serde::{Deserialize, Serialize};

use crate::crosshair::Crosshair;
use crate::grade::ColourGrade;

/// What of CS2's HUD is recorded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum HudMode {
    /// `cl_drawhud 0`, `cl_drawhud_force_deathnotices -1`.
    #[default]
    Hidden,
    /// `cl_drawhud 0`, `cl_drawhud_force_deathnotices 1`: only the kill
    /// feed.
    KillFeed,
    /// `cl_drawhud 1`, `cl_draw_only_deathnotices 1`: the crosshair and
    /// the kill feed ("used for moviemaking"). CS2's centre alerts are
    /// hidden, as in every HUD but the game's (research §12).
    CrosshairKillFeed,
    /// Leave the HUD as CS2, the configs and the commands have it.
    Game,
}

impl HudMode {
    pub const ALL: [Self; 4] = [
        Self::Hidden,
        Self::KillFeed,
        Self::CrosshairKillFeed,
        Self::Game,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Hidden => "Hidden",
            Self::KillFeed => "Kill feed only",
            Self::CrosshairKillFeed => "Crosshair and kill feed",
            Self::Game => "As CS2 has it",
        }
    }

    /// Whether the kill feed is drawn, so its options matter.
    pub fn shows_kill_feed(self) -> bool {
        self != Self::Hidden
    }
}

/// The radar (`cl_drawhud_force_radar`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Radar {
    /// Leave it to the HUD (the cvar isn't set).
    #[default]
    Game,
    /// `1`: drawn even with the HUD off.
    Shown,
    /// `-1`: never drawn.
    Hidden,
}

impl Radar {
    pub const ALL: [Self; 3] = [Self::Game, Self::Shown, Self::Hidden];

    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "With the HUD",
            Self::Shown => "Always",
            Self::Hidden => "Never",
        }
    }
}

/// The kill feed in a POV shot (`mirv_deathmsg`, research §22.13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KillFeed {
    /// Draw the POV player's notices as the local player's
    /// (`mirv_deathmsg localPlayer x<SteamID64>`). POV shots only.
    pub highlight_pov: bool,
    /// Block every notice the POV player isn't the killer of
    /// (`filter add attackerMatch=!x<SteamID64> block=1`). POV shots only.
    pub only_pov_kills: bool,
    /// Seconds a notice stays (`mirv_deathmsg lifetime`); `None` = CS2's.
    pub lifetime: Option<f64>,
}

impl Default for KillFeed {
    fn default() -> Self {
        Self {
            highlight_pov: true,
            only_pov_kills: false,
            lifetime: None,
        }
    }
}

/// Which hand the viewmodel is in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hand {
    /// The game's (`*`).
    #[default]
    Game,
    Right,
    Left,
}

impl Hand {
    pub const ALL: [Self; 3] = [Self::Game, Self::Right, Self::Left];

    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "The game's",
            Self::Right => "Right",
            Self::Left => "Left",
        }
    }
}

/// The gun in a POV shot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Viewmodel {
    /// Off sets `r_drawviewmodel 0`.
    pub shown: bool,
    /// Use [`offset`](Self::offset) and [`fov`](Self::fov)
    /// (`mirv_viewmodel set x y z fov hand`, `enabled 1`); else the game's.
    pub custom: bool,
    pub offset: [f64; 3],
    pub fov: f64,
    pub hand: Hand,
}

/// The largest viewmodel FOV CS2 allows (HLAE `ViewModel.cpp`).
pub const MAX_VIEWMODEL_FOV: f64 = 68.0;

impl Default for Viewmodel {
    fn default() -> Self {
        // HLAE's own example, `mirv_viewmodel set 2 2.5 -2 68 0`.
        Self {
            shown: true,
            custom: false,
            offset: [2.0, 2.5, -2.0],
            fov: MAX_VIEWMODEL_FOV,
            hand: Hand::Game,
        }
    }
}

/// The sky (`mirv_sky`, research §23.9). The preview can't show it: map
/// exports have no sky.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sky {
    /// The map's own.
    #[default]
    Map,
    /// Black ([`BLACK_SKY`]); `r_drawskybox 0` showed no change in a POV
    /// take (research §23.8), this did (§23.9).
    Off,
    /// Another of CS2's compiled sky materials, by its path in
    /// `pak01_dir.vpk` (`materials/skybox/<name>.vmat_c`).
    Swap(String),
}

/// The sky material [`Sky::Off`] swaps in.
pub const BLACK_SKY: &str = "materials/skybox/sky_black.vmat_c";

/// Where CS2 keeps its sky materials in `pak01_dir.vpk`.
pub const SKY_FOLDER: &str = "materials/skybox/";

impl Sky {
    /// The material `mirv_sky material` gets, if any.
    pub fn material(&self) -> Option<&str> {
        match self {
            Self::Map => None,
            Self::Off => Some(BLACK_SKY),
            Self::Swap(m) => Some(m),
        }
    }

    /// "Map's own", "Off (black)", or the material's file name without
    /// folder and extension ("sky_de_dust2").
    pub fn label(&self) -> String {
        match self {
            Self::Map => "Map's own".into(),
            Self::Off => "Off (black)".into(),
            Self::Swap(m) => sky_name(m).into(),
        }
    }
}

/// "materials/skybox/sky_de_dust2.vmat_c" → "sky_de_dust2".
pub fn sky_name(material: &str) -> &str {
    let file = material.rsplit('/').next().unwrap_or(material);
    file.strip_suffix(".vmat_c").unwrap_or(file)
}

/// Whether `material` can go on a console line as it is: a relative path
/// of letters, digits, `_`, `-`, `.` and `/`, ending in `.vmat_c`, with no
/// `..`. Anything else is never sent.
pub fn sky_material_ok(material: &str) -> bool {
    material.ends_with(".vmat_c")
        && !material.starts_with('/')
        && !material.contains("..")
        && material
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
}

/// Exposure: CS2's auto exposure, or pinned so brightness doesn't pump
/// during a clip (research §23.8).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Exposure {
    #[default]
    Auto,
    /// `mat_tonemap_force_min` and `mat_tonemap_force_max` both set to
    /// this. Higher is brighter (3 was clearly brighter on de_inferno).
    Fixed(f64),
}

/// The crosshair a POV shot shows (F1, research §23.8, §23.12). Camera
/// paths have none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrosshairChoice {
    /// The player's own, drawn by CS2 when the HUD mode shows it.
    #[default]
    Own,
    /// No crosshair: CS2's is hidden.
    None,
    /// CS2's is hidden and Sightline draws this one on the frames after
    /// CS2 closes (needs FFmpeg).
    Drawn(Crosshair),
}

impl CrosshairChoice {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Own => "Player's own",
            Self::None => "None",
            Self::Drawn(_) => "Drawn by Sightline",
        }
    }
}

/// The value [`Exposure::Fixed`] starts at.
pub const DEFAULT_FIXED_EXPOSURE: f64 = 1.0;
/// The range the UI offers for [`Exposure::Fixed`].
pub const EXPOSURE_RANGE: std::ops::RangeInclusive<f64> = 0.1..=4.0;

/// Depth of field, drawn in CS2 by ReShade's CinematicDOF on HLAE's depth
/// (research §33). Off by default; ReShade is loaded only for shots that
/// have it on.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DepthOfField {
    pub on: bool,
    /// The distance in focus, in Source units from the camera.
    pub focus: f64,
    /// How strong the blur is, 0 (slight) to 1 (strong).
    pub blur: f64,
}

/// The focus distances CinematicDOF can reach in CS2, in Source units
/// (`sightline_hlae::reshade::FOCUS_RANGE_UNITS`, research §33.5).
pub const DOF_FOCUS_RANGE: std::ops::RangeInclusive<f64> = 11.0..=5_400.0;

impl Default for DepthOfField {
    fn default() -> Self {
        Self {
            on: false,
            focus: 300.0,
            blur: 0.5,
        }
    }
}

impl DepthOfField {
    /// The focus and blur as used: clamped to their ranges, a value that
    /// isn't a number taken as the default.
    pub fn sanitized(&self) -> Self {
        let d = Self::default();
        let fix = |v: f64, r: &std::ops::RangeInclusive<f64>, or: f64| {
            if v.is_finite() {
                v.clamp(*r.start(), *r.end())
            } else {
                or
            }
        };
        Self {
            on: self.on,
            focus: fix(self.focus, &DOF_FOCUS_RANGE, d.focus),
            blur: fix(self.blur, &(0.0..=1.0), d.blur),
        }
    }
}

/// Everything a render shows besides the scene. Every field has a default,
/// so older files still load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisualSettings {
    pub hud: HudMode,
    pub radar: Radar,
    pub kill_feed: KillFeed,
    pub viewmodel: Viewmodel,
    /// `mirv_noflash 1`: no white-out from flashbangs. Set before the
    /// shot's seek, since HLAE scales the flash only as the demo sends it
    /// (research §22.13).
    pub no_flash: bool,
    /// The sky material.
    pub sky: Sky,
    /// `mirv_sky color R G B A`: tint the sky (and the clouds in it) this
    /// colour. `None` = untinted.
    pub sky_tint: Option<[u8; 3]>,
    /// The sky's brightness, 0-1 (`mirv_sky color`'s A / 255); 1 = the
    /// map's.
    pub sky_brightness: f64,
    /// Off: `mirv_sky clouds draw 0`. Only maps with separate cloud
    /// layers; de_inferno's clouds are part of its sky (research §23.9).
    pub sky_clouds: bool,
    /// `fog_override 1`, `fog_enable 0`.
    pub no_fog: bool,
    pub exposure: Exposure,
    /// `cl_disable_postprocessing 1`. No visible change on normal frames;
    /// a flash or smoke haze turns dark brown instead of white (research
    /// §22.13).
    pub no_post_processing: bool,
    /// Names and team markers over players
    /// (`cl_drawhud_force_teamid_overhead -1`).
    pub hide_overhead: bool,
    /// The name under the crosshair (`hud_showtargetid 0`), when the HUD
    /// draws it.
    pub hide_target_id: bool,
    /// Player outlines through walls (`spec_show_xray 0`).
    pub hide_xray: bool,
    /// CS2's build number and date (`r_show_build_info 0`, research §16).
    pub hide_build_info: bool,
    /// The FPS and ping readouts (`cl_hud_telemetry_*_show 0`).
    pub hide_telemetry: bool,
    /// The demo playback bar and the TrueView row.
    pub hide_demo_panels: bool,
    /// Show players as "Player 1", "Player 2", ... everywhere the game
    /// draws a name (`mirv_replace_name byXuid`).
    pub replace_names: bool,
    /// POV shots only.
    pub crosshair: CrosshairChoice,
    /// Brightness, contrast, saturation and a LUT, put on by FFmpeg after
    /// CS2 closes (research §23.13).
    pub grade: ColourGrade,
    /// Depth of field through ReShade (research §33).
    pub dof: DepthOfField,
}

impl Default for VisualSettings {
    fn default() -> Self {
        Self {
            hud: HudMode::default(),
            radar: Radar::default(),
            kill_feed: KillFeed::default(),
            viewmodel: Viewmodel::default(),
            no_flash: false,
            sky: Sky::Map,
            sky_tint: None,
            sky_brightness: 1.0,
            sky_clouds: true,
            no_fog: false,
            exposure: Exposure::Auto,
            no_post_processing: false,
            hide_overhead: true,
            hide_target_id: true,
            hide_xray: true,
            hide_build_info: true,
            hide_telemetry: true,
            hide_demo_panels: true,
            replace_names: false,
            crosshair: CrosshairChoice::Own,
            grade: ColourGrade::default(),
            dof: DepthOfField::default(),
        }
    }
}

impl VisualSettings {
    /// The settings that are on whose effect hasn't been checked in CS2
    /// yet (research §22.13), for the render checklist. The HUD modes,
    /// radar, kill feed options, viewmodel, sky swap and tint, fog,
    /// exposure and replaced names were checked on 2026-12-02, no flash
    /// and no post-processing on 2026-12-03 at real flashbangs; clouds off
    /// had no cloud layer to act on (research §23.9); depth of field in
    /// renders, Play in CS2, follow shots and switched on mid-batch on
    /// 2026-12-21 (research §33.13). `pov`: the shot is a POV shot; the
    /// crosshair options act only then.
    pub fn untested(&self, pov: bool) -> Vec<&'static str> {
        let mut out = Vec::new();
        if !self.sky_clouds {
            out.push("clouds off");
        }
        if pov && self.hides_game_crosshair(pov) && self.hud == HudMode::Game {
            out.push("crosshair off with the game HUD");
        }
        if let Some(c) = self.drawn_crosshair(pov) {
            out.extend(c.unchecked());
        }
        out
    }

    /// Whether CS2's crosshair is hidden for this shot (a POV shot with a
    /// crosshair other than the player's own).
    pub fn hides_game_crosshair(&self, pov: bool) -> bool {
        pov && self.crosshair != CrosshairChoice::Own
    }

    /// The HUD mode CS2 records with: "crosshair and kill feed" becomes
    /// "kill feed only" when CS2's crosshair is hidden. [`HudMode::Game`]
    /// stays and gets `crosshair 0` instead.
    pub fn recorded_hud(&self, pov: bool) -> HudMode {
        match self.hud {
            HudMode::CrosshairKillFeed if self.hides_game_crosshair(pov) => HudMode::KillFeed,
            hud => hud,
        }
    }

    /// The crosshair Sightline draws after recording, if any.
    pub fn drawn_crosshair(&self, pov: bool) -> Option<&Crosshair> {
        match &self.crosshair {
            CrosshairChoice::Drawn(c) if pov => Some(c),
            _ => None,
        }
    }
}

/// Visual settings with the preset they came from, if any. A project keeps
/// the copy, so it renders the same on a PC without that preset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Visuals {
    pub preset: Option<String>,
    pub settings: VisualSettings,
}

impl Visuals {
    pub fn from_preset(p: &VisualPreset) -> Self {
        Self {
            preset: Some(p.name.clone()),
            settings: p.settings.clone(),
        }
    }

    /// The preset's name, with "(changed)" when the settings no longer
    /// match `presets`' copy of it. Settings from no preset that match one
    /// get its name; others are "Custom".
    pub fn label(&self, presets: &[VisualPreset]) -> String {
        match &self.preset {
            None => presets
                .iter()
                .find(|p| p.settings == self.settings)
                .map_or_else(|| "Custom".into(), |p| p.name.clone()),
            Some(name) => match presets.iter().find(|p| &p.name == name) {
                Some(p) if p.settings == self.settings => name.clone(),
                _ => format!("{name} (changed)"),
            },
        }
    }
}

/// A named set of visual settings (`settings.ron`, or built in).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisualPreset {
    pub name: String,
    pub settings: VisualSettings,
}

/// The presets every install has. Users' own presets can't take these
/// names.
pub fn built_in_presets() -> Vec<VisualPreset> {
    let clean = VisualSettings::default();
    let frag = VisualSettings {
        hud: HudMode::CrosshairKillFeed,
        kill_feed: KillFeed {
            highlight_pov: true,
            only_pov_kills: true,
            lifetime: None,
        },
        ..VisualSettings::default()
    };
    let game = VisualSettings {
        hud: HudMode::Game,
        ..VisualSettings::default()
    };
    vec![
        VisualPreset {
            name: "Clean".into(),
            settings: clean,
        },
        VisualPreset {
            name: "Frag clip".into(),
            settings: frag,
        },
        VisualPreset {
            name: "Game HUD".into(),
            settings: game,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_hide_what_renders_hid_before() {
        let v = VisualSettings::default();
        assert_eq!(v.hud, HudMode::Hidden);
        assert!(v.hide_overhead && v.hide_xray && v.hide_build_info);
        assert!(v.hide_telemetry && v.hide_demo_panels);
        assert!(!v.replace_names && !v.no_flash && v.sky == Sky::Map);
        assert!(v.sky_clouds && v.sky_tint.is_none() && v.sky_brightness == 1.0);
        assert_eq!(v.exposure, Exposure::Auto);
        assert!(v.untested(true).is_empty(), "the default is all tested");
    }

    #[test]
    fn depth_of_field_is_off_by_default_and_kept_in_range() {
        let v = VisualSettings::default();
        assert!(!v.dof.on);
        let d = DepthOfField {
            on: true,
            focus: f64::NAN,
            blur: 7.0,
        }
        .sanitized();
        assert_eq!((d.on, d.focus, d.blur), (true, 300.0, 1.0));
        let d = DepthOfField {
            on: true,
            focus: 1.0,
            blur: -1.0,
        }
        .sanitized();
        assert_eq!((d.focus, d.blur), (*DOF_FOCUS_RANGE.start(), 0.0));
        // Checked in CS2 (research §33.13): no longer listed.
        let mut v = VisualSettings::default();
        v.dof.on = true;
        assert!(v.untested(true).is_empty());
        assert!(v.untested(false).is_empty());
    }

    #[test]
    fn untested_lists_only_what_acts() {
        // Everything checked in CS2 stays off the list.
        let mut v = VisualSettings {
            hud: HudMode::CrosshairKillFeed,
            radar: Radar::Hidden,
            sky: Sky::Swap("materials/skybox/sky_de_dust2.vmat_c".into()),
            sky_tint: Some([255, 0, 0]),
            sky_brightness: 0.3,
            no_fog: true,
            exposure: Exposure::Fixed(2.0),
            replace_names: true,
            no_flash: true,
            no_post_processing: true,
            ..Default::default()
        };
        v.kill_feed.only_pov_kills = true;
        v.kill_feed.lifetime = Some(2.0);
        v.viewmodel.custom = true;
        assert!(v.untested(true).is_empty());
        v.sky_clouds = false;
        let all = ["clouds off"];
        assert_eq!(v.untested(true), all);
        assert_eq!(v.untested(false), all);
    }

    #[test]
    fn a_chosen_crosshair_hides_the_games_in_pov_shots_only() {
        let mut v = VisualSettings {
            hud: HudMode::CrosshairKillFeed,
            ..Default::default()
        };
        assert_eq!(v.recorded_hud(true), HudMode::CrosshairKillFeed);
        assert!(v.untested(true).is_empty());
        v.crosshair = CrosshairChoice::None;
        assert_eq!(v.recorded_hud(true), HudMode::KillFeed);
        assert_eq!(v.recorded_hud(false), HudMode::CrosshairKillFeed);
        assert!(v.drawn_crosshair(true).is_none());
        v.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        assert_eq!(v.drawn_crosshair(true), Some(&Crosshair::default()));
        assert!(v.drawn_crosshair(false).is_none());
        // The default crosshair is the checked kind.
        assert!(v.untested(true).is_empty());
        let odd = Crosshair {
            thickness: 3,
            outline: crate::crosshair::Outline::Half,
            ..Crosshair::default()
        };
        v.crosshair = CrosshairChoice::Drawn(odd);
        assert_eq!(
            v.untested(true),
            [
                "drawn crosshair's half outline",
                "drawn crosshair's odd thickness"
            ]
        );
        assert!(v.untested(false).is_empty());
        v.hud = HudMode::Game;
        assert_eq!(v.recorded_hud(true), HudMode::Game);
        assert_eq!(
            v.untested(true),
            [
                "crosshair off with the game HUD",
                "drawn crosshair's half outline",
                "drawn crosshair's odd thickness"
            ]
        );
    }

    #[test]
    fn older_files_fill_in_defaults() {
        let v: VisualSettings = serde_json::from_str(r#"{"hud":"KillFeed"}"#).unwrap();
        assert_eq!(v.hud, HudMode::KillFeed);
        assert!(v.hide_xray);
        assert!(v.kill_feed.highlight_pov);
    }

    #[test]
    fn label_names_the_preset_and_notes_changes() {
        let presets = built_in_presets();
        let mut v = Visuals::from_preset(&presets[1]);
        assert_eq!(v.label(&presets), "Frag clip");
        v.settings.no_flash = true;
        assert_eq!(v.label(&presets), "Frag clip (changed)");
        assert_eq!(Visuals::default().label(&presets), "Clean");
        let mut odd = Visuals::default();
        odd.settings.sky = Sky::Off;
        assert_eq!(odd.label(&presets), "Custom");
    }

    #[test]
    fn older_files_without_sky_or_exposure_load() {
        // Before F2 a file had `no_sky`, now ignored.
        let v: VisualSettings = serde_json::from_str(r#"{"no_sky":true,"no_fog":true}"#).unwrap();
        assert_eq!(v.sky, Sky::Map);
        assert!(v.no_fog && v.sky_clouds && v.sky_brightness == 1.0);
        let v: VisualSettings = serde_json::from_str(
            r#"{"sky":{"Swap":"materials/skybox/sky_de_nuke.vmat_c"},"exposure":{"Fixed":2.5}}"#,
        )
        .unwrap();
        assert_eq!(v.sky.label(), "sky_de_nuke");
        assert_eq!(v.exposure, Exposure::Fixed(2.5));
    }

    #[test]
    fn sky_materials_are_checked_before_they_reach_the_console() {
        assert!(sky_material_ok(BLACK_SKY));
        assert!(sky_material_ok("materials/skybox/sky_de_dust2.vmat_c"));
        for bad in [
            "materials/skybox/sky.vmat",
            "/materials/skybox/sky.vmat_c",
            "materials/../x.vmat_c",
            "materials/skybox/a b.vmat_c",
            "materials/skybox/a;quit.vmat_c",
            "materials/skybox/a\"b.vmat_c",
            "materials\\skybox\\a.vmat_c",
        ] {
            assert!(!sky_material_ok(bad), "{bad}");
        }
        assert_eq!(Sky::Off.material(), Some(BLACK_SKY));
        assert_eq!(Sky::Map.material(), None);
        assert_eq!(sky_name("sky_x.vmat_c"), "sky_x");
    }

    #[test]
    fn built_in_names_are_unique() {
        let p = built_in_presets();
        for (i, a) in p.iter().enumerate() {
            assert!(p[i + 1..].iter().all(|b| b.name != a.name));
        }
        assert_eq!(p[0].settings, VisualSettings::default());
    }
}
