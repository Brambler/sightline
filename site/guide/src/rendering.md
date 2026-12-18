# Rendering in CS2

Sightline records through HLAE in CS2 itself, so the frames are real game
frames. Every shot in the queue records in one CS2 launch.

> **CS2 is always started with `-insecure` when Sightline records.** That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This can't be switched off.

## The Render workspace

Switch to it with the **Edit | Render** toggle or **Render…** in the toolbar.

- **Queue** (left). Every path and shot in demo order, each with a tick box.
  Click one to see it; **All** and **None** tick everything or nothing. **Play
  queue** plays just the ticked shots.
- **Viewport.** Looks through the selected shot, letterboxed to the output size.
- **Output tab.** Format, size, frame rate, the output folder (**Browse…**),
  sound, and "Also make a video" for image sequences. A disk estimate is checked
  against the free space.
- **Look tab.** See [The look](look.md).
- **Advanced tab.** Your own config files and console commands, run before
  recording. Sightline lists which lines it will run and which it skips, and
  why.
- **Footer.** A readiness line ("Ready · 3 shots · 21 s"), every problem found
  with a **Fix** button where there is one, **Start render in CS2** and **Export
  campath only**.

## Formats

| Format | Notes |
|---|---|
| MP4 | Quality Standard, High or Very high. |
| MP4 lossless | Large files. |
| AVI lossless | |
| ProRes | For editing. |
| TGA, BMP or PNG sequence | One image per frame. PNGs are recorded as TGA and converted afterwards, so they need extra space for a while. |
| Custom | An HLAE preset of your own. |

Video formats, PNGs, sound, the colour grade and the drawn crosshair need HLAE's
FFmpeg package.

## What happens when you click Start

1. Sightline saves CS2's settings and checks the installs and the folder. It
   refuses an output folder inside CS2's install.
2. CS2 starts through HLAE, windowed, at your output size.
3. A script plays the demo to each shot, applies its look, and records it with a
   short lead-in. The progress view shows each shot, a bar and the time left.
4. CS2 closes. Sightline puts back any CS2 settings that changed, including your
   video settings and crosshair.
5. FFmpeg applies the colour grade and crosshair, converts PNGs, makes the video
   and adds the sound, as needed.
6. Each shot is checked from the receipts the script wrote: for a camera path,
   every frame's camera against Sightline's preview; for a POV shot, that CS2
   showed the right player through their eyes. Each shot is marked **PASS** or
   **FAIL** in a report.

Past renders stay in the left panel; click one to open its report. From a report
you can put failed shots back in the queue to look at them and render again.

## Where files go

Each render makes a batch folder with a folder per shot. The output folder is,
in order: the one in the render settings, `render_dir` in your local settings,
or `%TEMP%\Sightline\renders`.

## Export campath only

**Export campath** writes the active path as an HLAE campath file, if you'd rather
record it yourself with `mirv_campath`. Times in the file are seconds from the
demo's start (tick ÷ tick rate).

## Older demos

Sightline compares the demo's patch with your CS2 install and warns when the
demo is older. It never refuses: CS2 decides which older demos it plays. Demos
one patch old have played and recorded fine.
