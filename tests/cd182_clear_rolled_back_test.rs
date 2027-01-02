// Regression test for CD-182: dismissing a rolled-back update banner clears both Mac and Windows markers.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use ks_code::settings::APP_ID;
use ks_utility::app_update::{confirm, engine};

const CHILD_ENV: &str = "KS_CD182_CHILD_ROOT";

// issue: CD-182
#[test]
fn dismiss_clears_mac_and_windows_rolled_back_markers() {
    if let Ok(root) = std::env::var(CHILD_ENV) {
        let root = PathBuf::from(root);
        let mac_marker = confirm::failed_path(APP_ID, &root);
        let win_marker = confirm::failed_install_file(APP_ID, &root.join("local"));
        fs::create_dir_all(mac_marker.parent().unwrap()).unwrap();
        fs::create_dir_all(win_marker.parent().unwrap()).unwrap();
        fs::write(&mac_marker, r#"{"version":"9.9.9","sha256":"abc","at":"2027-01-02T00:00:00Z"}"#).unwrap();
        fs::write(&win_marker, r#"{"version":"9.9.9","reason":"boom","code":1603,"at":"2027-01-02T00:00:00Z"}"#).unwrap();
        assert!(confirm::failed_update_in(&mac_marker).is_some(), "macOS marker fixture must be valid");
        assert!(confirm::failed_install_in(&win_marker).is_some(), "Windows marker fixture must be valid");
        assert_eq!(engine::rolled_back(APP_ID, "1.0.0").as_deref(), Some("9.9.9"));

        engine::clear_rolled_back(APP_ID);

        assert!(!mac_marker.exists(), "macOS failed-update.json must be removed");
        assert!(!win_marker.exists(), "Windows failed-install.json must be removed");
        assert_eq!(engine::rolled_back(APP_ID, "1.0.0"), None);
        return;
    }

    let view_src = include_str!("../src/updates_view.rs");
    assert!(
        view_src.contains("ks_utility::app_update::engine::clear_rolled_back(crate::settings::APP_ID)"),
        "updates_view.rs Dismiss handler must call engine::clear_rolled_back"
    );
    assert!(
        !view_src.contains("clear_failed_update("),
        "updates_view.rs must not call Mac-only confirm::clear_failed_update"
    );

    let root = std::env::temp_dir().join(format!("ks-code-cd182-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let local = root.join("local");
    fs::create_dir_all(&local).unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "dismiss_clears_mac_and_windows_rolled_back_markers", "--nocapture"])
        .env(CHILD_ENV, &root)
        .env("HOME", &root)
        .env("LOCALAPPDATA", &local)
        .env("TEMP", &local)
        .status()
        .unwrap();
    let _ = fs::remove_dir_all(&root);
    assert!(status.success(), "child clear_rolled_back check failed");
}
