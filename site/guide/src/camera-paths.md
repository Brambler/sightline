# Camera paths

A camera path is a list of keys. Each key is a camera position, rotation and FOV
at a demo tick. Between keys, Sightline moves the camera exactly the way HLAE
will, so the preview is the recording.

## Adding keys

- **K** adds a key at the playhead, from the view you're looking through: the
  free camera, or the path camera if it is showing. Keys land on whole ticks.
- **Ctrl+click** the path's curve to insert a key there without changing the
  path's shape.
- **Add key** in the viewport bar or the transport does the same as **K**.
- In Player view, **K** adds a key from the player's eyes.

## Selecting and moving keys

In the viewport:

- Click a key to select it; **Shift+click** adds or removes keys.
- Drag a key to move it on the plane facing you; hold **Alt** to move it
  horizontally.
- The gizmo on the selected key: arrows move along X, Y and Z, rings turn it
  (yaw, pitch, roll). Hold **Ctrl** to snap turns to 5°. With several keys
  selected, the arrows move them all.

In the timeline:

- Click a diamond to select it and jump there; **Ctrl+click** adds or removes,
  **Shift+click** selects a range, and dragging on empty space box-selects.
- Drag a selected diamond to move every selected key in time.
- With two or more keys selected, drag the bracket's end handles to stretch or
  squeeze their timing.
- Right-click for Go to, Set from view, Copy, Paste, Move path to playhead,
  Duplicate path and Delete.

With the keyboard: **Ctrl+A** selects every key of the path, **Esc** clears,
**Alt+←/→** nudges the selection by a tick (with **Shift**, a second) and
**Delete** removes the selected keys.

Two keys can't share a tick. A move or stretch that would put two keys on one
tick, or move them outside the demo, is refused and the diamonds turn red.

## Copy, paste and duplicate

- **Ctrl+C** copies the selected keys; **Ctrl+V** pastes them with their spacing,
  the first at the playhead. They paste into any path, even in another project.
  If keys are already on those ticks, Sightline asks before replacing them.
- **Ctrl+D** duplicates the whole path, with its smoothing and look.

## The Path card

- **Smoothing:** **Linear** (straight lines between keys) or **Cubic** (a smooth
  curve; needs at least four keys). **Advanced** sets position, rotation and FOV
  separately, using HLAE's interpolations.
- **Length:** the time from the first key to the last. Changing it stretches the
  path about its first key.
- **Hold first and last pose** keeps the camera still before and after the keys.
- **Visuals:** the project's look, a copy of it, or a preset, for this path
  only. See [The look](look.md).

## Previewing

**Tab** switches between the free camera and the path camera. The path camera is
letterboxed to the output size from your render settings. While you edit, keys
are drawn as frustums in that shape, and short marks along the curve show speed
(one every eighth of a second, longer every second).

In the free camera, the preview shows the selected key's view. While you play, or
with no key selected, it shows the path at the playhead. To see the path in the game
itself, use [Play in CS2](check-in-cs2.md#play-in-cs2).
