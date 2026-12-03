# Security

## Reporting a problem

Please report security problems privately through
[GitHub's private vulnerability reporting](https://github.com/Brambler/sightline/security/advisories/new),
not as a public issue or pull request.

Include what the problem is, how to reproduce it, and which version you
tested. You should get a reply within a week.

## What's in scope

Sightline launches CS2 through HLAE, downloads and runs HLAE's installer,
runs FFmpeg and Source2Viewer-CLI, and reads files from demos, projects and the
CS2 install. Problems worth reporting include:

- a crafted `.dem`, `.sightline` project, map, `.cfg` or LUT file that makes
  Sightline run commands, write outside the folders it should, or crash in a
  way that could be exploited;
- the HLAE update path accepting a download it shouldn't (Sightline checks
  size, SHA-256 and HLAE's signature before running it);
- leaking player names or SteamIDs somewhere they shouldn't go.

## Supported versions

Only the latest release gets fixes.
