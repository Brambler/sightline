# Your files and privacy

## Where Sightline keeps things

| What | Where |
|---|---|
| Settings (presets, recent projects, keys, paths) | `%APPDATA%\Sightline\settings.ron` |
| Demo caches | `%LOCALAPPDATA%\Sightline\cache` |
| Maps and collision files | `%LOCALAPPDATA%\Sightline\maps` |
| Player models | `%LOCALAPPDATA%\Sightline\models` |
| Tools (Source2Viewer-CLI) | `%LOCALAPPDATA%\Sightline\tools` |
| Renders, if no folder is set | `%TEMP%\Sightline\renders` |

## Projects

A `.sightline` project is a plain-text file. It points to the demo and the map
rather than copying them. POV shots store the player's SteamID, because the
render finds the player by it.

## Privacy

- **Demos contain player names and SteamIDs.** Sightline's caches of them stay on
  your machine.
- **Nothing is uploaded.** The only network traffic is to GitHub: checking for
  and downloading HLAE and Sightline releases. The daily update check can be
  turned off in **Settings > Interface**; downloads only happen when you click
  Install or Update.
- **Rendered frames show what CS2 shows.** The default look hides names over
  players and the demo bar, but check your frames before you publish them.
- **Sharing a project** shares the SteamIDs of its POV shots' players, and the
  paths to your demo and map.

## Valve's files

Maps, textures and models are exported from your own CS2 install and stay on
your machine. Sightline never downloads or ships Valve's files, and none are in
its repository.
