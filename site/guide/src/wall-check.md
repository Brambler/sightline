# Wall check

A camera that flies through a wall in the preview flies through it in CS2 too,
and on a 3D map it's easy to miss. The wall check tests the active path against
the map's walls while you edit and tells you in the **Path** card.

## What it tells you

- **Goes through a wall at 0:41.2–0:41.5**, with the stretch drawn red on the
  curve and on the timeline. **Show me** jumps there.
- **Passes through glass**, for windows and fences.
- **Comes within N u of a wall; it may be cut off on screen**, when the camera
  passes so close that the wall can clip into view.
- **Not fully checked**, in amber, when part of the path couldn't be proven
  clear (for example, a near-instant jump). It is never shown as clear.

A path is checked along the whole curve between keys, not only at ticks, with
room around the lens for the FOV and output size.

## Fixes

When a fix would clear the path, the card offers it, and hovering one shows its
curve as a ghost:

- **Nudge out:** moves keys away from the nearest surface.
- **Straighten:** switches the path's position to linear, so it no longer bows
  into the wall.
- **Lift over:** adds one key where the path is worst, raised until it clears.
- **Go around:** adds one key where the path is worst, moved sideways until it
  clears.

Every key keeps its tick. Each fix is a single undo step. A fix is only offered
if the whole path, checked again, has no wall or glass crossing, no more close
passes than before, and comes no closer to a wall than the original did.

## What it checks against

The best check uses the map's **collision mesh**, `<map>_world_physics.glb`,
which Sightline exports beside the map when you import it from CS2. For a map
that has none, **Get collision from CS2** in the Path card makes it. Without it,
the check uses the drawn map and says so ("Checked against the drawn map (less
exact)").

Doors and breakable objects aren't covered, and without a map there's nothing to
check.

The collision file is large (about 280 to 460 MB on the big maps). Sightline
needs 2 GB free on the map folder's drive to start the export and stops if
free space falls under 1 GB.
