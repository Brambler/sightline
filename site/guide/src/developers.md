# For developers

Sightline is written in Rust with [Bevy](https://bevyengine.org/) and
[egui](https://github.com/emilk/egui), and is MIT licensed.

## Building

Rust 1.97.1 or newer, then:

```powershell
cargo run --release -p sightline-app
```

Every change must pass:

```powershell
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

The installer needs WiX Toolset v3.14:

```powershell
powershell -ExecutionPolicy Bypass -File tools\installer\build.ps1
```

## Where to read more

- [`CONTRIBUTING.md`](https://github.com/Brambler/sightline/blob/main/CONTRIBUTING.md):
  how to contribute, the project's rules and a map of the crates.
- [`docs/research.md`](https://github.com/Brambler/sightline/blob/main/docs/research.md):
  every file format, command and launch argument Sightline relies on, with links
  to its source.
- [`AGENTS.md`](https://github.com/Brambler/sightline/blob/main/AGENTS.md): the
  detailed architecture notes.
- [`SECURITY.md`](https://github.com/Brambler/sightline/blob/main/SECURITY.md):
  report security problems privately.

## This website

The site's source is in `site/` in the repository: `index.html` for the home page
and `site/guide/` for this guide, an [mdBook](https://rust-lang.github.io/mdBook/).
Every page has an edit button at the top. To build the site locally, install
mdBook 0.5.4 and run:

```sh
bash site/build.sh
```

It builds into `_site/`. Changes merged to `main` are published by the
`Pages` workflow.
