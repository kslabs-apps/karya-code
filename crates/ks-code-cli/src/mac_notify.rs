//! Native macOS `UNUserNotificationCenter` and Dock badge bridge.
//! Compiled from `mac_notify.m` with zero new Rust crates so `ks-code` keeps `#![forbid(unsafe_code)]`.
//! Every `UNUserNotificationCenter` call is gated on running inside a packaged `.app` bundle
//! (`CFBundleIdentifier` present); unbundled binaries and `cargo test` never trigger prompts or banners.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};

unsafe extern "C" {
    fn ks_mac_notify_is_bundled() -> c_int;
    fn ks_mac_notify_refresh_status();
    fn ks_mac_notify_status() -> c_int;
    fn ks_mac_notify_install_delegate();
    fn ks_mac_notify_is_delegate_installed() -> c_int;
    fn ks_mac_notify_request_permission();
    fn ks_mac_notify_send(title: *const c_char, body: *const c_char, thread_id: *const c_char) -> c_int;
    fn ks_mac_notify_take_clicked_thread(buf: *mut c_char, cap: usize) -> usize;
    fn ks_mac_notify_set_badge(label: *const c_char);
}

/// Notification permission status reported by macOS `UNUserNotificationCenter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    /// Not running inside a packaged `.app` bundle; notifications are disabled.
    Unbundled,
    /// macOS has not been asked yet (asked only when turning notices on or on the first due notice).
    NotDetermined,
    /// Authorized (or provisional/ephemeral) to deliver notifications.
    Authorized,
    /// Denied in System Settings; Dock badge still updates, zero `osascript` fallback.
    Denied,
}

/// Returns `true` only when running inside a packaged macOS `.app` bundle with `CFBundleIdentifier`.
pub fn is_bundled() -> bool {
    // SAFETY: pure Objective-C bundle inspection with no borrowed pointers.
    unsafe { ks_mac_notify_is_bundled() != 0 }
}

/// Reads the cached notification permission status without blocking the UI thread.
pub fn permission_status() -> PermissionStatus {
    // SAFETY: atomic integer read in Objective-C.
    match unsafe { ks_mac_notify_status() } {
        0 => PermissionStatus::Unbundled,
        1 => PermissionStatus::NotDetermined,
        2 => PermissionStatus::Authorized,
        3 => PermissionStatus::Denied,
        _ => PermissionStatus::Unbundled,
    }
}

/// Triggers a non-blocking refresh of `UNNotificationSettings` inside a packaged `.app`.
pub fn refresh_status() {
    // SAFETY: gated on `.app` bundle and `KS_CODE_NO_OS_NOTICES`; async completion updates atomic.
    unsafe { ks_mac_notify_refresh_status() };
}

/// Installs the `UNUserNotificationCenterDelegate` (only inside a packaged `.app`).
pub fn install_delegate() {
    // SAFETY: guarded with `dispatch_once`/atomic CAS inside Objective-C.
    unsafe { ks_mac_notify_install_delegate() };
}

/// Returns `true` when the `UNUserNotificationCenterDelegate` has been installed.
pub fn is_delegate_installed() -> bool {
    // SAFETY: atomic boolean read in Objective-C.
    unsafe { ks_mac_notify_is_delegate_installed() != 0 }
}

/// Asks macOS for notification permission on demand (never called at startup).
pub fn request_permission() {
    // SAFETY: gated on `.app` bundle, `KS_CODE_NO_OS_NOTICES`, and `NotDetermined` status.
    unsafe { ks_mac_notify_request_permission() };
}

/// Sends a native macOS notification with optional `thread_id` in `userInfo`.
/// Returns `true` if queued for delivery, `false` if unbundled, suppressed, or denied.
pub fn send(title: &str, body: &str, thread_id: Option<&str>) -> bool {
    let Ok(title_c) = CString::new(title) else { return false };
    let Ok(body_c) = CString::new(body) else { return false };
    let tid_c = thread_id.and_then(|s| CString::new(s).ok());
    let tid_ptr = tid_c.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    // SAFETY: NUL-terminated C strings live for the duration of the call; Objective-C copies them.
    unsafe { ks_mac_notify_send(title_c.as_ptr(), body_c.as_ptr(), tid_ptr) == 2 }
}

/// Pops the next clicked notification's `thread_id` (`Some(Some(id))` opens that chat,
/// `Some(None)` just activates the window, `None` means no pending click).
pub fn take_clicked_thread() -> Option<Option<String>> {
    let mut buf = [0 as c_char; 256];
    // SAFETY: writes at most `buf.len()` bytes with trailing NUL under `NSLock`.
    let written = unsafe { ks_mac_notify_take_clicked_thread(buf.as_mut_ptr(), buf.len()) };
    if written == 0 {
        return None;
    }
    // SAFETY: Objective-C always writes a NUL terminator when `written > 0`.
    let text = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
    if text.is_empty() {
        Some(None)
    } else {
        Some(Some(text))
    }
}

/// Updates the macOS Dock tile badge label (`None` clears the badge).
pub fn set_badge(label: Option<&str>) {
    let label_c = label.and_then(|s| CString::new(s).ok());
    let ptr = label_c.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
    // SAFETY: NUL-terminated or null; Objective-C copies before async dispatch to main queue.
    unsafe { ks_mac_notify_set_badge(ptr) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbundled_test_process_never_uses_user_notifications() {
        assert!(!is_bundled());
        install_delegate();
        assert!(!is_delegate_installed());
        assert_eq!(permission_status(), PermissionStatus::Unbundled);
        assert!(!send("Karya Code", "Karya Code needs you", Some("t1")));
        assert_eq!(take_clicked_thread(), None);
    }
}
