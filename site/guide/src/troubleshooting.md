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
the viewport's top-right corner says which, with a fix.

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
- **FFmpeg not found:** install HLAE's FFmpeg package. It's needed for video
  formats, PNGs, sound, the colour grade and the drawn crosshair.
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

Sightline puts back your video settings and crosshair after every render, once
CS2 has closed. If CS2 crashed mid-render, start Sightline again and let it
finish; if anything is still off, set it back in CS2's own settings.

## Still stuck?

[Open an issue](https://github.com/Brambler/sightline/issues/new/choose) with
what you did, what you expected and what happened. Don't attach demos or
screenshots that show player names.
