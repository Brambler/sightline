<p align="center">
  <img src="assets/branding/sightline-logo-animated.gif" alt="Sightline" width="480">
</p>

<p align="center">
  <b>Plan cinematic CS2 shots in a 3D recreation of the demo. Record them all in one CS2 launch.</b>
</p>

<p align="center">
  <a href="https://sightline.brambler.tools/media/sightline-promo-1920x1080.mp4">
    <img src="https://sightline.brambler.tools/media/sightline-promo-preview.webp" alt="One round. Every angle. Compare cameras, plan a path and change the sky and colour grade for a CS2 ace." width="800">
  </a>
  <br>
  <sub><b>One round. Every angle.</b> · Watch the full promo with sound (1:26) · <a href="https://sightline.brambler.tools/media/sightline-promo-1920x1080.mp4">Landscape</a> · <a href="https://sightline.brambler.tools/media/sightline-promo-1080x1920.mp4">Portrait</a></sub>
</p>

Sightline is a Windows desktop app for cinematic shots of Counter-Strike 2
demos. Open a `.dem`, scrub a 3D recreation of the match, build camera paths or
pick a player's point of view, set how the frames should look, and let
[HLAE](https://github.com/advancedfx/advancedfx) record it all in-game.

Normally that work happens inside the game: type `mirv_campath` commands,
record, watch, nudge a key, record again. Sightline moves the trial and error
out of the game. Its preview uses HLAE's own interpolation, so what you see is
what HLAE plays, and by the time CS2 starts every shot is already right.

**Website and user guide:** [sightline.brambler.tools](https://sightline.brambler.tools/) · [Website source (`docs` branch)](https://github.com/Brambler/sightline/tree/docs)

## Yes, this is vibe-coded

Almost all of the code was written by an AI (Claude) under one person's
direction. Nobody wrote it line by line, so know that before you trust it.
What holds it together:

- **HLAE's own math.** The path preview is tested against values from HLAE's
  C++ interpolation, built at a pinned commit (`tools/hlae-golden`).
- **Sources for every claim.** Each file format, command, cvar and launch
  argument is written up with links in [`docs/research.md`](docs/research.md).
- **Checked renders.** Every rendered frame writes a receipt. Sightline compares
  it with its preview and marks each shot pass or fail.

Expect rough edges anyway.

## What it does

- **See the match.** The textured map and players in their agent models, read
  from your CS2 install. You also get grenades with their whole flight, and the
  rounds, kills and score. A timeline has round bands and kill markers.
- **Camera paths.** Fly the free camera and press **K** for a key, or
  **Ctrl+click** the curve. Drag keys in the viewport or the timeline, and aim
  them with a move/turn gizmo. Linear or cubic smoothing, matching HLAE's
  exactly. **Tab** looks through the path, framed to the output size.
- **POV and follow shots.** Watch any player through their eyes, or hang a
  camera over their shoulder. You can make a shot from a life, from the
  playhead, or of a kill.
- **The look.** Hide the HUD, kill feed, names and demo bar, or keep what you
  want. You can also:
  - replace player names;
  - draw a crosshair from a share code;
  - swap the sky, turn fog off and fix exposure;
  - grade the colour, or apply a `.cube` LUT.

  Start from a preset (Clean, Frag clip, Game HUD) and set it per project or
  per shot.
- **Render in CS2.** Queue paths and shots, then record them all in one launch:
  - output as MP4, ProRes, AVI or an image sequence, with sound;
  - a checklist runs first;
  - FFmpeg does the grade and the crosshair after CS2 closes;
  - every CS2 setting the render changed is put back.

  Or just export the campath and record it yourself.
- **HLAE, handled.** Sightline finds HLAE, Steam and CS2, and installs or
  updates HLAE after checking the download's SHA-256 and OpenPGP signature.
  It also tells you when a new Sightline is out and installs it for you.
- **Add-ons.** Settings > Add-ons installs extras from a signed list, or from a
  GitHub link you paste.
  - **Render in Blender** draws camera paths and follow shots in Blender instead
    of recording them in CS2, with other light, weather, lenses and materials.
  - **Sightline Assistant** lets an assistant app such as Claude or ChatGPT find
    a play, build a camera for it, look at it and improve it in the Sightline
    you have open. You choose what it may do, and every change it makes is one
    undo step.

  [Make your own](docs/addons.md).

## What you need

- Windows 10 or 11 (64-bit), and a GPU with Vulkan or DirectX 12.
- Counter-Strike 2. A demo from an older patch gets a warning, not a
  refusal: CS2 decides what it plays, and one patch older has recorded fine.
- [HLAE](https://github.com/advancedfx/advancedfx) 2.191.0 or newer. Sightline
  can install it.
- Optional:
  - [Source2Viewer-CLI](https://github.com/ValveResourceFormat/ValveResourceFormat/releases),
    to export maps and player models. Put it in
    `%LOCALAPPDATA%\Sightline\tools\<any folder>\`.
  - HLAE's "HLAE FFMPEG" package, for video formats, PNGs, the colour grade, the
    drawn crosshair and sound.

> **CS2 is always started with `-insecure`** when Sightline records. That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This is deliberate and can't be switched off.

## Getting started

### Install

Download `Sightline-<version>-x64.msi` from the
[latest release](../../releases/latest) and run it.

- It installs for all users, so Windows asks for permission (UAC).
- It isn't code-signed yet. If SmartScreen blocks it, choose **More info >
  Run anyway**.
- Each release is built by GitHub Actions and comes with a `.sha256` file.

### Or build it yourself

Rust 1.97.1 or newer, then:

```powershell
cargo run --release -p sightline-app
```

The MSI needs WiX Toolset v3.14:

```powershell
powershell -ExecutionPolicy Bypass -File tools\installer\build.ps1
```

### Your first shot

1. Pick a demo on the start screen, or drop a `.dem` on the window.
2. If the map is missing, click the **Map** chip in the status bar and choose
   **Import from CS2**.
3. Scrub to the moment, fly there (right-drag, WASD) and press **K**. Move
   along the timeline and add more keys.
4. Press **Tab** to look through the path, and play it back.
5. Open the **Render** workspace, pick a look and click **Start render in CS2**.

For a POV shot, right-click a kill on the **Match** tab and choose **POV of
this kill**. **? Controls** over the viewport lists every key; `--help` lists
the command line.

## Your files and privacy

- **Demos contain player names and SteamIDs.** Caches stay on your machine, in
  `%LOCALAPPDATA%\Sightline`. Settings are in `%APPDATA%\Sightline\settings.ron`.
- **Projects** (`.sightline`) are plain-text files that point to the demo and
  map. POV shots store the player's SteamID, because the render finds the player
  by it.
- **Rendered frames show what CS2 shows.** The default looks hide names, but
  check your frames before you publish them.
- **Sightline uploads nothing.** At startup it asks GitHub for a newer version
  of itself, at most once a day (Settings > Interface turns it off). It asks
  GitHub for the list of add-ons when you open Settings > Add-ons, and once in a
  while if you have one installed. It downloads HLAE, ReShade, an add-on or its
  own update only when you click Install or Update.
- **An add-on is a program of its own.** What it sends or downloads is up to it,
  so install only those you trust. "Not reviewed" means nobody but its author
  has looked at it.
- **Add-ons are off** until you turn them on in Settings > Add-ons, and connect
  only from your own computer. An add-on you connect to an AI assistant sends
  what it reads (positions, kills, pictures of the 3D view) to that assistant's
  provider. Player names and SteamIDs go only if you tick "Share player
  identities".
- **No Valve files or demos** are ever part of this repository.

## Contributing

Bug reports, ideas and pull requests are welcome. See
[`CONTRIBUTING.md`](CONTRIBUTING.md) for:

- the checks every change must pass;
- the project's rules;
- a map of the crates.

Report security problems privately ([`SECURITY.md`](SECURITY.md)). Instructions
for coding agents are in [`AGENTS.md`](AGENTS.md).

## License

MIT, see [`LICENSE`](LICENSE). The bundled Inter font is under the SIL Open
Font License ([`assets/fonts/Inter-LICENSE.txt`](assets/fonts/Inter-LICENSE.txt)).
Sightline isn't affiliated with Valve or with the HLAE project. Counter-Strike
is a trademark of Valve Corporation.
