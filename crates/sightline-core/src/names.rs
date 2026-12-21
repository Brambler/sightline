//! Custom player names (project version 5): a project's own name for a
//! player, by SteamID64, shown in Sightline's lists, the HUD mock-up and,
//! through HLAE's `mirv_replace_name`, in recordings (research §22.13).
//!
//! A name ends up inside a quoted CS2 console argument
//! (`mirv_replace_name byXuid add x<SteamID64> "<name>"`, built by the
//! render script) and in the script's JSON. HLAE takes the name as one
//! argument as the engine split it and keeps it as it is (`ReplaceName.cpp`
//! at `d732556b`: `args->ArgV(4)` into a `std::string`, no length limit or
//! escaping). So [`sanitize`] keeps every name one quoted token, whatever the
//! engine does with special characters: quotes, backslashes, semicolons,
//! control characters and bidi controls are dropped, the rest trimmed and
//! cut to [`MAX_CHARS`]; an empty result is refused. It runs when a name is
//! typed, when a project is read, and again where the script is written.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The longest name kept, in characters.
pub const MAX_CHARS: usize = 32;

/// Characters dropped from a name: anything that could end the quoted
/// console argument, start another command, escape, or reorder text.
fn dropped(c: char) -> bool {
    matches!(c, '"' | '\'' | '\\' | ';' | '`')
        || c.is_control()
        // Bidi marks, embeddings, overrides and isolates.
        || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        // Zero-width and other invisible format characters.
        || matches!(c, '\u{200B}'..='\u{200D}' | '\u{2028}' | '\u{2029}' | '\u{2060}' | '\u{FEFF}')
}

/// A name safe to show and to put in a console command, or `None` if
/// nothing is left: unsafe characters dropped, runs of spaces made one,
/// trimmed, cut to [`MAX_CHARS`] and trimmed again.
pub fn sanitize(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len().min(4 * MAX_CHARS));
    // Line breaks and tabs become spaces first, so words stay apart.
    for c in name.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if dropped(c) {
            continue;
        }
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        out.push(c);
    }
    let cut: String = out.chars().take(MAX_CHARS).collect();
    let trimmed = cut.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// A project's custom names: SteamID64 to name. Every name in it went
/// through [`sanitize`] ([`PlayerNames::set`], [`PlayerNames::sanitized`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PlayerNames(BTreeMap<u64, String>);

impl PlayerNames {
    pub fn get(&self, steamid: u64) -> Option<&str> {
        self.0.get(&steamid).map(String::as_str)
    }

    /// Give a player a name. Refused (false, nothing changed) when nothing
    /// is left after [`sanitize`].
    pub fn set(&mut self, steamid: u64, name: &str) -> bool {
        match sanitize(name) {
            Some(n) => {
                self.0.insert(steamid, n);
                true
            }
            None => false,
        }
    }

    /// Back to the player's own name. Returns whether there was one.
    pub fn reset(&mut self, steamid: u64) -> bool {
        self.0.remove(&steamid).is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, &str)> {
        self.0.iter().map(|(&k, v)| (k, v.as_str()))
    }

    /// The table with every name sanitised and those left empty dropped
    /// (a hand-edited file, or one from before a stricter rule).
    pub fn sanitized(&self) -> Self {
        Self(
            self.0
                .iter()
                .filter_map(|(&k, v)| Some((k, sanitize(v)?)))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_characters_are_dropped() {
        assert_eq!(sanitize("  s1mple  ").as_deref(), Some("s1mple"));
        assert_eq!(
            sanitize("a\"; quit; echo \"b").as_deref(),
            Some("a quit echo b")
        );
        assert_eq!(sanitize(r"back\slash").as_deref(), Some("backslash"));
        assert_eq!(sanitize("it's `x`").as_deref(), Some("its x"));
        assert_eq!(
            sanitize("new\nline\ttab\r").as_deref(),
            Some("new line tab")
        );
        assert_eq!(
            sanitize("\u{202E}evil\u{2066}x\u{200F}").as_deref(),
            Some("evilx")
        );
        assert_eq!(
            sanitize("zero\u{200B}width\u{FEFF}").as_deref(),
            Some("zerowidth")
        );
        assert_eq!(sanitize("a    b").as_deref(), Some("a b"));
        // Letters of any script stay.
        assert_eq!(sanitize("Игрок 名前 ü").as_deref(), Some("Игрок 名前 ü"));
    }

    #[test]
    fn empty_is_refused_and_long_is_cut() {
        for empty in ["", "   ", "\"\"", ";;;", "\u{202E}\n"] {
            assert_eq!(sanitize(empty), None, "{empty:?}");
        }
        let long = "x".repeat(100);
        assert_eq!(sanitize(&long).unwrap().chars().count(), MAX_CHARS);
        // Cut by characters, not bytes, and trimmed after the cut.
        let wide = "é".repeat(40);
        assert_eq!(sanitize(&wide).unwrap().chars().count(), MAX_CHARS);
        let spaced = format!("{} tail", "y".repeat(MAX_CHARS - 1));
        assert_eq!(sanitize(&spaced).unwrap(), "y".repeat(MAX_CHARS - 1));
    }

    #[test]
    fn the_table_keeps_only_safe_names() {
        let mut n = PlayerNames::default();
        assert!(n.set(7, " Entry \"fragger\" "));
        assert_eq!(n.get(7), Some("Entry fragger"));
        assert!(!n.set(8, "  "));
        assert_eq!(n.get(8), None);
        assert!(!n.set(7, ";"), "a refused name leaves the old one");
        assert_eq!(n.get(7), Some("Entry fragger"));
        let text = serde_json::to_string(&n).unwrap();
        assert_eq!(serde_json::from_str::<PlayerNames>(&text).unwrap(), n);
        let raw: PlayerNames =
            serde_json::from_str(r#"{"1": "ok", "2": "\"", "3": "a;b"}"#).unwrap();
        let clean = raw.sanitized();
        assert_eq!(clean.iter().collect::<Vec<_>>(), [(1, "ok"), (3, "ab")]);
        assert!(n.reset(7) && !n.reset(7) && n.is_empty());
    }
}
