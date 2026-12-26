// No console window behind the app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Before anything else: this mode has no window, no lock and no ledger.
    #[cfg(target_os = "macos")]
    if ks_code_cli::hand_over::is_wanted() {
        std::process::exit(ks_code_cli::hand_over::take_over());
    }
    ks_code::app::mark_start();
    if ks_code::cli::is_command() {
        ks_code::cli::run();
    }
    ks_code::app::run();
}
