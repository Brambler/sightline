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

- CS2 stays open. Click the button again (**Play again in CS2** while a shot plays)
  to repeat the shot after a change, or to play another one.
- **Stop** pauses the demo and undoes the look. **Close CS2** closes the window and
  puts CS2's settings back. Closing Sightline does that too.
- Changes to the look, and to a POV or follow shot's FOV and camera, show in CS2 as
  you make them. After moving a path's keys, play it again.
- The drawn crosshair and the colour grade are missing here. FFmpeg adds them
  after a render.
- [Depth of field](look.md#depth-of-field) is set when CS2 starts. When you change
  it, Sightline shows **Relaunch**, which closes CS2 and opens it again.
- Starting a render closes this CS2 first.

**Settings > Play in CS2** sets the window size, what happens when a Play ends
(**Pause on the last frame** or **Play it again**), and whether CS2 keeps running
smoothly while you work in Sightline.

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
