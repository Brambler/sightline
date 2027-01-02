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
| Add-ons | `%LOCALAPPDATA%\Sightline\addons` |
| Your choices for add-ons that render | `%APPDATA%\Sightline\renderers.json` |
| Log files, the newest 10 | `%LOCALAPPDATA%\Sightline\logs` |
| Renders, if no folder is set | `%TEMP%\Sightline\renders` |
| Renders of an add-on, if no folder is set | `Videos\Sightline` |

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

Sightline 0.3.0 opens projects from every earlier version as they are, and 0.2.0 can
open projects saved with 0.3.0.

**A project saved with 0.2.0 or 0.3.0 can't be opened with 0.1.10 or older.** If you may go back
to an older version, keep a copy of the project, or save it under another name.

### Opening another demo

Cameras belong to one match, so opening a different demo starts a new project. If the
open one has changes, Sightline asks whether to save them first.

If Sightline can't read the project's demo, it asks **Is this the same match?** Choose
**Keep the project** for a good copy of the same demo, or **New project** for another
match.

### "This project asks for more than its cameras"

A project from somebody else can point to a shared folder on another computer, or bring
its own console commands and config files for CS2. Sightline then asks before it opens
the project, and lists what the project wants to use.

- **Open it** if you made it, or trust whoever did.
- **Open without its commands** opens the shots and leaves the commands and config files
  out. It is there when commands and config files are all the project asks for.
- **Don't open** leaves it closed.

Sightline doesn't touch any of it before you answer, and asks only once. Your own older
projects may ask once too.

## Privacy

- **Demos contain player names and SteamIDs.** Sightline's caches of them stay on
  your machine.
- **Sightline uploads nothing.** It goes online to check for and download HLAE
  and Sightline releases, from GitHub. The list of add-ons and the add-ons themselves
  come from GitHub too: Sightline gets the list when you open **Settings > Add-ons**, and
  every few hours while an add-on is installed. If you install ReShade for depth of field,
  that comes from reshade.me and GitHub. The daily update check can be turned off
  in **Settings > Interface**; downloads only happen when you click Install or
  Update.
- **Add-ons are programs of their own.** What an assistant sees through
  [Sightline Assistant](sightline-assistant.md) goes to the company behind it. See
  [What an add-on may do](add-ons.md#what-an-add-on-may-do).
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
