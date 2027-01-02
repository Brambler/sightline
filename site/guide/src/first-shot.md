# Your first shot

This walks through one camera path from a demo to a video. It takes about five
minutes once HLAE is installed. The getting started tour (**Help > Getting
started tour**) covers the same steps inside the app.

## 1. Open a demo

The **Library** opens when Sightline starts. Its **Demos** list shows demos from
CS2's replays folder, your Downloads and any folders you add, each with its map
and patch. Click one, or drop a `.dem` file on the window.

The first time a demo opens, Sightline reads it once and keeps a cache, so it
opens faster next time.

## 2. Get the map

If the map isn't in your map folder yet, Sightline asks what to do:

- **Import from CS2** exports it from your CS2 install with Source2Viewer-CLI.
  The first import of a big map can take a few minutes.
- **Choose a .glb…** uses a map file you already have.
- **Use grid for now** shows a flat grid; players and paths still work.

See [Maps and player models](maps.md) for more.

## 3. Find the moment

Scrub the timeline under the viewport. Round bands and kill markers help you
find your way; **Ctrl+←** and **Ctrl+→** jump between rounds, and **Space**
plays. The **Match** tab on the left lists rounds, kills and players, and
**Highlights** lists the best moments it found.

## 4. Fly there and place keys

- **Right-drag** to look, **W A S D** to fly, **Q** and **E** to go down and up,
  **Shift** for speed and the **scroll wheel** to change fly speed.
- Press **K** to add a key at the playhead, from the current view. This starts a
  camera path.
- Move the playhead along the timeline, fly to the next spot and press **K**
  again. A new path uses **Cubic** smoothing, which needs four keys. With fewer,
  the Path card says so and offers **Use linear (needs 2)**.

## 5. Preview it

Press **Tab** to look through the path camera, then **Space** to play. The view
is letterboxed to your output size, so it frames what CS2 will record. Press
**Tab** again to go back to the free camera and adjust keys.

## 6. Record it

1. Click **Record…** at the top right. This doesn't start anything yet.
2. Choose **Selected shot** to record just this path, or **Queue** for every ticked
   shot.
3. On the **Look** tab, pick a preset such as **Clean** (no HUD, no names).
4. Check the footer: it lists anything that would stop the render.
5. Click **Record selected in CS2** (or **Record … shots in CS2** for the queue).

CS2 starts through HLAE, plays to your shot, records it and closes. Sightline
then checks every frame against its preview, puts CS2's settings back and shows
a report. See [Rendering in CS2](rendering.md).

## Next

- [POV and follow shots](player-shots.md) for shots through a player's eyes.
- [The look](look.md) for HUD, crosshair, sky and colour.
- [Checking shots in CS2](check-in-cs2.md) to see a shot in the game before you
  render it.
