# Branding

Source: the owner's logo study (Codex outputs, 2026-11-29), copied unchanged into
`assets/branding/`.

| File | Size | Use |
|---|---|---|
| `sightline-icon.svg` | 240 × 240 | App icon, window icon, favicon. The mark alone. |
| `sightline-logo.svg` | 1200 × 440 | Mark plus wordmark. README, splash, about box. |
| `sightline-logo.png` | 2400 × 880, RGBA | Raster logo where SVG isn't supported. |
| `sightline-keyframes-silent.mp4` | 2400 × 880, 60 fps, 3.3 s | The logo animation: the path draws, the keyframes land, the wordmark comes in. |
| `sightline-logo-animated.gif` | 960 × 352, 30 fps, 2.5 s | The README's logo: the animation's first 2.5 s, played once and held on the last frame. `ffmpeg -t 2.5 -i sightline-keyframes-silent.mp4 -vf "fps=30,scale=960:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=full[p];[b][p]paletteuse=dither=sierra2_4a" -loop -1 sightline-logo-animated.gif` (`-loop -1`: no repeat). |
| `splash/0001.png` … `0150.png` | 960 × 352 | The startup animation's frames, from the MP4. |

The wordmark in `sightline-logo.svg` is outlined paths, so it needs no font.

## The mark

A camera-frame bracket around a lens circle, with a gradient path running through
three keyframe dots: framing, a camera path and keyframes.

## Palette: "Graphite and ember" (chosen 2026-12-01)

The logo's colours, unchanged, plus a graphite surface ramp and three status
colours. The constants live in `crates/sightline-app/src/theme.rs`; nothing else
in the app spells a colour.

| Role | Constant | Hex | Use |
|---|---|---|---|
| Deepest surface | `S0` | `#0B0D10` | Menu bar, status bar, hint strips. |
| Panels | `S1` | `#121519` | Outliner, inspector, timeline (the logo background, a touch cooler). |
| Cards | `S2` | `#191D22` | Inspector cards, buttons at rest. |
| Hover | `S3` | `#222831` | Hovered widgets. |
| Pressed | `S4` | `#2C333D` | Pressed widgets. |
| Viewport | `VIEWPORT` | `#1A1E23` | 3D clear colour. |
| Lines | `LINE` | `#2A3039` | Separators, card edges. |
| Text | `TEXT` | `#E9ECEF` | Body text. |
| Muted text | `MUTED` | `#98A2AE` | Hints, disabled text. |
| Key dots | `KEY_DOT` | `#F5F3EE` | Keyframe dots and gizmos (the logo's off-white). |
| Accent start | `ACCENT_START` | `#FFB020` | Gradient start (amber), "busy" chip dot. |
| Accent | `ACCENT` | `#FF6A13` | Primary buttons, selection, playhead, selected key. |
| On accent | `ON_ACCENT` | `#1B0E05` | Text on accent buttons. |
| OK | `OK` | `#42D392` | Found / ready. |
| Warning | `WARN` | `#F7C948` | Needs attention (older patch, cubic needs 4 keys). |
| Error | `ERROR` | `#FF5C5C` | Failed. |

Exactly one primary (accent) button per area; everything else is a plain button.
The camera path curve runs the accent gradient from first to last keyframe.

## Type

[Inter](https://rsms.me/inter/) 4.1 (Regular and SemiBold), bundled in
`assets/fonts/` with its SIL Open Font License, and compiled into the binary
(`theme::apply`). egui's own fonts stay behind it for symbols Inter lacks; the
monospace face (timecodes, tick readouts) is egui's. Source and hashes:
`docs/research.md` §21.

## Window icon

`assets/branding/sightline.ico`, embedded by `crates/sightline-app/build.rs` and
set on the window at startup (research §20.6).

## Startup animation

The app opens with the logo animation (`crates/sightline-app/src/splash.rs`):
the first 2.5 s of the MP4 (its motion ends at 2.46 s) at 60 fps, the last frame
held, then a fade into the app, about 3.3 s in all. A key or a click skips it.
The frames are compiled into the exe by `build.rs`; `tools/branding/make-splash.ps1`
remakes them from the MP4 with FFmpeg. It is off with Reduce motion, in Settings >
Interface, and with `--screenshot` or a headless render.

## Installer

The MSI's page art is drawn from `sightline-logo.png` at build time by
`tools/installer/make-bitmaps.ps1` (not checked in): a 493 × 58 banner along the
top of the inner pages, white where WiX writes the title, with the mark in a dark
block at the right; and a 493 × 312 background for the Welcome and Finish pages,
a dark panel on the left with the mark and the wordmark and an ember edge. Sizes
and placement: `docs/research.md` §20.5.
