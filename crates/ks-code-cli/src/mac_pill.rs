//! The status item in the menu bar, through `mac_pill.m` as `mac_notify` does it: no new crate.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use crate::pill::{View, lines};

unsafe extern "C" {
    fn ks_mac_pill_show(title: *const c_char, front: *const c_char, lines: *const c_char, quota: *const c_char);
    fn ks_mac_pill_hide();
    fn ks_mac_pill_take_clicked(buf: *mut c_char, cap: usize) -> usize;
}

pub fn show(view: Option<&View>) {
    let Some(view) = view else {
        // SAFETY: takes nothing; does nothing when there is no item.
        return unsafe { ks_mac_pill_hide() };
    };
    let c = |s: &str| CString::new(s.replace('\0', " ")).unwrap_or_default();
    let (title, front, menu, quota) = (
        c(&view.title),
        c(&view.front),
        c(&lines(&view.entries)),
        c(view.quota.as_deref().unwrap_or("")),
    );
    // SAFETY: NUL-terminated strings that live until the call returns; Objective-C copies them.
    unsafe { ks_mac_pill_show(title.as_ptr(), front.as_ptr(), menu.as_ptr(), quota.as_ptr()) };
}

pub fn take_clicked() -> Option<Option<String>> {
    let mut buf = [0 as c_char; 256];
    // SAFETY: writes at most `buf.len()` bytes, the last of them a NUL.
    let written = unsafe { ks_mac_pill_take_clicked(buf.as_mut_ptr(), buf.len()) };
    if written == 0 {
        return None;
    }
    // SAFETY: a NUL-terminated text whenever `written` is not zero.
    let id = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
    Some(Some(id).filter(|id| !id.is_empty()))
}
