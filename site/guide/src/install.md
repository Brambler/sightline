# Installing Sightline

## What you need

- Windows 10 or 11 (64-bit), and a GPU with Vulkan or DirectX 12.
- Counter-Strike 2, installed through Steam.
- [HLAE](https://github.com/advancedfx/advancedfx) 2.191.0 or newer, to record.
  Sightline can install it for you (below).

Optional, but you'll want them:

- **Source2Viewer-CLI**, to import maps and player models from your CS2 install.
  Without it you get a ground grid and capsules instead of the map and players.
- **HLAE's FFmpeg package** ("HLAE FFMPEG"), for video formats, PNG frames,
  sound, the colour grade, the drawn crosshair and Test look.
- **ReShade**, for [depth of field](look.md#depth-of-field). Sightline can install
  it for you.

## Install the app

1. Download `Sightline-<version>-x64.msi` from the
   [latest release](https://github.com/Brambler/sightline/releases/latest).
2. Run it. It installs for all users, so Windows asks for permission (UAC).
3. The installer isn't code-signed yet. If SmartScreen blocks it, choose
   **More info > Run anyway**.

Each release is built by GitHub Actions and comes with a `.sha256` file, so you
can check the download:

```powershell
Get-FileHash .\Sightline-0.2.0-x64.msi -Algorithm SHA256
```

The installer adds a Start menu shortcut and opens `.sightline` project files
with Sightline. When it finishes it can open Sightline's HLAE window.

## HLAE

Open **Help > Install or update HLAE** (also reachable from the Library and
**Settings > Paths**). It shows the HLAE and FFmpeg you have and checks the
latest HLAE release. **Install** or **Update** downloads it, checks its size,
SHA-256 and HLAE's signature, and only then runs HLAE's own setup.

If HLAE is somewhere other than `C:\Program Files (x86)\HLAE`, set it in
**Settings > Paths**. Steam and CS2 are found from the registry; set them there
too if they aren't.

## Source2Viewer-CLI

Sightline never downloads this itself.

1. Download `cli-windows-x64.zip` from
   [ValveResourceFormat's releases](https://github.com/ValveResourceFormat/ValveResourceFormat/releases).
2. Unzip it into any folder under `%LOCALAPPDATA%\Sightline\tools\`, for example
   `%LOCALAPPDATA%\Sightline\tools\s2v\`.

Sightline uses the newest `Source2Viewer-CLI.exe` it finds there. You can also
point to it in **Settings > Paths**.

## About `-insecure`

> **CS2 is always started with `-insecure` when Sightline records.** That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This is deliberate and can't be switched off.

Sightline also starts CS2 with its remote console switched off.

## Updates

Sightline checks GitHub for a newer version of itself at most once a day and
tells you in the status bar. **Help > Check for updates** checks now. You can
read what's new, skip a version, or let Sightline download, verify and install
it. Turn the check off in **Settings > Interface**.

## Building from source

See [For developers](developers.md).
