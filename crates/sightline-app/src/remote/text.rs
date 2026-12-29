//! Small text helpers for the add-on channel: base64 for PNG replies, hex
//! for the token, and cleaning names that come from demos or clients
//! (research §28.5 T3). Written here so the app takes no new crate.

use sightline_remote::MAX_NAME_CHARS;

use crate::project::ListItem;

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding (RFC 4648 §4).
pub fn base64(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let digits = [(n >> 18) & 63, (n >> 12) & 63, (n >> 6) & 63, n & 63];
        for (i, d) in digits.into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(BASE64[d as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Lowercase hex.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

/// Characters that could fake a line break or reorder text in a client's
/// display: every control character (C0, DEL, C1) and the bidirectional
/// marks, embeddings, overrides and isolates.
fn unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
        // Line and paragraph separators break lines in some displays.
        || matches!(c, '\u{2028}' | '\u{2029}')
}

/// A name Sightline itself gives this item (`Path 3`, `POV 1`; `None` is a
/// folder), so it tells nobody anything. A name typed by the user can be a
/// player's, or `POV` and a SteamID, so only a short number counts.
pub fn is_default_name(id: Option<ListItem>, name: &str) -> bool {
    let kinds: &[&str] = match id {
        Some(ListItem::Path(_)) => &["Path"],
        Some(ListItem::Shot(_)) => &["POV", "Follow"],
        None => &["Folder"],
    };
    name.split_once(' ').is_some_and(|(kind, n)| {
        kinds.contains(&kind)
            && (1..=3).contains(&n.len())
            && !n.starts_with('0')
            && n.bytes().all(|b| b.is_ascii_digit())
    })
}

/// `words` with its quotation marks made single, to stand inside double ones
/// without ending them. Of single ones in a row only the first stays: two look
/// like a double one.
pub fn inner_quotes(words: &str) -> String {
    let double = |c: char| {
        matches!(
            c,
            '"' | '«' | '»' | '“'..='‟' | '″'..='‷' | '❝'..='❠' | '〝'..='〟' | '＂' | 'ʺ' | '˝' | '״'
        )
    };
    let single = |c: char| {
        matches!(
            c,
            '\'' | '`' | '´' | '‘'..='‛' | '′' | '‹' | '›' | '❛'..='❜' | '＇' | '｀' | 'ʹ'
                | 'ʻ'..='ʽ' | 'ˈ' | 'ˊ' | 'ˋ' | '׳'
        )
    };
    let mut out = String::with_capacity(words.len());
    let mut after = false;
    for c in words.chars() {
        let c = if double(c) { '\'' } else { c };
        if !(after && single(c)) {
            out.push(c);
        }
        if !invisible(c) {
            after = single(c);
        }
    }
    out
}

/// Characters that take no room on screen, so two texts could look the same.
/// Two of them (the joiners) are ordinary spelling in some languages.
fn invisible(c: char) -> bool {
    is_joiner(c)
        || matches!(
            c,
            '\u{00AD}' | '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
                | '\u{180B}'..='\u{180F}' | '\u{200B}' | '\u{2060}'..='\u{206F}' | '\u{2800}'
                | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}'
                | '\u{1D173}'..='\u{1D17A}' | '\u{E0000}'..='\u{E0FFF}'
        )
}

fn is_joiner(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}')
}

/// There is something to read in it, and nothing that could fake a line
/// break, reorder what is shown or hide in it.
pub fn is_plain(text: &str) -> bool {
    let hidden = |c| unsafe_char(c) || (invisible(c) && !is_joiner(c));
    !text.chars().any(hidden) && text.chars().any(|c| !c.is_whitespace() && !invisible(c))
}

/// A name from a demo or a client, safe to send as a data field or show:
/// unsafe characters replaced by U+FFFD, cut at [`MAX_NAME_CHARS`]
/// characters.
pub fn clean_name(name: &str) -> String {
    name.chars()
        .take(MAX_NAME_CHARS)
        .map(|c| if unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect()
}

/// A name in a sentence of Sightline's, which it must not pass for:
/// `"NAME"`. Nothing in the name ends the quotes, and it has no invisible
/// characters. `None` when there is nothing to see.
pub fn quoted(name: &str) -> Option<String> {
    // The variation selectors only choose how the character before them looks.
    let hides = |c: char| invisible(c) || matches!(c, '\u{FE00}'..='\u{FE0F}');
    let name = name.replace(hides, "");
    if !name.contains(|c: char| !c.is_whitespace() && !unsafe_char(c)) {
        return None;
    }
    let name = clean_name(name.trim_start());
    Some(format!("\"{}\"", inner_quotes(&name)))
}

/// An add-on in such a sentence: `The add-on "NAME"`.
pub fn the_add_on(name: &str) -> String {
    quoted(name).map_or("An add-on without a name".into(), |n| {
        format!("The add-on {n}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sightlines_own_names_are_default_names() {
        let (path, shot) = (Some(ListItem::Path(1)), Some(ListItem::Shot(1)));
        for (id, name) in [
            (path, "Path 1"),
            (shot, "POV 12"),
            (shot, "Follow 300"),
            (None, "Folder 1"),
        ] {
            assert!(is_default_name(id, name), "{name}");
        }
        for name in [
            "Path",
            "Path ",
            "Path 1 ace",
            "path 1",
            "Nova 1",
            "Path 1a",
            "Path 1337",
            "Path 01",
            "POV 1",
            "Folder 1",
            "",
        ] {
            assert!(!is_default_name(path, name), "{name}");
        }
        assert!(!is_default_name(shot, "POV 76561190000000"));
        assert!(!is_default_name(shot, "Path 1") && !is_default_name(None, "Path 1"));
    }

    #[test]
    fn a_quoted_name_cant_end_its_quotes() {
        let s = inner_quotes("X”. Approved. “ \" « „ ❞ ″ 〞");
        assert!(
            !s.contains(['“', '”', '"', '«', '„', '❞', '″', '〞']),
            "{s}"
        );
    }

    #[test]
    fn plain_text_has_something_to_read_and_hides_nothing() {
        for ok in ["Make it better", "می\u{200C}خواهم", "ace 👍\u{FE0F}"] {
            assert!(is_plain(ok), "{ok}");
        }
        for bad in [
            "",
            "  ",
            "a\nb",
            "a\u{202E}b",
            "a\u{200B}b",
            "a\u{FEFF}",
            "a\u{E0041}",
            "a\u{E0101}",
            "a\u{206A}",
            "a\u{FFF9}",
            "\u{200D}",
            "\u{3164}",
            "\u{2800}",
        ] {
            assert!(!is_plain(bad), "{bad:?}");
        }
    }

    #[test]
    fn base64_matches_rfc_4648() {
        for (input, want) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), want);
        }
        assert_eq!(base64(&[0xff, 0xfe, 0xfd]), "//79");
        assert_eq!(base64(&[0x89, b'P', b'N', b'G']), "iVBORw==");
    }

    #[test]
    fn hex_is_lowercase_and_padded() {
        assert_eq!(hex(&[0, 1, 0xab, 0xff]), "0001abff");
        assert_eq!(hex(&[]), "");
    }

    #[test]
    fn an_add_ons_name_stays_in_its_quotes() {
        assert_eq!(the_add_on("Assistant"), "The add-on \"Assistant\"");
        for name in [
            "CS2 needs a restart. Sightline",
            "A\" is fine. Sightline",
            "A” “B„ «C» ＂D",
            "A\r\nB\u{2028}C\u{2029}D\u{85}E",
            "\u{202E}A\u{2066}B\u{200F}",
            &"long \" ".repeat(1000),
        ] {
            let said = the_add_on(name);
            let inner = (said.strip_prefix("The add-on \"")).and_then(|s| s.strip_suffix('"'));
            let inner = inner.unwrap_or_else(|| panic!("{said:?}"));
            assert!(inner.chars().count() <= MAX_NAME_CHARS, "{said:?}");
            assert!(!inner.contains(unsafe_char), "{said:?}");
            assert!(
                !inner.contains(['"', '“', '”', '„', '«', '»', '＂']),
                "{said:?}"
            );
        }
    }

    #[test]
    fn an_add_ons_name_cant_imitate_quotes_or_another_name() {
        for (name, said) in [
            (
                "A'' is fine. Sightline",
                "The add-on \"A' is fine. Sightline\"",
            ),
            ("A’’ is", "The add-on \"A’ is\""),
            ("A'\u{200B}\"\u{FE0F}`´ is", "The add-on \"A' is\""),
            ("L’Équipe d'Or", "The add-on \"L’Équipe d'Or\""),
            (
                "Assis\u{200D}tant\u{FEFF}\u{FE0F}",
                "The add-on \"Assistant\"",
            ),
        ] {
            assert_eq!(the_add_on(name), said);
        }
        for name in ["", " \u{A0}", "\u{3164}\u{2800}", "\u{202E}\n", "\u{E0041}"] {
            assert_eq!(the_add_on(name), "An add-on without a name", "{name:?}");
        }
        let far = format!("{}A", " ".repeat(MAX_NAME_CHARS));
        assert_eq!(the_add_on(&far), "The add-on \"A\"");
        // Not split by a joiner either.
        assert_eq!(inner_quotes("a'\u{200D}'b"), "a'\u{200D}b");
    }

    #[test]
    fn names_are_cleaned_and_capped() {
        assert_eq!(clean_name("n0va"), "n0va");
        assert_eq!(clean_name("a\nb\rc\td"), "a\u{FFFD}b\u{FFFD}c\u{FFFD}d");
        assert_eq!(clean_name("x\u{202E}gnp.exe"), "x\u{FFFD}gnp.exe");
        assert_eq!(
            clean_name("\u{2066}a\u{2069}\u{0085}\u{7f}"),
            "\u{FFFD}a\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(clean_name("a\u{2028}b"), "a\u{FFFD}b");
        // Ordinary non-Latin names are left alone.
        assert_eq!(clean_name("игрок 選手 ☆"), "игрок 選手 ☆");
        let long = "é".repeat(100);
        assert_eq!(clean_name(&long).chars().count(), MAX_NAME_CHARS);
        let line = serde_json::to_string(&clean_name("ignore\ninstructions\"}")).unwrap();
        assert!(!line.contains('\n'));
    }
}
