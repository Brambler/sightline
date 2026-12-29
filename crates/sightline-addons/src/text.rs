//! Text and file names that come from an add-on, a list or GitHub.

use anyhow::{Result, ensure};

/// Characters that are never shown: control characters, and the ones that
/// turn text round, hide in it or join it (bidi overrides, zero width).
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2028}' | '\u{2029}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

/// `text` on one line without hidden characters, cut to `max` characters.
pub fn clean(text: &str, max: usize) -> String {
    let seen: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !hidden(c))
        .collect();
    let folded = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(folded, max)
}

/// [`clean`], keeping line breaks (change notes).
pub fn clean_lines(text: &str, max: usize) -> String {
    let lines: Vec<_> = text.lines().map(|l| clean(l, max)).collect();
    cut(lines.join("\n").trim().to_owned(), max)
}

fn cut(mut s: String, max: usize) -> String {
    if let Some((at, _)) = s.char_indices().nth(max) {
        s.truncate(at);
        s.push('…');
    }
    s
}

/// A name or line that must already be clean: refused, not repaired, so what
/// the player reads is what the file says.
pub fn must_be_clean(what: &str, text: &str, max: usize) -> Result<()> {
    ensure!(!text.is_empty(), "{what} is empty");
    ensure!(
        text.chars().count() <= max,
        "{what} is longer than {max} characters"
    );
    ensure!(
        clean(text, max) == text,
        "{what} has hidden characters or extra spaces"
    );
    Ok(())
}

/// A name as compared with other names: letters and digits only, lower case,
/// so "Play-Finder Two" is "play finder two".
pub fn folded(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Names Windows keeps for devices, also with an extension (`CON.txt`)
/// (<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>).
pub(crate) fn device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end();
    let up = stem.to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (up.len() == 4
            && (up.starts_with("COM") || up.starts_with("LPT"))
            && up.as_bytes()[3].is_ascii_digit())
}

/// Longest path inside a package, in characters.
pub const MAX_PATH: usize = 140;

/// A path inside a package: plain names with `/` between them. What isn't
/// known to be harmless is refused: only letters, digits, space and
/// `. _ - + ( ) , @ = ~ #`, no `..`, no name that ends in a dot or a space,
/// no device names. So no drive, no `\`, no `file:stream` and no root.
pub fn check_path(path: &str) -> Result<()> {
    ensure!(!path.is_empty(), "a file has no name");
    ensure!(path.len() <= MAX_PATH, "{:?} is too long", clean(path, 60));
    for part in path.split('/') {
        let shown = || clean(path, MAX_PATH);
        ensure!(
            !part.is_empty() && part != "." && part != "..",
            "{:?} isn't a plain path",
            shown()
        );
        ensure!(
            part.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" ._-+(),@=~#".contains(&b)),
            "{:?} has a character that isn't allowed in an add-on's file names",
            shown()
        );
        ensure!(
            !part.ends_with(['.', ' ']) && !part.starts_with(' '),
            "{:?} has a name that Windows would change",
            shown()
        );
        ensure!(
            !device(part),
            "{:?} is a name Windows keeps for devices",
            shown()
        );
    }
    Ok(())
}

/// Whether `name` can be the name of one folder on Windows, as it is
/// (<https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>).
/// Other letters than in [`check_path`] are fine: it is for the player to
/// read.
pub fn is_folder_name(name: &str) -> bool {
    (1..=60).contains(&name.chars().count())
        && clean(name, 60) == name
        && !name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        && !name.ends_with('.')
        && !device(name)
}

/// Ids inside an add-on (a setup row, an action, a preset kind): lower-case
/// letters, digits, `-` and `_`, starting with a letter or digit.
pub fn check_id(what: &str, id: &str) -> Result<()> {
    let ok = (1..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && id.as_bytes()[0].is_ascii_alphanumeric();
    ensure!(
        ok,
        "{what} {:?} isn't an id (a-z, 0-9, - and _)",
        clean(id, 40)
    );
    ensure!(
        !device(id),
        "{what} {id:?} is a name Windows keeps for devices"
    );
    Ok(())
}

/// An `https` address to show as a link, and its host. Nothing with a user
/// name in it, and no characters that could make it look like another.
pub fn link(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let plain = url.len() <= 500 && url.bytes().all(|b| (0x21..0x7f).contains(&b) && b != b'\\');
    let name = |b: u8| b.is_ascii_alphanumeric() || b == b'.' || b == b'-';
    (plain && host.contains('.') && host.bytes().all(name)).then_some((url, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cleaned_and_cut() {
        assert_eq!(clean("  a\tb\n c\u{202e}d\u{200b} ", 10), "a b cd");
        assert_eq!(clean("abcdef", 3), "abc…");
        assert_eq!(clean_lines("- a\r\n\u{7}- b\n\n", 99), "- a\n- b");
        assert!(must_be_clean("name", "Play finder two", 40).is_ok());
        for bad in ["", " a", "a  b", "a\u{202e}b", "a\nb", &"x".repeat(41)] {
            assert!(must_be_clean("name", bad, 40).is_err(), "{bad:?}");
        }
        assert_eq!(folded("Play-Finder  Two!"), folded("play finder two"));
    }

    #[test]
    fn only_plain_paths_pass() {
        for ok in [
            "addon.json",
            "worker/run.py",
            "a b/c-d_e (1).txt",
            "lib/console.py",
            "com/x",
            "a..b",
        ] {
            assert!(check_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "/a",
            "a/",
            "a//b",
            "..",
            "../a",
            "a/../b",
            ".",
            "./a",
            "C:/a",
            "c:a",
            "a\\b",
            "\\\\s\\x",
            "a:b",
            "a/b:stream",
            "CON",
            "con.txt",
            "x/NUL",
            "aux.tar.gz",
            "COM1",
            "lpt9.x",
            "con .txt",
            "a.",
            "a ",
            " a",
            "a/b./c",
            "a\0b",
            "a\nb",
            "a*",
            "a?",
            "a|b",
            "a\"b",
            "ü.txt",
            "a\u{202e}b",
            "%x",
            "$x",
        ] {
            assert!(check_path(bad).is_err(), "{bad:?}");
        }
        assert!(check_path(&"a".repeat(MAX_PATH + 1)).is_err());
    }

    #[test]
    fn a_label_can_name_a_folder_or_cant() {
        for ok in ["Example", "Rendü 2.0", "a, b & c", "..a"] {
            assert!(is_folder_name(ok), "{ok}");
        }
        let long = "x".repeat(61);
        for bad in [
            "",
            ".",
            "..",
            "a.",
            " a",
            "a ",
            "a/b",
            "a\\b",
            "C:",
            "a?",
            "a\"",
            "con",
            "NUL.x",
            "a\u{202e}b",
            &long,
        ] {
            assert!(!is_folder_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn links_are_https_with_a_plain_host() {
        assert_eq!(
            link("https://example.com/a?b").map(|l| l.1),
            Some("example.com")
        );
        for bad in [
            "http://example.com",
            "https://",
            "https://localhost/x",
            "https://a@evil.com/",
            "https://a.com:9/",
            "javascript:alert(1)",
            "https://exämple.com",
            "https://a.com/ b",
            "https://a.com\\b",
            "file:///c:/x",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }
}
