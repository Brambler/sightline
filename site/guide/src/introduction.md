# Sightline guide

Sightline is a free, open-source Windows app for cinematic shots of
Counter-Strike 2 demos. You plan the shots in a 3D recreation of the match, then
[HLAE](https://github.com/advancedfx/advancedfx) records them all in-game in one
CS2 launch.

1. **Load a demo.** Open a `.dem` from the Library or drop it on the window.
2. **Scrub the match.** The map, the players, grenades and kills, on a timeline
   of rounds.
3. **Place your shots.** Camera paths made of keys, or POV and follow shots of a
   player.
4. **Record in CS2.** Queue the shots, pick a look and render.

Normally that work happens inside the game: type `mirv_campath` commands,
record, watch, nudge a key, record again. Sightline's preview uses HLAE's own
interpolation, so what you see is what HLAE plays, and the trial and error stays
out of the game.

## Where to start

- New to Sightline? Read [Installing Sightline](install.md), then
  [Your first shot](first-shot.md).
- The app has a getting started tour. The Library offers it the first time;
  **Help > Getting started tour** starts it again.
- Looking for a key? See [Keyboard and mouse](controls.md), or click
  **? Controls** over the viewport.

This guide is for Sightline **0.1.9**, the latest release. If something here
doesn't match your copy, update with **Help > Check for updates**. Some features
that were new in 0.1.7, such as Play in CS2 and Test look, aren't covered yet. The
[0.1.7 release notes](https://github.com/Brambler/sightline/releases/tag/v0.1.7)
describe them.

> **Sightline is vibe-coded.** Almost all of its code was written by an AI
> (Claude) under one person's direction. Its preview is tested against HLAE's own
> math and every render is checked against the preview, but expect rough edges
> and [report them](https://github.com/Brambler/sightline/issues).
