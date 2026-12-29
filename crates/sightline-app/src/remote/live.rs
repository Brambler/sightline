//! The channel's end of the list of add-ons that may connect
//! (`sightline_addons::live`, which Settings > Add-ons keeps).

use std::sync::Arc;

use sightline_addons::LiveList;
#[cfg(test)]
use sightline_addons::live::LiveProgram;
use sightline_addons::live::{Live, LiveStatus};

/// Where the channel gets the list, and tells the page how it is.
pub trait Programs: Send + Sync {
    /// Memory only; never waits for the disk.
    fn now(&self) -> Arc<Live>;
    /// Read again from the disk.
    fn fresh(&self) -> anyhow::Result<Arc<Live>>;
    fn report(&self, status: LiveStatus);
    /// The page's "Try again" was clicked since the last call.
    fn take_retry(&self) -> bool;
}

impl Programs for LiveList {
    fn now(&self) -> Arc<Live> {
        LiveList::now(self)
    }

    fn fresh(&self) -> anyhow::Result<Arc<Live>> {
        LiveList::fresh(self)
    }

    fn report(&self, status: LiveStatus) {
        LiveList::report(self, status);
    }

    fn take_retry(&self) -> bool {
        LiveList::take_retry(self)
    }
}

/// An installed add-on that may only look.
#[cfg(test)]
pub fn test_program(install: &str) -> LiveProgram {
    LiveProgram {
        install: install.into(),
        key: sightline_addons::Key::listed("assistant").unwrap(),
        name: "Assistant".into(),
        program: r"C:\AddOns\a\live.exe".into(),
        sha256: "a".repeat(64),
        size: 10,
        since: std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1000),
        old_runs: false,
        may_move: false,
        may_edit: false,
        may_names: false,
    }
}

/// A list tests change; `broken` makes [`Programs::fresh`] fail.
#[cfg(test)]
#[derive(Default)]
pub struct TestList {
    /// On the disk, and in memory after the next [`Programs::fresh`].
    pub disk: std::sync::Mutex<Live>,
    pub memory: std::sync::Mutex<Arc<Live>>,
    pub broken: std::sync::atomic::AtomicBool,
    pub read: std::sync::atomic::AtomicUsize,
    pub status: std::sync::Mutex<LiveStatus>,
    pub retry: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl TestList {
    pub fn new(programs: Vec<LiveProgram>) -> Arc<Self> {
        let list = Self::default();
        list.set(|l| l.programs = programs);
        Arc::new(list)
    }

    /// As the page does it: saved and put in memory together.
    pub fn set(&self, f: impl FnOnce(&mut Live)) {
        let mut disk = self.disk.lock().unwrap();
        f(&mut disk);
        *self.memory.lock().unwrap() = Arc::new(disk.clone());
    }
}

#[cfg(test)]
impl Programs for TestList {
    fn now(&self) -> Arc<Live> {
        self.memory.lock().unwrap().clone()
    }

    fn fresh(&self) -> anyhow::Result<Arc<Live>> {
        use std::sync::atomic::Ordering;
        self.read.fetch_add(1, Ordering::Relaxed);
        anyhow::ensure!(!self.broken.load(Ordering::Relaxed), "broken");
        let live = Arc::new(self.disk.lock().unwrap().clone());
        *self.memory.lock().unwrap() = live.clone();
        Ok(live)
    }

    fn report(&self, status: LiveStatus) {
        *self.status.lock().unwrap() = status;
    }

    fn take_retry(&self) -> bool {
        self.retry.swap(false, std::sync::atomic::Ordering::Relaxed)
    }
}
