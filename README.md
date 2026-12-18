# Sightline website and guide

[Website](https://sightline.brambler.tools/) · [User guide](https://sightline.brambler.tools/guide/) · [Desktop app source](https://github.com/Brambler/sightline/tree/main)

This is the `docs` branch. Start website changes here and target `docs` with pull requests. **Do not merge this branch into `main` or vice versa.** `main` is the desktop app. The two branches share history but have separate working trees.

- `site/` contains the interactive home page, camera clips and stills.
- `site/guide/` is the mdBook user guide. Keep it in sync with the released desktop UI.
- `assets/` contains the [trailer](assets/promo/README.md), README preview, fonts and web logos. Keep the public media URLs stable: the app's README links to them.
- [Research §27](https://github.com/Brambler/sightline/blob/main/docs/research.md#27-website-camera-and-trailer-2026-12-18) documents the footage and camera math.

## Build and publish

With mdBook 0.5.4 on PATH, run `bash site/build.sh` from the repository root. The output directory (`_site/` by default) is emptied before each build. Use a fresh output directory for a one-off build: `bash site/build.sh _site/check`.

[Pages](.github/workflows/pages.yml) builds pull requests to `docs` and publishes pushes to `docs`. The Pages source is GitHub Actions, not the raw branch. The `github-pages` environment must allow `docs`. The custom domain is set in GitHub Pages settings; DNS points to `brambler.github.io`.
