//! One NEXUS per Windows sign-in.
//!
//! Two copies would run every folder rule twice, clean up each other's working
//! copies and archive caches, and share one database. A second start asks the
//! first to show its window, then exits.

/// Kept for the life of the process.
#[cfg(windows)]
pub struct Instance(windows_sys::Win32::Foundation::HANDLE);

// The handle is only waited on.
#[cfg(windows)]
unsafe impl Send for Instance {}

/// `None`: NEXUS is already running and has been asked to show itself.
#[cfg(windows)]
pub fn claim(name: &str) -> Option<Instance> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};
    let wide: Vec<u16> = format!("Local\\{name}").encode_utf16().chain(Some(0)).collect();
    unsafe {
        // Auto-reset: each signal wakes the first copy once.
        let h = CreateEventW(std::ptr::null(), 0, 0, wide.as_ptr());
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        if !h.is_null() && exists {
            AllowSetForegroundWindow(ASFW_ANY);
            SetEvent(h);
            CloseHandle(h);
            return None;
        }
        // If the event couldn't be made at all, starting is still better than not starting.
        Some(Instance(h))
    }
}

#[cfg(windows)]
impl Instance {
    /// Call `show` whenever another copy was started.
    pub fn on_second_start(self, show: impl Fn() + Send + 'static) {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        std::thread::spawn(move || {
            let me = self;
            while !me.0.is_null() && unsafe { WaitForSingleObject(me.0, INFINITE) } == WAIT_OBJECT_0 {
                show();
            }
        });
    }
}

#[cfg(not(windows))]
pub struct Instance;
#[cfg(not(windows))]
pub fn claim(_name: &str) -> Option<Instance> {
    Some(Instance)
}
#[cfg(not(windows))]
impl Instance {
    pub fn on_second_start(self, _show: impl Fn() + Send + 'static) {}
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_second_copy_steps_aside_and_wakes_the_first() {
        let name = format!("nexus-test-{}", std::process::id());
        let first = claim(&name).expect("the first copy runs");
        let (tx, rx) = mpsc::channel();
        first.on_second_start(move || tx.send(()).unwrap());
        for _ in 0..2 {
            assert!(claim(&name).is_none());
            rx.recv_timeout(Duration::from_secs(5)).expect("the first copy was asked to show itself");
        }
        assert!(claim(&format!("{name}-other")).is_some());
    }
}
