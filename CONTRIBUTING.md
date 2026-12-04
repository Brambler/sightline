# Contributing to Sightline

Thanks for wanting to help. Bug reports, ideas and pull requests are all
welcome. This page says how to get each one through quickly.

Sightline is a small project run by one person, so replies can take a few
days. Be patient, and please don't take a closed issue or a "not right now"
personally.

## Before anything else: privacy

CS2 demos contain player names and SteamIDs. Screenshots of Sightline show
them too (the outliner, the window title, the start screen's file list).

When you open an issue or a pull request:

- **Never attach a `.dem` file**, a `.sltimeline` cache, or anything from
  `%LOCALAPPDATA%\Sightline\cache`.
- **Crop or blur player names, SteamIDs and demo file names** in screenshots
  and recordings.
- **Check pasted logs and paths** for your Windows user name or other details
  you'd rather keep private.
- **Never attach Valve game files**: maps, textures, models, exported glTF.

If a bug only happens with one demo, say which map, roughly how long the demo
is, and whether it's from the current CS2 patch. We'll work out the rest.

## Reporting a bug

Use the **Bug report** form under
[Issues > New issue](https://github.com/Brambler/sightline/issues/new/choose).
It asks for:

- Sightline's version (Help > About Sightline).
- Windows version, and HLAE's version if the bug is about rendering.
- What you did, what you expected and what happened.
- For a render: the check report Sightline showed, and whether the shot was a
  camera path or a POV shot.

One bug per issue, please. Search first; if it's already reported, add a
thumbs-up or a comment with anything new.

## Suggesting a feature

Use the **Feature request** form. Describe the shot or workflow you're trying
to get, not just the button you'd add. That makes it much easier to find a fit.

## Security problems

Don't open a public issue. See [`SECURITY.md`](SECURITY.md).

## Pull requests

### Talk first for anything big

Open an issue (or comment on an existing one) **before** you start on:

- a new dependency, especially a large one;
- a change to how the crates fit together, or to file formats (`.sightline`
  projects, settings, the timeline cache, campaths);
- anything that changes how Sightline launches CS2 or HLAE.

Small fixes, typos, tests and docs can go straight to a pull request.

Issues labelled `good first issue` are a good place to start, and
`help wanted` marks ones we'd especially like a hand with.

### Getting set up

You need Windows, the Rust toolchain (see `rust-version` in `Cargo.toml`; CI
uses the version in `.github/workflows/ci.yml`) and, to try rendering, CS2 and
HLAE. The [README](README.md#or-build-it-yourself) has the build steps.

Every pull request must pass the same checks CI runs:

```powershell
cargo build
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

To see a UI change without clicking through it, the app can take its own
screenshot (crop names out before you post it):

```powershell
cargo run -p sightline-app -- --demo <file.dem> --tick 12000 --screenshot out.png
```

### Where things are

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

Pushing a version tag such as `v0.1.2` builds the MSI and publishes the release
(`.github/workflows/release.yml`). The tag has to match the version in
`crates/sightline-app/Cargo.toml`.

### The project's rules

These come from [`AGENTS.md`](AGENTS.md), which has the full list and the
architecture. The ones that most often matter for a pull request:

- **Don't guess formats or commands.** File formats, console commands, cvars
  and launch arguments need a real source (HLAE's code, crate docs, Valve's
  files). Add it, with a link, to [`docs/research.md`](docs/research.md).
- **Demo ticks are the clock.** Playback time is a tick; wall-clock time only
  advances it.
- **Preview interpolation must match HLAE's.** It's tested against
  `fixtures/hlae/interp_golden.json`. Don't edit that file by hand.
- **Coordinate conversions live only in `sightline-core::coords`.**
- **CS2 is only ever launched through `Cs2CommandLine`**, which always adds
  `-insecure`. Never build a CS2 command line any other way.
- **No Valve assets or demos in the repository**, not even in tests or
  fixtures.

### Using an AI coding agent

That's fine; most of Sightline was written that way. Point your agent at
[`AGENTS.md`](AGENTS.md) (Claude Code reads it through `CLAUDE.md`). You are
still responsible for the pull request: read the diff, run the checks, and be
ready to explain any line of it.

### Writing the pull request

- Keep it to one change. Several small pull requests beat one large one.
- Fill in the template: what changed, why, and how you tested it.
- Link the issue it fixes (`Fixes #123`).
- Add or update tests for behaviour you changed.
- Update `README.md`, `AGENTS.md` or `docs/research.md` when what they say is
  no longer true.

A maintainer reviews every pull request before it's merged, and may push small
fixes to your branch or ask for changes.

## Licence

Sightline is MIT licensed. By sending a pull request, you agree that your
contribution is licensed under the same terms (see [`LICENSE`](LICENSE)).

## Conduct

Be kind and assume good intent. See
[`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md).
