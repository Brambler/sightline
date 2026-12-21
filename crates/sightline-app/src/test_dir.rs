//! Temp folders for tests that remove themselves when the test ends, passed
//! or failed. Each is `%TEMP%\sightline-<name>-<pid>`, never `%TEMP%\Sightline`
//! (the real render folder). Tests run in parallel, so names must differ.

use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A folder, emptied when made and removed on drop.
pub struct TestDir(PathBuf);

impl TestDir {
    pub fn new(name: &str) -> Self {
        assert!(!name.is_empty());
        let d = std::env::temp_dir().join(format!("sightline-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Self(d)
    }
}

impl Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TestDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file alone in its own [`TestDir`], removed with it on drop.
pub struct TestFile {
    path: PathBuf,
    _dir: TestDir,
}

impl TestFile {
    pub fn new(dir: &str, name: &str, bytes: &[u8]) -> Self {
        let dir = TestDir::new(dir);
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        Self { path, _dir: dir }
    }
}

impl Deref for TestFile {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestFile {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}
