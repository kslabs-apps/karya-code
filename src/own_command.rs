//! Person-typed `!command` (result attached to next message) and `!!command` (local-only, never
//! sent to a model provider and never written to disk or the ledger).

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
pub use ks_code_core::provider::{USER_COMMAND_MAX_BYTES, UserCommandResult, run_user_command};

use crate::strings::{Language, Texts};
use crate::theme::{COMPACT_LINE, Colors, code_font};

/// First-time one-line notice shown before/when a `!` command's result will be sent to a provider.
pub const SHARE_NOTICE_TEXT: &str = "The result of ! commands goes to the model's provider.";

const TRUNCATED_SUFFIX: &str = "\n[Output truncated at 32 KB.]";
const MAX_COMMAND_HEADER_BYTES: usize = 2048;

/// A one-line shell command typed directly by the person in the message box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnCommand {
    /// `!<cmd>` — run locally and share the capped result in the next message to the model.
    Share(String),
    /// `!!<cmd>` — run locally and show the result only in memory; never send or store it.
    LocalOnly(String),
}

/// Parses a one-line `!command` or `!!command` typed directly by the person.
///
/// Strictly returns `None` when:
/// - `all_typed_by_person` is `false` (pasted text, `@` insertion, `"Send to..."`, comments, links,
///   or model output must never be executed),
/// - `text` contains `\n` or `\r` (single line only), or
/// - the command after `!` / `!!` is empty after trimming.
pub fn parse_typed_command(text: &str, all_typed_by_person: bool) -> Option<OwnCommand> {
    if !all_typed_by_person || text.contains(['\n', '\r']) {
        return None;
    }
    if let Some(rest) = text.strip_prefix("!!") {
        let cmd = rest.trim();
        if cmd.is_empty() {
            None
        } else {
            Some(OwnCommand::LocalOnly(cmd.to_owned()))
        }
    } else if let Some(rest) = text.strip_prefix('!') {
        let cmd = rest.trim();
        if cmd.is_empty() {
            None
        } else {
            Some(OwnCommand::Share(cmd.to_owned()))
        }
    } else {
        None
    }
}

fn status_text(result: &UserCommandResult) -> String {
    if result.stopped {
        "stopped".to_owned()
    } else if result.timed_out {
        "timed out".to_owned()
    } else if let Some(code) = result.exit_code {
        format!("exit {code}")
    } else {
        "ended without exit code".to_owned()
    }
}

fn cap_utf8(text: &str, max_bytes: usize) -> &str {
    let end = text.floor_char_boundary(max_bytes);
    &text[..end]
}

/// Formats a `!` command's result for inclusion in the next message to the model provider.
///
/// Always returns valid UTF-8 and caps the total formatted string at [`USER_COMMAND_MAX_BYTES`]
/// (32 KB), including the command, exit/timeout/stopped status, and output.
pub fn format_for_next_message(command: &str, result: &UserCommandResult) -> String {
    let cmd_preview = if command.len() > MAX_COMMAND_HEADER_BYTES {
        format!("{}...", cap_utf8(command, MAX_COMMAND_HEADER_BYTES))
    } else {
        command.to_owned()
    };
    let status = status_text(result);
    let header = format!("Command run by user: {cmd_preview}\nStatus: {status}\n\n");
    let raw_output = if result.output.is_empty() {
        "(no output)"
    } else {
        result.output.as_str()
    };

    let available = USER_COMMAND_MAX_BYTES.saturating_sub(header.len());
    let needs_truncation = result.truncated || raw_output.len() > available;
    if !needs_truncation {
        return format!("{header}{raw_output}");
    }

    let body_budget = available.saturating_sub(TRUNCATED_SUFFIX.len());
    let sliced = cap_utf8(raw_output, body_budget);
    format!("{header}{sliced}{TRUNCATED_SUFFIX}")
}

/// Ephemeral in-memory result of a `!!command`.
///
/// Intentionally does **not** derive `Serialize` or `Deserialize` — this output must never be
/// written to disk, sent to a model provider, or recorded in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCommandOutput {
    pub command: String,
    pub result: UserCommandResult,
    /// `true` for `!!command` (local only, never sent), `false` for `!command` (sent with next message).
    pub is_local: bool,
}

/// Tracks whether the first-time one-line notice for `!` commands has been shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShareNoticeState {
    pub shown: bool,
}

impl ShareNoticeState {
    pub fn new() -> Self {
        Self { shown: false }
    }

    /// Returns `true` the first time a `!` command is run and marks the notice as shown.
    pub fn take_first_notice(&mut self) -> bool {
        if self.shown {
            false
        } else {
            self.shown = true;
            true
        }
    }
}

fn localized_or(lang: Language, key: &str, fallback: &'static str) -> SharedString {
    let text = lang.text(key);
    if text.as_ref() == key {
        SharedString::new_static(fallback)
    } else {
        lang.t(key)
    }
}

fn localized_status(lang: Language, result: &UserCommandResult) -> SharedString {
    if result.stopped {
        localized_or(lang, "own_command.status_stopped", "Stopped")
    } else if result.timed_out {
        localized_or(lang, "own_command.status_timed_out", "Timed out")
    } else if let Some(code) = result.exit_code {
        let key = "own_command.status_exit";
        let raw = lang.text(key);
        if raw.as_ref() == key {
            format!("Exit {code}").into()
        } else {
            lang.with(key, "code", &code.to_string())
        }
    } else {
        localized_or(lang, "own_command.status_no_exit", "Ended without exit code")
    }
}

/// Renders the one-line first-time notice explaining that `!` command output goes to the provider.
pub fn render_share_notice(c: Colors, lang: Language) -> AnyElement {
    let text = localized_or(lang, "own_command.share_notice", SHARE_NOTICE_TEXT);
    div()
        .id("own-command-share-notice")
        .role(Role::Status)
        .aria_label(text.clone())
        .w_full()
        .px_3()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .text_size(px(12.))
        .line_height(px(12. * COMPACT_LINE))
        .text_color(c.subtle)
        .child(text)
        .into_any_element()
}

/// Renders an ephemeral `!command` / `!!command` output banner with a dismiss button.
pub fn render_local_command_banner<F>(
    local: &LocalCommandOutput,
    c: Colors,
    lang: Language,
    on_dismiss: F,
) -> AnyElement
where
    F: Fn(&mut Window, &mut App) + 'static,
{
    let (badge, prefix) = if local.is_local {
        (localized_or(lang, "own_command.local_badge", "Local only — not sent"), "!!")
    } else {
        (localized_or(lang, "own_command.shared_badge", "Sent with next message"), "!")
    };
    let dismiss_label = localized_or(lang, "own_command.dismiss", "Dismiss");
    let status = localized_status(lang, &local.result);
    let output_text: SharedString = if local.result.output.is_empty() {
        localized_or(lang, "own_command.no_output", "(no output)")
    } else {
        SharedString::from(local.result.output.clone())
    };
    let banner_label: SharedString = format!("{badge}: {prefix}{}", local.command).into();
    let command_text: SharedString = format!("{prefix}{}", local.command).into();
    let has_warning = local.result.stopped || local.result.timed_out || matches!(local.result.exit_code, Some(code) if code != 0);
    let status_color = if has_warning { c.warning } else { c.subtle };

    let mut banner = div()
        .id("local-command-banner")
        .role(Role::Status)
        .aria_label(banner_label)
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .px_2()
                                .py(px(2.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(c.hairline)
                                .bg(c.raised)
                                .text_size(px(11.))
                                .line_height(px(11. * COMPACT_LINE))
                                .text_color(c.subtle)
                                .child(badge),
                        )
                        .child(
                            div()
                                .font(code_font())
                                .text_size(px(12.))
                                .line_height(px(12. * COMPACT_LINE))
                                .text_color(c.text)
                                .child(command_text),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .line_height(px(11. * COMPACT_LINE))
                                .text_color(status_color)
                                .child(status),
                        ),
                )
                .child(
                    div()
                        .id("local-command-dismiss")
                        .role(Role::Button)
                        .aria_label(dismiss_label.clone())
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c.border)
                        .bg(c.raised)
                        .text_size(px(12.))
                        .line_height(px(12. * COMPACT_LINE))
                        .text_color(c.text)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| on_dismiss(window, cx))
                        .child(dismiss_label),
                ),
        )
        .child(
            div()
                .id("local-command-output")
                .max_h(px(240.))
                .overflow_y_scroll()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(c.hairline)
                .bg(c.bg)
                .font(code_font())
                .text_size(px(12.))
                .line_height(px(12. * COMPACT_LINE))
                .text_color(c.text)
                .child(output_text),
        );

    if local.result.truncated {
        let note = localized_or(lang, "own_command.truncated", "Output truncated at 32 KB.");
        banner = banner.child(
            div()
                .text_size(px(11.))
                .line_height(px(11. * COMPACT_LINE))
                .text_color(c.warning)
                .child(note),
        );
    }

    banner.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    #[test]
    fn pasted_text_never_parses_as_a_command() {
        assert_eq!(parse_typed_command("!rm x", false), None);
        assert_eq!(parse_typed_command("!!echo secret", false), None);
        assert_eq!(parse_typed_command("!echo hi", false), None);
    }

    #[test]
    fn multiline_text_never_parses_as_a_command() {
        assert_eq!(parse_typed_command("!\nls", true), None);
        assert_eq!(parse_typed_command("!echo hi\nwhoami", true), None);
        assert_eq!(parse_typed_command("!echo hi\r", true), None);
        assert_eq!(parse_typed_command("!!echo hi\r\nwhoami", true), None);
    }

    #[test]
    fn share_and_local_only_parse_single_line_commands() {
        assert_eq!(parse_typed_command("!echo hi", true), Some(OwnCommand::Share("echo hi".into())));
        assert_eq!(parse_typed_command("!  git status  ", true), Some(OwnCommand::Share("git status".into())));
        assert_eq!(parse_typed_command("!!echo secret", true), Some(OwnCommand::LocalOnly("echo secret".into())));
        assert_eq!(parse_typed_command("!!  pwd ", true), Some(OwnCommand::LocalOnly("pwd".into())));
        assert_eq!(parse_typed_command("", true), None);
        assert_eq!(parse_typed_command("!", true), None);
        assert_eq!(parse_typed_command("!   ", true), None);
        assert_eq!(parse_typed_command("!!", true), None);
        assert_eq!(parse_typed_command("!!   ", true), None);
        assert_eq!(parse_typed_command("hello !echo hi", true), None);
    }

    #[test]
    fn local_only_command_stays_ephemeral_and_pasted_never_runs() {
        assert_eq!(parse_typed_command("!rm x", false), None);
        let parsed = parse_typed_command("!!echo secret", true).expect("local command");
        assert_eq!(parsed, OwnCommand::LocalOnly("echo secret".into()));
        let local = LocalCommandOutput {
            command: "echo secret".into(),
            result: UserCommandResult {
                output: "secret".into(),
                exit_code: Some(0),
                timed_out: false,
                stopped: false,
                truncated: false,
            },
            is_local: true,
        };
        assert!(local.is_local);
        assert_eq!(local.command, "echo secret");
        assert_eq!(local.result.output, "secret");

        let shared = LocalCommandOutput {
            command: "echo share".into(),
            result: UserCommandResult {
                output: "share".into(),
                exit_code: Some(0),
                timed_out: false,
                stopped: false,
                truncated: false,
            },
            is_local: false,
        };
        assert!(!shared.is_local);
        assert_eq!(shared.command, "echo share");
        assert_eq!(shared.result.output, "share");

        // Confirm running a real command when cancelled never executes.
        let cancelled = Arc::new(AtomicBool::new(true));
        let res = run_user_command(Path::new("."), "echo should-not-run", Duration::from_secs(5), cancelled);
        assert!(res.stopped);
        assert!(res.output.is_empty());
    }

    #[test]
    fn format_for_next_message_caps_size_and_preserves_utf8() {
        let ok = UserCommandResult {
            output: "hello world".into(),
            exit_code: Some(0),
            timed_out: false,
            stopped: false,
            truncated: false,
        };
        let short = format_for_next_message("echo hello", &ok);
        assert!(short.contains("echo hello"));
        assert!(short.contains("exit 0"));
        assert!(short.contains("hello world"));

        let stopped = UserCommandResult {
            output: "partial".into(),
            exit_code: None,
            timed_out: false,
            stopped: true,
            truncated: false,
        };
        assert!(format_for_next_message("sleep 10", &stopped).contains("stopped"));

        let timed_out = UserCommandResult {
            output: String::new(),
            exit_code: None,
            timed_out: true,
            stopped: false,
            truncated: false,
        };
        assert!(format_for_next_message("sleep 99", &timed_out).contains("timed out"));

        // Multi-byte UTF-8 well over 32 KB (3-byte Devanagari + 4-byte emoji).
        let huge_utf8 = "अ🚀".repeat(10_000);
        assert!(huge_utf8.len() > USER_COMMAND_MAX_BYTES * 2);
        let huge_result = UserCommandResult {
            output: huge_utf8,
            exit_code: Some(0),
            timed_out: false,
            stopped: false,
            truncated: false,
        };
        let formatted = format_for_next_message("cat big.txt", &huge_result);
        assert!(formatted.len() <= USER_COMMAND_MAX_BYTES, "len={} > {}", formatted.len(), USER_COMMAND_MAX_BYTES);
        assert!(std::str::from_utf8(formatted.as_bytes()).is_ok());
        assert!(formatted.contains("truncated"));
        assert!(formatted.contains("cat big.txt"));
        assert!(formatted.contains("exit 0"));
    }

    #[test]
    fn share_notice_state_fires_once() {
        let mut state = ShareNoticeState::new();
        assert!(!state.shown);
        assert!(state.take_first_notice());
        assert!(state.shown);
        assert!(!state.take_first_notice());
        assert_eq!(SHARE_NOTICE_TEXT, "The result of ! commands goes to the model's provider.");
    }
}
