//! Headless context usage and 11-part breakdown calculator (`Spec 09 §7a`).
//!
//! Pure local calculation: makes zero model calls and costs nothing. All user-visible labels
//! live in `lang/{en,hi}.json` and are referenced via translation keys.

use std::cmp::Reverse;

use crate::compact::{self, CompactThreshold, MAX_EFFECTIVE_WINDOW};

/// Maximum number of largest files/tool outputs surfaced in the breakdown.
pub const TOP_ITEMS_LIMIT: usize = 5;

/// One named file or tool output contributing to `FilesAndTools`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOrToolItem {
    pub name: String,
    pub tokens: u32,
}

/// The 11 parts of the context usage breakdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    Messages,
    FilesAndTools,
    Summary,
    HelperReports,
    LockedSpec,
    ProjectRules,
    Memory,
    KaryaInstructionsAndTools,
    AddedByProvider,
    ReservedForAnswer,
    Free,
}

impl PartKind {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn label_key(self) -> &'static str {
        match self {
            PartKind::Messages => "context.part.messages",
            PartKind::FilesAndTools => "context.part.files_and_tools",
            PartKind::Summary => "context.part.summary",
            PartKind::HelperReports => "context.part.helper_reports",
            PartKind::LockedSpec => "context.part.locked_spec",
            PartKind::ProjectRules => "context.part.project_rules",
            PartKind::Memory => "context.part.memory",
            PartKind::KaryaInstructionsAndTools => "context.part.karya_instructions",
            PartKind::AddedByProvider => "context.part.added_by_provider",
            PartKind::ReservedForAnswer => "context.part.reserved_for_answer",
            PartKind::Free => "context.part.free",
        }
    }
}

/// One non-zero row in the breakdown, sorted largest first.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakdownPart {
    pub kind: PartKind,
    pub tokens: u32,
    pub percent: f32,
}

/// Token counts reported for the last question (numbers only, no money).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastQuestionUsage {
    pub input_tokens: u32,
    pub cache_read_tokens: u32,
    pub output_tokens: u32,
}

/// Inputs used to compute a [`ContextView`] without any network or model call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextInput {
    pub model_window: u32,
    pub max_output: u32,
    pub messages: u32,
    pub files_and_tools: Vec<FileOrToolItem>,
    pub summary: u32,
    pub helper_reports: u32,
    pub locked_spec: u32,
    pub project_rules: u32,
    pub memory: u32,
    pub karya_instructions_and_tools: u32,
    /// Total prompt tokens reported by the provider after an answer, if known.
    pub provider_reported_total: Option<u32>,
    pub last_question: Option<LastQuestionUsage>,
    pub global_threshold: CompactThreshold,
    pub thread_threshold_override: Option<CompactThreshold>,
}

/// Computed context usage summary and breakdown for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextView {
    pub used: u32,
    pub limit: u32,
    pub percent: f32,
    /// `true` when based on Karya's local estimate (UI displays `"about"` prefix).
    pub is_estimate: bool,
    /// Non-zero breakdown parts sorted largest first.
    pub parts: Vec<BreakdownPart>,
    /// Up to 5 largest items inside `FilesAndTools`, sorted largest first.
    pub top_files_and_tools: Vec<FileOrToolItem>,
    pub last_question: Option<LastQuestionUsage>,
    pub threshold: CompactThreshold,
    pub threshold_tokens: Option<u32>,
    pub threshold_is_override: bool,
}

impl ContextView {
    /// Translation key for the estimate prefix (`"context.prefix.about"`), or `None` when provider-reported.
    pub fn prefix_key(&self) -> Option<&'static str> {
        self.is_estimate.then_some("context.prefix.about")
    }
}

fn pct(value: u32, limit: u32) -> f32 {
    if limit == 0 {
        0.0
    } else {
        (f64::from(value) / f64::from(limit) * 100.0) as f32
    }
}

/// Computes the 11-part context breakdown locally with zero model calls.
pub fn compute(input: &ContextInput) -> ContextView {
    let limit = input.model_window.min(MAX_EFFECTIVE_WINDOW);

    let mut top_items: Vec<FileOrToolItem> = input
        .files_and_tools
        .iter()
        .filter(|item| item.tokens > 0)
        .cloned()
        .collect();
    let files_and_tools_total = top_items
        .iter()
        .fold(0u32, |acc, item| acc.saturating_add(item.tokens));
    top_items.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    top_items.truncate(TOP_ITEMS_LIMIT);

    let karya_estimate = [
        input.messages,
        files_and_tools_total,
        input.summary,
        input.helper_reports,
        input.locked_spec,
        input.project_rules,
        input.memory,
        input.karya_instructions_and_tools,
    ]
    .into_iter()
    .fold(0u32, u32::saturating_add);

    let added_by_provider = input
        .provider_reported_total
        .map_or(0, |total| total.saturating_sub(karya_estimate));
    let is_estimate = input.provider_reported_total.is_none();
    let used = karya_estimate.saturating_add(added_by_provider);
    let reserved = input.max_output;
    let free = limit.saturating_sub(used.saturating_add(reserved));

    let raw_parts = [
        (PartKind::Messages, input.messages),
        (PartKind::FilesAndTools, files_and_tools_total),
        (PartKind::Summary, input.summary),
        (PartKind::HelperReports, input.helper_reports),
        (PartKind::LockedSpec, input.locked_spec),
        (PartKind::ProjectRules, input.project_rules),
        (PartKind::Memory, input.memory),
        (PartKind::KaryaInstructionsAndTools, input.karya_instructions_and_tools),
        (PartKind::AddedByProvider, added_by_provider),
        (PartKind::ReservedForAnswer, reserved),
        (PartKind::Free, free),
    ];

    let mut parts: Vec<BreakdownPart> = raw_parts
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .map(|(kind, tokens)| BreakdownPart {
            kind,
            tokens,
            percent: pct(tokens, limit),
        })
        .collect();
    parts.sort_by_key(|p| Reverse(p.tokens));

    let threshold = compact::effective_threshold(
        input.global_threshold,
        input.thread_threshold_override,
    );
    let threshold_tokens = threshold.tokens(input.model_window);

    ContextView {
        used,
        limit,
        percent: pct(used, limit),
        is_estimate,
        parts,
        top_files_and_tools: top_items,
        last_question: input.last_question,
        threshold,
        threshold_tokens,
        threshold_is_override: input.thread_threshold_override.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_all_11_parts_sorted_largest_first_and_top_5_items() {
        let input = ContextInput {
            model_window: 1_000_000, // capped to 400_000
            max_output: 32_000,
            messages: 10_000,
            files_and_tools: vec![
                FileOrToolItem { name: "a.rs".into(), tokens: 1_000 },
                FileOrToolItem { name: "b.rs".into(), tokens: 8_000 },
                FileOrToolItem { name: "c.rs".into(), tokens: 3_000 },
                FileOrToolItem { name: "d.rs".into(), tokens: 6_000 },
                FileOrToolItem { name: "e.rs".into(), tokens: 2_000 },
                FileOrToolItem { name: "f.rs".into(), tokens: 5_000 },
                FileOrToolItem { name: "empty.rs".into(), tokens: 0 },
            ],
            summary: 4_000,
            helper_reports: 3_500,
            locked_spec: 2_500,
            project_rules: 1_500,
            memory: 500,
            karya_instructions_and_tools: 6_000,
            provider_reported_total: Some(60_000),
            last_question: Some(LastQuestionUsage {
                input_tokens: 58_000,
                cache_read_tokens: 40_000,
                output_tokens: 1_200,
            }),
            global_threshold: CompactThreshold::Auto80,
            thread_threshold_override: Some(CompactThreshold::At100k),
        };

        let view = compute(&input);
        assert_eq!(view.limit, 400_000);
        // karya_estimate = 10k + 25k + 4k + 3.5k + 2.5k + 1.5k + 0.5k + 6k = 53_000
        // added_by_provider = 60_000 - 53_000 = 7_000
        assert_eq!(view.used, 60_000);
        assert!(!view.is_estimate);
        assert_eq!(view.prefix_key(), None);
        assert_eq!(PartKind::Messages.label_key(), "context.part.messages");
        assert!((view.percent - 15.0).abs() < 0.01);

        // All 11 parts present and non-zero, strictly non-increasing order.
        assert_eq!(view.parts.len(), 11);
        for pair in view.parts.windows(2) {
            assert!(pair[0].tokens >= pair[1].tokens);
        }
        assert_eq!(view.parts[0].kind, PartKind::Free);
        assert_eq!(view.parts[0].tokens, 308_000); // 400k - 60k - 32k
        assert_eq!(
            view.parts.iter().find(|p| p.kind == PartKind::AddedByProvider).unwrap().tokens,
            7_000
        );
        assert_eq!(
            view.parts.iter().find(|p| p.kind == PartKind::FilesAndTools).unwrap().tokens,
            25_000
        );

        // Top 5 largest files/tools only.
        assert_eq!(
            view.top_files_and_tools.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            vec!["b.rs", "d.rs", "f.rs", "c.rs", "e.rs"]
        );
        assert_eq!(view.threshold, CompactThreshold::At100k);
        assert_eq!(view.threshold_tokens, Some(100_000));
        assert!(view.threshold_is_override);
        assert_eq!(view.last_question.unwrap().cache_read_tokens, 40_000);
    }

    #[test]
    fn omits_zero_parts_and_marks_estimate_when_provider_unreported() {
        let input = ContextInput {
            model_window: 128_000,
            max_output: 8_000,
            messages: 2_000,
            files_and_tools: Vec::new(),
            summary: 0,
            helper_reports: 0,
            locked_spec: 0,
            project_rules: 0,
            memory: 0,
            karya_instructions_and_tools: 1_000,
            provider_reported_total: None,
            last_question: None,
            global_threshold: CompactThreshold::Auto80,
            thread_threshold_override: None,
        };

        let view = compute(&input);
        assert!(view.is_estimate);
        assert_eq!(view.prefix_key(), Some("context.prefix.about"));
        assert_eq!(view.used, 3_000);
        assert_eq!(view.limit, 128_000);
        assert_eq!(view.threshold_tokens, Some(102_400));
        assert!(!view.threshold_is_override);
        assert_eq!(
            view.parts.iter().map(|p| p.kind).collect::<Vec<_>>(),
            vec![
                PartKind::Free,
                PartKind::ReservedForAnswer,
                PartKind::Messages,
                PartKind::KaryaInstructionsAndTools,
            ]
        );
    }

    #[test]
    fn provider_reported_below_estimate_clamps_added_by_provider_to_zero() {
        let input = ContextInput {
            model_window: 200_000,
            max_output: 0,
            messages: 10_000,
            files_and_tools: Vec::new(),
            summary: 0,
            helper_reports: 0,
            locked_spec: 0,
            project_rules: 0,
            memory: 0,
            karya_instructions_and_tools: 0,
            provider_reported_total: Some(8_000),
            last_question: None,
            global_threshold: CompactThreshold::Auto80,
            thread_threshold_override: None,
        };
        let view = compute(&input);
        assert!(view.parts.iter().all(|p| p.kind != PartKind::AddedByProvider));
    }
}
