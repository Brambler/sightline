# Your files and privacy

## Where Sightline keeps things

| What | Where |
|---|---|
| Settings (presets, recent projects, keys, paths) | `%APPDATA%\Sightline\settings.ron` |
| Saved copies of matches and captured bodies (the cache) | `%LOCALAPPDATA%\Sightline\cache` |
| Copy of your CS2 settings, while CS2 is open | `%LOCALAPPDATA%\Sightline\guard` |
| Maps and collision files | `%LOCALAPPDATA%\Sightline\maps` |
| Player models | `%LOCALAPPDATA%\Sightline\models` |
| Tools (Source2Viewer-CLI, ReShade) | `%LOCALAPPDATA%\Sightline\tools` |
| Log files, the newest 10 | `%LOCALAPPDATA%\Sightline\logs` |
| Renders, if no folder is set | `%TEMP%\Sightline\renders` |

If you delete the cache, Sightline reads a demo again the next time you open it.
If the demo itself is gone, though, the saved copy is all that is left of the
match, so don't delete it.

If a demo file has changed and now holds less than its saved copy, Sightline
keeps that copy beside the new one. Click the **Demo** chip in the status bar to
see where.

## Projects

A `.sightline` project is a plain-text file. It points to the demo and the map
rather than copying them. POV and follow shots store the player's SteamID,
because the render finds the player by it.

Sightline 0.1.9 opens projects from every earlier version. Projects saved in
0.1.7, 0.1.8 or 0.1.9 open in all three, but not in 0.1.6 or earlier.

## Privacy

- **Demos contain player names and SteamIDs.** Sightline's caches of them stay on
  your machine.
- **Nothing is uploaded.** Sightline goes online to check for and download HLAE
  and Sightline releases, from GitHub. If you install ReShade for depth of field,
  that comes from reshade.me and GitHub. The daily update check can be turned off
  in **Settings > Interface**; downloads only happen when you click Install or
  Update.
- **Log files stay on your machine.** They don't name players, but they can hold the
  paths and names of your demos, projects and shots. Read one before you send it.
- **Rendered frames show what CS2 shows.** The default look hides names over
  players and the demo bar, but check your frames before you publish them.
- **Sharing a project** shares the SteamIDs of the players in its POV and follow
  shots and of players you renamed, and the paths to your demo and map.

## Valve's files

Maps, textures and models are exported from your own CS2 install and stay on
your machine. Sightline never downloads or ships Valve's files, and none are in
its repository.
