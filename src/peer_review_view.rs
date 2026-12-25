//! UI helpers for Spec 40 peer review and Antigravity native `/swarm` status.
//! Pure, stateless rendering helpers so `shell.rs` and `swarm_view.rs` stay small.

use gpui::{
    ClickEvent, Div, ElementId, InteractiveElement, ParentElement, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use crate::strings::{Language, Texts};
use crate::theme::{COMPACT_LINE, Colors};

/// Which step of the automated peer-review round is currently running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerReviewPhase {
    Reviewing,
    Responding,
}

/// Label for the composer pill beside the model picker (`"Reviewer: Off"` / `"Reviewer: {name}"`).
pub fn reviewer_pill_label(reviewer_name: Option<&str>, l: Language) -> SharedString {
    let name = match reviewer_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(n) => SharedString::from(n.to_owned()),
        None => l.t("peer_reviewer.off"),
    };
    l.with("peer_review.pill", "name", &name)
}

/// One-line status text shown while peer review is active (`"{name} reviews (1 of 2)"`, etc.).
pub fn status_line_text(
    name: &str,
    round: u8,
    max_rounds: u8,
    phase: PeerReviewPhase,
    l: Language,
) -> SharedString {
    let key = match phase {
        PeerReviewPhase::Reviewing => "peer_review.status.reviewing",
        PeerReviewPhase::Responding => "peer_review.status.responding",
    };
    SharedString::from(
        l.t(key)
            .replace("{name}", name)
            .replace("{round}", &round.to_string())
            .replace("{max}", &max_rounds.to_string()),
    )
}

/// Single-line status bar with active review phase and a `Stop` button.
#[allow(clippy::too_many_arguments)]
pub fn peer_review_status_bar(
    id: impl Into<ElementId>,
    name: &str,
    round: u8,
    max_rounds: u8,
    phase: PeerReviewPhase,
    l: Language,
    c: Colors,
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let base_id = id.into();
    let label = status_line_text(name, round, max_rounds, phase, l);
    let stop_id = ElementId::Name(format!("{base_id}-stop").into());
    let stop_label = l.t("peer_review.stop");
    div()
        .id(base_id)
        .role(Role::Status)
        .aria_label(label.clone())
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded(px(8.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .text_size(px(13.))
        .child(div().flex_1().min_w_0().text_color(c.subtle).child(label))
        .child(
            div()
                .id(stop_id)
                .role(Role::Button)
                .aria_label(stop_label.clone())
                .focusable()
                .tab_stop(true)
                .flex_none()
                .px_2()
                .py_0p5()
                .rounded(px(6.))
                .border_2()
                .border_color(c.border)
                .text_size(px(12.))
                .text_color(c.text)
                .hover(|s| s.bg(c.hairline))
                .focus_visible(|s| s.border_color(c.accent))
                .cursor_pointer()
                .line_height(relative(COMPACT_LINE))
                .child(stop_label)
                .on_click(on_stop),
        )
}

/// Marker pill indicating a turn was started automatically by Karya, not typed by the person.
pub fn started_by_karya_pill(
    id: impl Into<ElementId>,
    l: Language,
    c: Colors,
) -> Stateful<Div> {
    let label = l.t("peer_review.started_by_karya");
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(label.clone())
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded(px(4.))
        .border_1()
        .border_color(c.hairline)
        .bg(c.surface)
        .text_size(px(11.))
        .text_color(c.subtle)
        .line_height(relative(COMPACT_LINE))
        .child(label)
}

/// Text shown in the `/swarm` bar instead of `Helper` and `At once` for Antigravity leaders.
pub fn antigravity_own_agents_label(l: Language) -> SharedString {
    l.t("swarm.bar.antigravity_own_agents")
}

/// Compact inline label for the `/swarm` bar when Antigravity leads with its own subagents.
pub fn antigravity_own_agents_badge(
    id: impl Into<ElementId>,
    l: Language,
    c: Colors,
) -> Stateful<Div> {
    let label = antigravity_own_agents_label(l);
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(label.clone())
        .flex_none()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(c.hairline)
        .bg(c.surface)
        .text_size(px(12.))
        .text_color(c.subtle)
        .line_height(relative(COMPACT_LINE))
        .child(label)
}

/// One-line notice text when the chosen peer reviewer is unavailable or not ready.
pub fn unavailable_notice_text(
    name: &str,
    reason: Option<&str>,
    l: Language,
) -> SharedString {
    match reason.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => SharedString::from(
            l.t("peer_review.unavailable_reason")
                .replace("{name}", name)
                .replace("{reason}", r),
        ),
        None => l.with("peer_review.unavailable", "name", name),
    }
}

/// One-line non-blocking warning notice when the peer reviewer is not ready.
pub fn unavailable_notice_line(
    id: impl Into<ElementId>,
    name: &str,
    reason: Option<&str>,
    l: Language,
    c: Colors,
) -> Stateful<Div> {
    let label = unavailable_notice_text(name, reason, l);
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(label.clone())
        .flex()
        .items_center()
        .px_3()
        .py_1p5()
        .rounded(px(8.))
        .border_1()
        .border_color(c.warning)
        .bg(c.surface)
        .text_size(px(13.))
        .text_color(c.warning)
        .child(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_label_handles_off_and_named_reviewer() {
        assert_eq!(reviewer_pill_label(None, Language::English).as_ref(), "Reviewer: Off");
        assert_eq!(reviewer_pill_label(Some("   "), Language::English).as_ref(), "Reviewer: Off");
        assert_eq!(
            reviewer_pill_label(Some("Claude Opus"), Language::English).as_ref(),
            "Reviewer: Claude Opus"
        );
        assert_eq!(reviewer_pill_label(None, Language::Hindi).as_ref(), "रिव्यूअर: बंद");
        assert_eq!(
            reviewer_pill_label(Some("Claude Opus"), Language::Hindi).as_ref(),
            "रिव्यूअर: Claude Opus"
        );
    }

    #[test]
    fn status_line_formats_phase_and_round_without_leftover_placeholders() {
        let en_rev = status_line_text("Claude Opus", 1, 2, PeerReviewPhase::Reviewing, Language::English);
        assert_eq!(en_rev.as_ref(), "Claude Opus reviews (1 of 2)");
        let en_ans = status_line_text("Antigravity", 2, 2, PeerReviewPhase::Responding, Language::English);
        assert_eq!(en_ans.as_ref(), "Antigravity answers review (2 of 2)");

        let hi_rev = status_line_text("Claude Opus", 1, 2, PeerReviewPhase::Reviewing, Language::Hindi);
        assert!(hi_rev.contains("Claude Opus") && hi_rev.contains('1') && hi_rev.contains('2'));
        assert!(!hi_rev.contains('{') && !hi_rev.contains('}'));
        let hi_ans = status_line_text("Antigravity", 2, 2, PeerReviewPhase::Responding, Language::Hindi);
        assert!(hi_ans.contains("Antigravity") && hi_ans.contains('2'));
        assert!(!hi_ans.contains('{') && !hi_ans.contains('}'));
    }

    #[test]
    fn antigravity_and_unavailable_helpers_format_cleanly() {
        assert_eq!(
            antigravity_own_agents_label(Language::English).as_ref(),
            "Antigravity uses its own agents"
        );
        assert!(!antigravity_own_agents_label(Language::Hindi).is_empty());

        let no_reason = unavailable_notice_text("Claude Opus", None, Language::English);
        assert!(no_reason.contains("Claude Opus") && !no_reason.contains('{'));
        let blank_reason = unavailable_notice_text("Claude Opus", Some("  "), Language::English);
        assert_eq!(no_reason, blank_reason);

        let with_reason = unavailable_notice_text("Claude Opus", Some("limit reached"), Language::English);
        assert!(with_reason.contains("Claude Opus") && with_reason.contains("limit reached"));
        assert!(!with_reason.contains('{'));

        let hi_reason = unavailable_notice_text("Claude Opus", Some("लॉगिन नहीं है"), Language::Hindi);
        assert!(hi_reason.contains("Claude Opus") && hi_reason.contains("लॉगिन नहीं है"));
        assert!(!hi_reason.contains('{'));
    }
}
