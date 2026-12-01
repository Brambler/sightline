<p align="center">
  <img src="assets/branding/sightline-logo.svg" alt="Sightline" width="480">
</p>

Sightline is a Windows desktop app for planning cinematic camera paths on
Counter-Strike 2 demos. You open a `.dem`, scrub a 3D recreation of the match,
place camera keyframes, watch the shot play back, and then hand the path to
[HLAE](https://github.com/advancedfx/advancedfx), which records it in-game.

## Yes, this is vibe-coded

Almost all of the code here was written by an AI (Claude) under one person's
direction, a phase at a time. Nobody hand-wrote it line by line, and you should
know that before you trust it.

Here is what holds it together:

- **HLAE's own math.** The path preview is tested against reference values
  produced by HLAE's own C++ interpolation code, built from a pinned commit
  (`tools/hlae-golden`).
- **Sources for every claim.** Each file format, console command and launch
  argument Sightline relies on is written up with links to its source in
  [`docs/research.md`](docs/research.md).
- **Checked renders.** Every render is compared frame by frame with Sightline's
  own preview, and the result shows as pass or fail.

Even so, expect rough edges. Read the code before you rely on it for anything
important.

## Why it exists

Making a cinematic in CS2 usually means sitting in the game: typing
`mirv_campath` commands, recording, watching the result, nudging a keyframe and
recording again. Every attempt costs a demo seek and a render.

Sightline moves that trial and error out of the game. You build the path in a
3D view of the match, with the map, the players, grenades and the timeline in
front of you. The preview uses HLAE's own interpolation, so what you see is what
HLAE will play. By the time CS2 starts, the shot is already right, and you
record it once.

## What it does

- Opens a CS2 demo and shows it in 3D:
  - the map (Sightline can export it from your CS2 install);
  - players, with posed agent models;
  - grenades, smokes and fires;
  - rounds and kills on the timeline.
- Lets you build camera paths from keyframes (position, rotation, FOV at a demo
  tick):
  - fly the camera and press K;
  - drag keys in the viewport or along the timeline;
  - aim them with the gizmo;
  - choose linear or cubic smoothing.
- Previews the path through the path camera, framed to the render's aspect ratio.
- Exports an HLAE campath, or records directly:
  - **Render in CS2** launches the game through HLAE, plays the demo, records
    the path and checks the frames;
  - **Render all paths** does every path in one launch.
- Hides the HUD, names, X-ray and the demo bar while recording, and puts CS2's
  settings back afterwards.
- Installs or updates HLAE for you. It checks the download's size, its SHA-256
  and HLAE's OpenPGP signature before running it.

## What you need

- Windows 10 or 11 (64-bit) and a GPU that runs Vulkan or DirectX 12.
- Counter-Strike 2. The demo must be from the current game patch, because CS2
  refuses older ones.
- [HLAE](https://github.com/advancedfx/advancedfx) 2.190.0 or newer, for
  recording. Sightline can install it.
- Optional:
  - [Source2Viewer-CLI](https://github.com/ValveResourceFormat/ValveResourceFormat/releases),
    to export maps and player models from your CS2 install. Put it in
    `%LOCALAPPDATA%\Sightline\tools\<any folder>\`. Sightline never downloads it.
  - HLAE's separate "HLAE FFMPEG" package, for the MP4/ProRes formats and for
    turning image sequences into video.

> **CS2 is always started with `-insecure`** when Sightline records. That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This is deliberate and can't be switched off.

## Getting started

### Install

Download `Sightline-<version>-x64.msi` from the
[latest release](../../releases/latest) and run it. It installs for all users,
so Windows asks for permission (UAC). The installer isn't code-signed yet, so
SmartScreen may say it "protected your PC": choose **More info > Run anyway**.

Every release is built from this repository by GitHub Actions
(`.github/workflows/release.yml`). Each one comes with a `.sha256` file so you
can check the download.

### Or build it yourself

You need Rust 1.97.1 or newer:

```powershell
cargo run --release -p sightline-app
```

To build the MSI yourself you also need WiX Toolset v3.14:

```powershell
powershell -ExecutionPolicy Bypass -File tools\installer\build.ps1
```

### Your first shot

1. On the start screen, pick a demo. It lists CS2's replays folder, Downloads
   and any folders you add. You can also drop a `.dem` on the window.
2. If the map is missing, click the **Map** chip in the status bar and choose
   **Import from CS2**.
3. Scrub to the moment you want. Fly with right-drag and WASD, and press **K**
   to add a keyframe. Move along the timeline and add more.
4. Press **Tab** to look through the path camera, and play it back.
5. Click **Render…**, work through the checklist, then click **Start render in
   CS2**.

**? Controls** over the viewport lists every key. Settings > Keys rebinds them.

## Command line

`--help` lists everything. The common options:

```powershell
sightline --demo <file.dem> [--tick <tick>] [--maps-dir <dir>]
sightline --project <file.sightline> [--path-camera]
sightline --project <file.sightline> --render        # record the active path, exit 0/1
sightline --project <file.sightline> --render-all    # record every path
sightline --demo <file.dem> --import-map
sightline --hlae-check
```

## Your files and privacy

- **Demos contain player names and SteamIDs.** Sightline's caches stay on your
  machine, in `%LOCALAPPDATA%\Sightline`.
- **Settings** (presets, recent files, paths, keys) are in
  `%APPDATA%\Sightline\settings.ron`.
- **Projects** (`.sightline`) are plain-text RON files that point to the demo
  and map. They never contain the demo itself.
- **Nothing is uploaded.** The only network traffic is to HLAE's GitHub
  releases: checking the latest version, and downloading it when you click
  Install or Update.
- **No Valve files in the repo.** Game assets (maps, textures, models, exported
  glTF) and demos are never part of this repository.

## Layout

| Path | What |
|---|---|
| `crates/sightline-core` | Ticks, HLAE-exact quaternions and interpolation, camera paths, coordinates |
| `crates/sightline-demo` | Parses a demo once (awpy) into a cached, seekable timeline |
| `crates/sightline-hlae` | Campaths, the CS2 command line, launching, the render script and its checks, HLAE updates |
| `crates/sightline-source2` | Readers for Source 2 files (VPK, KV3, materials, textures, models) |
| `crates/sightline-app` | The desktop app (Bevy 0.20, bevy_egui 0.43) |
| `docs/research.md` | Every format, command and argument, with sources |
| `tools/` | MSI installer and the HLAE golden-data harness |
| `spikes/demo-spike` | The Phase 0 demo-parser comparison |

## Development

Every change should pass all four:

```powershell
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

GitHub Actions runs the same checks on every push to `main` and every pull
request (`.github/workflows/ci.yml`). Pushing a version tag such as `v0.1.0`
builds the MSI and publishes the release (`.github/workflows/release.yml`). The
tag has to match the version in `crates/sightline-app/Cargo.toml`.

## License

MIT, see [`LICENSE`](LICENSE). The bundled Inter font is under the SIL Open
Font License ([`assets/fonts/Inter-LICENSE.txt`](assets/fonts/Inter-LICENSE.txt)).

Sightline isn't affiliated with Valve or with the HLAE project.
Counter-Strike is a trademark of Valve Corporation.
