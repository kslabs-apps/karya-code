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
/// `settled_took_changes`, `needs_review`, `work_folder`, or `check_folder`. Prove a strict 1.5.0 struct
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
            check_folder: None,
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

#[test]
fn ask_gone_keeps_row_and_marks_agent_stopped_waiting() {
    let hub = AttentionHub::in_memory();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let ask = sample_ask("ask-gone-1", "rm -f temp.txt");
    let row = hub.push_ask(p, t.clone(), None, &ask, 1_000).unwrap();
    assert!(!hub.get(&row.id).unwrap().agent_stopped_waiting);

    assert!(hub.mark_ask_gone(&t, "ask-gone-1").unwrap());
    let still = hub.get(&row.id).expect("row must remain after AskGone");
    assert!(still.agent_stopped_waiting);
    assert_eq!(hub.total_count(), 1);
    assert!(!hub.mark_ask_gone(&t, "does-not-exist").unwrap());
}

#[test]
fn late_answer_after_two_hours_restarts_ended_agent_and_never_runs_twice() {
    let hub = AttentionHub::in_memory();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let start_ms = 1_700_000_000_000u64;
    let two_hours_later = start_ms + 2 * 60 * 60 * 1_000;

    let row = hub.push_ask(p, t.clone(), None, &sample_ask("a-late", "echo run-once"), start_ms).unwrap();
    assert_eq!(hub.mark_thread_process_ended(&t).unwrap(), 1);
    assert!(hub.get(&row.id).unwrap().agent_stopped_waiting);

    // First answer 2 hours later succeeds and marks `waiting.agent_stopped_waiting == true`
    // so the caller restarts the ended agent with the answer.
    match hub.answer_at(&row.id, AnswerReply::AllowOnce, AnswerFrom::Mac, two_hours_later).unwrap() {
        AnswerOutcome::Accepted { waiting, reply, from } => {
            assert!(waiting.agent_stopped_waiting);
            assert_eq!(reply, AnswerReply::AllowOnce);
            assert_eq!(from, AnswerFrom::Mac);
        }
        other => panic!("expected Accepted, got {other:?}"),
    }

    // Second answer (e.g. from phone or double click) is refused so the command never runs twice.
    match hub.answer_at(&row.id, AnswerReply::AllowOnce, AnswerFrom::Phone, two_hours_later + 500).unwrap() {
        AnswerOutcome::AlreadyAnswered { message, .. } => {
            assert_eq!(message, "already answered on the Mac");
        }
        other => panic!("expected AlreadyAnswered, got {other:?}"),
    }
}

#[test]
fn journal_entries_contain_only_fixed_words_and_numbers_never_secrets_or_text() {
    let dir = std::env::temp_dir().join(format!("ks-att-journal-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    journal::configure(dir.clone(), true);

    let hub = AttentionHub::in_memory();
    let p = ProjectId("secret-project-name".into());
    let t = ThreadId("t-sec".into());
    let mut ask = sample_ask("a-sec", "curl -H 'Authorization: Bearer sk-secret123456' https://example.com");
    ask.detail = "SUPER_PRIVATE_PROMPT_TEXT sk-secret123456".into();
    let row = hub.push_ask(p, t.clone(), None, &ask, 1_000).unwrap();
    assert!(hub.mark_ask_gone(&t, "a-sec").unwrap());
    let _ = hub.answer_at(&row.id, AnswerReply::AllowOnce, AnswerFrom::Mac, 4_500).unwrap();
    journal::record_late_answer_restart(true);
    journal::record_app_start(0.27);

    let raw = std::fs::read_to_string(journal::file_of(&dir)).expect("journal.jsonl must exist");
    assert!(raw.contains("\"waiting-started\""), "{raw}");
    assert!(raw.contains("\"agent-stopped-waiting\""), "{raw}");
    assert!(raw.contains("\"waiting-answered\""), "{raw}");
    assert!(raw.contains("\"late-answer-restarted\""), "{raw}");
    assert!(raw.contains("\"app-started\""), "{raw}");
    assert!(raw.contains("\"reason\":\"permission\""), "{raw}");
    assert!(raw.contains("3.5"), "expected waited_secs=3.5: {raw}");
    assert!(!raw.contains("sk-secret123456"), "secret leaked into journal: {raw}");
    assert!(!raw.contains("SUPER_PRIVATE_PROMPT_TEXT"), "prompt text leaked into journal: {raw}");
    assert!(!raw.contains("secret-project-name"), "project name leaked into journal: {raw}");
    assert!(!raw.contains("curl"), "command leaked into journal: {raw}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn point1_same_command_allowed_twice_and_bring_back_settles_twice() {
    let hub = AttentionHub::in_memory();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let now = 1_700_000_000_000u64;

    let r1 = hub.push_ask(p.clone(), t.clone(), None, &sample_ask("a1", "cargo test"), now).unwrap();
    let out1 = hub.answer_at(&r1.id, AnswerReply::AllowOnce, AnswerFrom::Mac, now + 100).unwrap();
    assert!(matches!(out1, AnswerOutcome::Accepted { .. }), "first allow must succeed: {out1:?}");

    let r2 = hub.push_ask(p.clone(), t.clone(), None, &sample_ask("a2", "cargo test"), now + 200).unwrap();
    let out2 = hub.answer_at(&r2.id, AnswerReply::AllowOnce, AnswerFrom::Mac, now + 300).unwrap();
    assert!(matches!(out2, AnswerOutcome::Accepted { .. }), "second identical command must be allowed: {out2:?}");

    let rev1 = hub.push_review(p.clone(), t.clone(), "w1".into(), "Review w1".into(), "diff".into(), now + 400).unwrap();
    let rout1 = hub.answer_at(&rev1.id, AnswerReply::TakeAndSettle, AnswerFrom::Mac, now + 500).unwrap();
    assert!(matches!(rout1, AnswerOutcome::Accepted { .. }), "first settle must succeed: {rout1:?}");

    let rev2 = hub.push_review(p, t, "w1".into(), "Review w1".into(), "diff".into(), now + 600).unwrap();
    let rout2 = hub.answer_at(&rev2.id, AnswerReply::TakeAndSettle, AnswerFrom::Mac, now + 700).unwrap();
    assert!(matches!(rout2, AnswerOutcome::Accepted { .. }), "bring-back second settle must succeed: {rout2:?}");
}

#[test]
fn b0_p1_question_from_live_call_marks_stopped_on_open_and_end() {
    let dir = std::env::temp_dir().join(format!("ks-att-b0p1-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = crate::ledger::Ledger::open(&dir, &key).unwrap();
    let seal = ledger.attention_seal();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let call = AskPersonCall {
        kind: AskPersonKind::Text,
        sentence: "Name the release?".into(),
        choices: Vec::new(),
        detail: String::new(),
    };
    let hub = AttentionHub::open(dir.clone(), seal.clone());
    let row = hub.push_ask_person_with_call(p, t.clone(), None, &call, Some("call-q-1".into()), 1_000).unwrap();
    assert!(!hub.get(&row.id).unwrap().agent_stopped_waiting);
    assert_eq!(hub.mark_thread_process_ended(&t).unwrap(), 1);
    assert!(hub.get(&row.id).unwrap().agent_stopped_waiting);
    drop(hub);

    let hub2 = AttentionHub::open(dir.clone(), seal);
    assert!(hub2.get(&row.id).unwrap().agent_stopped_waiting);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_waiting_reply_maps_always_allow_and_terminal_still_refuses_it() {
    assert_eq!(parse_waiting_reply("always_allow", None), Some(AnswerReply::AlwaysAllowCommand));
    assert_eq!(parse_waiting_reply("allow_once", None), Some(AnswerReply::AllowOnce));
    assert_eq!(parse_waiting_reply("deny", None), Some(AnswerReply::Deny));
    assert_eq!(parse_waiting_reply("take_and_settle", None), Some(AnswerReply::TakeAndSettle));
    assert_eq!(parse_waiting_reply("settle_without", None), Some(AnswerReply::SettleWithout));

    let dir = std::env::temp_dir().join(format!("ks-att-parse-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = crate::ledger::Ledger::open(&dir, &key).unwrap();
    let hub = AttentionHub::open(dir.clone(), ledger.attention_seal());
    let ask_empty_detail = Ask { detail: String::new(), ..sample_ask("a1", "cargo test") };
    let row = hub.push_ask_with_options(ProjectId("p1".into()), ThreadId("t1".into()), None, &ask_empty_detail, 1_000, true).unwrap();
    assert_eq!(parse_waiting_reply("2", Some(&row)), Some(AnswerReply::AlwaysAllowCommand));
    assert_eq!(parse_waiting_reply("3", Some(&row)), Some(AnswerReply::Deny));
    let err = hub.answer_at(&row.id, AnswerReply::AlwaysAllowCommand, AnswerFrom::Terminal, 1_100).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(hub.get(&row.id).is_some(), "refused terminal always_allow must keep row pending");
    let _ = std::fs::remove_dir_all(&dir);
}

// issue: CD-177
#[test]
fn non_empty_detail_never_offers_always_allow_choice() {
    let hub = AttentionHub::in_memory();
    let p = ProjectId("p1".into());
    let t = ThreadId("t1".into());
    let ask_other_cwd = Ask {
        id: "cwd-1".into(),
        call: "call-1".into(),
        kind: AskKind::Command,
        what: "git status".into(),
        also: Vec::new(),
        detail: "cwd: /tmp".into(),
        files: false,
        server: None,
    };
    let row_push = hub.push_ask(p.clone(), t.clone(), None, &ask_other_cwd, 1_000).unwrap();
    assert!(!row_push.choices.iter().any(|c| c.id == "always_allow"));
    let row_opts = hub.push_ask_with_options(p.clone(), t.clone(), None, &ask_other_cwd, 1_100, true).unwrap();
    assert!(!row_opts.choices.iter().any(|c| c.id == "always_allow"));

    let ask_empty = Ask { detail: String::new(), id: "cwd-2".into(), ..ask_other_cwd };
    let row_empty = hub.push_ask(p, t, None, &ask_empty, 1_200).unwrap();
    assert!(row_empty.choices.iter().any(|c| c.id == "always_allow"));
}

#[test]
fn remove_all_for_thread_drops_review_while_remove_for_thread_keeps_it() {
    let dir = std::env::temp_dir().join(format!("ks-att-remall-{}-{:?}", std::process::id(), thread::current().id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let key = crate::ledger::Key::generate().unwrap();
    let ledger = crate::ledger::Ledger::open(&dir, &key).unwrap();
    let seal = ledger.attention_seal();
    let p = ProjectId("p1".into());
    let t1 = ThreadId("t1".into());
    let t2 = ThreadId("t2".into());
    let hub = AttentionHub::open(dir.clone(), seal.clone());

    let ask_t1 = hub.push_ask(p.clone(), t1.clone(), None, &sample_ask("a1", "cargo test"), 1_000).unwrap();
    let rev_t1 = hub.push_review(p.clone(), t1.clone(), "w1".into(), "Review t1".into(), "diff".into(), 1_100).unwrap();
    let ask_t2 = hub.push_ask(p.clone(), t2.clone(), None, &sample_ask("a2", "ls"), 1_200).unwrap();
    let rev_t2 = hub.push_review(p, t2.clone(), "w2".into(), "Review t2".into(), "diff".into(), 1_300).unwrap();

    // Stop (`remove_for_thread`) drops Permission/Question/Release for t1, keeps Review and t2.
    assert_eq!(hub.remove_for_thread(&t1).unwrap(), 1);
    assert!(hub.get(&ask_t1.id).is_none());
    assert!(hub.get(&rev_t1.id).is_some(), "remove_for_thread must keep Reason::Review");
    assert!(hub.get(&ask_t2.id).is_some());
    assert!(hub.get(&rev_t2.id).is_some());

    // Delete (`remove_all_for_thread`) drops Review and any other row for t1, keeps t2.
    let ask_t1_b = hub.push_ask(ProjectId("p1".into()), t1.clone(), None, &sample_ask("a3", "pwd"), 1_400).unwrap();
    assert_eq!(hub.remove_all_for_thread(&t1).unwrap(), 2);
    assert!(hub.get(&ask_t1_b.id).is_none());
    assert!(hub.get(&rev_t1.id).is_none(), "remove_all_for_thread must drop Reason::Review");
    assert!(hub.get(&ask_t2.id).is_some());
    assert!(hub.get(&rev_t2.id).is_some());
    drop(hub);

    // Persisted across reopen.
    let hub2 = AttentionHub::open(dir.clone(), seal);
    assert!(hub2.get(&rev_t1.id).is_none());
    assert!(hub2.get(&ask_t2.id).is_some());
    assert!(hub2.get(&rev_t2.id).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}
