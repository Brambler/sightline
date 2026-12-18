# Maps and player models

Sightline doesn't ship any of Valve's files. Maps, textures and player models are
read from **your own CS2 install**, with Source2Viewer-CLI, and kept on your
machine.

## Maps

Maps live in the map folder, `%LOCALAPPDATA%\Sightline\maps` unless you change it
in **Settings > Paths**. Each map is a `<map>.glb` file.

When a demo's map isn't there, Sightline asks:

- **Import from CS2:** exports the map from CS2's files into the map folder, then
  loads it. A big map can take a few minutes and a few GB of memory. You can
  cancel it.
- **Choose a .glb…:** copies a map file you already have into the map folder.
- **Open map folder.**
- **Use grid for now:** a flat ground grid for this map, this session.

Tick **Remember my choice** to stop being asked. **Settings > Interface** changes
it later. You can also import at any time from the **Map** chip in the status
bar, or **File > Import map from CS2**.

The import also makes the map's collision file, `<map>_world_physics.glb`, for
the [wall check](wall-check.md).

### Textures

With **Show ▾ > Map textures** on, Sightline reads the map's colour textures
straight from CS2's files (up to 1024 px), so you don't need a textured export.
Turn it off for plain grey surfaces.

### The map folder is fixed at startup

If you open a project whose map is in another folder, restart Sightline with that
project, or pass `--maps-dir`.

## Player models

When a demo loads, Sightline looks up each player's agent and the weapons held in
the demo, and exports any models it doesn't have yet into
`%LOCALAPPDATA%\Sightline\models`. Players are posed from the demo: standing,
walking, running and crouching in the right direction, holding a rifle, pistol or
knife. There's no aiming, shooting or reloading animation yet.

Without Source2Viewer-CLI, or for a model that failed, players are drawn as
capsules in their team colour.

## Disk space

Exports check free space first: they need 2 GB free on the drive to start and
stop if it drops below 1 GB, so they never fill a drive.
