//! Syncs native Windows window title bars with Karya's light or dark theme via DWM.
//!
//! Lives in `ks-code-cli` because the window crate (`ks-code`) has `#![forbid(unsafe_code)]`.

/// Sets `DWMWA_USE_IMMERSIVE_DARK_MODE` on every top-level window owned by this process.
/// Falls back to attribute `19` for older Windows 10 builds. No-op outside Windows.
pub fn set_dark_mode_for_current_process(dark: bool) {
    #[cfg(target_os = "windows")]
    windows::set_dark_mode_for_current_process(dark);
    #[cfg(not(target_os = "windows"))]
    let _ = dark;
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
    type Bool = i32;
    type Hresult = i32;
    type Lparam = isize;
    type WndEnumProc = unsafe extern "system" fn(Hwnd, Lparam) -> Bool;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_USE_IMMERSIVE_DARK_MODE_OLD: u32 = 19;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: WndEnumProc, lparam: Lparam) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: Hwnd,
            attribute: u32,
            value: *const c_void,
            value_size: u32,
        ) -> Hresult;
    }

    struct State {
        pid: u32,
        dark: Bool,
    }

    unsafe extern "system" fn on_window(hwnd: Hwnd, lparam: Lparam) -> Bool {
        // SAFETY: `EnumWindows` is synchronous and `set_dark_mode_for_current_process` passes a valid `&State`.
        let state = unsafe { &*(lparam as *const State) };
        let mut pid: u32 = 0;
        // SAFETY: `hwnd` comes from `EnumWindows`, `pid` is valid writable storage, and `&state.dark` has size `size_of::<Bool>()`.
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == state.pid {
                let value = std::ptr::from_ref(&state.dark).cast::<c_void>();
                let size = std::mem::size_of::<Bool>() as u32;
                let hr = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, value, size);
                if hr < 0 {
                    let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE_OLD, value, size);
                }
            }
        }
        1
    }

    pub(super) fn set_dark_mode_for_current_process(dark: bool) {
        // SAFETY: `GetCurrentProcessId` takes no arguments and cannot fail.
        let state = State {
            pid: unsafe { GetCurrentProcessId() },
            dark: Bool::from(dark),
        };
        // SAFETY: `EnumWindows` invokes `on_window` synchronously before returning, so `state` remains valid.
        unsafe {
            let _ = EnumWindows(on_window, std::ptr::from_ref(&state) as Lparam);
        }
    }
}
