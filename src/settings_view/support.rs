//! Updates & Support: looking for a newer version, and reporting a problem.

use super::*;

impl Shell {
    pub(in crate::shell) fn updates_and_support(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        div().child(section_heading(Section::Updates, l)).child(self.updates_section(l, c, cx)).child(self.problem_section(l, c))
    }

    /// Opens GitHub's form with the version and the system filled in. The person reads it and sends it;
    /// nothing of a thread is in it.
    fn problem_section(&self, l: Language, c: Colors) -> Div {
        let url = problem_url(crate::updates::VERSION);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("problem-title", l.t("problem_report.title")))
            .child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("problem_report.text"))))
            .child(div().flex().child(button("problem-report", l.t("problem_report.button"), c).border_color(c.border).on_click(move |_, _, cx| cx.open_url(&url))))
    }
}
