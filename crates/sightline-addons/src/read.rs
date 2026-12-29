//! Reading files that others may have written: at most so many bytes, never
//! through a link, and with "not now" told apart from "not there" and from
//! "damaged" (research §38).

use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::unpack::points_elsewhere;

/// Why a file gave nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cant {
    /// Nothing is there.
    Missing,
    /// Something is there, but Windows doesn't give it out right now.
    Busy(String),
    /// It is there and can't be used: too big, a link, not a file.
    Bad(String),
}

impl Cant {
    /// In plain words, as the end of a sentence.
    pub fn why(&self) -> &str {
        match self {
            Cant::Missing => "it isn't there",
            Cant::Busy(why) | Cant::Bad(why) => why,
        }
    }

    fn from(e: &std::io::Error) -> Cant {
        match e.kind() {
            // A folder on the way that isn't one is as good as nothing there.
            ErrorKind::NotFound | ErrorKind::NotADirectory => Cant::Missing,
            _ => Cant::Busy(format!("it can't be read right now ({e})")),
        }
    }
}

/// Size and time of an ordinary file. Both are what tells one content from
/// another without reading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub len: u64,
    pub changed: SystemTime,
}

/// The [`Stamp`] of an ordinary file, not a link.
pub fn stamp(file: &Path) -> Result<Stamp, Cant> {
    let m = fs::symlink_metadata(file).map_err(|e| Cant::from(&e))?;
    if points_elsewhere(&m) {
        return Err(Cant::Bad("it is a link".into()));
    }
    if !m.is_file() {
        return Err(Cant::Bad("it isn't a file".into()));
    }
    let changed = m.modified().map_err(|e| Cant::from(&e))?;
    let len = m.len();
    Ok(Stamp { len, changed })
}

/// The whole of an ordinary file of at most `max` bytes, however much it
/// grows meanwhile.
pub fn small(file: &Path, max: u64) -> Result<Vec<u8>, Cant> {
    let too_big = || Cant::Bad(format!("it is bigger than {}", size(max)));
    if stamp(file)?.len > max {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    File::open(file)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| Cant::from(&e))?;
    if bytes.len() as u64 > max {
        return Err(too_big());
    }
    Ok(bytes)
}

/// 1024 bytes and up: "64 KB", "1 GB".
pub fn size(bytes: u64) -> String {
    let mut n = bytes;
    let mut units = ["bytes", "KB", "MB", "GB"].into_iter().peekable();
    while n >= 1024 && n.is_multiple_of(1024) && units.len() > 1 {
        n /= 1024;
        units.next();
    }
    format!("{n} {}", units.next().unwrap_or_default())
}

/// `inside` (plain names with `/`) below `root`, if nothing on the way below
/// `root` is a link and something is there. `root` itself is the caller's.
pub fn below(root: &Path, inside: &str) -> Result<PathBuf, Cant> {
    if let Err(e) = crate::text::check_path(inside) {
        return Err(Cant::Bad(e.to_string()));
    }
    let mut at = root.to_path_buf();
    for part in inside.split('/') {
        at.push(part);
        let m = fs::symlink_metadata(&at).map_err(|e| Cant::from(&e))?;
        if points_elsewhere(&m) {
            return Err(Cant::Bad("there is a link on the way to it".into()));
        }
    }
    Ok(at)
}

/// A folder's entries that aren't links, by name. Looks at no more than
/// `most`; the second value says whether there were more.
pub fn entries(dir: &Path, most: usize) -> Result<(Vec<(String, Metadata)>, bool), Cant> {
    let m = fs::symlink_metadata(dir).map_err(|e| Cant::from(&e))?;
    if points_elsewhere(&m) {
        return Err(Cant::Bad("it is a link".into()));
    }
    let mut all = Vec::new();
    let mut more = false;
    for (n, e) in fs::read_dir(dir).map_err(|e| Cant::from(&e))?.enumerate() {
        if n == most {
            more = true;
            break;
        }
        // One that goes away meanwhile, or has a name that isn't text.
        let Ok(e) = e else { continue };
        let (Ok(m), Ok(name)) = (e.metadata(), e.file_name().into_string()) else {
            continue;
        };
        if !points_elsewhere(&m) {
            all.push((name, m));
        }
    }
    all.sort_by(|a, b| a.0.cmp(&b.0));
    Ok((all, more))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::TestDir;

    /// `mklink /J` needs no rights, unlike a symbolic link.
    pub fn junction(at: &Path, to: &Path) {
        let done = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            // It takes a `/` for an option.
            .args([at, to].map(|p| p.components().collect::<PathBuf>()))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(done.success());
    }

    #[test]
    fn missing_busy_and_bad_are_three_things() {
        let d = TestDir::new("read");
        let f = d.join("a.json");
        assert_eq!(small(&f, 4), Err(Cant::Missing));
        assert_eq!(small(&f.join("x"), 4), Err(Cant::Missing));
        fs::write(&f, "1234").unwrap();
        assert_eq!(small(&f, 4).unwrap(), b"1234");
        assert_eq!(small(&f.join("x"), 4), Err(Cant::Missing));
        assert_eq!(small(&f, 3).unwrap_err().why(), "it is bigger than 3 bytes");
        assert!(matches!(small(&d, 4), Err(Cant::Bad(_))));
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = File::options().read(true).share_mode(0).open(&f).unwrap();
            assert!(matches!(small(&f, 4), Err(Cant::Busy(_))));
        }
    }

    #[test]
    fn sizes_are_said_shortly() {
        let of = |n| size(n);
        assert_eq!(of(300), "300 bytes");
        assert_eq!(of(64 << 10), "64 KB");
        assert_eq!(of(1 << 30), "1 GB");
        assert_eq!(of(2048 << 30), "2048 GB");
    }

    #[test]
    fn nothing_goes_through_a_link() {
        let d = TestDir::new("read-links");
        let real = d.join("real");
        fs::create_dir_all(real.join("in")).unwrap();
        fs::write(real.join("in/a.txt"), "x").unwrap();
        assert!(below(&d, "real/in/a.txt").unwrap().is_file());
        assert_eq!(below(&d, "real/in/b.txt"), Err(Cant::Missing));
        for bad in ["../x", "C:/x", "real\\in", ""] {
            assert!(matches!(below(&d, bad), Err(Cant::Bad(_))), "{bad}");
        }
        junction(&d.join("link"), &real);
        assert!(matches!(below(&d, "link/in/a.txt"), Err(Cant::Bad(_))));
        assert!(matches!(entries(&d.join("link"), 9), Err(Cant::Bad(_))));
        let (all, more) = entries(&d, 9).unwrap();
        assert_eq!((all.len(), more), (1, false));
        assert_eq!(all[0].0, "real");
        fs::write(d.join("z"), "").unwrap();
        assert!(entries(&d, 1).unwrap().1);
    }
}
