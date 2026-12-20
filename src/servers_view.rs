//! The part of the settings about the servers that every model may use (`specs/servers.md`), and which notes
//! every model is told (`specs/context.md`, "Memory").

use ks_code_core::ledger::Note;
use ks_code_core::mcp::{self, Server, Wrong};
use ks_code_core::memory::PROFILE;
use ks_utility::atomic::write_atomic;

use super::*;

impl Shell {
    /// The servers in the person's file with a switch for each, or what is wrong with the file.
    pub(super) fn servers_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Div> {
        let (data, place) = (self.data_folder()?, self.place()?);
        let small = |id: ElementId, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let (servers, wrong) = match mcp::load(&data) {
            Ok(servers) => (servers, None),
            Err(wrong) => (Vec::new(), Some(said(l, &wrong))),
        };
        // Ours have their cards under Extensions.
        let lines = servers.into_iter().filter(|s| !place.is_ours(s)).enumerate().map(|(n, server)| {
            // What will run, for the person who turns it on.
            let command = std::iter::once(&server.command).chain(&server.args).map(|a| ks_code_core::provider::plainly(a)).collect::<Vec<_>>().join(" ");
            let missing = server.program().is_none().then(|| l.t("servers.missing"));
            let change = switch("server-on", l.with("servers.use", "server", &server.name), server.enabled, c).on_click(cx.listener({
                let server = server.clone();
                move |this, _, _, cx| this.switch_server(&server, cx)
            }));
            let about = div().flex_1().min_w_0().child(text!(id = ("server-name", n), SharedString::from(server.name))).child(small(("server-command", n).into(), command.into())).children(missing.map(|said| small(("server-missing", n).into(), said)));
            div().flex().items_center().justify_between().gap_4().child(about).child(div().id(("server", n)).flex_none().child(change))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pt_6()
                .child(heading("servers-title", l.t("servers.title")))
                .child(small("servers-text".into(), l.t("servers.text")))
                .child(small("servers-file".into(), l.with("servers.file", "file", &data.join(mcp::FILE).display().to_string())))
                .children(wrong.map(|said| div().id("servers-wrong").role(Role::Status).aria_label(said.clone()).text_color(c.warning).child(text!(said))))
                .children(lines),
        )
    }

    /// Turns it on or off in the person's file, when the file still says of it what the person saw.
    pub(super) fn switch_server(&mut self, seen: &Server, cx: &mut Context<Self>) {
        cx.notify();
        let Some(data) = self.data_folder() else { return };
        // When it does not, the list shows what is there now.
        if !mcp::load(&data).is_ok_and(|all| all.contains(seen)) {
            return;
        }
        let Some(text) = mcp::text_of(&data).ok().and_then(|text| mcp::switched(&text, &seen.name)) else { return };
        let saved = write_atomic(&data.join(mcp::FILE), text.as_bytes());
        if let Err(e) = saved {
            self.error = Some(self.language().with("error.settings", "reason", &e.to_string()));
        }
    }

    /// Where the person writes about themselves.
    pub(super) fn profile_section(&self, l: Language, c: Colors) -> Option<Div> {
        let file = self.data_folder()?.join(PROFILE).display().to_string();
        let small = div().text_size(px(13.)).text_color(c.subtle);
        Some(div().flex().flex_col().gap_2().pt_6().child(heading("profile-title", l.t("memory.title"))).child(small.child(text!(l.with("memory.text", "file", &file)))))
    }

    /// Whether every model is told this note at the start. Only the person decides that.
    pub(super) fn pin_button(&self, n: usize, note: &Note, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let id = note.id.as_str().to_owned();
        let pinned = self.settings.pinned.contains(&id);
        let (short, label) = if pinned { (l.t("memory.unpin_short"), l.with("memory.unpin", "note", &note.text)) } else { (l.t("memory.pin_short"), l.with("memory.pin", "note", &note.text)) };
        button(("note-pin", n), short, c).aria_label(label).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
            if pinned {
                this.settings.pinned.retain(|p| *p != id);
            } else if !this.settings.pinned.contains(&id) {
                this.settings.pinned.push(id.clone());
            }
            this.save_settings();
            cx.notify();
        }))
    }
}

pub(super) fn said(l: Language, wrong: &Wrong) -> SharedString {
    match wrong {
        Wrong::File(reason) => l.with("servers.wrong_file", "reason", reason),
        Wrong::Line(line) => l.with("servers.wrong_line", "line", &line.to_string()),
        Wrong::Name(number) => l.with("servers.wrong_name", "number", &number.to_string()),
        Wrong::Twice(name) => l.with("servers.wrong_twice", "server", name),
        Wrong::Values(name) => l.with("servers.wrong_values", "server", name),
        Wrong::Pass(name) => l.with("servers.wrong_pass", "server", name),
        Wrong::Command(name) => l.with("servers.wrong_command", "server", name),
    }
}
