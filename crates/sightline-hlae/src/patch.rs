//! Is the demo from the installed game's patch? (docs/research.md §9.11, §13)
//!
//! - The demo's patch is `patch_version` in its file header, e.g. `14201`.
//! - The game's is the `PatchVersion=` line of `game\csgo\steam.inf`, e.g.
//!   `1.42.0.1`. With the dots removed and read as an integer, that matches
//!   the header of a demo recorded on the same patch (observed across 62
//!   local replays, not from a source).
//!
//! CS2 refuses demos from older patches, but CS2 decides that, not
//! Sightline: a mismatch is a warning and never stops a render (owner
//! decision, research §9.11).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

use crate::launch::{InstallPaths, Installs};

/// The installed game's patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GamePatch {
    /// As written in `steam.inf`, e.g. `1.42.0.1`.
    pub text: String,
    /// `text` without the dots, e.g. `14201`.
    pub number: i32,
}

/// `game\csgo\steam.inf` for `game\bin\win64\cs2.exe`.
pub fn steam_inf(cs2_exe: &Path) -> Option<PathBuf> {
    let game = cs2_exe.parent()?.parent()?.parent()?;
    Some(game.join("csgo").join("steam.inf"))
}

/// The `PatchVersion=` line. `None` if it is missing or isn't dotted digits.
pub fn parse_steam_inf(text: &str) -> Option<GamePatch> {
    let value = text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("PatchVersion")
            .then(|| value.trim())
    })?;
    let ok = value
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    if !ok {
        return None;
    }
    let number = value.replace('.', "").parse().ok()?;
    Some(GamePatch {
        text: value.to_owned(),
        number,
    })
}

/// Read the installed game's patch next to `cs2_exe`.
pub fn read_game_patch(cs2_exe: &Path) -> Result<GamePatch> {
    let inf = steam_inf(cs2_exe).context("cs2_exe is not inside CS2's game folder")?;
    let text = fs::read_to_string(&inf).with_context(|| format!("reading {}", inf.display()))?;
    match parse_steam_inf(&text) {
        Some(p) => Ok(p),
        None => bail!("{} has no readable PatchVersion", inf.display()),
    }
}

/// Find CS2 (as a render would) and read its patch.
pub fn installed_game_patch(paths: &InstallPaths) -> Result<GamePatch> {
    read_game_patch(&Installs::locate_cs2(paths)?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchCheck {
    /// Same patch.
    Current { patch: i32 },
    /// CS2 may refuse to play it.
    DemoOlder { demo: i32, game: GamePatch },
    /// The game needs an update.
    DemoNewer { demo: i32, game: GamePatch },
    /// One side couldn't be read; the reason.
    Unknown(String),
}

impl PatchCheck {
    pub fn compare(demo: Option<i32>, game: Result<GamePatch>) -> Self {
        let game = match game {
            Ok(g) => g,
            Err(e) => return Self::Unknown(format!("the game's patch: {e:#}")),
        };
        let Some(demo) = demo else {
            return Self::Unknown("the demo's header has no patch version".into());
        };
        match demo.cmp(&game.number) {
            std::cmp::Ordering::Equal => Self::Current { patch: demo },
            std::cmp::Ordering::Less => Self::DemoOlder { demo, game },
            std::cmp::Ordering::Greater => Self::DemoNewer { demo, game },
        }
    }

    /// A warning to show next to the demo and the Render button. `None`
    /// when the patches match or couldn't be compared.
    pub fn warning(&self) -> Option<String> {
        match self {
            Self::Current { .. } | Self::Unknown(_) => None,
            Self::DemoOlder { demo, game } => Some(format!(
                "This demo is from an older CS2 patch ({demo}; the game is {} = {}). \
                 CS2 may refuse to play it. Sightline will still try.",
                game.text, game.number
            )),
            Self::DemoNewer { demo, game } => Some(format!(
                "This demo is from a newer CS2 patch ({demo}; the game is {} = {}). \
                 Update CS2 before rendering.",
                game.text, game.number
            )),
        }
    }
}

impl fmt::Display for PatchCheck {
    /// One line for the Demo section and `--render`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Current { patch } => write!(f, "{patch} (matches the game)"),
            Self::DemoOlder { demo, game } => {
                write!(f, "{demo} (older than the game's {})", game.number)
            }
            Self::DemoNewer { demo, game } => {
                write!(f, "{demo} (newer than the game's {})", game.number)
            }
            Self::Unknown(why) => write!(f, "can't compare: {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INF: &str = "ClientVersion=2000950\r\nServerVersion=2000950\r\n\
                       PatchVersion=1.42.0.1\r\nProductName=cs2\r\nappID=730\r\n";

    fn game() -> GamePatch {
        GamePatch {
            text: "1.42.0.1".into(),
            number: 14201,
        }
    }

    #[test]
    fn reads_the_patch_line() {
        assert_eq!(parse_steam_inf(INF), Some(game()));
        assert_eq!(
            parse_steam_inf("PatchVersion = 1.41.9.6\n").unwrap().number,
            14196
        );
        assert_eq!(parse_steam_inf("ProductName=cs2\n"), None);
        assert_eq!(parse_steam_inf("PatchVersion=1.42.x\n"), None);
        assert_eq!(parse_steam_inf("PatchVersion=1..2\n"), None);
        assert_eq!(parse_steam_inf("PatchVersion=\n"), None);
    }

    #[test]
    fn finds_steam_inf_from_the_exe() {
        let exe = Path::new(r"C:\S\steamapps\common\CS\game\bin\win64\cs2.exe");
        assert_eq!(
            steam_inf(exe).unwrap(),
            Path::new(r"C:\S\steamapps\common\CS\game")
                .join("csgo")
                .join("steam.inf")
        );
        assert_eq!(steam_inf(Path::new("cs2.exe")), None);
    }

    #[test]
    fn compares_and_warns_but_never_blocks() {
        let current = PatchCheck::compare(Some(14201), Ok(game()));
        assert_eq!(current, PatchCheck::Current { patch: 14201 });
        assert_eq!(current.warning(), None);

        let older = PatchCheck::compare(Some(13984), Ok(game()));
        assert!(matches!(older, PatchCheck::DemoOlder { demo: 13984, .. }));
        assert!(older.warning().unwrap().contains("may refuse"));

        let newer = PatchCheck::compare(Some(14300), Ok(game()));
        assert!(newer.warning().unwrap().contains("Update CS2"));

        let no_header = PatchCheck::compare(None, Ok(game()));
        assert!(matches!(no_header, PatchCheck::Unknown(_)));
        assert_eq!(no_header.warning(), None);

        let no_game = PatchCheck::compare(Some(14201), Err(anyhow::anyhow!("missing")));
        assert!(no_game.to_string().starts_with("can't compare"));
    }
}
