//! Peer reviewer core logic (`Spec 40 §§1–4`).
//!
//! Pure, UI-free state machine and helpers for automatic mutual review between a main model and a
//! chosen peer reviewer, plus the Antigravity native parallel-agent prompt for `/swarm`.

use crate::ledger::ModelRef;

/// Maximum number of review rounds Karya runs automatically for one task (`Spec 40 §2`).
pub const MAX_REVIEWS: u8 = 2;

/// Exact peer-review system note injected for both models while a peer reviewer is selected
/// (`Spec 40 §3`). Model names come from the chosen models, never hardcoded.
pub fn peer_note(other_name: &str) -> String {
    let other = other_name.trim();
    format!(
        "You work with a peer, {other}. You review each other's work as equals. Do not accept a point only because {other} says it: check it in the files. If it is right, say so and repair it. If it is wrong or not worth it, push back and give the reason. If you know a better way, propose it. Say clearly what you checked and what you did not. The person decides what stays open."
    )
}

/// Returns `true` if `text` matches a message started automatically by Karya (`review_prompt`
/// or `main_response_prompt`), allowing `"Started by Karya"` markers to survive restarts.
pub fn is_karya_started_message(text: &str) -> bool {
    let t = text.trim_start();
    (t.starts_with("Review the changes ") && t.contains("just made in the files (read-only; do not edit anything)."))
        || (t.starts_with("Review round ") && t.contains("Look once more at what changed and at "))
        || (t.starts_with("Your peer reviewer (") && t.contains(") reviewed your work and left these points:"))
}

/// Computes the next peer reviewer when the user changes the main model (`Spec 40 §1`).
///
/// If the user selects the current reviewer as the main model, the two swap places so the former
/// main model becomes the reviewer. Guarantees the returned reviewer is never equal to `new_main`.
pub fn swap_on_main_change(
    current_main: Option<&ModelRef>,
    current_reviewer: Option<&ModelRef>,
    new_main: &ModelRef,
) -> Option<ModelRef> {
    if current_reviewer == Some(new_main) {
        current_main.filter(|m| *m != new_main).cloned()
    } else {
        current_reviewer.filter(|m| *m != new_main).cloned()
    }
}

/// Structured outcome parsed from a peer reviewer's message (`Spec 40 §2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewVerdict {
    /// No open issues found.
    Ok,
    /// One or more numbered review points were raised.
    Points,
    /// Issues remain open after review.
    StillOpen,
}

fn strip_markdown_wrappers(s: &str) -> &str {
    s.trim()
        .trim_matches(|c: char| matches!(c, '*' | '_' | '`' | '>' | '#' | ' '))
        .trim_end_matches(['.', '!'])
        .trim()
}

/// Parses a reviewer's reply into a [`ReviewVerdict`].
///
/// Checks an explicit `VERDICT: OK` / `VERDICT: POINTS` / `VERDICT: STILL OPEN` line FIRST (from
/// the end of the reply), then falls back to standalone plain `"OK"` vs `"still open"` vs
/// numbered/general points. Prose like `"Point 1 is OK, but point 2 needs fixing"` is therefore
/// never misparsed as [`ReviewVerdict::Ok`].
pub fn parse_review_verdict(text: &str) -> ReviewVerdict {
    for raw_line in text.lines().rev() {
        let cleaned = strip_markdown_wrappers(raw_line);
        let Some((head, tail)) = cleaned.split_once(':') else {
            continue;
        };
        if !head.trim().eq_ignore_ascii_case("verdict") {
            continue;
        }
        let value = strip_markdown_wrappers(tail).to_ascii_uppercase();
        let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
        match normalized.as_str() {
            "OK" => return ReviewVerdict::Ok,
            "POINTS" => return ReviewVerdict::Points,
            "STILL OPEN" | "STILL_OPEN" | "STILL-OPEN" | "OPEN" => {
                return ReviewVerdict::StillOpen;
            }
            _ => {}
        }
    }

    let whole = strip_markdown_wrappers(text);
    if whole.is_empty() {
        return ReviewVerdict::StillOpen;
    }
    if whole.eq_ignore_ascii_case("ok") {
        return ReviewVerdict::Ok;
    }

    let lower = whole.to_ascii_lowercase();
    if lower.contains("still open") && !has_numbered_points(text) {
        return ReviewVerdict::StillOpen;
    }

    ReviewVerdict::Points
}

fn has_numbered_points(text: &str) -> bool {
    text.lines().any(|line| {
        let t = line.trim_start();
        let digits = t.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && t[digits..].starts_with(['.', ')'])
    })
}

/// Current phase of [`PeerReviewMachine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewPhase {
    Idle,
    /// Peer reviewer is running review `round` (`1..=MAX_REVIEWS`).
    Reviewing { round: u8 },
    /// Main model is answering the points raised in review `round` (`1..MAX_REVIEWS`).
    MainResponding { round: u8 },
}

/// Action emitted by [`PeerReviewMachine`] for the shell/turn runner to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewAction {
    /// Nothing more to run automatically (done, stopped, interrupted, or idle).
    Done,
    /// Run a read-only `Mode::Review` turn on the peer reviewer model.
    StartReview { round: u8, prompt: String },
    /// Run a `Mode::Build` response turn on the main model.
    StartMainResponse { round: u8, prompt: String },
    /// Review cap (`MAX_REVIEWS`) reached with open items; surface one `"Needs you"` card.
    NeedsYouCard {
        rounds_completed: u8,
        review_text: String,
        main_response_text: Option<String>,
        verdict: ReviewVerdict,
    },
    /// Reviewer could not run (signed out, limit reached, missing); show a one-line notice.
    UnavailableNotice { notice: String },
}

/// State machine driving up to [`MAX_REVIEWS`] automatic peer-review rounds for one task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerReviewMachine {
    phase: ReviewPhase,
    last_review_text: Option<String>,
    last_main_response_text: Option<String>,
    last_notice: Option<String>,
}

impl Default for PeerReviewMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerReviewMachine {
    pub fn new() -> Self {
        Self {
            phase: ReviewPhase::Idle,
            last_review_text: None,
            last_main_response_text: None,
            last_notice: None,
        }
    }

    pub fn phase(&self) -> &ReviewPhase {
        &self.phase
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.phase, ReviewPhase::Idle)
    }

    /// Current review round number (`1..=MAX_REVIEWS`) when active.
    pub fn active_round(&self) -> Option<u8> {
        match self.phase {
            ReviewPhase::Idle => None,
            ReviewPhase::Reviewing { round } | ReviewPhase::MainResponding { round } => Some(round),
        }
    }

    pub fn last_notice(&self) -> Option<&str> {
        self.last_notice.as_deref()
    }

    /// Prompt sent to the peer reviewer for `round` (`Mode::Review`, read-only).
    pub fn review_prompt(round: u8, other_name: &str) -> String {
        let other = other_name.trim();
        if round <= 1 {
            format!(
                "Review the changes {other} just made in the files (read-only; do not edit anything). Check every claim against the actual files and tests.\n\nReply with either \"OK\" if everything looks solid, or numbered points, each with the reason and the file path.\n\nEnd your reply with exactly one line:\nVERDICT: OK\nor\nVERDICT: POINTS"
            )
        } else {
            format!(
                "Review round {round} of {MAX_REVIEWS}. Look once more at what changed and at {other}'s disagreements (read-only; do not edit anything). Check the files yourself before deciding.\n\nClose clearly: OK if every point is resolved, or list what is still open with the reason and file path.\n\nEnd your reply with exactly one line:\nVERDICT: OK\nor\nVERDICT: STILL OPEN"
            )
        }
    }

    /// Prompt sent to the main model so it answers each point from the peer reviewer.
    pub fn main_response_prompt(reviewer_name: &str, review_text: &str) -> String {
        let reviewer = reviewer_name.trim();
        format!(
            "Your peer reviewer ({reviewer}) reviewed your work and left these points:\n\n{}\n\nAnswer each point after checking the actual files:\n- If it is right, say so and repair it.\n- If it is wrong or not worth it, push back and give the reason.\n- If you know a better way, propose it.\nSay clearly what you checked and what you did not.",
            review_text.trim()
        )
    }

    /// Starts automatic review round 1 when the main turn changed files or came from `/swarm`.
    pub fn start_if_due(
        &mut self,
        changed_files: bool,
        from_swarm: bool,
        main_name: &str,
    ) -> ReviewAction {
        if !changed_files && !from_swarm {
            self.reset_to_idle();
            return ReviewAction::Done;
        }
        self.last_review_text = None;
        self.last_main_response_text = None;
        self.last_notice = None;
        self.phase = ReviewPhase::Reviewing { round: 1 };
        ReviewAction::StartReview {
            round: 1,
            prompt: Self::review_prompt(1, main_name),
        }
    }

    /// Advances the machine when a peer reviewer turn finishes.
    pub fn on_review_finished(
        &mut self,
        review_text: &str,
        reviewer_name: &str,
    ) -> ReviewAction {
        let ReviewPhase::Reviewing { round } = self.phase else {
            return ReviewAction::Done;
        };
        let verdict = parse_review_verdict(review_text);
        self.last_review_text = Some(review_text.to_owned());

        if verdict == ReviewVerdict::Ok {
            self.phase = ReviewPhase::Idle;
            return ReviewAction::Done;
        }

        if round >= MAX_REVIEWS {
            let main_response_text = self.last_main_response_text.clone();
            self.phase = ReviewPhase::Idle;
            return ReviewAction::NeedsYouCard {
                rounds_completed: round,
                review_text: review_text.to_owned(),
                main_response_text,
                verdict,
            };
        }

        self.phase = ReviewPhase::MainResponding { round };
        ReviewAction::StartMainResponse {
            round,
            prompt: Self::main_response_prompt(reviewer_name, review_text),
        }
    }

    /// Advances the machine when the main model finishes answering a review round.
    pub fn on_main_response_finished(
        &mut self,
        main_response_text: &str,
        main_name: &str,
    ) -> ReviewAction {
        let ReviewPhase::MainResponding { round } = self.phase else {
            return ReviewAction::Done;
        };
        self.last_main_response_text = Some(main_response_text.to_owned());
        let next_round = round.saturating_add(1);
        if next_round > MAX_REVIEWS {
            let review_text = self.last_review_text.clone().unwrap_or_default();
            self.phase = ReviewPhase::Idle;
            return ReviewAction::NeedsYouCard {
                rounds_completed: round,
                review_text,
                main_response_text: Some(main_response_text.to_owned()),
                verdict: ReviewVerdict::StillOpen,
            };
        }
        self.phase = ReviewPhase::Reviewing { round: next_round };
        ReviewAction::StartReview {
            round: next_round,
            prompt: Self::review_prompt(next_round, main_name),
        }
    }

    /// Stops all remaining review/response rounds immediately.
    pub fn on_stop(&mut self) -> ReviewAction {
        self.reset_to_idle();
        ReviewAction::Done
    }

    /// Ends the active review loop immediately because a human message takes priority.
    pub fn on_human_message(&mut self) -> ReviewAction {
        self.reset_to_idle();
        ReviewAction::Done
    }

    /// Records that the peer reviewer could not run (signed out, limit reached, or missing) and
    /// returns a single-line notice. Leaves the machine idle so nothing waits.
    pub fn on_reviewer_unavailable(
        &mut self,
        reviewer_name: &str,
        reason: Option<&str>,
    ) -> ReviewAction {
        self.reset_to_idle();
        let name = reviewer_name.trim();
        let clean_reason = reason
            .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|r| !r.is_empty());
        let notice = match clean_reason {
            Some(r) => format!("{name} is not ready ({r}). The answer stands as it is."),
            None => format!("{name} is not ready. The answer stands as it is."),
        };
        self.last_notice = Some(notice.clone());
        ReviewAction::UnavailableNotice { notice }
    }

    fn reset_to_idle(&mut self) {
        self.phase = ReviewPhase::Idle;
    }
}

/// Builds the prompt sent to Antigravity when it leads `/swarm` using its own parallel subagents
/// (`Spec 40 §4`).
pub fn swarm_antigravity_prompt(task: &str) -> String {
    let task = task.trim();
    format!(
        "Split this task into independent parts and use as many of your own parallel subagents (`invoke_subagent` / `swarm`) at the same time as are useful to finish them concurrently.\n\nIntegrate and verify the results before finishing, and report clearly what each agent handled, what changed, and what you checked.\n\nTask:\n{task}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_note_uses_exact_spec_text_with_model_name() {
        let note = peer_note("Claude Opus");
        assert_eq!(
            note,
            "You work with a peer, Claude Opus. You review each other's work as equals. Do not accept a point only because Claude Opus says it: check it in the files. If it is right, say so and repair it. If it is wrong or not worth it, push back and give the reason. If you know a better way, propose it. Say clearly what you checked and what you did not. The person decides what stays open."
        );
    }

    #[test]
    fn swap_on_main_change_swaps_places_and_prevents_same_model() {
        let ag = ModelRef::new("gemini", "default");
        let opus = ModelRef::new("claude", "opus");
        let sonnet = ModelRef::new("claude", "sonnet");

        // Selecting the current reviewer as main swaps the two.
        assert_eq!(swap_on_main_change(Some(&ag), Some(&opus), &opus), Some(ag.clone()));
        // Switching main to a third model keeps the existing reviewer.
        assert_eq!(swap_on_main_change(Some(&ag), Some(&opus), &sonnet), Some(opus.clone()));
        // If there was no previous main, selecting the reviewer clears reviewer (never same model).
        assert_eq!(swap_on_main_change(None, Some(&opus), &opus), None);
        // If both were somehow equal, returns None (never returns new_main).
        assert_eq!(swap_on_main_change(Some(&opus), Some(&opus), &opus), None);
        // Reviewer Off stays Off.
        assert_eq!(swap_on_main_change(Some(&ag), None, &opus), None);
    }

    #[test]
    fn parse_review_verdict_prefers_explicit_verdict_line_and_handles_mixed_prose() {
        assert_eq!(
            parse_review_verdict("Point 1 is OK, but point 2 needs fixing"),
            ReviewVerdict::Points
        );
        assert_eq!(parse_review_verdict("OK"), ReviewVerdict::Ok);
        assert_eq!(parse_review_verdict("ok."), ReviewVerdict::Ok);
        assert_eq!(
            parse_review_verdict("Checked auth.rs and tests.\n\nVERDICT: OK"),
            ReviewVerdict::Ok
        );
        assert_eq!(
            parse_review_verdict("Looks mostly OK.\n1. Fix null check in foo.rs\nVERDICT: POINTS"),
            ReviewVerdict::Points
        );
        assert_eq!(
            parse_review_verdict("Disagreement on timeout.\n**VERDICT: STILL OPEN**"),
            ReviewVerdict::StillOpen
        );
        assert_eq!(parse_review_verdict("Issue 1 is still open"), ReviewVerdict::StillOpen);
        assert_eq!(parse_review_verdict("   "), ReviewVerdict::StillOpen);
    }

    #[test]
    fn enforces_max_two_reviews_and_emits_needs_you_card() {
        let mut m = PeerReviewMachine::new();
        assert!(!m.is_active());

        // Plain talk without file changes or /swarm does not auto-start review.
        assert_eq!(m.start_if_due(false, false, "Antigravity"), ReviewAction::Done);
        assert!(!m.is_active());

        // Round 1 starts when files changed.
        let a1 = m.start_if_due(true, false, "Antigravity");
        assert!(matches!(a1, ReviewAction::StartReview { round: 1, prompt } if prompt.contains("VERDICT: OK") && prompt.contains("VERDICT: POINTS")));
        assert_eq!(m.active_round(), Some(1));

        // Round 1 raises points -> main model responds.
        let a2 = m.on_review_finished("1. Off-by-one in lib.rs\nVERDICT: POINTS", "Claude Opus");
        assert!(matches!(a2, ReviewAction::StartMainResponse { round: 1, prompt } if prompt.contains("Claude Opus") && prompt.contains("Off-by-one in lib.rs")));
        assert_eq!(m.phase(), &ReviewPhase::MainResponding { round: 1 });

        // Main answers -> round 2 starts.
        let a3 = m.on_main_response_finished("Fixed off-by-one in lib.rs.", "Antigravity");
        assert!(matches!(a3, ReviewAction::StartReview { round: 2, prompt } if prompt.contains("round 2 of 2") && prompt.contains("VERDICT: STILL OPEN")));
        assert_eq!(m.active_round(), Some(2));

        // Round 2 still open -> NeedsYouCard, NEVER round 3.
        let a4 = m.on_review_finished("1. Edge case still open\nVERDICT: STILL OPEN", "Claude Opus");
        assert!(matches!(
            a4,
            ReviewAction::NeedsYouCard {
                rounds_completed: 2,
                verdict: ReviewVerdict::StillOpen,
                main_response_text: Some(_),
                ..
            }
        ));
        assert!(!m.is_active());
    }

    #[test]
    fn stop_human_message_and_ok_verdict_end_loop_cleanly() {
        let mut m = PeerReviewMachine::new();
        assert!(matches!(
            m.start_if_due(false, true, "Antigravity"),
            ReviewAction::StartReview { round: 1, .. }
        ));
        assert_eq!(m.on_stop(), ReviewAction::Done);
        assert!(!m.is_active());
        assert_eq!(m.on_review_finished("1. late", "Claude Opus"), ReviewAction::Done);

        assert!(matches!(
            m.start_if_due(true, false, "Antigravity"),
            ReviewAction::StartReview { round: 1, .. }
        ));
        assert_eq!(m.on_human_message(), ReviewAction::Done);
        assert!(!m.is_active());

        assert!(matches!(
            m.start_if_due(true, false, "Antigravity"),
            ReviewAction::StartReview { round: 1, .. }
        ));
        assert_eq!(m.on_review_finished("All good.\nVERDICT: OK", "Claude Opus"), ReviewAction::Done);
        assert!(!m.is_active());
    }

    #[test]
    fn unavailable_reviewer_returns_one_line_notice_and_leaves_idle() {
        let mut m = PeerReviewMachine::new();
        let _ = m.start_if_due(true, false, "Antigravity");
        let action = m.on_reviewer_unavailable("Claude Opus", Some("limit\nreached"));
        match action {
            ReviewAction::UnavailableNotice { notice } => {
                assert!(!notice.contains('\n'), "notice must be a single line");
                assert!(notice.contains("Claude Opus"));
                assert!(notice.contains("limit reached"));
            }
            other => panic!("expected UnavailableNotice, got {other:?}"),
        }
        assert!(!m.is_active());
        assert!(m.last_notice().is_some());
    }

    #[test]
    fn swarm_antigravity_prompt_requests_parallel_subagents() {
        let p = swarm_antigravity_prompt("Audit parser, tests, and docs");
        assert!(p.contains("invoke_subagent"));
        assert!(p.contains("parallel"));
        assert!(p.contains("Audit parser, tests, and docs"));
    }
}
