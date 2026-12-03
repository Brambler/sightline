//! Game settings a render must not leave changed (research §13).
//!
//! CS2 saves some settings when it quits, so a render can outlive itself:
//!
//! - `cs2_video.txt` keeps the render window's size and windowed mode
//!   (observed after the Phase 3 renders).
//! - `cs2_machine_convars.vcfg` keeps cvars such as `spec_show_xray`, and
//!   `cs2_user_convars_0_slot0.vcfg` the user's own, such as the crosshair
//!   (research §23.1). The render script puts back every cvar it changed
//!   before CS2 quits, and says so with a `restored` marker. If CS2 closed
//!   before that (a crash, or the user closed it), these files are put back
//!   instead.
//!
//! All three live in every Steam account's `userdata\<account>\730\local\cfg\`.
//! [`SettingsGuard::snapshot`] copies them before the launch;
//! [`SettingsGuard::restore`] writes back the ones that changed, through a
//! temporary file and a rename, only after CS2 has exited.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

pub const VIDEO: &str = "cs2_video.txt";
pub const MACHINE_CONVARS: &str = "cs2_machine_convars.vcfg";
pub const USER_CONVARS: &str = "cs2_user_convars_0_slot0.vcfg";

/// Copies of the files above, as they were before a render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsGuard {
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl SettingsGuard {
    /// Copy every account's settings files under `steam_dir`.
    pub fn snapshot(steam_dir: &Path) -> Self {
        let mut files = Vec::new();
        let Ok(accounts) = fs::read_dir(steam_dir.join("userdata")) else {
            return Self { files };
        };
        let mut dirs: Vec<PathBuf> = accounts
            .flatten()
            .map(|e| e.path().join("730").join("local").join("cfg"))
            .filter(|d| d.is_dir())
            .collect();
        dirs.sort();
        for d in dirs {
            for name in [VIDEO, MACHINE_CONVARS, USER_CONVARS] {
                let p = d.join(name);
                if let Ok(bytes) = fs::read(&p) {
                    files.push((p, bytes));
                }
            }
        }
        Self { files }
    }

    /// How many files were copied.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Write back the files that changed. The machine and user convars only
    /// when `convars` is true (the script didn't put its cvars back itself).
    /// Returns the files written. Call only once CS2 has exited.
    pub fn restore(&self, convars: bool) -> Result<Vec<PathBuf>> {
        let mut written = Vec::new();
        for (path, before) in &self.files {
            let is_convars = path
                .file_name()
                .is_some_and(|n| n == MACHINE_CONVARS || n == USER_CONVARS);
            if is_convars && !convars {
                continue;
            }
            if fs::read(path).ok().as_deref() == Some(before.as_slice()) {
                continue;
            }
            let tmp = path.with_extension("sightline-tmp");
            fs::write(&tmp, before).with_context(|| format!("writing {}", tmp.display()))?;
            fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
            written.push(path.clone());
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_back_only_what_changed() {
        let steam = std::env::temp_dir()
            .join("sightline-tests")
            .join(format!("guard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&steam);
        let cfg = steam
            .join("userdata")
            .join("123")
            .join("730")
            .join("local")
            .join("cfg");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(steam.join("userdata").join("456")).unwrap();
        fs::write(cfg.join(VIDEO), "setting.defaultres \"2560\"").unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "\"spec_show_xray\" \"1\"").unwrap();
        fs::write(cfg.join(USER_CONVARS), "\"cl_crosshairstyle\" \"4\"").unwrap();
        fs::write(cfg.join("cs2_user_keys_0_slot0.vcfg"), "keys").unwrap();

        let guard = SettingsGuard::snapshot(&steam);
        assert_eq!(guard.len(), 3);
        assert!(guard.restore(true).unwrap().is_empty(), "nothing changed");

        fs::write(cfg.join(VIDEO), "setting.defaultres \"1920\"").unwrap();
        fs::write(cfg.join(MACHINE_CONVARS), "\"spec_show_xray\" \"0\"").unwrap();
        fs::write(cfg.join(USER_CONVARS), "\"cl_crosshairstyle\" \"2\"").unwrap();
        assert_eq!(guard.restore(false).unwrap(), vec![cfg.join(VIDEO)]);
        assert_eq!(
            fs::read_to_string(cfg.join(VIDEO)).unwrap(),
            "setting.defaultres \"2560\""
        );
        assert_eq!(
            fs::read_to_string(cfg.join(MACHINE_CONVARS)).unwrap(),
            "\"spec_show_xray\" \"0\"",
            "left alone: the script restored its cvars"
        );
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "\"cl_crosshairstyle\" \"2\"",
            "left alone too"
        );
        assert_eq!(
            guard.restore(true).unwrap(),
            vec![cfg.join(MACHINE_CONVARS), cfg.join(USER_CONVARS)]
        );
        assert_eq!(
            fs::read_to_string(cfg.join(USER_CONVARS)).unwrap(),
            "\"cl_crosshairstyle\" \"4\"",
            "the user's crosshair is back"
        );
        assert!(!cfg.join("cs2_video.sightline-tmp").exists());

        assert!(SettingsGuard::snapshot(&steam.join("missing")).is_empty());
        let _ = fs::remove_dir_all(&steam);
    }
}
