//! Unpacking a package that was checked, and looking at what is on disk.
//!
//! Windows' own `tar.exe` does the unpacking, always the one in `System32`.
//! What counts is the walk after it: the folder must hold exactly the files
//! the zip listed, with their sizes, and nothing that points elsewhere.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::fetch::CANCELLED;
use crate::run::quiet;
use crate::zip;

/// Biggest package.
pub const MAX_PACKAGE: u64 = 1024 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(15 * 60);
/// How often to look at how much has been unpacked.
const LOOK: Duration = Duration::from_millis(250);

/// A program in Windows' own folder. Never looked up on the `PATH`.
pub fn system(name: &str) -> Result<PathBuf> {
    let root = std::env::var_os("SystemRoot").context("Windows' folder isn't known")?;
    let exe = PathBuf::from(root).join("System32").join(name);
    ensure!(
        exe.is_absolute() && exe.is_file(),
        "Windows' {name} is missing"
    );
    Ok(exe)
}

/// Unpack `zip` into the new, empty folder `out`. Returns its files.
pub fn unpack(zip: &Path, out: &Path, cancel: &AtomicBool) -> Result<BTreeMap<String, u64>> {
    let listing = zip::list(zip)?;
    let child = quiet(system("tar.exe")?)
        .arg("-xf")
        .arg(zip)
        .arg("-C")
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting tar.exe")?;
    let total = listing.files.values().sum();
    follow(child, cancel, || holds_more_than(out, total))?;
    let found = walk(out)?;
    ensure!(
        found.files == listing.files,
        "the package didn't unpack to what it lists"
    );
    let mut folders: BTreeSet<&str> = listing.folders.iter().map(String::as_str).collect();
    for f in listing
        .files
        .keys()
        .map(String::as_str)
        .chain(listing.folders.iter().map(String::as_str))
    {
        folders.extend(f.match_indices('/').map(|(i, _)| &f[..i]));
    }
    ensure!(
        found.folders.iter().all(|f| folders.contains(f.as_str())),
        "the package didn't unpack to what it lists"
    );
    Ok(found.files)
}

/// Wait for `tar`, and end it if there is a reason to. `more`: whether it has
/// written more than the package lists.
fn follow(mut child: Child, cancel: &AtomicBool, more: impl Fn() -> Result<bool>) -> Result<()> {
    let until = Instant::now() + TIME;
    let (mut look, mut blind) = (Instant::now() + LOOK, 0);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        // A packed file can hold more than the zip says, and `tar` finds
        // out only when it has written it.
        let mut why = None;
        if Instant::now() > look {
            let began = Instant::now();
            why = watch(more(), &mut blind);
            look = Instant::now() + LOOK.max(began.elapsed() * 4);
        }
        let stop = cancel.load(Ordering::Relaxed);
        if stop || why.is_some() || Instant::now() > until {
            let _ = child.kill();
            let _ = child.wait();
            bail!(if stop {
                CANCELLED
            } else {
                why.unwrap_or("Unpacking took too long.")
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    ensure!(
        status.success(),
        "The package couldn't be unpacked. It may be damaged, or the drive is full."
    );
    Ok(())
}

/// Why to stop, after another look. A file can be out of reach for a moment
/// while it is made, so only the fourth failure in a row counts.
fn watch(more: Result<bool>, blind: &mut u32) -> Option<&'static str> {
    *blind = if more.is_err() { *blind + 1 } else { 0 };
    match more {
        Ok(true) => Some("the package unpacks to more than it lists"),
        Err(_) if *blind > 3 => Some("What is being unpacked can't be looked at."),
        _ => None,
    }
}

/// Whether the files under `dir` are bigger than `bytes` by now.
fn holds_more_than(dir: &Path, bytes: u64) -> Result<bool> {
    Ok(walk(dir)?.files.values().sum::<u64>() > bytes)
}

/// What lies in a folder: paths with `/`, files with their sizes.
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    pub files: BTreeMap<String, u64>,
    pub folders: Vec<String>,
}

/// Every file and folder under `dir`. Refuses links, junctions and anything
/// else that points somewhere else, without following them.
pub fn walk(dir: &Path) -> Result<Found> {
    let mut out = Found::default();
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, above)) = todo.pop() {
        for e in fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
            let e = e?;
            let name = e.file_name();
            let name = name.to_str().context("a file name isn't text")?;
            let path = if above.is_empty() {
                name.to_owned()
            } else {
                format!("{above}/{name}")
            };
            let meta = fs::symlink_metadata(e.path())?;
            ensure!(!points_elsewhere(&meta), "{path:?} is a link");
            if meta.is_dir() {
                out.folders.push(path.clone());
                todo.push((e.path(), path));
            } else {
                out.files.insert(path, meta.len());
            }
            ensure!(
                out.files.len() + out.folders.len() <= 2 * zip::MAX_ENTRIES,
                "too many files"
            );
        }
    }
    out.folders.sort();
    Ok(out)
}

/// A symbolic link, a junction or another reparse point.
pub fn points_elsewhere(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Entry, TestDir, crc32, zip as make};

    fn go(name: &str, entries: &[Entry]) -> Result<BTreeMap<String, u64>> {
        let dir = TestDir::new(&format!("unpack-{name}"));
        fs::write(dir.join("a.zip"), make(entries)).unwrap();
        fs::create_dir(dir.join("out")).unwrap();
        let r = unpack(
            &dir.join("a.zip"),
            &dir.join("out"),
            &AtomicBool::new(false),
        );
        // Whatever happened, nothing landed beside the folder.
        let beside: Vec<_> = fs::read_dir(&*dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(beside.len(), 2, "{name}: {beside:?}");
        r
    }

    #[test]
    fn a_plain_zip_unpacks() {
        let got = go(
            "plain",
            &[
                Entry::file("addon.json", b"{}"),
                Entry::folder("empty/"),
                Entry::file("a b/c.txt", b"hello"),
            ],
        )
        .unwrap();
        let want = [("a b/c.txt".to_owned(), 5), ("addon.json".to_owned(), 2)];
        assert_eq!(got, want.into_iter().collect());
    }

    #[test]
    fn paths_that_lead_out_are_refused_before_unpacking() {
        for (i, bad) in [
            "../a",
            "a/../../b",
            "/a",
            "C:/a",
            "C:a",
            "\\\\pc\\share\\a",
            "..\\a",
            "a\\b",
            "a:b",
            "CON",
            "x/nul.txt",
            "a.",
            "a ",
            "",
            "a//b",
            "./a",
            "ä",
        ]
        .iter()
        .enumerate()
        {
            let dir = TestDir::new(&format!("unpack-bad-{i}"));
            fs::write(
                dir.join("a.zip"),
                make(&[Entry::file("ok", b"1"), Entry::file(bad, b"1")]),
            )
            .unwrap();
            assert!(zip::list(&dir.join("a.zip")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn doubles_links_and_disagreeing_headers_are_refused() {
        let file = |n: &str| Entry::file(n, b"1");
        let cases: Vec<(&str, Vec<Entry>)> = vec![
            ("same", vec![file("a"), file("a")]),
            ("capitals", vec![file("Tool.exe"), file("tool.EXE")]),
            ("folder-capitals", vec![file("Lib/a"), file("lib/b")]),
            ("file-as-folder", vec![file("a"), file("a/b")]),
            ("folder-as-file", vec![file("a/b"), file("a")]),
            (
                "symlink",
                vec![Entry {
                    mode: 0o120_777,
                    ..Entry::file("a", b"C:/Windows")
                }],
            ),
            (
                "fifo",
                vec![Entry {
                    mode: 0o010_777,
                    ..file("a")
                }],
            ),
            (
                "reparse",
                vec![Entry {
                    attributes: 0x400,
                    ..file("a")
                }],
            ),
            (
                "other-name",
                vec![Entry {
                    local_name: Some("../a".into()),
                    ..file("a")
                }],
            ),
            (
                "renamed-by-extra",
                vec![Entry {
                    extra: vec![0x75, 0x70, 1, 0, 0],
                    ..file("a")
                }],
            ),
            (
                "local-extra",
                vec![Entry {
                    local_extra: vec![0x78, 0x6c, 1, 0, 0],
                    ..file("a")
                }],
            ),
            (
                "encrypted",
                vec![Entry {
                    flags: 1,
                    ..file("a")
                }],
            ),
            (
                "method",
                vec![Entry {
                    method: 14,
                    ..file("a")
                }],
            ),
            (
                "full-folder",
                vec![Entry {
                    name: "a/".into(),
                    ..file("a")
                }],
            ),
            (
                "local-size",
                vec![Entry {
                    local_size: Some(1 << 20),
                    ..file("a")
                }],
            ),
            (
                "local-packed",
                vec![Entry {
                    local_packed: Some(2),
                    ..file("a")
                }],
            ),
            (
                "local-crc",
                vec![Entry {
                    local_crc: Some(7),
                    ..file("a")
                }],
            ),
            (
                "sizes-after-the-data-missing",
                vec![Entry {
                    flags: 8,
                    ..file("a")
                }],
            ),
            (
                "sizes-after-the-data-differ",
                vec![Entry {
                    flags: 8,
                    after: b"PK\x07\x08abcdefghijkl".to_vec(),
                    ..file("a")
                }],
            ),
            (
                "hidden-between",
                vec![Entry {
                    after: b"PK\x03\x04 something no list names".to_vec(),
                    ..file("a")
                }],
            ),
            (
                "huge",
                vec![Entry {
                    claimed: Some(0xffff_fff0),
                    ..file("a")
                }],
            ),
        ];
        for (name, entries) in cases {
            assert!(go(name, &entries).is_err(), "{name}");
            // Reading the list is enough to know, before anything unpacks.
            let dir = TestDir::new(&format!("unpack-list-{name}"));
            fs::write(dir.join("a.zip"), make(&entries)).unwrap();
            assert!(zip::list(&dir.join("a.zip")).is_err(), "{name}");
        }
    }

    /// `tar.exe` goes by the content, so a zip that is also a tar or a disc
    /// image would be unpacked as that.
    #[test]
    fn a_zip_that_is_something_else_too_is_refused() {
        let dir = TestDir::new("unpack-two-in-one");
        let is_plain = |name: &str, data: &[u8]| {
            fs::write(dir.join(name), make(&[Entry::file("a", data)])).unwrap();
            zip::list(&dir.join(name)).is_ok()
        };
        // An entry's data begins after 30 bytes and its name.
        let begins = 31;
        for signed in [false, true] {
            let mut data = vec![0u8; 1024];
            data[300] = 0xe9;
            // The entry's own checksum is part of the sum, and changes with
            // it, so try until they agree.
            let found = (0..100_000u32).any(|n| {
                data[400..404].copy_from_slice(&n.to_le_bytes());
                let field = 148 - begins;
                data[field..field + 8].copy_from_slice(b"        ");
                let sum = |b: &[u8]| -> i32 {
                    let of = |b: &u8| match signed {
                        true => i32::from(b.cast_signed()),
                        false => i32::from(*b),
                    };
                    b[..148].iter().chain(&b[156..512]).map(of).sum::<i32>() + 256
                };
                let guess = sum(&make(&[Entry::file("a", &data)])).max(0);
                data[field..field + 8].copy_from_slice(format!("{guess:06o}\0 ").as_bytes());
                sum(&make(&[Entry::file("a", &data)])) == guess
            });
            assert!(found, "signed: {signed}");
            assert!(!is_plain("tar", &data), "signed: {signed}");
            data[500 - begins] ^= 1;
            assert!(is_plain("nearly-a-tar", &data), "signed: {signed}");
        }
        // Another table of contents, named where a reader of zip64 looks.
        let extra = |id: u16, data: &[u8]| {
            let id = [id, data.len() as u16].map(u16::to_le_bytes).concat();
            Entry {
                extra: [&id, data].concat(),
                ..Entry::file("a", b"1")
            }
        };
        let locator = [&b"PK\x06\x07"[..], &[0; 16]].concat();
        for (id, data, fine) in [
            (0x5455, &[1, 0, 0, 0, 0][..], true),
            (0x000a, &[0; 32], true),
            (0x000a, &locator, false),
            (0x5455, &[0; 14], false),
        ] {
            fs::write(dir.join("extra"), make(&[extra(id, data)])).unwrap();
            assert_eq!(zip::list(&dir.join("extra")).is_ok(), fine, "{data:?}");
        }
        let mut data = vec![0; 40_000];
        assert!(is_plain("large", &data));
        data[0x8001 - begins..][..5].copy_from_slice(b"CD001");
        assert!(!is_plain("disc", &data));
    }

    #[test]
    fn a_size_that_isnt_true_or_a_damaged_file_is_refused() {
        assert!(
            go(
                "claims-more",
                &[Entry {
                    claimed: Some(9),
                    ..Entry::file("a", b"12345")
                }]
            )
            .is_err()
        );
        assert!(
            go(
                "claims-less",
                &[Entry {
                    claimed: Some(2),
                    ..Entry::file("a", b"12345")
                }]
            )
            .is_err()
        );
        assert!(
            go(
                "crc",
                &[Entry {
                    crc: Some(7),
                    ..Entry::file("a", b"12345")
                }]
            )
            .is_err()
        );
    }

    /// `n * 258 + 1` zeros in one block of fixed codes
    /// (<https://www.rfc-editor.org/rfc/rfc1951>, 3.2.6).
    fn deflated_zeros(n: usize) -> Vec<u8> {
        let (mut out, mut bit) = (Vec::new(), 0);
        let mut put = |code: u32, len: u32| {
            for i in (0..len).rev() {
                if bit % 8 == 0 {
                    out.push(0);
                }
                *out.last_mut().unwrap() |= ((code >> i & 1) as u8) << (bit % 8);
                bit += 1;
            }
        };
        put(0b110, 3); // The last block; fixed codes (01, low bit first).
        put(0b0011_0000, 8); // A zero.
        for _ in 0..n {
            put(0b1100_0101, 8); // 258 bytes
            put(0, 5); // from one byte back.
        }
        put(0, 7);
        out
    }

    #[test]
    fn a_file_that_holds_more_than_the_zip_says_is_refused() {
        let zeros = |n: usize, size: usize| Entry {
            method: 8,
            claimed: Some(size as u32),
            crc: Some(crc32(&vec![0; size])),
            ..Entry::file("a", &deflated_zeros(n))
        };
        let real = 100 * 258 + 1;
        let found = go("zeros", &[zeros(100, real)]).unwrap();
        assert_eq!(found["a"], real as u64, "the test's own packing works");
        assert!(go("bomb", &[zeros(200_000, 64)]).is_err());
        let dir = TestDir::new("unpack-more");
        fs::write(dir.join("a"), [0; 65]).unwrap();
        assert!(holds_more_than(&dir, 64).unwrap() && !holds_more_than(&dir, 65).unwrap());
        // Looking again and again without seeing anything isn't fine either.
        let mut blind = 0;
        assert!(watch(Ok(true), &mut blind).is_some());
        let unseen = || holds_more_than(&dir.join("missing"), 1);
        for _ in 0..3 {
            assert_eq!(watch(unseen(), &mut blind), None);
        }
        assert_eq!(watch(Ok(false), &mut blind), None);
        for n in 1..=4 {
            assert_eq!(watch(unseen(), &mut blind).is_some(), n == 4);
        }
        // An unpacking that can't be followed, or has written too much, is
        // ended; one that is fine isn't.
        let run = |n: &str| {
            let mut c = quiet(system("ping.exe").unwrap());
            c.args(["-n", n, "127.0.0.1"]).stdout(Stdio::null());
            c.spawn().unwrap()
        };
        let no = AtomicBool::new(false);
        let began = Instant::now();
        for (look, words) in [
            (&(|| bail!("no")) as &dyn Fn() -> Result<bool>, "looked at"),
            (&|| Ok(true), "more than it lists"),
        ] {
            let e = follow(run("60"), &no, look).unwrap_err().to_string();
            assert!(e.contains(words), "{e}");
        }
        assert!(began.elapsed() < Duration::from_secs(20));
        follow(run("2"), &no, || Ok(false)).unwrap();
        // Folders that are only named in paths count too.
        let deep: Vec<_> = (0..350)
            .map(|n| Entry::file(&format!("{n}/{}f", "a/".repeat(60)), b""))
            .collect();
        let e = go("deep", &deep).unwrap_err().to_string();
        assert!(e.contains("files and folders"), "{e}");
    }

    #[test]
    fn broken_zips_are_errors_never_panics() {
        let good = make(&[Entry::file("addon.json", b"{}"), Entry::file("b/c", b"123")]);
        let dir = TestDir::new("unpack-broken");
        let p = dir.join("a.zip");
        let mut listed = 0;
        for cut in 0..good.len() {
            fs::write(&p, &good[..cut]).unwrap();
            assert!(zip::list(&p).is_err(), "cut at {cut}");
        }
        for at in 0..good.len() {
            for v in [0, 0xff, good[at] ^ 1] {
                let mut b = good.clone();
                b[at] = v;
                fs::write(&p, &b).unwrap();
                listed += usize::from(zip::list(&p).is_ok());
            }
        }
        assert!(listed > 0, "contents may change without the list noticing");
        let mut b = good.clone();
        b.extend(b"after");
        fs::write(&p, &b).unwrap();
        assert!(zip::list(&p).is_err());
    }

    #[test]
    fn a_junction_is_seen_and_not_followed() {
        let dir = TestDir::new("walk-junction");
        fs::create_dir_all(dir.join("real/deep")).unwrap();
        fs::create_dir(dir.join("in")).unwrap();
        // `mklink /J` needs no rights, unlike a symbolic link.
        let ok = quiet(system("cmd.exe").unwrap())
            .args(["/d", "/c", "mklink", "/J"])
            .arg(dir.join("in").join("j"))
            .arg(dir.join("real"))
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(ok.success());
        assert!(
            walk(&dir.join("in"))
                .unwrap_err()
                .to_string()
                .contains("link")
        );
        fs::remove_dir(dir.join("in").join("j")).unwrap();
        assert_eq!(walk(&dir.join("in")).unwrap(), Found::default());
    }

    #[test]
    fn cancelling_stops_the_unpacking() {
        let dir = TestDir::new("unpack-cancel");
        fs::write(
            dir.join("a.zip"),
            make(&[Entry::file("a", &vec![1; 50_000_000])]),
        )
        .unwrap();
        fs::create_dir(dir.join("out")).unwrap();
        let e = unpack(&dir.join("a.zip"), &dir.join("out"), &AtomicBool::new(true)).unwrap_err();
        assert_eq!(e.to_string(), CANCELLED);
    }
}
