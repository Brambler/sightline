# Sightline website and guide

[Website](https://sightline.brambler.tools/) · [User guide](https://sightline.brambler.tools/guide/) · [Desktop app source](https://github.com/Brambler/sightline/tree/main)

This is the `docs` branch. Start website changes here and target `docs` with pull requests. **Do not merge this branch into `main` or vice versa.** `main` is the desktop app. The two branches share history but have separate working trees.

- `site/` contains the interactive home page, camera clips and stills.
- `site/guide/` is the mdBook user guide. Keep it in sync with the released desktop UI.
- `assets/` contains the [trailer](assets/promo/README.md), README preview, fonts and web logos. Keep the public media URLs stable: the app's README links to them.
- [Research §27](https://github.com/Brambler/sightline/blob/main/docs/research.md#27-website-camera-and-trailer-2026-12-18) documents the footage and camera math.

## Frame the action

`site/img/pov/` contains stills from 24 Sightline recordings of the same Cache POV in CS2. The filename gives the preset and three switches in order: gun, crosshair, radar (`1` means visible). For example, `frag-110.webp` shows the gun and native crosshair without the radar. The browser swaps whole frames; it doesn't draw a HUD.

- Capture ticks 3596–3716 at 16 fps. Skip the warmup take and check that the recorded camera time and pose match across takes before extracting frame 12 (zero-based). Export 1280×720 WebPs. For Clean with the crosshair enabled, use crosshair and kill feed with a 0.1-second notice lifetime so the previous kill has expired.
- Replace names and hide avatars in-game. Check the roster, spectator card, chat, radio and kill feed in every export. Name replacement alone misses radio messages. One remained in `game-111`; only that patch of floor comes from `game-110` at the same instant. Keep the source recordings and projects private.

## Build and publish

With mdBook 0.5.4 on PATH, run `bash site/build.sh` from the repository root. The output directory (`_site/` by default) is emptied before each build. Use a fresh output directory for a one-off build: `bash site/build.sh _site/check`.

[Pages](.github/workflows/pages.yml) builds pull requests to `docs` and publishes pushes to `docs`. The Pages source is GitHub Actions, not the raw branch. The `github-pages` environment must allow `docs`. The custom domain is set in GitHub Pages settings; DNS points to `brambler.github.io`.
