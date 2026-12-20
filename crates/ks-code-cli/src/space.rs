//! How much room is left on a disk, asked before something large is fetched. Rust's standard library has no call for it.
#![allow(unsafe_code)]

use std::path::Path;

/// The bytes that this person may still write where `folder` is. None when the system does not say.
#[cfg(target_os = "macos")]
pub fn free(folder: &Path) -> Option<u64> {
    use std::ffi::{CString, c_char, c_ulong};
    use std::os::unix::ffi::OsStrExt;

    /// `struct statvfs` of macOS.
    #[repr(C)]
    #[derive(Default)]
    struct Disk {
        block: c_ulong,
        piece: c_ulong,
        blocks: u32,
        free: u32,
        available: u32,
        files: [u32; 3],
        rest: [c_ulong; 3],
    }
    unsafe extern "C" {
        fn statvfs(path: *const c_char, to: *mut Disk) -> i32;
    }
    let path = CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut disk = Disk::default();
    // SAFETY: the path ends with a zero, and the place has the system's own layout.
    (unsafe { statvfs(path.as_ptr(), &mut disk) } == 0).then(|| disk.piece * u64::from(disk.available))
}

#[cfg(windows)]
pub fn free(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(folder: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let path: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    // SAFETY: the path ends with a zero, and what is not wanted may be null.
    let done = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut available, std::ptr::null_mut(), std::ptr::null_mut()) };
    (done != 0).then_some(available)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn free(_: &Path) -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_says_how_much_is_left() {
        if cfg!(any(target_os = "macos", windows)) {
            let left = free(&std::env::temp_dir()).unwrap();
            assert!((1 << 20..1 << 50).contains(&left), "{left}");
        }
        assert_eq!(free(Path::new("/no/such/folder")), None);
    }

    /// The same number as the system's own tool has, give or take what others write meanwhile.
    #[cfg(target_os = "macos")]
    #[test]
    fn it_is_what_df_says() {
        let folder = std::env::temp_dir();
        let said = std::process::Command::new("/bin/df").arg("-k").arg(&folder).output().unwrap();
        let said = String::from_utf8(said.stdout).unwrap();
        let kilobytes: u64 = said.lines().nth(1).unwrap().split_whitespace().nth(3).unwrap().parse().unwrap();
        assert!((kilobytes * 1024).abs_diff(free(&folder).unwrap()) < 2 << 30, "{said}");
    }
}
