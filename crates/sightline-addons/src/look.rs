//! What a renderer can be set to: its settings, its presets and the player's
//! own, and what the player picked (`docs/addons.md`, "Settings and
//! presets").
//!
//! All of it comes from files that Sightline didn't write, so all of it has
//! limits ([`limit`]). Two rules:
//!
//! - **The add-on's own files are right or the renderer can't be used.**
//!   Nothing in them is guessed or left out without a word.
//! - **Something wrong with one of the player's looks concerns that look
//!   only.** It is left out or waits, with the reason, and its file stays as
//!   it is. No other look ever takes its place without a word.
//!
//! This module only reads and checks. It starts nothing and writes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::install::{Addons, Installed};
use crate::read::{self, Cant, Stamp};
use crate::share::Where;
use crate::store::Kept;
use crate::text::{self, check_id, check_path, clean, must_be_clean};

/// The limits of the contract, in one place.
pub mod limit {
    /// `settings.json`, in bytes.
    pub const SETTINGS_FILE: u64 = 256 * 1024;
    pub const KINDS: usize = 8;
    pub const GROUPS: usize = 24;
    pub const QUALITIES: usize = 8;
    pub const IN_A_GROUP: usize = 40;
    pub const SETTINGS: usize = 300;
    pub const OPTIONS: usize = 60;
    /// An option's value and its label, in characters.
    pub const OPTION: usize = 40;
    pub const OPTION_LABEL: usize = 80;
    pub const LABEL: usize = 40;
    pub const ABOUT: usize = 200;
    pub const HELP: usize = 400;
    pub const UNIT: usize = 10;
    /// `min`, `max` and a preset's `order` lie within plus and minus this.
    pub const NUMBER: f64 = 1_000_000.0;
    /// One preset, in bytes.
    pub const PRESET_FILE: u64 = 64 * 1024;
    /// Presets of one kind that come with the add-on, and the player's own.
    pub const PRESETS: usize = 100;
    pub const OWN_PRESETS: usize = 200;
    /// A preset's id, in characters.
    pub const PRESET_ID: usize = 100;
    /// The file that belongs to a preset.
    pub const BESIDE: u64 = 1024 * 1024 * 1024;
    /// Entries of a folder that are looked at.
    pub const ENTRIES: usize = 10_000;
    /// The file with the choices, in bytes.
    pub const CHOICES_FILE: u64 = 256 * 1024;
}

/// How the id of every look the player has begins. An add-on's can't.
pub const MINE: &str = "my-";

/// Behind those that come with the add-on.
const OWN_ORDER: i64 = 1000;

/// `{group: {setting: value}}`.
pub type Values = BTreeMap<String, BTreeMap<String, Value>>;

fn get<'a>(v: &'a Values, group: &str, id: &str) -> Option<&'a Value> {
    v.get(group)?.get(id)
}

/// Whether two values mean the same (`1` and `1.0` do).
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        _ => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() < 1e-9,
            _ => a == b,
        },
    }
}

/// A name as it is compared with others: neither capitals nor spaces count.
pub fn name_key(name: &str) -> String {
    clean(name, usize::MAX).to_lowercase()
}

/// Something there are presets of. One of each kind makes a look.
#[derive(Clone, Debug, PartialEq)]
pub struct Kind {
    pub id: String,
    pub label: String,
    pub about: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: String,
    pub label: String,
    pub settings: Vec<Setting>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Bool,
    Int {
        min: f64,
        max: f64,
    },
    Number {
        min: f64,
        max: f64,
    },
    /// Value and label.
    Choice(Vec<(String, String)>),
    Colour,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub id: String,
    pub label: String,
    /// The kind whose presets set it. Without one no preset can.
    pub kind: Option<String>,
    pub what: Type,
    pub default: Value,
    pub unit: String,
    pub help: String,
}

/// A named set of values for how well it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    pub id: String,
    pub label: String,
    pub about: String,
    pub settings: Values,
    default: bool,
}

/// `settings.json`, checked.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub kinds: Vec<Kind>,
    pub groups: Vec<Group>,
    pub qualities: Vec<Quality>,
    /// Settings of a type this Sightline doesn't know, by group and id. They
    /// are neither shown nor sent.
    newer: BTreeSet<(String, String)>,
}

/// Text that may be left out, else like a label.
fn line(what: &str, text: &str, max: usize) -> Result<()> {
    if text.is_empty() {
        return Ok(());
    }
    must_be_clean(what, text, max)
}

fn within(n: f64) -> bool {
    n.is_finite() && n.abs() <= limit::NUMBER
}

impl Setting {
    /// `v` as it is sent, if this setting can have it. The same rule as the
    /// add-on's: limits included, `48.0` is a whole number, a bool never is.
    pub fn fit(&self, v: &Value) -> Option<Value> {
        let between = |min: f64, max: f64| v.as_f64().filter(|n| (min..=max).contains(n));
        match &self.what {
            Type::Bool => v.is_boolean().then(|| v.clone()),
            Type::Number { min, max } => between(*min, *max).map(|_| v.clone()),
            #[expect(
                clippy::cast_possible_truncation,
                reason = "whole and within a million"
            )]
            Type::Int { min, max } => between(*min, *max)
                .filter(|n| n.fract() == 0.0)
                .map(|n| json!(n as i64)),
            Type::Choice(options) => {
                let t = v.as_str()?;
                options.iter().any(|(o, _)| o == t).then(|| v.clone())
            }
            Type::Colour => {
                let part = |x: &Value| x.as_f64().is_some_and(|x| (0.0..=1.0).contains(&x));
                let a = v.as_array()?;
                (a.len() == 3 && a.iter().all(part)).then(|| v.clone())
            }
        }
    }

    /// Read one, of one of the [`TYPES`].
    fn read(doc: SettingDoc, group: &GroupHead) -> Result<Setting> {
        let id = doc.id;
        let limits = || -> Result<(f64, f64)> {
            let (Some(min), Some(max)) = (doc.min, doc.max) else {
                bail!("it needs min and max");
            };
            ensure!(
                within(min) && within(max) && min < max,
                "min has to be below max, both within a million"
            );
            Ok((min, max))
        };
        let what = || -> Result<Type> {
            Ok(match doc.kind_of_value.as_str() {
                "bool" => Type::Bool,
                "int" => {
                    let (min, max) = limits()?;
                    Type::Int { min, max }
                }
                "number" => {
                    let (min, max) = limits()?;
                    Type::Number { min, max }
                }
                "choice" => {
                    check_options(&doc.options)?;
                    Type::Choice(doc.options.clone())
                }
                "colour" => Type::Colour,
                _ => bail!("its type isn't known"),
            })
        };
        let here = || format!("the setting {}.{id}", group.id);
        let what = what().with_context(here)?;
        let mut s = Setting {
            label: doc.label,
            kind: doc.kind.or_else(|| group.kind.clone()),
            what,
            default: Value::Null,
            unit: doc.unit,
            help: doc.help,
            id: id.clone(),
        };
        let check = || -> Result<Value> {
            must_be_clean("its label", &s.label, limit::LABEL)?;
            // A space in front belongs to a unit.
            line(
                "its unit",
                s.unit.strip_prefix(' ').unwrap_or(&s.unit),
                limit::UNIT,
            )?;
            line("its help", &s.help, limit::HELP)?;
            let default = doc.default.context("it has no default")?;
            s.fit(&default).context("its default doesn't fit it")
        };
        s.default = check().with_context(here)?;
        Ok(s)
    }
}

fn check_options(options: &[(String, String)]) -> Result<()> {
    ensure!(
        (1..=limit::OPTIONS).contains(&options.len()),
        "it needs 1 to {} options",
        limit::OPTIONS
    );
    let mut seen = BTreeSet::new();
    for (value, label) in options {
        must_be_clean("an option", value, limit::OPTION)?;
        must_be_clean("an option's label", label, limit::OPTION_LABEL)?;
        ensure!(seen.insert(value), "the option {value} is there twice");
    }
    Ok(())
}

#[derive(Deserialize)]
struct SettingsDoc {
    #[serde(default)]
    kinds: Vec<KindDoc>,
    #[serde(default)]
    groups: Vec<GroupDoc>,
    #[serde(default)]
    qualities: Vec<QualityDoc>,
}

#[derive(Deserialize)]
struct KindDoc {
    id: String,
    label: String,
    #[serde(default)]
    about: String,
}

#[derive(Deserialize)]
struct GroupHead {
    id: String,
    label: String,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
struct GroupDoc {
    #[serde(flatten)]
    head: GroupHead,
    settings: Vec<SettingHead>,
}

/// Enough of a setting to know whether this Sightline can read the rest: a
/// new type may write its other fields in a way of its own.
#[derive(Deserialize)]
struct SettingHead {
    id: String,
    #[serde(rename = "type")]
    kind_of_value: String,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

const TYPES: [&str; 5] = ["bool", "int", "number", "choice", "colour"];

#[derive(Deserialize)]
struct SettingDoc {
    id: String,
    label: String,
    #[serde(rename = "type")]
    kind_of_value: String,
    #[serde(default)]
    kind: Option<String>,
    default: Option<Value>,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    options: Vec<(String, String)>,
    #[serde(default)]
    help: String,
}

#[derive(Deserialize)]
struct QualityDoc {
    id: String,
    label: String,
    #[serde(default)]
    about: String,
    #[serde(default)]
    default: bool,
    settings: Values,
}

/// JSON as an add-on's tools may write it, with a byte order mark or without.
pub(crate) fn json<T: for<'a> Deserialize<'a>>(bytes: &[u8]) -> Result<T> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    serde_json::from_slice(bytes).map_err(|e| anyhow!("{}", clean(&e.to_string(), 200)))
}

impl Settings {
    pub fn parse(bytes: &[u8]) -> Result<Settings> {
        ensure!(
            bytes.len() as u64 <= limit::SETTINGS_FILE,
            "settings.json is bigger than {}",
            read::size(limit::SETTINGS_FILE)
        );
        let doc: SettingsDoc = json(bytes).context("settings.json can't be read")?;
        ensure!(doc.kinds.len() <= limit::KINDS, "there are too many kinds");
        ensure!(
            doc.groups.len() <= limit::GROUPS,
            "there are too many groups"
        );
        ensure!(
            (1..=limit::QUALITIES).contains(&doc.qualities.len()),
            "there have to be 1 to {} qualities",
            limit::QUALITIES
        );
        let mut out = Settings {
            kinds: Vec::new(),
            groups: Vec::new(),
            qualities: Vec::new(),
            newer: BTreeSet::new(),
        };
        for k in doc.kinds {
            check_id("a kind", &k.id)?;
            must_be_clean("a kind's label", &k.label, limit::LABEL)?;
            line("what a kind is about", &k.about, limit::ABOUT)?;
            ensure!(
                out.kind(&k.id).is_none(),
                "the kind {} is there twice",
                k.id
            );
            let KindDoc { id, label, about } = k;
            out.kinds.push(Kind { id, label, about });
        }
        for g in doc.groups {
            out.add_group(g)?;
        }
        let all: usize = out.groups.iter().map(|g| g.settings.len()).sum();
        ensure!(
            all + out.newer.len() <= limit::SETTINGS,
            "there are more than {} settings",
            limit::SETTINGS
        );
        for q in doc.qualities {
            check_id("a quality", &q.id)?;
            must_be_clean("a quality's label", &q.label, limit::LABEL)?;
            line("what a quality is about", &q.about, limit::ABOUT)?;
            ensure!(
                out.quality(&q.id).is_none(),
                "the quality {} is there twice",
                q.id
            );
            ensure!(
                !(q.default && out.qualities.iter().any(|q| q.default)),
                "two qualities are the default"
            );
            if let Some((name, why)) = out.misfits(&q.settings, None).first() {
                bail!("the quality {}: {name} {}", q.id, why.words());
            }
            out.qualities.push(Quality {
                id: q.id,
                label: q.label,
                about: q.about,
                settings: q.settings,
                default: q.default,
            });
        }
        Ok(out)
    }

    fn add_group(&mut self, g: GroupDoc) -> Result<()> {
        let GroupDoc { head, settings } = g;
        check_id("a group", &head.id)?;
        must_be_clean("a group's label", &head.label, limit::LABEL)?;
        ensure!(
            !self.groups.iter().any(|x| x.id == head.id),
            "the group {} is there twice",
            head.id
        );
        ensure!(
            settings.len() <= limit::IN_A_GROUP,
            "the group {} has more than {} settings",
            head.id,
            limit::IN_A_GROUP
        );
        let mut group = Group {
            id: head.id.clone(),
            label: head.label.clone(),
            settings: Vec::new(),
        };
        let mut ids = BTreeSet::new();
        for s in settings {
            check_id("a setting", &s.id)?;
            ensure!(
                ids.insert(s.id.clone()),
                "the setting {}.{} is there twice",
                head.id,
                s.id
            );
            if !TYPES.contains(&s.kind_of_value.as_str()) {
                check_id("a type", &s.kind_of_value)?;
                self.newer.insert((head.id.clone(), s.id));
                continue;
            }
            let mut doc = serde_json::Map::from_iter(s.rest);
            doc.insert("id".into(), s.id.clone().into());
            doc.insert("type".into(), s.kind_of_value.into());
            let doc: SettingDoc = serde_json::from_value(doc.into())
                .map_err(|e| anyhow!("{}", clean(&e.to_string(), 200)))
                .with_context(|| format!("the setting {}.{}", head.id, s.id))?;
            let s = Setting::read(doc, &head)?;
            group.settings.push(s);
        }
        for s in &group.settings {
            if let Some(kind) = &s.kind {
                ensure!(
                    self.kind(kind).is_some(),
                    "{}.{} belongs to a kind that isn't there",
                    group.id,
                    s.id
                );
            }
        }
        self.groups.push(group);
        Ok(())
    }

    pub fn kind(&self, id: &str) -> Option<&Kind> {
        self.kinds.iter().find(|k| k.id == id)
    }

    pub fn quality(&self, id: &str) -> Option<&Quality> {
        self.qualities.iter().find(|q| q.id == id)
    }

    /// The one that counts until another is picked.
    pub fn default_quality(&self) -> &Quality {
        let marked = self.qualities.iter().find(|q| q.default);
        // `parse` takes no settings without one.
        marked.unwrap_or(&self.qualities[0])
    }

    pub fn setting(&self, group: &str, id: &str) -> Option<&Setting> {
        let g = self.groups.iter().find(|g| g.id == group)?;
        g.settings.iter().find(|s| s.id == id)
    }

    /// How many settings aren't shown because they need a newer Sightline.
    pub fn newer(&self) -> usize {
        self.newer.len()
    }

    fn owned(&self, kind: &str, group: &str, id: &str) -> bool {
        self.setting(group, id)
            .is_some_and(|s| s.kind.as_deref() == Some(kind))
    }

    /// The values that don't fit: of a preset of `kind`, or of a quality.
    fn misfits(&self, values: &Values, kind: Option<&str>) -> Vec<(String, Misfit)> {
        let mut out = Vec::new();
        for (g, values) in values {
            for (id, v) in values {
                if self.newer.contains(&(g.clone(), id.clone())) {
                    continue;
                }
                let why = match self.setting(g, id) {
                    None => Misfit::Gone,
                    Some(s) if kind.is_some_and(|k| s.kind.as_deref() != Some(k)) => {
                        Misfit::OtherKind
                    }
                    Some(s) if s.fit(v).is_none() => Misfit::Value,
                    Some(_) => continue,
                };
                out.push((clean(&format!("{g}.{id}"), 90), why));
            }
        }
        out
    }
}

/// Why a value doesn't fit any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misfit {
    /// There is no such setting.
    Gone,
    /// It is set by another kind of preset, or by none.
    OtherKind,
    /// It is outside its limits, or of another type.
    Value,
}

impl Misfit {
    pub fn words(self) -> &'static str {
        match self {
            Misfit::Gone => "isn't a setting",
            Misfit::OtherKind => "belongs to another kind",
            Misfit::Value => "has a value that doesn't fit",
        }
    }
}

/// One ready-made look of one of the renderer's kinds.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub id: String,
    pub kind: String,
    /// The player's: it can be renamed, saved over and removed.
    pub own: bool,
    /// As it is in the file; [`Preset::name`] is for the screen.
    pub label: String,
    pub about: String,
    pub by: String,
    pub order: i64,
    pub settings: Values,
    /// Presets of other kinds that go with it, `{kind: id}`: picking it picks
    /// them too.
    pub with: BTreeMap<String, String>,
    /// The id of the preset it was made for.
    pub made_for: Option<String>,
    /// The file beside it that belongs to it, and its size and time.
    pub file: Option<(String, Stamp)>,
    /// What only the add-on reads. Kept as it is.
    pub rest: BTreeMap<String, Value>,
    /// What in it no longer fits. An add-on is never given one with any.
    pub misfits: Vec<(String, Misfit)>,
}

#[derive(Deserialize)]
struct PresetDoc {
    label: String,
    settings: Values,
    #[serde(default)]
    about: String,
    #[serde(default)]
    by: String,
    #[serde(default = "hundred")]
    order: i64,
    #[serde(default)]
    with: BTreeMap<String, String>,
    #[serde(default)]
    made_for: String,
    #[serde(default)]
    file: Option<String>,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

fn hundred() -> i64 {
    100
}

/// The id a preset's file name gives it.
pub(crate) fn check_preset_id(id: &str) -> Result<()> {
    let letters = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
    ensure!(
        !id.is_empty() && id.len() <= limit::PRESET_ID && id.bytes().all(letters),
        "its file name isn't an id (a-z, 0-9, - and _)"
    );
    ensure!(
        id.as_bytes()[0].is_ascii_alphanumeric(),
        "its file name has to begin with a letter or digit"
    );
    check_path(&format!("{id}.json"))
}

/// The name of a file that belongs to a preset.
pub fn check_beside(name: &str) -> Result<()> {
    check_path(name)?;
    let low = name.to_ascii_lowercase();
    ensure!(
        !name.contains('/') && ![".json", ".new", ".part"].iter().any(|e| low.ends_with(e)),
        "its file {name:?} has a name it can't have"
    );
    Ok(())
}

impl Preset {
    /// Read the one in `dir\<id>.json`.
    fn read(settings: &Settings, kind: &str, dir: &Path, id: &str, own: bool) -> Result<Preset> {
        Preset::read_from(settings, kind, &dir.join(format!("{id}.json")), id, own)
    }

    /// Read one that isn't in its place yet. Its own file is beside it.
    pub(crate) fn read_from(
        settings: &Settings,
        kind: &str,
        from: &Path,
        id: &str,
        own: bool,
    ) -> Result<Preset> {
        check_preset_id(id)?;
        let bytes = read::small(from, limit::PRESET_FILE).map_err(|e| anyhow!("{}", e.why()))?;
        let dir = from.parent().context("no folder")?;
        let doc: PresetDoc = json(&bytes)?;
        ensure!(
            !clean(&doc.label, limit::LABEL).is_empty(),
            "it has no label"
        );
        #[expect(clippy::cast_precision_loss, reason = "only compared with a million")]
        let order = doc.order as f64;
        ensure!(within(order), "its order isn't within a million");
        ensure!(
            doc.with.len() <= limit::KINDS && !doc.with.contains_key(kind),
            "its \"with\" names too many, or its own kind"
        );
        let file = match doc.file {
            None => None,
            Some(name) => {
                check_beside(&name)?;
                let stamp = read::stamp(&dir.join(&name))
                    .map_err(|e| anyhow!("its file {name}: {}", e.why()))?;
                ensure!(
                    stamp.len <= limit::BESIDE,
                    "its file {name} is bigger than {}",
                    read::size(limit::BESIDE)
                );
                Some((name, stamp))
            }
        };
        Ok(Preset {
            id: id.to_owned(),
            kind: kind.to_owned(),
            own,
            misfits: settings.misfits(&doc.settings, Some(kind)),
            // One the player wrote by hand can be longer than a name may be.
            label: match own {
                true => clean(&doc.label, usize::MAX)
                    .chars()
                    .take(limit::LABEL)
                    .collect::<String>()
                    .trim_end()
                    .to_owned(),
                false => doc.label,
            },
            about: doc.about,
            by: doc.by,
            order: doc.order,
            settings: doc.settings,
            with: doc.with,
            made_for: Some(doc.made_for).filter(|m| !m.is_empty()),
            file,
            rest: doc.rest,
        })
    }

    /// What is asked of a preset that comes with the add-on, beyond what
    /// every one has to be.
    fn check_built_in(&self) -> Result<()> {
        ensure!(
            !self.id.starts_with(MINE),
            "{MINE} is how the player's own begin"
        );
        must_be_clean("its label", &self.label, limit::LABEL)?;
        line("what it is about", &self.about, limit::ABOUT)?;
        line("who it is by", &self.by, limit::LABEL)?;
        if let Some((name, why)) = self.misfits.first() {
            bail!("{name} {}", why.words());
        }
        Ok(())
    }

    /// Its name for the screen.
    pub fn name(&self) -> String {
        clean(&self.label, limit::LABEL)
    }

    /// Who made it, if not the player.
    pub fn maker(&self) -> Option<String> {
        let by = clean(&self.by, limit::LABEL);
        let you = self.own && matches!(by.as_str(), "you" | "Sightline");
        (!by.is_empty() && !you).then_some(by)
    }
}

/// One of the player's own that isn't in the row, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unusable {
    pub kind: String,
    /// The file, without `.json`.
    pub id: String,
    pub why: String,
}

/// Everything there is to pick from.
#[derive(Clone, Debug, PartialEq)]
pub struct Looks {
    pub settings: Settings,
    /// In the order they are shown.
    pub presets: Vec<Preset>,
    pub unusable: Vec<Unusable>,
}

/// The ids in `dir`, by name. `.json.new` and other files aren't presets.
fn ids(dir: &Path) -> Result<Vec<String>, Cant> {
    let (files, more) = match read::entries(dir, limit::ENTRIES) {
        Err(Cant::Missing) => return Ok(Vec::new()),
        other => other?,
    };
    if more {
        return Err(Cant::Bad("it has too many files in it".into()));
    }
    let id = |(name, m): (String, std::fs::Metadata)| {
        let (id, end) = name.rsplit_once('.')?;
        (m.is_file() && end.eq_ignore_ascii_case("json")).then(|| id.to_owned())
    };
    Ok(files.into_iter().filter_map(id).collect())
}

impl Looks {
    /// Read those of an installed renderer.
    pub fn of(a: &Addons, i: &Installed) -> Result<Looks> {
        let r = i.manifest.renderer.as_ref();
        let r = r.with_context(|| format!("{} doesn't render", i.manifest.name))?;
        let own = a.own_presets(&i.key)?;
        let built_in = r.presets.as_ref().map(|p| i.dir.join(p));
        let looks = Looks::read(&i.dir.join(&r.settings), built_in.as_deref(), Some(&own))?;
        for action in &r.actions {
            if let Some(makes) = &action.makes {
                ensure!(
                    looks.settings.kind(&makes.preset).is_some(),
                    "the action {} makes presets of a kind that isn't there",
                    action.id
                );
            }
        }
        Ok(looks)
    }

    /// Read `settings`, the presets that come with the add-on (`built_in`)
    /// and the player's (`own`), both `<folder>\<kind>\<id>.json`. An error
    /// means that the renderer can't be used, and is the end of "its
    /// settings can't be read:".
    pub fn read(settings: &Path, built_in: Option<&Path>, own: Option<&Path>) -> Result<Looks> {
        let bytes = read::small(settings, limit::SETTINGS_FILE)
            .map_err(|e| anyhow!("settings.json: {}", e.why()))?;
        let settings = Settings::parse(&bytes)?;
        let mut presets = Vec::new();
        if let Some(dir) = built_in {
            for k in &settings.kinds {
                read_built_in(&settings, &k.id, dir, &mut presets)?;
            }
        }
        for k in &settings.kinds {
            ensure!(
                presets.iter().any(|p| p.kind == k.id),
                "there is no preset for {}",
                k.id
            );
        }
        for p in &presets {
            for (kind, id) in &p.with {
                ensure!(
                    presets.iter().any(|q| q.kind == *kind && q.id == *id),
                    "the preset {} goes with {}, which isn't there",
                    p.id,
                    clean(id, limit::PRESET_ID)
                );
            }
        }
        let mut out = Looks {
            settings,
            presets,
            unusable: Vec::new(),
        };
        if let Some(dir) = own {
            out.read_own(dir);
        }
        out.presets
            .sort_by(|a, b| (a.order, &a.id).cmp(&(b.order, &b.id)));
        Ok(out)
    }

    fn read_own(&mut self, dir: &Path) {
        let kinds: Vec<_> = self.settings.kinds.iter().map(|k| k.id.clone()).collect();
        let not = |id: &str, kind: &str, why: String| Unusable {
            kind: kind.to_owned(),
            id: clean(id, limit::PRESET_ID),
            why,
        };
        for kind in kinds {
            let found = match read::below(dir, &kind) {
                Ok(dir) => ids(&dir).map(|ids| (dir, ids)),
                Err(Cant::Missing) => continue,
                Err(e) => Err(e),
            };
            let (dir, ids) = match found {
                Ok(f) => f,
                Err(e) => {
                    self.unusable.push(not("", &kind, e.why().to_owned()));
                    continue;
                }
            };
            let mut files = BTreeSet::new();
            for (n, id) in ids.iter().enumerate() {
                if n >= limit::OWN_PRESETS {
                    self.unusable.push(not(id, &kind, TOO_MANY.to_owned()));
                    continue;
                }
                let read = Preset::read(&self.settings, &kind, &dir, id, true).and_then(|p| {
                    let taken = self.presets.iter().any(|q| q.id == p.id);
                    ensure!(!taken, "another one has the same id");
                    if let Some((f, _)) = &p.file {
                        ensure!(
                            files.insert(f.to_ascii_lowercase()),
                            "its file {f} belongs to another one"
                        );
                    }
                    Ok(p)
                });
                match read {
                    Ok(p) => self.presets.push(p),
                    Err(e) => self.unusable.push(not(id, &kind, format!("{e:#}"))),
                }
            }
        }
    }

    pub fn of_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Preset> {
        self.presets.iter().filter(move |p| p.kind == kind)
    }

    pub(crate) fn preset(&self, kind: &str, id: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.kind == kind && p.id == id)
    }

    /// Whether a look is on this PC, whether or not it can be used now.
    pub fn is_here(&self, kind: &str, id: &str) -> bool {
        self.preset(kind, id).is_some()
            || self.unusable.iter().any(|u| u.kind == kind && u.id == id)
    }

    /// The one of a kind that has this name: the player's own, else the
    /// add-on's.
    pub fn named(&self, kind: &str, name: &str) -> Option<&Preset> {
        let name = name_key(name);
        let mut all = self.presets.iter();
        let mut same: Vec<_> = all
            .by_ref()
            .filter(|p| p.kind == kind && name_key(&p.label) == name)
            .collect();
        same.sort_by_key(|p| !p.own);
        same.first().copied()
    }

    /// What was made for one of the player's and goes when it goes: no other
    /// look of theirs uses it.
    pub fn only_with(&self, p: &Preset) -> Vec<&Preset> {
        let used = |q: &Preset| {
            let mut others = self.presets.iter().filter(|r| r.own && r.id != p.id);
            others.any(|r| r.with.get(&q.kind) == Some(&q.id))
        };
        let own = self.presets.iter().filter(|q| q.own && q.kind != p.kind);
        own.filter(|q| q.made_for.as_ref() == Some(&p.id) && !used(q))
            .collect()
    }

    /// What a preset of the player's holds that is made from what is on the
    /// screen: the values that differ from the defaults, without any that no
    /// longer fit, and what only the add-on reads. It has no name yet, and
    /// not the file of the one it is made from.
    pub(crate) fn mine(&self, choice: &Choice, base: &Preset) -> serde_json::Map<String, Value> {
        let mut settings = Values::new();
        let mut put = |g: &str, id: &str, v: Value| {
            let group = settings.entry(g.to_owned()).or_default();
            group.insert(id.to_owned(), v);
        };
        for g in &self.settings.groups {
            let owned = g
                .settings
                .iter()
                .filter(|s| s.kind.as_ref() == Some(&base.kind));
            for s in owned {
                // Not the quality's, which counts for every look.
                let v = get(&choice.changed, &g.id, &s.id)
                    .or_else(|| get(&base.settings, &g.id, &s.id))
                    .and_then(|v| s.fit(v));
                if let Some(v) = v.filter(|v| !same(v, &s.default)) {
                    put(&g.id, &s.id, v);
                }
            }
        }
        for (g, id) in &self.settings.newer {
            if let Some(v) = get(&base.settings, g, id) {
                put(g, id, v.clone());
            }
        }
        let mut doc: serde_json::Map<_, _> = base.rest.clone().into_iter().collect();
        doc.insert("settings".into(), json!(settings));
        doc.insert("order".into(), json!(OWN_ORDER));
        if !base.with.is_empty() {
            doc.insert("with".into(), json!(base.with));
        }
        doc
    }

    /// The kinds for which `preset` names one that isn't there.
    pub fn lacks(&self, preset: &Preset) -> Vec<&Kind> {
        let gone = |k: &&Kind| {
            let id = preset.with.get(&k.id);
            id.is_some_and(|id| self.preset(&k.id, id).is_none())
        };
        self.settings.kinds.iter().filter(gone).collect()
    }

    /// The presets of a kind to choose from. When an update brings one with
    /// the name of the player's own, theirs stands in for it: two that say
    /// the same can't be told apart. A picked one is always there.
    pub fn row<'a>(&'a self, choice: &Choice, kind: &'a str) -> Vec<&'a Preset> {
        let picked = choice.look.get(kind).map(|p| p.id.as_str());
        let own = self.of_kind(kind).filter(|p| p.own);
        let own: BTreeSet<_> = own.map(|p| name_key(&p.label)).collect();
        self.of_kind(kind)
            .filter(|p| {
                p.own || picked == Some(p.id.as_str()) || !own.contains(&name_key(&p.label))
            })
            .collect()
    }
}

/// Why one more than [`limit::OWN_PRESETS`] isn't in the row.
pub const TOO_MANY: &str = "there are too many looks";

fn read_built_in(s: &Settings, kind: &str, dir: &Path, out: &mut Vec<Preset>) -> Result<()> {
    let dir = match read::below(dir, kind) {
        // Then the kind has no presets, and that is said later.
        Err(Cant::Missing) => return Ok(()),
        other => other.map_err(|e| anyhow!("the presets for {kind}: {}", e.why()))?,
    };
    let ids = ids(&dir).map_err(|e| anyhow!("the presets for {kind}: {}", e.why()))?;
    ensure!(
        ids.len() <= limit::PRESETS,
        "there are more than {} presets for {kind}",
        limit::PRESETS
    );
    let mut files = BTreeSet::new();
    for id in ids {
        let p = Preset::read(s, kind, &dir, &id, false)
            .and_then(|p| p.check_built_in().map(|()| p))
            .and_then(|p| {
                let file = p.file.as_ref().map(|(f, _)| f.to_ascii_lowercase());
                ensure!(
                    file.is_none_or(|f| files.insert(f)),
                    "its file belongs to another one"
                );
                ensure!(
                    !out.iter().any(|q: &Preset| q.id == p.id),
                    "another one has the same id"
                );
                Ok(p)
            })
            .with_context(|| format!("the preset {kind}/{}", clean(&id, limit::PRESET_ID)))?;
        out.push(p);
    }
    Ok(())
}

/// Something picked: its id, and its name for when it is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Picked {
    pub id: String,
    pub label: String,
}

impl Picked {
    fn of(p: &Preset) -> Picked {
        Picked {
            id: p.id.clone(),
            label: p.name(),
        }
    }
}

/// Frames per second to choose from.
pub const FPS: [u32; 7] = [24, 25, 30, 48, 50, 60, 120];
/// Every frame can take seconds or more, so a project set to 300 for CS2
/// doesn't mean 300 here.
pub const PROJECT_FPS: u32 = 60;

/// What the player picked for one renderer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    /// One preset of each kind that was ever picked, `{kind: …}`.
    pub look: BTreeMap<String, Picked>,
    /// What was picked before another preset brought its own ([`Preset::with`]).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub before: BTreeMap<String, Picked>,
    pub quality: Option<Picked>,
    /// One of [`FPS`]; `None` follows the project.
    pub fps: Option<u32>,
    /// What the player changed on top of the presets and the quality.
    pub changed: Values,
    /// The name of its render folder, so an update with another label goes on
    /// in the same one.
    pub folder: Option<String>,
    /// Where it is drawn, if another add-on shares its renders out.
    #[serde(skip_serializing_if = "Where::is_here")]
    pub on: Where,
}

impl Choice {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "between 1 and 60"
    )]
    pub fn fps(&self, project: f64) -> u32 {
        let most = f64::from(PROJECT_FPS);
        // Not a number becomes 1.
        self.fps
            .unwrap_or(project.round().max(1.0).min(most) as u32)
    }
}

/// What stands for a kind right now.
#[derive(Clone, Debug, PartialEq)]
pub enum Look<'a> {
    Here(&'a Preset),
    /// Picked, and now gone or not usable. Nothing takes its place.
    Not(Wait),
}

/// Why a render has to wait for the player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wait {
    /// A look that was picked isn't on this PC (any more).
    NotHere { kind: String, label: String },
    /// Its file is there but can't be used.
    Unusable {
        kind: String,
        label: String,
        why: String,
    },
    /// Settings in it no longer fit.
    Misfits {
        kind: String,
        id: String,
        label: String,
        count: usize,
    },
    /// The quality that was picked is gone.
    Quality { label: String },
}

impl Wait {
    pub fn words(&self) -> String {
        match self {
            Wait::NotHere { label, .. } | Wait::Quality { label } => {
                format!("{label} isn't here. Pick another one.")
            }
            Wait::Unusable { label, why, .. } => format!("{label} can't be used: {why}."),
            Wait::Misfits {
                label, count: 1, ..
            } => format!("1 setting in {label} no longer fits."),
            Wait::Misfits { label, count, .. } => {
                format!("{count} settings in {label} no longer fit.")
            }
        }
    }
}

/// What goes into a request.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub look: BTreeMap<String, String>,
    pub quality: String,
    pub settings: Values,
}

impl Looks {
    /// The picked preset of a kind, or the add-on's first one if none was ever
    /// picked.
    pub fn look<'a>(&'a self, choice: &Choice, kind: &str) -> Look<'a> {
        let Some(p) = choice.look.get(kind) else {
            let mut all = self.presets.iter();
            let first = all.find(|p| p.kind == kind && !p.own);
            return first.map_or_else(
                || {
                    Look::Not(Wait::NotHere {
                        kind: kind.to_owned(),
                        label: clean(kind, limit::LABEL),
                    })
                },
                Look::Here,
            );
        };
        if let Some(p) = self.preset(kind, &p.id) {
            return Look::Here(p);
        }
        let label = match clean(&p.label, limit::LABEL) {
            l if l.is_empty() => clean(&p.id, limit::LABEL),
            l => l,
        };
        let kind = kind.to_owned();
        let bad = self
            .unusable
            .iter()
            .find(|u| u.kind == kind && u.id == p.id);
        Look::Not(match bad {
            Some(u) => Wait::Unusable {
                kind,
                label,
                why: u.why.clone(),
            },
            None => Wait::NotHere { kind, label },
        })
    }

    fn here(&self, choice: &Choice, kind: &str) -> Option<&Preset> {
        match self.look(choice, kind) {
            Look::Here(p) => Some(p),
            Look::Not(_) => None,
        }
    }

    /// The quality that counts, or `None` if the picked one is gone.
    pub fn quality(&self, choice: &Choice) -> Option<&Quality> {
        match &choice.quality {
            None => Some(self.settings.default_quality()),
            Some(q) => self.settings.quality(&q.id),
        }
    }

    /// Pick a preset, and those that go with it. They replace the changes
    /// made to their kinds' settings and leave the rest. What the last one
    /// brought goes again, unless the player changed or replaced it since.
    pub fn pick(&self, choice: &mut Choice, preset: &Preset) {
        let brought = self.here(choice, &preset.kind).map(|p| p.with.clone());
        for (kind, id) in brought.unwrap_or_default() {
            let worn = choice.look.get(&kind).is_some_and(|p| p.id == id);
            if !worn || self.changes(choice, &kind) > 0 {
                continue;
            }
            if let Some(b) = choice.before.remove(&kind)
                && self.preset(&kind, &b.id).is_some()
            {
                choice.look.insert(kind, b);
            }
        }
        for (kind, id) in &preset.with {
            let Some(p) = self.preset(kind, id).filter(|_| *kind != preset.kind) else {
                continue;
            };
            if let Some(now) = self.here(choice, kind).filter(|now| now.id != *id) {
                choice.before.insert(kind.clone(), Picked::of(now));
            }
            choice.look.insert(kind.clone(), Picked::of(p));
            self.forget(choice, kind);
        }
        choice.look.insert(preset.kind.clone(), Picked::of(preset));
        self.forget(choice, &preset.kind);
    }

    /// `preset` was just saved from what is on the screen, so it stands for
    /// its kind now. The other kinds stay as the player has them.
    pub fn saved(&self, choice: &mut Choice, preset: &Preset) {
        choice.look.insert(preset.kind.clone(), Picked::of(preset));
        self.forget(choice, &preset.kind);
    }

    /// The player removed `gone`. It stays picked, so nothing takes its place
    /// without a word, but for what it brought and took along with it the
    /// player's own pick comes back.
    pub fn removed(&self, choice: &mut Choice, gone: &Preset) {
        for (kind, id) in &gone.with {
            let worn = choice.look.get(kind).is_some_and(|p| p.id == *id);
            if worn
                && !self.is_here(kind, id)
                && let Some(b) = choice.before.remove(kind)
                && self.preset(kind, &b.id).is_some()
            {
                choice.look.insert(kind.clone(), b);
            }
        }
    }

    /// Pick a quality. It replaces the changes to what any quality sets.
    pub fn pick_quality(&self, choice: &mut Choice, quality: &Quality) {
        let label = quality.label.clone();
        let id = quality.id.clone();
        choice.quality = Some(Picked { id, label });
        let all = &self.settings.qualities;
        keep(&mut choice.changed, |g, id, _| {
            !all.iter().any(|q| get(&q.settings, g, id).is_some())
        });
    }

    /// Undo the changes to a kind's settings.
    pub fn forget(&self, choice: &mut Choice, kind: &str) {
        keep(&mut choice.changed, |g, id, _| {
            !self.settings.owned(kind, g, id)
        });
    }

    /// How many settings of a kind differ from its preset by the player's
    /// hand.
    pub fn changes(&self, choice: &Choice, kind: &str) -> usize {
        let all = choice.changed.iter();
        all.flat_map(|(g, v)| v.keys().map(move |id| (g, id)))
            .filter(|(g, id)| self.settings.owned(kind, g, id))
            .count()
    }

    /// A setting's value before any change by the player.
    pub fn base<'a>(&'a self, choice: &Choice, group: &str, s: &'a Setting) -> &'a Value {
        let quality = self.quality(choice);
        let preset = || self.here(choice, s.kind.as_deref()?);
        // One that doesn't fit is never shown as if it counted.
        let fits = |v: &&Value| s.fit(v).is_some();
        quality
            .and_then(|q| get(&q.settings, group, &s.id))
            .or_else(|| get(&preset()?.settings, group, &s.id).filter(fits))
            .unwrap_or(&s.default)
    }

    /// The value a render would use.
    pub fn value<'a>(&'a self, choice: &'a Choice, group: &str, s: &'a Setting) -> &'a Value {
        get(&choice.changed, group, &s.id).unwrap_or_else(|| self.base(choice, group, s))
    }

    /// Change a setting. The value it has anyway forgets the change; one that
    /// doesn't fit changes nothing.
    pub fn set(&self, choice: &mut Choice, group: &str, s: &Setting, value: &Value) {
        let Some(value) = s.fit(value) else { return };
        let back = same(self.base(choice, group, s), &value);
        let g = choice.changed.entry(group.to_owned()).or_default();
        if back {
            g.remove(&s.id);
        } else {
            g.insert(s.id.clone(), value);
        }
        if g.is_empty() {
            choice.changed.remove(group);
        }
    }

    /// Make a saved choice fit what is there now, and say how many things
    /// were dropped: changes that no longer fit, and picks for a kind that is
    /// gone. A look that is gone stays picked, so [`Looks::look`] can say so.
    /// But if another look brought it, and was saved over with another one
    /// since, that one follows.
    pub fn fit(&self, choice: &mut Choice) -> usize {
        let mut dropped = 0;
        choice.look.retain(|kind, _| {
            let stays = self.settings.kind(kind).is_some();
            dropped += usize::from(!stays);
            stays
        });
        choice
            .before
            .retain(|kind, _| choice.look.contains_key(kind));
        let brings: Vec<_> = (choice.look.keys())
            .filter_map(|kind| self.here(choice, kind))
            .flat_map(|p| &p.with)
            .filter_map(|(kind, id)| self.preset(kind, id))
            .filter(|p| choice.before.contains_key(&p.kind))
            .filter(|p| {
                let worn = choice.look.get(&p.kind);
                worn.is_some_and(|w| !self.is_here(&p.kind, &w.id))
            })
            .map(|p| (p.kind.clone(), Picked::of(p)))
            .collect();
        choice.look.extend(brings);
        // By the names they have now, for the day one of them is gone.
        for (kind, picked) in choice.look.iter_mut().chain(&mut choice.before) {
            if let Some(p) = self.preset(kind, &picked.id) {
                picked.label = Picked::of(p).label;
            }
        }
        keep(&mut choice.changed, |g, id, v| {
            let new = self.settings.setting(g, id).and_then(|s| s.fit(v));
            dropped += usize::from(new.is_none());
            let stays = new.is_some();
            if let Some(new) = new {
                *v = new;
            }
            stays
        });
        choice.fps = choice.fps.filter(|f| FPS.contains(f));
        dropped
    }

    /// The first reason why a render has to wait for the player to pick.
    pub fn wait(&self, choice: &Choice) -> Option<Wait> {
        for k in &self.settings.kinds {
            match self.look(choice, &k.id) {
                Look::Here(p) if p.misfits.is_empty() => {}
                Look::Here(p) => {
                    return Some(Wait::Misfits {
                        kind: k.id.clone(),
                        id: p.id.clone(),
                        label: p.name(),
                        count: p.misfits.len(),
                    });
                }
                Look::Not(why) => return Some(why),
            }
        }
        let gone = choice.quality.as_ref();
        let gone = gone.filter(|q| self.settings.quality(&q.id).is_none())?;
        Some(Wait::Quality {
            label: clean(&gone.label, limit::LABEL),
        })
    }

    /// What to ask the add-on for. Read the looks anew from the install that
    /// is started, and call this with those: every value is checked once more.
    pub fn ask(&self, choice: &Choice) -> Result<Asked> {
        if let Some(why) = self.wait(choice) {
            bail!("{}", why.words());
        }
        let mut look = BTreeMap::new();
        for k in &self.settings.kinds {
            let p = self.here(choice, &k.id).context("a look is missing")?;
            look.insert(k.id.clone(), p.id.clone());
        }
        let quality = self.quality(choice).context("the quality is missing")?;
        let mut settings = Values::new();
        for (g, values) in &choice.changed {
            for (id, v) in values {
                let s = self.settings.setting(g, id);
                let fit = s.and_then(|s| s.fit(v)).with_context(|| {
                    let name = clean(&format!("{g}.{id}"), 90);
                    format!("The setting {name} doesn't fit any more.")
                })?;
                let group = settings.entry(g.clone()).or_default();
                group.insert(id.clone(), fit);
            }
        }
        Ok(Asked {
            look,
            quality: quality.id.clone(),
            settings,
        })
    }
}

/// Keep the values `f` says yes to, and no empty group.
fn keep(values: &mut Values, mut f: impl FnMut(&str, &str, &mut Value) -> bool) {
    values.retain(|g, values| {
        values.retain(|id, v| f(g, id, v));
        !values.is_empty()
    });
}

/// The version of the file with the choices.
const CHOICES: u32 = 1;

/// `renderers.json`: the renderer picked in the Render column and the choice
/// for each, by the add-on's key. Those of an add-on that isn't installed
/// now stay.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choices {
    version: u32,
    /// `None` is CS2.
    pub picked: Option<String>,
    pub of: BTreeMap<String, Choice>,
}

impl Kept for Choices {
    const MAX: u64 = limit::CHOICES_FILE;

    fn parse(bytes: &[u8]) -> Result<Choices> {
        let mut c: Choices = json(bytes)?;
        ensure!(c.version == CHOICES, "it is from another Sightline");
        for choice in c.of.values_mut() {
            choice.folder = choice.folder.take().filter(|f| text::is_folder_name(f));
        }
        Ok(c)
    }

    fn write(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(&Choices {
            version: CHOICES,
            ..self.clone()
        })?)
    }
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
