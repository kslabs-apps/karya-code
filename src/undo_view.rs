//! Modal confirmation dialog and state for `"Undo from here"` (`Spec 09 §3`).
//!
//! Kept decoupled from `Shell` so it wires in cleanly via [`UndoViewAction`] and
//! [`render_undo_modal`]. All user-visible strings come from `lang/{en,hi}.json` (`undo.*`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use ks_code_core::ledger::Seq;
use ks_code_core::undo_store::{ConflictChoice, FilePreview, UndoConflict, UndoPlan};

use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors, code_font};

/// Translation key for the transcript action button that opens this dialog.
pub const ACTION_LABEL_KEY: &str = "undo.action";

const MAX_LIST_PREVIEW: usize = 8;
const MAX_SKIPPED_PREVIEW: usize = 5;

/// Actions emitted by `undo_view` for `Shell` to handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoViewAction {
    /// User toggled the resolution for one conflicting file.
    SetConflictChoice {
        path: PathBuf,
        choice: ConflictChoice,
    },
    /// User confirmed `"Undo from here"` with the chosen conflict resolutions.
    Confirm {
        turn_seq: Seq,
        resolutions: HashMap<PathBuf, ConflictChoice>,
    },
    /// User cancelled or pressed Escape.
    Cancel,
}

/// Pure UI state owned by `Shell` while the `"Undo from here"` confirmation dialog is open.
#[derive(Debug, Clone, Default)]
pub struct UndoModalState {
    pub open: bool,
    pub plan: Option<UndoPlan>,
    pub resolutions: HashMap<PathBuf, ConflictChoice>,
}

impl UndoModalState {
    /// Opens the modal for `plan`, defaulting every conflict safely to [`ConflictChoice::KeepCurrent`].
    pub fn open_with(&mut self, plan: UndoPlan) {
        let mut resolutions = HashMap::new();
        for conflict in &plan.conflicts {
            resolutions.insert(conflict.path.clone(), ConflictChoice::KeepCurrent);
        }
        self.plan = Some(plan);
        self.resolutions = resolutions;
        self.open = true;
    }

    pub fn choice_for(&self, path: &Path) -> ConflictChoice {
        self.resolutions
            .get(path)
            .copied()
            .unwrap_or(ConflictChoice::KeepCurrent)
    }

    pub fn set_choice(&mut self, path: PathBuf, choice: ConflictChoice) {
        self.resolutions.insert(path, choice);
    }

    pub fn confirm(&mut self) -> Option<UndoViewAction> {
        let plan = self.plan.take()?;
        let resolutions = std::mem::take(&mut self.resolutions);
        self.open = false;
        Some(UndoViewAction::Confirm {
            turn_seq: plan.turn_seq,
            resolutions,
        })
    }

    pub fn close(&mut self) {
        self.open = false;
        self.plan = None;
        self.resolutions.clear();
    }

    /// Consumes Escape when open. Returns `true` if handled.
    pub fn handle_escape(&mut self) -> bool {
        if self.open {
            self.close();
            true
        } else {
            false
        }
    }
}

fn fill_two(lang: Language, key: &str, a: (&str, &str), b: (&str, &str)) -> SharedString {
    lang.text(key)
        .replace(&format!("{{{}}}", a.0), a.1)
        .replace(&format!("{{{}}}", b.0), b.1)
        .into()
}

fn format_items_short(lang: Language, items: &[String], cap: usize) -> String {
    let shown: Vec<&str> = items.iter().take(cap).map(String::as_str).collect();
    let mut joined = shown.join(", ");
    if items.len() > cap {
        let extra = (items.len() - cap).to_string();
        joined.push_str(", ");
        joined.push_str(&lang.text_with("undo.more", "count", &extra));
    }
    joined
}

fn preview_text(lang: Language, preview: &FilePreview) -> (SharedString, bool) {
    match preview {
        FilePreview::Text { content, truncated } => (SharedString::from(content.clone()), *truncated),
        FilePreview::Binary { bytes } => (
            lang.with("undo.conflict.binary", "bytes", &bytes.to_string()),
            false,
        ),
        FilePreview::Symlink(target) => (
            lang.with("undo.conflict.symlink", "target", target),
            false,
        ),
        FilePreview::Missing => (lang.t("undo.conflict.missing"), false),
    }
}

fn button(
    id: impl Into<SharedString>,
    label: SharedString,
    primary: bool,
    c: Colors,
) -> gpui::Stateful<Div> {
    let (bg, fg, border) = if primary {
        (c.accent, c.on_accent, c.accent)
    } else {
        (c.raised, c.text, c.border)
    };
    div()
        .id(id.into())
        .role(Role::Button)
        .aria_label(label.clone())
        .px_3()
        .py_1p5()
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(12.5))
        .line_height(px(12.5 * COMPACT_LINE))
        .font_weight(if primary { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
        .text_color(fg)
        .cursor_pointer()
        .child(label)
}

fn render_path_list(
    heading: SharedString,
    paths: &[PathBuf],
    c: Colors,
    lang: Language,
) -> AnyElement {
    let mut list = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2p5()
        .rounded(px(6.))
        .border_1()
        .border_color(c.hairline)
        .bg(c.bg)
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(12. * COMPACT_LINE))
                .text_color(c.text)
                .child(heading),
        );
    for path in paths.iter().take(MAX_LIST_PREVIEW) {
        list = list.child(
            div()
                .font(code_font())
                .text_size(px(12.))
                .line_height(px(12. * COMPACT_LINE))
                .text_color(c.subtle)
                .child(SharedString::from(path.to_string_lossy().into_owned())),
        );
    }
    if paths.len() > MAX_LIST_PREVIEW {
        let extra = (paths.len() - MAX_LIST_PREVIEW).to_string();
        list = list.child(
            div()
                .text_size(px(12.))
                .line_height(px(12. * COMPACT_LINE))
                .text_color(c.muted)
                .child(lang.with("undo.more", "count", &extra)),
        );
    }
    list.into_any_element()
}

fn render_preview_column(
    id: SharedString,
    label: SharedString,
    preview: &FilePreview,
    c: Colors,
    lang: Language,
) -> AnyElement {
    let (body, truncated) = preview_text(lang, preview);
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(FontWeight::SEMIBOLD)
                .line_height(px(11.5 * COMPACT_LINE))
                .text_color(c.subtle)
                .child(label),
        )
        .child(
            div()
                .id(id)
                .max_h(px(120.))
                .overflow_y_scroll()
                .p_2()
                .rounded(px(6.))
                .border_1()
                .border_color(c.hairline)
                .bg(c.bg)
                .font(code_font())
                .text_size(px(11.5))
                .line_height(px(11.5 * COMPACT_LINE))
                .text_color(c.text)
                .child(body),
        )
        .when(truncated, |el| {
            el.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(11. * COMPACT_LINE))
                    .text_color(c.muted)
                    .child(lang.t("undo.conflict.truncated")),
            )
        })
        .into_any_element()
}

fn render_conflict_row<F>(
    index: usize,
    conflict: &UndoConflict,
    choice: ConflictChoice,
    c: Colors,
    lang: Language,
    on_action: F,
) -> AnyElement
where
    F: Fn(UndoViewAction, &mut Window, &mut App) + Clone + 'static,
{
    let path_display = SharedString::from(conflict.path.to_string_lossy().into_owned());
    let keep_path = conflict.path.clone();
    let old_path = conflict.path.clone();
    let keep_cb = on_action.clone();
    let old_cb = on_action;

    div()
        .id(SharedString::from(format!("undo-conflict-{index}")))
        .flex()
        .flex_col()
        .gap_2()
        .p_2p5()
        .rounded(px(8.))
        .border_1()
        .border_color(c.warning.opacity(0.45))
        .bg(c.raised)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .font(code_font())
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(12.5 * COMPACT_LINE))
                        .text_color(c.text)
                        .child(path_display),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(11.5 * COMPACT_LINE))
                        .text_color(c.warning)
                        .child(lang.t(conflict.kind.label_key())),
                ),
        )
        .child(
            div()
                .flex()
                .gap_2()
                .child(render_preview_column(
                    SharedString::from(format!("undo-conflict-cur-{index}")),
                    lang.t("undo.conflict.current_label"),
                    &conflict.current_version,
                    c,
                    lang,
                ))
                .child(render_preview_column(
                    SharedString::from(format!("undo-conflict-old-{index}")),
                    lang.t("undo.conflict.old_label"),
                    &conflict.undo_version,
                    c,
                    lang,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .child(
                    button(
                        SharedString::from(format!("undo-keep-{index}")),
                        lang.t("undo.conflict.keep_mine"),
                        choice == ConflictChoice::KeepCurrent,
                        c,
                    )
                    .on_click(move |_, window, cx| {
                        keep_cb(
                            UndoViewAction::SetConflictChoice {
                                path: keep_path.clone(),
                                choice: ConflictChoice::KeepCurrent,
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .child(
                    button(
                        SharedString::from(format!("undo-old-{index}")),
                        lang.t("undo.conflict.restore_old"),
                        choice == ConflictChoice::UseUndoVersion,
                        c,
                    )
                    .on_click(move |_, window, cx| {
                        old_cb(
                            UndoViewAction::SetConflictChoice {
                                path: old_path.clone(),
                                choice: ConflictChoice::UseUndoVersion,
                            },
                            window,
                            cx,
                        );
                    }),
                ),
        )
        .into_any_element()
}

/// Formats one localized notice line naming every file `apply_undo` left alone because it
/// changed between planning and applying. Returns `None` when `paths` is empty.
pub fn format_skipped_changed_since(paths: &[PathBuf], lang: Language) -> Option<SharedString> {
    if paths.is_empty() {
        return None;
    }
    let files = paths
        .iter()
        .map(|p| p.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ");
    Some(lang.with("undo.skipped_changed_since", "files", &files))
}

/// Renders the `"Undo from here"` confirmation dialog when `state.open` is true.
pub fn render_undo_modal<F>(
    state: &UndoModalState,
    c: Colors,
    lang: Language,
    on_action: F,
) -> Option<AnyElement>
where
    F: Fn(UndoViewAction, &mut Window, &mut App) + Clone + 'static,
{
    if !state.open {
        return None;
    }
    let plan = state.plan.as_ref()?;
    let cancel_cb = on_action.clone();
    let confirm_cb = on_action.clone();
    let confirm_turn_seq = plan.turn_seq;
    let confirm_resolutions = state.resolutions.clone();

    let mut body = div()
        .id("undo-modal-dialog")
        .role(Role::Dialog)
        .aria_label(lang.t("undo.title"))
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .w(px(620.))
        .max_h(px(560.))
        .overflow_y_scroll()
        .rounded(px(10.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(16. * COMPACT_LINE))
                        .text_color(c.text)
                        .child(lang.t("undo.title")),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(13. * BODY_LINE))
                        .text_color(c.subtle)
                        .child(lang.t("undo.description")),
                ),
        );

    if plan.no_git {
        body = body.child(
            div()
                .p_2p5()
                .rounded(px(6.))
                .border_1()
                .border_color(c.hairline)
                .bg(c.raised)
                .text_size(px(12.5))
                .line_height(px(12.5 * BODY_LINE))
                .text_color(c.text)
                .child(lang.t("undo.no_git_note")),
        );
    } else {
        if !plan.will_restore.is_empty() {
            let heading = lang.with(
                "undo.will_restore",
                "count",
                &plan.will_restore.len().to_string(),
            );
            body = body.child(render_path_list(heading, &plan.will_restore, c, lang));
        }
        if !plan.will_delete.is_empty() {
            let heading = lang.with(
                "undo.will_delete",
                "count",
                &plan.will_delete.len().to_string(),
            );
            body = body.child(render_path_list(heading, &plan.will_delete, c, lang));
        }
        if !plan.has_file_changes() {
            body = body.child(
                div()
                    .p_2p5()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(c.hairline)
                    .bg(c.bg)
                    .text_size(px(12.5))
                    .line_height(px(12.5 * BODY_LINE))
                    .text_color(c.subtle)
                    .child(lang.t("undo.no_file_changes")),
            );
        }
    }

    if !plan.skipped_ignored.is_empty() {
        let items = format_items_short(lang, &plan.skipped_ignored, MAX_SKIPPED_PREVIEW);
        let note = fill_two(
            lang,
            "undo.skipped_ignored",
            ("count", &plan.skipped_ignored.len().to_string()),
            ("items", &items),
        );
        body = body.child(
            div()
                .text_size(px(12.))
                .line_height(px(12. * BODY_LINE))
                .text_color(c.subtle)
                .child(note),
        );
    }

    if !plan.skipped_too_large.is_empty() {
        let items = format_items_short(lang, &plan.skipped_too_large, MAX_SKIPPED_PREVIEW);
        let note = fill_two(
            lang,
            "undo.skipped_too_large",
            ("count", &plan.skipped_too_large.len().to_string()),
            ("items", &items),
        );
        body = body.child(
            div()
                .text_size(px(12.))
                .line_height(px(12. * BODY_LINE))
                .text_color(c.subtle)
                .child(note),
        );
    }

    // Plain warning: command side effects do NOT roll back.
    body = body.child(
        div()
            .id("undo-command-warning")
            .p_2p5()
            .rounded(px(6.))
            .border_1()
            .border_color(c.warning.opacity(0.45))
            .bg(c.warning.opacity(0.08))
            .text_size(px(12.5))
            .line_height(px(12.5 * BODY_LINE))
            .text_color(c.text)
            .child(lang.t("undo.command_warning")),
    );

    if !plan.conflicts.is_empty() {
        let mut section = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(px(13. * COMPACT_LINE))
                    .text_color(c.warning)
                    .child(lang.with(
                        "undo.conflict.heading",
                        "count",
                        &plan.conflicts.len().to_string(),
                    )),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(12. * BODY_LINE))
                    .text_color(c.subtle)
                    .child(lang.t("undo.conflict.help")),
            );
        for (idx, conflict) in plan.conflicts.iter().enumerate() {
            let choice = state.choice_for(&conflict.path);
            section = section.child(render_conflict_row(
                idx,
                conflict,
                choice,
                c,
                lang,
                on_action.clone(),
            ));
        }
        body = body.child(section);
    }

    body = body.child(
        div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pt_1()
            .border_t_1()
            .border_color(c.hairline)
            .child(
                button("undo-cancel-btn", lang.t("undo.cancel"), false, c).on_click(
                    move |_, window, cx| {
                        cancel_cb(UndoViewAction::Cancel, window, cx);
                    },
                ),
            )
            .child(
                button("undo-confirm-btn", lang.t("undo.confirm"), true, c).on_click(
                    move |_, window, cx| {
                        confirm_cb(
                            UndoViewAction::Confirm {
                                turn_seq: confirm_turn_seq,
                                resolutions: confirm_resolutions.clone(),
                            },
                            window,
                            cx,
                        );
                    },
                ),
            ),
    );

    Some(body.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::undo_store::ConflictKind;

    fn sample_plan() -> UndoPlan {
        use std::sync::atomic::{AtomicU64, Ordering};
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = format!("uv-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
        let d = Clean(std::env::temp_dir().join("ks-code-undo-view-sample-data").join(&unique));
        let p = Clean(std::env::temp_dir().join("ks-code-undo-view-sample-proj").join(&unique));
        std::fs::create_dir_all(&d.0).unwrap();
        std::fs::create_dir_all(&p.0).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=Test", "-c", "user.email=test@localhost"])
                .args(args)
                .current_dir(&p.0)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-b", "main"]);
        std::fs::write(p.0.join("a.txt"), "before\n").unwrap();
        git(&["add", "--all"]);
        git(&["commit", "-m", "init"]);

        ks_code_core::undo_store::snapshot_before_turn(&d.0, "t1", 7, &p.0).unwrap();
        std::fs::write(p.0.join("a.txt"), "model\n").unwrap();
        ks_code_core::undo_store::snapshot_after_turn(&d.0, "t1", 7, &p.0).unwrap();
        std::fs::write(p.0.join("a.txt"), "mine\n").unwrap();

        ks_code_core::undo_store::plan_undo(&d.0, "t1", 7, &p.0).unwrap()
    }

    #[test]
    fn modal_state_defaults_conflicts_to_keep_current_and_handles_escape() {
        let plan = sample_plan();
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].kind, ConflictKind::ModifiedAndChanged);

        let mut state = UndoModalState::default();
        assert!(!state.handle_escape());
        state.open_with(plan);
        assert!(state.open);
        assert_eq!(state.choice_for(Path::new("a.txt")), ConflictChoice::KeepCurrent);

        state.set_choice(PathBuf::from("a.txt"), ConflictChoice::UseUndoVersion);
        assert_eq!(state.choice_for(Path::new("a.txt")), ConflictChoice::UseUndoVersion);

        assert_eq!(
            state.confirm(),
            Some(UndoViewAction::Confirm {
                turn_seq: 7,
                resolutions: HashMap::from([(PathBuf::from("a.txt"), ConflictChoice::UseUndoVersion)]),
            })
        );
        assert!(!state.open);
        assert!(state.plan.is_none());

        state.open_with(sample_plan());
        assert!(state.handle_escape());
        assert!(!state.open);
        assert!(state.confirm().is_none());
    }

    #[test]
    fn formats_skipped_changed_since_notice() {
        assert_eq!(format_skipped_changed_since(&[], Language::English), None);
        let paths = vec![PathBuf::from("src/a.rs"), PathBuf::from("notes.txt")];
        let en = format_skipped_changed_since(&paths, Language::English).unwrap();
        assert!(en.contains("src/a.rs") && en.contains("notes.txt"), "{en}");
        let hi = format_skipped_changed_since(&paths, Language::Hindi).unwrap();
        assert!(hi.contains("src/a.rs") && hi.contains("notes.txt"), "{hi}");
    }
}
