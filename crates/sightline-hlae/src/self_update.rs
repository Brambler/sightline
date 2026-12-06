//! Sightline's own updates, from its GitHub releases (research §20.7).
//!
//! The release workflow (`.github/workflows/release.yml`) publishes
//! `Sightline-<version>-x64.msi` and `Sightline-<version>-x64.msi.sha256`
//! (`"<lowercase hex>  <msi name>"`, ASCII, no newline) on a tag `v<version>`.
//! GitHub's API gives each asset's SHA-256 as `digest`.
//!
//! - [`fetch_latest`] asks the API for the latest release and reads it with
//!   [`parse_release`]: drafts and pre-releases are refused, both files must
//!   be on Sightline's releases, and the MSI must have GitHub's digest.
//! - [`download_and_verify`] downloads the `.sha256` file and the MSI into
//!   `%TEMP%\Sightline\sightline-<version>\`. The MSI's size must be GitHub's,
//!   its SHA-256 must be GitHub's, and the `.sha256` file must name the MSI
//!   with the same hash. Nothing is left behind on a failure.
//! - [`start_install`] starts a hidden PowerShell that waits for Sightline to
//!   exit, runs `msiexec /i <msi> /passive /norestart /l*v <log>` elevated
//!   (Windows shows UAC), and starts Sightline again unless the installer
//!   started a reboot. The caller exits right after.
//!
//! There is no signature yet: the hash checks guard against a broken or
//! swapped download on the way, not against a compromised release.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use ring::digest;
use serde::Deserialize;

use crate::launch::quiet;
use crate::update::{Asset, MAX_JSON_BYTES, Version, agent, check_size_and_hash, parse_sha256};

/// GitHub's API for Sightline's latest release.
pub const LATEST_URL: &str = "https://api.github.com/repos/Brambler/sightline/releases/latest";
/// Every asset's download URL must start with this.
pub const DOWNLOAD_PREFIX: &str = "https://github.com/Brambler/sightline/releases/download/";
/// Sightline's releases page, for the user to read for themselves.
pub const RELEASES_PAGE: &str = "https://github.com/Brambler/sightline/releases";
/// The largest MSI Sightline will download (0.1.2's is about 29 MB).
pub const MAX_MSI_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SHA_FILE_BYTES: u64 = 4096;
/// Release notes longer than this are cut (the page has them all).
const MAX_NOTES_CHARS: usize = 4000;

/// MSI exit codes that mean it installed (research §20.7):
/// `ERROR_SUCCESS`, `ERROR_SUCCESS_REBOOT_INITIATED`,
/// `ERROR_SUCCESS_REBOOT_REQUIRED`.
pub const MSI_SUCCESS: [i32; 3] = [0, 1641, 3010];

/// Sightline's latest release.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub published: String,
    /// The release's page on GitHub (its notes).
    pub page: String,
    /// The release notes as written (Markdown), cut to `MAX_NOTES_CHARS`.
    pub notes: String,
    pub msi: Asset,
    /// The `.sha256` file published beside the MSI.
    pub sha_file: Asset,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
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
    let api: ApiRelease = serde_json::from_str(json).context("reading Sightline's release info")?;
    ensure!(
        !api.draft && !api.prerelease,
        "the latest release is a draft or pre-release"
    );
    let version = Version::parse(&api.tag_name)
        .with_context(|| format!("release tag {:?} isn't a version", api.tag_name))?;
    let asset = |a: &ApiAsset| -> Result<Asset> {
        ensure!(
            a.browser_download_url.starts_with(DOWNLOAD_PREFIX),
            "{} isn't on Sightline's GitHub releases",
            a.name
        );
        let sha256 = match &a.digest {
            Some(d) => Some(parse_sha256(d).with_context(|| format!("{}'s digest", a.name))?),
            None => None,
        };
        Ok(Asset {
            name: a.name.clone(),
            size: a.size,
            sha256,
            url: a.browser_download_url.clone(),
        })
    };
    let mut msis = api
        .assets
        .iter()
        .filter(|a| a.name.starts_with("Sightline-") && a.name.ends_with("-x64.msi"));
    let msi = msis
        .next()
        .with_context(|| format!("release {} has no Sightline MSI", api.tag_name))?;
    ensure!(
        msis.next().is_none(),
        "release {} has more than one MSI",
        api.tag_name
    );
    let msi = asset(msi)?;
    ensure!(
        msi.sha256.is_some(),
        "GitHub gives no SHA-256 for {}",
        msi.name
    );
    let sha_name = format!("{}.sha256", msi.name);
    let sha_file = api
        .assets
        .iter()
        .find(|a| a.name == sha_name)
        .with_context(|| format!("release {} has no {sha_name}", api.tag_name))?;
    let sha_file = asset(sha_file)?;
    let page = api
        .html_url
        .filter(|u| u.starts_with(RELEASES_PAGE))
        .unwrap_or_else(|| RELEASES_PAGE.to_owned());
    let mut notes = api.body.unwrap_or_default();
    if let Some((cut, _)) = notes.char_indices().nth(MAX_NOTES_CHARS) {
        notes.truncate(cut);
        notes.push('…');
    }
    Ok(Release {
        tag: api.tag_name,
        version,
        published: api.published_at.unwrap_or_default(),
        page,
        notes,
        msi,
        sha_file,
    })
}

/// Ask GitHub for Sightline's latest release.
pub fn fetch_latest() -> Result<Release> {
    let mut resp = agent(Duration::from_secs(30))
        .get(LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("asking GitHub for Sightline's latest release")?;
    let json = resp
        .body_mut()
        .with_config()
        .limit(MAX_JSON_BYTES)
        .read_to_string()
        .context("reading Sightline's release info")?;
    parse_release(&json)
}

/// Is `latest` newer than the running `current`?
pub fn is_newer(current: &Version, latest: &Version) -> bool {
    latest > current
}

/// Read a `.sha256` file: `<64 hex>  <file name>` (a `*` before the name,
/// sha256sum's binary mark, is allowed). The name must be `msi_name`.
pub fn parse_sha_file(text: &str, msi_name: &str) -> Result<[u8; 32]> {
    let mut parts = text.split_whitespace();
    let hex = parts.next().context("the .sha256 file is empty")?;
    let name = parts.next().context("the .sha256 file names no file")?;
    ensure!(
        parts.next().is_none(),
        "the .sha256 file has more than one line"
    );
    let name = name.strip_prefix('*').unwrap_or(name);
    ensure!(
        name == msi_name,
        "the .sha256 file is for {name}, not {msi_name}"
    );
    parse_sha256(&format!("sha256:{}", hex.to_ascii_lowercase())).context("the .sha256 file's hash")
}

/// `%TEMP%\Sightline\sightline-<version>`.
pub fn download_dir(version: &Version) -> PathBuf {
    std::env::temp_dir()
        .join("Sightline")
        .join(format!("sightline-{version}"))
}

/// The installer's log for a version, in its download folder.
pub fn install_log(version: &Version) -> PathBuf {
    download_dir(version).join("install.log")
}

/// Download progress: bytes so far and the expected total.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// Download the release's `.sha256` file and MSI into `dir` and check both.
/// Returns the MSI's path. On any failure nothing is left behind.
pub fn download_and_verify(
    release: &Release,
    dir: &Path,
    progress: Progress<'_>,
    cancel: &AtomicBool,
) -> Result<PathBuf> {
    let size = release.msi.size;
    ensure!(
        size > 0 && size <= MAX_MSI_BYTES,
        "the installer's size ({size} bytes) is out of range"
    );
    let want = release
        .msi
        .sha256
        .context("GitHub gives no SHA-256 for the installer")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let agent = agent(Duration::from_secs(30 * 60));

    // The .sha256 file first: it is small.
    let mut resp = agent
        .get(&release.sha_file.url)
        .call()
        .context("downloading the installer's .sha256 file")?;
    let sha_file = resp
        .body_mut()
        .with_config()
        .limit(MAX_SHA_FILE_BYTES)
        .read_to_vec()
        .context("reading the installer's .sha256 file")?;
    check_size_and_hash(&sha_file, &release.sha_file)?;
    let sha_file = String::from_utf8(sha_file).context("the .sha256 file isn't text")?;
    ensure!(
        parse_sha_file(&sha_file, &release.msi.name)? == want,
        "the .sha256 file and GitHub disagree about the installer's SHA-256"
    );

    let msi = dir.join(&release.msi.name);
    let part = dir.join(format!("{}.part", release.msi.name));
    let _ = fs::remove_file(&msi);
    let result = (|| -> Result<()> {
        let resp = agent
            .get(&release.msi.url)
            .call()
            .context("downloading the installer")?;
        let mut body = resp
            .into_body()
            .into_with_config()
            .limit(MAX_MSI_BYTES)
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
            let n = body.read(&mut buf).context("downloading the installer")?;
            if n == 0 {
                break;
            }
            got += n as u64;
            ensure!(got <= size, "the download is bigger than GitHub said");
            sha.update(&buf[..n]);
            file.write_all(&buf[..n]).context("saving the installer")?;
            progress(got, size);
        }
        file.sync_all().ok();
        drop(file);
        ensure!(got == size, "downloaded {got} bytes, GitHub said {size}");
        ensure!(
            sha.finish().as_ref() == want,
            "the installer's SHA-256 doesn't match GitHub's"
        );
        fs::rename(&part, &msi).context("keeping the installer")?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(msi),
        Err(e) => {
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(&msi);
            Err(e)
        }
    }
}

/// The PowerShell the install helper runs. Paths and the process id come in
/// environment variables, never in the script text. `Start-Process
/// -ArgumentList` doesn't quote its items, so the paths are quoted here.
/// `-Verb RunAs` makes Windows ask for admin rights (UAC) before msiexec
/// starts; if the user says no, Sightline is started again as it was.
const HELPER_SCRIPT: &str = r#"
$ErrorActionPreference = 'Continue'
Wait-Process -Id ([int]$env:SIGHTLINE_PID) -Timeout 120 -ErrorAction SilentlyContinue
$code = -1
try {
  $msiArgs = @('/i', ('"' + $env:SIGHTLINE_MSI + '"'), '/passive', '/norestart', '/l*v', ('"' + $env:SIGHTLINE_MSI_LOG + '"'))
  $p = Start-Process -FilePath 'msiexec.exe' -ArgumentList $msiArgs -Verb RunAs -Wait -PassThru
  $code = $p.ExitCode
} catch {}
if ($code -ne 1641) { Start-Process -FilePath $env:SIGHTLINE_EXE }
"#;

/// Start the install helper for a verified MSI. It waits for this process to
/// exit, so the caller should exit right after. `exe` is started again once
/// msiexec ends (also when it fails or UAC is declined), unless the
/// installer started a reboot.
pub fn start_install(msi: &Path, log: &Path, exe: &Path) -> Result<()> {
    ensure!(msi.is_file(), "the installer {} is missing", msi.display());
    quiet("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            HELPER_SCRIPT,
        ])
        .env("SIGHTLINE_PID", std::process::id().to_string())
        .env("SIGHTLINE_MSI", msi)
        .env("SIGHTLINE_MSI_LOG", log)
        .env("SIGHTLINE_EXE", exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the installer")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sha_file_whose_hash_is_not_hex_is_an_error_never_a_panic() {
        let name = "Sightline-9.9.9-x64.msi";
        for hash in [
            format!("\u{20ac}{}", "0".repeat(61)),
            format!("+f{}", "0".repeat(62)),
        ] {
            assert!(
                parse_sha_file(&format!("{hash}  {name}\n"), name).is_err(),
                "{hash}"
            );
        }
    }

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    const HASH: &str = "541b9c90aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa862f";

    /// A made-up release in the API's shape.
    fn release_json(prefix: &str, digest: Option<&str>, extra: &str) -> String {
        let digest = digest.map_or(String::new(), |d| format!(r#""digest":"{d}","#));
        format!(
            r#"{{"tag_name":"v0.1.3","published_at":"2026-12-04T10:00:00Z","draft":false,
            "prerelease":false,"html_url":"https://github.com/Brambler/sightline/releases/tag/v0.1.3",
            "body":"Fixes.","assets":[
            {{"name":"Sightline-0.1.3-x64.msi","size":29900800,{digest}"browser_download_url":"{prefix}v0.1.3/Sightline-0.1.3-x64.msi"}},
            {{"name":"Sightline-0.1.3-x64.msi.sha256","size":89,"digest":"sha256:{}","browser_download_url":"{prefix}v0.1.3/Sightline-0.1.3-x64.msi.sha256"}}
            {extra}]}}"#,
            "cd".repeat(32)
        )
    }

    #[test]
    fn reads_the_release() {
        let digest = format!("sha256:{HASH}");
        let r = parse_release(&release_json(DOWNLOAD_PREFIX, Some(&digest), "")).unwrap();
        assert_eq!(r.version, v("0.1.3"));
        assert_eq!(r.tag, "v0.1.3");
        assert_eq!(r.msi.name, "Sightline-0.1.3-x64.msi");
        assert_eq!(r.msi.size, 29_900_800);
        assert_eq!(r.msi.sha256.unwrap()[0], 0x54);
        assert_eq!(r.sha_file.name, "Sightline-0.1.3-x64.msi.sha256");
        assert_eq!(r.sha_file.size, 89);
        assert_eq!(
            r.page,
            "https://github.com/Brambler/sightline/releases/tag/v0.1.3"
        );
        assert_eq!(r.notes, "Fixes.");
        assert_eq!(r.published, "2026-12-04T10:00:00Z");
    }

    #[test]
    fn refuses_bad_releases() {
        let digest = format!("sha256:{HASH}");
        // Not on Sightline's releases.
        let elsewhere = "https://github.com/someone/else/releases/download/";
        assert!(parse_release(&release_json(elsewhere, Some(&digest), "")).is_err());
        // No digest for the MSI.
        assert!(parse_release(&release_json(DOWNLOAD_PREFIX, None, "")).is_err());
        // Two MSIs.
        let second = format!(
            r#",{{"name":"Sightline-0.1.3b-x64.msi","size":1,"browser_download_url":"{DOWNLOAD_PREFIX}x.msi"}}"#
        );
        assert!(parse_release(&release_json(DOWNLOAD_PREFIX, Some(&digest), &second)).is_err());
        // A pre-release.
        let pre = release_json(DOWNLOAD_PREFIX, Some(&digest), "")
            .replace(r#""prerelease":false"#, r#""prerelease":true"#);
        assert!(parse_release(&pre).is_err());
        // A page elsewhere falls back to the releases page.
        let page = release_json(DOWNLOAD_PREFIX, Some(&digest), "").replace(
            "https://github.com/Brambler/sightline/releases/tag/v0.1.3",
            "https://example.com/x",
        );
        assert_eq!(parse_release(&page).unwrap().page, RELEASES_PAGE);
    }

    #[test]
    fn reads_sha_files() {
        let name = "Sightline-0.1.2-x64.msi";
        let want = parse_sha256(&format!("sha256:{HASH}")).unwrap();
        assert_eq!(
            parse_sha_file(&format!("{HASH}  {name}"), name).unwrap(),
            want
        );
        assert_eq!(
            parse_sha_file(&format!("{}  *{name}\r\n", HASH.to_uppercase()), name).unwrap(),
            want
        );
        assert!(parse_sha_file(&format!("{HASH}  other.msi"), name).is_err());
        assert!(parse_sha_file(HASH, name).is_err());
        assert!(parse_sha_file("", name).is_err());
        assert!(parse_sha_file(&format!("{}  {name}", &HASH[2..]), name).is_err());
        assert!(parse_sha_file(&format!("{HASH}  {name}\n{HASH}  {name}"), name).is_err());
    }

    #[test]
    fn newer() {
        assert!(is_newer(&v("0.1.2"), &v("v0.1.3")));
        assert!(is_newer(&v("0.1.2"), &v("0.2")));
        assert!(!is_newer(&v("0.1.2"), &v("v0.1.2")));
        assert!(!is_newer(&v("0.1.3"), &v("0.1.2")));
        assert!(download_dir(&v("0.1.3")).ends_with("Sightline/sightline-0.1.3"));
    }

    /// Asks GitHub for real: `cargo test -p sightline-hlae -- --ignored`.
    #[test]
    #[ignore]
    fn live_latest() {
        let r = fetch_latest().unwrap();
        assert!(r.msi.name.starts_with("Sightline-"));
        assert!(r.msi.sha256.is_some());
        println!("latest Sightline: {} ({} bytes)", r.version, r.msi.size);
    }
}
