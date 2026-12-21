//! Project, only while a project is open: its folder and what models noted for it.

use super::*;

impl Shell {
    pub(in crate::shell) fn project_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let id = self.open.as_ref().map(|t| t.project.clone());
        let project = id.as_ref().and_then(|id| self.projects.iter().map(|(p, _)| p).find(|p| p.id == *id));
        let name = project.map(|p| SharedString::from(p.name.clone()));
        let folder = project.and_then(|p| p.folder.clone()).map(|f| l.with("settings.project.folder", "folder", &f));
        div()
            .child(section_heading(Section::Project, l))
            .children(name.map(|name| div().child(text!(id = "project-name", name))))
            .children(folder.map(|said| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = "project-folder", said))))
            .child(self.notes_section(l, c, cx))
    }

    /// What models noted for the open thread's project.
    fn notes_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let notes = self.open.as_ref().and_then(|t| self.ledger.notes(&t.project).ok()).unwrap_or_default();
        let none = notes.is_empty();
        let lines = notes.into_iter().enumerate().map(|(n, note)| {
            let pin = self.pin_button(n, &note, l, c, cx);
            let label = l.with("notes.remove", "note", &note.text);
            let remove = button(("note-remove", n), l.t("notes.remove_short"), c).aria_label(label).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                if this.may_write() {
                    let done = this.ledger.remove_note(&note.id);
                    this.ok(done);
                }
                cx.notify();
            }));
            div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = ("note-text", n), SharedString::from(note.text)))).child(pin).child(remove)
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("notes-title", l.t("notes.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("notes.text"))))
            .when(none, |d| d.child(div().text_color(c.subtle).child(text!(id = "notes-none", l.t("settings.project.no_notes")))))
            .children(lines)
    }
}
