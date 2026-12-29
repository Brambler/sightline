//! Getting a package: from a file or over `https`, checked by size and
//! SHA-256 while it is copied.
//!
//! `reshade`, `update` and `self_update` in `sightline-hlae` each have a
//! version of this of their own; they can move here one at a time.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use ring::digest;

/// What a cancelled job says.
pub const CANCELLED: &str = "Cancelled";

/// Where a package is.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    File(PathBuf),
    Web(String),
}

/// The internet, or a stand-in for it.
pub trait Web: Send + Sync {
    /// A small text, at most `max` bytes. `None` when there is no such page.
    fn text(&self, url: &str, max: u64) -> Result<Option<String>>;
    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>>;
}

/// The real one: `https` only, also after a redirect.
pub struct Internet;

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent("Sightline")
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

impl Web for Internet {
    fn text(&self, url: &str, max: u64) -> Result<Option<String>> {
        let got = agent(Duration::from_secs(30))
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .call();
        let mut resp = match got {
            Err(ureq::Error::StatusCode(404)) => return Ok(None),
            Err(ureq::Error::StatusCode(code)) if too_often(code) => bail!(TOO_OFTEN),
            other => other.context("asking GitHub")?,
        };
        let text = resp.body_mut().with_config().limit(max).read_to_string();
        Ok(Some(text.context("reading GitHub's answer")?))
    }

    fn open(&self, url: &str) -> Result<Box<dyn Read + Send>> {
        let resp = agent(Duration::from_secs(30 * 60))
            .get(url)
            .call()
            .context("downloading the add-on")?;
        // The caller counts the bytes; ureq's own limit is 10 MB.
        Ok(Box::new(
            resp.into_body().into_with_config().limit(u64::MAX).reader(),
        ))
    }
}

/// GitHub answers one address 60 times an hour without an account, then with
/// [one of these](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api).
fn too_often(code: u16) -> bool {
    matches!(code, 403 | 429)
}

const TOO_OFTEN: &str = "GitHub has had too many questions from your internet connection and \
     answers no more for now. Try again in an hour.";

/// `sha256` in lower case; refused unless it is 64 hex digits.
pub fn check_sha256(sha256: &str) -> Result<String> {
    ensure!(
        sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
        "that isn't a SHA-256"
    );
    Ok(sha256.to_ascii_lowercase())
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Exactly `N` bytes in hex.
pub fn unhex<const N: usize>(hex: &[u8]) -> Option<[u8; N]> {
    let digit = |b: u8| char::from(b).to_digit(16);
    let mut out = [0; N];
    if hex.len() != 2 * N {
        return None;
    }
    for (o, two) in out.iter_mut().zip(hex.as_chunks::<2>().0) {
        *o = (digit(two[0])? * 16 + digit(two[1])?) as u8;
    }
    Some(out)
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}

/// A file's size and SHA-256.
pub fn hash_file(path: &Path) -> Result<(u64, String)> {
    let mut f = fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    sum_of(&mut f).with_context(|| format!("reading {}", path.display()))
}

/// The size and SHA-256 of all that `from` gives.
pub(crate) fn sum_of(from: &mut dyn Read) -> std::io::Result<(u64, String)> {
    let mut sha = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 256 * 1024];
    let mut n = 0;
    loop {
        let k = from.read(&mut buf)?;
        if k == 0 {
            return Ok((n, hex(sha.finish().as_ref())));
        }
        n += k as u64;
        sha.update(&buf[..k]);
    }
}

/// Copy `from` to the new file `to`. An error unless it has exactly this size
/// and hash; what is there then is the caller's to delete, with the folder it
/// made for it.
pub fn fetch(
    from: &Place,
    web: &dyn Web,
    (size, sha256): (u64, &str),
    to: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let mut reader: Box<dyn Read + Send> = match from {
        Place::File(p) => {
            Box::new(fs::File::open(p).with_context(|| format!("opening {}", p.display()))?)
        }
        Place::Web(url) => web.open(url)?,
    };
    copy(&mut *reader, size, sha256, to, cancel, progress)
}

fn copy(
    from: &mut dyn Read,
    size: u64,
    sha256: &str,
    to: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let mut file = fs::File::create_new(to).with_context(|| format!("writing {}", to.display()))?;
    let mut sha = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 256 * 1024];
    let mut got = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!(CANCELLED);
        }
        let n = from
            .read(&mut buf)
            .context("The download stopped. Try again")?;
        if n == 0 {
            break;
        }
        got += n as u64;
        ensure!(
            got <= size,
            "The download is bigger than it should be, so it wasn't used."
        );
        sha.update(&buf[..n]);
        file.write_all(&buf[..n])
            .with_context(|| format!("writing {}", to.display()))?;
        progress(got, size);
    }
    file.sync_all().ok();
    ensure!(
        got == size,
        "The download is incomplete ({got} of {size} bytes). Try again."
    );
    ensure!(
        hex(sha.finish().as_ref()) == sha256,
        "The download isn't the file it should be, so it wasn't used."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_many_questions_are_told_apart_from_other_trouble() {
        assert!(too_often(403) && too_often(429));
        for code in [401, 404, 500, 503] {
            assert!(!too_often(code), "{code}");
        }
    }
}
