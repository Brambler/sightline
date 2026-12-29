# Making a Sightline add-on

An add-on is a **program of its own** in a zip with a manifest. Sightline installs it for one Windows user, starts its program with a fixed set of commands, and never loads its code into itself. Anything that can make an `.exe` will do.

Sightline has three sockets. Each has its own version number:

| Socket | Version | What happens |
|---|---|---|
| `setup` | 1 | Sightline runs your program and draws the rows it answers with: "Some program 5.3 found", "Another app: Connect" |
| `renderer` | 1 | Sightline writes a shot into a folder, runs your program and follows its files |
| `live` | 2 | Another app starts your program, which connects to the running Sightline |

An add-on that uses anything else is shown as needing a newer Sightline. Two complete examples are in `crates/sightline-addon-examples`, written from this page alone: `example-renderer` and `example-live`. Sample files for tests are in `fixtures/addons/`.

## The package

A zip with `addon.json` at its root. Its name ends in `.sightline-addon.zip`. Windows' own `tar` makes one that Sightline takes; name the files and folders rather than `.`:

```powershell
tar -a -c -f my-addon.sightline-addon.zip addon.json my-addon.exe LICENSE
```

Sightline refuses a zip with anything out of the ordinary: a path with `..`, a drive, `\` or `:`; names Windows keeps for devices; two names that differ only by capitals; links; encryption; zip64; a comment. File names are plain ASCII: letters, digits, space and `. _ - + ( ) , @ = ~ #`, at most 140 characters with folders. Names Windows keeps for devices (`con`, `nul`, `com1`, …) are out, with any ending. `installed.json` at the root is Sightline's own. A package is at most 1 GB, 2 GB unpacked and 20,000 files.

**The installed folder is read-only.** Sightline compares every file with what it installed before each start, and a changed, missing or *added* file means your program doesn't start. So write nothing there (in Python: `sys.dont_write_bytecode = True`). When the add-on is updated or removed, its whole folder goes to Sightline's removed files, also while your program runs; nothing in it is deleted until the player presses Empty. You get two folders of your own instead, in environment variables:

- `SIGHTLINE_ADDON_DATA`: stays when the add-on is updated or removed. For what the player made, such as presets.
- `SIGHTLINE_ADDON_CACHE`: **only for what your program can make again**, such as converted maps. Renders, presets and settings never go there: when the player removes the add-on, Sightline offers to delete this folder with everything in it, and that is ticked by default. Leave the file `sightline-folder.json` in it alone: it is how Sightline knows the folder is its own. Without it your program isn't started.

Your program starts with `SIGHTLINE_ADDON_DATA` as its working folder (a renderer: the render folder), without a window, input or a visible error output, and only while the player has the add-on switched on. `setup undo` runs also when it is off.

A `live` program that another app starts gets none of this: no `SIGHTLINE_ADDON_…` variables, and the other app's working folder. Keep the program's path the same in every version, because that is what the other app has written down.

## `addon.json`

```json
{
  "format": "sightline-addon",
  "manifest": 1,
  "id": "example-live",
  "name": "Example live client",
  "publisher": "Someone",
  "version": "0.1.0",
  "about": "Moves the camera when another app asks for it.",
  "program": "example-live.exe",
  "uses": { "setup": 1, "live": 2 },
  "live": { "asks": ["move"] },
  "needs": [{ "id": "some-program", "name": "Some program", "min": "5.3", "below": "5.4" }]
}
```

At most 64 KB.

| Field | |
|---|---|
| `id` | `a-z`, `0-9`, `-` and `_`, at most 40, beginning with a letter or digit. Not starting with `gh-` or `local-`, and not a device's name. **Never changed:** an update with another id is refused. (If the player's copy is too damaged to tell its id, Sightline leaves it alone, and it has to be moved away first) |
| `name`, `publisher` | At most 40 characters. `about`: at most 200 |
| `version` | Two or three numbers. The release's tag is the same, with or without a `v` |
| `program` | An `.exe` in the package |
| `uses` | The sockets, with the version you made it for. Sightline goes by this, never by its own version number |
| `renderer` | Only with that socket. See below |
| `live.asks` | Only with that socket. Any of `move`, `edit`, `names`. The player gets a switch for each, **off at first** |
| `needs` | Programs that aren't in the package. Shown before installing |

Fields Sightline doesn't know are ignored.

The example renderer's:

```json
{
  "format": "sightline-addon",
  "manifest": 1,
  "id": "example-renderer",
  "name": "Example renderer",
  "publisher": "Someone",
  "version": "0.1.0",
  "about": "Writes a plain picture for every frame of a shot.",
  "program": "example-renderer.exe",
  "uses": { "setup": 1, "renderer": 1 },
  "renderer": {
    "label": "Example",
    "settings": "settings.json",
    "presets": "presets",
    "shots": ["path", "follow"],
    "paths": ["game"],
    "lacks": ["shots"],
    "guide": "START_HERE.md",
    "actions": [
      { "id": "note", "label": "Add a note", "help": "Writes note.txt beside the version's pictures." },
      { "id": "save", "label": "Save its look", "makes": { "preset": "tint" } }
    ]
  },
  "needs": [{ "id": "some-program", "name": "Some program", "min": "5.3", "below": "5.4" }]
}
```

What `renderer` holds. Only `label` and `settings` are needed.

| Field | |
|---|---|
| `label` | What the player picks beside "CS2", so it can't be "CS2". At most 24 characters |
| `settings`, `presets` | The file and the folder described under "Settings and presets" |
| `shots` | What it can render: `path` and `follow`. Left out: both. A player's own view can't be rendered by an add-on yet |
| `paths` | What it needs to know about this PC: `game`, `models`, `source2viewer`. It is told these and no others, and isn't started while one is missing. A word Sightline doesn't know means that it is too old for the add-on |
| `lacks` | What it doesn't draw: `deaths`, `shots`, `jumps`. Sightline warns before a render when one is in the picture |
| `anew` | 1 if it can prepare a shot again (`"anew": true` in a request). Left out: it can't, and is never asked to |
| `guide` | A file you write into the render folder, for whoever goes on in it by hand or with an assistant. Sightline can copy its path for them |
| `actions` | Buttons on a finished version, at most 6: `id`, `label` (at most 40 characters), `help` (at most 400), and `makes` if it makes a look (below) |

A renderer's program starts with the render folder as its working folder. A setup row with `"blocks": false` may stay `todo` while the player renders; left out, a renderer waits until every row is `ok`. Renders, presets and settings never go into the cache.

## Setup, version 1

| Command | Time |
|---|---|
| `<program> setup list` | 15 s |
| `<program> setup do <row id>` | 2 min |
| `<program> setup undo` | 2 min. Take out everything you put into other programs. Runs when the player removes the add-on |

Each one writes how things stand **now** to standard output, as one JSON document of at most 256 KB, and ends:

```json
{
  "format": "sightline-setup",
  "rows": [
    { "id": "app", "label": "Example app", "state": "todo", "detail": "Not connected",
      "action": "Connect", "link": "https://example.com/help" }
  ],
  "registered": [{ "app": "Another app", "what": "an entry for example-live.exe" }]
}
```

- `state`: `ok`, `todo` (the player has something to do), `waiting` (something else comes first) or `problem`.
- `ask` makes the row ask for one line of text, with its button beside the field, and says which: `"ask": "Code from the other computer"`, at most 40 characters. It needs an `action`. What the player types comes to `setup do <row id>` on **standard input**: UTF-8, one line ended by `\n`, then the end of the input. It is at most 100 characters, without spaces around it or hidden characters. Sightline doesn't log it, save it or put it on a command line, and forgets it once it is sent, so don't repeat a code in your answer. In every other call standard input is empty. A Sightline from before `ask` shows the button alone, so answer an empty input with an `error`.
- `action` is the text of the row's button. Without it the row has none. `link` must be `https`; its host is shown.
- `registered` is **everything** you have in other programs, not only what this command added. If your add-on is ever stopped or damaged, Sightline doesn't run it again, not even to clean up. It shows the player this list instead, before a removal and after it, as "`app`: `what`". So let `what` say how to find it there. Send an empty list when there is nothing. Leave the field out only when you can't tell, for example because your own file can't be read just now: Sightline then keeps the list it has.
- `error` says why a command didn't work.
- At most 12 rows. Text is shown as plain text on one line; hidden characters are taken out.

Being asked twice must be harmless. Only `do` and `undo` change anything.

## Renderer, version 1

```text
<program> render run <request file>
<program> render action <action id> <render folder> <version>
```

Neither has a time limit and neither is read from standard output. Everything goes through the render folder:

| | Written by |
|---|---|
| `shot\shot.json`, `camera.csv`, `players.json` | Sightline. Read only |
| `request-….json` | Sightline, a new one for each run; its full path is your argument. Deleted when the run has ended |
| `progress.json` | You |
| `cancel` | Sightline makes it, you delete it |
| `sightline.lock` | Sightline. Your standard input, empty. Leave it open while you work |
| `versions\<version>\` | You. `receipt.json` in it says what it holds |
| `sightline.id` | Sightline, to know a folder it made. Leave it alone |
| `sightline.share` | Sightline has it open while anything of its own works in the folder. Leave it alone |

Sightline makes the folder. The same shot rendered again goes into the same folder, as a new version. Any other file in the folder is yours. If you keep anything made from the game in it, such as the map, write into the folder that it must not be published. In the request, `folder` and `paths` are full Windows paths. Every path **you** write (`latest`, `picture`, `clip`) is relative and uses `/`, with the same characters as in a package.

**The folder can come from somebody else.** A player can go on with one that was sent to them; Sightline asks first when it didn't make it. Take what you read in it as you would a download. If your program opens files that can hold scripts, switch them off **at every start in the background**, also the starts by a helper of yours. For Blender that is `--factory-startup` and `--disable-autoexec`. When you open such a file for the player, with their own settings, switch its scripts off as well (`--disable-autoexec`).

**A window for the player.** An action may open a program for them. Do that as the very last step, after `done` is in `progress.json`, and end at once. Sightline then never ends it, not even when it has to end your program. Don't hand your own handles on to it: it would keep the folder busy until it closes. In Python that is `subprocess.Popen([…], stdin=subprocess.DEVNULL)`. Don't tie it to your program either, for example with a Windows job that ends everything in it.

### The request

```json
{
  "format": "sightline-render-request",
  "request": 1,
  "task": "make",
  "folder": "C:\\Renders\\2026-12-24-example",
  "look": { "tint": "dark" },
  "quality": "good",
  "settings": { "picture": { "grey": 0.25 } },
  "paths": { "game": "C:\\Steam\\…\\game\\csgo", "models": "…", "source2viewer": "…" }
}
```

- `task`: `"make"` a new version, every frame; `"preview"` a new version, a few quick frames; `{"finish": {"version": "001-example"}}` the frames that version lacks, then its clip.
- `look` has a preset for each kind, `settings` what the player changed on top of them. `quality` may be null.
- `paths` holds what your `addon.json` asked for, nothing more. Every path in a request is a full one, so you can run from any folder.
- `finish` means: as that version was made. `look`, `quality` and `settings` are empty then. Refuse it if one isn't.
- `anew`, if it is there, is `true`: the player pressed **Prepare this shot again**. Make again from the start what you keep for all versions of the shot, and a new version from that. The versions that are there stay as they are: going on with one gives the same pictures as before, so none may need what you replace. Make the new one beside the old one and swap them only when it is whole: after a cancel or a crash the shot is as it was. It comes only to a renderer that said `"anew": 1`, and only with `make` and `preview`; refuse it with anything else.
- **Refuse a request with anything in it you don't know** (exit code 2): a field, a setting, a preset, a quality. A newer or misspelt option must not be left out without a word.

### The shot (`sightline-shot`, version 1)

- **Units and axes.** Source units (inches), x forward, y left, z up, in the map's own coordinates. Angles are degrees: pitch positive looks down, yaw turns left (counter-clockwise from above) from +x, roll about the view direction. `fov` is CS2's: horizontal, across a 4:3 picture. For another shape keep the height: `tan(vertical/2) = tan(fov/2) * 3/4`.
- **Frames count from 1.** Frame `f` shows demo tick `start_tick + (f - 1) * tick_rate / fps`, which is usually between two ticks.
- `shot.json`: `name`, `map`, `kind` (`path` or `follow`), `size` in pixels, `time` (`tick_rate`, `start_tick`, `end_tick`, `fps`, `frames`), `players` (`id` from 1, `label`, `team`, first and last frame alive), and `kills`, `effects` and `grenades` by frame. An effect may begin before frame 1 or end after the last.
  - `doors` may be missing: then Sightline doesn't know how the map's doors stand, for example because the demo itself is gone, or there is more to say than the limits here allow. If it is there, it holds every `prop_door_rotating` that is there at any time in the shot, at most 64; one that isn't in it isn't there, and `[]` means that there are none. It says nothing of doors of another kind, such as brushes that move. `at` is where the door is hinged. `yaw` is a list of `[frame, degrees]`, at most 2,000, the frames whole and rising from 1: a straight line from one to the next, to about a hundredth of a degree, and after the last it stays. A door that a new one replaces turns from one frame to the next: that is no swing, so don't blur it. The angle is the demo's, not wrapped, so it can go past 360. `gone`, if it is there, is a list of `[first, last]` frames in which the door isn't, at most 100, rising, with at least one frame between two. What `yaw` says inside such a span means nothing: the old angle holds to its last frame, and the new one starts on the frame after. For a door that isn't there yet at frame 1 the first angle is the one it has once it is.
- `camera.csv`: one line per frame after a heading, `frame,tick,x,y,z,pitch,yaw,roll,fov`.
- `players.json`: for each player one entry per frame in every list. Positions are the feet.
- There are no SteamIDs, demo names or paths in it, and players are numbered. But `name` is what the player typed for the shot, so it can be anything, also somebody's name.
- An unknown `version` is an error. Unknown fields are not.

### Progress, cancelling and ending

Write `progress.json` as another file and rename it into place, as often as you like:

```json
{ "status": "working", "step": "Rendering", "message": "", "run": "run-1798106400250-4242-0",
  "done": 2, "total": 4, "seconds_left": 3.5,
  "latest": "versions/001-example/frames/00002.png", "version": "001-example" }
```

- `status`: `working`, then `done`, `failed` or `cancelled`. `message` is the last word: what was made, or what went wrong and what to do.
- `run` is the text in the environment variable `SIGHTLINE_ADDON_RUN`, copied as it is. Sightline goes by it to know this run's file from another run's, and ignores one without it.
- Write it once within a second or so of starting, and delete an old `cancel` before that. If nothing came after 60 seconds, Sightline offers the player to end your program. Later silence is fine: a frame can take minutes.
- `latest` is shown while you work: a PNG, by the rules for `picture` below.
- **Cancelling:** when `cancel` appears, stop at the next frame, keep the finished ones, write the receipt, set `cancelled`, delete `cancel` and end. Sightline shows "Cancelled" only once the program has ended. If it hasn't after 60 seconds, the player can end it, with everything it started. Whatever ends your program has to end what renders for it too. Don't count on a Windows job object for that: a program from the Microsoft Store may not be in it, nor what that one starts. Let your worker notice that your program is gone, and end itself.
- **One run per folder**, renders and actions alike. Sightline starts none while a program it started, or one that program started, still has its standard input open. For runs from elsewhere keep a lock of your own; if another is at work, change nothing and end with code 5.
- `status` decides how a run ended. The exit code counts only when there is no `progress.json` of this run: 0 done, 1 failed, 2 a request you don't understand. Code 5, the folder is busy, always counts.
- Sightline changes nothing in the folder before you start but for adding your request, so a run from elsewhere that you find at work isn't disturbed. An older `progress.json` may be there: write over it.

### The receipt

`versions\<version>\receipt.json`, version 2:

```json
{ "format": "sightline-render-receipt", "version": 2, "status": "partial",
  "producer": { "id": "example-renderer", "version": "0.1.0" },
  "frames": { "done": 2, "of": 4 },
  "picture": "frames/00002.png", "clip": "clip.mp4",
  "name": "Night", "by": "an assistant", "note": "Darker, as you asked.",
  "look": { "tint": { "id": "dark", "label": "Dark" } }, "actions": ["note", "save"] }
```

This is the only thing Sightline goes by. It doesn't count or look for frames, so their names and format are up to you.

- `status`: `done` (every frame), `partial` or `preview`. `frames.of` is the shot's number of frames.
- **Write it before the first frame**, as `partial` with 0 of n, and again now and then. A run that was ended, or a PC that lost power, then leaves a version that can be finished. The count may be a little behind; go by the frames that are there.
- `picture` is the one that shows the version best, `clip` a video. Both are inside the version's folder and may be left out. Sightline shows a `picture` only if it is a PNG with 8 bits per channel and of at most 64 MB, 40 million pixels and 8,192 on a side. It opens `.mp4`, `.mov`, `.avi`, `.mkv`, `.webm`, `.png` and `.jpg`, nothing else, and nothing through a link.
- May be left out: `name` (60 characters), `by` (40; who made it, if not the player), `note` (300) and `look`, what it was made with, `{kind: {id, label}}`. Longer text is cut.
- `actions`: which of your actions fit this version now. Left out: all.
- **Never render over a finished frame.** `finish` adds what is missing. Save with each version the values it was made with, and any file a look brought, not only the look's name: the player may have removed the look since. If something is missing all the same, end with `failed` and say what.

### Actions

`render action <id> <folder> <version>` runs on one version and reports like a render. An action whose `makes` names a kind of preset gets three more arguments, `--name=<text>`, `--id=<id>` and `--into=<empty folder>`, and makes a look the player can pick:

| In `into` | |
|---|---|
| `<kind>/<id>.json` | The preset, with the name as its `label` |
| Its `file` | Beside it, if it has one. Its name begins with the id |
| `<other kind>/<id>-<other kind>.json` | If a style of another kind goes with it, with `"made_for": "<id>"`, and named in the look's `with` |
| That one's `file` | |

Nothing else may be in there. Sightline checks it like any preset of the player's, puts it in its place and takes care of names that are taken. It may be saved over an older look; you aren't told, and needn't know. Never write into `SIGHTLINE_ADDON_DATA\presets` yourself.

### Settings and presets

`settings.json` describes what the player can set:

```json
{
  "kinds": [{ "id": "tint", "label": "Tint", "about": "How bright." }],
  "groups": [{
    "id": "picture", "label": "Picture", "kind": "tint",
    "settings": [
      { "id": "grey", "label": "Grey", "type": "number", "default": 0.5, "min": 0.0, "max": 1.0, "help": "How bright the picture is." }
    ]
  }],
  "qualities": [{ "id": "good", "label": "Good", "about": "The only one.", "default": true, "settings": {} }]
}
```

- `kinds`: what there are presets of. A group's `kind` says which kind of preset its settings belong to; a setting's own `kind` wins over it. Without either, no preset can set it.
- `qualities`: 1 to 8. `settings` is what each one sets, shaped like the request's: `{"picture": {"grey": 0.5}}`. The one marked `default` counts until the player picks another, else the first.

| `type` | Value | Also |
|---|---|---|
| `number` | From `min` to `max`, both included | `min` and `max`, both needed; `unit` |
| `int` | The same, and whole. `48.0` is a whole number, and is sent as `48` | `min` and `max`, both needed; `unit` |
| `bool` | `true` or `false`, never a number | |
| `choice` | Exactly the value of one option | `options`: `[["game", "CS2's own"], ["clay", "Clay model"]]`, value and label |
| `colour` | `[red, green, blue]`, each from 0 to 1, in linear light (not sRGB) | |

- Every setting has `id`, `label`, `type` and a `default` that fits its type. `help` is shown on hover. `unit` is written right behind the number, so a space belongs in it: `" m"`.
- **Which value counts:** the player's own change, then the quality's, then the preset's, then `default`.
- `settings` in the request holds only the player's own changes. The rest you look up in your own files.
- A saved change that no longer fits, because an update took away the setting or narrowed it, is dropped before you see it. No value that doesn't fit is ever sent. Check them all the same, by the table above.
- A `type` this Sightline doesn't know makes that one setting go unseen and unsent.

**Your own files have to be right.** Anything wrong in `settings.json` or in a preset that comes with the add-on, down to one value outside its limits, means that the renderer can't be used, and the player reads why. The limits:

| | |
|---|---|
| `settings.json`; one preset | 256 KB; 64 KB |
| Kinds, groups, qualities | 8, 24, 8 |
| Settings | 40 in a group, 300 in all |
| Options of a choice | 60, each 40 characters, its label 80 |
| Labels; `about`; `help`; `unit` | 40; 200; 400; 10 characters |
| `min`, `max`, `order` | Within plus and minus 1,000,000 |
| Presets | 100 of a kind from you, at least one; 200 of a kind from the player |

`presets/<kind>/<id>.json` holds the presets that come with it, `SIGHTLINE_ADDON_DATA\presets\<kind>\<id>.json` the player's own:

```json
{ "label": "Dark", "about": "Nearly black.", "order": 1, "settings": { "picture": { "grey": 0.1 } } }
```

A preset only sets what belongs to its kind. The file's name is its id: `a-z`, `0-9`, `-` and `_`, at most 100 characters, once across all kinds. Those of the player's own begin with `my-`, and yours can't.

| Field | | Left out |
|---|---|---|
| `label` | Needed | |
| `settings` | Needed. `{group: {setting: value}}` | |
| `about`, `by` | What it is like, and who made it | Empty |
| `order` | A whole number; the lowest comes first | 100 |
| `with` | `{kind: preset id}`: picking this one picks those too | Empty |
| `made_for` | The id of the preset it was made for | Empty |
| `file` | One file beside it that belongs to it: a plain file name that no other preset uses and that doesn't end in `.json`, `.new` or `.part`. At most 1 GB | None |

**Any other field is yours.** Sightline keeps it as it is, also in a copy the player makes, so it can say things a setting can't. But a player's file can hold anything: a field of yours that isn't what you expect counts as not there.

Sightline writes the player's own presets, and only Sightline: it saves, renames and removes them, and keeps the old one in the removed files. Your program reads them, by the ids in the request. If something of yours can make one, make it an action (above).

## Live channel, version 2

The example shows the whole of a first conversation. While a `live` add-on is installed and switched on, a running Sightline writes `%LOCALAPPDATA%\Sightline\remote\<pid>.json` with a `port` on 127.0.0.1 and a `token`. Requests and answers are one JSON object per line. The first request is `hello`, and both ends prove that they know the token without sending it:

```text
> {"id":1,"req":{"cmd":"hello","nonce":"<64 hex>","proof":"<64 hex>","protocol":2}}
< {"id":1,"result":{"ok":{"kind":"hello","app_version":"0.2.0","protocol":2,"proof":"<64 hex>","features":["edit"]}}}
> {"id":2,"req":{"cmd":"status"}}
```

`proof` is `HMAC-SHA256(token, "sightline client <nonce>")`, Sightline's is over `"sightline server <nonce>"`. Check Sightline's before believing anything else. One client at a time: let go when you are idle.

An add-on starts by only looking. `move`, `edit` and `names` work once the player has switched them on.

Sightline lets in only the program it installed, unchanged, and only while the add-on is on. Anyone else gets a refusal, and the connection ends:

```text
< {"id":1,"result":{"err":{"kind":"unauthorized","code":"restart_needed","message":"…"}}}
```

| `code` | What to tell the player |
|---|---|
| `restart_needed` | This copy was started before the add-on was updated. Restart the app that uses it |
| `old_copy_runs` | A withdrawn older copy is still running. Close every app that uses the add-on, then open this one again |
| `changed` | The program isn't the one that was installed. Choose Repair under Settings > Add-ons |
| `not_installed` | Sightline doesn't know this copy. Install it or switch it on under Settings > Add-ons |
| `not_checked` | Sightline couldn't check it just now. Try again |

The same can come later, on any request: the player switched the add-on off, or it was updated. A refused `hello` carries no proof that it comes from Sightline, so go by the `code` and show words of your own, never the `message`. Checking can take a few seconds: wait 10 for the answer to `hello`.

## Trying it out

Put this into a file:

```ron
(
    addons_dir: Some("C:/my-addon/build"), // use this folder as it is
)
```

and name it when you start Sightline: `sightline --config <file>`. The add-on shows as "Local copy". Sightline doesn't check, update or remove it.

Before you publish, look at your package as a stranger would: no folder with your Windows user name (Rust: `--remap-path-prefix`), no keys, nobody's names. Build the C runtime in (Rust: `-C target-feature=+crt-static`): many PCs don't have `VCRUNTIME140.dll`, and then your program doesn't start.

## What Sightline promises about files

- Nothing the player made or changed is deleted unless they press Empty, or leave the cache's box ticked when they remove the add-on. One other kind of folder is deleted whole, with whatever was put into it meanwhile: the one Sightline works in for a moment, such as a download that was never installed (`.work`).
- Sightline deletes a folder only if it made it, and never follows a link out of its own add-ons folder.
- This holds through ordinary use, a crash or power loss at any moment, two Sightlines at once, files in use, folders that were already there, and a package made to do harm **before it is started**. An add-on that runs is a program like any other: it can do whatever the player can.
- It doesn't hold against another program of the same Windows user that swaps folders at the exact moment Sightline works on them. That program could delete the files itself.

## Sharing it

Put the package into a GitHub release: the latest release of the repository, tagged with the version, with exactly one `*.sightline-addon.zip`. A player adds it with the repository's link. A pre-release is never offered, and GitHub can take a minute or more to show a new release. Sightline checks the download against the SHA-256 GitHub gives for it, shows it as **Not reviewed**, and refuses it if it uses the id or name of an add-on on the approved list; the link of an approved add-on's own repository points to that list instead. An update has to come from the same repository, by GitHub's own number for it: one that was deleted and made again counts as another, and the player has to remove the add-on and add it again.

The approved list is kept by Sightline's makers and is signed. Sightline asks for it when Settings > Add-ons is used, and every few hours while an add-on is installed. An add-on on it can be stopped, and so can a linked one; a stopped version doesn't start any more, and a stop is never taken back. Offline, the last list still counts.

## Versions

- A socket's number goes up when something changes its meaning, not when something is added. Sightline keeps the previous one working for a while.
- Ignore fields you don't know.
