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

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::crosshair::Crosshair;
use crate::grade::ColourGrade;
use crate::preset_link::Place;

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

/// The kill feed (`mirv_deathmsg`, research §22.13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KillFeed {
    /// Draw the POV player's notices as the local player's
    /// (`mirv_deathmsg localPlayer x<SteamID64>`). POV shots only.
    pub highlight_pov: bool,
    /// Block every notice the POV player isn't the killer of
    /// (`filter add attackerMatch=!x<SteamID64> block=1`). POV shots only.
    pub only_pov_kills: bool,
    /// Leave out who assisted: no assister's name, "+" or flash-assist icon
    /// (`filter add assisterId=-1 assistedflash=0`). Every shot that shows
    /// the kill feed. Checked in CS2 on 2026-12-29 (research §22.13).
    pub hide_assists: bool,
    /// Seconds a notice stays (`mirv_deathmsg lifetime`); `None` = CS2's.
    pub lifetime: Option<f64>,
}

impl Default for KillFeed {
    fn default() -> Self {
        Self {
            highlight_pov: true,
            only_pov_kills: false,
            hide_assists: false,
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
    /// radar, other kill feed options, viewmodel, sky swap and tint, fog,
    /// exposure and replaced names were checked on 2026-12-02, no flash
    /// and no post-processing on 2026-12-03 at real flashbangs; clouds off
    /// had no cloud layer to act on (research §23.9); depth of field in
    /// renders, Play in CS2, follow shots and switched on mid-batch on
    /// 2026-12-21 (research §33.13); hidden assists on 2026-12-29. `pov`:
    /// the shot is a POV shot; the crosshair options act only then.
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

    /// Whether a `kind` shot with these settings shows anything of the HUD:
    /// the HUD itself, a radar shown without it, or a drawn crosshair.
    pub fn shows_hud(&self, kind: TakeKind) -> bool {
        self.hud != HudMode::Hidden
            || self.radar == Radar::Shown
            || self.drawn_crosshair(kind == TakeKind::Pov).is_some()
    }

    /// The crosshair Sightline draws after recording, if any.
    pub fn drawn_crosshair(&self, pov: bool) -> Option<&Crosshair> {
        match &self.crosshair {
            CrosshairChoice::Drawn(c) if pov => Some(c),
            _ => None,
        }
    }
}

/// The kinds of shot the project's "Show on" tells apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakeKind {
    /// Through the player's eyes.
    Pov,
    /// A camera that follows the player.
    Follow,
    /// A camera path.
    Path,
}

impl TakeKind {
    pub const ALL: [Self; 3] = [Self::Pov, Self::Follow, Self::Path];

    /// As "Show on" lists it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Pov => "POV shots",
            Self::Follow => "Follow shots",
            Self::Path => "Camera paths",
        }
    }
}

/// Which kinds of shot show the HUD of the project's look (project version
/// 6). A kind that is off gets [`Visuals::resolve`]'s look without a HUD.
///
/// The default is **all on**, because that is what a file without the
/// field means: a project or a preset from before it showed the HUD
/// everywhere, and must go on doing so. What a new project starts with is
/// [`ShowOn::NEW_PROJECT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShowOn {
    pub pov: bool,
    pub follow: bool,
    pub paths: bool,
}

impl Default for ShowOn {
    fn default() -> Self {
        Self::ALL
    }
}

impl ShowOn {
    pub const ALL: Self = Self {
        pov: true,
        follow: true,
        paths: true,
    };

    /// POV shots only: new projects and the built-in presets but "Game
    /// HUD".
    pub const NEW_PROJECT: Self = Self {
        pov: true,
        follow: false,
        paths: false,
    };

    pub fn on(self, kind: TakeKind) -> bool {
        match kind {
            TakeKind::Pov => self.pov,
            TakeKind::Follow => self.follow,
            TakeKind::Path => self.paths,
        }
    }

    pub fn on_mut(&mut self, kind: TakeKind) -> &mut bool {
        match kind {
            TakeKind::Pov => &mut self.pov,
            TakeKind::Follow => &mut self.follow,
            TakeKind::Path => &mut self.paths,
        }
    }

    fn is_all(&self) -> bool {
        *self == Self::ALL
    }
}

/// Visual settings with the preset they came from, if any. A project keeps
/// the copy, so it renders the same on a PC without that preset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Visuals {
    pub preset: Option<String>,
    pub settings: VisualSettings,
    /// The project's look only: a path's or shot's own look ignores it.
    #[serde(skip_serializing_if = "ShowOn::is_all")]
    pub show_on: ShowOn,
    /// The preset as it was when this copy was taken (project version 6),
    /// which tells a customised copy from one whose preset was saved over
    /// since ([`crate::preset_link`]). `None` in older files, and without a
    /// preset. Never rendered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<PresetCopy>,
}

impl Visuals {
    /// What a new project starts with. Not `default()`, which is what a
    /// file that leaves something out means ([`ShowOn`]).
    pub fn new_project() -> Self {
        Self {
            show_on: ShowOn::NEW_PROJECT,
            ..Self::default()
        }
    }

    /// The project's look set to a preset.
    pub fn from_preset(p: &VisualPreset) -> Self {
        Self {
            preset: Some(p.name.clone()),
            settings: p.settings.clone(),
            show_on: p.show_on,
            from: Some(PresetCopy::of(p)),
        }
    }

    /// A path's or shot's own look set to a preset, without its "Show on".
    pub fn own_from_preset(p: &VisualPreset) -> Self {
        Self {
            show_on: ShowOn::default(),
            ..Self::from_preset(p)
        }
    }

    /// The project's look copied as a `kind` shot's own: what the shot
    /// shows now, so taking the copy changes nothing. Without the HUD the
    /// preset has, it is no copy of the preset.
    pub fn own_copy(&self, kind: TakeKind) -> Self {
        let settings = self.resolve(None, kind).into_owned();
        let whole = settings == self.settings;
        Self {
            preset: self.preset.clone().filter(|_| whole),
            settings,
            show_on: ShowOn::default(),
            from: self.from.clone().filter(|_| whole),
        }
    }

    /// The look a `kind` shot gets when this is the project's: `own`, the
    /// shot's own look, if it has one, else the project's, without its HUD,
    /// radar and crosshair when "Show on" is off for that kind. **Every
    /// use of the project's look goes through here** (recording, Play in
    /// CS2, Test look, the HUD mock-up, the checklist, pictures for
    /// add-ons), so they can't disagree.
    pub fn resolve<'a>(
        &'a self,
        own: Option<&'a Visuals>,
        kind: TakeKind,
    ) -> Cow<'a, VisualSettings> {
        if let Some(own) = own {
            return Cow::Borrowed(&own.settings);
        }
        if !self.hides_hud(kind) {
            return Cow::Borrowed(&self.settings);
        }
        Cow::Owned(VisualSettings {
            hud: HudMode::Hidden,
            radar: Radar::Hidden,
            crosshair: CrosshairChoice::Own,
            ..self.settings.clone()
        })
    }

    /// Whether "Show on" takes something off the screen of a `kind` shot:
    /// the kind is off, and the look has something to hide there.
    pub fn hides_hud(&self, kind: TakeKind) -> bool {
        !self.show_on.on(kind) && self.settings.shows_hud(kind)
    }

    /// Whether this project look is `p`: the same settings, and the same
    /// "Show on" wherever that makes a difference.
    pub fn is_preset(&self, p: &VisualPreset) -> bool {
        self.is_look(&p.settings, p.show_on)
    }

    pub(crate) fn is_look(&self, settings: &VisualSettings, show_on: ShowOn) -> bool {
        self.settings == *settings
            && TakeKind::ALL
                .iter()
                .all(|&k| self.show_on.on(k) == show_on.on(k) || !self.settings.shows_hud(k))
    }

    /// A path's or shot's own look by its preset's name, and how it stands
    /// against `presets`' copy of it ([`crate::preset_link::Link`]).
    /// Settings from no preset that match one get its name; others are
    /// "Custom".
    pub fn label(&self, presets: &[VisualPreset]) -> String {
        self.name_by(presets, Place::Own)
    }

    /// [`label`](Self::label) for the project's look, where "Show on"
    /// counts too ([`is_preset`](Self::is_preset)).
    pub fn project_label(&self, presets: &[VisualPreset]) -> String {
        self.name_by(presets, Place::Project)
    }

    /// What the inspector of a `kind` shot without its own look says it
    /// uses: "Project's (Frag clip), HUD off for camera paths".
    pub fn project_line(&self, presets: &[VisualPreset], kind: TakeKind) -> String {
        let mut line = format!("Project's ({})", self.project_label(presets));
        if self.hides_hud(kind) {
            line += match kind {
                TakeKind::Pov => ", HUD off for POV shots",
                TakeKind::Follow => ", HUD off for follow shots",
                TakeKind::Path => ", HUD off for camera paths",
            };
        }
        line
    }

    fn name_by(&self, presets: &[VisualPreset], place: Place) -> String {
        match &self.preset {
            None => presets
                .iter()
                .find(|p| self.equals(p, place))
                .map_or_else(|| "Custom".into(), |p| p.name.clone()),
            Some(name) => match self.link(presets, place).words() {
                Some(words) => format!("{name} ({words})"),
                None => name.clone(),
            },
        }
    }
}

/// What the id of a preset from before ids starts with.
pub const OLD_PRESET_ID: &str = "old-";

/// A preset as it was when a look was copied from it.
///
/// The whole settings, not a checksum or a version number: a setting a
/// later Sightline adds gets the same default here and in the copy, so an
/// untouched copy stays untouched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PresetCopy {
    /// [`VisualPreset::id`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub settings: VisualSettings,
    #[serde(skip_serializing_if = "ShowOn::is_all")]
    pub show_on: ShowOn,
}

impl PresetCopy {
    pub fn of(p: &VisualPreset) -> Self {
        Self {
            id: p.id.clone(),
            settings: p.settings.clone(),
            show_on: p.show_on,
        }
    }
}

/// A named set of visual settings (`settings.ron`, or built in).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisualPreset {
    pub name: String,
    pub settings: VisualSettings,
    /// Missing in presets saved before it: all on, as they showed then.
    #[serde(default, skip_serializing_if = "ShowOn::is_all")]
    pub show_on: ShowOn,
    /// Tells it from another preset with the same name. Given to a preset
    /// when it is first saved and kept when it is saved over. One from
    /// before ids gets one from what it holds when the settings are read
    /// ([`OLD_PRESET_ID`]); the built-in ones have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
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
            hide_assists: true,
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
            show_on: ShowOn::NEW_PROJECT,
            id: None,
        },
        VisualPreset {
            name: "Frag clip".into(),
            settings: frag,
            show_on: ShowOn::NEW_PROJECT,
            id: None,
        },
        VisualPreset {
            name: "Game HUD".into(),
            settings: game,
            show_on: ShowOn::ALL,
            id: None,
        },
    ]
}

impl VisualPreset {
    /// Whether it is Sightline's own; the user can't save over those.
    pub fn is_built_in(&self) -> bool {
        built_in_presets()
            .iter()
            .any(|p| p.name.eq_ignore_ascii_case(&self.name))
    }
}

/// The built-in presets as Sightline 0.1.2 to 0.1.9 had them, all without
/// "Show on": a copy equal to one of these, and not to today's, is an
/// untouched copy of an older version. **Add the old one here when a
/// built-in preset, or a default it relies on, changes.**
pub fn former_built_in_presets() -> Vec<VisualPreset> {
    let preset = |name: &str, settings| VisualPreset {
        name: name.into(),
        settings,
        show_on: ShowOn::ALL,
        id: None,
    };
    vec![
        preset("Clean", VisualSettings::default()),
        preset(
            "Frag clip",
            VisualSettings {
                hud: HudMode::CrosshairKillFeed,
                kill_feed: KillFeed {
                    highlight_pov: true,
                    only_pov_kills: true,
                    lifetime: None,
                    hide_assists: false,
                },
                ..VisualSettings::default()
            },
        ),
        preset(
            "Game HUD",
            VisualSettings {
                hud: HudMode::Game,
                ..VisualSettings::default()
            },
        ),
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
    fn hide_assists_is_off_unless_chosen() {
        assert!(!KillFeed::default().hide_assists);
        // On in the built-in Frag clip only.
        for p in built_in_presets() {
            let on = p.name == "Frag clip";
            assert_eq!(p.settings.kill_feed.hide_assists, on, "{}", p.name);
        }
        // A project or preset from before the choice, even one made from
        // Frag clip, stays off and otherwise keeps what it had.
        let old: VisualPreset = serde_json::from_str(
            r#"{"name":"Mine","settings":{"hud":"CrosshairKillFeed","kill_feed":
            {"highlight_pov":true,"only_pov_kills":true,"lifetime":2.0}}}"#,
        )
        .unwrap();
        let k = &old.settings.kill_feed;
        assert!(!k.hide_assists);
        assert!(k.highlight_pov && k.only_pov_kills);
        assert_eq!(k.lifetime, Some(2.0));
        // Chosen, it's saved and read back.
        let mut v = old.settings;
        v.kill_feed.hide_assists = true;
        let back: VisualSettings =
            serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn hidden_assists_were_checked_in_cs2() {
        let mut v = VisualSettings::default();
        for hud in HudMode::ALL {
            v.hud = hud;
            for pov in [true, false] {
                v.kill_feed.hide_assists = false;
                let off = v.untested(pov);
                v.kill_feed.hide_assists = true;
                assert_eq!(v.untested(pov), off, "{hud:?} {pov}");
            }
        }
    }

    #[test]
    fn label_names_the_preset_and_notes_changes() {
        let presets = built_in_presets();
        let mut v = Visuals::from_preset(&presets[1]);
        assert_eq!(v.label(&presets), "Frag clip");
        v.settings.no_flash = true;
        assert_eq!(v.label(&presets), "Frag clip (customised)");
        assert_eq!(Visuals::default().label(&presets), "Clean");
        let mut odd = Visuals::default();
        odd.settings.sky = Sky::Off;
        assert_eq!(odd.label(&presets), "Custom");
    }

    fn frag_clip() -> Visuals {
        Visuals::from_preset(&built_in_presets()[1])
    }

    /// Everything "Show on" may take away, on; and the rest changed, to
    /// see that it stays.
    fn busy() -> VisualSettings {
        VisualSettings {
            hud: HudMode::CrosshairKillFeed,
            radar: Radar::Shown,
            crosshair: CrosshairChoice::Drawn(Crosshair::default()),
            sky: Sky::Off,
            no_fog: true,
            exposure: Exposure::Fixed(2.0),
            grade: ColourGrade {
                saturation: 0.5,
                ..ColourGrade::default()
            },
            dof: DepthOfField {
                on: true,
                ..DepthOfField::default()
            },
            ..VisualSettings::default()
        }
    }

    #[test]
    fn a_kind_that_is_off_loses_the_hud_and_nothing_else() {
        for kind in TakeKind::ALL {
            let mut project = Visuals {
                settings: busy(),
                ..Visuals::default()
            };
            assert_eq!(*project.resolve(None, kind), busy(), "all on: {kind:?}");
            *project.show_on.on_mut(kind) = false;
            for other in TakeKind::ALL {
                assert_eq!(project.hides_hud(other), other == kind);
            }
            let v = project.resolve(None, kind);
            assert!(!v.shows_hud(kind), "{kind:?}");
            assert_eq!((v.hud, v.radar), (HudMode::Hidden, Radar::Hidden));
            assert!(v.drawn_crosshair(true).is_none());
            assert!(v.untested(true).is_empty());
            let back = VisualSettings {
                hud: busy().hud,
                radar: busy().radar,
                crosshair: busy().crosshair,
                ..v.into_owned()
            };
            assert_eq!(back, busy(), "the rest of the look stays");
        }
    }

    #[test]
    fn the_frag_clip_shows_on_pov_shots_only() {
        let project = frag_clip();
        assert_eq!(*project.resolve(None, TakeKind::Pov), project.settings);
        for kind in [TakeKind::Follow, TakeKind::Path] {
            assert_eq!(project.resolve(None, kind).hud, HudMode::Hidden);
        }
        let game = Visuals::from_preset(&built_in_presets()[2]);
        for kind in TakeKind::ALL {
            assert_eq!(game.resolve(None, kind).hud, HudMode::Game);
        }
    }

    #[test]
    fn a_shots_own_look_ignores_show_on() {
        // The project's switches don't reach it, nor do any it carries.
        let nothing = ShowOn {
            pov: false,
            follow: false,
            paths: false,
        };
        let mut project = frag_clip();
        project.show_on = nothing;
        let mut own = frag_clip();
        own.show_on = nothing;
        for kind in TakeKind::ALL {
            assert_eq!(*project.resolve(Some(&own), kind), own.settings);
        }
        let own = Visuals::own_from_preset(&built_in_presets()[1]);
        assert_eq!(own.show_on, ShowOn::ALL);
        assert_eq!(own.label(&built_in_presets()), "Frag clip");
    }

    #[test]
    fn a_copy_of_the_projects_look_shows_what_the_shot_showed() {
        let project = frag_clip();
        for kind in TakeKind::ALL {
            let own = project.own_copy(kind);
            assert_eq!(own.show_on, ShowOn::ALL);
            assert_eq!(
                project.resolve(Some(&own), kind),
                project.resolve(None, kind)
            );
        }
        assert_eq!(
            project.own_copy(TakeKind::Pov).label(&built_in_presets()),
            "Frag clip"
        );
        let hidden = project.own_copy(TakeKind::Path);
        assert_eq!((&hidden.preset, &hidden.from), (&None, &None));
    }

    #[test]
    fn nothing_to_hide_changes_nothing() {
        // Clean has no HUD: no switch matters, for the look or its name.
        let mut v = Visuals::new_project();
        for kind in TakeKind::ALL {
            assert!(!v.hides_hud(kind));
            assert_eq!(*v.resolve(None, kind), v.settings);
            assert_eq!(
                v.project_line(&built_in_presets(), kind),
                "Project's (Clean)"
            );
        }
        v.show_on = ShowOn::ALL;
        assert_eq!(v.project_label(&built_in_presets()), "Clean");
        // A drawn crosshair shows in POV shots even with the HUD off.
        v.settings.crosshair = CrosshairChoice::Drawn(Crosshair::default());
        v.show_on = ShowOn {
            pov: false,
            follow: false,
            paths: false,
        };
        assert!(v.hides_hud(TakeKind::Pov));
        assert!(!v.hides_hud(TakeKind::Follow) && !v.hides_hud(TakeKind::Path));
        assert!(
            v.resolve(None, TakeKind::Pov)
                .drawn_crosshair(true)
                .is_none()
        );
        // And so does a radar that is always shown.
        v.settings = VisualSettings {
            radar: Radar::Shown,
            ..VisualSettings::default()
        };
        assert_eq!(v.resolve(None, TakeKind::Path).radar, Radar::Hidden);
    }

    #[test]
    fn the_inspector_says_when_the_hud_is_off() {
        let presets = built_in_presets();
        let v = frag_clip();
        assert_eq!(
            v.project_line(&presets, TakeKind::Pov),
            "Project's (Frag clip)"
        );
        assert_eq!(
            v.project_line(&presets, TakeKind::Path),
            "Project's (Frag clip), HUD off for camera paths"
        );
        assert_eq!(
            v.project_line(&presets, TakeKind::Follow),
            "Project's (Frag clip), HUD off for follow shots"
        );
    }

    #[test]
    fn older_files_show_the_hud_on_every_kind() {
        // Missing altogether, missing beside `settings`, and in part.
        let old: Visuals = serde_json::from_str("{}").unwrap();
        assert_eq!(old.show_on, ShowOn::ALL);
        let old: Visuals = serde_json::from_str(
            r#"{"preset":"Frag clip","settings":{"hud":"CrosshairKillFeed","kill_feed":
                {"highlight_pov":true,"only_pov_kills":true,"lifetime":null}}}"#,
        )
        .unwrap();
        for kind in TakeKind::ALL {
            assert_eq!(old.resolve(None, kind).hud, HudMode::CrosshairKillFeed);
        }
        // It isn't today's Frag clip, which hides it on two kinds.
        assert_eq!(
            old.project_label(&built_in_presets()),
            "Frag clip (older version)"
        );
        let part: ShowOn = serde_json::from_str(r#"{"paths":false}"#).unwrap();
        assert!(part.pov && part.follow && !part.paths);
        let saved: VisualPreset =
            serde_json::from_str(r#"{"name":"Mine","settings":{"hud":"KillFeed"}}"#).unwrap();
        assert_eq!(saved.show_on, ShowOn::ALL);
    }

    #[test]
    fn show_on_is_saved_and_all_on_is_left_out() {
        let new = Visuals::new_project();
        assert_eq!(new.show_on, ShowOn::NEW_PROJECT);
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains(r#""show_on":{"pov":true,"follow":false,"paths":false}"#));
        assert_eq!(serde_json::from_str::<Visuals>(&text).unwrap(), new);
        let text = serde_json::to_string(&Visuals::default()).unwrap();
        assert!(!text.contains("show_on"));
        let mut p = built_in_presets().remove(1);
        let text = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<VisualPreset>(&text).unwrap(), p);
        p.show_on = ShowOn::ALL;
        assert!(!serde_json::to_string(&p).unwrap().contains("show_on"));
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
