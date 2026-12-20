//! `karya --start-server <names> <program> [arguments]`: how a shared server starts on Windows (`specs/cli.md`).
//! It is not in the help. A provider's program starts servers in the project's folder and with all its variables,
//! and `python -m x` there would load a module that the project brings. This goes to the home folder, starts the
//! program with only the variables that are named (and the `PATH` it was given), hands input, output and errors
//! on, ends with the program's exit code, and the program ends when this one does. The arguments are never read by
//! a shell. On macOS the shell of `mcp.rs` does the same; this also runs there, for the tests.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;

/// The first word of the command line.
pub const OPTION: &str = "--start-server";

/// The variables that stay: those named, and `PATH`. Names are compared as Windows does, without case.
pub fn kept(names: &str, all: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let wanted: Vec<String> = names.split_whitespace().chain(["PATH"]).map(str::to_uppercase).collect();
    all.filter(|(name, _)| name.to_str().is_some_and(|n| wanted.contains(&n.to_uppercase()))).collect()
}

fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).or_else(std::env::home_dir).filter(|h| h.is_absolute() && h.is_dir())
}

/// `args` is what follows the option: the names, the program, and its arguments. The exit code of the program.
pub fn start(args: &[String]) -> i32 {
    let (Some(names), Some(program)) = (args.first(), args.get(1)) else {
        eprintln!("usage: karya {OPTION} <names> <program> [arguments]");
        return 2;
    };
    let Some(home) = home() else {
        eprintln!("karya: no home folder to start the server in");
        return 1;
    };
    let mut command = Command::new(OsStr::new(program));
    command.args(&args[2..]).env_clear().envs(kept(names, std::env::vars_os())).current_dir(home);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("karya: {program} did not start: {e}");
            return 1;
        }
    };
    // Whoever ends this program ends the child too, also by force.
    if let Err(e) = tie(&child) {
        let _ = child.kill();
        eprintln!("karya: the server could not be tied to this program: {e}");
        return 1;
    }
    match child.wait() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("karya: {e}");
            1
        }
    }
}

/// On Unix the shell of `mcp.rs` is used, and nothing is tied.
#[cfg(not(windows))]
fn tie(_: &std::process::Child) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
use job::tie;

/// A job object with "kill on close": the system ends everything in it when its last handle goes, which is when
/// this program ends, however it ends. The handle is never closed by hand.
#[cfg(windows)]
#[allow(unsafe_code, non_snake_case)]
mod job {
    use std::ffi::c_void;
    use std::io::Error;
    use std::os::windows::io::AsRawHandle;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const EXTENDED_LIMIT_INFORMATION: i32 = 9;

    /// `JOBOBJECT_BASIC_LIMIT_INFORMATION`.
    #[repr(C)]
    pub struct Basic {
        per_process_user_time: i64,
        per_job_user_time: i64,
        flags: u32,
        smallest_working_set: usize,
        largest_working_set: usize,
        active_processes: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`.
    #[repr(C)]
    pub struct Extended {
        basic: Basic,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, information: *const c_void, length: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    }

    pub fn tie(child: &std::process::Child) -> std::io::Result<()> {
        // SAFETY: plain calls with a structure that lives through them; the handles are the system's.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(Error::last_os_error());
            }
            let mut limits: Extended = std::mem::zeroed();
            limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(job, EXTENDED_LIMIT_INFORMATION, (&raw const limits).cast(), size_of::<Extended>() as u32) == 0 || AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                return Err(Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<(OsString, OsString)> {
        [("PATH", "/bin"), ("Home", "/h"), ("KEY", "for it"), ("OTHER", "secret"), ("path2", "x")].map(|(n, v)| (n.into(), v.into())).into()
    }

    #[test]
    fn only_the_named_variables_and_path_stay() {
        let names = |names: &str| kept(names, all().into_iter()).into_iter().map(|(n, _)| n.into_string().unwrap()).collect::<Vec<_>>();
        assert_eq!(names("KEY HOME"), ["PATH", "Home", "KEY"], "the case of a name does not matter");
        assert_eq!(names(""), ["PATH"]);
        assert_eq!(names("  KEY   "), ["PATH", "KEY"]);
        assert_eq!(names("PATH2 NOTSET"), ["PATH", "path2"]);
    }

    #[cfg(windows)]
    #[test]
    fn the_layout_is_the_one_windows_has() {
        #[cfg(target_pointer_width = "64")]
        {
            // JOBOBJECT_EXTENDED_LIMIT_INFORMATION is 144 bytes on x64, its basic part 64.
            assert_eq!(size_of::<job::Extended>(), 144);
        }
    }
}
