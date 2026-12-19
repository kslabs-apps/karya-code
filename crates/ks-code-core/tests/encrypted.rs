//! Saved conversations are encrypted, seen from outside: only the public interface and the files.

use ks_code_core::ledger::{Key, Ledger, LedgerError, Locked, Mode, ModelRef, TurnOutcome};

// issue: CD-001
#[test]
fn saved_conversations_cannot_be_read_without_the_key() {
    let dir = std::env::temp_dir().join(format!("ks-code-encrypted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = Key::generate().unwrap();
    let texts = ["निजी सवाल", "private answer", "my project", "/private/path"];
    let readable = |open: bool| {
        let mut all = Vec::new();
        for file in std::fs::read_dir(&dir).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            match std::fs::read(&path) {
                Ok(bytes) => all.extend(bytes),
                // Windows lets nobody read what is locked: the lock file, and SQLite's index of the journal. Both hold no text,
                // and are read once the ledger is closed. The database and its journal are always read.
                Err(e) if cfg!(windows) && open && e.raw_os_error() == Some(33) && (name.ends_with(".lock") || name.ends_with("-shm")) => {}
                Err(e) => panic!("{name}: {e}"),
            }
        }
        assert!(all.len() > 1000, "the files were looked at");
        texts.iter().any(|t| all.windows(t.len()).any(|w| w == t.as_bytes()))
    };
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let project = ledger.add_project(texts[2], Some(texts[3])).unwrap();
    let thread = ledger.start_thread(&project, None).unwrap();
    let model = ModelRef::new("provider", "model");
    let turn = ledger.begin_turn(&thread, texts[0], &model, Mode::Quick).unwrap();
    ledger.end_turn(&thread, &turn, &model, texts[1], TurnOutcome::Done, "").unwrap();
    assert!(!readable(true), "while it is open");
    drop(ledger);
    assert!(!readable(false), "after closing");

    assert!(matches!(Ledger::open(&dir, &Key::generate().unwrap()), Err(LedgerError::WrongKey)));
    assert_eq!(Locked::open(&dir).unwrap().key_id(), Some(key.id()));
    assert_eq!(Ledger::open(&dir, &key).unwrap().search("निजी", 5).unwrap().len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}
