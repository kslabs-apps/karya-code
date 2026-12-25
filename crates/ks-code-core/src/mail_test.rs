use super::*;
use crate::ledger::{Key, Ledger};

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ks-code-mail-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn chat(
    thread: &str,
    project: &str,
    title: &str,
    state: ChatState,
    mode: MailMode,
    trust: MailTrust,
) -> ChatInfo {
    ChatInfo {
        thread: ThreadId(thread.into()),
        project: ProjectId(project.into()),
        title: title.into(),
        state,
        private: false,
        archived: false,
        rights: MailRights { mode, trust },
        agreed_providers: vec!["claude".into()],
        reading_provider: "claude".into(),
    }
}

#[test]
fn send_deliver_once_across_restart_and_idle_card() {
    let dir = temp_dir("normal");
    let key = Key::generate().unwrap();
    let mut ledger = Ledger::open(&dir, &key).unwrap();
    let p = ledger.add_project("मुख्य", None).unwrap();
    let t1 = ledger.start_thread(&p, None).unwrap();
    let t2 = ledger.start_thread(&p, None).unwrap();
    let t_idle = ledger.start_thread(&p, None).unwrap();

    let sender = chat(t1.as_str(), p.as_str(), "मुख्य बातचीत", ChatState::Working, MailMode::Write, MailTrust::AllowFileChanges);
    let working = chat(t2.as_str(), p.as_str(), "सहायक बातचीत", ChatState::Working, MailMode::Write, MailTrust::AllowFileChanges);
    let idle = chat(t_idle.as_str(), p.as_str(), "Idle", ChatState::Idle, MailMode::Write, MailTrust::AllowFileChanges);
    let mut archived = chat("t-arch", p.as_str(), "Old", ChatState::Idle, MailMode::Read, MailTrust::AskFirst);
    archived.archived = true;
    let mut private = chat("t-priv", p.as_str(), "Secret", ChatState::Working, MailMode::Read, MailTrust::AskFirst);
    private.private = true;

    let mb = MailBox::open_at(dir.clone(), ledger.mail_seal(), 1_000);

    // list_chats excludes self, archived, and private.
    let listed = mb.list_chats(&sender, &[sender.clone(), working.clone(), idle.clone(), archived.clone(), private.clone()]);
    let ids: Vec<&str> = listed.iter().map(|c| c.thread.as_str()).collect();
    assert_eq!(ids, vec![t2.as_str(), t_idle.as_str()]);

    // D106: sends directly without "Allow these two" consent prompt.
    let outcome = mb
        .send_mail(SendMailRequest {
            sender: &sender,
            receiver: &working,
            kind: MailKind::Note,
            body: "नया संस्करण तैयार है, पिन बदल दें।",
            origin_thread: Some(&t1),
            now_ms: 1_000,
        })
        .unwrap();
    let msg_id = outcome.message_id().to_owned();
    assert!(matches!(outcome, SendOutcome::Sent { wake: false, .. }));

    // Sealed file written on disk with 0600 mode and no plaintext leak.
    let msg_file = messages_dir(&dir).join(format!("{msg_id}.sealed"));
    let raw = std::fs::read(&msg_file).unwrap();
    assert!(!raw.windows(9).any(|w| w == "पिन".as_bytes()), "plaintext leaked");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&msg_file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(mail_dir(&dir)).unwrap().permissions().mode() & 0o777, 0o700);
    }

    // Idle receiver is NOT woken by default -> WaitingCard; wakes only with may_wake = true.
    let card = mb
        .send_mail(SendMailRequest {
            sender: &sender,
            receiver: &idle,
            kind: MailKind::Question,
            body: "are you free?",
            origin_thread: None,
            now_ms: 2_000,
        })
        .unwrap();
    assert!(matches!(card, SendOutcome::WaitingCard { ref from_title, .. } if from_title == "मुख्य बातचीत"));

    mb.set_pair_consent(&sender.thread, &idle.thread, PairConsent::Allowed { may_wake: true }).unwrap();
    let woke = mb
        .send_mail(SendMailRequest {
            sender: &sender,
            receiver: &idle,
            kind: MailKind::Question,
            body: "wake now",
            origin_thread: None,
            now_ms: 3_000,
        })
        .unwrap();
    assert!(matches!(woke, SendOutcome::Sent { wake: true, .. }));

    // Private and archived are always refused.
    assert!(matches!(
        mb.send_mail(SendMailRequest {
            sender: &sender,
            receiver: &archived,
            kind: MailKind::Note,
            body: "hi",
            origin_thread: None,
            now_ms: 4_000,
        }),
        Err(MailError::Refused(MailRefusal::Archived))
    ));
    assert!(matches!(
        mb.send_mail(SendMailRequest {
            sender: &sender,
            receiver: &private,
            kind: MailKind::Note,
            body: "hi",
            origin_thread: None,
            now_ms: 5_000,
        }),
        Err(MailError::Refused(MailRefusal::Private))
    ));

    // Crash after write -> recovered once on reopen.
    drop(mb);
    let mb2 = MailBox::open_at(dir.clone(), ledger.mail_seal(), 6_000);
    let pending = mb2.pending_for(&t2);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, msg_id);
    assert_eq!(pending[0].from_title, "मुख्य बातचीत");
    assert_eq!(pending[0].body, "नया संस्करण तैयार है, पिन बदल दें।");
    let framed = MailBox::format_message(&pending[0]);
    assert!(framed.starts_with("From the conversation \"मुख्य बातचीत\""));
    assert!(!is_mail_allowed_as_user_action());

    // Mark delivered -> receipt persisted first, file removed.
    assert!(mb2.mark_delivered(&msg_id, 7_000).unwrap());
    assert!(!msg_file.exists());
    assert!(mb2.is_delivered(&msg_id));

    // Simulate leftover file on disk after receipt recorded -> never delivered twice.
    save_message(&ledger.mail_seal(), &dir, &pending[0]).unwrap();
    drop(mb2);
    let mb3 = MailBox::open_at(dir.clone(), ledger.mail_seal(), 8_000);
    assert!(mb3.pending_for(&t2).is_empty());
    assert!(!msg_file.exists());

    // Ledger stays 1.5.0 compatible (zero mail events).
    drop(ledger);
    let reopened = Ledger::open(&dir, &key).unwrap();
    assert!(reopened.entries(&t1).unwrap().is_empty());
    assert_eq!(crate::ledger::EVENT_VERSION, 1);

    // Mail tools expose only list_chats, message_chat, wait_chat.
    let tool_names: Vec<&str> = MAIL_TOOLS.iter().map(|t| t.name).collect();
    assert_eq!(tool_names, vec!["list_chats", "message_chat", "wait_chat"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn twenty_message_stop_and_human_reset() {
    let mb = MailBox::in_memory();
    let a = chat("a", "p1", "A", ChatState::Working, MailMode::Write, MailTrust::AllowFileChanges);
    let b = chat("b", "p1", "B", ChatState::Working, MailMode::Write, MailTrust::AllowFileChanges);

    for i in 0..MAX_BACK_AND_FORTH as u64 {
        let (s, r) = if i % 2 == 0 { (&a, &b) } else { (&b, &a) };
        mb.send_mail(SendMailRequest {
            sender: s,
            receiver: r,
            kind: MailKind::Note,
            body: "ping",
            origin_thread: None,
            now_ms: 1_000 + i * 1_000,
        })
        .unwrap();
    }

    assert!(matches!(
        mb.send_mail(SendMailRequest {
            sender: &a,
            receiver: &b,
            kind: MailKind::Note,
            body: "twenty-first",
            origin_thread: None,
            now_ms: 25_000,
        }),
        Err(MailError::Refused(MailRefusal::BackAndForthLimit { count: 20, limit: 20 }))
    ));

    // Human message resets the back-and-forth counter and lets them continue right away.
    mb.record_human_message(&a.thread).unwrap();
    assert_eq!(mb.pair_streak(&a.thread, &b.thread), 0);
    assert!(mb
        .send_mail(SendMailRequest {
            sender: &a,
            receiver: &b,
            kind: MailKind::Note,
            body: "resumed",
            origin_thread: None,
            now_ms: 26_000,
        })
        .is_ok());
}

#[test]
fn rights_check_mode_and_trust() {
    let read_ask = MailRights { mode: MailMode::Read, trust: MailTrust::AskFirst };
    let read_bypass = MailRights { mode: MailMode::Read, trust: MailTrust::Bypass };
    let write_ask = MailRights { mode: MailMode::Write, trust: MailTrust::AskFirst };
    let write_files = MailRights { mode: MailMode::Write, trust: MailTrust::AllowFileChanges };
    let write_bypass = MailRights { mode: MailMode::Write, trust: MailTrust::Bypass };

    // Read -> Write refused regardless of trust.
    assert!(check_mail_rights(&read_ask, &write_ask).is_err());
    assert!(check_mail_rights(&read_bypass, &write_ask).is_err());
    // Write -> Read allowed when trust <= sender trust.
    assert!(check_mail_rights(&write_ask, &read_ask).is_ok());

    // Trust rank: AskFirst < AllowFileChanges < Bypass.
    assert!(check_mail_rights(&write_ask, &write_files).is_err());
    assert!(check_mail_rights(&write_ask, &write_bypass).is_err());
    assert!(check_mail_rights(&write_files, &write_bypass).is_err());

    // Same or lower rights allowed.
    assert!(check_mail_rights(&write_ask, &write_ask).is_ok());
    assert!(check_mail_rights(&write_files, &write_ask).is_ok());
    assert!(check_mail_rights(&write_files, &write_files).is_ok());
    assert!(check_mail_rights(&write_bypass, &write_files).is_ok());
    assert!(check_mail_rights(&write_bypass, &write_ask).is_ok());
    assert!(check_mail_rights(&write_bypass, &write_bypass).is_ok());
}
