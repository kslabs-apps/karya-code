//! Settings, Extensions, Connected Computers (`specs/connected-computers.md`, CD-142): pairing with a PIN, the
//! paired computers (at most [`MOST_COMPUTERS`]), revoking one, and who writes in which threads.
//!
//! One way in: [`Shell::connected_computers_page`]. It only shows [`ConnectedPage`] and notes what the person
//! asks for in [`ConnectedPage::asks`]; `connected.rs`, which runs `karya-connected`, takes those, says them to
//! the program, and fills the page from what the program and [`ks_code_core::connected::Connected`] say. The page
//! has no timer: the PIN's end is the program's [`PairingTrouble::TimeOver`], not a clock here.

use ks_code_connected_wire::{Bytes32, MOST_COMPUTERS, PairingTrouble, Refusal};

use super::*;

/// Where pairing stands, as the program last said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Pairing {
    #[default]
    Closed,
    /// This computer shows a PIN, for two minutes and one computer.
    Showing { pin: SharedString, address: SharedString },
    /// A PIN was typed here; the other computer is being reached.
    Joining,
    /// The PIN was right. Both computers show the same signs, and the person says whether they are.
    Agree { number: u64, name: SharedString, signs: SharedString },
    /// `claimed`: only the other side says so, before it showed that it knows the PIN.
    Failed { why: PairingTrouble, claimed: bool },
}

/// One paired computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Paired {
    pub key: Bytes32,
    pub name: SharedString,
    pub connected: bool,
    /// Its threads that this computer writes in now: the lease is here.
    pub written_here: usize,
    /// This computer's threads that it writes in now: the lease went there.
    pub written_there: usize,
    /// The ids of the projects that it may have.
    pub shared: Vec<String>,
}

/// What the person asked for, in that order. Revoking takes the computer off the page at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConnectedAsk {
    OpenPairing,
    ClosePairing,
    Join { address: String, pin: String },
    Agreed { number: u64, yes: bool },
    Revoke(Bytes32),
    /// A project goes to that computer, or no longer.
    Share { key: Bytes32, project: String, on: bool },
    /// The switch of Connected Computers.
    TurnOn(bool),
    /// The single Tailscale switch covering both `100.64.0.0/10` and `fd7a:115c:a1e0::/48`.
    Tailscale(bool),
}

/// The two fields for a PIN of another computer, made when the person first wants them.
pub(super) struct JoinFields {
    pub address: Entity<Field>,
    pub pin: Entity<Field>,
}

/// A thread of a paired computer, as its copy here has it. Never a private one: those are never sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ThreadThere {
    pub peer: Bytes32,
    /// The computer's name, beside the thread in the sidebar.
    pub computer: SharedString,
    /// The name of its project there. A project here with the same name shows it among its own threads.
    pub project: String,
    pub thread: Thread,
}

/// A thread that is open for reading only: another computer writes in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Viewing {
    /// Whose copy is shown. None: this computer's own, as far as it was written here before it was given away.
    pub copy: Option<Bytes32>,
    pub thread: Thread,
    /// The name of its project, where a copy or the thread itself goes here.
    pub project: String,
}

/// "Continue here" on its way, for the thread that is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Handover {
    /// The answer there was asked to stop; the thread is asked for once it has.
    Stopping,
    /// Asked for; nothing came back yet.
    Waiting,
    /// The other computer said no.
    Refused(Refusal),
}

#[derive(Default)]
pub(super) struct ConnectedPage {
    pub pairing: Pairing,
    pub computers: Vec<Paired>,
    pub join: Option<JoinFields>,
    /// Revoking that waits for the person's second click.
    pub revoking: Option<Bytes32>,
    pub said: Option<SharedString>,
    pub asks: Vec<ConnectedAsk>,
    /// The program and what belongs to it (`connected.rs`).
    pub running: super::connected::Running,
    /// The threads of the paired computers that are not in this ledger. Empty while the program does not run.
    pub threads: Vec<ThreadThere>,
    /// This ledger's threads that another computer writes in now, and that computer.
    pub elsewhere: HashMap<ThreadId, Bytes32>,
    /// The thread that is open for reading only. Then no thread of this ledger is open.
    pub viewing: Option<Viewing>,
    /// "Continue here" for the thread of [`Self::viewing`].
    pub handover: Option<(Bytes32, ThreadId, Handover)>,
    /// The question whether the running answer there is to be stopped first.
    pub stop_first: bool,
    /// What came of something done with a thread, shown with that thread.
    pub note: Option<(ThreadId, SharedString)>,
}

/// The text of a reason why pairing ended.
fn why_key(why: PairingTrouble) -> &'static str {
    match why {
        PairingTrouble::WrongPin => "connected.why.wrong_pin",
        PairingTrouble::TooManyTries => "connected.why.too_many_tries",
        PairingTrouble::ClosedForAnHour => "connected.why.closed_for_an_hour",
        PairingTrouble::TimeOver => "connected.why.time_over",
        PairingTrouble::NotAgreed => "connected.why.not_agreed",
        PairingTrouble::NotOpen => "connected.why.not_open",
        PairingTrouble::Busy => "connected.why.busy",
        PairingTrouble::TooManyComputers => "connected.why.too_many_computers",
        PairingTrouble::NotReached => "connected.why.not_reached",
        PairingTrouble::NotPrivate => "connected.why.not_private",
        PairingTrouble::TailscaleOff => "connected.why.tailscale_off",
        PairingTrouble::OtherVersion => "connected.why.other_version",
        PairingTrouble::Broken => "connected.why.broken",
    }
}

/// One project that goes to a computer or not. Seen is its name; a screen reader hears what pressing it does.
fn share_switch(id: ElementId, label: SharedString, name: SharedString, on: bool, c: Colors) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(gpui::Toggled::from(on))
        .focusable()
        .tab_stop(true)
        .flex_none()
        .px_3()
        .py_1()
        .rounded(px(8.))
        .border_2()
        .border_color(if on { c.accent } else { c.border })
        .when(on, |d| d.bg(c.accent).text_color(c.on_accent))
        .focus_visible(|s| s.border_color(c.text))
        .cursor_pointer()
        .child(name)
}

/// Six digits, with spaces or not.
fn read_pin(typed: &str) -> Option<String> {
    let pin: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    (pin.len() == 6 && pin.bytes().all(|b| b.is_ascii_digit())).then_some(pin)
}

impl Shell {
    pub(super) fn connected_ask(&mut self, ask: ConnectedAsk, cx: &mut Context<Self>) {
        let page = &mut self.connected;
        page.said = None;
        match &ask {
            ConnectedAsk::OpenPairing | ConnectedAsk::ClosePairing => page.pairing = Pairing::Closed,
            ConnectedAsk::Join { .. } => page.pairing = Pairing::Joining,
            ConnectedAsk::Agreed { .. } | ConnectedAsk::Share { .. } | ConnectedAsk::TurnOn(_) | ConnectedAsk::Tailscale(_) => {}
            ConnectedAsk::Revoke(key) => {
                page.computers.retain(|p| p.key != *key);
                page.revoking = None;
                // Its threads go at once, also the one that is open.
                page.threads.retain(|t| t.peer != *key);
            }
        }
        let gone = match &ask {
            ConnectedAsk::Revoke(key) => self.connected.viewing.as_ref().is_some_and(|v| v.copy == Some(*key)),
            _ => false,
        };
        if gone {
            self.close_there();
        }
        let page = &mut self.connected;
        page.asks.push(ask);
        self.connected_asks(cx);
        cx.notify();
    }

    fn open_join(&mut self, cx: &mut Context<Self>) {
        if self.connected.join.is_some() {
            return;
        }
        let l = self.language();
        let address = cx.new(|cx| Field::new("connected-address", 1, cx));
        let pin = cx.new(|cx| Field::new("connected-pin", 1, cx));
        address.update(cx, |f, cx| f.set_words(l.t("connected.join.address"), l.t("connected.join.address.example"), cx));
        pin.update(cx, |f, cx| f.set_words(l.t("connected.join.pin"), l.t("connected.join.pin"), cx));
        self.connected.join = Some(JoinFields { address, pin });
        cx.notify();
    }

    fn join_typed(&mut self, cx: &mut Context<Self>) {
        let Some(fields) = &self.connected.join else { return };
        let address = fields.address.read(cx).text().trim().to_owned();
        match read_pin(fields.pin.read(cx).text()).filter(|_| !address.is_empty()) {
            Some(pin) => {
                let field = fields.pin.clone();
                field.update(cx, |f, cx| f.set("", cx));
                self.connected_ask(ConnectedAsk::Join { address, pin }, cx);
            }
            None => {
                self.connected.said = Some(self.language().t("connected.join.bad"));
                cx.notify();
            }
        }
    }

    /// Pairing and the paired computers. On the page of Connected Computers in Settings it stands below the
    /// extension's card (`settings_view/ext_connected.rs`), which has its name, what it does and its switch.
    pub(super) fn connected_computers_page(&self, l: Language, c: Colors, cx: &Context<Self>) -> Stateful<Div> {
        let page = &self.connected;
        let full = page.computers.len() >= MOST_COMPUTERS;
        let on = self.settings.connected.on;
        let tailscale = self.settings.connected.tailscale;
        let installed = page.running.installed != Some(false);
        // Each text with an id of its own: the same place in the code shows several, and a screen reader needs them apart.
        let small = |id: ElementId, text: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, text));
        let ask = |ask: ConnectedAsk| cx.listener(move |this: &mut Shell, _: &gpui::ClickEvent, _, cx| this.connected_ask(ask.clone(), cx));

        let pairing = match &page.pairing {
            Pairing::Showing { pin, address } => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(small(ElementId::from("connected-pin-help"), l.t("connected.pin_shown")))
                .child(div().id("connected-pin-shown").role(Role::Status).aria_label(l.with("connected.pin", "pin", pin)).font(code_font()).text_size(px(28.)).child(pin.clone()))
                .child(div().font(code_font()).child(text!(l.with("connected.address", "address", address))))
                .child(div().flex().child(button("connected-close", l.t("connected.close_pin"), c).border_color(c.border).on_click(ask(ConnectedAsk::ClosePairing)))),
            Pairing::Joining => div().child(small(ElementId::from("connected-joining"), l.t("connected.joining"))),
            Pairing::Agree { number, name, signs } => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().child(text!(l.with("connected.agree.name", "name", name))))
                .child(div().id("connected-signs").role(Role::Status).aria_label(l.with("connected.agree.signs", "signs", signs)).font(code_font()).text_size(px(20.)).child(signs.clone()))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(primary("connected-agree", l.t("connected.agree.yes"), c).on_click(ask(ConnectedAsk::Agreed { number: *number, yes: true })))
                        .child(button("connected-disagree", l.t("connected.agree.no"), c).border_color(c.border).on_click(ask(ConnectedAsk::Agreed { number: *number, yes: false }))),
                ),
            Pairing::Closed | Pairing::Failed { .. } => {
                let failed = match page.pairing {
                    Pairing::Failed { why, claimed } => Some(l.with(if claimed { "connected.claimed" } else { "connected.failed" }, "reason", &l.t(why_key(why)))),
                    _ => None,
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(failed.map(|said| div().id("connected-failed").role(Role::Status).aria_label(said.clone()).child(text!(said))))
                    .child(if full {
                        small(ElementId::from("connected-full"), l.t("connected.full"))
                    } else {
                        div().flex().flex_wrap().gap_2().child(primary("connected-show-pin", l.t("connected.show_pin"), c).on_click(ask(ConnectedAsk::OpenPairing))).when(page.join.is_none(), |d| {
                            d.child(button("connected-join", l.t("connected.join"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.open_join(cx))))
                        })
                    })
                    .when_some(page.join.as_ref().filter(|_| !full), |d, fields| {
                        d.child(fields.address.clone())
                            .child(fields.pin.clone())
                            .child(div().flex().child(button("connected-join-go", l.t("connected.join.go"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.join_typed(cx)))))
                    })
            }
        };

        let projects: Vec<(String, String)> = self.projects.iter().map(|(p, _)| (p.id.0.clone(), p.name.clone())).collect();
        let computers = page.computers.iter().enumerate().map(|(n, p)| {
            let state = l.t(if p.connected { "connected.on" } else { "connected.off" });
            let key = p.key;
            let shares = projects.iter().enumerate().map(|(m, (id, name))| {
                let shared = p.shared.contains(id);
                let ask = ConnectedAsk::Share { key, project: id.clone(), on: !shared };
                let label = l.with("connected.share.project", "project", name).replace("{name}", &p.name);
                share_switch(ElementId::from(("connected-share", n * 1000 + m)), label.into(), name.clone().into(), shared, c).on_click(cx.listener(move |this: &mut Shell, _: &gpui::ClickEvent, _, cx| this.connected_ask(ask.clone(), cx)))
            });
            let confirming = page.revoking == Some(key);
            div()
                .id(("connected-computer", n))
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(c.hairline)
                .child(div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().truncate().child(p.name.clone())).child(small(ElementId::from(("connected-state", n)), state)))
                .child(small(ElementId::from(("connected-here", n)), l.with("connected.lease.here", "count", &p.written_here.to_string())))
                .child(small(ElementId::from(("connected-there", n)), l.with("connected.lease.there", "count", &p.written_there.to_string())))
                .child(small(ElementId::from(("connected-shared", n)), l.t(if projects.is_empty() { "connected.share.none" } else { "connected.share" })))
                .child(div().flex().flex_wrap().gap_2().children(shares))
                .child(if confirming {
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().child(text!(id = ElementId::from(("connected-sure", n)), l.with("connected.revoke.sure", "name", &p.name))))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(primary(("connected-revoke-now", n), l.t("connected.revoke.now"), c).on_click(ask(ConnectedAsk::Revoke(key))))
                                .child(button(("connected-revoke-keep", n), l.t("connected.revoke.keep"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| {
                                    this.connected.revoking = None;
                                    cx.notify();
                                }))),
                        )
                } else {
                    div().flex().child(button(("connected-revoke", n), l.with("connected.revoke", "name", &p.name), c).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| {
                        this.connected.revoking = Some(key);
                        cx.notify();
                    })))
                })
        });

        let tailscale_row = div()
            .flex()
            .flex_col()
            .gap_1()
            .pt_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        share_switch(
                            ElementId::from("connected-tailscale"),
                            l.t("connected.tailscale.switch"),
                            l.t("connected.tailscale.switch"),
                            tailscale,
                            c,
                        )
                        .on_click(ask(ConnectedAsk::Tailscale(!tailscale))),
                    ),
            )
            .child(small(ElementId::from("connected-tailscale-about"), l.t("connected.tailscale.about")));

        div()
            .id("connected-page")
            .flex()
            .flex_col()
            .gap_3()
            .when(on && installed, |d| d.child(pairing))
            .when(installed, |d| d.child(tailscale_row))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pt_4()
                    .child(div().child(text!(l.with("connected.count", "count", &page.computers.len().to_string()))))
                    .when(page.computers.is_empty(), |d| d.child(small(ElementId::from("connected-none"), l.t("connected.none"))))
                    .children(computers)
                    .when(!page.computers.is_empty(), |d| d.child(small(ElementId::from("connected-share-note"), l.t("connected.share.note"))))
                    .child(small(ElementId::from("connected-words"), l.t("connected.words")))
                    .children(page.said.clone().map(|said| div().id("connected-said").role(Role::Status).aria_label(said.clone()).child(text!(said)))),
            )
    }
}

#[cfg(test)]
#[path = "connected_view_test.rs"]
mod tests;
