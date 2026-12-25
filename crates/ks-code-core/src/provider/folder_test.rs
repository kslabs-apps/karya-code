//! A thread whose project folder is gone.

use super::*;
use crate::context::{Message, Part};
use crate::ledger::Role;

fn asking(folder: std::path::PathBuf) -> Request {
    let messages = vec![Message { role: Role::User, parts: vec![Part::Text("a".into())] }];
    Request { model: ModelRef::new("claude", "haiku"), max_output: 100, system: "Help.".into(), messages, folder: Some(folder), may_change: true, connectors: false, tools: Vec::new(), write_policy: None }
}

// issue: CD-026
#[test]
fn a_project_folder_that_is_gone_is_named_and_not_taken_for_a_missing_program() {
    let place = std::env::temp_dir().join(format!("ks-code-gone-{}", std::process::id()));
    let gone = place.join("project");
    let profile = place.join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let request = asking(gone.clone());
    let adapters: [Box<dyn Adapter>; 3] = [Box::new(Claude::installed()), Box::new(Codex::installed(profile.clone())), Box::new(Gemini::installed(profile.clone()))];
    for adapter in adapters {
        let Err(e) = adapter.ask(&request) else { panic!("{} started in a folder that is gone", adapter.provider().id) };
        assert_eq!((e.problem, e.detail.as_str()), (Problem::NoFolder, gone.to_str().unwrap()), "{}", adapter.provider().id);
        assert_eq!(e.to_string(), format!("no-folder: {}", gone.display()), "the word and the path, as the ledger keeps them");
    }
    // A folder that is there, and none at all, are no problem of this kind.
    assert!(folder_is_there(&asking(profile.clone())).is_ok() && folder_is_there(&Request { folder: None, ..asking(gone) }).is_ok());
    // A file is no folder.
    let file = place.join("file");
    std::fs::write(&file, "x").unwrap();
    assert_eq!(folder_is_there(&asking(file)).unwrap_err().problem, Problem::NoFolder);
    std::fs::remove_dir_all(&place).unwrap();
}
