//! The published list of approved add-ons: one signed file on the internet,
//! and the last good copy of it on this PC.
//!
//! Its first line is `sightline-addon-list-signature 1 <128 hex digits>`, an
//! Ed25519 signature of every byte after that line. What follows is the
//! [`Catalog`]. The signature is checked before anything else is read from it.
//!
//! A new list is taken only if ([`Lists::take`])
//!
//! - one of the keys built into Sightline made its signature,
//! - its number (`serial`) isn't lower than the lowest one Sightline takes or
//!   than the one it has, and the same number has the very same bytes,
//! - it still stops everything the one it has stops. A stop is final, also
//!   for whoever holds the key.
//!
//! Otherwise the last good copy still counts. It is checked again each time it
//! is read.
//!
//! **What it can't do.** Whoever controls the way to the internet can hold a
//! newer list back, and with it a stop. Sightline can't tell that from an old
//! list that is still the newest. Deleting the copy on this PC makes
//! Sightline forget which number it had; only programs that already run there
//! can do that.
//!
//! A list in another format gets another address. The old one keeps getting
//! the stops, for the Sightlines that only know it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use ring::signature::{ED25519, UnparsedPublicKey};

use crate::catalog::{Catalog, MAX_BYTES};
use crate::fetch::{Web, unhex};
use crate::store::{self, Kept, Stored};

/// How the first line begins.
pub const WORDS: &str = "sightline-addon-list-signature 1 ";

/// Where the list is and what makes one valid.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Source {
    pub url: String,
    /// Ed25519 public keys. Without any, no list is valid.
    pub keys: Vec<[u8; 32]>,
    /// No list with a lower number is taken.
    pub lowest: u64,
}

impl Source {
    /// The list in a signed file.
    pub fn open(&self, file: &[u8]) -> Result<Catalog> {
        ensure!(
            !self.keys.is_empty(),
            "this Sightline has no key to check it with"
        );
        let (signature, list) = split(file)?;
        ensure!(
            self.keys.iter().any(|k| {
                UnparsedPublicKey::new(&ED25519, k)
                    .verify(list, &signature)
                    .is_ok()
            }),
            "its signature isn't right"
        );
        let c = Catalog::published(list)?;
        ensure!(c.serial >= self.lowest, "it is older than this Sightline");
        Ok(c)
    }
}

/// The signature and what it is for.
fn split(file: &[u8]) -> Result<([u8; 64], &[u8])> {
    let end = file.iter().position(|b| *b == b'\n');
    let (first, list) = file.split_at(end.context("it isn't signed")?);
    let hex = first.strip_prefix(WORDS.as_bytes());
    let signature = hex.and_then(unhex).context("it isn't signed")?;
    Ok((signature, &list[1..]))
}

/// Why `new` can't take the place of `old`, both valid.
pub fn follows(old: &Catalog, new: &Catalog) -> Result<()> {
    ensure!(
        new.serial > old.serial,
        "its number, {}, isn't higher than {}, which is already known",
        new.serial,
        old.serial
    );
    if let Some(what) = new.forgets(old) {
        bail!("it doesn't stop {what} any more, and a stop is final");
    }
    Ok(())
}

/// The file as it is on the disk. [`Source::open`] says what it is worth.
#[derive(Default)]
struct Raw(Vec<u8>);

impl Kept for Raw {
    const MAX: u64 = MAX_BYTES;
    fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(Raw(bytes.to_vec()))
    }
    fn write(&self) -> Result<Vec<u8>> {
        Ok(self.0.clone())
    }
}

/// The published list and its copy on this PC, which every running Sightline
/// shares.
#[derive(Clone, Debug)]
pub struct Lists {
    pub source: Source,
    file: PathBuf,
}

impl Lists {
    /// `file`: where the copy is.
    pub fn new(source: Source, file: &Path) -> Lists {
        Lists {
            source,
            file: file.to_owned(),
        }
    }

    /// The last good copy. `None` if there never was one, or if what is there
    /// isn't valid: it can be loaded again.
    pub fn kept(&self) -> Result<Option<Catalog>> {
        match store::read_soon::<Raw>(&self.file) {
            Stored::Here(Raw(bytes)) => Ok(self.source.open(&bytes).ok()),
            Stored::Damaged(_) => Ok(None),
            Stored::Busy(why) => bail!("{}: {why}", self.file.display()),
        }
    }

    /// Ask for the newest one and keep it. An error means that what was
    /// there before still counts.
    pub fn load(&self, web: &dyn Web) -> Result<Catalog> {
        // Not worth a question to anybody.
        ensure!(
            !self.source.keys.is_empty(),
            "this Sightline has no key to check it with"
        );
        let got = web.text(&self.source.url, MAX_BYTES)?;
        self.take(got.context("it isn't there")?.as_bytes())
    }

    /// Keep this one if it may follow the one that is there.
    pub fn take(&self, new: &[u8]) -> Result<Catalog> {
        let list = self.source.open(new)?;
        if let Stored::Here(Raw(now)) = store::read_soon::<Raw>(&self.file)
            && now == new
        {
            return Ok(list);
        }
        // Compared again under the lock: another Sightline may have written
        // a newer one just now.
        let mut answer = Ok(());
        store::change::<Raw>(&self.file, |now| {
            if let Ok(old) = self.source.open(&now.0)
                && now.0 != new
            {
                answer = follows(&old, &list);
            }
            if answer.is_ok() {
                now.0 = new.to_vec();
            }
        })?;
        answer.map(|()| list)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::Mutex;

    use super::*;
    use crate::sign::Signer;
    use crate::testing::TestDir;
    use serde_json::{Value, json};

    fn list(serial: u64, stopped: Value) -> Vec<u8> {
        json!({"format": crate::catalog::FORMAT, "list": 1, "serial": serial, "addons": [],
               "stopped": stopped})
        .to_string()
        .into_bytes()
    }

    fn world(name: &str, lowest: u64) -> (TestDir, Signer, Lists) {
        let dir = TestDir::new(name);
        let key = Signer::new().unwrap();
        let source = Source {
            url: "https://example.com/list".into(),
            keys: vec![key.public()],
            lowest,
        };
        let lists = Lists::new(source, &dir.join("list.txt"));
        (dir, key, lists)
    }

    #[test]
    fn only_a_list_signed_with_the_right_key_counts() {
        let (_dir, key, lists) = world("list-key", 1);
        let good = key.sign(&list(1, json!([])));
        assert_eq!(lists.kept().unwrap(), None);
        assert_eq!(lists.take(&good).unwrap().serial, 1);
        assert_eq!(lists.kept().unwrap().unwrap().serial, 1);

        let other = Signer::new().unwrap().sign(&list(2, json!([])));
        let newer = key.sign(&list(2, json!([])));
        let end = newer.iter().position(|b| *b == b'\n').unwrap();
        let mut one_bit = newer.clone();
        *one_bit.last_mut().unwrap() ^= 1;
        let mut in_the_signature = newer.clone();
        in_the_signature[end - 1] = if newer[end - 1] == b'0' { b'1' } else { b'0' };
        let mut crlf = newer.clone();
        crlf.insert(end, b'\r');
        let mut longer = newer.clone();
        longer.push(b'\n');
        let bare = list(2, json!([]));
        for (what, bad) in [
            ("another key", &other),
            ("a changed byte", &one_bit),
            ("a changed signature", &in_the_signature),
            ("another line end", &crlf),
            ("a byte more", &longer),
            ("no signature", &bare),
            ("half a signature", &newer[..end - 2].to_vec()),
            ("nothing", &Vec::new()),
        ] {
            assert!(lists.take(bad).is_err(), "{what}");
            assert_eq!(lists.kept().unwrap().unwrap().serial, 1, "{what}");
        }
        assert_eq!(lists.take(&newer).unwrap().serial, 2);

        // A Sightline without a key takes none, not even its own copy.
        let none = Lists {
            source: Source {
                keys: Vec::new(),
                ..lists.source.clone()
            },
            ..lists.clone()
        };
        assert!(none.take(&newer).is_err());
        assert_eq!(none.kept().unwrap(), None);
        // One of two keys is enough, so that a key can be replaced.
        let mut two = lists.clone();
        two.source.keys.insert(0, Signer::new().unwrap().public());
        assert_eq!(two.kept().unwrap().unwrap().serial, 2);
    }

    #[test]
    fn an_older_list_never_comes_back() {
        let (_dir, key, lists) = world("list-older", 5);
        assert!(lists.take(&key.sign(&list(4, json!([])))).is_err());
        let seven = key.sign(&list(7, json!([])));
        lists.take(&seven).unwrap();
        lists.take(&seven).unwrap();
        for old in [5, 6] {
            assert!(lists.take(&key.sign(&list(old, json!([])))).is_err());
        }
        // The same number for something else.
        let stop = json!([{"id": "a-tool", "reason": "Bad."}]);
        assert!(lists.take(&key.sign(&list(7, stop.clone()))).is_err());
        assert!(lists.kept().unwrap().unwrap().stopped.is_empty());
        lists.take(&key.sign(&list(8, stop))).unwrap();

        // A newer Sightline that wants a newer one drops its copy.
        let mut later = lists.clone();
        later.source.lowest = 9;
        assert_eq!(later.kept().unwrap(), None);
    }

    #[test]
    fn a_stop_is_final_also_for_whoever_holds_the_key() {
        let (_dir, key, lists) = world("list-stop", 1);
        let some = json!([{"id": "a-tool", "versions": ["1.0", "1.1"], "reason": "Bad."},
                          {"repository": "Bad/Repo", "reason": "Bad."}]);
        lists.take(&key.sign(&list(1, some))).unwrap();
        for less in [
            json!([]),
            json!([{"id": "a-tool", "versions": ["1.0", "1.1"], "reason": "Bad."}]),
            json!([{"id": "a-tool", "versions": ["1.0"], "reason": "Bad."},
                   {"repository": "Bad/Repo", "reason": "Bad."}]),
            json!([{"id": "a-tool", "reason": "Bad."},
                   {"repository": "Bad/Repo", "versions": ["1.0"], "reason": "Bad."}]),
            json!([{"id": "other", "reason": "Bad."}, {"repository": "Bad/Repo", "reason": "Bad."}]),
        ] {
            let e = lists.take(&key.sign(&list(2, less.clone()))).unwrap_err();
            assert!(e.to_string().contains("final"), "{less}: {e}");
        }
        // Said another way, or more of it.
        let same = json!([{"id": "a-tool", "versions": ["1.1"], "reason": "Bad."},
                          {"id": "a-tool", "versions": ["1.0"], "reason": "Worse."},
                          {"repository": "bad/repo", "reason": "Bad."}]);
        lists.take(&key.sign(&list(2, same))).unwrap();
        let more = json!([{"id": "a-tool", "reason": "Bad."},
                          {"repository": "bad/repo", "reason": "Bad."}]);
        lists.take(&key.sign(&list(3, more))).unwrap();
    }

    #[test]
    fn a_package_has_to_be_on_the_internet() {
        let (_dir, key, lists) = world("list-package", 1);
        let with = |package: &str| {
            let v = json!({"version": "1.0", "package": package, "size": 1,
                           "sha256": "a".repeat(64), "uses": {"setup": 1}});
            let c = json!({"format": crate::catalog::FORMAT, "list": 1, "serial": 1,
                           "addons": [{"id": "a", "name": "A", "publisher": "B", "about": "C.",
                                       "versions": [v]}]});
            lists.source.open(&key.sign(c.to_string().as_bytes()))
        };
        assert!(with("https://github.com/a/b/releases/download/1/a.zip").is_ok());
        assert!(with("a.zip").is_err());
    }

    /// What the page answers, and how often it was asked.
    struct Page(Mutex<(Option<Vec<u8>>, u32)>);

    impl Web for Page {
        fn text(&self, _: &str, _: u64) -> Result<Option<String>> {
            let mut p = self.0.lock().unwrap();
            p.1 += 1;
            Ok(p.0.clone().map(|b| String::from_utf8(b).unwrap()))
        }
        fn open(&self, _: &str) -> Result<Box<dyn Read + Send>> {
            bail!("not asked for")
        }
    }

    #[test]
    fn without_an_answer_the_last_good_copy_counts() {
        let (dir, key, lists) = world("list-load", 1);
        let page = Page(Mutex::new((Some(key.sign(&list(3, json!([])))), 0)));
        assert_eq!(lists.load(&page).unwrap().serial, 3);
        for answer in [None, Some(b"<html>".to_vec()), Some(Vec::new())] {
            page.0.lock().unwrap().0 = answer;
            assert!(lists.load(&page).is_err());
            assert_eq!(lists.kept().unwrap().unwrap().serial, 3);
        }
        // Damaged on this PC: no list, until it could be loaded again.
        std::fs::write(dir.join("list.txt"), "x").unwrap();
        assert_eq!(lists.kept().unwrap(), None);
        page.0.lock().unwrap().0 = Some(key.sign(&list(3, json!([]))));
        lists.load(&page).unwrap();
        assert_eq!(lists.kept().unwrap().unwrap().serial, 3);

        let mut none = lists.clone();
        none.source.keys.clear();
        let asked = page.0.lock().unwrap().1;
        assert!(none.load(&page).is_err());
        assert_eq!(page.0.lock().unwrap().1, asked, "nobody was asked");
    }
}
