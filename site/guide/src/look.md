# The look

The look is what CS2 shows on screen while a shot records: the HUD, names, the
crosshair, the sky and so on. Sightline sets it with cvars and HLAE commands for
each shot and puts every setting back afterwards.

## Where you set it

- **For the project:** the Render workspace's **Look** tab.
- **For one path or shot:** the **Visuals** row on its card. Choose the
  project's look, a copy of it to change, or a preset.
- **Before each render:** Sightline shows the look options before recording, so
  you can check them. Turn this off in the prompt or in Settings.

## Presets

| Preset | What it shows |
|---|---|
| **Clean** | No HUD, no names over players, no X-ray, no demo bar, no build number or FPS readouts. The default. |
| **Frag clip** | The crosshair and kill feed only. The kill feed shows just the POV player's kills, highlighted and without assists. |
| **Game HUD** | CS2's normal HUD. |

**+ Save as preset** keeps your current settings as a preset of your own. Your
presets are saved per Windows user and listed in **Settings > Presets**. You can't save
over the three presets above.

### Change a preset you already use

To change one of your presets, save it again under the same name. The button then says
**Update preset**.

Every path and shot in the open project that uses the preset unchanged follows it, in
one undo step. The ones you customised stay as they are.

Opening an older project never changes a look by itself. If one of its presets is newer
now, Sightline says so and offers:

- **Update shots** takes the newer preset.
- **Keep as customised** keeps the look as it is and stops asking.

For an older project with the **Frag clip** look, **Update shots** also takes the
preset's [Show on](#show-on). The HUD and kill feed then go from that project's camera
paths and follow shots.

## The cards

- **HUD and kill feed.** Which HUD to show, and the kill feed's options: only the
  POV player's kills, highlight them, [hide assists](#hiding-assists), and how long each
  notice stays. In the project's look it also has [Show on](#show-on).
- **Player view** (POV shots only). The gun (shown or hidden, position, FOV and
  hand) and the crosshair:
  - **Player's own**: CS2 draws the player's crosshair when the HUD shows one.
  - **None**: no crosshair.
  - **Drawn**: Sightline draws one onto the frames afterwards, from a CS2
    crosshair share code or the player's own code read from the demo. It needs
    FFmpeg.
- **World.** Swap the sky for another sky from CS2, tint it or black it out;
  turn fog off; fix the exposure so it doesn't adapt.
- **Hidden while recording.** Names over players, X-ray, the demo bar, CS2's
  build number and the FPS and ping readouts. You can also replace player names
  with Player 1, Player 2 and so on.
- **Depth of field.** Blurs what is behind the focus. See [below](#depth-of-field).
- **Colour grade.** Brightness, contrast and saturation sliders, and an
  optional `.cube` LUT. FFmpeg applies the grade after CS2 closes, so it shows in
  the render, not in Sightline's viewport.

To check a look in the game before you render, see
[Checking shots in CS2](check-in-cs2.md).

## Show on

**Show on** chooses which shots get the project's HUD and kill feed: **POV shots**,
**Follow shots** and **Camera paths**. It is in the **HUD and kill feed** card on the
Render workspace's **Look** tab.

New projects start with POV shots only. Projects from older versions keep all three, so
they look as before.

A path or shot with a look of its own doesn't follow **Show on**.

## Hiding assists

Tick **Hide assists** in the **HUD and kill feed** card, with the other kill feed
options. Only the killer is named then: no assister, no "+" and no flash icon.

It is off unless you turn it on. The **Frag clip** preset has it on.

## Depth of field

Depth of field keeps the camera's subject sharp and blurs what lies behind it.
ReShade draws it in CS2, so it shows in the render, in Test look and in Play in
CS2, but not in Sightline's viewport.

**To install ReShade,** click **Install ReShade...** in the **Depth of field** card.
That opens the HLAE window; click **Install ReShade** there. Sightline downloads
ReShade 6.9.1, HLAE's ReShade add-on and the blur effect, checks every file, and
keeps them in its own tools folder. Nothing goes into the game folder. ReShade is
only loaded when a shot has depth of field on.

**To use it,** tick **Blur what's out of focus**, then set:

- **Focus at:** how far from the camera the picture stays sharp, in game units. A
  player is 72 units tall.
- **Blur:** how strong the blur is.

Limits:

- Only what is farther away than the focus blurs. Anything nearer stays sharp, and
  so does the gun.
- The focus stays the same for the whole shot.
- One CS2 launch can only use one setting. Shots with a different focus or blur need
  separate renders; the checklist says so and offers **Render selected**. Shots
  without depth of field can go in the same render.

## Custom player names

Give a player another name for this project, for example a nickname:

- In the Render workspace, open **Player names** on the **Look** tab and type it in.
- Or right-click a player under **Rounds & players** and choose **Rename…**.

The name shows in Sightline, in the HUD mock-up and in recordings. An empty field or
**Reset** brings the player's own name back. **Replace names with Player 1, Player
2, …** still covers everyone you haven't renamed. Bots keep their names.

The names are saved in the project file, together with the players' SteamIDs.

## The HUD mock-up

When you look through a path or a player, Sightline draws a schematic of what
the look leaves on screen: the kill feed (with the demo's real kills and CS2's
timing), the team bar, health, ammo, radar outlines and the crosshair. It's a
guide to the layout, not a picture of CS2's HUD. Turn it off with **Show ▾ > HUD
mock-up**.

> Rendered frames show what CS2 shows. The defaults hide names, but check your
> frames before you publish them.
