//! Queued messages written while an answer runs (`Feature A`, `08:27`).
//!
//! Sealed with [`QueueSeal`] in `<data>/queued_messages.sealed` (`0700`/`0600` atomic write).
//! Never overwrites a corrupt file. Zero new ledger events (`1.5.0` opens data unchanged).

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use gpui::{ElementId, InteractiveElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use ks_code_core::ledger::QueueSeal;
use ks_utility::atomic::write_atomic;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::strings::{Language, Texts};
use crate::theme::Colors;

const FILE: &str = "queued_messages.sealed";

/// When a queued message should be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueKind {
    /// Enter while running: deliver at next step if the provider supports `tell`.
    NextStep,
    /// Alt+Enter (or Enter when provider does not support `tell`): send after the answer ends.
    AfterAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedMessage {
    pub id: u64,
    pub thread: String,
    pub text: String,
    pub kind: QueueKind,
    /// True when the provider cannot accept mid-turn messages (e.g. Antigravity), so the UI
    /// explicitly shows `"waits for end of answer"`.
    #[serde(default)]
    pub waits_for_end: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct QueueFile {
    #[serde(default)]
    next_id: u64,
    #[serde(default)]
    items: Vec<QueuedMessage>,
}

struct Inner {
    disk: Option<(PathBuf, QueueSeal)>,
    file: QueueFile,
    writable: bool,
    corrupt: bool,
}

impl Inner {
    fn persist(&self) -> io::Result<()> {
        if !self.writable {
            return Ok(());
        }
        let Some((data, seal)) = &self.disk else {
            return Ok(());
        };
        let path = data.join(FILE);
        let bytes = Zeroizing::new(serde_json::to_vec(&self.file).map_err(io::Error::other)?);
        let sealed = seal.close(&bytes).map_err(io::Error::other)?;
        let mut dir = std::fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut dir, 0o700);
        dir.create(data)?;
        write_atomic(&path, &sealed)?;
        #[cfg(unix)]
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(())
    }
}

fn load_file(data: &Path, seal: &QueueSeal) -> io::Result<QueueFile> {
    let path = data.join(FILE);
    let raw = match std::fs::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(QueueFile::default()),
        other => other?,
    };
    let text = seal
        .open(&raw)
        .ok_or_else(|| io::Error::other("queued messages file was changed or belongs to another ledger"))?;
    serde_json::from_slice(&text).map_err(io::Error::other)
}

/// Thread-safe sealed store of messages queued while an answer runs.
pub struct QueueStore {
    inner: Mutex<Inner>,
}

impl QueueStore {
    pub fn open(data: PathBuf, seal: QueueSeal) -> QueueStore {
        let (file, writable, corrupt) = match load_file(&data, &seal) {
            Ok(f) => (f, true, false),
            Err(_) => (QueueFile::default(), false, true),
        };
        QueueStore {
            inner: Mutex::new(Inner { disk: Some((data, seal)), file, writable, corrupt }),
        }
    }

    pub fn in_memory() -> QueueStore {
        QueueStore {
            inner: Mutex::new(Inner { disk: None, file: QueueFile::default(), writable: true, corrupt: false }),
        }
    }

    pub fn is_corrupt(&self) -> bool {
        self.lock().corrupt
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn push(&self, thread: &str, text: String, kind: QueueKind, waits_for_end: bool) -> io::Result<QueuedMessage> {
        let mut inner = self.lock();
        inner.file.next_id = inner.file.next_id.saturating_add(1);
        let msg = QueuedMessage {
            id: inner.file.next_id,
            thread: thread.to_owned(),
            text,
            kind,
            waits_for_end,
        };
        inner.file.items.push(msg.clone());
        inner.persist()?;
        Ok(msg)
    }

    pub fn thread_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        for item in &self.lock().file.items {
            if !ids.contains(&item.thread) {
                ids.push(item.thread.clone());
            }
        }
        ids
    }

    pub fn for_thread(&self, thread: &str) -> Vec<QueuedMessage> {
        self.lock()
            .file
            .items
            .iter()
            .filter(|m| m.thread == thread)
            .cloned()
            .collect()
    }

    pub fn pop_next_after_answer(&self, thread: &str) -> io::Result<Option<QueuedMessage>> {
        let mut inner = self.lock();
        let Some(pos) = inner
            .file
            .items
            .iter()
            .position(|m| m.thread == thread && m.kind == QueueKind::AfterAnswer)
        else {
            return Ok(None);
        };
        let item = inner.file.items.remove(pos);
        inner.persist()?;
        Ok(Some(item))
    }

    pub fn remove(&self, id: u64) -> io::Result<Option<QueuedMessage>> {
        let mut inner = self.lock();
        let Some(pos) = inner.file.items.iter().position(|m| m.id == id) else {
            return Ok(None);
        };
        let item = inner.file.items.remove(pos);
        inner.persist()?;
        Ok(Some(item))
    }

    pub fn drain_thread(&self, thread: &str) -> io::Result<Vec<QueuedMessage>> {
        let mut inner = self.lock();
        let mut drained = Vec::new();
        let mut keep = Vec::new();
        for item in std::mem::take(&mut inner.file.items) {
            if item.thread == thread {
                drained.push(item);
            } else {
                keep.push(item);
            }
        }
        inner.file.items = keep;
        if !drained.is_empty() {
            inner.persist()?;
        }
        Ok(drained)
    }

    pub fn drain_all(&self) -> io::Result<Vec<QueuedMessage>> {
        let mut inner = self.lock();
        let drained = std::mem::take(&mut inner.file.items);
        if !drained.is_empty() {
            inner.persist()?;
        }
        Ok(drained)
    }

    pub fn persist_now(&self) -> io::Result<()> {
        self.lock().persist()
    }
}

/// Joins queued messages back into the composer box in order without sending anything.
pub fn restore_to_composer(items: &[QueuedMessage], existing: &str) -> String {
    let mut parts: Vec<&str> = items.iter().map(|m| m.text.as_str()).filter(|s| !s.is_empty()).collect();
    let trimmed_existing = existing.trim();
    if !trimmed_existing.is_empty() {
        parts.push(trimmed_existing);
    }
    parts.join("\n\n")
}

/// Renders a compact 1-row paused queue bar above the composer after `Stop` (`Esc`):
/// `[▶ Resume (N)] [✎ Edit] [× Clear]`.
pub fn render_paused_queue_bar<FR, FE, FC>(
    count: usize,
    l: Language,
    c: Colors,
    on_resume: FR,
    on_edit: FE,
    on_clear: FC,
) -> Option<gpui::Stateful<gpui::Div>>
where
    FR: Fn(&mut gpui::Window, &mut gpui::App) + 'static,
    FE: Fn(&mut gpui::Window, &mut gpui::App) + 'static,
    FC: Fn(&mut gpui::Window, &mut gpui::App) + 'static,
{
    if count == 0 {
        return None;
    }
    let resume_label = l.with("queue.resume", "count", &count.to_string());
    let edit_label = l.t("queue.edit");
    let clear_label = l.t("queue.clear");
    let bar_label = l.with("queue.paused_bar", "count", &count.to_string());
    Some(
        div()
            .id("queue-paused-bar")
            .role(Role::Region)
            .aria_label(bar_label)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded(px(8.))
            .border_1()
            .border_color(c.warning)
            .bg(c.surface)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .line_height(gpui::relative(crate::theme::COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(l.with("queue.paused", "count", &count.to_string())),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id("queue-resume")
                            .role(Role::Button)
                            .aria_label(resume_label.clone())
                            .focusable()
                            .tab_stop(true)
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(c.accent)
                            .text_size(px(12.))
                            .line_height(gpui::relative(crate::theme::COMPACT_LINE))
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .focus_visible(|s| s.shadow(crate::icons::focus_ring(c.accent)))
                            .on_click(move |_, window, cx| on_resume(window, cx))
                            .child(crate::icons::icon(crate::icons::Icon::Play, 12.0, c.on_accent))
                            .child(resume_label),
                    )
                    .child(
                        div()
                            .id("queue-paused-edit")
                            .role(Role::Button)
                            .aria_label(edit_label.clone())
                            .focusable()
                            .tab_stop(true)
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.border)
                            .text_size(px(12.))
                            .line_height(gpui::relative(crate::theme::COMPACT_LINE))
                            .text_color(c.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised))
                            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                            .on_click(move |_, window, cx| on_edit(window, cx))
                            .child(crate::icons::icon(crate::icons::Icon::Pencil, 12.0, c.subtle))
                            .child(edit_label),
                    )
                    .child(
                        div()
                            .id("queue-paused-clear")
                            .role(Role::Button)
                            .aria_label(clear_label.clone())
                            .focusable()
                            .tab_stop(true)
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.border)
                            .text_size(px(12.))
                            .line_height(gpui::relative(crate::theme::COMPACT_LINE))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.removed_bg).border_color(c.removed).text_color(c.removed))
                            .focus_visible(|s| s.border_color(c.accent).shadow(crate::icons::focus_ring(c.accent)))
                            .on_click(move |_, window, cx| on_clear(window, cx))
                            .child(crate::icons::icon(crate::icons::Icon::X, 12.0, c.subtle))
                            .child(clear_label),
                    ),
            ),
    )
}

/// Renders waiting messages above the composer box with `"Edit"` and `"Remove"` actions.
pub fn render_queue_bar<FE, FR>(
    items: &[QueuedMessage],
    l: Language,
    c: Colors,
    on_edit: FE,
    on_remove: FR,
) -> Option<gpui::Stateful<gpui::Div>>
where
    FE: Fn(u64, &mut gpui::Window, &mut gpui::App) + Clone + 'static,
    FR: Fn(u64, &mut gpui::Window, &mut gpui::App) + Clone + 'static,
{
    if items.is_empty() {
        return None;
    }
    let mut col = div()
        .id("queue-bar")
        .role(Role::Region)
        .aria_label(l.t("queue.title"))
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded(px(8.))
        .border_1()
        .border_color(c.border)
        .bg(c.surface);
    for item in items {
        let status_key = if item.waits_for_end {
            "queue.waits_for_end"
        } else {
            match item.kind {
                QueueKind::NextStep => "queue.next_step",
                QueueKind::AfterAnswer => "queue.after_answer",
            }
        };
        let status = l.t(status_key);
        let preview: SharedString = item.text.clone().into();
        let id = item.id;
        let edit_cb = on_edit.clone();
        let remove_cb = on_remove.clone();
        col = col.child(
            div()
                .id(ElementId::Name(format!("queue-item-{id}").into()))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .bg(c.raised)
                .child(div().flex_none().text_size(px(11.)).text_color(c.subtle).child(status))
                .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(c.text).truncate().child(preview))
                .child(
                    div()
                        .id(ElementId::Name(format!("queue-edit-{id}").into()))
                        .role(Role::Button)
                        .aria_label(l.t("queue.edit"))
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(c.border)
                        .text_size(px(12.))
                        .text_color(c.text)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| edit_cb(id, window, cx))
                        .child(l.t("queue.edit")),
                )
                .child(
                    div()
                        .id(ElementId::Name(format!("queue-remove-{id}").into()))
                        .role(Role::Button)
                        .aria_label(l.t("queue.remove"))
                        .px_2()
                        .py_0p5()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(c.border)
                        .text_size(px(12.))
                        .text_color(c.subtle)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| remove_cb(id, window, cx))
                        .child(l.t("queue.remove")),
                ),
        );
    }
    Some(col)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::ledger::{Key, Ledger};

    #[test]
    fn queue_store_round_trips_sealed_and_preserves_corrupt_file() {
        let dir = std::env::temp_dir().join(format!("ks-queue-test-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = Key::generate().unwrap();
        let ledger = Ledger::open(&dir, &key).unwrap();
        let seal = ledger.queue_seal();

        let store = QueueStore::open(dir.clone(), seal.clone());
        store.push("t1", "first".into(), QueueKind::AfterAnswer, false).unwrap();
        store.push("t1", "second".into(), QueueKind::AfterAnswer, true).unwrap();
        drop(store);

        let reopened = QueueStore::open(dir.clone(), seal.clone());
        assert!(!reopened.is_corrupt());
        let items = reopened.for_thread("t1");
        assert_eq!(items.len(), 2);
        assert_eq!(restore_to_composer(&items, "draft"), "first\n\nsecond\n\ndraft");

        let popped = reopened.pop_next_after_answer("t1").unwrap().unwrap();
        assert_eq!(popped.text, "first");
        assert_eq!(reopened.for_thread("t1").len(), 1);

        // Corrupt file must never be overwritten.
        let path = dir.join(FILE);
        std::fs::write(&path, b"CORRUPT_QUEUE").unwrap();
        let bad = QueueStore::open(dir.clone(), seal);
        assert!(bad.is_corrupt());
        let _ = bad.push("t1", "new".into(), QueueKind::AfterAnswer, false);
        assert_eq!(std::fs::read(&path).unwrap(), b"CORRUPT_QUEUE");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
