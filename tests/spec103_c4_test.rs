// Regression tests for Spec 103 Wave C (C4) wiring in Karya Code.

use ks_code_core::html_to_md::{html_to_markdown, looks_like_html};
use ks_code_core::loop_guard::{EditCircuitBreaker, EditGuardOutcome, canonical_json_string, serialize_tool_schemas};
use ks_code_core::tools::Tool;
use ks_code_core::ui_settle::{MAX_SETTLE_WAIT_MS, SettleConfig, SettleOutcome, UiSnapshot, wait_for_settle};

// issue: CD-179
#[test]
fn c4_loop_guard_circuit_breaker_and_deterministic_schema_contract() {
    let mut breaker = EditCircuitBreaker::new();
    for step in 1..=5 {
        assert!(!breaker.record_edit("src/main.rs").should_escalate(), "edit {step}");
    }
    let sixth = breaker.record_edit("./src/main.rs");
    assert!(matches!(sixth, EditGuardOutcome::Escalate { edits: 6, .. }), "{sixth:?}");
    breaker.record_green_tests();
    assert!(!breaker.record_edit("src/main.rs").should_escalate());

    const TOOL_B: Tool = Tool { name: "b", about: "B", input: r#"{"type":"object","properties":{"z":{"type":"string"},"a":{"type":"number"}}}"# };
    const TOOL_A: Tool = Tool { name: "a", about: "A", input: r#"{"properties":{"x":{"type":"boolean"}},"type":"object"}"# };
    let s1 = serialize_tool_schemas(&[&TOOL_B, &TOOL_A]);
    let s2 = serialize_tool_schemas(&[&TOOL_A, &TOOL_B]);
    assert_eq!(s1, s2);
    let parsed: serde_json::Value = serde_json::from_str(&s1).unwrap();
    assert_eq!(canonical_json_string(&parsed), s1);
}

// issue: CD-180
#[test]
fn c4_html_detection_and_markdown_compaction_strip_bloat() {
    assert!(!looks_like_html("plain text with a < b && c > d"));
    assert!(!looks_like_html("Vec<String> and Result<T, E>"));
    let html = "<!doctype html><html><head><style>.a{color:blue}</style></head><body>\
                <nav><a href=\"/n\">Nav</a></nav><main><h1>Title</h1><p>Body</p></main>\
                <script>var x = 'noise';</script></body></html>";
    assert!(looks_like_html(html));
    let out = html_to_markdown(html);
    assert!(out.markdown.contains("# Title"));
    assert!(out.markdown.contains("Body"));
    assert!(!out.markdown.contains("noise"));
    assert!(!out.markdown.contains("color:blue"));
    assert!(!out.markdown.contains("Nav"));
}

// issue: CD-181
#[test]
fn c4_ui_settle_stabilizes_and_clamps_wait_to_400ms() {
    let seq = [1u64, 2, 7, 7, 7];
    let mut i = 0usize;
    let clock = std::cell::Cell::new(0u64);
    let settled = wait_for_settle(
        SettleConfig::default(),
        || {
            let h = seq[i.min(seq.len() - 1)];
            i += 1;
            UiSnapshot::from_tree_hash(h)
        },
        |d| clock.set(clock.get() + d),
        || clock.get(),
    );
    assert!(matches!(settled, SettleOutcome::Settled { elapsed_ms, .. } if elapsed_ms <= MAX_SETTLE_WAIT_MS));

    let mut tick = 0u64;
    let clock2 = std::cell::Cell::new(0u64);
    let timed_out = wait_for_settle(
        SettleConfig { max_wait_ms: 9_000, poll_interval_ms: 50, required_stable_samples: 2, max_tile_delta: 4 },
        || {
            tick += 1;
            UiSnapshot::from_tree_hash(tick)
        },
        |d| clock2.set(clock2.get() + d),
        || clock2.get(),
    );
    assert_eq!(timed_out.elapsed_ms(), MAX_SETTLE_WAIT_MS);
    assert!(!timed_out.is_settled());
}
