//! The `karya` command as a program of its own, for Windows, where an app has no terminal. On macOS the
//! app's own program is the command when it is started by that name.

fn main() {
    ks_code::cli::run()
}
