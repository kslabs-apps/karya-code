//! Keeps the computer from falling asleep by itself while an agent works; the screen may go dark and a closed
//! lid still means sleep. On macOS this also stops the system from slowing down the hidden app ("App Nap").
//!
//! Lives here because the window crate (`ks-code`) has `#![forbid(unsafe_code)]`.

/// The computer stays awake as long as this lives.
pub struct Awake(system::Hold);

impl Awake {
    /// None when the system refuses it: the work goes on, the computer may then fall asleep.
    pub fn start() -> Option<Awake> {
        system::start().map(Awake)
    }
}

impl std::fmt::Debug for Awake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let _ = &self.0;
        f.write_str("Awake")
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod system {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    unsafe extern "C" {
        fn ks_mac_awake_start() -> *mut c_void;
        fn ks_mac_awake_end(activity: *mut c_void);
    }

    pub struct Hold(NonNull<c_void>);

    pub fn start() -> Option<Hold> {
        // SAFETY: takes nothing and gives back a retained object, or null.
        NonNull::new(unsafe { ks_mac_awake_start() }).map(Hold)
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: from `ks_mac_awake_start`, and given back only once.
            unsafe { ks_mac_awake_end(self.0.as_ptr()) };
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use std::ffi::c_void;

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;
    const POWER_REQUEST_CONTEXT_SIMPLE_STRING: u32 = 1;
    const POWER_REQUEST_SYSTEM_REQUIRED: i32 = 1;
    const INVALID_HANDLE: isize = -1;

    /// `REASON_CONTEXT`. Its second part is a union, as large as `Detailed` on 64 bits.
    #[repr(C)]
    struct Reason {
        version: u32,
        flags: u32,
        text: *const u16,
        rest: [usize; 2],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn PowerCreateRequest(context: *const Reason) -> *mut c_void;
        fn PowerSetRequest(request: *mut c_void, kind: i32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    /// A request that belongs to the process, so it does not matter which thread ends it.
    pub struct Hold(*mut c_void);

    pub fn start() -> Option<Hold> {
        let text: Vec<u16> = "An agent is working in Karya Code".encode_utf16().chain([0]).collect();
        let reason = Reason { version: POWER_REQUEST_CONTEXT_VERSION, flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING, text: text.as_ptr(), rest: [0; 2] };
        // SAFETY: `reason` and its text live until the call returns; Windows copies them.
        let request = unsafe { PowerCreateRequest(&reason) };
        if request.is_null() || request as isize == INVALID_HANDLE {
            return None;
        }
        let hold = Hold(request);
        // SAFETY: a request that was just made.
        (unsafe { PowerSetRequest(hold.0, POWER_REQUEST_SYSTEM_REQUIRED) } != 0).then_some(hold)
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: made by `PowerCreateRequest` and closed only once; closing ends the request.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    pub struct Hold;

    pub fn start() -> Option<Hold> {
        None
    }
}

#[cfg(test)]
mod tests {
    /// What the system itself lists for this process.
    #[cfg(target_os = "macos")]
    fn listed() -> bool {
        let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "assertions"]).output().unwrap();
        let pid = format!("pid {}(", std::process::id());
        String::from_utf8_lossy(&out.stdout).lines().any(|l| l.contains(&pid) && l.contains("PreventUserIdleSystemSleep"))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_stays_awake_only_while_it_is_held() {
        assert!(!listed());
        let held = super::Awake::start().expect("macOS gives it");
        assert!(listed());
        drop(held);
        assert!(!listed());
    }

    #[cfg(windows)]
    #[test]
    fn windows_gives_it_and_takes_it_back() {
        drop(super::Awake::start().expect("Windows gives it"));
    }
}
