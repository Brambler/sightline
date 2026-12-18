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
| **Frag clip** | The crosshair and kill feed only. The kill feed shows just the POV player's kills, highlighted. |
| **Game HUD** | CS2's normal HUD. |

**+ Save as preset** keeps your current settings as a preset of your own. Your
presets are saved per Windows user and listed in **Settings > Presets**.

## The cards

- **HUD and kill feed.** Which HUD to show, and the kill feed's options: only the
  POV player's kills, highlight them, and how long each notice stays.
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
- **Colour grade.** Brightness, contrast and saturation sliders, and an
  optional `.cube` LUT. FFmpeg applies the grade after CS2 closes, so it shows in
  the render, not in Sightline's viewport.

## The HUD mock-up

When you look through a path or a player, Sightline draws a schematic of what
the look leaves on screen: the kill feed (with the demo's real kills and CS2's
timing), the team bar, health, ammo, radar outlines and the crosshair. It's a
guide to the layout, not a picture of CS2's HUD. Turn it off with **Show ▾ > HUD
mock-up**.

> Rendered frames show what CS2 shows. The defaults hide names, but check your
> frames before you publish them.
