use std::sync::{Arc, Barrier};
use std::thread;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::*;
use crate::helpers_store::{self, HelperFile, HelperRecord, HelperRecordState};
use crate::ledger::{Key, Ledger, ModelRef, ProjectId, ThreadId};

fn sample_ask(id: &str, cmd: &str) -> Ask {
    Ask {
        id: id.into(),
        call: "call-1".into(),
        kind: AskKind::Command,
        what: cmd.into(),
        also: Vec::new(),
        detail: format!("Run {cmd}"),
        files: false,
        server: None,
    }
}

#[test]
fn ordering_puts_blocking_oldest_first_then_reviews() {
    let hub = AttentionHub::in_memory();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());

    let rev_old = hub.push_review(p.clone(), t.clone(), "w1".into(), "Review old".into(), "".into(), 100).unwrap();
    let perm_new = hub.push_ask(p.clone(), t.clone(), None, &sample_ask("a2", "echo 2"), 500).unwrap();
    let q_mid = hub
        .push_ask_person(
            p.clone(),
            t.clone(),
            None,
            &parse_ask_person(&json!({"kind": "yes_no", "sentence": "Continue?"})).unwrap(),
            300,
        )
        .unwrap();
    let rel_oldest = hub.push_release(p.clone(), t.clone(), None, "Tag v1.6.0?".into(), "".into(), 200).unwrap();

    let order: Vec<String> = hub.pending().into_iter().map(|r| r.id).collect();
    assert_eq!(order, vec![rel_oldest.id, q_mid.id, perm_new.id, rev_old.id]);
}

#[test]
fn hash_bound_id_changes_when_command_or_detail_changes() {
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let id_a = waiting_id(&p, &t, None, Reason::Permission, "Run command: ls", "ls -la", &[]);
    let id_a_again = waiting_id(&p, &t, None, Reason::Permission, "Run command: ls", "ls -la", &[]);
    let id_b = waiting_id(&p, &t, None, Reason::Permission, "Run command: rm -rf tmp", "rm -rf tmp", &[]);
    let id_c = waiting_id(&p, &t, None, Reason::Permission, "Run command: ls", "ls -la; touch x", &[]);
    assert_eq!(id_a, id_a_again);
    assert_ne!(id_a, id_b);
    assert_ne!(id_a, id_c);
}

#[test]
fn concurrent_dual_answer_accepts_only_first_and_tells_second() {
    let hub = Arc::new(AttentionHub::in_memory());
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let row = hub.push_ask(p, t, None, &sample_ask("a1", "echo hi"), 10).unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let h1 = Arc::clone(&hub);
    let b1 = Arc::clone(&barrier);
    let id1 = row.id.clone();
    let t1 = thread::spawn(move || {
        b1.wait();
        h1.answer(&id1, AnswerReply::AllowOnce, AnswerFrom::Mac).unwrap()
    });

    let h2 = Arc::clone(&hub);
    let b2 = Arc::clone(&barrier);
    let id2 = row.id.clone();
    let t2 = thread::spawn(move || {
        b2.wait();
        h2.answer(&id2, AnswerReply::Deny, AnswerFrom::Phone).unwrap()
    });

    let r1 = t1.join().unwrap();
    let r2 = t2.join().unwrap();
    let mut accepted = 0;
    let mut already = None;
    for res in [r1, r2] {
        match res {
            AnswerOutcome::Accepted { .. } => accepted += 1,
            AnswerOutcome::AlreadyAnswered { message, .. } => already = Some(message),
            AnswerOutcome::NotFound => panic!("unexpected NotFound"),
        }
    }
    assert_eq!(accepted, 1);
    let msg = already.expect("second answer must receive AlreadyAnswered");
    assert!(
        msg == "already answered on the Mac" || msg == "already answered on the phone",
        "unexpected message: {msg}"
    );
    assert_eq!(hub.total_count(), 0);
}

#[test]
fn non_open_project_counts_and_routing_work() {
    let hub = AttentionHub::in_memory();
    let p_open = ProjectId("open-proj".into());
    let p_other = ProjectId("other-proj".into());
    let t_other = ThreadId("t-other".into());

    hub.push_ask(p_open.clone(), ThreadId("t-open".into()), None, &sample_ask("a1", "ls"), 10).unwrap();
    hub.push_ask(p_other.clone(), t_other.clone(), None, &sample_ask("a2", "pwd"), 20).unwrap();
    hub.push_review(p_other.clone(), t_other.clone(), "w2".into(), "Check diff".into(), "diff".into(), 30).unwrap();

    assert_eq!(hub.count_for_project(&p_open), 1);
    assert_eq!(hub.count_for_project(&p_other), 2);
    assert_eq!(hub.total_count(), 3);
    assert_eq!(hub.pending_for_project(&p_other).len(), 2);
}

#[test]
fn restart_keeps_all_five_waiting_and_marks_permission_stopped_waiting() {
    let dir = std::env::temp_dir().join(format!("ks-att-restart-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = Key::generate().unwrap();
    let ledger = Ledger::open(&dir, &key).unwrap();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());

    let hub = AttentionHub::open(dir.clone(), ledger.attention_seal());
    assert!(!hub.is_corrupt());
    let perm1 = hub.push_ask(p.clone(), t.clone(), None, &sample_ask("a1", "cargo test"), 10).unwrap();
    let perm2 = hub.push_ask(p.clone(), t.clone(), None, &sample_ask("a2", "git status"), 20).unwrap();
    let q = hub
        .push_ask_person(
            p.clone(),
            t.clone(),
            None,
            &parse_ask_person(&json!({"kind": "choice", "sentence": "Pick one", "choices": ["A", "B"]})).unwrap(),
            30,
        )
        .unwrap();
    let rel = hub.push_release(p.clone(), t.clone(), None, "Publish?".into(), "v1.6.0".into(), 40).unwrap();
    let rev = hub.push_review(p.clone(), t.clone(), "w1".into(), "Review w1".into(), "diff".into(), 50).unwrap();
    drop(hub);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Reopen as after an app crash/kill.
    let reopened = Ledger::open(&dir, &key).unwrap();
    let hub2 = AttentionHub::open(dir.clone(), reopened.attention_seal());
    assert!(!hub2.is_corrupt());
    assert_eq!(hub2.total_count(), 5, "nothing lost after restart");
    assert!(hub2.get(&perm1.id).unwrap().agent_stopped_waiting);
    assert!(hub2.get(&perm2.id).unwrap().agent_stopped_waiting);
    assert!(!hub2.get(&q.id).unwrap().agent_stopped_waiting);
    assert!(!hub2.get(&rel.id).unwrap().agent_stopped_waiting);
    assert!(!hub2.get(&rev.id).unwrap().agent_stopped_waiting);

    // Corrupt file must NOT be overwritten.
    drop(hub2);
    let garbage = b"corrupt-attention-bytes";
    std::fs::write(dir.join(FILE), garbage).unwrap();
    let corrupt_hub = AttentionHub::open(dir.clone(), reopened.attention_seal());
    assert!(corrupt_hub.is_corrupt());
    corrupt_hub.push_release(p, t, None, "Must not overwrite".into(), "".into(), 60).unwrap();
    assert_eq!(std::fs::read(dir.join(FILE)).unwrap(), garbage);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ask_person_parser_validates_all_kinds() {
    assert!(parse_ask_person(&json!({"kind": "yes_no", "sentence": "Proceed?"})).is_ok());
    assert!(parse_ask_person(&json!({"kind": "number", "sentence": "How many?"})).is_ok());
    assert!(parse_ask_person(&json!({"kind": "text", "sentence": "Enter note"})).is_ok());
    assert!(parse_ask_person(&json!({"kind": "release", "sentence": "Ship?"})).is_ok());
    let choice = parse_ask_person(&json!({"kind": "choice", "sentence": "Color?", "choices": ["Red", "Blue"]})).unwrap();
    assert_eq!(choice.choices.len(), 2);
    assert!(parse_ask_person(&json!({"kind": "choice", "sentence": "Missing choices"})).is_err());
    assert!(parse_ask_person(&json!({"kind": "yes_no", "sentence": "   "})).is_err());
    assert!(parse_ask_person(&json!({"kind": "bogus", "sentence": "Nope"})).is_err());
}

/// Released 1.5.0 does not know about `review_state`, `second_look`, `settled_at_ms`,
/// `settled_took_changes`, `needs_review`, or `work_folder`. Prove a strict 1.5.0 struct
/// still deserializes a 1.6.0 `HelperFile` cleanly with zero unknown `HelperRecordState` variants.
#[test]
fn helper_file_with_160_optional_fields_is_readable_by_150_schema() {
    #[derive(Debug, Deserialize, Serialize)]
    struct V150HelperRecord {
        id: String,
        title: String,
        task: String,
        model: ModelRef,
        #[serde(default)]
        steps: Vec<String>,
        #[serde(default)]
        last_report: String,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        branch: Option<String>,
        #[serde(default)]
        head_sha: Option<String>,
        state: HelperRecordState,
        #[serde(default)]
        may_change: bool,
        #[serde(default)]
        applied: bool,
    }
    #[derive(Debug, Deserialize)]
    struct V150HelperFile {
        next_id: usize,
        #[serde(default)]
        records: Vec<V150HelperRecord>,
    }

    let dir = std::env::temp_dir().join(format!("ks-att-compat-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = Key::generate().unwrap();
    let ledger = Ledger::open(&dir, &key).unwrap();
    let file = HelperFile {
        next_id: 2,
        records: vec![HelperRecord {
            id: "w1".into(),
            title: "review task".into(),
            task: "edit file".into(),
            model: ModelRef::new("fake", "wide"),
            steps: vec!["s1".into()],
            last_report: "done".into(),
            base: Some("abc".into()),
            branch: Some("karya/t1-w1".into()),
            head_sha: Some("def".into()),
            state: HelperRecordState::Done,
            may_change: true,
            applied: false,
            review_state: Some("review".into()),
            second_look: Some("Looks good.".into()),
            settled_at_ms: Some(1_700_000_000_000),
            settled_took_changes: Some(true),
            needs_review: Some(true),
            work_folder: Some("/work/demo".into()),
        }],
        ..Default::default()
    };
    helpers_store::save(&ledger, &dir, "t1", &file).unwrap();
    let raw = ledger.open_helpers("t1", &std::fs::read(helpers_store::file_path(&dir, "t1").unwrap()).unwrap()).unwrap();
    let parsed_150: V150HelperFile = serde_json::from_slice(&raw).expect("1.5.0 schema must read 1.6.0 HelperFile");
    assert_eq!(parsed_150.next_id, 2);
    assert_eq!(parsed_150.records.len(), 1);
    assert_eq!(parsed_150.records[0].state, HelperRecordState::Done);
    let _ = std::fs::remove_dir_all(&dir);
}
