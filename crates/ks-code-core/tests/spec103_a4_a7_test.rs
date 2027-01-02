//! Integration regression test for Spec 103 A4 (`CD-175`) and A7 (`CD-176`).

use std::collections::HashSet;

use ks_code_core::ledger::{Key, Ledger, LedgerError};
use ks_code_core::offline_ledger;

// issue: CD-175, CD-176
#[test]
fn rewrite_refuses_while_second_handle_open_and_records_db_lock_retry() {
    let dir = std::env::temp_dir().join(format!("ks-code-cd175-176-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    offline_ledger::configure(dir.clone(), true);

    let key = Key::generate().unwrap();
    let mut owner = Ledger::open(&dir, &key).unwrap();
    let project = owner.add_project("App", None).unwrap();
    let thread = owner.start_thread(&project, None).unwrap();

    let reader = Ledger::open(&dir, &key).unwrap();
    assert!(!reader.is_owner());

    let err = owner.rewrite_deleting(&HashSet::from([thread.clone()]), false).unwrap_err();
    assert!(matches!(err, LedgerError::InUse), "expected InUse, got {err:?}");

    let journal_path = offline_ledger::fault_journal_path(&dir);
    let raw = std::fs::read_to_string(&journal_path)
        .expect("real InUse failure must write fault-journal.jsonl");
    assert!(raw.contains("DB_LOCK_RETRY"), "expected DB_LOCK_RETRY in {raw}");

    drop(reader);
    assert!(owner.rewrite_deleting(&HashSet::from([thread]), false).is_ok());

    drop(owner);
    let _ = std::fs::remove_dir_all(&dir);
}
