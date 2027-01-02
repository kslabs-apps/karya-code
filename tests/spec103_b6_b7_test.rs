// Regression tests for Spec 103 Wave B security fixes in Karya Code (B6, B7).

use ks_code_cli::clipboard_tags::tags_indicate_concealed;
use ks_code_core::attention::AttentionHub;
use ks_code_core::ledger::{ProjectId, ThreadId};
use ks_code_core::provider::{Ask, AskKind};
use ks_code_core::utilities::{ClipboardClip, bundle_paste_deck_markdown};

// issue: CD-177
#[test]
fn non_empty_detail_never_offers_always_allow_via_hub() {
    let hub = AttentionHub::in_memory();
    let project = ProjectId("p-b6".into());
    let thread = ThreadId("t-b6".into());
    let ask_other_cwd = Ask {
        id: "ask-cwd".into(),
        call: "call-cwd".into(),
        kind: AskKind::Command,
        what: "git status".into(),
        also: Vec::new(),
        detail: "cwd: /tmp".into(),
        files: false,
        server: None,
    };
    let row = hub.push_ask(project.clone(), thread.clone(), None, &ask_other_cwd, 1_000).unwrap();
    assert!(!row.choices.iter().any(|c| c.id == "always_allow"));
    let row_forced = hub.push_ask_with_options(project.clone(), thread.clone(), None, &ask_other_cwd, 1_100, true).unwrap();
    assert!(!row_forced.choices.iter().any(|c| c.id == "always_allow"));

    let ask_empty = Ask { id: "ask-empty".into(), detail: String::new(), ..ask_other_cwd };
    let row_empty = hub.push_ask(project, thread, None, &ask_empty, 1_200).unwrap();
    assert!(row_empty.choices.iter().any(|c| c.id == "always_allow"));
}

// issue: CD-178
#[test]
fn concealed_pasteboard_tags_flag_secret_and_skip_bundle() {
    let tags = vec!["de.petermaurer.TransientPasteboardType".to_owned()];
    assert!(tags_indicate_concealed(&tags));

    let bundle = bundle_paste_deck_markdown(&[
        ClipboardClip {
            text: "secret-otp-123456".into(),
            label: None,
            source_app: None,
            format_tags: tags,
            is_concealed_flag: true,
        },
        ClipboardClip::plain("ordinary snippet"),
    ]);
    assert_eq!(bundle.skipped_concealed, 1);
    assert_eq!(bundle.included, 1);
    assert!(!bundle.markdown.contains("secret-otp-123456"));
    assert!(bundle.markdown.contains("ordinary snippet"));
}
