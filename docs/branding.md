# Branding

Source: the owner's logo study (Codex outputs, 2026-11-29), copied unchanged into
`assets/branding/`.

| File | Size | Use |
|---|---|---|
| `sightline-icon.svg` | 240 × 240 | App icon, window icon, favicon. The mark alone. |
| `sightline-logo.svg` | 1200 × 440 | Mark plus wordmark. README, splash, about box. |
| `sightline-logo.png` | 2400 × 880, RGBA | Raster logo where SVG isn't supported. |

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
