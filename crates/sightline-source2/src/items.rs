//! CS2's item list, `scripts/items/items_game.txt` in `pak01_dir.vpk`, and
//! the agents (player models) and weapon models in it (research §19.5,
//! §19.6, §19.10).
//!
//! The file is KeyValues 1 text. The grammar follows Valve's own reader,
//! `KeyValues::ReadToken`, `LoadFromBuffer` and `RecursiveLoadFromBuffer`
//! (source-sdk-2013 `src/tier1/KeyValues.cpp`, research §19.6):
//!
//! - Whitespace and `//` comments (to the end of the line) are skipped.
//!   There are no block comments.
//! - A token in double quotes runs to the next `"`, newlines included.
//!   Escape sequences are off by default, so `\` is an ordinary character.
//! - `{` and `}` are tokens of their own.
//! - Any other token runs until `"`, `{`, `}`, whitespace or NUL.
//! - A key is followed by a value or a `{` block. Repeated keys are all
//!   kept, in order, so two `"items"` sections are both read.
//! - An unquoted token with `[` then `]` is a conditional such as
//!   `[$WIN32]`. Valve evaluates it; Sightline skips it and keeps the
//!   entry. items_game has none (research §19.6).
//! - `#base` and `#include` load other files; Sightline refuses them as
//!   unsupported. items_game has none.
//!
//! Values are kept as text: Valve's reader also types them as int, float or
//! 64-bit hex, which only matters to callers asking for numbers.

use std::collections::BTreeMap;

use crate::Error;

/// One key and its value.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub key: String,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Block(Vec<Node>),
}

impl Node {
    /// The text value, if this isn't a block.
    pub fn text(&self) -> Option<&str> {
        match &self.value {
            Value::Text(t) => Some(t),
            Value::Block(_) => None,
        }
    }

    /// The children, empty if this is a text value.
    pub fn children(&self) -> &[Node] {
        match &self.value {
            Value::Block(c) => c,
            Value::Text(_) => &[],
        }
    }

    /// The first child with this key, ignoring ASCII case.
    pub fn child(&self, key: &str) -> Option<&Node> {
        self.children()
            .iter()
            .find(|n| n.key.eq_ignore_ascii_case(key))
    }

    /// The first child's text value with this key.
    pub fn child_text(&self, key: &str) -> Option<&str> {
        self.child(key).and_then(Node::text)
    }

    /// Every child with this key, in file order.
    pub fn children_named<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children()
            .iter()
            .filter(move |n| n.key.eq_ignore_ascii_case(key))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token<'a> {
    Open,
    Close,
    Text { text: &'a str, conditional: bool },
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        // A UTF-8 byte order mark isn't part of the first key.
        let pos = if src.starts_with('\u{feff}') { 3 } else { 0 };
        Lexer { src, pos }
    }

    fn line(&self) -> usize {
        self.src[..self.pos].bytes().filter(|&b| b == b'\n').count() + 1
    }

    fn error(&self, msg: &str) -> Error {
        Error::format(format!("item list line {}: {msg}", self.line()))
    }

    /// The next token, or `None` at the end of the text.
    fn next(&mut self) -> Result<Option<Token<'a>>, Error> {
        let bytes = self.src.as_bytes();
        loop {
            while self.pos < bytes.len() && bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            if bytes[self.pos..].starts_with(b"//") {
                while self.pos < bytes.len() && bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
        let Some(&c) = bytes.get(self.pos) else {
            return Ok(None);
        };
        match c {
            0 => Ok(None),
            b'{' => {
                self.pos += 1;
                Ok(Some(Token::Open))
            }
            b'}' => {
                self.pos += 1;
                Ok(Some(Token::Close))
            }
            b'"' => {
                let start = self.pos + 1;
                let Some(len) = bytes[start..].iter().position(|&b| b == b'"') else {
                    return Err(self.error("a quoted string isn't closed"));
                };
                self.pos = start + len + 1;
                Ok(Some(Token::Text {
                    text: &self.src[start..start + len],
                    conditional: false,
                }))
            }
            _ => {
                let start = self.pos;
                let mut open = false;
                let mut conditional = false;
                while let Some(&b) = bytes.get(self.pos) {
                    if b == 0 || b == b'"' || b == b'{' || b == b'}' || b.is_ascii_whitespace() {
                        break;
                    }
                    open |= b == b'[';
                    conditional |= open && b == b']';
                    self.pos += 1;
                }
                Ok(Some(Token::Text {
                    text: &self.src[start..self.pos],
                    conditional,
                }))
            }
        }
    }

    /// The next token, skipping one conditional in front of it.
    fn next_skipping_conditional(&mut self) -> Result<Option<Token<'a>>, Error> {
        match self.next()? {
            Some(Token::Text {
                conditional: true, ..
            }) => self.next(),
            t => Ok(t),
        }
    }

    /// Steps past a conditional right after a text value, if there is one.
    fn skip_trailing_conditional(&mut self) -> Result<(), Error> {
        let before = self.pos;
        if !matches!(
            self.next()?,
            Some(Token::Text {
                conditional: true,
                ..
            })
        ) {
            self.pos = before;
        }
        Ok(())
    }

    /// A block's entries, after its `{`, up to and including its `}`.
    fn block(&mut self, depth: usize) -> Result<Vec<Node>, Error> {
        if depth > MAX_DEPTH {
            return Err(self.error("blocks nested too deep"));
        }
        let mut nodes = Vec::new();
        loop {
            let key = match self.next()? {
                Some(Token::Close) => return Ok(nodes),
                Some(Token::Text { text, .. }) if !text.is_empty() => text,
                Some(Token::Text { .. }) => return Err(self.error("an empty key")),
                Some(Token::Open) => return Err(self.error("a `{` where a key should be")),
                None => return Err(self.error("the file ends inside a block")),
            };
            let value = match self.next_skipping_conditional()? {
                Some(Token::Open) => Value::Block(self.block(depth + 1)?),
                Some(Token::Text { text, .. }) => {
                    self.skip_trailing_conditional()?;
                    Value::Text(text.to_owned())
                }
                Some(Token::Close) => return Err(self.error("a `}` where a value should be")),
                None => return Err(self.error("the file ends after a key")),
            };
            nodes.push(Node {
                key: key.to_owned(),
                value,
            });
        }
    }
}

/// Deeper than any item list nests; stops a bad file overflowing the stack.
const MAX_DEPTH: usize = 64;

/// Reads KeyValues 1 text: the top-level keys, each with its block.
pub fn parse(text: &str) -> Result<Vec<Node>, Error> {
    let mut lexer = Lexer::new(text);
    let mut roots = Vec::new();
    loop {
        let key = match lexer.next()? {
            None => return Ok(roots),
            Some(Token::Text { text: "", .. }) => return Ok(roots),
            Some(Token::Text { text, .. }) => text,
            Some(_) => return Err(lexer.error("a brace where a top-level key should be")),
        };
        if key.eq_ignore_ascii_case("#base") || key.eq_ignore_ascii_case("#include") {
            return Err(Error::unsupported(format!(
                "`{key}` in an item list (it loads another file)"
            )));
        }
        match lexer.next_skipping_conditional()? {
            Some(Token::Open) => roots.push(Node {
                key: key.to_owned(),
                value: Value::Block(lexer.block(1)?),
            }),
            _ => return Err(lexer.error("a top-level key without a `{` block")),
        }
    }
}

/// Which side an agent is for, from its `used_by_classes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    Terrorist,
    CounterTerrorist,
}

/// An item that is an agent: it names a player model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// The item's definition index, the number the demo stores
    /// (`m_nPawnCharacterDefIndex`, research §19.5).
    pub index: u16,
    /// The item's `name`, e.g. `customplayer_t_map_based`.
    pub name: String,
    /// `model_player`, e.g. `agents/models/tm_phoenix/tm_phoenix.vmdl`.
    pub model: String,
    pub side: Option<Side>,
}

impl Agent {
    /// The compiled model's file name in the VPK (`.vmdl` → `.vmdl_c`).
    pub fn compiled_model(&self) -> String {
        format!("{}_c", self.model)
    }
}

/// The prefab every agent's chain reaches (`customplayer`, directly or
/// through `customplayertradable`).
pub const AGENT_PREFAB: &str = "customplayer";

/// Prefabs by name, from every `prefabs` section.
struct Prefabs<'a> {
    nodes: BTreeMap<String, &'a Node>,
}

impl<'a> Prefabs<'a> {
    fn new(root: &'a Node) -> Self {
        let mut nodes = BTreeMap::new();
        for section in root.children_named("prefabs") {
            for prefab in section.children() {
                nodes
                    .entry(prefab.key.to_ascii_lowercase())
                    .or_insert(prefab);
            }
        }
        Prefabs { nodes }
    }

    fn get(&self, name: &str) -> Option<&'a Node> {
        self.nodes.get(&name.to_ascii_lowercase()).copied()
    }

    /// `key`'s text on `item`, else on its prefabs: each name of its
    /// `prefab` value in order, depth first, as an item's own keys win over
    /// what it inherits.
    fn inherited(&self, item: &'a Node, key: &str) -> Option<&'a str> {
        let mut todo: Vec<&'a Node> = vec![item];
        let mut seen = 0;
        while let Some(node) = todo.pop() {
            if let Some(v) = node.child_text(key) {
                return Some(v);
            }
            seen += 1;
            if seen > MAX_PREFABS {
                return None;
            }
            let names = node.child_text("prefab").unwrap_or_default();
            todo.extend(names.split_whitespace().rev().filter_map(|n| self.get(n)));
        }
        None
    }

    /// Whether a `prefab` value (space-separated names) leads to `target`.
    fn reaches(&self, prefab: Option<&str>, target: &str) -> bool {
        let mut todo: Vec<&str> = prefab.unwrap_or_default().split_whitespace().collect();
        let mut seen = 0;
        while let Some(name) = todo.pop() {
            if name.eq_ignore_ascii_case(target) {
                return true;
            }
            // A loop or a very long chain stops here.
            seen += 1;
            if seen > MAX_PREFABS {
                return false;
            }
            if let Some(up) = self.get(name).and_then(|p| p.child_text("prefab")) {
                todo.extend(up.split_whitespace());
            }
        }
        false
    }
}

/// More prefabs than any agent's chain visits.
const MAX_PREFABS: usize = 64;

/// The two agents the game gives players who haven't chosen one
/// (research §19.1).
pub const DEFAULT_T: &str = "customplayer_t_map_based";
pub const DEFAULT_CT: &str = "customplayer_ct_map_based";

/// Every agent in the item list, by definition index.
#[derive(Clone, Debug, Default)]
pub struct Agents {
    pub by_index: BTreeMap<u16, Agent>,
}

impl Agents {
    /// Reads the agents from `items_game.txt`'s text: every entry of every
    /// `items` section whose prefab chain reaches [`AGENT_PREFAB`] and that
    /// has a `model_player`. Weapons, cases and other items also have a
    /// `model_player`, and item numbers are shared with stickers and other
    /// sections, so neither alone is enough (research §19.6).
    pub fn from_items_game(text: &str) -> Result<Self, Error> {
        Self::from_roots(&parse(text)?)
    }

    /// [`Agents::from_items_game`] on an already parsed list.
    pub fn from_roots(roots: &[Node]) -> Result<Self, Error> {
        let mut by_index = BTreeMap::new();
        for root in roots
            .iter()
            .filter(|r| r.key.eq_ignore_ascii_case("items_game"))
        {
            let prefabs = Prefabs::new(root);
            for section in root.children_named("items") {
                for item in section.children() {
                    let (Some(model), Ok(index)) =
                        (item.child_text("model_player"), item.key.parse::<u16>())
                    else {
                        continue;
                    };
                    if !prefabs.reaches(item.child_text("prefab"), AGENT_PREFAB) {
                        continue;
                    }
                    let classes = item.child("used_by_classes");
                    let has = |c: &str| classes.is_some_and(|n| n.child(c).is_some());
                    let side = match (has("terrorists"), has("counter-terrorists")) {
                        (true, false) => Some(Side::Terrorist),
                        (false, true) => Some(Side::CounterTerrorist),
                        _ => None,
                    };
                    // A repeated number keeps the first entry, as `FindKey` would.
                    by_index.entry(index).or_insert_with(|| Agent {
                        index,
                        name: item.child_text("name").unwrap_or_default().to_owned(),
                        model: model.to_owned(),
                        side,
                    });
                }
            }
        }
        if by_index.is_empty() {
            return Err(Error::format("the item list names no player models"));
        }
        Ok(Agents { by_index })
    }

    pub fn get(&self, index: u16) -> Option<&Agent> {
        self.by_index.get(&index)
    }

    /// The default agent for a side (research §19.1).
    pub fn default_for(&self, side: Side) -> Option<&Agent> {
        let name = match side {
            Side::Terrorist => DEFAULT_T,
            Side::CounterTerrorist => DEFAULT_CT,
        };
        self.by_index.values().find(|a| a.name == name)
    }
}

/// Every weapon's third-person model, by item name.
#[derive(Clone, Debug, Default)]
pub struct Weapons {
    /// `weapon_ak47` → `weapons/models/ak47/weapon_rif_ak47.vmdl`.
    pub by_name: BTreeMap<String, String>,
}

/// The default knives the game gives each side, whose models stand in for
/// every knife (research §19.10).
pub const KNIFE_T: &str = "weapon_knife_t";
pub const KNIFE_CT: &str = "weapon_knife";

impl Weapons {
    /// Reads the weapons from `items_game.txt`'s text.
    pub fn from_items_game(text: &str) -> Result<Self, Error> {
        Ok(Self::from_roots(&parse(text)?))
    }

    /// Every entry of every `items` section whose `name` starts with
    /// `weapon_`, with its `model_player`: the item's own, else its prefab
    /// chain's (guns inherit theirs from `weapon_<name>_prefab`, the default
    /// knives carry their own; research §19.10).
    pub fn from_roots(roots: &[Node]) -> Self {
        let mut by_name = BTreeMap::new();
        for root in roots
            .iter()
            .filter(|r| r.key.eq_ignore_ascii_case("items_game"))
        {
            let prefabs = Prefabs::new(root);
            for section in root.children_named("items") {
                for item in section.children() {
                    let Some(name) = item.child_text("name").filter(|n| n.starts_with("weapon_"))
                    else {
                        continue;
                    };
                    let Some(model) = prefabs
                        .inherited(item, "model_player")
                        .filter(|m| !m.is_empty())
                    else {
                        continue;
                    };
                    by_name
                        .entry(name.to_owned())
                        .or_insert_with(|| model.to_owned());
                }
            }
        }
        Weapons { by_name }
    }

    /// The model of item `name` (`weapon_ak47`).
    pub fn model(&self, name: &str) -> Option<&str> {
        self.by_name.get(name).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up item list in items_game's layout (not Valve's file).
    const LIST: &str = "\u{feff}\"items_game\"
{
\t// a comment, and a key with no quotes
\tgame_info { \"first_valid_item_slot\" \"0\" }
\t\"prefabs\"
\t{
\t\t\"customplayer\" { \"prefab\" \"wearable\" }
\t\t\"customplayertradable\" { \"prefab\" \"customplayer\" }
\t\t\"loop_a\" { \"prefab\" \"loop_b\" }
\t\t\"loop_b\" { \"prefab\" \"loop_a\" }
\t\t\"rifle\" { \"prefab\" \"primary\" \"model_player\" \"weapons/generic.vmdl\" }
\t\t\"weapon_ak47_prefab\" { \"prefab\" \"rifle\" \"model_player\" \"weapons/models/ak47/weapon_rif_ak47.vmdl\" }
\t\t\"weapon_famas_prefab\" { \"prefab\" \"rifle\" }
\t}
\t\"items\"
\t{
\t\t\"100\"
\t\t{
\t\t\t\"name\"\t\t\"customplayer_t_map_based\"
\t\t\t\"prefab\"\t\"customplayer\"
\t\t\t\"model_player\"\t\"agents/models/tm_one/tm_one.vmdl\"
\t\t\t\"used_by_classes\" { \"terrorists\" \"1\" }
\t\t}
\t\t\"7\" { \"name\" \"weapon_knife\" \"prefab\" \"melee\" \"model_player\" \"weapons/knife.vmdl\" }
\t\t\"9\" { \"name\" \"weapon_ak47\" \"prefab\" \"weapon_ak47_prefab\" }
\t\t\"10\" { \"name\" \"weapon_famas\" \"prefab\" \"weapon_famas_prefab\" }
\t\t\"11\" { \"name\" \"weapon_loop\" \"prefab\" \"loop_a\" }
\t\t\"8\" { \"name\" \"looped\" \"prefab\" \"loop_a\" \"model_player\" \"agents/models/l/l.vmdl\" }
\t}
\t\"stickers\"
\t{
\t\t\"200\" { \"name\" \"not_an_agent\" \"model_player\" \"agents/models/wrong/wrong.vmdl\" }
\t}
\t\"items\"
\t{
\t\t\"200\"
\t\t{
\t\t\t\"name\" \"customplayer_ct_map_based\"
\t\t\t\"prefab\" \"valve customplayertradable\"
\t\t\t\"model_player\" \"agents/models/ctm_two/ctm_two.vmdl\"
\t\t\t\"used_by_classes\"
\t\t\t{
\t\t\t\t\"counter-terrorists\" \"1\"
\t\t\t}
\t\t}
\t\t\"201\" { \"name\" \"no_side\" \"prefab\" \"customplayer\" \"model_player\" \"agents/models/x/x.vmdl\" }
\t\t\"100\" { \"name\" \"repeat\" \"prefab\" \"customplayer\" \"model_player\" \"agents/models/later/later.vmdl\" }
\t}
}
";

    #[test]
    fn reads_agents_from_every_items_section_only() {
        let agents = Agents::from_items_game(LIST).unwrap();
        let indices: Vec<u16> = agents.by_index.keys().copied().collect();
        assert_eq!(indices, [100, 200, 201]);
        let t = agents.get(100).unwrap();
        assert_eq!(t.name, "customplayer_t_map_based");
        assert_eq!(t.model, "agents/models/tm_one/tm_one.vmdl");
        assert_eq!(t.compiled_model(), "agents/models/tm_one/tm_one.vmdl_c");
        assert_eq!(t.side, Some(Side::Terrorist));
        // The sticker numbered 200 is ignored; the agent 200 is kept.
        let ct = agents.get(200).unwrap();
        assert_eq!(ct.model, "agents/models/ctm_two/ctm_two.vmdl");
        assert_eq!(ct.side, Some(Side::CounterTerrorist));
        assert_eq!(agents.get(201).unwrap().side, None);
        // A weapon with a `model_player`, and a prefab loop, aren't agents.
        assert!(agents.get(7).is_none());
        assert!(agents.get(8).is_none());
        assert_eq!(agents.default_for(Side::Terrorist).unwrap().index, 100);
        assert_eq!(
            agents.default_for(Side::CounterTerrorist).unwrap().index,
            200
        );
    }

    #[test]
    fn weapon_models_from_the_item_or_its_prefabs() {
        let w = Weapons::from_items_game(LIST).unwrap();
        // Own model (a knife), the nearest prefab's, and a grandparent's.
        assert_eq!(w.model(KNIFE_CT), Some("weapons/knife.vmdl"));
        assert_eq!(
            w.model("weapon_ak47"),
            Some("weapons/models/ak47/weapon_rif_ak47.vmdl")
        );
        assert_eq!(w.model("weapon_famas"), Some("weapons/generic.vmdl"));
        // A prefab loop with no model, and agents, aren't weapons.
        assert_eq!(w.model("weapon_loop"), None);
        assert_eq!(w.by_name.len(), 3);
    }

    #[test]
    fn tokens_follow_valves_reader() {
        // Unquoted tokens stop at braces and quotes; a quoted value keeps
        // backslashes and newlines; `//` inside quotes isn't a comment.
        let roots = parse("a{b\"c\"d{e f}g \"x\\y\nz\" h \"//not a comment\"}").unwrap();
        assert_eq!(roots.len(), 1);
        let a = &roots[0];
        assert_eq!(a.child_text("b"), Some("c"));
        assert_eq!(a.child("d").unwrap().child_text("e"), Some("f"));
        assert_eq!(a.child_text("g"), Some("x\\y\nz"));
        assert_eq!(a.child_text("H"), Some("//not a comment"));
    }

    #[test]
    fn duplicate_keys_are_all_kept() {
        let roots = parse("r { k 1 k 2 }").unwrap();
        let ks: Vec<_> = roots[0]
            .children_named("k")
            .filter_map(Node::text)
            .collect();
        assert_eq!(ks, ["1", "2"]);
        assert_eq!(roots[0].child_text("k"), Some("1"));
    }

    #[test]
    fn conditionals_are_skipped_and_the_entry_kept() {
        let roots = parse("r [$WIN32] { k v [$X360] j [$OSX] { } }").unwrap();
        assert_eq!(roots[0].child_text("k"), Some("v"));
        assert!(roots[0].child("j").unwrap().children().is_empty());
    }

    #[test]
    fn bad_files_are_errors_not_panics() {
        for bad in [
            "r {",
            "r { k",
            "r { k }",
            "r { \"unclosed",
            "r { { } }",
            "}",
            "r v",
            "r { \"\" v }",
        ] {
            assert!(matches!(parse(bad), Err(Error::Format(_))), "{bad:?}");
        }
        assert!(matches!(
            parse("#base \"other.txt\""),
            Err(Error::Unsupported(_))
        ));
        let deep = "r ".to_owned() + &"k {".repeat(100) + &"}".repeat(100);
        assert!(parse(&deep).is_err());
        assert!(Agents::from_items_game("items_game { items { } }").is_err());
        assert!(Agents::from_items_game("items_game { items { 1 { model_player m } } }").is_err());
        assert!(parse("").unwrap().is_empty());
    }
}
