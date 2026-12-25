//! Reusable `"Report a problem"` button and pre-filled URL builder for a failed answer
//! (`Spec 35 C6`, `Spec 38 A12`).
//!
//! Only version, system, and sanitized provider/model identifiers are included — never chat text,
//! prompts, answers, file paths, raw error details, or API keys.

use gpui::{
    App, ClickEvent, Div, ElementId, InteractiveElement, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ks_code_core::journal;
use ks_code_core::ledger::ModelRef;

use crate::strings::{Language, Texts};
use crate::theme::{COMPACT_LINE, Colors};

/// Safe metadata attached to a failed-answer report. Guaranteed free of chat text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FailedReportContext {
    pub provider: Option<String>,
    pub model: Option<String>,
}

impl FailedReportContext {
    /// Builds a sanitized context using [`journal::sanitize_id`] so paths, keys, and prose are rejected.
    pub fn new(provider: Option<&str>, model: Option<&str>) -> Self {
        Self {
            provider: provider.and_then(journal::sanitize_id),
            model: model.and_then(journal::sanitize_id),
        }
    }

    /// Builds a sanitized context from an optional [`ModelRef`].
    pub fn from_model_ref(model: Option<&ModelRef>) -> Self {
        match model {
            Some(m) => Self::new(Some(m.provider.as_str()), Some(m.model.as_str())),
            None => Self::default(),
        }
    }

    /// Returns defensively re-sanitized `(provider, model)` values.
    pub fn sanitized(&self) -> (Option<String>, Option<String>) {
        (
            self.provider.as_deref().and_then(journal::sanitize_id),
            self.model.as_deref().and_then(journal::sanitize_id),
        )
    }

    /// Short display summary (`"provider · model"`, `"provider"`, `"model"`, or `""`).
    pub fn summary_line(&self) -> String {
        match self.sanitized() {
            (Some(p), Some(m)) => format!("{p} · {m}"),
            (Some(p), None) => p,
            (None, Some(m)) => m,
            (None, None) => String::new(),
        }
    }
}

/// Percent-encodes `value` using RFC 3986 unreserved bytes so query parameters cannot break or inject.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_upper(byte >> 4));
            out.push(hex_upper(byte & 0x0f));
        }
    }
    out
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Builds the public GitHub issue URL pre-filled with version, system, and sanitized provider/model.
/// Contains zero chat text, prompts, answers, paths, or raw error details.
pub fn failed_report_url(version: &str, ctx: &FailedReportContext) -> String {
    let system = if cfg!(windows) { "Windows" } else { "macOS" };
    let safe_version = version.replace(['\r', '\n'], "");
    let mut body = format!("Karya Code {safe_version}, {system}");
    let (provider, model) = ctx.sanitized();
    if let Some(p) = provider {
        body.push_str("\nProvider: ");
        body.push_str(&p);
    }
    if let Some(m) = model {
        body.push_str("\nModel: ");
        body.push_str(&m);
    }
    body.push_str("\n\n");
    format!(
        "https://github.com/kslabs-apps/karya-code/issues/new?body={}",
        percent_encode(&body)
    )
}

/// Styled compact `"Report a problem"` button ready to place beside a failed answer.
/// Clicking opens the pre-filled public GitHub issue form (version, system, provider, model only).
pub fn failed_answer_report_button(
    id: impl Into<ElementId>,
    ctx: FailedReportContext,
    version: &str,
    l: Language,
    c: Colors,
) -> Stateful<Div> {
    let url = failed_report_url(version, &ctx);
    failed_answer_report_button_with(
        id,
        l.t("problem_report.title"),
        l.t("problem_report.failed_a11y"),
        c,
        move |_, _, cx| cx.open_url(&url),
    )
}

/// Variant of [`failed_answer_report_button`] accepting a custom click handler
/// (for example, opening the in-app report panel instead of a browser URL).
pub fn failed_answer_report_button_with(
    id: impl Into<ElementId>,
    label: SharedString,
    aria_label: SharedString,
    c: Colors,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(aria_label)
        .focusable()
        .tab_stop(true)
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(8.))
        .border_2()
        .border_color(c.border)
        .text_size(px(12.))
        .text_color(c.subtle)
        .hover(|s| s.bg(c.hairline).text_color(c.text))
        .focus_visible(|s| s.border_color(c.accent).text_color(c.text))
        .cursor_pointer()
        .line_height(relative(COMPACT_LINE))
        .child(label)
        .on_click(on_click)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_sanitizes_provider_and_model_and_rejects_secrets_or_paths() {
        let ok = FailedReportContext::new(Some("anthropic"), Some("claude-sonnet-4-5"));
        assert_eq!(ok.provider.as_deref(), Some("anthropic"));
        assert_eq!(ok.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(ok.summary_line(), "anthropic · claude-sonnet-4-5");

        let vendor = FailedReportContext::from_model_ref(Some(&ModelRef::new(
            "openrouter",
            "qwen/qwen3-coder",
        )));
        assert_eq!(vendor.provider.as_deref(), Some("openrouter"));
        assert_eq!(vendor.model.as_deref(), Some("qwen/qwen3-coder"));

        let bad = FailedReportContext::new(
            Some("/Users/alice/my-secret-project"),
            Some("sk-ant-api03-TESTSECRET123456"),
        );
        assert!(bad.provider.is_none());
        assert!(bad.model.is_none());
        assert_eq!(bad.summary_line(), "");
    }

    #[test]
    fn url_contains_only_version_system_provider_and_model_with_no_chat_text() {
        let ctx = FailedReportContext::new(Some("anthropic"), Some("claude-sonnet-4-5"));
        let url = failed_report_url("1.6.1-dev+3", &ctx);
        assert!(url.starts_with(
            "https://github.com/kslabs-apps/karya-code/issues/new?body=Karya%20Code%201.6.1-dev%2B3%2C%20"
        ));
        assert!(url.contains("%0AProvider%3A%20anthropic"));
        assert!(url.contains("%0AModel%3A%20claude-sonnet-4-5"));
        assert!(!url.contains('&'), "query string must stay single-parameter: {url}");

        // Even if a caller constructs the struct literal bypassing `new()`, unsafe text is dropped.
        let bypassed = FailedReportContext {
            provider: Some("here is my private chat &title=injected".to_owned()),
            model: Some("/Users/alice/secret.rs".to_owned()),
        };
        let safe_url = failed_report_url("1.6.1", &bypassed);
        assert!(!safe_url.contains("private"));
        assert!(!safe_url.contains("injected"));
        assert!(!safe_url.contains("Provider"));
        assert!(!safe_url.contains("Model"));
        assert!(!safe_url.contains("secret"));
    }

    #[test]
    fn url_without_model_keeps_clean_base_format() {
        let url = failed_report_url("1.6.1", &FailedReportContext::default());
        assert!(
            url.starts_with("https://github.com/kslabs-apps/karya-code/issues/new?body=Karya%20Code%201.6.1%2C%20"),
            "{url}"
        );
        assert!(!url.contains("Provider"));
        assert!(!url.contains("Model"));
    }
}
