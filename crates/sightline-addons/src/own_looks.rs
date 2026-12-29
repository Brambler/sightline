//! The looks a player saved: saving, renaming, removing and putting back.
//!
//! They are the player's, in the add-on's data folder, so they stay when it
//! is updated or removed: `presets\<kind>\<id>.json`, and beside it the file
//! that belongs to it, if there is one.
//!
//! - Whatever is replaced or removed goes to the trash, whole, as an entry of
//!   its own: [`LIST`] says what is in it, [`FILES`] holds it.
//! - A new look is written as `<id>.json.new` and gets its name last, when
//!   everything it needs is in place. Saving over one moves the old one away
//!   in between. So after a crash a `.new` **without** its `.json` was about
//!   to count and is finished, and one **with** it never counted and goes to
//!   the trash ([`Addons::looks`]).
//! - An id is never used for another look, so an old render or choice can't
//!   point at a new one of the same name.
//!
//! Everything here holds the add-on's short lock ([`Addons::brief`]) from the
//! first look to the last move.

use std::ffi::{OsStr, OsString};

use serde_json::{Map, Value, json};

use super::*;
use crate::look::{self, Choice, Looks, MINE, Preset, check_preset_id, limit, name_key};
use crate::read::{self, Cant};
use crate::render::{self, Run};
use crate::text::{check_path, clean};

/// In an entry of the trash: what is in it, and the folder it is in.
const LIST: &str = "look.json";
const FILES: &str = "files";
const LIST_FORMAT: &str = "sightline-removed-look";
/// Behind the name of a look that isn't in its place yet.
const NEW: &str = ".json.new";
/// Files a look can have: itself, the one that belongs to it, and the same
/// for one that was made for it.
const MOST: usize = 4;

/// [`LIST`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct List {
    format: String,
    label: String,
    why: Why,
    /// `<kind>/<file>`, as in the player's folder, the look itself first.
    files: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Why {
    Removed,
    SavedOver,
    /// It was never in its place: Sightline or Windows stopped before.
    Unfinished,
}

/// A look that was saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub kind: String,
    pub id: String,
    /// Files of the one it replaced that something is using. Nothing refers
    /// to them any more.
    pub left: Vec<PathBuf>,
}

/// An add-on's program at work on a look. Once it has ended well,
/// [`Making::place`] saves what it made; dropping this drops it.
#[derive(Debug)]
pub struct Making {
    pub run: Run,
    addons: Addons,
    installed: Installed,
    kind: String,
    name: String,
    over: Option<String>,
    /// What the add-on was told to call it.
    id: String,
    part: PathBuf,
    // After `part`'s removal in `drop`.
    _held: Held,
}

/// First what an entry of the trash holds, then its list.
pub(super) fn delete_files(what: What, dir: &Path) -> Result<()> {
    let files = dir.join(FILES);
    if what == What::Trash && !is_missing(&files) {
        delete_any(&files).with_context(|| in_use(&files))?;
    }
    Ok(())
}

fn read_list(bin: &Path) -> Result<List> {
    let list: List = serde_json::from_slice(&read_small(&bin.join(LIST), 64 * 1024)?)?;
    ensure!(list.format == LIST_FORMAT, "{LIST} isn't Sightline's");
    for f in &list.files {
        check_path(f)?;
        ensure!(f.split('/').count() == 2, "{LIST} isn't Sightline's");
    }
    Ok(list)
}

/// `name`, or with `word` behind it, and a number, until it isn't `taken`.
fn free_name(name: &str, word: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut n = 1;
    let mut out = name.to_owned();
    while taken(&name_key(&out)) {
        let end = match n {
            1 => format!(" ({word})"),
            n => format!(" ({word} {n})"),
        };
        let room = limit::LABEL.saturating_sub(end.chars().count());
        let short: String = name.chars().take(room).collect();
        out = short.trim_end().to_owned() + &end;
        n += 1;
    }
    out
}

/// A name as the player typed it.
fn tidy(name: &str) -> Result<String> {
    let name = clean(name, usize::MAX);
    ensure!(!name.is_empty(), "It needs a name.");
    ensure!(
        name.chars().count() <= limit::LABEL,
        "A name can have {} characters.",
        limit::LABEL
    );
    Ok(name)
}

/// `my-<name>-<6 random digits>`.
fn new_id(name: &str) -> Result<String> {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(40);
    let slug = match slug.trim_end_matches('-') {
        "" => "look",
        s => s,
    };
    let id = format!("{MINE}{slug}-{}", &random_id()?[..6]);
    check_preset_id(&id)?;
    Ok(id)
}

/// Copy a file under a new name, all the way to the disk.
fn copy_new(from: &Path, to: &Path) -> Result<()> {
    let copy = || -> Result<()> {
        let size = read::stamp(from).map_err(|e| anyhow!("{}", e.why()))?.len;
        let mut from = File::open(from)?;
        let mut new = File::create_new(to)?;
        let n = std::io::copy(&mut from, &mut new)?;
        ensure!(n == size, "it changed meanwhile");
        Ok(new.sync_all()?)
    };
    copy().map_err(|e| {
        let _ = fs::remove_file(to);
        e.context(format!("copying {}", from.display()))
    })
}

fn doc_of(file: &Path) -> Result<Map<String, Value>> {
    let bytes = read::small(file, limit::PRESET_FILE)
        .map_err(|e| anyhow!("{}: {}", file.display(), e.why()))?;
    look::json(&bytes)
}

/// Write another name into a look's file.
fn relabel(file: &Path, label: &str) -> Result<()> {
    let mut doc = doc_of(file)?;
    doc.insert("label".into(), label.into());
    write_whole(file, &serde_json::to_vec_pretty(&doc)?)
}

impl Addons {
    /// The renderer's looks, after what a crash cut short was finished. For
    /// the first look at them; from then on [`Looks::of`] does.
    pub fn looks(&self, i: &Installed) -> Result<Looks> {
        Ok(self.looks_now(i)?.1)
    }

    /// The looks as they are, and nobody changes them while the lock is held.
    fn looks_now(&self, i: &Installed) -> Result<(Held, Looks)> {
        let now = self.brief(&i.key)?;
        self.same_install(&i.key, Some(&i.stamp))?;
        let mut looks = Looks::of(self, i)?;
        if self.mend(&i.key, &looks)? {
            looks = Looks::of(self, i)?;
        }
        Ok((now, looks))
    }

    fn kind_dir(&self, key: &Key, kind: &str) -> Result<PathBuf> {
        let dir = self.own_presets(key)?.join(kind);
        self.own(&dir)?;
        Ok(dir)
    }

    /// Finish what was cut short. Whether anything was.
    fn mend(&self, key: &Key, looks: &Looks) -> Result<bool> {
        let mut any = false;
        for kind in &looks.settings.kinds {
            let dir = self.kind_dir(key, &kind.id)?;
            let found = match read::entries(&dir, limit::ENTRIES) {
                Ok((found, _)) => found,
                Err(Cant::Missing) => continue,
                Err(e) => bail!("{}: {}", dir.display(), e.why()),
            };
            for (name, _) in found {
                let id = name.strip_suffix(NEW);
                let Some(id) = id.filter(|id| id.starts_with(MINE) && check_preset_id(id).is_ok())
                else {
                    continue;
                };
                let (new, at) = (dir.join(&name), dir.join(format!("{id}.json")));
                if let Err(Cant::Busy(why)) = read::small(&new, limit::PRESET_FILE) {
                    bail!("{}: {why}", new.display());
                }
                let whole = Preset::read_from(&looks.settings, &kind.id, &new, id, true);
                if let (true, Ok(_)) = (is_missing(&at), &whole) {
                    rename(&new, &at).with_context(|| in_use(&new))?;
                } else {
                    let label = whole.map_or_else(|_| id.to_owned(), |p| p.name());
                    let file = format!("{}/{name}", kind.id);
                    self.throw(key, label, Why::Unfinished, vec![file])?;
                }
                any = true;
            }
        }
        Ok(any)
    }

    /// Move files, all of them or none. An error names the one that couldn't
    /// be moved.
    fn move_all(&self, moves: &[(PathBuf, PathBuf)]) -> Result<()> {
        let one = |from: &Path, to: &Path| {
            self.own(from)?;
            self.make(to.parent().context("no folder")?)?;
            rename(from, to).with_context(|| in_use(from))
        };
        for (n, (from, to)) in moves.iter().enumerate() {
            let Err(mut e) = one(from, to) else { continue };
            for (from, to) in moves[..n].iter().rev() {
                if one(to, from).is_err() {
                    e = e.context(format!(
                        "{} is in {} now, and couldn't be moved back",
                        name_of(from),
                        to.display()
                    ));
                }
            }
            return Err(e);
        }
        Ok(())
    }

    /// A new entry of the trash for these files of the player's.
    fn look_bin(&self, key: &Key, label: String, why: Why, files: Vec<String>) -> Result<PathBuf> {
        let bin = self.new_bin(key)?;
        let list = List {
            format: LIST_FORMAT.into(),
            label,
            why,
            files,
        };
        let done = write_new(&bin.join(LIST), &serde_json::to_vec_pretty(&list)?);
        if done.is_err() {
            let _ = self.delete(What::Trash, key, &bin);
        }
        done.map(|()| bin)
    }

    /// From where to where these files go for the trash.
    fn away(&self, key: &Key, bin: &Path, files: &[String]) -> Result<Vec<(PathBuf, PathBuf)>> {
        let (from, to) = (self.own_presets(key)?, bin.join(FILES));
        Ok(files.iter().map(|f| (from.join(f), to.join(f))).collect())
    }

    /// Move files of the player's to the trash, all or none.
    fn throw(&self, key: &Key, label: String, why: Why, files: Vec<String>) -> Result<PathBuf> {
        let bin = self.look_bin(key, label, why, files.clone())?;
        let moved = self.away(key, &bin, &files).and_then(|m| self.move_all(&m));
        if moved.is_err() {
            self.drop_empty_bin(key, &bin);
        }
        moved.map(|()| bin)
    }

    /// Delete an entry of the trash that holds nothing of the player's.
    fn drop_empty_bin(&self, key: &Key, bin: &Path) {
        let ours = |name: &str| name == MARK || name == LIST;
        if files_of(bin).is_ok_and(|all| all.iter().all(|(name, ..)| ours(name))) {
            let _ = self.delete(What::Trash, key, bin);
        }
    }

    /// An entry of the trash that holds a look.
    pub(super) fn look_at_look(&self, key: &Key, bin: &Path) -> Result<Option<Trashed>> {
        let Ok(list) = read_list(bin) else {
            return Ok(None);
        };
        let (mut bytes, mut changed, mut any) = (0, Vec::new(), false);
        for (name, _, meta) in files_of(bin)? {
            let file = meta.is_file() && !points_elsewhere(&meta);
            bytes += if file { meta.len() } else { 0 };
            let inside = name.strip_prefix("files/");
            let listed = file && inside.is_some_and(|n| list.files.iter().any(|f| f == n));
            any |= listed;
            if !listed && name != MARK && name != LIST {
                changed.push(name);
            }
        }
        Ok(Some(Trashed {
            key: key.clone(),
            name: format!("Look: {}", clean(&list.label, limit::LABEL)),
            dir: bin.to_path_buf(),
            bytes,
            changed,
            look: any && list.why == Why::Removed,
        }))
    }

    /// Whether `name` can be a look's: the one it is saved over, if any.
    fn may_name<'a>(
        i: &Installed,
        looks: &'a Looks,
        kind: &str,
        name: &str,
        over: Option<&str>,
    ) -> Result<Option<&'a Preset>> {
        match looks.named(kind, name) {
            Some(p) if !p.own => bail!(
                "{} comes with {}. Give yours another name.",
                p.name(),
                i.manifest.name
            ),
            Some(p) => {
                ensure!(
                    over == Some(&p.id),
                    "You already have a look called {}.",
                    p.name()
                );
                Ok(Some(p))
            }
            None => {
                ensure!(over.is_none(), "That look isn't here any more.");
                let there = looks.of_kind(kind).filter(|p| p.own).count()
                    + looks.unusable.iter().filter(|u| u.kind == kind).count();
                ensure!(
                    there < limit::OWN_PRESETS,
                    "You have {there} of these, and there can't be more. Remove one first."
                );
                Ok(None)
            }
        }
    }

    /// Save what is on the screen for `kind` as a look of the player's. `over`
    /// is the one of that name, once the player said that it may be replaced.
    pub fn save_look(
        &self,
        i: &Installed,
        choice: &Choice,
        kind: &str,
        name: &str,
        over: Option<&str>,
    ) -> Result<Saved> {
        let name = tidy(name)?;
        let (_now, looks) = self.looks_now(i)?;
        let old = Self::may_name(i, &looks, kind, &name, over)?;
        let base = match looks.look(choice, kind) {
            look::Look::Here(p) => p,
            look::Look::Not(why) => bail!("{}", why.words()),
        };
        let id = old.map_or_else(|| new_id(&name), |p| Ok(p.id.clone()))?;
        let mut doc = looks.mine(choice, base);
        doc.insert("label".into(), name.clone().into());
        let about = match old {
            // "Made for …" stays true.
            Some(p) if p.made_for.is_some() => p.about.clone(),
            _ if base.id == id => "Your own.".into(),
            _ => clean(
                &format!("Your own, made from {}.", base.name()),
                limit::ABOUT,
            ),
        };
        doc.insert("about".into(), about.into());
        let mut beside = Vec::new();
        if let Some((file, _)) = &base.file {
            let from = if base.own {
                self.kind_dir(&i.key, kind)?
            } else {
                let presets = i
                    .manifest
                    .renderer
                    .as_ref()
                    .and_then(|r| r.presets.as_ref());
                i.dir.join(presets.context("no presets")?).join(kind)
            };
            // Another name each time: the old one stays whole until the look
            // is replaced.
            let end = Path::new(file).extension().and_then(OsStr::to_str);
            let end = end.map_or(String::new(), |e| format!(".{e}"));
            let file_name = format!("{id}-{}{end}", &random_id()?[..6]);
            let dir = self.kind_dir(&i.key, kind)?;
            self.make(&dir)?;
            copy_new(&from.join(file), &dir.join(&file_name))?;
            beside.push(dir.join(&file_name));
            doc.insert("file".into(), file_name.into());
        }
        self.put_in_place(i, &looks, kind, &id, doc, old, &beside)
    }

    /// Give a look its place, and the one it replaces the trash. `beside` are
    /// the files that were put there for it just now; if it fails, they go
    /// again and what was there is as before.
    #[expect(clippy::too_many_arguments, reason = "one place for both ways to it")]
    fn put_in_place(
        &self,
        i: &Installed,
        looks: &Looks,
        kind: &str,
        id: &str,
        mut doc: Map<String, Value>,
        old: Option<&Preset>,
        beside: &[PathBuf],
    ) -> Result<Saved> {
        let key = &i.key;
        let made_for = old.and_then(|p| p.made_for.clone());
        doc.remove("made_for");
        doc.extend(made_for.map(|m| ("made_for".to_owned(), m.into())));
        let mut new = None;
        let mut place = || -> Result<Vec<PathBuf>> {
            let dir = self.kind_dir(key, kind)?;
            self.make(&dir)?;
            let (file, at) = (
                dir.join(format!("{id}{NEW}")),
                dir.join(format!("{id}.json")),
            );
            write_new(&file, &serde_json::to_vec_pretty(&doc)?)?;
            new = Some(file.clone());
            let p = Preset::read_from(&looks.settings, kind, &file, id, true)?;
            if let Some((name, why)) = p.misfits.first() {
                bail!("{name} {}", why.words());
            }
            let Some(old) = old else {
                rename(&file, &at).with_context(|| in_use(&file))?;
                return Ok(Vec::new());
            };
            let mut files = files_with(old);
            // But not a style that goes with the new one too.
            for q in looks.only_with(old) {
                if p.with.get(&q.kind) != Some(&q.id) {
                    files.extend(files_with(q));
                }
            }
            let bin = self.look_bin(key, old.name(), Why::SavedOver, files.clone())?;
            let away = self.away(key, &bin, &files)?;
            let swapped = self.move_all(&away[..1]).and_then(|()| {
                rename(&file, &at)
                    .with_context(|| in_use(&file))
                    .map_err(|e| {
                        let (from, to) = away[0].clone();
                        match self.move_all(&[(to, from)]) {
                            Err(back) => e.context(format!("{back:#}")),
                            Ok(()) => e,
                        }
                    })
            });
            if swapped.is_err() {
                self.drop_empty_bin(key, &bin);
            }
            swapped?;
            // From here on the new one counts.
            let rest = away[1..].iter();
            let stays = rest.filter(|m| self.move_all(std::slice::from_ref(m)).is_err());
            Ok(stays.map(|(from, _)| from.clone()).collect())
        };
        match place() {
            Ok(left) => Ok(Saved {
                kind: kind.to_owned(),
                id: id.to_owned(),
                left,
            }),
            Err(e) => {
                // Before what it needs: without that it never counts.
                let stays = new.is_some_and(|f| fs::remove_file(f).is_err());
                for f in beside {
                    let _ = fs::remove_file(f);
                }
                Err(e.context(match stays {
                    false => "It wasn't saved",
                    true => "It couldn't be saved now, but may be there the next time",
                }))
            }
        }
    }

    /// Give one of the player's looks another name, and what was made for it.
    pub fn rename_look(&self, i: &Installed, kind: &str, id: &str, name: &str) -> Result<()> {
        let name = tidy(name)?;
        let (_now, looks) = self.looks_now(i)?;
        let p = own_one(&looks, kind, id)?;
        if let Some(q) = looks.named(kind, &name).filter(|q| q.id != id) {
            bail!("There is already one called {}.", q.name());
        }
        let mut new = vec![(p, name.clone())];
        let made = looks.presets.iter();
        for q in made.filter(|q| q.own && q.kind != kind && q.made_for.as_deref() == Some(id)) {
            let name = free_name(&name, "look", |n| taken(&looks, &q.kind, n, &[&q.id]));
            new.push((q, name));
        }
        for (n, (p, name)) in new.iter().enumerate() {
            let done = self.file_of(&i.key, p).and_then(|f| relabel(&f, name));
            if let Err(e) = done {
                // All of them or none.
                for (p, _) in &new[..n] {
                    let _ = self.file_of(&i.key, p).and_then(|f| relabel(&f, &p.label));
                }
                return Err(e);
            }
        }
        Ok(())
    }

    fn file_of(&self, key: &Key, p: &Preset) -> Result<PathBuf> {
        Ok(self.kind_dir(key, &p.kind)?.join(format!("{}.json", p.id)))
    }

    /// Move one of the player's looks to the trash, with
    /// [`Looks::only_with`].
    pub fn remove_look(&self, i: &Installed, kind: &str, id: &str) -> Result<Trashed> {
        let (_now, looks) = self.looks_now(i)?;
        let p = own_one(&looks, kind, id)?;
        let mut files = files_with(p);
        files.extend(looks.only_with(p).into_iter().flat_map(files_with));
        let bin = self.throw(&i.key, p.name(), Why::Removed, files)?;
        self.look(&i.key, &bin)
    }

    /// Move a removed look back to where it was. Its add-on needn't be
    /// installed.
    pub fn put_back(&self, t: &Trashed) -> Result<()> {
        let key = &t.key;
        let _now = self.brief(key)?;
        ensure!(
            self.look(key, &t.dir)? == *t && t.look,
            "It has changed since you looked, so nothing was put back. Look again"
        );
        let mut files = read_list(&t.dir)?.files;
        // The look itself last, when all it needs is there. What a crash left
        // in its place isn't in here.
        files.reverse();
        files.retain(|f| !is_missing(&t.dir.join(FILES).join(f)));
        for f in files.iter().filter(|f| f.ends_with(".json")) {
            let kind = f.split('/').next().unwrap_or_default();
            let there = names_in(&self.kind_dir(key, kind)?)?;
            let file = t.dir.join(FILES).join(f);
            let label = doc_of(&file)?
                .get("label")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let label = clean(&label.unwrap_or_default(), limit::LABEL);
            let free = free_name(&label, "earlier", |n| there.contains(n));
            if free != label {
                relabel(&file, &free)?;
            }
        }
        let back = self.away(key, &t.dir, &files)?;
        let back: Vec<_> = back.into_iter().map(|(at, bin)| (bin, at)).collect();
        self.move_all(&back)?;
        self.drop_empty_bin(key, &t.dir);
        Ok(())
    }

    /// Start an action that makes a look from a version, to be called `name`.
    /// `over` as for [`Addons::save_look`].
    #[expect(clippy::too_many_arguments, reason = "an action and a name")]
    pub fn make_look(
        &self,
        i: &Installed,
        rules: &Rules,
        action: &str,
        folder: &Path,
        version: &str,
        name: &str,
        over: Option<&str>,
    ) -> Result<Making> {
        let makes = render::find_action(i, action)?.makes.as_ref();
        let kind = makes.context("That action makes no look.")?.preset.clone();
        let name = tidy(name)?;
        // So that no other Sightline clears its folder away.
        let held = self.lock(&i.key)?;
        Self::may_name(i, &self.looks(i)?, &kind, &name, over)?;
        let id = new_id(&name)?;
        let part = self.work(&i.key).join(unique("part"));
        self.make_marked(&part, &Mark::of(What::Part, &i.key, &part))?;
        let into = part.join("made");
        let arg = |what: &str, value: &OsStr| {
            let mut a = OsString::from(what);
            a.push(value);
            a
        };
        let args = [
            arg("--name=", name.as_ref()),
            arg("--id=", id.as_ref()),
            arg("--into=", into.as_os_str()),
        ];
        let args: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        let run = self
            .make(&into)
            .and_then(|()| render::act(self, i, rules, action, folder, version, &args));
        match run {
            Ok(run) => Ok(Making {
                run,
                addons: self.clone(),
                installed: i.clone(),
                kind,
                name,
                over: over.map(str::to_owned),
                id,
                part,
                _held: held,
            }),
            Err(e) => {
                let _ = self.delete(What::Part, &i.key, &part);
                self.remove_empty(&self.work(&i.key));
                Err(e)
            }
        }
    }
}

fn own_one<'a>(looks: &'a Looks, kind: &str, id: &str) -> Result<&'a Preset> {
    let p = looks.preset(kind, id).filter(|p| p.own);
    p.context("That look isn't here any more.")
}

/// A look's files as they are named in a [`List`].
fn files_with(p: &Preset) -> Vec<String> {
    let mut out = vec![format!("{}/{}.json", p.kind, p.id)];
    out.extend(p.file.iter().map(|(f, _)| format!("{}/{f}", p.kind)));
    out
}

/// Another one than `except` has the name.
fn taken(looks: &Looks, kind: &str, name: &str, except: &[&str]) -> bool {
    let mut all = looks
        .of_kind(kind)
        .filter(|p| !except.contains(&p.id.as_str()));
    all.any(|p| name_key(&p.label) == name)
}

/// The names of the looks in a folder, as they are compared.
fn names_in(dir: &Path) -> Result<BTreeSet<String>> {
    let (all, _) = match read::entries(dir, limit::ENTRIES) {
        Err(Cant::Missing) => return Ok(BTreeSet::new()),
        other => other.map_err(|e| anyhow!("{}: {}", dir.display(), e.why()))?,
    };
    let json = all.into_iter().filter(|(name, _)| name.ends_with(".json"));
    let label = |(name, _): (String, _)| {
        let doc = doc_of(&dir.join(name)).ok()?;
        Some(name_key(doc.get("label")?.as_str()?))
    };
    Ok(json.filter_map(label).collect())
}

impl Making {
    /// Save what the program made. Call it once [`Run::poll`] said that it
    /// ended well.
    pub fn place(self) -> Result<Saved> {
        let (a, i) = (&self.addons, &self.installed);
        let (_now, looks) = a.looks_now(i)?;
        let old = Addons::may_name(i, &looks, &self.kind, &self.name, self.over.as_deref())?;
        a.made_for(What::Part, &i.key, &self.part)?;
        let made = made(&looks, &self.part.join("made"), &self.kind, &self.id);
        let (p, style) =
            made.with_context(|| format!("What {} made can't be used", i.manifest.name))?;
        let id = old.map_or(&self.id, |p| &p.id);

        // Sightline's own words go in, whatever it wrote.
        let from = self.part.join("made");
        let mut doc = doc_of(&from.join(&files_with(&p)[0]))?;
        doc.insert("label".into(), self.name.clone().into());
        let mut moves = Vec::new();
        let presets = a.own_presets(&i.key)?;
        let mut go = |f: &String| moves.push((from.join(f), presets.join(f)));
        if let Some(s) = &style {
            let files = files_with(s);
            let leaves = old.map(|p| looks.only_with(p)).unwrap_or_default();
            let leaves: Vec<_> = leaves.iter().map(|p| p.id.as_str()).collect();
            let label = free_name(&self.name, "look", |n| taken(&looks, &s.kind, n, &leaves));
            let mut doc = doc_of(&from.join(&files[0]))?;
            doc.insert("label".into(), label.into());
            doc.insert("made_for".into(), json!(id));
            write_whole(&from.join(&files[0]), &serde_json::to_vec_pretty(&doc)?)?;
            // Its file first.
            files.iter().rev().for_each(&mut go);
        }
        files_with(&p)[1..].iter().for_each(&mut go);
        a.move_all(&moves).context("It wasn't saved")?;
        let beside: Vec<_> = moves.into_iter().map(|(_, to)| to).collect();
        a.put_in_place(i, &looks, &self.kind, id, doc, old, &beside)
    }
}

/// The look in the folder and the one that was made for it, if they are
/// right and nothing else is there.
fn made(looks: &Looks, dir: &Path, kind: &str, id: &str) -> Result<(Preset, Option<Preset>)> {
    let mut there = BTreeSet::new();
    for (name, _, meta) in files_of(dir)? {
        ensure!(
            meta.is_file() && !points_elsewhere(&meta) && there.len() < MOST,
            "there are too many files in it, or a link"
        );
        there.insert(name);
    }
    let read = |kind: &str, id: &str| -> Result<Preset> {
        let file = dir.join(kind).join(format!("{id}.json"));
        let p = Preset::read_from(&looks.settings, kind, &file, id, true)?;
        if let Some((name, why)) = p.misfits.first() {
            bail!("{name} {}", why.words());
        }
        if let Some((f, _)) = &p.file {
            ensure!(f.starts_with(id), "its file {f} has another name");
        }
        Ok(p)
    };
    let p = read(kind, id)?;
    let mut style = None;
    for (kind, brought) in &p.with {
        if *brought == format!("{id}-{kind}") && style.is_none() {
            let s = read(kind, brought).with_context(|| format!("what it brings for {kind}"))?;
            let its = s.made_for.as_deref() == Some(id);
            ensure!(its, "what it brings wasn't made for it");
            style = Some(s);
        } else {
            ensure!(
                looks.preset(kind, brought).is_some(),
                "it goes with {}, which isn't there",
                clean(brought, limit::PRESET_ID)
            );
        }
    }
    let known: BTreeSet<_> = [Some(&p), style.as_ref()]
        .into_iter()
        .flatten()
        .flat_map(files_with)
        .collect();
    ensure!(there == known, "there are other files in it");
    Ok((p, style))
}

impl Drop for Making {
    fn drop(&mut self) {
        let key = &self.installed.key;
        let _ = self.addons.delete(What::Part, key, &self.part);
        self.addons.remove_empty(&self.addons.work(key));
    }
}

#[cfg(test)]
#[path = "own_looks_tests.rs"]
mod tests;
