# Rendering in CS2

Sightline records through HLAE in CS2 itself, so the frames are real game
frames. Every shot in the queue records in one CS2 launch.

> **CS2 is always started with `-insecure` when Sightline records.** That turns
> VAC off for that session, so you can't join secured servers until you restart
> the game normally. This can't be switched off.

## The Render workspace

Open it with **Record…** in the toolbar. That doesn't start a recording.

- **Selected shot** or **Queue** (top of the right column). Records just the shot you
  have selected, or every ticked one. Recording the selected shot leaves the ticks as
  they are.
- **Queue** (left). Every path and shot in the Shot list's order, each with a tick
  box. Click one to see it; **All** and **None** tick everything or nothing. **Play
  queue** plays just the ticked shots, and does so
  [in CS2](check-in-cs2.md#play-the-whole-list) while CS2 is open from Sightline. A
  folder's tick box covers everything in it.
- **Viewport.** Looks through the selected shot, letterboxed to the output size.
- **Output tab.** Format, size, frame rate, the output folder (**Browse…**),
  sound, and "Also make a video" for image sequences. A disk estimate is checked
  against the free space.
- **Look tab.** See [The look](look.md).
- **Advanced tab.** Your own config files and console commands, run before
  recording. Sightline lists which lines it will run and which it skips, and
  why.
- **Footer.** A readiness line ("Ready · 3 shots · 21 s"), every problem found
  with a **Fix** button where there is one, **Record … in CS2** and **Export
  campath only**. **Test look** and **Test all looks** below it record a short
  sample first; see [Checking shots in CS2](check-in-cs2.md#test-look).

If you have an add-on that renders, a switch at the top of the right column chooses
between CS2 and that add-on. See [Render in Blender](render-in-blender.md).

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

## What happens when you click Record

1. Sightline checks the installs and the folder, and keeps a copy of CS2's
   settings. It refuses an output folder inside CS2's install. If it can't read
   one of the settings files, it names the file and doesn't start CS2.
2. CS2 starts through HLAE, windowed, at your output size.
3. A script plays the demo to each shot, applies its look, and records it with a
   short lead-in. The progress view shows each shot, a bar and the time left.
4. CS2 closes. Only then does Sightline put back any CS2 settings that changed,
   including your video settings and crosshair. If CS2 stays open, for example
   after you cancel, close it and leave Sightline open for a few seconds.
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

**Export campath only** writes the active path as an HLAE campath file, if you'd rather
record it yourself with `mirv_campath`. Times in the file are seconds from the
demo's start (tick ÷ tick rate).

## Recording needs the demo file

If Sightline can't read the demo, it may still open its saved copy of the match.
You can edit with that copy, but not record. See
[Troubleshooting](troubleshooting.md#the-status-bar-says-demo-unreadable--saved-copy).

## Older demos

Sightline compares the demo's patch with your CS2 install and warns when the
demo is older. It never refuses: CS2 decides which older demos it plays. Demos
one patch old have played and recorded fine.
