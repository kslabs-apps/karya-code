//! Modal review card for Spec 34 §8: "Add this to the journal".
//!
//! Opened either by the model's `add_to_journal` tool call or by `/journal <sentence>`.
//! Nothing is saved until the user clicks **Save**. **Cancel** (or Escape) closes the card
//! without writing anything to disk. Never includes any public form or GitHub issue link.

use gpui::{
    App, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, PathPromptOptions, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px, relative,
};
use ks_code_core::journal_entry::{
    JournalDraft, JournalEntryError, JournalPicture, JournalPlatform, KS_LABS_APPS, MAX_LINES,
    MAX_PICTURES, app_name_for_slug,
};

use crate::field::{Field, FieldEvent};
use crate::shell::Look;
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};

/// Events emitted by [`JournalCardView`] to its host (`Shell`).
#[derive(Debug, Clone)]
pub enum JournalCardEvent {
    /// User clicked Save and client-side validation passed.
    SaveRequested(JournalDraft),
    /// User clicked Cancel or pressed Escape; nothing is written to disk.
    Cancelled,
}

/// Interactive review/edit modal for a single journal entry.
pub struct JournalCardView {
    draft: JournalDraft,
    /// When `false`, displays a compact pre-filled review card; clicking **Change** switches to
    /// full editable controls for every field.
    editing: bool,
    error: Option<SharedString>,
    focus: FocusHandle,
    sentence_field: Entity<Field>,
    version_field: Entity<Field>,
    error_lines_field: Entity<Field>,
    code_file_field: Entity<Field>,
    code_lines_field: Entity<Field>,
    code_snippet_field: Entity<Field>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<JournalCardEvent> for JournalCardView {}

impl Focusable for JournalCardView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl JournalCardView {
    pub fn new(draft: JournalDraft, cx: &mut Context<Self>) -> Self {
        let lang = cx.try_global::<Look>().map_or(Language::English, |l| l.language);
        let focus = cx.focus_handle();

        let sentence_init = draft.sentence.clone();
        let version_init = draft.version.clone().unwrap_or_default();
        let error_init = draft.error_lines.clone();
        let file_init = draft.code_file.clone();
        let lines_init = draft.code_lines.clone();
        let snippet_init = draft.code_snippet.clone();

        let sentence_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-sentence", 3, cx);
            f.set_words(lang.t("journal_card.sentence"), lang.t("journal_card.sentence_placeholder"), cx);
            f.set(&sentence_init, cx);
            f
        });
        let version_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-version", 1, cx);
            f.set_words(lang.t("journal_card.version"), lang.t("journal_card.version_placeholder"), cx);
            f.set(&version_init, cx);
            f
        });
        let error_lines_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-error-lines", 6, cx);
            f.set_words(lang.t("journal_card.error_lines"), lang.t("journal_card.error_lines_placeholder"), cx);
            f.set(&error_init, cx);
            f
        });
        let code_file_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-code-file", 1, cx);
            f.set_words(lang.t("journal_card.code_file"), lang.t("journal_card.code_file_placeholder"), cx);
            f.set(&file_init, cx);
            f
        });
        let code_lines_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-code-lines", 1, cx);
            f.set_words(lang.t("journal_card.code_lines"), lang.t("journal_card.code_lines_placeholder"), cx);
            f.set(&lines_init, cx);
            f
        });
        let code_snippet_field = cx.new(|cx| {
            let mut f = Field::new("journal-card-code-snippet", 8, cx);
            f.set_words(lang.t("journal_card.code_snippet"), lang.t("journal_card.code_snippet_placeholder"), cx);
            f.set(&snippet_init, cx);
            f
        });

        let mut subscriptions = Vec::new();
        for field in [
            &sentence_field,
            &version_field,
            &error_lines_field,
            &code_file_field,
            &code_lines_field,
            &code_snippet_field,
        ] {
            subscriptions.push(cx.subscribe(field, |this, _, event, cx| match event {
                FieldEvent::Changed => {
                    this.error = None;
                    this.sync_draft_from_fields(cx);
                    cx.notify();
                }
                FieldEvent::Cancel => cx.emit(JournalCardEvent::Cancelled),
                _ => {}
            }));
        }

        Self {
            draft,
            editing: false,
            error: None,
            focus,
            sentence_field,
            version_field,
            error_lines_field,
            code_file_field,
            code_lines_field,
            code_snippet_field,
            _subscriptions: subscriptions,
        }
    }

    /// Shows a validation or save error returned by the host without closing the card.
    pub fn set_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    /// Current draft synchronized with all live text fields.
    pub fn current_draft(&mut self, cx: &App) -> JournalDraft {
        self.sync_draft_from_fields(cx);
        self.draft.clone()
    }

    fn sync_draft_from_fields(&mut self, cx: &App) {
        self.draft.sentence = self.sentence_field.read(cx).text().to_owned();
        let ver = self.version_field.read(cx).text().trim().to_owned();
        self.draft.version = (!ver.is_empty()).then_some(ver);
        self.draft.error_lines = self.error_lines_field.read(cx).text().to_owned();
        self.draft.code_file = self.code_file_field.read(cx).text().trim().to_owned();
        self.draft.code_lines = self.code_lines_field.read(cx).text().trim().to_owned();
        self.draft.code_snippet = self.code_snippet_field.read(cx).text().to_owned();
    }

    fn on_save(&mut self, cx: &mut Context<Self>) {
        self.sync_draft_from_fields(cx);
        let lang = current_language(cx);
        match self.draft.validate() {
            Ok(()) => {
                self.error = None;
                cx.emit(JournalCardEvent::SaveRequested(self.draft.clone()));
            }
            Err(err) => {
                self.error = Some(lang.t(err.i18n_key()));
                cx.notify();
            }
        }
    }

    fn on_cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(JournalCardEvent::Cancelled);
    }

    fn on_add_picture(&mut self, cx: &mut Context<Self>) {
        let lang = current_language(cx);
        if self.draft.pictures.len() >= MAX_PICTURES {
            self.error = Some(lang.t(JournalEntryError::TooManyPictures.i18n_key()));
            cx.notify();
            return;
        }
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(lang.t("journal_card.add_picture")),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = answer.await else { return };
            let results = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| JournalPicture::from_path(&path))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let lang = current_language(cx);
                let mut first_error: Option<SharedString> = None;
                for res in results {
                    match res {
                        Ok(pic) => {
                            if let Err(err) = this.draft.add_picture(pic)
                                && first_error.is_none()
                            {
                                first_error = Some(lang.t(err.i18n_key()));
                            }
                        }
                        Err(err) => {
                            if first_error.is_none() {
                                first_error = Some(lang.t(err.i18n_key()));
                            }
                        }
                    }
                }
                this.error = first_error;
                cx.notify();
            });
        })
        .detach();
    }

    fn on_remove_picture(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.draft.pictures.len() {
            self.draft.pictures.remove(index);
            self.error = None;
            cx.notify();
        }
    }
}

impl Render for JournalCardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.try_global::<Look>().copied().unwrap_or_else(|| Look::new(Language::English, false));
        let l = look.language;
        let c = look.colors;

        let line_count = self.draft.combined_lines();
        let over_lines = line_count > MAX_LINES;
        let lines_label = l.with("journal_card.lines_count", "count", &line_count.to_string());
        let app_display = app_name_for_slug(&self.draft.app_slug).unwrap_or(&self.draft.app_slug);

        let app_pills = KS_LABS_APPS.iter().map(|(slug, name)| {
            let selected = self.draft.app_slug == *slug;
            let slug_owned = (*slug).to_owned();
            pill_button(
                ElementId::Name(format!("journal-app-{slug}").into()),
                SharedString::new_static(name),
                selected,
                c,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft.app_slug = slug_owned.clone();
                this.error = None;
                cx.notify();
            }))
        });

        let platform_pills = JournalPlatform::ALL.into_iter().map(|platform| {
            let selected = self.draft.platform == platform;
            pill_button(
                ElementId::Name(format!("journal-platform-{}", platform.slug()).into()),
                SharedString::new_static(platform.label()),
                selected,
                c,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft.platform = platform;
                cx.notify();
            }))
        });

        let picture_rows = self.draft.pictures.iter().enumerate().map(|(i, pic)| {
            let kb = (pic.bytes.len() as f64 / 1024.0).ceil() as u64;
            let meta = format!("{} ({kb} KB)", pic.name);
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(c.hairline)
                .child(div().text_size(px(12.)).text_color(c.text).min_w_0().truncate().child(SharedString::from(meta)))
                .child(
                    action_button(
                        ElementId::Name(format!("journal-pic-remove-{i}").into()),
                        l.t("journal_card.remove_picture"),
                        false,
                        c,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.on_remove_picture(i, cx))),
                )
        });

        let body = if self.editing {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(labeled_block(l.t("journal_card.app"), div().flex().flex_wrap().gap_1().children(app_pills), c))
                .child(labeled_block(l.t("journal_card.platform"), div().flex().flex_wrap().gap_1().children(platform_pills), c))
                .child(field_box(l.t("journal_card.version"), self.version_field.clone(), c))
                .child(field_box(l.t("journal_card.sentence"), self.sentence_field.clone(), c))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("journal_card.error_lines")))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(if over_lines { c.warning } else { c.subtle })
                                        .child(lines_label),
                                ),
                        )
                        .child(input_frame(self.error_lines_field.clone(), c)),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(field_box(l.t("journal_card.code_file"), self.code_file_field.clone(), c)))
                        .child(div().w(px(140.)).child(field_box(l.t("journal_card.code_lines"), self.code_lines_field.clone(), c))),
                )
                .child(field_box(l.t("journal_card.code_snippet"), self.code_snippet_field.clone(), c))
        } else {
            let sentence_preview = self.draft.sentence.trim().to_owned();
            let err_preview = self.draft.error_lines.trim().to_owned();
            let code_preview = self.draft.code_snippet.trim().to_owned();
            let code_loc = match (self.draft.code_file.trim().is_empty(), self.draft.code_lines.trim().is_empty()) {
                (false, false) => format!("{}:{}", self.draft.code_file.trim(), self.draft.code_lines.trim()),
                (false, true) => self.draft.code_file.trim().to_owned(),
                (true, false) => self.draft.code_lines.trim().to_owned(),
                (true, true) => String::new(),
            };
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(badge(SharedString::from(app_display.to_owned()), c))
                        .child(badge(SharedString::new_static(self.draft.platform.label()), c))
                        .when_some(self.draft.version.as_ref().filter(|v| !v.trim().is_empty()), |d, v| {
                            d.child(badge(SharedString::from(format!("v{}", v.trim())), c))
                        }),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .line_height(relative(BODY_LINE))
                        .text_color(c.text)
                        .child(SharedString::from(sentence_preview)),
                )
                .child(labeled_block(l.t("journal_card.platform"), div().flex().flex_wrap().gap_1().children(platform_pills), c))
                .when(!err_preview.is_empty(), |d| {
                    d.child(preview_code_block(l.t("journal_card.error_lines"), None, err_preview, c))
                })
                .when(!code_preview.is_empty(), |d| {
                    let loc = (!code_loc.is_empty()).then_some(SharedString::from(code_loc));
                    d.child(preview_code_block(l.t("journal_card.code_snippet"), loc, code_preview, c))
                })
                .when(line_count > 0, |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(if over_lines { c.warning } else { c.subtle })
                            .child(lines_label),
                    )
                })
        };

        let pictures_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(c.hairline)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("journal_card.pictures")))
                    .child(
                        action_button("journal-card-add-picture", l.t("journal_card.add_picture"), false, c)
                            .on_click(cx.listener(|this, _, _, cx| this.on_add_picture(cx))),
                    ),
            )
            .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("journal_card.pictures_note")))
            .children(picture_rows);

        let change_label = if self.editing {
            l.t("journal_card.done_editing")
        } else {
            l.t("journal_card.change")
        };

        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .pt_3()
            .border_t_1()
            .border_color(c.hairline)
            .child(
                action_button("journal-card-cancel", l.t("journal_card.cancel"), false, c)
                    .on_click(cx.listener(|this, _, _, cx| this.on_cancel(cx))),
            )
            .child(
                action_button("journal-card-change", change_label, false, c)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sync_draft_from_fields(cx);
                        this.editing = !this.editing;
                        cx.notify();
                    })),
            )
            .child(
                action_button("journal-card-save", l.t("journal_card.save"), true, c)
                    .on_click(cx.listener(|this, _, _, cx| this.on_save(cx))),
            );

        div()
            .id("journal-card-modal")
            .role(Role::Dialog)
            .aria_label(l.t("journal_card.title"))
            .track_focus(&self.focus)
            .w_full()
            .max_w(px(620.))
            .max_h(px(720.))
            .overflow_y_scroll()
            .p_5()
            .rounded(px(12.))
            .bg(c.surface)
            .border_1()
            .border_color(c.border)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(18.)).text_color(c.text).child(l.t("journal_card.title")))
                    .child(div().text_size(px(12.)).text_color(c.subtle).child(l.t("journal_card.subtitle"))),
            )
            .child(body)
            .child(pictures_section)
            .when_some(self.error.clone(), |d, msg| {
                d.child(div().text_size(px(13.)).text_color(c.warning).child(msg))
            })
            .child(footer)
    }
}

fn current_language(cx: &App) -> Language {
    cx.try_global::<Look>().map_or(Language::English, |l| l.language)
}

fn labeled_block(label: SharedString, child: impl IntoElement, c: Colors) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(px(12.)).text_color(c.subtle).child(label))
        .child(child)
}

fn field_box(label: SharedString, field: Entity<Field>, c: Colors) -> gpui::Div {
    labeled_block(label, input_frame(field, c), c)
}

fn input_frame(field: Entity<Field>, c: Colors) -> gpui::Div {
    div()
        .px_2()
        .py_1()
        .rounded_md()
        .border_1()
        .border_color(c.border)
        .bg(c.bg)
        .child(field)
}

fn badge(label: SharedString, c: Colors) -> gpui::Div {
    div()
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(c.border)
        .bg(c.raised)
        .text_size(px(12.))
        .text_color(c.text)
        .child(label)
}

fn preview_code_block(title: SharedString, loc: Option<SharedString>, content: String, c: Colors) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(c.hairline)
        .bg(c.bg)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(div().text_size(px(12.)).text_color(c.subtle).child(title))
                .when_some(loc, |d, loc| d.child(div().text_size(px(12.)).text_color(c.subtle).child(loc))),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(relative(COMPACT_LINE))
                .text_color(c.text)
                .max_h(px(140.))
                .child(SharedString::from(content)),
        )
}

fn pill_button(id: impl Into<ElementId>, label: SharedString, selected: bool, c: Colors) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(selected)
        .focusable()
        .tab_stop(true)
        .px_2()
        .py_1()
        .rounded(px(6.))
        .border_1()
        .border_color(if selected { c.accent } else { c.border })
        .when(selected, |d| d.bg(c.raised))
        .text_size(px(12.))
        .text_color(c.text)
        .cursor_pointer()
        .hover(|s| s.bg(c.hairline))
        .child(label)
}

fn action_button(id: impl Into<ElementId>, label: SharedString, is_primary: bool, c: Colors) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .px_3()
        .py_1()
        .rounded(px(8.))
        .border_2()
        .border_color(if is_primary { c.accent } else { c.border })
        .when(is_primary, |d| d.bg(c.accent).text_color(c.on_accent))
        .when(!is_primary, |d| d.text_color(c.text).hover(|s| s.bg(c.hairline)))
        .line_height(relative(COMPACT_LINE))
        .cursor_pointer()
        .child(label)
}
