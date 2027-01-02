# POV and follow shots

A **POV shot** records a player's own view, through their eyes, the way CS2's
in-eye spectator mode shows it. A **follow shot** hangs a camera off the player,
for example over their shoulder, and turns with their aim.

Both are tied to a player and a range of ticks. Bots can't be used: CS2 finds
the player to spectate by SteamID, and bots don't have one.

## Making one

- **+ Shot** above the picture: **+ POV shot of…** or **+ Follow shot
  of…**, then pick a living player. The shot starts at the playhead and lasts
  5 seconds.
- From the viewport: in the free view, click a player and choose **POV shot from
  here** or **Follow shot from here**. **Look through their eyes** switches to
  Player view.
- From a kill: right-click it on the timeline or on the **Match** tab, and
  choose **POV of this kill** or **Follow this kill**. The shot covers the 5
  seconds up to the kill, through the killer.
- From Player view: watch a player (**[** or **]**, or click them on
  the **Match** tab), then **Make POV shot from here** or **Follow shot** in
  the viewport bar.
- From [Highlights](highlights.md).

A shot never runs past the player's death; it ends one tick before at the latest.
The exception is a follow shot that [stays on the body](#staying-on-the-body).

## Timing

- On the timeline, a shot is a bar in its team's colour, with a red tick where
  the player dies. Drag an end to trim it, or the middle to move it.
- In the shot's card, set **In** and **Out** to ticks, or press **Set In** /
  **Set Out** to mark them at the playhead.
- **Split here** in the card (or **Split at playhead** in the timeline's
  right-click menu) cuts a shot into two, the second starting at the playhead.

## Choosing a camera: Angles

With a player shot selected, **Angles** shows the same moment from several
cameras at once: the player's POV and seven follow framings (Over the shoulder,
High shoulder, On the shoulder, Behind the head, Chase, In front, Overhead). The
camera path's view is there too, if a path covers that tick.

- **Grid** shows them all; **Strip** shows them in a row.
- Click a tile to try that camera. Nothing changes on the shot until you choose
  **Assign camera**; **Keep original** discards the trial.
- **Save as another shot** keeps both: the shot as it was, and a second one over the
  same range with the new camera. The new shot starts outside the queue.

## Follow camera settings

A follow shot's **Camera** card starts from a framing and lets you adjust it:

- **Back, Right, Up:** where the camera sits relative to the player's eyes.
- **Points at:** along the player's aim, or at the player.
- **Turn, Tilt, Roll:** extra rotation.
- **Up and down:** how much of the aim's pitch the camera follows.
- **Smoothing:** how much the aim is smoothed, so the camera doesn't shake.

Only **Over the shoulder** has been recorded in CS2 so far; the other framings
use the same maths with other numbers.

## Staying on the body

A follow shot normally ends when the player dies. To keep filming the body, open
the shot's **After the death** card and tick **Stay on the body after death**.

- **Ride** picks the point the camera follows: the head, which moves with every
  bounce, or the back, which is steadier.
- **Run on to the body's end** lengthens the shot to 10 seconds after the death, or
  to the end of the round if that comes first.

A demo doesn't store how a body falls; CS2 works it out as the demo plays. Until you
capture it, Sightline's preview holds the camera where the player died. **Capture
body in CS2** opens CS2 with `-insecure`, plays the death, saves the movement for the
preview and closes CS2 again.

The render follows the real body, with or without a capture. The body falls a little
differently each time, so the preview is close but not exact.

## Frame rate, FOV and sound

Each shot can have its own frame rate and FOV (unticked: the project's), and can
record the game's sound. Demo voice chat is never recorded.
