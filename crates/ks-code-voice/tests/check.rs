//! Karya Code asks a new dictation program `--check` before it keeps it. Inside an app bundle the program refuses its
//! input and output, but `--check` must still answer there, or dictation could never be installed (found 2026-12-21).

use std::process::Command;

fn copy_into(folder: &std::path::Path) -> std::path::PathBuf {
    std::fs::create_dir_all(folder).unwrap();
    let to = folder.join("karya-voice");
    std::fs::copy(env!("CARGO_BIN_EXE_karya-voice"), &to).unwrap();
    to
}

#[test]
fn check_answers_also_inside_an_app_bundle() {
    let base = std::env::temp_dir().join(format!("karya-voice-check-{}", std::process::id()));
    let places = [copy_into(&base.join("plain")), copy_into(&base.join("Karya Voice DEV.app/Contents/MacOS"))];
    for program in &places {
        let out = Command::new(program).arg("--check").output().unwrap();
        assert!(out.status.success(), "{}: {:?}", program.display(), out);
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("karya-voice "), "{}", program.display());
    }
    if cfg!(target_os = "macos") {
        // Inside the bundle it still takes no commands on its input.
        let out = Command::new(&places[1]).stdin(std::process::Stdio::null()).output().unwrap();
        assert!(!out.status.success(), "a bundled program served its input");
    }
    std::fs::remove_dir_all(&base).unwrap();
}
