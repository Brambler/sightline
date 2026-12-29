# Add-ons

Add-ons are extra programs that work with Sightline. You choose which ones you
want, and Sightline works without any.

Open **Settings > Add-ons** to see what there is. These two are on the list:

- [Render in Blender](render-in-blender.md) draws your camera paths and follow
  shots in Blender, with other light, weather, lenses and materials.
- [Sightline Assistant](sightline-assistant.md) lets an assistant app such as Claude
  or ChatGPT work in the Sightline you have open.

## Install one from the list

Each add-on on the page has a card. It says what the add-on does, who made it and
how big it is.

1. Click **Install**.
2. Read the question. It says what the add-on gets to see and what else it needs.
3. Click **Install** again, or **Cancel**.

The list is signed and every download is checked before anything is installed.

An add-on runs as a program on your PC. Install it only if you trust who made it.

If the add-on needs something else, its card has a row for each thing, with a button
where Sightline can help.

## Install one from GitHub

An add-on that isn't on the list can be installed by its link:

1. Copy the link of its GitHub repository.
2. Paste it into **Add from GitHub** and click **Add**.
3. Read the question, then click **Install anyway** or **Cancel**.

If the add-on is already on the list, Sightline points you to it there instead.

### What "Not reviewed" means

Add-ons from a link are marked **Not reviewed**. Nobody has checked them for
Sightline. Such an add-on can open your files and go online, like any other program
you run. If you don't know who made it, don't install it.

## What an add-on may do

An add-on that works in the open Sightline, like Sightline Assistant, starts by only
looking. It can see the match, your shots and pictures of the view. What it sees can
leave your PC, for example to an assistant's company.

Click **Details** on its card for the switches. All of them start switched off:

| Switch | Lets it |
|---|---|
| **Move the playhead and the camera** | Take you to a moment and show you a shot |
| **Change paths and shots** | Add, change and delete camera paths and shots |
| **See player names** | See names, SteamIDs, and the names you typed for paths, shots and folders |

You can change them at any time, and switching one off works at once. The switches limit
what Sightline gives the add-on, not what the program can do on your PC.

A renderer, like Render in Blender, has no such switches. It gets the shots you
render with it, with the players numbered, not named.

### While CS2 is open

While CS2 is open, add-ons can still change your project, with these limits:

- They can't change the path or shot CS2 is showing.
- They can't delete the one you have selected.
- They can't change anything while a play list runs.

If one tries, [the bar](check-in-cs2.md#when-an-add-on-cant-make-a-change) says so.
Add-ons can't change anything while CS2 closes either.

## The add-on chip

While an add-on that works in the open Sightline is switched on, the status bar has a
chip for it. Click it to see:

- whether an add-on is connected, and what it may do. **What add-ons may do…** opens
  the switches, **Disconnect** ends the connection.
- what an add-on tried while it wasn't allowed to.
- what add-ons changed in your project, listed by request. **Undo all** takes back
  everything from one request.

**Undo all** never undoes your own work. If one of the same items has been changed
since, it changes nothing and says why. **Clear list** keeps the changes, but you
can't use **Undo all** for them any more.

## Update

When a new version is out, the card says so. **Details** shows what's new. Click
**Update** to install it. Your switches stay as they were.

If an app is still using the old version, the card asks you to restart that app.

For an add-on from a link, **Check for an update** under **Details** looks for a new
version right away.

## Turn off or remove

Both are under **Details**:

- **Turn off** stops the add-on and keeps it installed. **Turn on** brings it back.
- **Remove…** takes it out. Nothing you made with it is deleted, and Sightline says
  where that is. You can choose to delete its cache too.

A removed add-on goes to **Removed files** on the same page. **Empty** deletes those
files for good and frees the space.

## If an add-on doesn't start

The card says why:

| The card says | What to do |
|---|---|
| Set it up below | Go through the rows on the card. |
| Needs a newer Sightline | Update with **Help > Check for updates**. |
| Update to keep using it | Click **Update**. |
| Waiting for its publisher to update it | It doesn't work with this Sightline yet. Wait for a new version. |
| Its files have changed, so it doesn't start | Click **Repair** if there is one. Otherwise remove it and install it again. |
| Stopped: … | The add-on was stopped for the reason shown. Click **Update** if there is one, or **Remove**. |

If the newest list can't be loaded, the last one still counts. Without any list,
add-ons don't start, so go online and open the page again.

## Report a problem

For the two add-ons above, open an issue in
[Sightline's own issue list](https://github.com/Brambler/sightline/issues/new/choose)
and name the add-on. For an add-on from a link, use its own GitHub page.

If an add-on does something it shouldn't,
[report it privately](https://github.com/Brambler/sightline/security/advisories/new).

Want to make one? See [For developers](developers.md#making-an-add-on).
