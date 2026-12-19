// No console window behind the app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if ks_code::cli::is_command() {
        ks_code::cli::run();
    }
    ks_code::app::run();
}
