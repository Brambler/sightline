<p align="center">
  <img src="assets/branding/sightline-logo.svg" alt="Sightline" width="480">
</p>

Sightline is a Windows desktop app for planning and rendering cinematic shots of
Counter-Strike 2 demos. You open a `.dem`, scrub a 3D recreation of the match,
build camera paths or pick a player's point of view, set how the frames should
look, and then let [HLAE](https://github.com/advancedfx/advancedfx) record it
all in-game in one go.

## Yes, this is vibe-coded

Almost all of the code here was written by an AI (Claude) under one person's
direction, a phase at a time. Nobody hand-wrote it line by line, and you should
know that before you trust it.

Here is what holds it together:

- **HLAE's own math.** The path preview is tested against reference values
  produced by HLAE's own C++ interpolation code, built from a pinned commit
  (`tools/hlae-golden`).
- **Sources for every claim.** Each file format, console command, cvar and
  launch argument Sightline relies on is written up with links to its source in
  [`docs/research.md`](docs/research.md).
- **Checked renders.** Every render writes a receipt per frame. Sightline
  compares it with its own preview (and, for POV shots, checks it is still
  looking through the right player's eyes) and shows each shot as pass or fail.
- **Its own decoders, tested against the real thing.** Sightline's LZ4 and
  zstd decoders for Source 2 files are checked against reference crates on every
  matching file in a CS2 install.

Even so, expect rough edges. Read the code before you rely on it for anything
important.

## Why it exists

Making a cinematic in CS2 usually means sitting in the game: typing
`mirv_campath` commands, recording, watching the result, nudging a keyframe and
recording again. Every attempt costs a demo seek and a render, and then the
footage still needs a pass in an editor for the crosshair, the colours and the
sound.

Sightline moves that trial and error out of the game. You build the shot in a 3D
view of the match, with the map, the players, grenades, rounds and kills in
front of you. The preview uses HLAE's own interpolation, so what you see is what
HLAE will play. By the time CS2 starts, every shot is already right, and one
launch records them all.

## What it does

### See the match

- The map in 3D, with its textures, read from your CS2 install (Sightline can
  export the map with Source2Viewer-CLI).
- Players in their own agent models, walking, running and crouching with the
  demo.
- Grenades with their whole flight, smokes and fires; optionally every grenade
  of the round at once.
- A **Match** tab with the score, a grid of rounds, the round's kills (click to
  jump, right-click for a POV of the kill) and the players by team.
- A timeline with round bands, freeze time and kill markers. Scroll to zoom,
  drag to scrub.

### Camera paths

- Keyframes hold position, rotation and FOV at a demo tick. Fly the free camera
  (right-drag, WASD/QE) and press **K**, or **Ctrl+click** on the curve to add a
  key exactly where the path already goes.
- Drag keys in the viewport or along the timeline, and aim them with the
  Blender-style move/turn gizmo.
- Linear or cubic smoothing, matching HLAE's interpolators exactly. Rotation and
  FOV curves per path on the timeline.
- **Tab** looks through the path camera, letterboxed to the output size. A small
  live preview shows the selected key's view while you work.
- Undo and redo for everything, and projects that remember where you were.

### POV shots

- Watch any player through their eyes (**[** and **]** cycle players).
- Make a POV shot of a player's life, from the playhead, or of a kill (the five
  seconds before it, through the killer's eyes). Trim and move it on the
  timeline.
- Each shot can have its own frame rate, FOV, sound and look.

### The look

The Render workspace's **Look** tab sets what CS2 shows while it records, for
the whole project or per shot. Start from a preset (Clean, Frag clip, Game HUD,
or your own) and adjust:

- **HUD and kill feed:** on or off, along with names over players, X-ray, the
  demo bar, the build number and the FPS and ping readouts. Player names can be replaced
  with Player 1, 2, …
- **Player view** (POV shots): the gun, and the crosshair: the player's own,
  none, or one drawn from a CS2 share code (or the player's own code read from
  the demo), with a live preview.
- **World:** swap, tint or black out the sky, turn fog off, fix the exposure.
- **Colour grade:** brightness, contrast and saturation sliders and an optional
  `.cube` LUT, applied to the frames after CS2 closes.

### Render in CS2

- Tick the paths and POV shots you want in the render queue and click **Start
  render in CS2**. One CS2 launch records them all.
- Output as MP4, lossless MP4 or AVI, ProRes, or a TGA, BMP or PNG sequence, at
  any size and frame rate, with the game's sound.
- A checklist before each render catches a wrong demo patch, missing installs,
  a folder inside the game, too little disk space or a missing FFmpeg, each with
  a fix.
- After CS2 closes, FFmpeg applies the colour grade and the drawn crosshair,
  turns sequences into video and adds the sound. Sightline puts back every CS2
  setting the render changed, including your video settings and crosshair.
- Past renders keep their report, so you can see which shot failed and why.
- Or just **Export campath** and record it yourself.

### HLAE, handled

Sightline finds HLAE, Steam and CS2, and can install or update HLAE for you. It
checks the download's size, its SHA-256 and HLAE's OpenPGP signature before
running the installer.

## What you need

- Windows 10 or 11 (64-bit) and a GPU that runs Vulkan or DirectX 12.
- Counter-Strike 2. The demo must be from the current game patch, because CS2
  refuses older ones. Sightline warns you when it isn't.
- [HLAE](https://github.com/advancedfx/advancedfx) 2.190.0 or newer, for
  recording. Sightline can install it.
- Optional:
  - [Source2Viewer-CLI](https://github.com/ValveResourceFormat/ValveResourceFormat/releases),
    to export maps and player models from your CS2 install. Put it in
    `%LOCALAPPDATA%\Sightline\tools\<any folder>\`. Sightline never downloads it.
  - HLAE's separate "HLAE FFMPEG" package, for the MP4, AVI and ProRes formats,
    PNG sequences, turning sequences into video, the colour grade, the drawn
    crosshair and sound in the video.

> **CS2 is always started with `-insecure`** when Sightline records. That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This is deliberate and can't be switched off.

## Getting started

### Install

Download `Sightline-<version>-x64.msi` from the
[latest release](../../releases/latest) and run it. It installs for all users,
so Windows asks for permission (UAC). The installer isn't code-signed yet, so
SmartScreen may say it "protected your PC": choose **More info > Run anyway**.
A newer installer replaces the old version.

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
5. Switch to the **Render** workspace, pick a look, work through the checklist,
   then click **Start render in CS2**.

For a POV shot instead: on the **Match** tab, right-click a kill and choose
**POV of this kill**, then render it the same way.

**? Controls** over the viewport lists every key. Settings > Keys rebinds them.

## Command line

`--help` lists everything. The common options:

```powershell
sightline --demo <file.dem> [--tick <tick>] [--maps-dir <dir>]
sightline --project <file.sightline> [--path-camera]
sightline --project <file.sightline> --render        # the selected POV shot or active path, exit 0/1
sightline --project <file.sightline> --render-all    # every path and POV shot in one launch
sightline --demo <file.dem> --import-map
sightline --hlae-check
```

## Your files and privacy

- **Demos contain player names and SteamIDs.** Sightline's caches stay on your
  machine, in `%LOCALAPPDATA%\Sightline`.
- **Settings** (render and visual presets, recent files, paths, keys) are in
  `%APPDATA%\Sightline\settings.ron`.
- **Projects** (`.sightline`) are plain-text RON files that point to the demo
  and map. They never contain the demo itself. POV shots store the player's
  SteamID, because that is how the render finds them.
- **Rendered frames show what CS2 shows.** The default looks hide names, the
  HUD and the demo bar, but check your frames before you publish them.
- **Nothing is uploaded.** The only network traffic is to HLAE's GitHub
  releases: checking the latest version, and downloading it when you click
  Install or Update.
- **No Valve files in the repo.** Game assets (maps, textures, models, exported
  glTF) and demos are never part of this repository.

## Layout

| Path | What |
|---|---|
| `crates/sightline-core` | Ticks, HLAE-exact quaternions and interpolation, camera paths, POV shots, coordinates, visual settings, crosshairs, the colour grade |
| `crates/sightline-demo` | Parses a demo once (awpy) into a cached, seekable timeline |
| `crates/sightline-hlae` | Campaths, the CS2 command line, launching, the render script and its checks, output formats, FFmpeg passes, HLAE updates |
| `crates/sightline-source2` | Readers for Source 2 files (VPK, KV3, LZ4, zstd, materials, textures, models, the item list) |
| `crates/sightline-app` | The desktop app (Bevy 0.20, bevy_egui 0.43) |
| `docs/research.md` | Every format, command and argument, with sources |
| `docs/branding.md` | Logo and palette |
| `tools/` | MSI installer and the HLAE golden-data harness |
| `spikes/demo-spike` | The Phase 0 demo-parser comparison |
| `AGENTS.md` | Instructions for coding agents working on this repo |

## Development

Every change should pass all four:

```powershell
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

GitHub Actions runs the same checks on every push to `main` and every pull
request (`.github/workflows/ci.yml`). Pushing a version tag such as `v0.1.2`
builds the MSI and publishes the release (`.github/workflows/release.yml`). The
tag has to match the version in `crates/sightline-app/Cargo.toml`.

Want to help? Bug reports, ideas and pull requests are welcome; see
[`CONTRIBUTING.md`](CONTRIBUTING.md). Report security problems privately
([`SECURITY.md`](SECURITY.md)).

## License

MIT, see [`LICENSE`](LICENSE). The bundled Inter font is under the SIL Open
Font License ([`assets/fonts/Inter-LICENSE.txt`](assets/fonts/Inter-LICENSE.txt)).

Sightline isn't affiliated with Valve or with the HLAE project.
Counter-Strike is a trademark of Valve Corporation.
