# Command line

Sightline runs from the command line too, which helps for scripting renders.
`sightline.exe --help` lists every option. The installed app is built without a
console, so run a build from source (`cargo run --release -p sightline-app --`)
to see its output.

## Opening things

```text
sightline --demo <file.dem> [--maps-dir <dir>] [--map <file.glb>] [--tick <tick>]
sightline --project <file.sightline> [--maps-dir <dir>] [--path-camera]
```

| Option | Does |
|---|---|
| `--demo <file>` | Open a demo (a `.dem` given on its own works too) |
| `--project <file>` | Open a project, with its demo, map and paths |
| `--map <file.glb>` | Use this map file instead of looking it up by name |
| `--maps-dir <dir>` | Use this map folder |
| `--cache-dir <dir>` | Keep parsed demos here |
| `--config <file>` | Read this settings file. Without it, none is read |
| `--tick <tick>` | Show this tick when the demo opens |
| `--path-camera` | Start looking through the active path |
| `--debug-overlay` | Start with the debug overlay (tick, time, pose) shown |
| `--play-in-cs2` | Show the selected shot, or the active path, in CS2 |
| `--test-look` | Run Test look for the selected shot, or the active path |
| `--test-all-looks` | Run Test look for every ticked path and shot |
| `--import-map` | If the map folder has no map for the demo, import it from CS2 |
| `--hlae-check` | Open the HLAE window and check for HLAE's latest release |

### For screenshots

`--screenshot <file.png>` waits until the demo and map are shown, saves the
window and quits. These pick what it shows:

| Option | Does |
|---|---|
| `--start-screen` | Show the start screen |
| `--workspace edit\|render` | Start in this workspace |
| `--render-tab output\|look\|advanced` | Open the Render workspace on this tab |
| `--camera-grid` | Show the Angles grid for the selected player shot |
| `--settings <page>` | Open Settings on this page: `paths`, `presets`, `keys`, `interface`, `play` or `add-ons` |
| `--tour <step>` | Hold the getting started tour on one step |

## Rendering without the window

```text
sightline --project <file.sightline> --render [--render-dir <dir>]
sightline --project <file.sightline> --render-all [--render-dir <dir>]
```

- `--render` records the project's selected POV shot, or else its active path.
- `--render-all` records every path and POV shot in one CS2 launch.
- `--render-dir` sets where the render folders go. Without it: the project's
  output folder, else `%TEMP%\Sightline\renders`.

Both start CS2 through HLAE once the demo loads, print the check report, and exit
with **0** if every shot passed. They exit with **1** if any failed, or if CS2's
settings couldn't be put back.

## Settings file

Settings can also go in a file that you name with `--config <file>`. Keys:
`demo`, `map`, `maps_dir`, `cache_dir`, `models_dir`, `source2viewer_cli`,
`hlae_dir`, `steam_dir`, `cs2_exe` and `render_dir`. Relative paths count from
the file's own folder.

What wins, first to last: the command line, then the project's demo and map, then
the `--config` file, then **Settings > Paths**.
