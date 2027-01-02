//! Reads OS pasteboard concealed/transient markers without adding external crates.
//!
//! Lives in `ks-code-cli` because the window crate (`ks-code`) enforces `#![forbid(unsafe_code)]`.

/// Additional macOS pasteboard marker checked alongside `ks_code_core::utilities::CONCEALED_FORMAT_TAGS`.
const EXTRA_CONCEALED_TAGS: &[&str] = &["de.petermaurer.transientpasteboardtype"];

/// Returns `true` if any pasteboard type/format tag indicates concealed or password-manager content.
pub fn tags_indicate_concealed(tags: &[String]) -> bool {
    tags.iter().any(|tag| {
        let lower = tag.trim().to_ascii_lowercase().replace(' ', "");
        if lower.is_empty() {
            return false;
        }
        ks_code_core::utilities::CONCEALED_FORMAT_TAGS
            .iter()
            .chain(EXTRA_CONCEALED_TAGS.iter())
            .any(|needle| lower.contains(&needle.replace(' ', "")))
    })
}

/// Queries the current OS clipboard for concealed/transient format tags.
/// Returns `(tags, is_concealed)`.
pub fn current_clipboard_concealed_tags() -> (Vec<String>, bool) {
    #[cfg(target_os = "macos")]
    {
        pasteboard_tags_for_name(None)
    }
    #[cfg(target_os = "windows")]
    {
        windows::current_clipboard_concealed_tags()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        (Vec::new(), false)
    }
}

/// Reads pasteboard type tags from a named macOS `NSPasteboard` (or `generalPasteboard` when `None`).
/// Split out so unit tests can inspect a unique named pasteboard without touching the live clipboard.
#[cfg(target_os = "macos")]
pub fn pasteboard_tags_for_name(name: Option<&str>) -> (Vec<String>, bool) {
    macos::pasteboard_tags_for_name(name)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos {
    use std::ffi::{CStr, CString};
    use std::os::raw::c_char;

    const BUF_CAP: usize = 16 * 1024;

    unsafe extern "C" {
        fn ks_mac_clipboard_tags_for_name(name_c: *const c_char, buf: *mut c_char, cap: usize) -> usize;
        #[cfg(test)]
        fn ks_mac_clipboard_create_test_pasteboard(
            type_c: *const c_char,
            text_c: *const c_char,
            name_buf: *mut c_char,
            name_cap: usize,
        ) -> usize;
        #[cfg(test)]
        fn ks_mac_clipboard_release_named(name_c: *const c_char);
    }

    pub(super) fn pasteboard_tags_for_name(name: Option<&str>) -> (Vec<String>, bool) {
        let name_c = match name {
            Some(n) => {
                let Ok(c) = CString::new(n) else {
                    return (Vec::new(), false);
                };
                Some(c)
            }
            None => None,
        };
        let ptr = name_c.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
        let mut buf = vec![0 as c_char; BUF_CAP];
        // SAFETY: `ptr` is either NULL or points to a live NUL-terminated C string;
        // `buf` is writable for `BUF_CAP` bytes and Objective-C always NUL-terminates it.
        let written = unsafe { ks_mac_clipboard_tags_for_name(ptr, buf.as_mut_ptr(), buf.len()) };
        if written == 0 {
            return (Vec::new(), false);
        }
        // SAFETY: `written > 0` guarantees a valid NUL-terminated string within `buf`.
        let raw = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
        let tags: Vec<String> = raw
            .split('\n')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let concealed = super::tags_indicate_concealed(&tags);
        (tags, concealed)
    }

    #[cfg(test)]
    pub(super) struct NamedTestPasteboard {
        name: CString,
    }

    #[cfg(test)]
    impl NamedTestPasteboard {
        pub(super) fn create(pasteboard_type: &str, text: &str) -> Self {
            let type_c = CString::new(pasteboard_type).expect("valid type");
            let text_c = CString::new(text).expect("valid text");
            let mut name_buf = [0 as c_char; 512];
            // SAFETY: all pointers are valid NUL-terminated strings / writable buffer of `name_buf.len()`.
            let len = unsafe {
                ks_mac_clipboard_create_test_pasteboard(
                    type_c.as_ptr(),
                    text_c.as_ptr(),
                    name_buf.as_mut_ptr(),
                    name_buf.len(),
                )
            };
            assert!(len > 0, "failed to create unique named NSPasteboard");
            // SAFETY: Objective-C NUL-terminated `name_buf` when returning `len > 0`.
            let name = unsafe { CStr::from_ptr(name_buf.as_ptr()) }.to_owned();
            Self { name }
        }

        pub(super) fn name(&self) -> &str {
            self.name.to_str().expect("UTF-8 NSPasteboard name")
        }
    }

    #[cfg(test)]
    impl Drop for NamedTestPasteboard {
        fn drop(&mut self) {
            // SAFETY: `self.name` is a live NUL-terminated string created by `pasteboardWithUniqueName`.
            unsafe { ks_mac_clipboard_release_named(self.name.as_ptr()) };
        }
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::c_void;

    type Bool = i32;
    type Handle = *mut c_void;
    type Hwnd = *mut c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClipboardFormatW(format_name: *const u16) -> u32;
        fn IsClipboardFormatAvailable(format: u32) -> Bool;
        fn OpenClipboard(hwnd: Hwnd) -> Bool;
        fn CloseClipboard() -> Bool;
        fn GetClipboardData(format: u32) -> Handle;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalLock(mem: Handle) -> *mut c_void;
        fn GlobalUnlock(mem: Handle) -> Bool;
        fn GlobalSize(mem: Handle) -> usize;
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn register_format(name: &str) -> u32 {
        let wide = wide_nul(name);
        // SAFETY: `wide` is NUL-terminated UTF-16 and lives across the call.
        unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
    }

    fn read_clipboard_dword(format: u32) -> Option<u32> {
        // SAFETY: opening with NULL associates the clipboard with the current task.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } == 0 {
            return None;
        }
        let mut value = None;
        // SAFETY: clipboard is open; we do not free the handle owned by the clipboard.
        let handle = unsafe { GetClipboardData(format) };
        if !handle.is_null() {
            // SAFETY: `handle` is a valid global handle returned by `GetClipboardData`.
            let size = unsafe { GlobalSize(handle) };
            if size >= std::mem::size_of::<u32>() {
                // SAFETY: `handle` has at least 4 bytes when `GlobalLock` succeeds.
                let ptr = unsafe { GlobalLock(handle) };
                if !ptr.is_null() {
                    let mut bytes = [0u8; 4];
                    // SAFETY: `ptr` is valid for reading at least 4 bytes while locked.
                    unsafe {
                        std::ptr::copy_nonoverlapping(ptr.cast::<u8>(), bytes.as_mut_ptr(), 4);
                        let _ = GlobalUnlock(handle);
                    }
                    value = Some(u32::from_ne_bytes(bytes));
                }
            }
        }
        // SAFETY: paired with the successful `OpenClipboard` above.
        unsafe {
            let _ = CloseClipboard();
        }
        value
    }

    pub(super) fn current_clipboard_concealed_tags() -> (Vec<String>, bool) {
        let mut tags = Vec::new();
        for name in [
            "ExcludeClipboardContentFromMonitorProcessing",
            "ClipboardViewerIgnore",
            "Clipboard Viewer Ignore",
        ] {
            let fmt = register_format(name);
            // SAFETY: `IsClipboardFormatAvailable` takes a clipboard format ID and does not touch memory.
            if fmt != 0 && unsafe { IsClipboardFormatAvailable(fmt) } != 0 {
                tags.push(name.to_owned());
            }
        }
        let history_fmt = register_format("CanIncludeInClipboardHistory");
        // SAFETY: `IsClipboardFormatAvailable` takes a clipboard format ID and does not touch memory.
        if history_fmt != 0
            && unsafe { IsClipboardFormatAvailable(history_fmt) } != 0
            && read_clipboard_dword(history_fmt) == Some(0)
        {
            tags.push("CanIncludeInClipboardHistory=0".to_owned());
        }
        let concealed = super::tags_indicate_concealed(&tags);
        (tags, concealed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // issue: CD-178
    #[test]
    fn concealed_tags_match_all_known_markers() {
        for tag in [
            "org.nspasteboard.ConcealedType",
            "org.nspasteboard.TransientType",
            "org.nspasteboard.AutoGeneratedType",
            "com.agilebits.onepassword",
            "de.petermaurer.TransientPasteboardType",
            "ExcludeClipboardContentFromMonitorProcessing",
            "ClipboardViewerIgnore",
            "Clipboard Viewer Ignore",
            "CanIncludeInClipboardHistory=0",
        ] {
            assert!(
                tags_indicate_concealed(&[tag.to_owned()]),
                "expected {tag} to be detected as concealed"
            );
        }
        assert!(!tags_indicate_concealed(&["public.utf8-plain-text".to_owned()]));
        assert!(!tags_indicate_concealed(&[]));
    }

    // issue: CD-178
    #[cfg(target_os = "macos")]
    #[test]
    fn mac_named_pasteboard_detects_concealed_type() {
        let concealed_pb = macos::NamedTestPasteboard::create(
            "org.nspasteboard.ConcealedType",
            "secret-password-value",
        );
        let (tags, concealed) = pasteboard_tags_for_name(Some(concealed_pb.name()));
        assert!(concealed, "expected concealed=true, got tags={tags:?}");
        assert!(
            tags.iter().any(|t| t == "org.nspasteboard.ConcealedType"),
            "missing concealed type in {tags:?}"
        );
        let bundle = ks_code_core::utilities::bundle_paste_deck_markdown(&[
            ks_code_core::utilities::ClipboardClip {
                text: "secret-password-value".into(),
                label: None,
                source_app: None,
                format_tags: tags,
                is_concealed_flag: concealed,
            },
        ]);
        assert_eq!(bundle.skipped_concealed, 1);
        assert_eq!(bundle.included, 0);
        assert!(!bundle.markdown.contains("secret-password-value"));

        let transient_pb = macos::NamedTestPasteboard::create(
            "de.petermaurer.TransientPasteboardType",
            "ephemeral-secret",
        );
        let (t_tags, t_concealed) = pasteboard_tags_for_name(Some(transient_pb.name()));
        assert!(t_concealed, "expected transient=true, got tags={t_tags:?}");

        let plain_pb = macos::NamedTestPasteboard::create(
            "public.utf8-plain-text",
            "hello world",
        );
        let (p_tags, p_concealed) = pasteboard_tags_for_name(Some(plain_pb.name()));
        assert!(!p_concealed, "plain text pasteboard must not be concealed: {p_tags:?}");
    }
}
