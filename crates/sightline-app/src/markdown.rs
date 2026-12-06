//! A small Markdown renderer for GitHub release notes (the update window).
//!
//! Two parts. `parse` is pure (`&str -> Vec<Block>`, unit-tested below) and
//! `show` paints the blocks with egui, in the theme's colours and Inter.
//! Nothing here can fail: anything not recognised stays plain text.
//!
//! Supported: headings (`#` to `######`), bullet (`-`, `*`, `+`) and numbered
//! lists nested by indent (a wrapped line under an item continues it),
//! block quotes, fenced code blocks, `---` rules, paragraphs, `**bold**`,
//! `*italic*` / `_italic_`, `` `code` ``, `[text](url)`, `<url>` and bare
//! `http(s)://` URLs. Every line break in the source is a line break on screen,
//! as GitHub shows release notes. Not supported (shown as written): tables,
//! HTML, nested block quotes, reference links, strikethrough, task boxes.
//!
//! Only `http` and `https` links are clickable; any other link target is
//! dropped and its text shown plain, since the notes come from the network.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use bevy_egui::egui::{self, RichText};

use crate::theme;

/// Longest notes parsed; the rest is cut off (a release body is a few KB).
const MAX_BYTES: usize = 32 * 1024;

/// Horizontal step of one list level, in points.
const LIST_INDENT: f32 = 18.0;

/// Deepest list level drawn; deeper items sit at this one.
const MAX_DEPTH: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text {
        text: String,
        style: Style,
        /// An `http` or `https` URL the text opens, shared by all the spans
        /// of one link rather than copied into each.
        link: Option<Arc<str>>,
    },
    /// A line break.
    Break,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    /// `indent` is the list level it continues (0: not in a list).
    Paragraph {
        indent: usize,
        spans: Vec<Span>,
    },
    Item {
        depth: usize,
        /// The number of a numbered item.
        number: Option<u32>,
        spans: Vec<Span>,
    },
    Quote(Vec<Span>),
    Code(String),
    Rule,
}

// ---------------------------------------------------------------- blocks

enum Pending {
    None,
    Paragraph {
        indent: usize,
        text: String,
    },
    Item {
        depth: usize,
        number: Option<u32>,
        text: String,
    },
    Quote(String),
}

struct Parser {
    blocks: Vec<Block>,
    pending: Pending,
    /// Indents of the open list levels.
    stack: Vec<usize>,
}

impl Parser {
    fn flush(&mut self) {
        match std::mem::replace(&mut self.pending, Pending::None) {
            Pending::None => {}
            Pending::Paragraph { indent, text } => self.blocks.push(Block::Paragraph {
                indent,
                spans: inline(&text),
            }),
            Pending::Item {
                depth,
                number,
                text,
            } => self.blocks.push(Block::Item {
                depth,
                number,
                spans: inline(&text),
            }),
            Pending::Quote(text) => self.blocks.push(Block::Quote(inline(&text))),
        }
    }

    /// Adds a line to the open paragraph, item or quote. False when none is open.
    fn append(&mut self, line: &str) -> bool {
        let text = match &mut self.pending {
            Pending::None => return false,
            Pending::Paragraph { text, .. } | Pending::Item { text, .. } | Pending::Quote(text) => {
                text
            }
        };
        text.push('\n');
        text.push_str(line.trim());
        true
    }
}

/// Splits Markdown into blocks.
pub fn parse(src: &str) -> Vec<Block> {
    let mut end = src.len().min(MAX_BYTES);
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let lines: Vec<String> = src[..end].lines().map(expand_tabs).collect();
    let mut p = Parser {
        blocks: Vec::new(),
        pending: Pending::None,
        stack: Vec::new(),
    };
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i].as_str();
        i += 1;
        let t = line.trim_start();
        let indent = line.len() - t.len();
        if t.is_empty() {
            p.flush();
        } else if let Some(fence) = fence_of(t) {
            p.flush();
            let mut code: Vec<&str> = Vec::new();
            while i < lines.len() {
                let l = lines[i].as_str();
                i += 1;
                if is_closing_fence(l.trim(), fence) {
                    break;
                }
                code.push(strip_indent(l, indent));
            }
            p.blocks.push(Block::Code(code.join("\n")));
        } else if indent < 4 && heading(t).is_some() {
            let (level, text) = heading(t).unwrap_or((1, ""));
            p.flush();
            p.stack.clear();
            p.blocks.push(Block::Heading {
                level,
                spans: inline(text),
            });
        } else if is_rule(t) {
            p.flush();
            p.stack.clear();
            p.blocks.push(Block::Rule);
        } else if let Some((number, text)) = list_marker(t) {
            p.flush();
            while p.stack.last().is_some_and(|&top| indent < top) {
                p.stack.pop();
            }
            if p.stack.last().is_none_or(|&top| indent > top) {
                p.stack.push(indent);
            }
            p.pending = Pending::Item {
                depth: p.stack.len() - 1,
                number,
                text: text.trim().to_string(),
            };
        } else if let Some(rest) = t.strip_prefix('>') {
            if !matches!(p.pending, Pending::Quote(_)) {
                p.flush();
                p.pending = Pending::Quote(String::new());
            }
            p.stack.clear();
            // The first line of a quote has no break before it.
            if let Pending::Quote(text) = &mut p.pending {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(rest.trim());
            }
        } else if !p.append(t) {
            // Indented text after a blank line under a list item belongs to it.
            let indent = if !p.stack.is_empty() && indent >= 2 {
                p.stack.len()
            } else {
                p.stack.clear();
                0
            };
            p.pending = Pending::Paragraph {
                indent,
                text: t.trim().to_string(),
            };
        }
    }
    p.flush();
    p.blocks
}

/// Leading tabs count as four spaces.
fn expand_tabs(line: &str) -> String {
    let body = line.trim_start_matches([' ', '\t']);
    let lead = &line[..line.len() - body.len()];
    format!("{}{body}", lead.replace('\t', "    "))
}

/// The fence character of a line that opens a fenced code block.
fn fence_of(t: &str) -> Option<char> {
    ['`', '~']
        .into_iter()
        .find(|&c| t.starts_with(&c.to_string().repeat(3)))
}

fn is_closing_fence(t: &str, fence: char) -> bool {
    t.len() >= 3 && t.chars().all(|c| c == fence)
}

/// A code line without up to `indent` leading spaces (the fence's own).
fn strip_indent(line: &str, indent: usize) -> &str {
    let lead = line.len() - line.trim_start_matches(' ').len();
    &line[lead.min(indent)..]
}

/// `# text` to `###### text`: the level and the text.
fn heading(t: &str) -> Option<(u8, &str)> {
    let hashes = t.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    let text = rest.trim();
    // A closing run of #s ("## Title ##") is not part of the text, but "C#" is.
    let stripped = text.trim_end_matches('#');
    let text = if stripped.len() < text.len() && (stripped.is_empty() || stripped.ends_with(' ')) {
        stripped.trim_end()
    } else {
        text
    };
    Some((hashes as u8, text))
}

/// Three or more of one of `-`, `*` and `_`, spaces allowed between.
fn is_rule(t: &str) -> bool {
    let mut marks = t.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next() else {
        return false;
    };
    matches!(first, '-' | '*' | '_') && 1 + marks.clone().count() >= 3 && marks.all(|c| c == first)
}

/// A bullet or numbered item's number (if any) and text.
fn list_marker(t: &str) -> Option<(Option<u32>, &str)> {
    let b = t.as_bytes();
    if matches!(b.first(), Some(b'-' | b'*' | b'+')) && (b.len() == 1 || b[1] == b' ') {
        return Some((None, &t[1..]));
    }
    let digits = b.iter().take_while(|c| c.is_ascii_digit()).count();
    if (1..=9).contains(&digits)
        && matches!(b.get(digits), Some(b'.' | b')'))
        && (b.len() == digits + 1 || b[digits + 1] == b' ')
    {
        return Some((t[..digits].parse().ok(), &t[digits + 1..]));
    }
    None
}

// ---------------------------------------------------------------- inline

/// A link's URL, shared by every styled span of its text.
type Link = Option<Arc<str>>;

/// How many characters a line's scans may visit, per character of the line,
/// plus [`WORK_BASE`]. Looking for a closer (`]`, `)`, `>`, `` ` ``, `*`, `_`)
/// that isn't there reads to the end of the line, once per opener, which on
/// `[[[[…` or `*a *a *a …` is quadratic; the notes come from the network and
/// are drawn on the UI thread. Past the budget every scan gives up (the opener
/// stays as written), so parsing a line is linear: at most
/// `WORK_PER_CHAR * len + WORK_BASE` scan steps. A real note uses a few steps
/// per character.
const WORK_PER_CHAR: usize = 32;
const WORK_BASE: usize = 1024;

/// What is left of a line's scan budget.
struct Work(usize);

impl Work {
    fn for_line(chars: &[char]) -> Self {
        Self(
            chars
                .len()
                .saturating_mul(WORK_PER_CHAR)
                .saturating_add(WORK_BASE),
        )
    }

    /// Spend one step; false (and nothing left) when the budget is gone.
    fn step(&mut self) -> bool {
        match self.0.checked_sub(1) {
            Some(left) => {
                self.0 = left;
                true
            }
            None => false,
        }
    }

    /// Spend `n` steps at once, down to nothing: what a rescan of a run costs.
    fn spend(&mut self, n: usize) {
        self.0 = self.0.saturating_sub(n);
    }
}

/// Spans of a block's text. Each source line break is a `Span::Break`.
fn inline(src: &str) -> Vec<Span> {
    let mut out = Vec::new();
    for (n, line) in src.split('\n').enumerate() {
        if n > 0 {
            out.push(Span::Break);
        }
        let chars: Vec<char> = line.trim().chars().collect();
        let mut work = Work::for_line(&chars);
        spans_of(&chars, Style::default(), None, &mut out, &mut work);
    }
    out
}

fn push_text(out: &mut Vec<Span>, text: &str, style: Style, link: &Link) {
    if text.is_empty() {
        return;
    }
    if let Some(Span::Text {
        text: last,
        style: s,
        link: l,
    }) = out.last_mut()
        && *s == style
        && l == link
    {
        last.push_str(text);
        return;
    }
    out.push(Span::Text {
        text: text.to_string(),
        style,
        link: link.clone(),
    });
}

/// How deep emphasis and link text may nest. The notes come from the network,
/// and each level is a recursive call; below this the text is shown as written.
const MAX_INLINE_DEPTH: usize = 16;

fn spans_of(chars: &[char], style: Style, link: Link, out: &mut Vec<Span>, work: &mut Work) {
    spans_at(chars, style, link, out, work, 0);
}

fn spans_at(
    chars: &[char],
    style: Style,
    link: Link,
    out: &mut Vec<Span>,
    work: &mut Work,
    depth: usize,
) {
    if depth >= MAX_INLINE_DEPTH {
        let text: String = chars.iter().collect();
        push_text(out, &text, style, &link);
        return;
    }
    let n = chars.len();
    let mut buf = String::new();
    let mut i = 0;
    while i < n {
        let c = chars[i];
        match c {
            '\\' if chars.get(i + 1).is_some_and(|c| c.is_ascii_punctuation()) => {
                buf.push(chars[i + 1]);
                i += 2;
            }
            '`' => {
                let run = run_len(chars, i);
                if let Some(close) = close_code(chars, i + run, run, work) {
                    push_text(out, &buf, style, &link);
                    buf.clear();
                    let inner: String = chars[i + run..close].iter().collect();
                    // One space of padding on both sides is not part of the code.
                    let inner = match inner.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')) {
                        Some(s) if !s.trim().is_empty() => s.to_string(),
                        _ => inner,
                    };
                    let code = Style {
                        code: true,
                        ..style
                    };
                    push_text(out, &inner, code, &link);
                    i = close + run;
                } else {
                    buf.extend(std::iter::repeat_n('`', run));
                    i += run;
                }
            }
            '*' | '_' => {
                let run = run_len(chars, i);
                let close = if run <= 3 {
                    close_emphasis(chars, i, c, run, work)
                } else {
                    None
                };
                if let Some(close) = close {
                    push_text(out, &buf, style, &link);
                    buf.clear();
                    let inner_style = Style {
                        bold: style.bold || run >= 2,
                        italic: style.italic || run != 2,
                        ..style
                    };
                    spans_at(
                        &chars[i + run..close],
                        inner_style,
                        link.clone(),
                        out,
                        work,
                        depth + 1,
                    );
                    i = close + run;
                } else {
                    buf.extend(std::iter::repeat_n(c, run));
                    i += run;
                }
            }
            '[' | '!' => {
                let image = c == '!';
                let open = if image { i + 1 } else { i };
                match (chars.get(open) == Some(&'[')).then(|| bracket_link(chars, open, work)) {
                    Some(Some((text, url, end))) => {
                        push_text(out, &buf, style, &link);
                        buf.clear();
                        // An image is shown as its alt text; nothing is fetched.
                        // The URL is made once and shared by the link's spans.
                        let target: Link = safe_url(&url)
                            .filter(|_| link.is_none())
                            .map(|u| Arc::from(u.as_str()));
                        let shown: Vec<char> = if text.is_empty() && image {
                            url.chars().collect()
                        } else {
                            text.to_vec()
                        };
                        spans_at(
                            &shown,
                            style,
                            target.or_else(|| link.clone()),
                            out,
                            work,
                            depth + 1,
                        );
                        i = end;
                    }
                    _ => {
                        buf.push(c);
                        i += 1;
                    }
                }
            }
            '<' => {
                // The `>` that closes it, found within the line's scan budget.
                let mut close = None;
                for (k, &ch) in chars[i + 1..].iter().enumerate() {
                    if !work.step() {
                        break;
                    }
                    if ch == '>' {
                        close = Some(k);
                        break;
                    }
                }
                let url: Option<String> = close.map(|p| chars[i + 1..i + 1 + p].iter().collect());
                match url.filter(|u| safe_url(u).is_some() && !u.contains(char::is_whitespace)) {
                    Some(url) if link.is_none() => {
                        push_text(out, &buf, style, &link);
                        buf.clear();
                        let len = url.chars().count();
                        push_text(out, &url, style, &Some(Arc::from(url.as_str())));
                        i += len + 2;
                    }
                    _ => {
                        buf.push(c);
                        i += 1;
                    }
                }
            }
            'h' if link.is_none() && (i == 0 || !chars[i - 1].is_alphanumeric()) => {
                let len = bare_url_len(&chars[i..], work);
                if len > 0 {
                    push_text(out, &buf, style, &link);
                    buf.clear();
                    let url: String = chars[i..i + len].iter().collect();
                    push_text(out, &url, style, &Some(Arc::from(url.as_str())));
                    i += len;
                } else {
                    buf.push(c);
                    i += 1;
                }
            }
            _ => {
                buf.push(c);
                i += 1;
            }
        }
    }
    push_text(out, &buf, style, &link);
}

/// How many times `chars[i]` repeats from `i`. For the main loop, which then
/// consumes the whole run, so each character is counted once there.
fn run_len(chars: &[char], i: usize) -> usize {
    chars[i..].iter().take_while(|&&c| c == chars[i]).count()
}

/// [`run_len`] for a scan that looks ahead: a scan from each of many openers
/// can meet the same long run, so every character it counts is charged to the
/// line's budget (a scan that finds the budget gone gives up at its next step,
/// so at most one run is counted after the last of it).
fn scan_run_len(chars: &[char], i: usize, work: &mut Work) -> usize {
    let r = run_len(chars, i);
    work.spend(r);
    r
}

/// The start of the backtick run of exactly `run` that closes a code span
/// whose content starts at `from`.
fn close_code(chars: &[char], from: usize, run: usize, work: &mut Work) -> Option<usize> {
    let mut j = from;
    while j < chars.len() {
        if !work.step() {
            return None;
        }
        if chars[j] == '`' {
            let r = scan_run_len(chars, j, work);
            if r == run {
                return (j > from).then_some(j);
            }
            j += r;
        } else {
            j += 1;
        }
    }
    None
}

/// The start of the closing run of an emphasis run of `run` `c`s at `i`, if
/// it is a real opener: not followed by a space, and with underscores only
/// at a word edge (so `snake_case_name` stays as written).
fn close_emphasis(chars: &[char], i: usize, c: char, run: usize, work: &mut Work) -> Option<usize> {
    let start = i + run;
    if chars.get(start).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    if c == '_' && i > 0 && chars[i - 1].is_alphanumeric() {
        return None;
    }
    let mut j = start;
    while j < chars.len() {
        if !work.step() {
            return None;
        }
        match chars[j] {
            '\\' => j += 2,
            '`' => {
                let r = scan_run_len(chars, j, work);
                j = close_code(chars, j + r, r, work).map_or(j + r, |k| k + r);
            }
            ch if ch == c => {
                let r = scan_run_len(chars, j, work);
                // `**a *b***` and `*a **b***` end in a run of three.
                let fits = r == run || (run < 3 && r == 3);
                // The closer is the last `run` characters of its run.
                let at = j + r - run;
                let flanks = at > start
                    && !chars[at - 1].is_whitespace()
                    && (c != '_' || chars.get(j + r).is_none_or(|c| !c.is_alphanumeric()));
                if fits && flanks {
                    return Some(at);
                }
                j += r;
            }
            _ => j += 1,
        }
    }
    None
}

/// `[text](url)` opening at `open` (the `[`): the text, the URL and the index
/// after the closing `)`.
fn bracket_link<'a>(
    chars: &'a [char],
    open: usize,
    work: &mut Work,
) -> Option<(&'a [char], String, usize)> {
    let mut depth = 0usize;
    let mut j = open;
    let close = loop {
        if !work.step() {
            return None;
        }
        match chars.get(j)? {
            '\\' => j += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break j;
                }
            }
            _ => {}
        }
        j += 1;
    };
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut k = close + 1;
    let end = loop {
        if !work.step() {
            return None;
        }
        match chars.get(k)? {
            '\\' => k += 1,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break k;
                }
            }
            _ => {}
        }
        k += 1;
    };
    let dest: String = chars[close + 2..end].iter().collect();
    // `url "title"`: the title is dropped. `<url>` loses its brackets.
    let url = dest.split_whitespace().next().unwrap_or("");
    let url = url
        .strip_prefix('<')
        .and_then(|u| u.strip_suffix('>'))
        .unwrap_or(url);
    Some((&chars[open + 1..close], url.to_string(), end + 1))
}

/// The URL if it is one the window may open.
fn safe_url(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    (!rest.is_empty() && !url.contains(char::is_control)).then(|| url.to_string())
}

/// The length of a bare `http(s)://` URL at the start of `chars`, or 0.
fn bare_url_len(chars: &[char], work: &mut Work) -> usize {
    let head: String = chars.iter().take(8).collect();
    let scheme = if head.starts_with("https://") {
        8
    } else if head.starts_with("http://") {
        7
    } else {
        return 0;
    };
    let mut len = 0;
    for c in chars {
        if c.is_whitespace() || matches!(c, '<' | '>' | '"') {
            break;
        }
        // Out of budget: not a link, rather than a link cut short.
        if !work.step() {
            return 0;
        }
        len += 1;
    }
    // Trailing punctuation belongs to the sentence, and so does a ")" with no
    // "(". What is trimmed is never a "(", so one look at the whole run does.
    let opened = chars[..len].contains(&'(');
    while len > scheme {
        let last = chars[len - 1];
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '*' | '_' | '\'')
            || (last == ')' && !opened)
        {
            len -= 1;
        } else {
            break;
        }
    }
    if len > scheme { len } else { 0 }
}

// -------------------------------------------------------------- painting

/// Draws Markdown `text` in `ui`, one block under the other.
pub fn show(ui: &mut egui::Ui, text: &str) {
    let blocks = cached(ui.ctx(), text);
    ui.scope(|ui| {
        // Gaps are added per block below.
        ui.spacing_mut().item_spacing.y = 0.0;
        for (n, block) in blocks.iter().enumerate() {
            if n > 0 {
                let after_item = matches!(blocks[n - 1], Block::Item { .. });
                ui.add_space(match block {
                    Block::Item { .. } if after_item => 3.0,
                    Block::Heading { .. } => 10.0,
                    _ => 6.0,
                });
            }
            block_ui(ui, block);
        }
    });
}

/// The parsed blocks of `text`, kept in egui's memory so a window that draws
/// every frame doesn't parse every frame.
fn cached(ctx: &egui::Context, text: &str) -> Arc<Vec<Block>> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    let id = egui::Id::new(("markdown", hasher.finish()));
    ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(id, || Arc::new(parse(text)))
            .clone()
    })
}

/// What a block draws its plain text like.
#[derive(Clone, Copy)]
struct Look {
    size: f32,
    bold: bool,
    color: Option<egui::Color32>,
}

fn block_ui(ui: &mut egui::Ui, block: &Block) {
    let body = egui::TextStyle::Body.resolve(ui.style()).size;
    let plain = Look {
        size: body,
        bold: false,
        color: None,
    };
    match block {
        Block::Heading { level, spans } => {
            let size = match level {
                1 => 20.0,
                2 => 17.0,
                3 => 15.0,
                _ => body,
            };
            let look = Look {
                size,
                bold: true,
                color: Some(theme::egui_rgb(theme::TEXT)),
            };
            spans_ui(ui, spans, look);
        }
        Block::Paragraph { indent, spans } => {
            indented(ui, *indent, |ui| spans_ui(ui, spans, plain));
        }
        Block::Item {
            depth,
            number,
            spans,
        } => {
            let level = depth.min(&MAX_DEPTH) + 1;
            let origin = ui.cursor().min;
            indented(ui, level, |ui| spans_ui(ui, spans, plain));
            let width = LIST_INDENT * level as f32;
            let muted = theme::egui_rgb(theme::MUTED);
            let mid = origin.y + ui.text_style_height(&egui::TextStyle::Body) / 2.0;
            match number {
                Some(n) => {
                    ui.painter().text(
                        egui::pos2(origin.x + width - 6.0, mid),
                        egui::Align2::RIGHT_CENTER,
                        format!("{n}."),
                        egui::FontId::proportional(body),
                        muted,
                    );
                }
                None => {
                    // Painted: egui's bundled fonts lack some bullet glyphs.
                    let centre = egui::pos2(origin.x + width - 10.0, mid);
                    if *depth == 0 {
                        ui.painter().circle_filled(centre, 2.2, muted);
                    } else {
                        ui.painter()
                            .circle_stroke(centre, 2.0, egui::Stroke::new(1.0, muted));
                    }
                }
            }
        }
        Block::Quote(spans) => {
            let muted = Look {
                color: Some(theme::egui_rgb(theme::MUTED)),
                ..plain
            };
            let out = indented_by(ui, 12.0, |ui| spans_ui(ui, spans, muted));
            let r = out.response.rect;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(r.min, egui::vec2(3.0, r.height())),
                1.5,
                theme::egui_rgb(theme::LINE),
            );
        }
        Block::Code(text) => {
            egui::Frame::new()
                .fill(theme::egui_rgb(theme::S1))
                .stroke(egui::Stroke::new(1.0, theme::egui_rgb(theme::LINE)))
                .corner_radius(6)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(text.as_str()).monospace().size(body - 1.0));
                });
        }
        Block::Rule => {
            ui.add(egui::Separator::default().spacing(8.0));
        }
    }
}

fn indented<R>(ui: &mut egui::Ui, level: usize, add: impl FnOnce(&mut egui::Ui) -> R) {
    if level == 0 {
        add(ui);
    } else {
        indented_by(ui, LIST_INDENT * level.min(MAX_DEPTH + 1) as f32, add);
    }
}

fn indented_by<R>(
    ui: &mut egui::Ui,
    left: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: left as i8,
            ..egui::Margin::ZERO
        })
        .show(ui, add)
}

/// One run of wrapped text: each span a label (or a link) in a wrapping row.
fn spans_ui(ui: &mut egui::Ui, spans: &[Span], look: Look) {
    if spans.is_empty() {
        ui.label(RichText::new(" ").size(look.size));
        return;
    }
    ui.scope(|ui| {
        let spacing = ui.spacing_mut();
        spacing.item_spacing = egui::vec2(0.0, 3.0);
        // A row is as tall as its text, not as a button.
        spacing.interact_size.y = 0.0;
        ui.horizontal_wrapped(|ui| {
            for span in spans {
                match span {
                    Span::Break => ui.end_row(),
                    Span::Text { text, style, link } => {
                        let rich = rich_text(ui, text, *style, look);
                        match link {
                            Some(url) => {
                                ui.add(egui::Hyperlink::from_label_and_url(rich, url));
                            }
                            None => {
                                ui.label(rich);
                            }
                        }
                    }
                }
            }
        });
    });
}

fn rich_text(ui: &egui::Ui, text: &str, style: Style, look: Look) -> RichText {
    let mut rich = RichText::new(text);
    if style.code {
        rich = rich
            .monospace()
            .size(look.size - 1.0)
            .background_color(theme::egui_rgb(theme::S3));
    } else if style.bold || look.bold {
        // Fonts are the theme's from the second pass on.
        let font = if theme::fonts_ready(ui.ctx()) {
            theme::semibold(look.size)
        } else {
            egui::FontId::proportional(look.size)
        };
        rich = rich.font(font);
    } else {
        rich = rich.size(look.size);
    }
    if style.italic {
        rich = rich.italics();
    }
    if let Some(color) = look.color {
        rich = rich.color(color);
    }
    rich
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Span {
        Span::Text {
            text: text.into(),
            style: Style::default(),
            link: None,
        }
    }

    fn styled(text: &str, bold: bool, italic: bool, code: bool) -> Span {
        Span::Text {
            text: text.into(),
            style: Style { bold, italic, code },
            link: None,
        }
    }

    fn link(text: &str, url: &str) -> Span {
        Span::Text {
            text: text.into(),
            style: Style::default(),
            link: Some(url.into()),
        }
    }

    fn spans(src: &str) -> Vec<Span> {
        inline(src)
    }

    #[test]
    fn headings() {
        let b = parse("# One\n## Two ##\n###### Six\n####### Seven\n#NoSpace\n## Fix C#");
        assert_eq!(
            b[..3],
            [
                Block::Heading {
                    level: 1,
                    spans: vec![plain("One")]
                },
                Block::Heading {
                    level: 2,
                    spans: vec![plain("Two")]
                },
                Block::Heading {
                    level: 6,
                    spans: vec![plain("Six")]
                },
            ]
        );
        // Seven hashes and "#NoSpace" are plain text, "C#" keeps its #.
        assert!(matches!(&b[3], Block::Paragraph { .. }));
        assert_eq!(
            b[4..],
            [Block::Heading {
                level: 2,
                spans: vec![plain("Fix C#")]
            }]
        );
    }

    #[test]
    fn bullets_and_numbers() {
        let b = parse("- one\n* two\n+ three\n\n1. a\n2) b");
        let items: Vec<_> = b
            .iter()
            .map(|b| match b {
                Block::Item { depth, number, .. } => (*depth, *number),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            items,
            [(0, None), (0, None), (0, None), (0, Some(1)), (0, Some(2))]
        );
    }

    #[test]
    fn nesting_follows_indent() {
        let b = parse("- a\n  - b\n    - c\n  - d\n- e\n\t- f");
        let depths: Vec<_> = b
            .iter()
            .map(|b| match b {
                Block::Item { depth, .. } => *depth,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(depths, [0, 1, 2, 1, 0, 1]);
    }

    #[test]
    fn wrapped_line_continues_its_item() {
        let b = parse("- first\n  second\n- next");
        assert_eq!(
            b[0],
            Block::Item {
                depth: 0,
                number: None,
                spans: vec![plain("first"), Span::Break, plain("second")]
            }
        );
        assert_eq!(b.len(), 2);
    }

    #[test]
    fn indented_text_after_a_blank_line_stays_in_the_list() {
        let b = parse("- item\n\n  more\n\nafter");
        assert!(matches!(&b[1], Block::Paragraph { indent: 1, .. }));
        assert!(matches!(&b[2], Block::Paragraph { indent: 0, .. }));
    }

    #[test]
    fn paragraphs_and_line_breaks() {
        let b = parse("one\ntwo\n\nthree\r\nfour");
        assert_eq!(
            b,
            [
                Block::Paragraph {
                    indent: 0,
                    spans: vec![plain("one"), Span::Break, plain("two")]
                },
                Block::Paragraph {
                    indent: 0,
                    spans: vec![plain("three"), Span::Break, plain("four")]
                },
            ]
        );
    }

    #[test]
    fn rules() {
        let b = parse("a\n\n---\n***\n- - -\n___");
        assert_eq!(b[1..], [Block::Rule, Block::Rule, Block::Rule, Block::Rule]);
        // Two dashes are not a rule, a dash and text is a bullet.
        assert!(matches!(&parse("--")[0], Block::Paragraph { .. }));
        assert!(matches!(&parse("- --x")[0], Block::Item { .. }));
    }

    #[test]
    fn code_blocks() {
        let b = parse("```rust\nlet x = 1;\n  **not bold**\n```\nafter");
        assert_eq!(b[0], Block::Code("let x = 1;\n  **not bold**".into()));
        assert!(matches!(&b[1], Block::Paragraph { .. }));
        // An unterminated fence takes the rest.
        assert_eq!(parse("~~~\na\nb"), [Block::Code("a\nb".into())]);
        assert_eq!(parse("```\n```"), [Block::Code(String::new())]);
    }

    #[test]
    fn quotes() {
        let b = parse("> one\n> two\nlazy");
        assert_eq!(
            b,
            [Block::Quote(vec![
                plain("one"),
                Span::Break,
                plain("two"),
                Span::Break,
                plain("lazy")
            ])]
        );
    }

    #[test]
    fn emphasis() {
        assert_eq!(
            spans("a **b** *c* _d_ ***e*** `f`"),
            [
                plain("a "),
                styled("b", true, false, false),
                plain(" "),
                styled("c", false, true, false),
                plain(" "),
                styled("d", false, true, false),
                plain(" "),
                styled("e", true, true, false),
                plain(" "),
                styled("f", false, false, true),
            ]
        );
    }

    #[test]
    fn emphasis_nests() {
        assert_eq!(
            spans("**bold *both* bold** and *it **both***"),
            [
                styled("bold ", true, false, false),
                styled("both", true, true, false),
                styled(" bold", true, false, false),
                plain(" and "),
                styled("it ", false, true, false),
                styled("both", true, true, false),
            ]
        );
    }

    #[test]
    fn unmatched_marks_stay_as_written() {
        assert_eq!(spans("2 * 3 * 4"), [plain("2 * 3 * 4")]);
        assert_eq!(spans("**open"), [plain("**open")]);
        assert_eq!(spans("snake_case_name"), [plain("snake_case_name")]);
        assert_eq!(spans("a `b"), [plain("a `b")]);
        assert_eq!(spans("**"), [plain("**")]);
        assert_eq!(spans("****"), [plain("****")]);
        assert_eq!(spans("**** x"), [plain("**** x")]);
    }

    #[test]
    fn code_keeps_its_marks() {
        assert_eq!(
            spans("`a **b** _c_` and ``x ` y``"),
            [
                styled("a **b** _c_", false, false, true),
                plain(" and "),
                styled("x ` y", false, false, true),
            ]
        );
        assert_eq!(
            spans("**`-insecure`**"),
            [styled("-insecure", true, false, true)]
        );
    }

    #[test]
    fn escapes() {
        assert_eq!(spans(r"\*not\* \[x\]"), [plain("*not* [x]")]);
        assert_eq!(spans(r"a \ b"), [plain(r"a \ b")]);
    }

    #[test]
    fn links() {
        assert_eq!(
            spans("see [the **notes**](https://example.com/a?b=(1)) now"),
            [
                plain("see "),
                Span::Text {
                    text: "the ".into(),
                    style: Style::default(),
                    link: Some("https://example.com/a?b=(1)".into())
                },
                Span::Text {
                    text: "notes".into(),
                    style: Style {
                        bold: true,
                        ..Style::default()
                    },
                    link: Some("https://example.com/a?b=(1)".into())
                },
                plain(" now"),
            ]
        );
        assert_eq!(
            spans("[t](https://a.b \"title\")"),
            [link("t", "https://a.b")]
        );
        assert_eq!(spans("[t](<https://a.b>)"), [link("t", "https://a.b")]);
        assert_eq!(
            spans("<https://a.b/c>"),
            [link("https://a.b/c", "https://a.b/c")]
        );
    }

    #[test]
    fn bare_urls() {
        let url = "https://github.com/Brambler/sightline/compare/v0.1.3...v0.1.4";
        assert_eq!(
            spans(&format!("**Full Changelog**: {url}")),
            [
                styled("Full Changelog", true, false, false),
                plain(": "),
                link(url, url)
            ]
        );
        assert_eq!(
            spans("(see https://a.b/c). Then http://d.e/f(1), and https://g.h!"),
            [
                plain("(see "),
                link("https://a.b/c", "https://a.b/c"),
                plain("). Then "),
                link("http://d.e/f(1)", "http://d.e/f(1)"),
                plain(", and "),
                link("https://g.h", "https://g.h"),
                plain("!"),
            ]
        );
        // Not a URL: no host, or inside a word.
        assert_eq!(spans("https:// x"), [plain("https:// x")]);
        assert_eq!(spans("xhttps://a.b"), [plain("xhttps://a.b")]);
    }

    #[test]
    fn only_web_links_are_clickable() {
        assert_eq!(
            spans("[x](file:///C:/Windows) [y](javascript:alert(1)) [z](relative/path)"),
            [plain("x y z")]
        );
        assert_eq!(spans("<file:///x>"), [plain("<file:///x>")]);
        assert_eq!(
            spans("[HTTPS](HTTPS://A.B)"),
            [link("HTTPS", "HTTPS://A.B")]
        );
    }

    #[test]
    fn images_show_their_alt_text() {
        assert_eq!(
            spans("![shot](https://a.b/c.png)"),
            [link("shot", "https://a.b/c.png")]
        );
        assert_eq!(spans("wow!"), [plain("wow!")]);
        assert_eq!(spans("![x] [y](z"), [plain("![x] [y](z")]);
    }

    #[test]
    fn links_do_not_nest() {
        // A bare URL in link text stays the outer link's text.
        assert_eq!(
            spans("[https://a.b](https://c.d)"),
            [link("https://a.b", "https://c.d")]
        );
    }

    #[test]
    fn deep_nesting_stops_at_the_depth_limit() {
        // 2,000 links inside links: every level is a recursive call, so past
        // MAX_INLINE_DEPTH the rest is shown as written instead of nesting further.
        let n = 2_000;
        let src = format!("{}x{}", "[".repeat(n), "](https://a.b)".repeat(n));
        let out = spans(&src);
        let shown: String = out
            .iter()
            .filter_map(|s| match s {
                Span::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(shown.contains('x'));
        // Levels past the limit keep their brackets.
        assert!(
            shown.matches('[').count() >= n - MAX_INLINE_DEPTH - 1,
            "{shown:.80}"
        );
        // Emphasis nested deeply too.
        let emphasis = format!("{}x{}", "*_".repeat(n), "_*".repeat(n));
        let _ = spans(&emphasis);
    }

    #[test]
    fn odd_input_never_panics() {
        for src in [
            "",
            "\n\n\n",
            "[",
            "]",
            "[]()",
            "[a](",
            "[a]((",
            "[[[[",
            "]]](",
            "![",
            "!",
            "<",
            "<>",
            "``",
            "```",
            "`",
            "\\",
            "*",
            "_",
            "**_",
            "_**",
            "*_*_*_",
            "# ",
            "#",
            "-",
            "1.",
            "99999999999. x",
            ">",
            ">>>",
            "- \n- \n-",
            "é**é**é _é_",
            "日本語 **太字** [リンク](https://例.jp)",
            "\t\t- x",
            "http://",
            "https://(",
            "[a](https://b) [c](",
        ] {
            let _ = parse(src);
        }
        // Long and deep.
        let deep: String = (0..50).map(|n| format!("{}- x\n", " ".repeat(n))).collect();
        let _ = parse(&deep);
        let _ = parse(&"*a ".repeat(5000));
        let _ = parse(&"[".repeat(3000));
        let _ = parse(&"é".repeat(MAX_BYTES));
    }

    #[test]
    fn long_input_is_cut_on_a_character() {
        // 'é' is two bytes, so MAX_BYTES is not a boundary after one 'a'.
        let src = format!("a{}", "é".repeat(MAX_BYTES));
        let Block::Paragraph { spans, .. } = &parse(&src)[0] else {
            panic!("not a paragraph");
        };
        let Span::Text { text, .. } = &spans[0] else {
            panic!("not text");
        };
        assert!(text.len() <= MAX_BYTES);
    }

    #[test]
    fn release_0_1_4() {
        let notes = "## What's new\n\n- **Faster map loading.** Preparing a map's geometry takes \
            about a tenth of the time it did.\n- **Free-space check for PNG renders.** The Render \
            workspace now counts room.\n\n## Install\n\nDownload `Sightline-0.1.4-x64.msi` and run \
            it. It isn't code-signed yet: if SmartScreen blocks it, choose **More info > Run \
            anyway**.\n\nCS2 is always started with `-insecure` when Sightline records.\n\n\
            **Full Changelog**: https://github.com/Brambler/sightline/compare/v0.1.3...v0.1.4\n";
        let b = parse(notes);
        let kinds: Vec<&str> = b
            .iter()
            .map(|b| match b {
                Block::Heading { .. } => "h",
                Block::Item { .. } => "i",
                Block::Paragraph { .. } => "p",
                _ => "?",
            })
            .collect();
        assert_eq!(kinds, ["h", "i", "i", "h", "p", "p", "p"]);
        let Block::Item { spans, .. } = &b[1] else {
            panic!("not an item");
        };
        assert_eq!(spans[0], styled("Faster map loading.", true, false, false));
        // No Markdown marks are left in any text.
        for block in &b {
            let (Block::Heading { spans, .. }
            | Block::Item { spans, .. }
            | Block::Paragraph { spans, .. }) = block
            else {
                continue;
            };
            for span in spans {
                if let Span::Text { text, .. } = span {
                    assert!(!text.contains("**") && !text.starts_with('#'), "{text}");
                }
            }
        }
    }

    #[test]
    fn generated_notes() {
        let b = parse(
            "## What's Changed\n* Fix the thing by @someone in https://github.com/o/r/pull/12\n\
             * Add the other by @x in https://github.com/o/r/pull/13\n\n\
             ## New Contributors\n* @x made their first contribution in https://github.com/o/r/pull/13\n\n\
             **Full Changelog**: https://github.com/o/r/compare/v1...v2",
        );
        assert_eq!(b.len(), 6);
        let Block::Item { spans, .. } = &b[1] else {
            panic!("not an item");
        };
        assert!(matches!(
            spans.last(),
            Some(Span::Text { link: Some(u), .. }) if &**u == "https://github.com/o/r/pull/12"
        ));
    }

    /// Time `src` through `inline`, returning the spans.
    fn timed(what: &str, src: &str) -> Vec<Span> {
        let start = std::time::Instant::now();
        let out = inline(src);
        let took = start.elapsed();
        // A few ms in practice; the quadratic version took many seconds.
        assert!(
            took < std::time::Duration::from_secs(2),
            "{what}: {took:?} for {} bytes",
            src.len()
        );
        out
    }

    #[test]
    fn unmatched_markers_are_linear_not_quadratic() {
        let n = MAX_BYTES;
        timed("[", &"[".repeat(n));
        timed("[ ]", &"[a".repeat(n / 2));
        timed("[]( no close", &"[a](".repeat(n / 4));
        timed("](", &"[a]".repeat(n / 3));
        timed("*", &"*a ".repeat(n / 3));
        timed("_", &"_a ".repeat(n / 3));
        timed("`", &"`a ".repeat(n / 3));
        timed("mixed", &"*a_b`c[d(e<f".repeat(n / 12));
        timed("mixed2", &"**_`[".repeat(n / 5));
        timed("<", &"<a".repeat(n / 2));
        timed("urls", &"http://".repeat(n / 7));
        timed("urls2", &format!("http://{}", ".".repeat(n - 7)));
        // Many openers whose scans all meet the same long run (`run_len`).
        for run in ['*', '_', '`'] {
            let tail = run.to_string().repeat(n / 2);
            timed("run after openers", &format!("{}{tail}", "_a ".repeat(200)));
            timed("run after code", &format!("{}{tail}", "*a`".repeat(200)));
            timed("runs", &run.to_string().repeat(n));
            timed("alternating runs", &"*`_".repeat(n / 6).repeat(2));
        }
        // Through `parse`, as the update window calls it.
        let start = std::time::Instant::now();
        let blocks = parse(&"[*".repeat(n / 2));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn rescans_of_a_long_run_are_charged_to_the_budget() {
        // 200 openers, each scanning on to the same long run of backticks.
        // Counting the run each time costs 200 × its length: without charging
        // it the budget would be left almost whole; charged, it runs out
        // after a few dozen openers and the rest stay as written.
        let line = format!("{}{}", "_a ".repeat(200), "`".repeat(30_000));
        let chars: Vec<char> = line.chars().collect();
        let mut work = Work::for_line(&chars);
        let before = work.0;
        let mut out = Vec::new();
        spans_of(&chars, Style::default(), None, &mut out, &mut work);
        assert_eq!(work.0, 0, "budget {before} was not used up");
        let shown: String = out
            .iter()
            .filter_map(|s| match s {
                Span::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, line);
        // The spend itself never wraps.
        let mut w = Work(3);
        w.spend(usize::MAX);
        assert_eq!(w.0, 0);
    }

    #[test]
    fn what_is_past_the_budget_stays_as_written() {
        // Plenty of unmatched openers, then a real link: still found while the
        // line is within budget...
        let few = format!("{}[t](https://a.b)", "*a ".repeat(20));
        let out = inline(&few);
        assert!(matches!(
            out.last(),
            Some(Span::Text { link: Some(u), .. }) if &**u == "https://a.b"
        ));
        // ...and text is never lost or reordered when the budget runs out.
        let many = format!("{}tail", "[".repeat(8_000));
        let out = timed("budget", &many);
        let shown: String = out
            .iter()
            .filter_map(|s| match s {
                Span::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(shown, many);
    }

    #[test]
    fn one_link_shares_one_url_across_its_spans() {
        let out = inline("[a **b** `c`](https://a.b/long/url)");
        let urls: Vec<&Arc<str>> = out
            .iter()
            .filter_map(|s| match s {
                Span::Text { link: Some(u), .. } => Some(u),
                _ => None,
            })
            .collect();
        assert!(urls.len() >= 3, "{urls:?}");
        assert!(urls.windows(2).all(|w| Arc::ptr_eq(w[0], w[1])));
    }
}
