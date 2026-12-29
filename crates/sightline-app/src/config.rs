//! Command line and the config file named on it.
//!
//! Paths to demos and maps are always user-configured, never in the repo.
//! A config file is read only when `--config` names it; no file is looked for.
//! `sightline.local.ron` is the usual name (gitignored). Relative paths in it
//! are relative to its own folder:
//!
//! ```ron
//! (
//!     demo: Some("D:/demos/match.dem"),
//!     maps_dir: Some("D:/sightline-maps"),
//!     // Phase 3, all optional: where HLAE, Steam and CS2 are (found
//!     // automatically when left out) and where render folders go.
//!     hlae_dir: Some("C:/Program Files (x86)/HLAE"),
//!     render_dir: Some("D:/sightline-renders"),
//!     // Phase 4, optional: the Source2Viewer-CLI that imports maps (else
//!     // the newest under %LOCALAPPDATA%\Sightline\tools).
//!     source2viewer_cli: Some("D:/tools/Source2Viewer-CLI.exe"),
//! )
//! ```
//!
//! `models_dir` (Phase 8, optional) is where player models exported from
//! CS2 go, `%LOCALAPPDATA%\Sightline\models` by default.
//!
//! `addons_catalog` and `addons_dir` (optional) are for people who make
//! add-ons (docs/addons.md): a list to install from, and a folder of add-ons
//! used as they are.
//!
//! `maps_dir` defaults to `%LOCALAPPDATA%\Sightline\maps`, where the map
//! importer puts its exports ([`default_maps_dir`]).
//!
//! Command-line values win over a project given with `--project`, and the
//! project wins over the file. Render folders go to `--render-dir`, else the
//! project's render output folder, else `render_dir` here, else
//! `%TEMP%\Sightline\renders` ([`Config::render_root`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use sightline_hlae::launch::InstallPaths;
use sightline_hlae::render::default_render_root;

use crate::project::ProjectFile;

macro_rules! usage {
    ($renderers:literal) => {
        concat!(
            "\
Usage: sightline [OPTIONS] [DEMO]

Options:
  --project <FILE>   Project (.sightline) to open: its demo, map and camera paths
  --demo <FILE>      Demo (.dem) to open
  --map <FILE>       Map glTF/GLB to load, overriding the lookup by map name
  --maps-dir <DIR>   Folder of exported map glTFs, looked up by the demo's map name
  --cache-dir <DIR>  Where parsed demos are cached
  --config <FILE>    Config file to read (none is read without this)
  --tick <TICK>      Tick to show when the demo opens
  --screenshot <PNG> Save a screenshot once the demo and map are shown, then quit
  --path-camera      Start looking through the active camera path
  --debug-overlay    Start with the debug overlay (tick, time, pose) shown
  --start-screen     Show the start screen even with --screenshot
  --camera-grid      Start with the angle grid for a selected player shot
  --workspace <w>    Start in the edit or render workspace (for --screenshot)
  --render-tab <t>   Start in the Render workspace on its output, look or
                     advanced tab (for --screenshot)
  --settings <page>  Open Settings on a page (for --screenshot): paths, presets,
                     keys, interface, play or add-ons
  --tour <step>      Show the getting-started tour on one step and stay there
                     (for --screenshot): setup, open-demo, get-map,
                     find-moment, fly, place-keys, preview, record or done
  --render           Record the project's selected POV shot, else its active
                     camera path, through HLAE once the demo is loaded, print
                     the check report, then quit (exit code 1 if the recording
                     fails its checks)
  --render-all       Like --render, but record every camera path and POV shot
                     in the project, in one CS2 launch
  --play-in-cs2      Once the demo is loaded, show the selected POV shot, else
                     the active camera path, in CS2 (Play in CS2; CS2 stays
                     open until closed)
  --test-look        Once the demo is loaded, test the look of the selected POV
                     shot, else the active camera path: 2 s recorded in CS2
                     with its look and plain, then shown (with --screenshot,
                     the result is captured)
  --test-all-looks   Like --test-look, for every ticked path and POV shot
",
            $renderers,
            "  --render-dir <DIR> Where render folders go (default: the project's output
                     folder, else %TEMP%\\Sightline\\renders)
  --import-map       If the map folder has no glTF for the demo's map, export
                     it from CS2 with Source2Viewer-CLI, then load it
  --hlae-check       Open the HLAE window and check HLAE's latest release
                     (the installer's \"Launch Sightline\" box passes this)
  -h, --help         Show this help"
        )
    };
}

/// The options for rendering with an add-on are only in a build that offers
/// it (`addons::ALL_ADDONS`).
#[cfg(feature = "all-addons")]
pub const USAGE: &str = usage!(
    "  --render-with <add-on>
                     Render the selected follow shot, else the active camera
                     path, with an installed add-on once the demo is loaded,
                     then quit (exit code 1 if it fails, 2 if the add-on or a
                     look isn't there or can't be used, 3 if it is
                     cancelled). Takes the add-on's id. CS2 isn't
                     started. With --screenshot, the finished render's window
                     is captured instead
  --render-look <id> Looks for --render-with, by id, with commas between them
                     (default: the add-on's first ones)
  --render-quality <id>
                     Quality for --render-with (default: the add-on's)
  --render-preview   Only a few quick frames
  --render-queue     Every ticked camera path and shot; those the add-on can't
                     render are named and left out
"
);
#[cfg(not(feature = "all-addons"))]
pub const USAGE: &str = usage!("");

/// Command-line arguments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Args {
    pub project: Option<PathBuf>,
    pub demo: Option<PathBuf>,
    pub map: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub tick: Option<f64>,
    pub screenshot: Option<PathBuf>,
    pub path_camera: bool,
    pub debug_overlay: bool,
    /// Show the start screen even when it would be skipped.
    pub start_screen: bool,
    /// Start in the Render workspace (`--workspace render`).
    pub render_workspace: bool,
    pub camera_grid: bool,
    /// The Render workspace's tab at startup (`--render-tab`): "output",
    /// "look" or "advanced".
    pub render_tab: Option<String>,
    /// `--settings <page>`: Settings open on that page.
    pub settings: Option<crate::menu::SettingsPage>,
    /// `--tour <step>`: the getting-started tour, held on that step.
    pub tour: Option<crate::onboarding::Step>,
    pub render: bool,
    pub render_all: bool,
    pub render_dir: Option<PathBuf>,
    /// `--play-in-cs2`: Play the selection once the demo is loaded.
    pub play_in_cs2: bool,
    /// `--test-look`: test the selection's look once the demo is loaded.
    pub test_look: bool,
    /// `--test-all-looks`: test every ticked path and shot.
    pub test_all_looks: bool,
    /// `--render-with` and the options that go with it.
    pub render_with: Option<crate::renderer::AtStart>,
    pub import_map: bool,
    /// Open the HLAE window and check for updates at once.
    pub hlae_check: bool,
    pub help: bool,
}

impl Args {
    /// The command line says what to do with the project, not only to open
    /// it: whoever typed it isn't asked about it again (`asks`). What the
    /// installer registers for a double-click never does.
    pub fn names_the_work(&self) -> bool {
        self.screenshot.is_some()
            || self.render
            || self.render_with.is_some()
            || self.play_in_cs2
            || self.test_look
            || self.test_all_looks
    }

    /// Make every path absolute, for the folder Sightline was started from,
    /// so that they still hold after [`crate::folder::leave`].
    pub fn absolute(mut self) -> Result<Self> {
        for p in [
            &mut self.project,
            &mut self.demo,
            &mut self.map,
            &mut self.maps_dir,
            &mut self.cache_dir,
            &mut self.config,
            &mut self.screenshot,
            &mut self.render_dir,
        ]
        .into_iter()
        .flatten()
        {
            *p = std::path::absolute(&*p)
                .with_context(|| format!("{:?} isn't a usable path", p.display()))?;
        }
        Ok(self)
    }

    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        Self::parse_for(crate::addons::ALL_ADDONS, args)
    }

    /// `all`: with the options for rendering with an add-on.
    fn parse_for(all: bool, args: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let mut out = Self::default();
        let mut with = crate::renderer::AtStart::default();
        let mut it = args.into_iter();
        while let Some(arg) = it.next() {
            let flag = arg.to_string_lossy();
            const RENDERERS: [&str; 5] = [
                "--render-with",
                "--render-look",
                "--render-quality",
                "--render-preview",
                "--render-queue",
            ];
            if !all && RENDERERS.contains(&flag.as_ref()) {
                bail!("unknown option {flag}\n\n{USAGE}");
            }
            let slot = match flag.as_ref() {
                "-h" | "--help" => {
                    out.help = true;
                    continue;
                }
                "--path-camera" => {
                    out.path_camera = true;
                    continue;
                }
                "--start-screen" => {
                    out.start_screen = true;
                    continue;
                }
                "--camera-grid" => {
                    out.camera_grid = true;
                    continue;
                }
                "--workspace" => {
                    let w = it.next().map(|v| v.to_string_lossy().to_lowercase());
                    out.render_workspace = match w.as_deref() {
                        Some("render") => true,
                        Some("edit") => false,
                        _ => bail!(
                            "--workspace needs edit or render

{USAGE}"
                        ),
                    };
                    continue;
                }
                "--render-tab" => {
                    let t = it.next().map(|v| v.to_string_lossy().to_lowercase());
                    match t.as_deref() {
                        Some(t @ ("output" | "look" | "advanced")) => {
                            out.render_tab = Some(t.to_owned());
                            out.render_workspace = true;
                        }
                        _ => bail!(
                            "--render-tab needs output, look or advanced

{USAGE}"
                        ),
                    }
                    continue;
                }
                "--settings" => {
                    let p = it.next().map(|v| v.to_string_lossy().to_lowercase());
                    let names = crate::menu::SettingsPage::NAMES;
                    match names.iter().find(|(n, _)| Some(*n) == p.as_deref()) {
                        Some((_, page)) => out.settings = Some(*page),
                        None => bail!(
                            "--settings needs one of: {}\n\n{USAGE}",
                            names.map(|(n, _)| n).join(", ")
                        ),
                    }
                    continue;
                }
                "--tour" => {
                    let t = it.next().map(|v| v.to_string_lossy().to_lowercase());
                    match t.as_deref().and_then(crate::onboarding::Step::from_name) {
                        Some(s) => out.tour = Some(s),
                        None => bail!(
                            "--tour needs one of: {}

{USAGE}",
                            crate::onboarding::step_names()
                        ),
                    }
                    continue;
                }
                "--debug-overlay" => {
                    out.debug_overlay = true;
                    continue;
                }
                "--render" => {
                    out.render = true;
                    continue;
                }
                "--render-all" => {
                    out.render = true;
                    out.render_all = true;
                    continue;
                }
                "--import-map" => {
                    out.import_map = true;
                    continue;
                }
                "--play-in-cs2" => {
                    out.play_in_cs2 = true;
                    continue;
                }
                "--render-preview" => {
                    with.preview = true;
                    continue;
                }
                "--render-queue" => {
                    with.queue = true;
                    continue;
                }
                "--render-with" | "--render-look" | "--render-quality" => {
                    let v = it.next();
                    let v = v.with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?;
                    let v = v.to_string_lossy();
                    match flag.as_ref() {
                        "--render-with" => with.renderer = v.trim().to_lowercase(),
                        "--render-quality" => with.quality = Some(v.trim().to_owned()),
                        _ => with.looks.extend(v.split(',').map(|l| l.trim().to_owned())),
                    }
                    continue;
                }
                "--test-look" => {
                    out.test_look = true;
                    continue;
                }
                "--test-all-looks" => {
                    out.test_all_looks = true;
                    continue;
                }
                "--hlae-check" => {
                    out.hlae_check = true;
                    continue;
                }
                "--render-dir" => &mut out.render_dir,
                "--project" => &mut out.project,
                "--demo" => &mut out.demo,
                "--map" => &mut out.map,
                "--maps-dir" => &mut out.maps_dir,
                "--cache-dir" => &mut out.cache_dir,
                "--config" => &mut out.config,
                "--screenshot" => &mut out.screenshot,
                "--tick" => {
                    let v = it.next().with_context(|| {
                        format!(
                            "--tick needs a value

{USAGE}"
                        )
                    })?;
                    let v = v.to_string_lossy();
                    let t: f64 = v
                        .parse()
                        .ok()
                        .filter(|t: &f64| t.is_finite())
                        .with_context(|| format!("--tick {v} is not a number"))?;
                    out.tick = Some(t);
                    continue;
                }
                f if f.starts_with('-') => bail!("unknown option {f}\n\n{USAGE}"),
                _ => {
                    if out.demo.is_some() {
                        bail!("more than one demo given\n\n{USAGE}");
                    }
                    out.demo = Some(PathBuf::from(arg));
                    continue;
                }
            };
            let value = it
                .next()
                .with_context(|| format!("{flag} needs a value\n\n{USAGE}"))?;
            *slot = Some(PathBuf::from(value));
        }
        if out.render && out.screenshot.is_some() {
            bail!("--render and --screenshot can't be used together\n\n{USAGE}");
        }
        if (out.test_look || out.test_all_looks) && (out.render || out.play_in_cs2) {
            bail!("--test-look can't be used with --render or --play-in-cs2\n\n{USAGE}");
        }
        with.quit = out.screenshot.is_none();
        let alone = crate::renderer::AtStart {
            quit: with.quit,
            ..Default::default()
        };
        if !with.renderer.is_empty() {
            if out.render || out.play_in_cs2 || out.test_look || out.test_all_looks {
                bail!("--render-with can't be used with a CS2 render, test or play\n\n{USAGE}");
            }
            if with.queue && with.preview {
                bail!("--render-queue and --render-preview can't be used together\n\n{USAGE}");
            }
            out.render_with = Some(with);
        } else if with != alone {
            bail!("--render-with is missing\n\n{USAGE}");
        }
        if out.play_in_cs2 && (out.render || out.screenshot.is_some()) {
            bail!("--play-in-cs2 can't be used with --render or --screenshot\n\n{USAGE}");
        }
        Ok(out)
    }
}

/// Contents of the config file. Every field is optional.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub demo: Option<PathBuf>,
    pub map: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    pub models_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    pub hlae_dir: Option<PathBuf>,
    pub steam_dir: Option<PathBuf>,
    pub cs2_exe: Option<PathBuf>,
    pub render_dir: Option<PathBuf>,
    pub source2viewer_cli: Option<PathBuf>,
    pub addons_catalog: Option<PathBuf>,
    pub addons_dir: Option<PathBuf>,
}

impl FileConfig {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(ron::from_str(text)?)
    }

    /// The file at `path`, its relative paths resolved against its folder.
    fn read(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut file = Self::parse(&text).with_context(|| format!("reading {}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new(""));
        for p in [
            &mut file.demo,
            &mut file.map,
            &mut file.maps_dir,
            &mut file.models_dir,
            &mut file.cache_dir,
            &mut file.hlae_dir,
            &mut file.steam_dir,
            &mut file.cs2_exe,
            &mut file.render_dir,
            &mut file.source2viewer_cli,
            &mut file.addons_catalog,
            &mut file.addons_dir,
        ]
        .into_iter()
        .flatten()
        {
            *p = dir.join(&*p);
        }
        Ok(file)
    }

    /// Take each path this file doesn't give from the user's settings.
    pub fn fill_from(&mut self, user: &crate::settings::UserPaths) {
        let fill = |slot: &mut Option<PathBuf>, from: &Option<PathBuf>| {
            if slot.is_none() {
                slot.clone_from(from);
            }
        };
        fill(&mut self.maps_dir, &user.maps_dir);
        fill(&mut self.hlae_dir, &user.hlae_dir);
        fill(&mut self.steam_dir, &user.steam_dir);
        fill(&mut self.cs2_exe, &user.cs2_exe);
        fill(&mut self.render_dir, &user.render_dir);
        fill(&mut self.source2viewer_cli, &user.source2viewer_cli);
    }
}

/// Settings after merging the file and the command line.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Config {
    pub demo: Option<PathBuf>,
    pub map: Option<PathBuf>,
    pub maps_dir: Option<PathBuf>,
    /// Where exported player models go (Phase 8), the `models://` asset
    /// source: `models_dir` from the file, else [`default_models_dir`].
    pub models_dir: Option<PathBuf>,
    pub cache_dir: Option<PathBuf>,
    /// Tick to show when the first demo opens (command line only).
    pub start_tick: Option<f64>,
    /// The config file that was read, if any.
    pub source: Option<PathBuf>,
    /// The project opened at startup (`--project`), if any.
    pub project: Option<PathBuf>,
    /// Start in the path camera (command line only).
    pub path_camera: bool,
    /// Start with the debug overlay shown (command line only).
    pub debug_overlay: bool,
    /// The Render workspace's tab at startup (`--render-tab`).
    pub render_tab: Option<String>,
    /// Render the active path headless, then quit (command line only).
    pub render: bool,
    /// With `render`: every path, not just the active one.
    pub render_all: bool,
    /// HLAE, Steam and CS2 overrides (file only).
    pub installs: InstallPaths,
    /// `--render-dir`, which wins over the project's output folder.
    pub render_dir_cli: Option<PathBuf>,
    /// `render_dir` from the file, else the default; used when the project
    /// names no output folder.
    pub render_dir: PathBuf,
    /// Folder registered as the `map://` asset source. Fixed at startup
    /// (Bevy asset sources can't be added later): the explicit map's
    /// folder, else `maps_dir`. A map can only load from inside it.
    pub map_root: Option<PathBuf>,
    /// Source2Viewer-CLI for the map importer (file only).
    pub source2viewer_cli: Option<PathBuf>,
    /// Import the demo's map if it's missing (command line only).
    pub import_map: bool,
    /// A list of add-ons, and a folder of local copies (file only).
    pub addons_catalog: Option<PathBuf>,
    pub addons_dir: Option<PathBuf>,
}

impl Config {
    /// Where render folders go: `--render-dir`, else the project's output
    /// folder, else the file's `render_dir`, else the default.
    pub fn render_root(&self, output_dir: Option<&Path>) -> PathBuf {
        self.render_dir_cli
            .clone()
            .or_else(|| output_dir.map(Path::to_path_buf))
            .unwrap_or_else(|| self.render_dir.clone())
    }

    /// Read the `--config` file (if one is named), then the startup project's
    /// demo and map, then the command line on top. Paths from the user's
    /// settings (Settings > Paths) fill whatever the file leaves out.
    pub fn load(
        args: &Args,
        project: Option<&ProjectFile>,
        user: &crate::settings::UserPaths,
    ) -> Result<Self> {
        let mut file = match &args.config {
            Some(path) => FileConfig::read(path)?,
            None => FileConfig::default(),
        };
        file.fill_from(user);
        Ok(Self::merge(file, project, args, args.config.clone()))
    }

    fn merge(
        file: FileConfig,
        project: Option<&ProjectFile>,
        args: &Args,
        source: Option<PathBuf>,
    ) -> Self {
        let from_project =
            |f: fn(&ProjectFile) -> &Option<PathBuf>| project.and_then(|p| f(p).clone());
        let mut cfg = Self {
            demo: args
                .demo
                .clone()
                .or_else(|| from_project(|p| &p.demo))
                .or(file.demo),
            map: args
                .map
                .clone()
                .or_else(|| from_project(|p| &p.map))
                .or(file.map),
            maps_dir: args
                .maps_dir
                .clone()
                .or(file.maps_dir)
                .or_else(default_maps_dir),
            models_dir: file.models_dir.or_else(default_models_dir),
            cache_dir: args.cache_dir.clone().or(file.cache_dir),
            start_tick: args.tick,
            source,
            project: args.project.clone(),
            path_camera: args.path_camera,
            debug_overlay: args.debug_overlay,
            render_tab: args.render_tab.clone(),
            render: args.render,
            render_all: args.render_all,
            installs: InstallPaths {
                hlae_dir: file.hlae_dir,
                steam_dir: file.steam_dir,
                cs2_exe: file.cs2_exe,
            },
            render_dir_cli: args.render_dir.clone(),
            render_dir: file.render_dir.unwrap_or_else(default_render_root),
            map_root: None,
            source2viewer_cli: file.source2viewer_cli,
            import_map: args.import_map,
            addons_catalog: file.addons_catalog,
            addons_dir: file.addons_dir,
        };
        cfg.map_root = match &cfg.map {
            Some(m) => Some(m.parent().map(Path::to_path_buf).unwrap_or_default()),
            None => cfg.maps_dir.clone(),
        };
        cfg
    }

    /// `path` relative to [`Config::map_root`], if it lies inside it.
    pub fn map_relative(&self, path: &Path) -> Option<PathBuf> {
        let rel = path.strip_prefix(self.map_root.as_ref()?).ok()?;
        (!rel.as_os_str().is_empty()).then(|| rel.to_path_buf())
    }
}

/// Where the map for `map_name` lives, relative to [`Config::map_root`].
/// An explicit `map` wins (if it lies inside the root); otherwise look in
/// the root for `<name>.glb`, `<name>.gltf`, `<name>/<name>.glb`,
/// `<name>/<name>.gltf`.
pub fn find_map(cfg: &Config, map_name: &str) -> Option<PathBuf> {
    if let Some(m) = &cfg.map {
        return cfg.map_relative(m);
    }
    let dir = cfg.map_root.as_ref()?;
    if map_name.is_empty() || map_name.contains(['/', '\\', ':']) || map_name.contains("..") {
        return None;
    }
    [
        PathBuf::from(format!("{map_name}.glb")),
        PathBuf::from(format!("{map_name}.gltf")),
        Path::new(map_name).join(format!("{map_name}.glb")),
        Path::new(map_name).join(format!("{map_name}.gltf")),
    ]
    .into_iter()
    .find(|rel| dir.join(rel).is_file())
}

/// `%LOCALAPPDATA%\Sightline\maps`, the map folder when none is set.
pub fn default_maps_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Sightline").join("maps"))
}

/// `%LOCALAPPDATA%\Sightline\models`, beside the default map folder: the
/// player models folder when none is set.
pub fn default_models_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Sightline").join("models"))
}

/// `map://` asset path for a map file relative to the source folder.
pub fn map_asset_path(rel: &Path) -> String {
    format!("map://{}", rel.to_string_lossy().replace('\\', "/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    fn args(list: &[&str]) -> Result<Args> {
        Args::parse_for(true, list.iter().map(OsString::from))
    }

    #[test]
    fn a_double_click_only_opens_the_project() {
        let wxs = include_str!("../../../tools/installer/sightline.wxs");
        assert_eq!(wxs.matches("<Verb ").count(), 1);
        let verb = wxs.split("<Verb ").nth(1).unwrap();
        let verb = verb.split("/>").next().unwrap();
        assert!(
            verb.contains(r#"Argument="--project &quot;%1&quot;""#),
            "{verb}"
        );
        // A file's name is one value there, whatever it looks like.
        for file in [r"C:\a b.sightline", "--render"] {
            let a = args(&["--project", file]).unwrap();
            assert!(!a.names_the_work());
            let project = Some(file.into());
            assert_eq!(
                a,
                Args {
                    project,
                    ..Args::default()
                }
            );
        }
        for work in [
            &["--render"][..],
            &["--render-all"],
            &["--render-with", "x"],
            &["--screenshot", "x.png"],
            &["--play-in-cs2"],
            &["--test-look"],
            &["--test-all-looks"],
        ] {
            assert!(args(work).unwrap().names_the_work(), "{work:?}");
        }
    }

    #[test]
    fn rendering_with_an_add_on_isnt_offered_yet() {
        let public = |l: &[&str]| Args::parse_for(false, l.iter().map(OsString::from));
        assert!(public(&["--render"]).is_ok());
        for flag in ["--render-with", "--render-look", "--render-preview"] {
            let e = public(&[flag, "tool"]).unwrap_err().to_string();
            assert!(e.contains("unknown option"), "{e}");
        }
        assert_eq!(USAGE.contains("add-on once"), crate::addons::ALL_ADDONS);
        assert!(USAGE.contains("\n  --render-dir <DIR> Where"));
    }

    #[test]
    fn parses_flags_and_positional_demo() {
        let a = args(&["--maps-dir", "m", "x.dem"]).unwrap();
        assert_eq!(a.demo, Some(PathBuf::from("x.dem")));
        assert_eq!(a.maps_dir, Some(PathBuf::from("m")));
        assert!(args(&["--demo"]).is_err());
        assert!(args(&["--nope"]).is_err());
        assert!(args(&["a.dem", "b.dem"]).is_err());
        assert!(args(&["-h"]).unwrap().help);
        assert_eq!(args(&["--tick", "1234.5"]).unwrap().tick, Some(1234.5));
        assert!(args(&["--tick", "soon"]).is_err());
        assert!(args(&["--tick", "NaN"]).is_err());
        let a = args(&["--render", "--debug-overlay", "--render-dir", "r"]).unwrap();
        assert!(a.render && a.debug_overlay);
        assert_eq!(a.render_dir, Some(PathBuf::from("r")));
        assert!(!a.render_all);
        let a = args(&["--render-with", "tool", "--render-look", "night, film"]).unwrap();
        let b = a.render_with.unwrap();
        assert!(b.quit && !b.preview && b.renderer == "tool" && b.looks == ["night", "film"]);
        let a = args(&["--render-with", "tool", "--screenshot", "x.png"]).unwrap();
        assert!(!a.render_with.unwrap().quit);
        assert!(args(&["--render-with", "tool", "--render"]).is_err());
        assert!(args(&["--render-look", "night"]).is_err());
        let a = args(&["--render-all"]).unwrap();
        assert!(a.render && a.render_all);
        assert!(args(&["--render", "--screenshot", "x.png"]).is_err());
        assert!(args(&["--render-all", "--screenshot", "x.png"]).is_err());
        assert!(args(&["--play-in-cs2"]).unwrap().play_in_cs2);
        assert!(args(&["--test-look"]).unwrap().test_look);
        assert!(args(&["--test-all-looks"]).unwrap().test_all_looks);
        assert!(args(&["--test-look", "--render"]).is_err());
        assert!(args(&["--test-look", "--screenshot", "x.png"]).is_ok());
        assert!(args(&["--play-in-cs2", "--render"]).is_err());
        assert!(args(&["--play-in-cs2", "--screenshot", "x.png"]).is_err());
        assert!(args(&["--workspace", "Render"]).unwrap().render_workspace);
        assert!(!args(&["--workspace", "edit"]).unwrap().render_workspace);
        assert!(args(&["--workspace", "queue"]).is_err());
        assert!(args(&["--workspace"]).is_err());
        assert_eq!(
            args(&["--tour", "Place-Keys"]).unwrap().tour,
            Some(crate::onboarding::Step::PlaceKeys)
        );
        assert!(args(&["--tour", "later"]).is_err());
        assert!(args(&["--tour"]).is_err());
        let a = args(&["--render-tab", "Look"]).unwrap();
        assert!(a.render_workspace);
        assert_eq!(a.render_tab.as_deref(), Some("look"));
        assert!(args(&["--render-tab", "video"]).is_err());
    }

    #[test]
    fn the_config_file_is_read_only_when_named() {
        let dir = TestDir::new("config-file");
        let file = dir.join("sightline.local.ron");
        let text = r#"(hlae_dir: Some("H"), models_dir: Some("D:/models"))"#;
        std::fs::write(&file, text).unwrap();
        let load = |list: &[&str]| {
            Config::load(
                &args(list).unwrap(),
                None,
                &crate::settings::UserPaths::default(),
            )
        };
        let named = load(&["--config", &file.to_string_lossy()]).unwrap();
        assert_eq!(named.installs.hlae_dir, Some(dir.join("H")));
        assert_eq!(named.models_dir, Some(PathBuf::from("D:/models")));
        assert_eq!(named.source, Some(file));
        let none = load(&[]).unwrap();
        assert_eq!(
            (none.installs, none.source),
            (InstallPaths::default(), None)
        );
        assert!(load(&["--config", &dir.join("gone.ron").to_string_lossy()]).is_err());
    }

    #[test]
    fn arguments_hold_from_any_folder() {
        let list = [
            "--project",
            "p.sightline",
            "--map",
            "D:/m.glb",
            "--maps-dir",
            "maps",
            "--cache-dir",
            "c",
            "--config",
            "a.ron",
            "--screenshot",
            "s.png",
            "--render-dir",
            "r",
            "x.dem",
        ];
        let a = args(&list).unwrap().absolute().unwrap();
        let here = std::env::current_dir().unwrap();
        assert_eq!(a.project, Some(here.join("p.sightline")));
        assert_eq!(a.demo, Some(here.join("x.dem")));
        for p in [
            a.map,
            a.maps_dir,
            a.cache_dir,
            a.config,
            a.screenshot,
            a.render_dir,
        ] {
            assert!(p.as_ref().is_some_and(|p| p.is_absolute()), "{p:?}");
        }
    }

    #[test]
    fn command_line_wins_over_file() {
        let file =
            FileConfig::parse(r#"(demo: Some("file.dem"), maps_dir: Some("maps"))"#).unwrap();
        let cfg = Config::merge(file, None, &args(&["cli.dem"]).unwrap(), None);
        assert_eq!(cfg.demo, Some(PathBuf::from("cli.dem")));
        assert_eq!(cfg.maps_dir, Some(PathBuf::from("maps")));
        assert!(FileConfig::parse("(typo: None)").is_err());
        assert_eq!(FileConfig::parse("()").unwrap(), FileConfig::default());
        assert_eq!(cfg.render_root(None), default_render_root());
        assert_eq!(
            cfg.render_root(Some(Path::new("proj"))),
            PathBuf::from("proj")
        );
        assert_eq!(cfg.installs, InstallPaths::default());

        let file = FileConfig::parse(
            r#"(hlae_dir: Some("H"), cs2_exe: Some("c.exe"), render_dir: Some("file-r"))"#,
        )
        .unwrap();
        let cfg = Config::merge(file, None, &args(&["--render-dir", "cli-r"]).unwrap(), None);
        assert_eq!(cfg.installs.hlae_dir, Some(PathBuf::from("H")));
        assert_eq!(cfg.installs.cs2_exe, Some(PathBuf::from("c.exe")));
        assert_eq!(cfg.installs.steam_dir, None);
        assert_eq!(
            cfg.render_root(Some(Path::new("proj"))),
            PathBuf::from("cli-r")
        );
        let cfg = Config::merge(
            FileConfig::parse(r#"(render_dir: Some("file-r"))"#).unwrap(),
            None,
            &args(&[]).unwrap(),
            None,
        );
        assert_eq!(cfg.render_root(None), PathBuf::from("file-r"));
        assert_eq!(
            cfg.render_root(Some(Path::new("proj"))),
            PathBuf::from("proj")
        );
    }

    #[test]
    fn project_sits_between_command_line_and_file() {
        let file = FileConfig::parse(r#"(demo: Some("file.dem"), map: Some("file.glb"))"#).unwrap();
        let project = ProjectFile::new(Some(PathBuf::from("project.dem")), None, Vec::new());
        let a = args(&["--project", "p.sightline", "--map", "cli.glb"]).unwrap();
        let cfg = Config::merge(file, Some(&project), &a, None);
        assert_eq!(cfg.demo, Some(PathBuf::from("project.dem")));
        assert_eq!(cfg.map, Some(PathBuf::from("cli.glb")));
        assert_eq!(cfg.project, Some(PathBuf::from("p.sightline")));
    }

    #[test]
    fn finds_maps_by_name() {
        let dir = TestDir::new("maps");
        std::fs::create_dir_all(dir.join("de_b")).unwrap();
        std::fs::write(dir.join("de_a.glb"), b"").unwrap();
        std::fs::write(dir.join("de_b").join("de_b.gltf"), b"").unwrap();
        let cfg = Config {
            maps_dir: Some(dir.to_path_buf()),
            map_root: Some(dir.to_path_buf()),
            ..Config::default()
        };
        assert_eq!(find_map(&cfg, "de_a"), Some(PathBuf::from("de_a.glb")));
        assert_eq!(
            find_map(&cfg, "de_b"),
            Some(Path::new("de_b").join("de_b.gltf"))
        );
        assert_eq!(find_map(&cfg, "de_c"), None);
        assert_eq!(find_map(&cfg, "../de_a"), None);
        assert_eq!(
            map_asset_path(&Path::new("de_b").join("x.gltf")),
            "map://de_b/x.gltf"
        );

        let explicit = Config {
            map: Some(dir.join("de_a.glb")),
            ..cfg
        };
        assert_eq!(
            find_map(&explicit, "anything"),
            Some(PathBuf::from("de_a.glb"))
        );
        // A map outside the root can't load.
        let outside = Config {
            map: Some(std::env::temp_dir().join("elsewhere.glb")),
            ..explicit.clone()
        };
        assert_eq!(find_map(&outside, "anything"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
