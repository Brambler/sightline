# Checking shots in CS2

Sightline's viewport shows the camera and the timing, but not CS2's own picture.
Before a full render you can look at a shot in the game in two ways:

- **Play in CS2** shows it in a CS2 window that stays open. Nothing is recorded.
- **Test look** records two seconds, with the look and without it, and plays them
  in Sightline.

Both need HLAE, and both start CS2 with `-insecure`, like a render. VAC is off
until you close that CS2 and start the game normally.

## Play in CS2

Select a POV or follow shot, or a camera path, and click **Play in CS2** in the
toolbar. CS2 opens in a window, goes to the shot and plays it with the look its
render would get.

- CS2 stays open. Select another path or shot and click the button again to play that
  one.
- [The CS2 bar](#the-cs2-bar) at the top of Sightline says what CS2 is doing.
- Changes to the look, and to a POV or follow shot's FOV and camera, show in CS2 as
  you make them. After moving a path's keys, play it again.
- The drawn crosshair and the colour grade are missing here. FFmpeg adds them
  after a render.
- [Depth of field](look.md#depth-of-field) is set when CS2 starts. When you change
  it, the bar offers **Restart CS2**.
- Starting a render closes this CS2 first.

**Settings > Play in CS2** sets the window size, what happens when a Play ends
(**Pause on the last frame** or **Play it again**), and whether CS2 keeps running
smoothly while you work in Sightline.

### The CS2 bar

While CS2 is open from Sightline, a bar at the top of the window says what it is
doing, for example that it is loading the demo or which shot it is playing.

- **Stop** pauses the demo and undoes the look.
- **Close CS2** closes the game and puts its settings back. Closing Sightline does that
  too.

The bar also tells you when CS2 is out of date:

| The bar says | What to do |
|---|---|
| Changed since. CS2 still shows the older version. | Click **Play again** to see the shot as it is now. |
| This shot's depth of field needs a CS2 restart. | Click **Restart CS2**. |
| CS2 has another demo loaded. | Click **Play again**. |

CS2 only closes or restarts when you click.

### When an add-on can't make a change

While CS2 is open, [add-ons](add-ons.md#while-cs2-is-open) can't change everything. If one
tries, the bar names the add-on and what it couldn't do:

- **"… while CS2 is showing it."** The add-on tried to change the path or shot CS2 is
  showing. Click **Stop** if you want to allow it, then let the add-on try again.
- **"… while CS2 is open."** There are two reasons for this one:
  - The play list is running. Wait until it's over, or click **Stop** to end it.
  - The add-on tried to delete the path or shot you have selected. Select another one and
    let the add-on try again, or delete it yourself.

Nothing in your project was changed.

### Marks in the Shot list

While CS2 is open, the Shot list shows:

- **▶** on the path or shot CS2 is playing.
- **A dot** on every path or shot that is new since CS2 opened, or that has changed
  since CS2 last had it. Point at the dot to see which.

The marks go when CS2 closes.

### Play the whole list

While CS2 is open, **Play list** above the Shot list becomes **Play list in CS2**. It
plays every path and shot in the game, one after the other, from the first one.

- In the Render workspace the button is **Play queue in CS2**. It leaves out the shots
  you haven't ticked.
- To start further down, right-click a path or shot and choose **Play from here in
  CS2**. This opens CS2 if it isn't open yet.
- The bar gets **Previous**, **Pause** and **Next**. **Stop** ends the list.
- Between two shots the picture stands still for a moment, up to about a second.
- The list ends on the last picture of the last shot, whatever you chose for when a
  Play ends.
- A shot that can't be played is left out, and Sightline names it.
- Depth of field is set when CS2 starts, so shots that need another setting play
  without theirs. Sightline names those too.

## Test look

In the Render workspace, below **Start render in CS2**:

- **Test look** records two seconds of the selected path or shot, starting at the
  playhead. If the playhead is outside it, or for a follow shot, the test starts at
  the shot's own start.
- **Test all looks** does this for every ticked path and shot in one CS2 launch.

Each is recorded twice, once with its look and once plain. CS2 then closes, and
the clip loops in the viewport:

- **Look**, **Plain** and **Previous** switch between the look, the game as it is,
  and your last test of the same part.
- **Wipe** splits the picture, so you can compare two of them side by side.
- If you change the look afterwards, Sightline says so and offers **Test again**.

A test goes through the same steps as a render, so the colour grade, the drawn
crosshair and depth of field are included. It needs HLAE's FFmpeg package. You
can't use the rest of Sightline while a test runs; **Cancel** stops it.

Tests are listed under Past renders until you close Sightline, which deletes them.
