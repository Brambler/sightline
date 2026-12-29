//! Which scenes Sightline saw being made. Only one of those may go to other
//! computers ([`super::job::check`]): a render folder can be a mixture, and a
//! scene somebody else made could be anything.
//!
//! A note is the scene's SHA-256, worked out by Sightline, in its own
//! `renders.json`. A version gets one if it had no scene before a run that
//! makes scenes, and keeps it as long as every run finds and leaves the same
//! file. Never through an action: that can copy a scene.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

use crate::fetch::hash_file;
use crate::key::Key;
use crate::read::{self, Cant};
use crate::render::{SCENE, receipt, version_dir};
use crate::renders::{self, Trust, known};

/// Watches over the scenes of a render folder during one run.
#[derive(Debug)]
pub struct Watch {
    list: PathBuf,
    folder: PathBuf,
    /// The run may give a note.
    makes: bool,
    /// The versions that had a scene before.
    had: BTreeSet<String>,
    /// The version the run is for, and its note, which was right before.
    given: Option<(String, String)>,
    /// The note this run gave.
    gave: Option<(String, String)>,
}

/// The sum of a version's scene. `None`: there is none.
fn sum(folder: &Path, version: &str) -> Result<Option<String>> {
    let file = version_dir(folder, version).and_then(|dir| read::below(&dir, SCENE));
    let file = match file.and_then(|f| read::stamp(&f).map(|_| f)) {
        Err(Cant::Missing) => return Ok(None),
        other => other.map_err(|e| anyhow!("The scene of {version}: {}.", e.why()))?,
    };
    Ok(Some(hash_file(&file)?.1))
}

/// Whether a version still has the scene Sightline noted for it.
pub fn is_noted(list: &Path, folder: &Path, key: &Key, version: &str) -> Result<bool> {
    let known = known(list)?;
    let note = known.scene(folder, key, version);
    Ok(note.is_some() && sum(folder, version)?.as_deref() == note)
}

impl Watch {
    /// Right before a run. `None` in a folder that wasn't made here, where no
    /// version ever has a note. `makes`: the run is a `make`, `preview`,
    /// `finish` or `pack`. `version`: the one it is for.
    pub fn before(
        list: &Path,
        folder: &Path,
        key: &Key,
        version: Option<&str>,
        makes: bool,
    ) -> Result<Option<Watch>> {
        let known = known(list)?;
        if known.trust(folder, key) != Trust::MadeHere {
            return Ok(None);
        }
        let mut had = BTreeSet::new();
        for v in renders::versions(folder)? {
            let file = version_dir(folder, &v).and_then(|dir| read::below(&dir, SCENE));
            // What can't be read counts as there.
            if !matches!(file, Err(Cant::Missing)) {
                had.insert(v);
            }
        }
        let mut given = None;
        if let Some(v) = version
            && let Some(note) = known.scene(folder, key, v)
        {
            if sum(folder, v)?.as_deref() == Some(note) {
                given = Some((v.to_owned(), note.to_owned()));
            } else {
                renders::note_scene(list, folder, v, None)?;
            }
        }
        Ok(Some(Watch {
            list: list.to_path_buf(),
            folder: folder.to_path_buf(),
            makes,
            had,
            given,
            gave: None,
        }))
    }

    /// The sum a shared render has to find.
    pub fn note(&self) -> Option<&str> {
        let note = self.gave.as_ref().or(self.given.as_ref());
        note.map(|(_, sum)| sum.as_str())
    }

    /// While the run works on `version`: note its scene as soon as the
    /// receipt says that it is whole.
    pub fn look(&mut self, version: Option<&str>) -> Result<()> {
        let Some(v) = version else { return Ok(()) };
        if !self.makes || self.gave.is_some() || self.had.contains(v) {
            return Ok(());
        }
        if receipt(&self.folder, v).is_ok_and(|r| r.scene)
            && let Some(sum) = sum(&self.folder, v)?
        {
            renders::note_scene(&self.list, &self.folder, v, Some(&sum))?;
            self.gave = Some((v.to_owned(), sum));
        }
        Ok(())
    }

    /// The run has ended: a scene that isn't the noted one any more loses
    /// its note.
    pub fn after(&mut self, version: Option<&str>) -> Result<()> {
        self.look(version)?;
        for note in [&mut self.gave, &mut self.given] {
            if let Some((v, was)) = note
                // One that can't be read now can't be vouched for either.
                && sum(&self.folder, v).ok().flatten().as_ref() != Some(&*was)
            {
                renders::note_scene(&self.list, &self.folder, v, None)?;
                *note = None;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "scene_tests.rs"]
mod tests;
