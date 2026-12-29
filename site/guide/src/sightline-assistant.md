# Sightline Assistant

This add-on lets an assistant app on your PC, such as Claude Code, ChatGPT or Codex,
work in the Sightline you have open. You ask for a shot in your own words and watch
it being made.

For example: *Find my best AWP play, make a close chase shot, and check that the final
kill stays visible.*

## Set it up

1. Install Claude Code or the ChatGPT desktop app and open it once.
2. In Sightline, install **Sightline Assistant** in **Settings > Add-ons**. See
   [Add-ons](add-ons.md#install-one-from-the-list).
3. Its card has a row for each assistant found on your PC. Click **Set up**.
4. Close that assistant's app and open it again.

There are two rows, because some apps share their settings:

- **Claude Code and Claude's Code tab** covers the Claude Code command and the Code tab
  of Claude's desktop app. The Chat tab isn't covered.
- **ChatGPT and Codex** covers the ChatGPT desktop app, Codex and its editor extension.
  ChatGPT in the browser can't use it.

If a row says that something else is called `sightline`, or that it uses an older copy,
**Use this one** replaces that entry.

Claude Code or ChatGPT may ask you before it uses the Assistant. Allow it there. What
the Assistant may do in Sightline is set by its switches in **Settings > Add-ons**.

To let it find your own plays, right-click yourself under **Rounds & players** and
choose **This is me**.

## What it can do

Right after you install it, it can only look. It can:

- see which project and demo are open
- search the match for plays, by player, round, weapon or kind of kill
- follow where players go and where they look
- take pictures through any camera
- check a path or shot: who is in the frame, how large, whether a wall or smoke is in
  the way, and whether the camera moves too abruptly
- try out a camera without adding it to your project

For more than that, turn on its switches under **Details** on its card:

| Switch | It can then |
|---|---|
| **Move the playhead and the camera** | Take you to a moment, place the free camera and show you a shot |
| **Change paths and shots** | Make, change and delete camera paths and shots |
| **See player names** | Use names instead of numbers. It then also sees SteamIDs, and the names you typed for paths, shots and folders |

If it needs a switch that is off, it tells you which one, and so does Sightline.

> What the assistant sees goes to the company behind it. That includes pictures of the
> view, and player names if you allow them.

## Undo what it did

Each change it makes is one undo step, so **Ctrl+Z** works as always.

To take back everything from one request, click the add-on chip in the status bar and
choose **Undo all** beside that request. Your own edits are never undone. See
[The add-on chip](add-ons.md#the-add-on-chip).

If you change the project while the assistant is working, its next change is refused.
It looks again and goes on from what you have now.

## Limits

- Only one assistant can be connected at a time.
- It can't open or save a project, start CS2 or record. You do that.
- While CS2 is open, it can't change the path or shot CS2 is showing, and it can't delete
  the one you have selected. It can't change anything while a play list runs, nor while
  CS2 closes. See [While CS2 is open](add-ons.md#while-cs2-is-open).
- Its pictures are Sightline's 3D view, not CS2's. The gun, the sky, fog and the colour
  grade are missing, and the HUD is only an approximation.
- It only works with a Sightline on the same PC.

## If it doesn't connect

- **The app can't find Sightline:** check that Sightline is open and the add-on is
  switched on. Then close the assistant's app and open it again.
- **After an update of the add-on:** close every app that uses it and open them again.
  They still run the old copy.
- **"No assistant found":** install Claude Code or the ChatGPT desktop app, open it once,
  then come back to the page.
- **It works everywhere but in one coding project:** that project has its own entry
  called `sightline`, which hides yours there.

## Remove it

Click **Remove…** under **Details** on its card. That also takes its entry out of the
assistants' settings. The shots it made stay in your projects.

## Where it comes from

Its source and downloads are in
[its own repository on GitHub](https://github.com/Brambler/sightline-mcp).
