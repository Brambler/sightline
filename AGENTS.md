# Sightline website

- This is the website-only `docs` branch. Follow the [build instructions](README.md). Target `docs` for website and guide changes. Never merge it with `main`. The desktop app and technical notes live on `main`.
- Ask the owner before every commit or push. Ask before downloading anything, introducing a large dependency or changing the architecture.
- Never commit game assets (maps, textures, models, exported glTF), demos, caches, project files, production source footage, masters or secrets. Check every public frame for player names, SteamIDs, demo filenames and private paths. Reports use only the built-in Claude Artifact tool, never the Gambit CLI.
- Describe released features. Check behavior against the app source and [research](https://github.com/Brambler/sightline/blob/main/docs/research.md) rather than guessing. The camera clip and poster match the initial path; see §27 before changing the keys, timing, interpolation or framing.
- Build the complete site with mdBook 0.5.4, check links and `node --check` both scripts, and check desktop and phone layouts. Do not store anything irreplaceable in the build output directory. The Rust build and test commands belong to `main`.
