# The approved list, and how to sign it

For whoever holds the key. Players never need this page.

The list is one file. Its first line is the signature, the rest is the list as JSON. A Sightline takes it only if the key built into it made the signature, the number is higher than the last one, and everything that was stopped still is (`sightline_addons::published`).

## Once: make the key

```powershell
pwsh tools/addon-list/sign.ps1 new-key D:\keys\sightline-list.key
```

It asks twice for a passphrase of at least 12 characters and shows nothing while you type. Use a few words that don't belong together.

- **Keep a copy of the key file in a second place, and the passphrase somewhere else.** Without either of them no list can be signed any more, and only a new Sightline with a new key helps.
- Nobody else ever needs the file or the passphrase: no helper, no chat, no repository.
- The line of 64 characters it prints is the public half. That one goes into Sightline (`LIST_KEYS` in `crates/sightline-app/src/addons.rs`) and may be seen by anybody. `sign.ps1 public <key file>` shows it again.

## Each time: a new list

1. Write `list.json`. Start from the last one, raise `serial` by 1, add the version. A published version is never changed: another package is a new version.
2. Put the package of each new version into one folder, under the last part of its address.
3. Sign it. `before.txt` is the list that is published now; write `first` for the very first one.

   ```powershell
   pwsh tools/addon-list/sign.ps1 sign D:\keys\sightline-list.key list.json packages before.txt list.txt
   ```

4. Read what it says is new and what is stopped. It has already unpacked each new package as a player's Sightline does, and refuses one that names a user's folder, holds a SteamID or needs `VCRUNTIME140.dll`.
5. Publish the package first, then `list.txt`.

The file has to arrive byte for byte. The repository that holds it needs a `.gitattributes` with `* -text`, or Git may change its line ends.

```json
{
  "format": "sightline-addon-list",
  "list": 1,
  "serial": 1,
  "addons": [
    {
      "id": "example-live",
      "name": "Example live client",
      "publisher": "Someone",
      "about": "Moves the camera when another app asks for it.",
      "versions": [
        {
          "version": "0.1.0",
          "package": "https://github.com/someone/example/releases/download/0.1.0/example-live-0.1.0.sightline-addon.zip",
          "size": 123456,
          "sha256": "…",
          "uses": { "setup": 1, "live": 2 },
          "asks": ["move"],
          "notes": "The first version."
        }
      ]
    }
  ],
  "stopped": []
}
```

## Stopping an add-on

```json
"stopped": [
  { "id": "example-live", "versions": ["0.1.0"], "reason": "It could lose settings. Update it." },
  { "repository": "someone/other", "reason": "It isn't safe." }
]
```

Without `versions` it is every version, also later ones. The player reads the reason. **A stop is final**: a list that takes one back isn't signed, and no Sightline would take it. Stop only the versions you mean, and publish a new version for the repaired one.

## If the key gets out, or is lost

Make a new one. The next Sightline gets both public halves if the old one was only lost, or only the new one if somebody else may have it, and then `LIST_LOWEST` goes up as well. Sightlines that aren't updated go on trusting the old key.
