//! Installing and updating HLAE from its official releases (research §20).
//!
//! 1. [`installed_version`]: the "HLAE" Uninstall entry's `DisplayVersion`
//!    (else "HLAE Installer"), else `HLAE.exe`'s `ProductVersion`.
//! 2. [`fetch_latest`]: GitHub's `releases/latest` for advancedfx/advancedfx.
//! 3. [`download_and_verify`]: `HLAE_Setup.exe` and its `.asc` into a temp
//!    folder; size and SHA-256 against the API, then the OpenPGP signature
//!    against the pinned keys ([`crate::pgp::HLAE_KEYS`]). A file that fails
//!    any check is deleted and never run.
//! 4. [`run_setup`]: HLAE's own setup, interactive (UAC and its wizard),
//!    only when the user asks.
//!
//! Sightline never redistributes HLAE or FFmpeg; they come from HLAE's
//! releases on the user's machine.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail, ensure};
use ring::digest;
use serde::Deserialize;

use crate::launch::quiet;
use crate::pgp;

/// GitHub's latest-release endpoint for HLAE.
pub const LATEST_URL: &str = "https://api.github.com/repos/advancedfx/advancedfx/releases/latest";
/// Where release assets are downloaded from (checked before downloading).
pub const DOWNLOAD_PREFIX: &str = "https://github.com/advancedfx/advancedfx/releases/download/";
/// The installer asset and its detached signature.
pub const SETUP_ASSET: &str = "HLAE_Setup.exe";
pub const SIGNATURE_ASSET: &str = "HLAE_Setup.exe.asc";
/// Refuse an installer bigger than this (v2.193.2 is about 8 MB).
pub const MAX_SETUP_BYTES: u64 = 256 * 1024 * 1024;
const MAX_SIGNATURE_BYTES: u64 = 64 * 1024;
pub(crate) const MAX_JSON_BYTES: u64 = 4 * 1024 * 1024;

/// The Uninstall keys HLAE's setup registers under (32-bit view first).
const UNINSTALL_ROOTS: [&str; 2] = [
    r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
];

/// A dotted version, compared number by number with trailing zeros
/// ignored: `v2.193.2` = `2.193.2.0+abc` < `2.194`.
#[derive(Clone, Debug, Eq)]
pub struct Version(pub Vec<u32>);

impl Version {
    /// `v2.193.2`, `2.193.2`, `2.193.2.0+<commit>`, `2.193.2-beta`.
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim();
        let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
        let core = s.split(['+', '-', ' ']).next()?;
        let parts = core
            .split('.')
            .map(|p| p.parse::<u32>().ok())
            .collect::<Option<Vec<_>>>()?;
        (!parts.is_empty()).then_some(Version(parts))
    }

    fn trimmed(&self) -> &[u32] {
        let n = self.0.iter().rposition(|&x| x != 0).map_or(0, |i| i + 1);
        &self.0[..n]
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.trimmed() == other.trimmed()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let n = self.0.len().max(other.0.len());
        (0..n)
            .map(|i| {
                let a = self.0.get(i).copied().unwrap_or(0);
                let b = other.0.get(i).copied().unwrap_or(0);
                a.cmp(&b)
            })
            .find(|o| o.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = self.trimmed();
        let shown = if t.len() >= 3 {
            t
        } else {
            &self.0[..self.0.len().min(3)]
        };
        let s: Vec<String> = shown.iter().map(u32::to_string).collect();
        f.write_str(&s.join("."))
    }
}

/// The oldest HLAE Sightline launches CS2 with (owner, 2026-12-06):
/// 2.191.0 added `mirv.getDemoFilePath` and `AdvancedfxFs.readDir`, which
/// Play in CS2 rests on (research §27.1, §27.3).
pub const MIN_VERSION: [u32; 3] = [2, 191, 0];

/// Is `v` at least [`MIN_VERSION`]?
pub fn new_enough(v: &Version) -> bool {
    *v >= Version(MIN_VERSION.to_vec())
}

/// Refuse an HLAE older than [`MIN_VERSION`]. The version is read from the
/// `HLAE.exe` that will run (in `hlae_dir`, which may be a configured
/// folder), and only without one from the Uninstall entries, which describe
/// the installed copy. One whose version can't be read is let through (a
/// portable copy without a version resource); CS2 then reports what's
/// missing.
pub fn check_min_version(hlae_dir: &Path) -> Result<()> {
    let found = exe_version(&hlae_dir.join("HLAE.exe")).or_else(|| {
        ["HLAE", "HLAE Installer"]
            .into_iter()
            .find_map(uninstall_version)
    });
    match found {
        Some(v) if !new_enough(&v) => Err(TooOld(v).into()),
        _ => Ok(()),
    }
}

/// The error [`check_min_version`] gives for an HLAE older than
/// [`MIN_VERSION`], so the app can offer the update (the HLAE window
/// downloads, verifies and runs HLAE's setup) wherever it refuses.
#[derive(Debug)]
pub struct TooOld(pub Version);

impl std::fmt::Display for TooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HLAE {} is too old: Sightline needs HLAE {} or later (Help > Install or update HLAE)",
            self.0,
            Version(MIN_VERSION.to_vec())
        )
    }
}

impl std::error::Error for TooOld {}

/// Whether `e` (or anything it was given context over) is [`TooOld`].
pub fn is_too_old(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<TooOld>())
}

/// The installed HLAE's version: the Uninstall entries first, then
/// `HLAE.exe`'s `ProductVersion` in `hlae_dir`. `None` if neither is found.
pub fn installed_version(hlae_dir: &Path) -> Option<Version> {
    ["HLAE", "HLAE Installer"]
        .into_iter()
        .find_map(uninstall_version)
        .or_else(|| exe_version(&hlae_dir.join("HLAE.exe")))
}

/// `DisplayVersion` of the Uninstall entry whose `DisplayName` is exactly
/// `name`.
fn uninstall_version(name: &str) -> Option<Version> {
    UNINSTALL_ROOTS.iter().find_map(|root| {
        let out = quiet("reg")
            .args(["query", root, "/s", "/f", name, "/d", "/e"])
            .output()
            .ok()?;
        let keys = reg_keys(&String::from_utf8_lossy(&out.stdout), root);
        keys.into_iter().find_map(|key| {
            let out = quiet("reg")
                .args(["query", &key, "/v", "DisplayVersion"])
                .output()
                .ok()?;
            reg_value(&String::from_utf8_lossy(&out.stdout), "DisplayVersion")
                .and_then(|v| Version::parse(&v))
        })
    })
}

/// The key lines (`HKEY_LOCAL_MACHINE\…`) in `reg query /s` output, under
/// `root` (given as `HKLM\…`).
fn reg_keys(out: &str, root: &str) -> Vec<String> {
    let tail = root.trim_start_matches("HKLM\\").to_ascii_lowercase();
    out.lines()
        .map(str::trim)
        .filter(|l| l.starts_with("HKEY_LOCAL_MACHINE\\"))
        .filter(|l| l.to_ascii_lowercase().contains(&tail))
        .map(str::to_string)
        .collect()
}

/// A `REG_SZ` value in `reg query` output.
fn reg_value(out: &str, name: &str) -> Option<String> {
    out.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(name)?;
        let (_, v) = rest.split_once("REG_SZ")?;
        let v = v.trim();
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// An exe's `ProductVersion`, read through PowerShell (the path is passed in
/// the environment, never in the command text).
fn exe_version(exe: &Path) -> Option<Version> {
    if !exe.is_file() {
        return None;
    }
    let out = quiet("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-Item -LiteralPath $env:SIGHTLINE_EXE).VersionInfo.ProductVersion",
        ])
        .env("SIGHTLINE_EXE", exe)
        .output()
        .ok()?;
    Version::parse(String::from_utf8_lossy(&out.stdout).trim())
}

/// One release asset, as the API describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// GitHub's SHA-256 of the file, when the API gives one.
    pub sha256: Option<[u8; 32]>,
    pub url: String,
}

/// The latest release: its version and the installer with its signature.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub published: String,
    pub setup: Asset,
    pub signature: Asset,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<ApiAsset>,
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
    browser_download_url: String,
}

/// Read a `releases/latest` response.
pub fn parse_release(json: &str) -> Result<Release> {
    let api: ApiRelease = serde_json::from_str(json).context("reading HLAE's release info")?;
    ensure!(
        !api.draft && !api.prerelease,
        "the latest release is a draft or pre-release"
    );
    let version = Version::parse(&api.tag_name)
        .with_context(|| format!("release tag {:?} isn't a version", api.tag_name))?;
    let find = |name: &str| -> Result<Asset> {
        let a = api
            .assets
            .iter()
            .find(|a| a.name == name)
            .with_context(|| format!("release {} has no {name}", api.tag_name))?;
        ensure!(
            a.browser_download_url.starts_with(DOWNLOAD_PREFIX),
            "{name} isn't on HLAE's GitHub releases"
        );
        let sha256 = match &a.digest {
            Some(d) => Some(parse_sha256(d).with_context(|| format!("{name}'s digest"))?),
            None => None,
        };
        Ok(Asset {
            name: a.name.clone(),
            size: a.size,
            sha256,
            url: a.browser_download_url.clone(),
        })
    };
    Ok(Release {
        tag: api.tag_name.clone(),
        version,
        published: api.published_at.clone().unwrap_or_default(),
        setup: find(SETUP_ASSET)?,
        signature: find(SIGNATURE_ASSET)?,
    })
}

/// `sha256:<64 hex>`.
///
/// Read as bytes: anything but 64 hex digits (either case), such as a sign or
/// a non-ASCII character, is an error, never a panic.
pub(crate) fn parse_sha256(d: &str) -> Result<[u8; 32]> {
    let hex = d
        .strip_prefix("sha256:")
        .context("not a sha256 digest")?
        .as_bytes();
    ensure!(hex.len() == 64, "bad sha256 length");
    let digit = |b: u8| char::from(b).to_digit(16).context("bad hex");
    let mut out = [0; 32];
    let (pairs, _) = hex.as_chunks::<2>();
    for (o, &[hi, lo]) in out.iter_mut().zip(pairs) {
        *o = u8::try_from((digit(hi)? << 4) | digit(lo)?)?;
    }
    Ok(out)
}

pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("Sightline/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

/// Ask GitHub for HLAE's latest release.
pub fn fetch_latest() -> Result<Release> {
    let mut resp = agent(Duration::from_secs(30))
        .get(LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("asking GitHub for HLAE's latest release")?;
    let json = resp
        .body_mut()
        .with_config()
        .limit(MAX_JSON_BYTES)
        .read_to_string()
        .context("reading HLAE's release info")?;
    parse_release(&json)
}

/// What to offer, from the installed and latest versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Not installed: offer Install.
    Install,
    /// Older than the latest: offer Update.
    Update,
    /// The latest (or newer): nothing to do (Repair stays available).
    UpToDate,
}

pub fn offer(installed: Option<&Version>, latest: &Version) -> Offer {
    match installed {
        None => Offer::Install,
        Some(v) if v < latest => Offer::Update,
        Some(_) => Offer::UpToDate,
    }
}

/// `%TEMP%\Sightline\hlae-<version>`.
pub fn download_dir(version: &Version) -> PathBuf {
    std::env::temp_dir()
        .join("Sightline")
        .join(format!("hlae-{version}"))
}

/// A verified installer, ready to run.
#[derive(Clone, Debug, PartialEq)]
pub struct Verified {
    pub setup: PathBuf,
    /// The fingerprint of the key that signed it.
    pub key: String,
}

/// Download progress: bytes so far and the expected total.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// Download the release's installer and signature into `dir` and check
/// both. On any failure nothing runnable is left behind.
pub fn download_and_verify(
    release: &Release,
    dir: &Path,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<Verified> {
    ensure!(
        release.setup.size > 0 && release.setup.size <= MAX_SETUP_BYTES,
        "the installer's size ({} bytes) is out of range",
        release.setup.size
    );
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let agent = agent(Duration::from_secs(30 * 60));

    // The signature first: it is small.
    let mut resp = agent
        .get(&release.signature.url)
        .call()
        .context("downloading the installer's signature")?;
    let asc = resp
        .body_mut()
        .with_config()
        .limit(MAX_SIGNATURE_BYTES)
        .read_to_vec()
        .context("reading the installer's signature")?;
    check_size_and_hash(&asc, &release.signature)?;
    let asc = String::from_utf8(asc).context("the signature isn't text")?;

    let setup = dir.join(SETUP_ASSET);
    let part = dir.join(format!("{SETUP_ASSET}.part"));
    let _ = fs::remove_file(&setup);
    let result = (|| -> Result<String> {
        let resp = agent
            .get(&release.setup.url)
            .call()
            .context("downloading HLAE_Setup.exe")?;
        let mut body = resp
            .into_body()
            .into_with_config()
            .limit(MAX_SETUP_BYTES)
            .reader();
        let mut file =
            fs::File::create(&part).with_context(|| format!("creating {}", part.display()))?;
        let mut sha = digest::Context::new(&digest::SHA256);
        let mut got = 0u64;
        let mut buf = vec![0; 256 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            let n = body.read(&mut buf).context("downloading HLAE_Setup.exe")?;
            if n == 0 {
                break;
            }
            got += n as u64;
            ensure!(
                got <= release.setup.size,
                "the download is bigger than GitHub said"
            );
            sha.update(&buf[..n]);
            file.write_all(&buf[..n]).context("saving HLAE_Setup.exe")?;
            progress(got, release.setup.size);
        }
        file.sync_all().ok();
        drop(file);
        ensure!(
            got == release.setup.size,
            "downloaded {got} bytes, GitHub said {}",
            release.setup.size
        );
        if let Some(want) = release.setup.sha256 {
            ensure!(
                sha.finish().as_ref() == want,
                "HLAE_Setup.exe's SHA-256 doesn't match GitHub's"
            );
        }
        // The signature, over the file as saved.
        let file = fs::File::open(&part).context("reopening HLAE_Setup.exe")?;
        let key = pgp::verify_reader(file, &asc, pgp::HLAE_KEYS, unix_now())
            .context("HLAE_Setup.exe's signature didn't verify")?;
        fs::rename(&part, &setup).context("keeping HLAE_Setup.exe")?;
        Ok(key)
    })();
    match result {
        Ok(key) => Ok(Verified { setup, key }),
        Err(e) => {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(&setup);
            Err(e)
        }
    }
}

pub(crate) fn check_size_and_hash(bytes: &[u8], asset: &Asset) -> Result<()> {
    ensure!(
        bytes.len() as u64 == asset.size,
        "{} is {} bytes, GitHub said {}",
        asset.name,
        bytes.len(),
        asset.size
    );
    if let Some(want) = asset.sha256 {
        ensure!(
            digest::digest(&digest::SHA256, bytes).as_ref() == want,
            "{}'s SHA-256 doesn't match GitHub's",
            asset.name
        );
    }
    Ok(())
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Run a verified installer and wait for it. HLAE's setup asks for admin
/// rights itself; if Windows says the exe needs elevation to start
/// (`ERROR_ELEVATION_REQUIRED`), it is started through the shell instead,
/// which shows UAC.
pub fn run_setup(verified: &Verified) -> Result<Option<i32>> {
    match Command::new(&verified.setup).status() {
        Ok(s) => Ok(s.code()),
        Err(e) if e.raw_os_error() == Some(740) => {
            let s = quiet("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "$p = Start-Process -FilePath $env:SIGHTLINE_SETUP -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
                ])
                .env("SIGHTLINE_SETUP", &verified.setup)
                .status()
                .context("starting HLAE's setup")?;
            Ok(s.code())
        }
        Err(e) => Err(e).context("starting HLAE's setup"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn the_minimum_hlae_is_2_191() {
        let v = |s| Version::parse(s).unwrap();
        assert!(!new_enough(&v("2.190.9")));
        assert!(new_enough(&v("2.191.0")));
        assert!(new_enough(&v("2.191")));
        assert!(new_enough(&v("2.193.2.0")));
        assert!(new_enough(&v("3.0.0")));
        // The refusal is typed, so the app can offer the update, even under
        // added context.
        let e = anyhow::Error::new(TooOld(v("2.190.0"))).context("Play in CS2");
        assert!(is_too_old(&e));
        assert!(format!("{e:#}").contains("HLAE 2.190.0 is too old"));
        assert!(!is_too_old(&anyhow::anyhow!("HLAE not found")));
    }

    #[test]
    fn a_digest_that_is_not_64_hex_digits_is_an_error_never_a_panic() {
        let ok = "ab".repeat(32);
        assert_eq!(parse_sha256(&format!("sha256:{ok}")).unwrap(), [0xab; 32]);
        let upper = ok.to_ascii_uppercase();
        assert_eq!(
            parse_sha256(&format!("sha256:{upper}")).unwrap(),
            [0xab; 32]
        );
        let zeros = |n: usize| "0".repeat(n);
        // Each is 64 bytes after the prefix.
        for hex in [
            format!("\u{20ac}{}", zeros(61)),
            format!("0\u{20ac}{}", zeros(60)),
            "\u{e9}".repeat(32),
            format!("+f{}", zeros(62)),
            format!("{} f", zeros(62)),
            format!("{}0g", zeros(62)),
        ] {
            assert_eq!(hex.len(), 64, "{hex}");
            assert!(parse_sha256(&format!("sha256:{hex}")).is_err(), "{hex}");
        }
        assert!(parse_sha256(&format!("sha256:{}", zeros(63))).is_err());
        assert!(parse_sha256(&format!("sha512:{ok}")).is_err());
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn versions() {
        assert_eq!(v("v2.193.2"), v("2.193.2.0+d732556b"));
        assert!(v("2.193.2") < v("2.194"));
        assert!(v("2.180.1") < v("v2.193.2"));
        assert!(v("2.193.10") > v("2.193.9"));
        assert_eq!(v("2.193.2.0").to_string(), "2.193.2");
        assert_eq!(v("3").to_string(), "3");
        assert_eq!(v("2.193.2-beta").to_string(), "2.193.2");
        assert!(Version::parse("").is_none());
        assert!(Version::parse("latest").is_none());
        assert_eq!(offer(None, &v("2.193.2")), Offer::Install);
        assert_eq!(offer(Some(&v("2.180.1")), &v("2.193.2")), Offer::Update);
        assert_eq!(offer(Some(&v("2.193.2.0")), &v("2.193.2")), Offer::UpToDate);
        assert_eq!(offer(Some(&v("2.200")), &v("2.193.2")), Offer::UpToDate);
    }

    /// A made-up release in the API's shape.
    fn release_json(url: &str, digest: &str) -> String {
        format!(
            r#"{{"tag_name":"v9.8.7","published_at":"2026-01-02T03:04:05Z","draft":false,
            "prerelease":false,"immutable":true,"assets":[
            {{"name":"HLAE_Setup.exe","size":123,"digest":"{digest}","browser_download_url":"{url}HLAE_Setup.exe"}},
            {{"name":"HLAE_Setup.exe.asc","size":45,"browser_download_url":"{url}HLAE_Setup.exe.asc"}},
            {{"name":"hlae_9_8_7.zip","size":1,"browser_download_url":"{url}hlae_9_8_7.zip"}}]}}"#
        )
    }

    #[test]
    fn reads_the_release() {
        let digest = format!("sha256:{}", "ab".repeat(32));
        let r = parse_release(&release_json(
            "https://github.com/advancedfx/advancedfx/releases/download/v9.8.7/",
            &digest,
        ))
        .unwrap();
        assert_eq!(r.version, v("9.8.7"));
        assert_eq!(r.setup.size, 123);
        assert_eq!(r.setup.sha256, Some([0xab; 32]));
        assert_eq!(r.signature.sha256, None);
        assert!(r.signature.url.ends_with(".asc"));
        // Assets anywhere else are refused.
        let bad = release_json("https://example.com/", &digest);
        assert!(parse_release(&bad).is_err());
        // A malformed digest is refused.
        let bad = release_json(
            "https://github.com/advancedfx/advancedfx/releases/download/v9.8.7/",
            "md5:00",
        );
        assert!(parse_release(&bad).is_err());
    }

    #[test]
    fn reads_reg_output() {
        let out = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{E9E340C5-CFC3-430E-95D9-2BE90B3BAF8A}\r\n    DisplayName    REG_SZ    HLAE\r\n\r\nEnd of search: 1 match(es) found.\r\n";
        assert_eq!(
            reg_keys(out, UNINSTALL_ROOTS[0]),
            vec![
                "HKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{E9E340C5-CFC3-430E-95D9-2BE90B3BAF8A}"
            ]
        );
        assert!(reg_keys(out, UNINSTALL_ROOTS[1]).is_empty());
        let out = "\r\nHKEY_LOCAL_MACHINE\\…\r\n    DisplayVersion    REG_SZ    2.193.2\r\n";
        assert_eq!(reg_value(out, "DisplayVersion").as_deref(), Some("2.193.2"));
        assert_eq!(reg_value(out, "DisplayName"), None);
    }

    #[test]
    fn size_and_hash_checks() {
        let data = b"made-up signature";
        let mut a = Asset {
            name: "x.asc".into(),
            size: data.len() as u64,
            sha256: None,
            url: String::new(),
        };
        assert!(check_size_and_hash(data, &a).is_ok());
        let mut h = [0; 32];
        h.copy_from_slice(digest::digest(&digest::SHA256, data).as_ref());
        a.sha256 = Some(h);
        assert!(check_size_and_hash(data, &a).is_ok());
        h[0] ^= 1;
        a.sha256 = Some(h);
        assert!(check_size_and_hash(data, &a).is_err());
        a.sha256 = None;
        a.size += 1;
        assert!(check_size_and_hash(data, &a).is_err());
    }

    /// Prints the installed HLAE's version (this machine's registry).
    #[test]
    #[ignore]
    fn reads_the_installed_version() {
        let v = installed_version(Path::new(crate::launch::DEFAULT_HLAE_DIR));
        println!("installed HLAE: {v:?}");
        assert!(v.is_some());
    }

    /// Downloads the real latest release into a temp folder and verifies
    /// it, without running it. Needs the internet; run with `--ignored`.
    #[test]
    #[ignore]
    fn downloads_and_verifies_the_latest_release() {
        let release = fetch_latest().unwrap();
        let dir = TestDir::new("hlae-download");
        let mut last = 0;
        let verified = download_and_verify(
            &release,
            &dir,
            &mut |got, _| last = got,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(last, release.setup.size);
        assert_eq!(verified.key, "7707F41879766E341A2499D360C1592755AE313F");
        assert!(verified.setup.is_file());
        println!(
            "{} {} bytes, verified by {}",
            release.tag, release.setup.size, verified.key
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
