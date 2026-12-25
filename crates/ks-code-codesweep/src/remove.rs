//! Safe 5-pass removal loop (Spec 30 §3 "Removing" + Spec 30 §5 guard):
//! - Supports `auto_remove_changed` (only safe `Remove`/`Change` findings on changed lines in
//!   `Mode::Changed`, plus newly exposed cascade items on passes 2..=5)
//! - Supports explicit `remove_ids` (findings explicitly clicked by the user)
//! - After each pass's edits, re-parses the modified text with `tree-sitter` and re-runs checks.
//!   If the edit introduces ANY new syntax error OR ANY new undeclared / "name does not exist"
//!   finding, that edit is discarded and the previous valid text is kept.
//! - Never runs project tests.

use std::collections::BTreeSet;

use crate::{AutoEditFile, EditSpan, Finding, FindingAction, Lang, LineRange, Mode, checks, fingerprint_bytes};

/// Maximum number of re-check & removal passes (Spec 30 §3 "Removing" #5).
pub const MAX_REMOVAL_PASSES: usize = 5;

/// Input file snapshot for safe removal.
#[derive(Debug, Clone)]
pub struct FileBuffer {
    pub path: String,
    pub lang: Lang,
    pub original_text: String,
    pub changed_lines: Option<Vec<LineRange>>,
}

/// Applies up to 5 guarded safe removal/change passes across `files`.
/// Returns an `AutoEditFile` only for files whose text actually changed.
pub fn apply_safe_removals(
    files: &[FileBuffer],
    mode: Mode,
    auto_remove_changed: bool,
    remove_ids: &[String],
) -> Vec<AutoEditFile> {
    if !auto_remove_changed && remove_ids.is_empty() {
        return Vec::new();
    }
    let requested_ids: BTreeSet<&str> = remove_ids.iter().map(String::as_str).collect();
    let mut edits = Vec::new();

    for file in files {
        if !file.lang.is_js_like() {
            continue;
        }
        if let Some(auto_edit) =
            apply_to_file(file, mode, auto_remove_changed, &requested_ids)
        {
            edits.push(auto_edit);
        }
    }

    edits
}

fn apply_to_file(
    file: &FileBuffer,
    mode: Mode,
    auto_remove_changed: bool,
    requested_ids: &BTreeSet<&str>,
) -> Option<AutoEditFile> {
    let original_tree = file.lang.parse(&file.original_text)?;
    // Never auto-modify a file that already has syntax errors.
    if checks::first_syntax_error_line(original_tree.root_node()).is_some() {
        return None;
    }

    let initial_findings = checks::check_file(
        &file.path,
        file.lang,
        &file.original_text,
        original_tree.root_node(),
    );

    // Track pre-existing findings outside the first-pass scope so passes 2..=5 only
    // cascade onto items that were NEWLY exposed by earlier removals.
    let allow_auto = auto_remove_changed && mode == Mode::Changed;
    let preexisting_untouched: BTreeSet<(String, Option<String>)> = initial_findings
        .iter()
        .filter(|f| !selected_pass1(f, allow_auto, file.changed_lines.as_deref(), requested_ids))
        .map(|f| (f.rule.clone(), f.name.clone()))
        .collect();

    let mut current_text = file.original_text.clone();
    let mut applied_ids = Vec::new();
    let mut blocked_keys: BTreeSet<(String, Option<String>, usize)> = BTreeSet::new();

    for pass in 0..MAX_REMOVAL_PASSES {
        let Some(tree) = file.lang.parse(&current_text) else {
            break;
        };
        if checks::first_syntax_error_line(tree.root_node()).is_some() {
            break;
        }
        let before_findings =
            checks::check_file(&file.path, file.lang, &current_text, tree.root_node());
        let before_undeclared: BTreeSet<String> = before_findings
            .iter()
            .filter(|f| checks::is_undeclared_finding(f))
            .map(undeclared_key)
            .collect();

        let candidates: Vec<&Finding> = before_findings
            .iter()
            .filter(|f| {
                if !matches!(f.action, FindingAction::Remove | FindingAction::Change) {
                    return false;
                }
                if f.edit_span.is_none() {
                    return false;
                }
                if blocked_keys.contains(&(f.rule.clone(), f.name.clone(), f.line)) {
                    return false;
                }
                if pass == 0 {
                    selected_pass1(f, allow_auto, file.changed_lines.as_deref(), requested_ids)
                } else {
                    // Cascade only onto findings NOT already unused outside scope on pass 1,
                    // OR findings still in changed_lines (when auto_remove_changed is enabled).
                    let key = (f.rule.clone(), f.name.clone());
                    !preexisting_untouched.contains(&key)
                        || (allow_auto
                            && line_in_changed(f.line, file.changed_lines.as_deref()))
                }
            })
            .collect();

        if candidates.is_empty() {
            break;
        }

        // Try applying the whole non-overlapping batch first.
        let batch_result = try_apply_batch(
            file,
            &current_text,
            &candidates,
            &before_undeclared,
        );
        if let Some((next_text, ids)) = batch_result {
            current_text = next_text;
            applied_ids.extend(ids);
            continue;
        }

        // If the batch triggered a safety guard, retry candidates one by one so one bad edit
        // is discarded and blocked without dropping other valid edits.
        let mut any_applied = false;
        for cand in candidates {
            let single = try_apply_batch(file, &current_text, &[cand], &before_undeclared);
            if let Some((next_text, ids)) = single {
                current_text = next_text;
                applied_ids.extend(ids);
                any_applied = true;
            } else {
                blocked_keys.insert((cand.rule.clone(), cand.name.clone(), cand.line));
            }
        }
        if !any_applied {
            break;
        }
    }

    if current_text == file.original_text || applied_ids.is_empty() {
        return None;
    }

    Some(AutoEditFile {
        path: file.path.clone(),
        file_fingerprint: fingerprint_bytes(file.original_text.as_bytes()),
        before_text: file.original_text.clone(),
        after_text: current_text,
        applied_ids,
    })
}

fn selected_pass1(
    f: &Finding,
    allow_auto: bool,
    changed_lines: Option<&[LineRange]>,
    requested_ids: &BTreeSet<&str>,
) -> bool {
    if !matches!(f.action, FindingAction::Remove | FindingAction::Change) || f.edit_span.is_none() {
        return false;
    }
    if requested_ids.contains(f.id.as_str()) {
        return true;
    }
    allow_auto && line_in_changed(f.line, changed_lines)
}

fn line_in_changed(line: usize, ranges: Option<&[LineRange]>) -> bool {
    match ranges {
        None => true,
        Some(rs) => rs.iter().any(|r| line >= r.start && line <= r.end),
    }
}

fn undeclared_key(f: &Finding) -> String {
    f.name.clone().unwrap_or_else(|| f.message.clone())
}

/// Applies `candidates` (non-overlapping, right-to-left) and verifies the safety guard:
/// NO new syntax error AND NO new undeclared / "name does not exist" finding.
fn try_apply_batch(
    file: &FileBuffer,
    before_text: &str,
    candidates: &[&Finding],
    before_undeclared: &BTreeSet<String>,
) -> Option<(String, Vec<String>)> {
    let mut edits: Vec<(&EditSpan, &str)> = candidates
        .iter()
        .filter_map(|f| f.edit_span.as_ref().map(|s| (s, f.id.as_str())))
        .collect();
    if edits.is_empty() {
        return None;
    }

    edits.sort_by_key(|(s, _)| (std::cmp::Reverse(s.start), std::cmp::Reverse(s.end)));

    let mut next_text = before_text.to_owned();
    let mut last_start = usize::MAX;
    let mut ids = Vec::new();
    for (span, id) in edits {
        if span.end > last_start || span.start > span.end || span.end > next_text.len() {
            continue;
        }
        if !next_text.is_char_boundary(span.start) || !next_text.is_char_boundary(span.end) {
            continue;
        }
        next_text.replace_range(span.start..span.end, &span.replacement);
        last_start = span.start;
        ids.push(id.to_owned());
    }

    if ids.is_empty() || next_text == before_text {
        return None;
    }

    if passes_safety_guard(file, &next_text, before_undeclared) {
        ids.reverse();
        Some((next_text, ids))
    } else {
        None
    }
}

/// Mandatory `10:30` #1 guard: re-parse with tree-sitter and re-run checks; reject if any
/// syntax error or any new undeclared / "name does not exist" finding was introduced.
pub fn passes_safety_guard(
    file: &FileBuffer,
    candidate_text: &str,
    before_undeclared: &BTreeSet<String>,
) -> bool {
    let Some(tree) = file.lang.parse(candidate_text) else {
        return false;
    };
    if checks::first_syntax_error_line(tree.root_node()).is_some() {
        return false;
    }
    let after_findings =
        checks::check_file(&file.path, file.lang, candidate_text, tree.root_node());
    for f in &after_findings {
        if checks::is_undeclared_finding(f) && !before_undeclared.contains(&undeclared_key(f)) {
            return false;
        }
    }
    true
}
