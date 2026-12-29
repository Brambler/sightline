# Highlights

The **Highlights** page (**Match ▾ > Highlights** in the left panel) finds the
moments worth filming in the loaded demo, from its kills. Nothing is uploaded or
guessed: it reads the same kills shown on the timeline. If no kills can be read
from a demo, the page says so (see
[Troubleshooting](troubleshooting.md#a-demo-shows-no-kills)).

## What counts as a moment

A moment is one player's run of kills in one round, before that player died.
Each gets tags:

| Tag | Means |
|---|---|
| Ace | Five enemies killed in the round |
| 4k, 3k | Exactly four or exactly three kills in the round |
| Clutch 1vN | Last of their team alive against two or more, got a kill after being left alone, and their team won the round |
| Collateral | Two kills on the same tick |
| Quick | Two or more kills within 3 seconds |
| Jump kill | A kill while in the air |
| Knife, Zeus | A kill with the knife or the Zeus |

Team kills, world damage and the bomb never count. Moments are scored by their
biggest tag plus bonuses for the others, and listed best first.

Each moment covers 3 seconds before its first kill to 1.5 seconds after its last,
kept inside the round and the player's life.

## Using the list

- **Filter chips** show only moments with the tags you choose (none chosen shows
  all). Pick a player to see just theirs.
- **Best first** or **In order** sorts the list.
- Click a row to jump to the moment.
- The buttons under a row make a **POV shot**, a **Follow shot**, an
  [**Impact shot**](#impact-shots) or a **New path here** from the moment, as one undo
  step. POV and follow shots aren't available for bots.
- Right-click a row for **Go to first kill**.

## Impact shots

An impact shot shows the frag from the victim's side. A low camera stands beside the
player as they are hit and fall. To make one:

- click **Impact shot** under a moment. It takes the moment's best kill.
- or right-click a kill under **Rounds & players** or on the timeline, and choose
  **Impact shot**.

Sightline looks for a place where walls, other players and smoke aren't in the way. If
there is no good place, it says so. If it isn't sure, the card says what to check.

### Change the camera

The **Impact shot** card on the right has:

| Setting | Does |
|---|---|
| **Side** | Left or right of the victim, seen from the killer |
| **Angle** | 90° is side on. Less looks from behind the victim, more from the killer's side |
| **Distance** | How far the camera is from the victim |
| **Height** | How high it is above the floor |
| **FOV** | How wide the picture is |
| **Before** and **After** | How long the shot runs before and after the hit |

An impact shot is a camera path. If you move one of its keys by hand, it becomes an
ordinary path and the card goes away. Undo brings it back.

### See the fall in Sightline

A demo doesn't hold how the body falls, so the 3D view can't show it at first. The shot
works without it, and CS2 draws the fall when you record.

To see it in Sightline, click **Capture body in CS2** on the card. CS2 opens, plays the
death and closes again. The body can fall differently in the recording. This doesn't
work for bots.
