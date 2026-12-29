# Troubleshooting

## The installer is blocked by SmartScreen

The MSI isn't code-signed yet. Choose **More info > Run anyway**, and check the
download against the release's `.sha256` file if you want to be sure.

## The map is a grey grid

The demo's map isn't in your map folder. Click the **Map** chip in the status bar
and choose **Import from CS2** (needs Source2Viewer-CLI), or **Choose a .glb…**.
See [Maps and player models](maps.md).

## Players are capsules

Source2Viewer-CLI wasn't found, or a model failed to export. The loading card in
the viewport's top-right corner says which, with a fix. The log file
(**Help > Open log folder**) gives the reason for each player.

## The status bar says "Demo unreadable · saved copy"

Sightline can't read the project's demo file: it was moved, deleted or damaged.
It opened the copy of the match it saved the last time it read the demo. You can
scrub, edit and save as before, but you can't record.

To record again, open a good copy of the demo with **File > Open demo**, then save
the project.

This works for demos last read by Sightline 0.1.3 or later. If there is no saved
copy, you need the demo itself.

## A demo shows no kills

Some demos from autumn 2023 opened without kills, highlights, smokes or fires in
0.1.8 and earlier. Update to 0.1.9 and open the demo or its project again.

If the **Rounds & players** and **Highlights** pages say "No kills could be read
from this demo", you can still scrub the match and make shots.

## A Cubic path with fewer than four keys

Cubic smoothing needs at least four keys. Add more, or switch the path to
**Linear**, which needs two. The preview never quietly falls back to linear.

## The path camera won't show

The path needs enough keys, and the playhead must be where the path has a pose.
The hint strip at the top of the viewport says why it isn't showing.

## The render checklist shows a problem

Each line in the Render footer says what's wrong and most have a **Fix** button.
Common ones:

- **HLAE, Steam or CS2 not found:** set them in **Settings > Paths**, or install
  HLAE from **Help > Install or update HLAE**.
- **HLAE is too old:** Sightline needs 2.191.0 or newer. **Update HLAE**
  opens the HLAE window, where you can install the latest release.
- **FFmpeg not found:** install HLAE's FFmpeg package. It's needed for video
  formats, PNGs, sound, the colour grade, the drawn crosshair and Test look.
- **Shots with different depth of field need separate renders:** untick some, give
  them the same values, or click **Render selected**.
- **Not enough free space:** choose another output folder, or a smaller format.
- **Older patch:** a warning only. CS2 may or may not play the demo.

## A shot failed its check

Open the report from **Past renders**. It says which check failed and offers
**Jump to worst frame** for camera paths. A POV shot fails if CS2 didn't show
that player's eyes, for example because the player wasn't alive.

## CS2 won't join servers after a render

Sightline starts CS2 with `-insecure`, which turns VAC off. Close CS2 and start it
normally from Steam.

## My CS2 settings changed

Sightline puts back your video settings and crosshair once CS2 has closed. This
also works if HLAE failed after it had started CS2, or if CS2 stayed open after
you cancelled. Close CS2 and leave Sightline open; it puts them back within a few
seconds. If Sightline was closed first, start it again.

If anything is still off, set it back in CS2's own settings.

## Sightline asks "Which CS2 settings do you want?"

Your CS2 settings changed after Sightline made its copy, and it can't tell whether
you or CS2 changed them.

- **From before Sightline opened CS2** puts the copy back.
- **As they are now** leaves everything as it is.

Sightline keeps the version you don't pick, in the folder named in the question.

## Sightline can't read a CS2 settings file

Sightline doesn't start CS2 if it can't copy your settings first. The message
names the file. Close CS2 and any program that has the file open, then try again.

## An older Sightline can't open my project

Projects saved with 0.2.0 don't open in 0.1.10 or older. Update that copy of Sightline.
See [Projects](files.md#projects).

## Sightline asks about a project before it opens

The project uses a shared folder on another computer, or brings its own commands for
CS2. See [Projects](files.md#this-project-asks-for-more-than-its-cameras).

## An add-on doesn't start or connect

Its card in **Settings > Add-ons** says why. See
[If an add-on doesn't start](add-ons.md#if-an-add-on-doesnt-start), and for the
Assistant [If it doesn't connect](sightline-assistant.md#if-it-doesnt-connect).

## Still stuck?

[Open an issue](https://github.com/Brambler/sightline/issues/new/choose) with
what you did, what you expected and what happened. The newest file from **Help >
Open log folder** helps; read it first, because it can hold file names and paths.
Don't attach demos or screenshots that show player names.
