//! Folder monitoring: tell the UI when a folder a pane shows has changed, so
//! the listing refreshes by itself.
//!
//! On this PC and SMB shares Windows change notifications are used (the share's
//! server must support them; if it doesn't, NEXUS falls back to polling). SFTP
//! has no notifications, so the listing is re-read every few seconds and
//! compared by name, size and time. Archives never change while open.
//! Changes are coalesced: a burst (e.g. a copy of 1000 files) is one event.

use crate::error::{ErrorKind, NexusError, NexusResult};
use crate::transfer::vfs::Vfs;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type OnChange = Arc<dyn Fn(u64) + Send + Sync>;

pub const POLL_EVERY: Duration = Duration::from_secs(5);
/// Wait this long after a change for the rest of a burst.
const SETTLE: Duration = Duration::from_millis(350);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    /// Windows tells NEXUS about changes.
    Notify,
    /// NEXUS re-reads the folder every few seconds.
    Poll,
    /// Nothing to watch (archives).
    None,
}

pub struct WatchManager {
    watches: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    next: AtomicU64,
    on_change: OnChange,
    poll_every: Duration,
}

impl WatchManager {
    pub fn new(on_change: OnChange) -> Self {
        Self::with_poll(on_change, POLL_EVERY)
    }

    pub fn with_poll(on_change: OnChange, poll_every: Duration) -> Self {
        Self { watches: Mutex::new(HashMap::new()), next: AtomicU64::new(1), on_change, poll_every }
    }

    /// Start watching `path`. The returned id is passed to `on_change` and `stop`.
    pub fn start(&self, provider_id: &str, fs: Arc<dyn Vfs>, path: &str) -> NexusResult<(u64, WatchMode)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        if provider_id.starts_with("archive:") {
            return Ok((id, WatchMode::None));
        }
        let path = fs.normalize(path).map_err(|e| NexusError::new(ErrorKind::InvalidPath, e.to_string()).op("watch"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let windows = provider_id == "local" || provider_id.starts_with("smb:");
        let notifier = if windows { native::Notifier::open(&path) } else { None };
        let mode = if notifier.is_some() { WatchMode::Notify } else { WatchMode::Poll };
        // S3 providers may charge per request; cloud drives slow down apps that ask too often.
        let every = if ["s3:", "onedrive:", "dropbox:", "google_drive:"].iter().any(|p| provider_id.starts_with(p)) { self.poll_every * 6 } else { self.poll_every };
        let (cb, st) = (self.on_change.clone(), stop.clone());
        std::thread::Builder::new()
            .name(format!("nexus-watch-{id}"))
            .spawn(move || match notifier {
                Some(n) => notify_loop(id, n, &st, &cb),
                None => poll_loop(id, fs.as_ref(), &path, every, &st, &cb),
            })
            .map_err(|e| NexusError::new(ErrorKind::Internal, format!("Couldn't watch the folder: {e}")).op("watch"))?;
        self.watches.lock().unwrap().insert(id, stop);
        Ok((id, mode))
    }

    pub fn stop(&self, id: u64) {
        if let Some(s) = self.watches.lock().unwrap().remove(&id) {
            s.store(true, Ordering::Relaxed);
        }
    }

    pub fn active(&self) -> usize {
        self.watches.lock().unwrap().len()
    }
}

impl Drop for WatchManager {
    fn drop(&mut self) {
        for s in self.watches.lock().unwrap().values() {
            s.store(true, Ordering::Relaxed);
        }
    }
}

fn notify_loop(id: u64, n: native::Notifier, stop: &AtomicBool, cb: &OnChange) {
    while !stop.load(Ordering::Relaxed) {
        match n.wait(Duration::from_millis(500)) {
            native::Wait::Changed => {
                // Let the burst finish, swallowing the signals it raises.
                while n.wait(SETTLE) == native::Wait::Changed && !stop.load(Ordering::Relaxed) {}
                if !stop.load(Ordering::Relaxed) {
                    cb(id);
                }
            }
            native::Wait::Timeout => {}
            // The folder was deleted or the share went away: one last event so
            // the pane re-reads and shows what happened, then stop.
            native::Wait::Gone => {
                if !stop.load(Ordering::Relaxed) {
                    cb(id);
                }
                return;
            }
        }
    }
}

/// Name, size, time and kind of every entry, as one number.
fn fingerprint(fs: &dyn Vfs, path: &str) -> Option<u64> {
    let mut v = fs.list(path).ok()?;
    v.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for (name, st) in &v {
        name.hash(&mut h);
        st.size.hash(&mut h);
        st.modified.hash(&mut h);
        (st.kind as u8).hash(&mut h);
    }
    Some(h.finish())
}

fn poll_loop(id: u64, fs: &dyn Vfs, path: &str, every: Duration, stop: &AtomicBool, cb: &OnChange) {
    let mut last = fingerprint(fs, path);
    let step = Duration::from_millis(100);
    loop {
        let mut waited = Duration::ZERO;
        while waited < every {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(step);
            waited += step;
        }
        let now = fingerprint(fs, path);
        // An unreadable folder (dropped connection) isn't a change: the
        // connection's own status says what is wrong, and the next good read compares again.
        if now.is_some() && now != last {
            if last.is_some() {
                cb(id);
            }
            last = now;
        }
    }
}

#[cfg(windows)]
mod native {
    use std::os::windows::ffi::OsStrExt;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::Storage::FileSystem::{
        FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
        FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    };
    use windows_sys::Win32::System::Threading::WaitForSingleObject;

    #[derive(PartialEq, Eq)]
    pub enum Wait {
        Changed,
        Timeout,
        Gone,
    }

    pub struct Notifier(HANDLE);
    // The handle is only used by the watch thread that owns it.
    unsafe impl Send for Notifier {}

    impl Notifier {
        pub fn open(path: &str) -> Option<Self> {
            let wide: Vec<u16> = std::ffi::OsStr::new(path).encode_wide().chain(Some(0)).collect();
            let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_ATTRIBUTES;
            // SAFETY: `wide` is a NUL-terminated UTF-16 path that outlives the call.
            let h = unsafe { FindFirstChangeNotificationW(wide.as_ptr(), 0, filter) };
            (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Self(h))
        }

        pub fn wait(&self, d: Duration) -> Wait {
            // SAFETY: the handle is valid until Drop.
            match unsafe { WaitForSingleObject(self.0, d.as_millis() as u32) } {
                WAIT_OBJECT_0 => {
                    if unsafe { FindNextChangeNotification(self.0) } == 0 {
                        Wait::Gone
                    } else {
                        Wait::Changed
                    }
                }
                WAIT_TIMEOUT => Wait::Timeout,
                _ => Wait::Gone,
            }
        }
    }

    impl Drop for Notifier {
        fn drop(&mut self) {
            // SAFETY: closed once, here.
            unsafe { FindCloseChangeNotification(self.0) };
        }
    }
}

#[cfg(not(windows))]
mod native {
    use std::time::Duration;
    #[derive(PartialEq, Eq)]
    pub enum Wait {
        Changed,
        Timeout,
        Gone,
    }
    pub struct Notifier;
    impl Notifier {
        pub fn open(_: &str) -> Option<Self> {
            None
        }
        pub fn wait(&self, _: Duration) -> Wait {
            Wait::Gone
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::vfs::LocalFs;
    use std::sync::atomic::AtomicUsize;

    fn counter() -> (Arc<AtomicUsize>, OnChange) {
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        (n, Arc::new(move |_| {
            c.fetch_add(1, Ordering::SeqCst);
        }))
    }

    fn wait_for(n: &AtomicUsize, want: usize) -> bool {
        for _ in 0..60 {
            if n.load(Ordering::SeqCst) >= want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[test]
    fn windows_notifications_report_a_burst_once() {
        let d = tempfile::tempdir().unwrap();
        let (n, cb) = counter();
        let m = WatchManager::new(cb);
        let (id, mode) = m.start("local", Arc::new(LocalFs), &d.path().to_string_lossy()).unwrap();
        assert_eq!(mode, WatchMode::Notify);
        std::thread::sleep(Duration::from_millis(200));
        for i in 0..50 {
            std::fs::write(d.path().join(format!("f{i}.txt")), b"x").unwrap();
        }
        assert!(wait_for(&n, 1), "a change was reported");
        std::thread::sleep(Duration::from_millis(800));
        assert!(n.load(Ordering::SeqCst) <= 2, "a burst is coalesced, got {}", n.load(Ordering::SeqCst));
        m.stop(id);
        std::thread::sleep(Duration::from_millis(700));
        let before = n.load(Ordering::SeqCst);
        std::fs::write(d.path().join("after-stop.txt"), b"x").unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(n.load(Ordering::SeqCst), before, "nothing after stop");
        assert_eq!(m.active(), 0);
    }

    #[test]
    fn polling_notices_new_changed_and_removed_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), b"1").unwrap();
        let (n, cb) = counter();
        let m = WatchManager::with_poll(cb, Duration::from_millis(200));
        // "sftp:" ids poll; LocalFs stands in for the server.
        let (_, mode) = m.start("sftp:9", Arc::new(LocalFs), &d.path().to_string_lossy()).unwrap();
        assert_eq!(mode, WatchMode::Poll);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(n.load(Ordering::SeqCst), 0, "no change, no event");
        std::fs::write(d.path().join("b.txt"), b"2").unwrap();
        assert!(wait_for(&n, 1));
        std::fs::write(d.path().join("a.txt"), b"longer").unwrap();
        assert!(wait_for(&n, 2));
        std::fs::remove_file(d.path().join("b.txt")).unwrap();
        assert!(wait_for(&n, 3));
    }

    #[test]
    fn archives_are_not_watched() {
        let (_, cb) = counter();
        let m = WatchManager::new(cb);
        let (_, mode) = m.start("archive:1", Arc::new(LocalFs), "/").unwrap();
        assert_eq!(mode, WatchMode::None);
        assert_eq!(m.active(), 0);
    }
}
