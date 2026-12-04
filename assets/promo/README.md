# Sightline promo video (Option 16, "synth with the POV")

The videos, posters, share text and this README are in the repo. Two folders stay local and are never committed (they are listed in `.git/info/exclude`):

- `masters/`: the full-quality finals, H.264 CBR 32 Mbit/s with AAC 320k, about 100 MB each. Upload these to social sites, which re-encode whatever they get.
- `source/`: the Hyperframes compositions, about 310 MB. They hold captures from a real demo.

## Finals

| File | Size | Length | Video | Audio |
|---|---|---|---|---|
| `sightline-promo-1920x1080.mp4` | 1920×1080, 30 fps | 25.7 s | H.264 CRF 21, at most 6 Mbit/s (13 MB) | AAC 192k |
| `sightline-promo-1080x1920.mp4` | 1080×1920, 30 fps | 25.7 s | H.264 CRF 21, at most 6 Mbit/s (7 MB) | AAC 192k |

- **Repo copies:** these are encoded from the masters with `ffmpeg -i masters\<name>.mp4 -c:v libx264 -preset slow -crf 21 -maxrate 6M -bufsize 12M -pix_fmt yuv420p -c:a aac -b:a 192k -movflags +faststart <name>.mp4`.
- **Posters:** each `.jpg` beside its video is the poster at 13.0 s, the split. It is also baked in as frame 0, so players show it as the thumbnail.
- **Share text:** in `share-copy.txt`.
- **README preview:** `sightline-promo-preview.webp` is the first 20 s (no end card) as an animated WebP, 800 px wide at 15 fps (5 MB), because GitHub plays images in a README but not videos from the repo. A GIF of the same clip was 26 MB. Made with `ffmpeg -t 20 -i sightline-promo-1920x1080.mp4 -vf "fps=15,scale=800:-1:flags=lanczos" -c:v libwebp_anim -quality 70 -loop 0 sightline-promo-preview.webp`.
- **Privacy:** checked for player names, SteamIDs and demo file names on screen; none show. Check again before reusing frames from `source/`.

## The cut

1. **0 to 3.6 s:** an orbit of the 3D match.
2. **3.6 to 8 s:** keys placed with Add key, with mouse clicks.
3. **8 to 12 s:** the path camera in Sightline matched to the CS2 recording. Captions: "Preview in Sightline", then "Record in CS2".
4. **12 to 15.6 s:** a split that swings between Sightline and CS2 on an orange line.
5. **15.6 to about 20 s:** the POV.
   - It starts in Sightline's Player view, labelled "In Sightline".
   - It dissolves into the CS2 recording, labelled "In CS2", with CS2's own game sound.
   - It ends on the kill.
6. **About 20 s to the end:** the end card.
   - The logo animates from its SVG on #111215.
   - Then "Planned in Sightline → Recorded in CS2" and "Free and open source".

Music: `source/music/c4x.mp3`, a synthwave track made with ElevenLabs. `c4x.beats.json` holds its beat times, which the cuts land on.

The vertical cut is the same timeline:

- The landscape picture plays in a window at 80% scale across the middle of the frame (y 528 to 1392).
- Captions sit on the ground above it, and the side labels sit below it.
- It adds two captions in the opening: "Fly through the match" and "Plan the shot".

House rules from the reviews:

- Transitions are match-cut dissolves and soft dips only, with no flashes.
- Text is white and orange Inter, bold italic caps.
- Text never sits over busy UI.
- The POV comes last and ends on the kill.

## Re-rendering

Each folder in `source/` is a self-contained [Hyperframes](https://www.npmjs.com/package/hyperframes) 0.10.10 composition. The vertical one hard-links the same media as the landscape one. You need Node, FFmpeg and Chrome (Hyperframes downloads its own Chromium on first run).

To render one, run these in `source\landscape` or `source\vertical`:

```powershell
npx hyperframes check
npx hyperframes render --quality delivery --output raw.mp4
```

Then bake the poster and encode at 32 Mbit/s, the way `tools/finish.py` did:

```powershell
ffmpeg -ss 13.0 -i raw.mp4 -frames:v 1 -q:v 2 poster.jpg
ffmpeg -i raw.mp4 -i poster.jpg -filter_complex "[0:v][1:v]overlay=0:0:enable='eq(n,0)'[v]" -map "[v]" -map 0:a? -c:v libx264 -preset slow -pix_fmt yuv420p -r 30 -b:v 32M -minrate 32M -maxrate 32M -bufsize 32M -x264-params nal-hrd=cbr -c:a aac -b:a 320k -movflags +faststart out.mp4
```

Small text edits can be made straight in `index.html`, such as caption wording or timing (`data-start` / `data-duration`).

## Tools (for reference)

The tools in `source/tools/` produced the compositions. They expect the old `brag-output\work` folder, which is gone: its raw Sightline captures and in-game clips (about 2 GB) were deleted. Read them as a record of how it was done, not as scripts to run as they are.

- **`gen.py`:** writes every option's `index.html` from Python.
  - It holds the beat-locked timeline, captions, splits and dissolves, the logo animation and the vertical layout (`vertical_html`, `V_CSS`).
  - Option 16 is `cut16`; the vertical version is `cut16v`.
- **`cap.py`:** captured Sightline frame sequences.
  - It ran `sightline.exe --screenshot` tick by tick on temporary copies of the project, under a 6 GiB memory limit.
  - It never wrote near the original project.
- **`prep.py`:** masked and upscaled the captures.
  - It hid the "Older patch" chip and the temp-project toast.
- **`finish.py`:** the render, poster and encode step above, plus 720p web copies.
- **`copies.json`:** the share text for every option.
- **`scaffold/`:** the Hyperframes project files each composition started from.

`brag-plan.md` and `composition-brief.md` are the original plan and brief for all 20 options. Option 16 came out of round 3, built on Options 12 and 13.
