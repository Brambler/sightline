# One round. Every angle.

Sightline 0.1.6’s primary promo is the **original-score edit with the new sky and colour grade shots**. It follows one round on Cache from finding the highlight through recording the full five-kill ace.

| Format | Film with sound | Poster |
| --- | --- | --- |
| Landscape | [1920 × 1080](sightline-promo-1920x1080.mp4) | [JPG](sightline-promo-1920x1080.jpg) |
| Portrait | [1080 × 1920](sightline-promo-1080x1920.mp4) | [JPG](sightline-promo-1080x1920.jpg) |

Both films run 86.4 seconds at 60 fps (5,184 frames), H.264 with 48 kHz stereo AAC. Portrait reframes the action and rearranges the editor details. Both use the same music and game audio. The posters come from the title at 0:07.73; they do not replace the opening frame.

The [README preview](sightline-promo-preview.webp) is a silent 16.2-second loop at 800 × 450, 15 fps. It samples the camera grid, key placement, the preview-to-game wipe, the six looks and the POV. [Share text](share-copy.txt) accompanies either format.

## Chapters

| Start | On screen |
| --- | --- |
| 0:00 | Open on the play, then rewind to the round. |
| 0:09.6 | Find the ace in Highlights. |
| 0:14.4 | Compare nine angles at one tick and try follow cameras. |
| 0:24 | Split the shot in the schedule. |
| 0:28.8 | Place eleven keys with a floating preview, then stretch six keys together. |
| 0:37.2 | Check a near pass and apply a suggested fix on the same path. |
| 0:40.8 | Wipe from the preview to the CS2 recording. |
| 0:45.6 | Choose HUD and crosshair settings. |
| 0:49.2 | Switch from daylight to sunset to storm, then from natural colour to monochrome to vivid. |
| 0:52.8 | Queue four shots for a single CS2 launch or export a campath. |
| 0:57.6 | Play the complete ace. Each diamond lights on a kill. |
| 1:21.6 | Trace the camera path in the logo and fade in the wordmark. |

## Production and uploads

For social uploads, use the full-quality files in `assets/promo/masters/primary/` in the production checkout. They have the same filenames as the repository MP4s. The repository copies use two-pass H.264 at 4,050 kbit/s with the master audio copied intact.

The local `source/one-round/primary/` folder holds the packaging script, viewing page and earlier cuts. The selected masters came from `source/one-round/remix/` (Skies). The original recordings play at native speed; the new Look shots were recorded at 60 fps. Each sky and grade uses a separate take at matching demo ticks, with real settings shown alongside it. Sightline applies grades after recording. The HUD and crosshair shots illustrate the controls. The final edit and soundtrack were assembled outside Sightline.

Keep masters, source material, projects and demos out of Git. The editor captures use numeric aliases and suppress toasts. Check any new material for names, IDs, filenames and local paths before sharing.
