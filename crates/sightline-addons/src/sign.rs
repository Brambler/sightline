//! Making and signing the published list ([`crate::published`]), for whoever
//! holds the key. The program is `sign-addon-list`; Sightline itself uses none
//! of this. How to go about it: `docs/addon-list.md`.
//!
//! The private key is in one file, locked with a passphrase: PBKDF2
//! (HMAC-SHA256, [`ROUNDS`]) makes the key that ChaCha20-Poly1305 locks it
//! with. Without the passphrase the file is worth nothing, and nobody can
//! bring the passphrase back.

use std::fs;
use std::io::{Read, Write};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, bail, ensure};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, Entry, Release};
use crate::fetch::{Web, hex, unhex};
use crate::install::{Addons, Package};
use crate::manifest::Sockets;
use crate::published::{Source, WORDS, follows};
use crate::unpack::walk;

/// OWASP asks for 600,000 (password storage cheat sheet, checked 2026-12-29).
const ROUNDS: u32 = if cfg!(test) { 1000 } else { 1_000_000 };
/// Shortest passphrase, in characters.
pub const SHORTEST: usize = 12;
const FORMAT: &str = "sightline-addon-list-key";

/// The key, unlocked.
pub struct Signer {
    pair: Ed25519KeyPair,
}

/// The file with the locked key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Locked {
    format: String,
    key: u32,
    /// The other half, which goes into Sightline. Not a secret.
    public: String,
    rounds: u32,
    salt: String,
    nonce: String,
    locked: String,
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    let done = SystemRandom::new().fill(&mut b);
    ensure!(done.is_ok(), "Windows gave no random number");
    Ok(b)
}

impl Locked {
    fn cipher(&self, passphrase: &str) -> Result<LessSafeKey> {
        let salt: [u8; 16] = unhex(self.salt.as_bytes()).context("the key file is damaged")?;
        let rounds = NonZeroU32::new(self.rounds).context("the key file is damaged")?;
        let mut key = [0; 32];
        let how = pbkdf2::PBKDF2_HMAC_SHA256;
        pbkdf2::derive(how, rounds, &salt, passphrase.as_bytes(), &mut key);
        let key = UnboundKey::new(&CHACHA20_POLY1305, &key);
        Ok(LessSafeKey::new(key.ok().context("making the lock")?))
    }

    fn nonce(&self) -> Result<Nonce> {
        let n: [u8; NONCE_LEN] = unhex(self.nonce.as_bytes()).context("the key file is damaged")?;
        Ok(Nonce::assume_unique_for_key(n))
    }
}

impl Signer {
    /// A new key, only in memory. For tests, and for [`make_key`].
    pub fn new() -> Result<Signer> {
        Self::from_seed(&random()?)
    }

    fn from_seed(seed: &[u8; 32]) -> Result<Signer> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed);
        let pair = pair.ok().context("that isn't a key")?;
        Ok(Signer { pair })
    }

    /// The half that goes into Sightline.
    pub fn public(&self) -> [u8; 32] {
        let mut k = [0; 32];
        k.copy_from_slice(self.pair.public_key().as_ref());
        k
    }

    /// The signed file for `list`.
    pub fn sign(&self, list: &[u8]) -> Vec<u8> {
        let signature = hex(self.pair.sign(list).as_ref());
        let mut out = format!("{WORDS}{signature}\n").into_bytes();
        out.extend_from_slice(list);
        out
    }

    /// The key in `file`, unlocked.
    pub fn open(file: &Path, passphrase: &str) -> Result<Signer> {
        let k = read_key(file)?;
        let mut seed = Vec::new();
        for two in k.locked.as_bytes().chunks(2) {
            let [b] = unhex(two).context("the key file is damaged")?;
            seed.push(b);
        }
        let opened = k.cipher(passphrase)?.open_in_place(
            k.nonce()?,
            Aad::from(k.public.as_bytes()),
            &mut seed,
        );
        let Ok(seed) = opened else {
            bail!("That isn't the passphrase of this key, or the key file is damaged.");
        };
        let seed = <&[u8; 32]>::try_from(&*seed).context("the key file is damaged")?;
        let s = Self::from_seed(seed)?;
        ensure!(hex(&s.public()) == k.public, "the key file is damaged");
        Ok(s)
    }
}

fn read_key(file: &Path) -> Result<Locked> {
    let bytes = fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let k: Locked = serde_json::from_slice(&bytes).context("that isn't a key file")?;
    ensure!(k.format == FORMAT && k.key == 1, "that isn't a key file");
    Ok(k)
}

/// The public half of the key in `file`. Needs no passphrase.
pub fn public_key(file: &Path) -> Result<[u8; 32]> {
    unhex(read_key(file)?.public.as_bytes()).context("the key file is damaged")
}

/// Make a key and write it, locked, to the new file `file`.
pub fn make_key(file: &Path, passphrase: &str) -> Result<[u8; 32]> {
    ensure!(
        passphrase.chars().count() >= SHORTEST,
        "The passphrase needs at least {SHORTEST} characters. A few words that don't belong \
         together are good."
    );
    let seed: [u8; 32] = random()?;
    let public = Signer::from_seed(&seed)?.public();
    let mut k = Locked {
        format: FORMAT.into(),
        key: 1,
        public: hex(&public),
        rounds: ROUNDS,
        salt: hex(&random::<16>()?),
        nonce: hex(&random::<NONCE_LEN>()?),
        locked: String::new(),
    };
    let mut locked = seed.to_vec();
    let done = k.cipher(passphrase)?.seal_in_place_append_tag(
        k.nonce()?,
        Aad::from(k.public.as_bytes()),
        &mut locked,
    );
    ensure!(done.is_ok(), "locking the key didn't work");
    k.locked = hex(&locked);
    write_new(file, &serde_json::to_vec_pretty(&k)?)?;
    // A key that can't be unlocked again must not go into Sightline.
    let back = Signer::open(file, passphrase)?;
    ensure!(back.public() == public, "the key couldn't be read back");
    Ok(public)
}

/// Never over a file that is there.
fn write_new(file: &Path, bytes: &[u8]) -> Result<()> {
    let mut f =
        fs::File::create_new(file).with_context(|| format!("writing {}", file.display()))?;
    f.write_all(bytes).and_then(|()| f.sync_all())?;
    Ok(())
}

/// The packages of a list, each under the last part of its address in one
/// folder on this PC, before they are published.
struct Folder<'a>(&'a Path);

impl Web for Folder<'_> {
    fn text(&self, _: &str, _: u64) -> Result<Option<String>> {
        Ok(None)
    }

    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>> {
        let name = url.rsplit('/').next().unwrap_or_default();
        let file = self.0.join(name);
        let f = fs::File::open(&file).with_context(|| format!("opening {}", file.display()));
        Ok(Box::new(f?))
    }
}

/// Sign the list in the file `list`, to the new file `out`.
///
/// `before` is the signed list that is published now; `None` only for the
/// very first. `packages` is the folder with the package of every version
/// that is new in it. Each is unpacked in `scratch`, as a player's Sightline
/// would, and looked through ([`look_through`]).
///
/// Returns what was signed, in lines to read.
pub fn sign_list(
    key: &Signer,
    list: &Path,
    before: Option<&Path>,
    packages: &Path,
    scratch: &Path,
    sockets: &Sockets,
    out: &Path,
) -> Result<Vec<String>> {
    let read = |f: &Path| fs::read(f).with_context(|| format!("reading {}", f.display()));
    let text = read(list)?;
    let new = Catalog::published(&text)?;
    let source = Source {
        url: String::new(),
        keys: vec![key.public()],
        lowest: 1,
    };
    let old = match before {
        None => {
            ensure!(new.serial == 1, "The first list has the number 1.");
            None
        }
        Some(f) => {
            let old = source.open(&read(f)?).context("the list before")?;
            follows(&old, &new).context("This list can't follow the one before")?;
            Some(old)
        }
    };
    let mut said = vec![format!("List number {}.", new.serial)];
    for e in &new.addons {
        let known = old.as_ref().and_then(|o| o.entry(&e.id));
        // What has to be in the package too.
        let same = known.is_some_and(|k| (&k.name, &k.publisher) == (&e.name, &e.publisher));
        for r in &e.versions {
            let was = known.and_then(|w| w.versions.iter().find(|w| w.version == r.version));
            // A published version stays what it was.
            ensure!(
                was.is_none_or(|w| w.sha256 == r.sha256 && w.size == r.size),
                "{} {} was published before with another package. Give it a new version.",
                e.id,
                r.version
            );
            if same && was == Some(r) {
                continue;
            }
            check_package(&new, e, r, packages, scratch, sockets)
                .with_context(|| format!("{} {}", e.id, r.version))?;
            said.push(format!(
                "New or changed: {} {} by {} ({} bytes, uses {}).",
                e.name,
                r.version,
                e.publisher,
                r.size,
                r.uses.keys().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
    }
    for s in &new.stopped {
        let who = s.id.as_ref().or(s.repository.as_ref());
        let which: Vec<_> = s.versions.iter().map(ToString::to_string).collect();
        said.push(format!(
            "Stopped for good: {} {}: {}",
            who.map_or("", String::as_str),
            if which.is_empty() {
                "(every version)".into()
            } else {
                which.join(", ")
            },
            s.reason
        ));
    }
    let signed = key.sign(&text);
    source.open(&signed).context("checking what was signed")?;
    write_new(out, &signed)?;
    Ok(said)
}

/// Install the package in a folder of its own, as a player's Sightline does
/// up to the last step, and look at what is in it.
fn check_package(
    list: &Catalog,
    e: &Entry,
    r: &Release,
    packages: &Path,
    scratch: &Path,
    sockets: &Sockets,
) -> Result<()> {
    let p = Package::listed(list, e, r)?;
    let cancel = AtomicBool::new(false);
    let a = Addons::new(scratch.join("addons"), None);
    let staged = a.stage(
        &p,
        list,
        sockets,
        &Folder(packages),
        &cancel,
        &mut |_, _| {},
    )?;
    look_through(&staged.content())
}

/// Refuse a package with something in it that belongs to the PC it was made
/// on, or that needs a library many PCs don't have:
///
/// - a user's folder (`C:\Users\<name>`),
/// - a SteamID64,
/// - a program that wants Visual C++'s runtime (`VCRUNTIME140.dll`), unless it
///   is in the package.
///
/// Plain bytes and UTF-16. It finds slips, not somebody who hides something.
pub fn look_through(dir: &Path) -> Result<()> {
    let files = walk(dir)?.files;
    let has_runtime = files
        .keys()
        .any(|f| f.to_ascii_lowercase().ends_with("vcruntime140.dll"));
    for f in files.keys() {
        let bytes = fs::read(dir.join(f)).with_context(|| format!("reading {f}"))?;
        let every_other = |from: usize| -> Vec<u8> {
            let b = bytes.get(from..).unwrap_or_default();
            b.iter().step_by(2).copied().collect()
        };
        for text in [&bytes, &every_other(0), &every_other(1)] {
            if let Some(name) = user_folder(text) {
                bail!("{f} names a folder of the user {name:?}");
            }
            ensure!(!has_steam_id(text), "{f} has a SteamID in it");
        }
        let program = [".exe", ".dll", ".pyd"]
            .iter()
            .any(|x| f.to_ascii_lowercase().ends_with(x));
        ensure!(
            !program || has_runtime || !contains(&bytes, b"vcruntime140"),
            "{f} needs Visual C++'s runtime, which many PCs don't have. Build it in \
             (-C target-feature=+crt-static)"
        );
    }
    Ok(())
}

fn contains(text: &[u8], what: &[u8]) -> bool {
    text.windows(what.len())
        .any(|w| w.eq_ignore_ascii_case(what))
}

/// The name in the first `:\Users\<name>` that is a person's.
fn user_folder(text: &[u8]) -> Option<String> {
    const NOBODY: [&str; 4] = ["public", "default", "all users", "default user"];
    // JSON and source code double their backslashes.
    let below = |t: &[u8]| t.iter().take_while(|b| b"\\/".contains(b)).count();
    for at in (0..text.len()).filter(|i| text[*i] == b':') {
        let rest = &text[at + 1..];
        let first = below(rest);
        let rest = &rest[first..];
        if first == 0
            || !rest
                .get(..5)
                .is_some_and(|u| u.eq_ignore_ascii_case(b"users"))
        {
            continue;
        }
        let second = below(&rest[5..]);
        let name = &rest[5 + second..];
        let end = |b: &u8| b.is_ascii_control() || b"\\/\"'<>|*?%".contains(b);
        let end = name.iter().position(end).unwrap_or(name.len());
        let name = String::from_utf8_lossy(&name[..end.min(40)]);
        let name = name.trim();
        if second > 0 && !name.is_empty() && !NOBODY.contains(&name.to_lowercase().as_str()) {
            return Some(name.to_owned());
        }
    }
    None
}

/// Seventeen digits, no more, that begin as every person's SteamID64 does.
fn has_steam_id(text: &[u8]) -> bool {
    text.chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit())
        .any(|run| run.len() == 17 && run.starts_with(b"7656119"))
}

/// Where the program unpacks the packages it looks at: a new folder under
/// the temp folder, removed on drop.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> Result<Scratch> {
        let name = format!("sightline-sign-{}", hex(&random::<8>()?));
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Scratch(dir))
    }

    pub fn dir(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::sha256;
    use crate::testing::{self, TestDir};
    use serde_json::{Value, json};

    const WORDS: &str = "only for this test";
    const SOCKETS: Sockets = Sockets(&[("setup", &[1])]);

    #[test]
    fn a_key_opens_only_with_its_passphrase() {
        let dir = TestDir::new("sign-key");
        let file = dir.join("key.json");
        assert!(make_key(&file, "short").is_err());
        assert!(!file.exists());
        let public = make_key(&file, WORDS).unwrap();
        assert_eq!(public_key(&file).unwrap(), public);
        assert_eq!(Signer::open(&file, WORDS).unwrap().public(), public);
        assert!(Signer::open(&file, "only for this Test").is_err());
        assert!(make_key(&file, WORDS).is_err(), "never over a key");

        // Another public half in the file is noticed: it would be the one
        // that goes into Sightline.
        let mut k: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        k["public"] = hex(&Signer::new().unwrap().public()).into();
        let changed = dir.join("changed.json");
        fs::write(&changed, k.to_string()).unwrap();
        assert!(Signer::open(&changed, WORDS).is_err());
    }

    struct Desk {
        dir: TestDir,
        key: Signer,
        n: u32,
    }

    impl Desk {
        fn new(name: &str) -> Desk {
            let dir = TestDir::new(name);
            fs::create_dir(dir.join("packages")).unwrap();
            Desk {
                dir,
                key: Signer::new().unwrap(),
                n: 0,
            }
        }

        /// A package with `tool.exe` holding `program`, and its row.
        fn version(&self, v: &str, program: &[u8]) -> Value {
            let m = testing::manifest("a-tool", v).to_string();
            let zip = testing::zip(&[
                testing::Entry::file("addon.json", m.as_bytes()),
                testing::Entry::file("tool.exe", program),
            ]);
            let name = format!("a-tool-{v}.sightline-addon.zip");
            fs::write(self.dir.join("packages").join(&name), &zip).unwrap();
            let at = "https://github.com/a/b/releases/download/x";
            json!({"version": v, "package": format!("{at}/{name}"), "size": zip.len(),
                   "sha256": sha256(&zip), "uses": {"setup": 1}})
        }

        fn list(&self, serial: u64, versions: &[&Value], stopped: Value) -> Value {
            json!({"format": crate::catalog::FORMAT, "list": 1, "serial": serial,
                   "addons": [{"id": "a-tool", "name": "Name of a-tool", "publisher": "Someone",
                               "about": "Does it.", "versions": versions}],
                   "stopped": stopped})
        }

        fn sign(&mut self, list: &Value, before: Option<&Path>) -> Result<PathBuf, String> {
            self.n += 1;
            let at = |name: &str| self.dir.join(format!("{name}-{}", self.n));
            fs::write(at("list"), list.to_string()).unwrap();
            fs::create_dir(at("scratch")).unwrap();
            let (packages, out) = (self.dir.join("packages"), at("signed"));
            let (list, scratch) = (at("list"), at("scratch"));
            let done = sign_list(
                &self.key, &list, before, &packages, &scratch, &SOCKETS, &out,
            );
            assert_eq!(done.is_ok(), out.exists());
            done.map(|_| out).map_err(|e| format!("{e:#}"))
        }
    }

    #[test]
    fn a_list_is_signed_only_if_sightline_would_take_it() {
        let mut d = Desk::new("sign-list");
        let none = json!([]);
        let one = d.version("1.0", b"MZ fine");
        assert!(d.sign(&d.list(2, &[&one], none.clone()), None).is_err());
        let first = d.sign(&d.list(1, &[&one], none.clone()), None).unwrap();

        // The next needs a higher number and the package of what is new.
        let two = d.version("1.1", b"MZ better");
        let both = [&one, &two];
        let first = Some(first.as_path());
        assert!(d.sign(&d.list(1, &both, none.clone()), first).is_err());
        let stop = json!([{"id": "a-tool", "versions": ["1.0"], "reason": "Bad."}]);
        let second = d.sign(&d.list(2, &both, stop.clone()), first).unwrap();
        let second = Some(second.as_path());
        let e = d.sign(&d.list(3, &both, none.clone()), second).unwrap_err();
        assert!(e.contains("final"), "{e}");

        // A version that was published is what it was.
        let other = d.version("1.1", b"MZ something else");
        let e = d
            .sign(&d.list(3, &[&one, &other], stop.clone()), second)
            .unwrap_err();
        assert!(e.contains("new version"), "{e}");
        // Another key's list isn't the one before.
        let mut stranger = Desk::new("sign-stranger");
        assert!(stranger.sign(&d.list(3, &both, stop), second).is_err());
    }

    #[test]
    fn a_package_is_looked_through_before_it_is_signed() {
        let mut d = Desk::new("sign-look");
        let utf16 = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let one_off = |s: &str| [b"x".to_vec(), utf16(s)].concat();
        let id = format!("7656119{}", "7".repeat(10));
        for bad in [
            br"MZ C:\Users\somebody\x.pdb".to_vec(),
            br"MZ D:\\Users\\somebody\\x".to_vec(),
            b"MZ c:/users/somebody/x".to_vec(),
            utf16(r"C:\Users\somebody\x"),
            one_off(r"C:\Users\somebody\x"),
            format!("MZ {id}.").into_bytes(),
            utf16(&id),
            b"MZ VCRUNTIME140.dll\0".to_vec(),
        ] {
            let v = d.version("1.0", &bad);
            let e = d.sign(&d.list(1, &[&v], json!([])), None);
            assert!(e.is_err(), "{}", String::from_utf8_lossy(&bad));
        }
        for good in [
            br"MZ C:\Users\Public\x C:\Users\%USERNAME% C:\Users\".to_vec(),
            format!("MZ {id}1").into_bytes(),
        ] {
            let v = d.version("1.0", &good);
            d.sign(&d.list(1, &[&v], json!([])), None).unwrap();
        }
        // The list says something else than the package.
        let mut v = d.version("1.0", b"MZ fine");
        v["uses"] = json!({"setup": 1, "live": 1});
        assert!(d.sign(&d.list(1, &[&v], json!([])), None).is_err());
        let mut v = d.version("1.0", b"MZ fine");
        v["sha256"] = "a".repeat(64).into();
        assert!(d.sign(&d.list(1, &[&v], json!([])), None).is_err());
    }
}
