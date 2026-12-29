//! Sightline's own small files that every running Sightline shares: read
//! again before each change, changed under a lock, and written whole or not
//! at all. (What is under the add-ons folder has the installer for this.)

use std::fs::{self, File, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::install::unique;
use crate::read::{self, Cant};

/// How long a change waits for another Sightline's.
const WAIT: Duration = Duration::from_secs(2);

/// What such a file holds.
pub trait Kept: Default {
    /// The biggest file that is read or written, in bytes.
    const MAX: u64;
    fn parse(bytes: &[u8]) -> Result<Self>;
    fn write(&self) -> Result<Vec<u8>>;
}

/// What reading one gave.
#[derive(Clone, Debug, PartialEq)]
pub enum Stored<T> {
    /// It was read, or there is none yet.
    Here(T),
    /// Not now. Nothing may be written over it until it was read.
    Busy(String),
    /// It can't be used. [`change`] keeps it under another name.
    Damaged(String),
}

pub fn read<T: Kept>(file: &Path) -> Stored<T> {
    match read::small(file, T::MAX) {
        Err(Cant::Missing) => Stored::Here(T::default()),
        Err(Cant::Busy(why)) => Stored::Busy(why),
        Err(Cant::Bad(why)) => Stored::Damaged(why),
        Ok(bytes) => match T::parse(&bytes) {
            Ok(t) => Stored::Here(t),
            Err(e) => Stored::Damaged(format!("{e:#}")),
        },
    }
}

/// [`read`], waiting a moment for one that is busy: a virus scanner looks at
/// it, or another Sightline writes it.
pub fn read_soon<T: Kept>(file: &Path) -> Stored<T> {
    let until = Instant::now() + WAIT;
    loop {
        match read(file) {
            Stored::Busy(_) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// Change what the file holds now, whoever wrote it last, and return it. A
/// damaged one is kept under the name in the second value. An error means
/// that the file is as it was.
pub fn change<T: Kept>(file: &Path, f: impl FnOnce(&mut T)) -> Result<(T, Option<PathBuf>)> {
    let name = file.display();
    let dir = file.parent().context("no folder")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let _held = lock(file)?;
    let (mut now, kept) = match read_soon::<T>(file) {
        Stored::Here(t) => (t, None),
        Stored::Damaged(_) => {
            let aside = file.with_file_name(unique(&format!("{}-damaged", stem(file))));
            fs::rename(file, &aside).with_context(|| format!("moving {name} aside"))?;
            (T::default(), Some(aside))
        }
        Stored::Busy(why) => bail!("{name}: {why}"),
    };
    f(&mut now);
    let bytes = now.write()?;
    ensure!(bytes.len() as u64 <= T::MAX, "{name} would be too big");
    let part = file.with_file_name(unique(&format!("{}-new", stem(file))));
    let done = File::create_new(&part)
        .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
        .and_then(|()| swap(&part, file));
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done.with_context(|| format!("writing {name}"))?;
    Ok((now, kept))
}

/// Put `part` in the place of `file`, trying again while something reads it.
fn swap(part: &Path, file: &Path) -> std::io::Result<()> {
    let until = Instant::now() + WAIT;
    loop {
        match fs::rename(part, file) {
            Err(e)
                if e.kind() == std::io::ErrorKind::PermissionDenied && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

fn stem(file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

/// `<file>.lock`, held until it is dropped. The file stays.
fn lock(file: &Path) -> Result<File> {
    let mut name = file.as_os_str().to_owned();
    name.push(".lock");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(name))
        .with_context(|| format!("locking {}", file.display()))?;
    let until = Instant::now() + WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => {
                bail!(
                    "Another Sightline is writing {}. Try again.",
                    file.display()
                )
            }
            Err(TryLockError::Error(e)) => return Err(e).context("locking a file"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TestDir;

    #[derive(Default, Debug, PartialEq)]
    struct Lines(Vec<String>);

    impl Kept for Lines {
        const MAX: u64 = 100;
        fn parse(bytes: &[u8]) -> Result<Lines> {
            let text = std::str::from_utf8(bytes)?;
            Ok(Lines(text.lines().map(str::to_owned).collect()))
        }
        fn write(&self) -> Result<Vec<u8>> {
            Ok(self.0.join("\n").into_bytes())
        }
    }

    fn add(file: &Path, line: &str) -> Result<(Lines, Option<PathBuf>)> {
        change(file, |l: &mut Lines| l.0.push(line.into()))
    }

    fn files(dir: &Path) -> Vec<String> {
        let (all, _) = read::entries(dir, 99).unwrap();
        all.into_iter().map(|e| e.0).collect()
    }

    #[test]
    fn two_at_once_lose_nothing() {
        let d = TestDir::new("store-two");
        let f = d.join("in/a.txt");
        std::thread::scope(|s| {
            for t in ["a", "b", "c"] {
                let f = &f;
                s.spawn(move || (0..10).for_each(|_| drop(add(f, t).unwrap())));
            }
        });
        let Stored::Here(l) = read::<Lines>(&f) else {
            panic!("not read")
        };
        assert_eq!(l.0.len(), 30);
        assert_eq!(files(&d.join("in")), ["a.txt", "a.txt.lock"]);
    }

    #[test]
    fn a_damaged_one_is_kept_and_a_full_one_stays() {
        let d = TestDir::new("store-damaged");
        let f = d.join("a.txt");
        fs::write(&f, b"\xff\xfe").unwrap();
        assert!(matches!(read::<Lines>(&f), Stored::Damaged(_)));
        let (now, kept) = add(&f, "new").unwrap();
        assert_eq!(now.0, ["new"]);
        assert_eq!(fs::read(kept.unwrap()).unwrap(), b"\xff\xfe");
        assert!(add(&f, &"x".repeat(100)).is_err());
        assert_eq!(fs::read(&f).unwrap(), b"new");
        assert_eq!(files(&d).len(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_one_is_never_written_over() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = TestDir::new("store-busy");
        let f = d.join("a.txt");
        fs::write(&f, "old").unwrap();
        let open = || File::options().read(true).share_mode(0).open(&f).unwrap();
        let held = open();
        assert!(matches!(read::<Lines>(&f), Stored::Busy(_)));
        assert!(add(&f, "new").is_err());
        drop(held);
        assert_eq!(fs::read(&f).unwrap(), b"old");
        // For a moment only, it waits.
        let held = open();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            assert_eq!(add(&f, "new").unwrap().0.0, ["old", "new"]);
        });
    }
}
