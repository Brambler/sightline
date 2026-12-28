# Finding your way around

Sightline has two workspaces, switched by the **Edit | Render** toggle in the
toolbar: **Edit**, where you make shots, and **Render**, where you queue them,
set the look and record.

## The Edit workspace

- **Toolbar.** Library, Open demo, Open, Save, Undo and Redo on the left; Export campath and
  Render on the right. Hover a button to see its shortcut.
- **Left panel.**
  - **Shot list** holds every camera path, POV shot and follow shot, in the order
    you choose. Drag a shot by its number to move it, or click **Sort by time**.
    **+ Add shot** makes a camera path, a POV shot or a follow shot. **Play list**
    plays through every take, skipping the gaps between them.
  - **Match ▾** switches to **Rounds & players** (the score, rounds, this round's
    kills and the players) or **Highlights** (see [Highlights](highlights.md)).
- **Viewport.** The 3D match. Its bar picks the view:
  - **Free**: the free camera you fly.
  - **Path**: through the active camera path (**Tab**).
  - **Player**: through a player's eyes (**[** and **]** step between players).

  It also has **Add key**, the gizmo mode (Move, Turn, Both), **Show ▾** (what
  the scene shows) and **? Controls**.
- **Preview.** A picture-in-picture of the selected key's camera, or of a
  selected player shot. Drag or resize it, or **Pop out** to put it on a second
  monitor. Closing the pop-out puts it back.
- **Inspector** (right). Cards for whatever is selected: the key, the path, or
  the POV or follow shot.
- **Timeline** (bottom). The transport (round and tick steps, play, the key
  navigator and speed), then the ruler and a track per path and shot.
- **Status bar.** Chips for the demo, the map and HLAE. Click one for details and
  fixes.

## The Render workspace

The left panel becomes the render queue and past renders, the viewport looks
through the selected shot, and the right column holds the **Output**, **Look**
and **Advanced** tabs with the checklist and **Start render in CS2** at the
bottom. See [Rendering in CS2](rendering.md).

## The Library

**Library** in the toolbar opens Sightline's start screen: your recent
**Projects** and the **Demos** it found, both searchable by name or map. It also
shows whether HLAE, CS2 and Source2Viewer-CLI were found. Turn it off at startup
in **Settings > Interface**.

## Settings

**Settings** (**Ctrl+,**) has pages for Paths, Presets, Keys and Interface, and a
search box that finds settings, shortcuts and preset names. Interface holds UI
scale, Reduce motion, the startup animation, map textures, what to do when a
map is missing, and the update check.

## Projects

A project (`.sightline`) holds your camera paths, POV shots, render settings and
the view you left it in. It points to the demo and the map rather than copying
them. **Ctrl+S** saves; the window title shows `●` when there are unsaved
changes. Undo and redo (**Ctrl+Z**, **Ctrl+Y**) keep 200 steps.
