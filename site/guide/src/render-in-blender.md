# Render in Blender

This add-on draws your camera paths and follow shots in Blender instead of recording
them in CS2. You can give them other light, weather, lenses and materials.

A POV shot can't be rendered this way. Record it [in CS2](rendering.md).

## What you need

- **Blender 5.3**, free from [blender.org](https://www.blender.org/download/) or the
  Microsoft Store. Blender 5.4 and newer don't work with it yet.
- **CS2** and **Source2Viewer-CLI**, because the map comes from your own CS2. See
  [Installing Sightline](install.md#source2viewer-cli).
- **Memory:** about 8 GB free the first time you render a map, and 6 GB free for each
  render. 32 GB in the PC is comfortable.
- **Disk space:** about 13 GB free the first time you render a map. Up to 12 GB of it
  is kept, so the next render starts sooner.
- **A graphics card.** NVIDIA cards are tested. AMD and Intel cards are used when
  Blender supports them, but they are untested. Without a card Blender can use, the
  processor draws, which takes many times longer.

## Set it up

1. Install **Render in Blender** in **Settings > Add-ons**. See
   [Add-ons](add-ons.md#install-one-from-the-list).
2. Look at the rows on its card. They show what was found and what is missing. If
   Blender wasn't found, choose its `blender.exe` there.

The card also shows how much disk space the kept map files use, with a button to
clear them.

## Your first render

1. Open the Render workspace. At the top of the right column, switch from **CS2** to
   Blender. The switch is only there when a renderer is installed.
2. Select a camera path or a follow shot.
3. Pick a look: one of twelve moods, five camera styles and four materials. You can
   change every setting behind them under **Settings**.
4. Click **Quick preview**. It draws a few rough frames, so you can judge the look
   before the long wait. It also says how long the whole shot will take.
5. Click **Render** when you like it. Sightline has to stay open until it's done.

The first render of a map prepares the map first. That takes from several minutes to
half an hour, once per map.

To render more than one shot, tick them in the queue and click **Render the … ticked
shots**.

**Save as mine…** keeps a look you made, so you can use it for other shots.

## How long it takes

One finished 1920x1080 picture takes about 30 seconds on a fast card. At 60 frames
per second, a 5-second shot is 300 pictures, so it takes about two and a half hours.

**Cancel** stops a render. The finished frames are kept, and **Resume** goes on from
there.

## Your renders

Every render is kept as its own version, with its scene, settings and pictures.
**Play** opens the video and **Open folder** shows the files. If you haven't chosen a
render folder, they go to `Videos\Sightline`.

You can open a version's scene in Blender and change it yourself. **Copy brief for an
AI** copies a text you can give to an AI assistant, so that it can help with the
scene.

### Share the pictures, not the folder

A render folder holds the map and its textures, which belong to Valve. Share the
pictures and the video, not the folder.

### Render folders from somebody else

A render folder can hold code. If a folder wasn't made on your PC, or was moved,
Sightline asks before it goes on with it. Click **Go on** only if you trust whoever
made it.

Never start `tools\run.cmd` in a render folder from somebody you don't trust.

## Known limits

- **Players move by an estimate.** They walk, run and crouch, but they don't shoot,
  jump or fall, because a demo doesn't hold that.
- **Nuke:** a white glass door has the wrong colour, and a floor grating shines too
  little.
- **Mirage:** two spots come out wrong when NVIDIA's OptiX draws. That is mostly in
  previews. Finished pictures only use OptiX if you choose it.

## What it does on your PC

It starts Blender and Source2Viewer-CLI, and never starts CS2. It reads CS2's files
and changes nothing there. It doesn't go online.

Its source and downloads are in
[its own repository on GitHub](https://github.com/Brambler/sightline-blender).
