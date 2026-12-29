# Finding your way around

Sightline has two workspaces, switched by the **Edit | Render** toggle in the
toolbar: **Edit**, where you make shots, and **Render**, where you queue them,
set the look and record.

## The Edit workspace

- **Toolbar.** Library, Open demo, Open, Save, Undo and Redo on the left; Export
  campath, [Play in CS2](check-in-cs2.md#play-in-cs2) and Render on the right. Hover
  a button to see its shortcut.
- **Left panel.**
  - **Shot list** holds every camera path, POV shot and follow shot, in the order
    you choose (see [below](#the-shot-list)).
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
- **CS2 bar** (top). Only there while CS2 is open from Sightline. It says what CS2 is
  doing. See [The CS2 bar](check-in-cs2.md#the-cs2-bar).
- **Timeline** (bottom). The transport (round and tick steps, play, the key
  navigator and speed), then the ruler and a track per path and shot. Drag its top
  edge to make it taller; double-click the edge to fit the tracks again. The wheel
  zooms over the tracks and scrolls over their names.
- **Status bar.** Chips for the demo, the map and HLAE. Click one for details and
  fixes. Some [add-ons](add-ons.md#the-add-on-chip) have a chip there too.

## The Shot list

**+ Add shot** makes a camera path, a POV shot or a follow shot. **Play list** plays
through every take, skipping the gaps between them. The list, the timeline and the
render queue all use the same order.

While CS2 is open from Sightline, the button is **Play list in CS2** and plays the list
in the game. See [Play the whole list](check-in-cs2.md#play-the-whole-list).

- **Reorder:** drag a shot by its number, or press **Alt+↑** and **Alt+↓**.
  **Sort by time** puts the list in time order once.
- **Folders:** **New folder** adds one. Drag shots onto it, or right-click a shot
  and choose **Move to folder**. Click a folder to collapse it, here and on the
  timeline. Double-click it to rename it.
- **Delete folder** (right-click) removes only the folder. Its shots stay.

## What the viewport shows

**Show ▾** turns things in the viewport on and off: this round's grenades, dead
players, map textures, the HUD mock-up, player names and the guides. None of
these choices affects a recording.

**Player names** writes each living player's name over their head, in their team
colour. It's off at first.

### Composition guides

Guides are lines over the camera's picture that help you frame a shot. They show
when you look through a path or a player, and in the preview. They are never
recorded. **G** turns them on and off. Choose which ones you want under **Show ▾**:

- **Rule of thirds**, **Centre cross**, **Diagonals** and **Golden ratio (phi grid)**.
- **Safe areas**, the parts of the frame that TV standards keep free for action and
  for titles.
- **Level and horizon**, a line along the horizon with the camera's roll and pitch.
- **Crop** darkens what a 2.39:1, 1.85:1, 4:5, 1:1 or 9:16 cut would remove.

**On Angles tiles too** adds them to the camera tiles of a player shot.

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

**Settings** (**Ctrl+,**) has pages for Paths, Presets, Keys, Interface, Play
in CS2 and [Add-ons](add-ons.md), and a search box that finds settings, shortcuts and
preset names.
Interface holds UI scale, Reduce motion, the startup animation, map textures, what
to do when a map is missing, and the update check.

## Projects

A project (`.sightline`) holds your camera paths, POV shots, render settings and
the view you left it in. It points to the demo and the map rather than copying
them. **Ctrl+S** saves; the window title shows `●` when there are unsaved
changes. Undo and redo (**Ctrl+Z**, **Ctrl+Y**) keep 200 steps.

Older versions of Sightline can't open a project saved with 0.2.0. See
[Projects](files.md#projects).
