//! Users' own `.cfg` files, read for a render (research §13).
//!
//! Sightline reads the file itself; nothing is copied into the game folder.
//! The text is split into commands with the Source command buffer's rules
//! (Source SDK 2013, `src/tier1/commandbuffer.cpp`,
//! `CCommandBuffer::GetNextCommandLength`):
//!
//! - a newline always ends a command;
//! - `;` ends a command outside double quotes;
//! - `//` outside double quotes starts a comment that runs to the end of the
//!   line;
//! - double quotes toggle quoting; single quotes are not special.
//!
//! Each command is then sent to CS2 on its own, so CS2's parser has the
//! final word on what it means. A command whose first word would fight the
//! render (move the camera, seek the demo, stop the script, change the
//! user's keys, …) is skipped, and the reason is shown. The first word is
//! compared without case, so a doubt leans toward skipping.
//!
//! Limit: an `alias` runs as written; the commands inside it aren't
//! checked. Alias definitions, and lines that call an alias defined earlier,
//! are marked so the preview can say so.

use std::fs;
use std::path::Path;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

/// What happens to one command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Run,
    /// Skipped, and why.
    Skip(String),
}

/// One command from a config file (or the Commands box).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CfgCommand {
    /// Line in the file, from 1.
    pub line: usize,
    pub text: String,
    pub verdict: Verdict,
    /// An `alias` definition, or a call of an alias defined earlier.
    pub alias: bool,
}

impl CfgCommand {
    pub fn runs(&self) -> bool {
        self.verdict == Verdict::Run
    }
}

/// Split config text into commands, with their line numbers. Empty
/// commands and comments are dropped; each command is trimmed.
pub fn split(text: &str) -> Vec<(usize, String)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    let mut line = 1;
    let mut start_line = 1;
    let mut cur = String::new();
    let mut quoted = false;
    let mut comment = false;
    let mut chars = text.chars().peekable();
    let mut push = |cur: &mut String, at: usize| {
        let t = cur.trim();
        if !t.is_empty() {
            out.push((at, t.to_string()));
        }
        cur.clear();
    };
    while let Some(c) = chars.next() {
        if c == '\n' {
            push(&mut cur, start_line);
            line += 1;
            start_line = line;
            quoted = false;
            comment = false;
            continue;
        }
        if comment {
            continue;
        }
        if c == '"' {
            quoted = !quoted;
            cur.push(c);
            continue;
        }
        if !quoted && c == '/' && chars.peek() == Some(&'/') {
            comment = true;
            continue;
        }
        if !quoted && c == ';' {
            push(&mut cur, start_line);
            start_line = line;
            continue;
        }
        cur.push(c);
    }
    push(&mut cur, start_line);
    out
}

/// The command's first word, lowercased. A leading quoted word counts as
/// one word without its quotes.
pub fn first_word(command: &str) -> String {
    let s = command.trim_start();
    let word = if let Some(rest) = s.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        s.split(char::is_whitespace).next().unwrap_or("")
    };
    word.to_ascii_lowercase()
}

/// Words after the first, lowercased (for `mirv_streams record <sub>`).
fn words(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .map(|w| w.trim_matches('"').to_ascii_lowercase())
        .collect()
}

/// Commands skipped by their first word, with the reason (research §13).
const SKIPPED: &[(&[&str], &str)] = &[
    (
        &[
            "mirv_campath",
            "mirv_camio",
            "mirv_fov",
            "mirv_input",
            "spec_mode",
            "spec_player",
            "spec_goto",
            "spec_next",
            "spec_prev",
            "spec_lock_to_accountid",
            "fov_cs_debug",
        ],
        "the camera path owns the camera and FOV",
    ),
    (
        &[
            "playdemo",
            "demo_goto",
            "demo_gototick",
            "demo_pause",
            "demo_resume",
            "demo_togglepause",
            "demo_timescale",
            "host_timescale",
            "host_framerate",
            "mirv_skip",
        ],
        "Sightline seeks and times the demo",
    ),
    (
        &["mirv_script_load", "mirv_script_exec"],
        "it would replace or stop Sightline's render script",
    ),
    (&["quit", "exit", "disconnect"], "it would end the session"),
    (&["host_writeconfig"], "it would save changed settings"),
    (
        &["bind", "unbind", "unbindall"],
        "it would change your keys",
    ),
    (
        &["exec"],
        "it reads a file from the game folder; add that file instead",
    ),
];

/// `mirv_streams record <sub>` words Sightline sets itself
/// (`RenderSystemDX11Hooks.cpp` L6088-6310). Other `mirv_streams` lines run.
const RECORD_OWNED: &[&str] = &["name", "take", "start", "end", "fps"];

/// Run or skip one command.
pub fn classify(command: &str) -> Verdict {
    let first = first_word(command);
    for (names, why) in SKIPPED {
        if names.contains(&first.as_str()) {
            return Verdict::Skip(format!("{first}: {why}"));
        }
    }
    if first == "mirv_streams" {
        let w = words(command);
        if w.get(1).map(String::as_str) == Some("record")
            && let Some(sub) = w.get(2)
            && RECORD_OWNED.contains(&sub.as_str())
        {
            return Verdict::Skip(format!(
                "mirv_streams record {sub}: Sightline sets the take folder, timing and frame rate"
            ));
        }
    }
    Verdict::Run
}

/// Split and classify config text. `aliases` holds alias names defined so
/// far (across files, in order) and is extended.
pub fn parse(text: &str, aliases: &mut Vec<String>) -> Vec<CfgCommand> {
    split(text)
        .into_iter()
        .map(|(line, text)| {
            let first = first_word(&text);
            let alias = if first == "alias" {
                if let Some(name) = words(&text).get(1) {
                    aliases.push(name.clone());
                }
                true
            } else {
                aliases.contains(&first)
            };
            CfgCommand {
                line,
                verdict: classify(&text),
                text,
                alias,
            }
        })
        .collect()
}

/// Read and parse one config file.
pub fn read_cfg(path: &Path, aliases: &mut Vec<String>) -> Result<Vec<CfgCommand>> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(parse(&String::from_utf8_lossy(&bytes), aliases))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_the_source_command_buffer() {
        let text = "\u{feff}cl_drawhud 0; r_drawviewmodel 0 // no gun\r\n\
                    say \"a;b // c\"; echo 'x;y'\n\
                    // whole line comment\n\
                    \n\
                    alias \"go\" \"cmd1; cmd2\"\n\
                    echo \"unclosed; quote\n\
                    next";
        assert_eq!(
            split(text),
            vec![
                (1, "cl_drawhud 0".into()),
                (1, "r_drawviewmodel 0".into()),
                (2, "say \"a;b // c\"".into()),
                (2, "echo 'x".into()),
                (2, "y'".into()),
                (5, "alias \"go\" \"cmd1; cmd2\"".into()),
                (6, "echo \"unclosed; quote".into()),
                (7, "next".into()),
            ]
        );
    }

    #[test]
    fn first_words() {
        assert_eq!(first_word("  Cl_DrawHud 0"), "cl_drawhud");
        assert_eq!(first_word("\"spec_show_xray\" \"0\""), "spec_show_xray");
        assert_eq!(first_word(""), "");
    }

    #[test]
    fn skips_what_would_fight_the_render() {
        for c in [
            "mirv_campath clear",
            "SPEC_MODE 4",
            "demo_timescale 0.5",
            "host_framerate 60",
            "quit",
            "bind f \"+lookatweapon\"",
            "exec movie.cfg",
            "mirv_streams record start",
            "mirv_streams record fps 120",
            "mirv_streams record name C:\\x",
        ] {
            assert!(matches!(classify(c), Verdict::Skip(_)), "{c}");
        }
        for c in [
            "cl_drawhud 0",
            "spec_show_xray 0",
            "mirv_streams record screen settings afxFfmpegYuv420p",
            "mirv_streams record startMovieWav 1",
            "mirv_streams settings add ffmpeg mine \"-c:v libx264\"",
            "mirv_deathmsg lifetime 5",
            "r_skybox 0",
        ] {
            assert_eq!(classify(c), Verdict::Run, "{c}");
        }
    }

    #[test]
    fn marks_aliases_across_files() {
        let mut aliases = Vec::new();
        let a = parse(
            "alias hud_off \"cl_drawhud 0\"\nfov_cs_debug 90",
            &mut aliases,
        );
        assert!(a[0].alias && a[0].runs());
        assert!(!a[1].runs() && !a[1].alias);
        let b = parse("hud_off\ncl_drawhud 1", &mut aliases);
        assert!(b[0].alias, "calls an alias from the first file");
        assert!(!b[1].alias);
        assert_eq!(aliases, ["hud_off"]);
    }
}
