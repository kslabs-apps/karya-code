//! The section of the settings in which a person adds models of their own (`specs/providers.md`).

use ks_code_core::ledger::ModelRef;
use ks_code_core::provider::{Kind, More, Offered, PRESETS, Problem, ProviderError, Secret, Source, Web, Wrong, address, offered};

use super::*;
use crate::keys;

/// So many models of a list are drawn; the person finds the others by a part of their name.
const MOST_DRAWN: usize = 50;

/// The tri-state of the "Select all" checkbox for matching normal models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllState {
    Empty,
    Partly,
    Ticked,
}

impl AllState {
    fn toggled(self) -> gpui::Toggled {
        match self {
            AllState::Empty => gpui::Toggled::False,
            AllState::Partly => gpui::Toggled::Mixed,
            AllState::Ticked => gpui::Toggled::True,
        }
    }

    fn mark(self) -> &'static str {
        match self {
            AllState::Empty => "\u{25A1}",
            AllState::Partly => "\u{2212}",
            AllState::Ticked => "\u{2713}",
        }
    }
}

/// The models that an address says it has, and which of them the person ticked.
pub(super) struct Offers {
    kind: Kind,
    address: String,
    /// What it was asked with. None: without a key.
    key: Option<Secret>,
    /// The connection that gets the models. None: a new one.
    to: Option<String>,
    models: Vec<(Offered, bool)>,
}

impl Offers {
    /// Indices of matching normal models and matching models that are probably not for chat.
    fn matching(&self, wanted: &str) -> (Vec<usize>, Vec<usize>) {
        let mut normal = Vec::new();
        let mut non_chat = Vec::new();
        for (n, (o, _)) in self.models.iter().enumerate() {
            if o.model.to_lowercase().contains(wanted) {
                if o.is_probably_non_chat() {
                    non_chat.push(n);
                } else {
                    normal.push(n);
                }
            }
        }
        (normal, non_chat)
    }

    fn all_state(&self, normal: &[usize]) -> AllState {
        let ticked = normal.iter().filter(|&&n| self.models[n].1).count();
        if ticked == 0 {
            AllState::Empty
        } else if ticked == normal.len() {
            AllState::Ticked
        } else {
            AllState::Partly
        }
    }

    /// Toggles all matching normal models: ticked -> none; empty or partly -> all.
    /// Non-chat models and models outside the search filter are left untouched.
    fn toggle_all(&mut self, wanted: &str) {
        let (normal, _) = self.matching(wanted);
        if normal.is_empty() {
            return;
        }
        let target = self.all_state(&normal) != AllState::Ticked;
        for n in normal {
            self.models[n].1 = target;
        }
    }
}

const WORDS: [&str; 5] = ["address", "model", "name", "window", "key"];

/// What a person types to add one.
pub(super) struct OwnForm {
    /// The place in [`PRESETS`].
    pub preset: usize,
    pub address: Entity<Field>,
    pub model: Entity<Field>,
    pub name: Entity<Field>,
    pub window: Entity<Field>,
    pub key: Entity<Field>,
    pub said: Option<SharedString>,
    /// A part of a name, to find it among the offered ones.
    pub find: Entity<Field>,
    pub offers: Option<Offers>,
    /// Asks an address for its list. Dropped, its answer counts no more.
    looking: Option<Task<()>>,
}

impl OwnForm {
    pub fn new(cx: &mut Context<Shell>) -> OwnForm {
        let field = |id, cx: &mut Context<Shell>| cx.new(|cx| Field::new(id, 1, cx));
        let mut form = OwnForm {
            preset: 0,
            address: field("own-address", cx),
            model: field("own-model", cx),
            name: field("own-name", cx),
            window: field("own-window", cx),
            key: cx.new(|cx| Field::secret("own-key", cx)),
            said: None,
            find: field("own-find", cx),
            offers: None,
            looking: None,
        };
        // What is drawn of the list depends on it.
        cx.observe(&form.find, |_, _, cx| cx.notify()).detach();
        form.choose(0, cx);
        form
    }

    pub fn fields(&self) -> [&Entity<Field>; 5] {
        [&self.address, &self.model, &self.name, &self.window, &self.key]
    }

    /// Fills in what the app knows of a place. The person may change it.
    pub fn choose(&mut self, preset: usize, cx: &mut Context<Shell>) {
        self.preset = preset;
        (self.offers, self.looking) = (None, None);
        let address = PRESETS[preset].address;
        self.address.update(cx, |f, cx| f.set(address, cx));
        // Programs on this computer often take less than their model could: the person knows what they set.
        let here = address.starts_with("http:");
        self.window.update(cx, |f, cx| f.set(if here { "32000" } else { "128000" }, cx));
    }

    pub fn set_words(&self, l: Language, cx: &mut Context<Shell>) {
        for (field, word) in self.fields().into_iter().zip(WORDS) {
            let (label, example) = (l.t(&format!("models.field.{word}")), l.t(&format!("models.field.{word}.example")));
            field.update(cx, |f, cx| f.set_words(label, example, cx));
        }
        self.find.update(cx, |f, cx| f.set_words(l.t("models.find"), l.t("models.find.example"), cx));
    }
}

impl Shell {
    pub(super) fn add_own(&mut self, cx: &mut Context<Self>) {
        // When a key is entered without a model name, behave like "Show the models there".
        if self.own.model.read(cx).text().trim().is_empty() && !self.own.key.read(cx).text().trim().is_empty() {
            return self.look_for_own(cx);
        }
        let l = self.language();
        let text = |f: &Entity<Field>| f.read(cx).text().to_owned();
        let typed = zeroize::Zeroizing::new(text(&self.own.key));
        let key = Secret::new(&typed);
        let made = match keys::new_model_id() {
            Ok(id) => Source::new(&id, PRESETS[self.own.preset].kind, &text(&self.own.address), &text(&self.own.model), &text(&self.own.window), key.is_some()).map(|s| s.named(&text(&self.own.name))).map(|s| {
                // One key often opens many models: without a new one, the key given for this same address is used.
                let same = if typed.trim().is_empty() { self.settings.own.iter().find(|o| o.key && o.address == s.address).cloned() } else { None };
                (Source { key: s.key || same.is_some(), ..s }, same)
            }),
            Err(reason) => {
                self.own.said = Some(l.with("models.no_store", "reason", &reason));
                return cx.notify();
            }
        };
        let source = match made {
            Ok(_) if key.is_none() && !typed.trim().is_empty() => Err(ks_code_core::provider::Wrong::Key),
            made => made,
        };
        let (source, same) = match source {
            Ok(made) => made,
            Err(wrong) => {
                self.own.said = Some(l.t(&format!("models.wrong.{}", wrong.word().replace('-', "_"))));
                return cx.notify();
            }
        };
        let key = key.or_else(|| same.as_ref().and_then(|same| keys::model_key(&self.ledger, &self.data_folder()?, same)));
        let kept = match (&key, self.data_folder()) {
            _ if !source.key => Ok(()),
            (Some(key), Some(folder)) => keys::keep_model_key(&self.ledger, &folder, &source, key),
            _ => Err(l.t("models.key_gone").to_string()),
        };
        match kept {
            Ok(()) => self.own_added(source, key, cx),
            Err(reason) => {
                self.own.said = Some(l.with("models.no_store", "reason", &reason));
                cx.notify();
            }
        }
    }

    fn own_added(&mut self, source: Source, key: Option<Secret>, cx: &mut Context<Self>) {
        self.settings.own.push(source.clone());
        if !self.save_settings() {
            // It would be gone after a restart, and its key would stay: it was not added.
            self.settings.own.pop();
            if let (true, Some(folder)) = (source.key, self.data_folder()) {
                let _ = keys::forget_model_key(&folder, &source);
            }
            return cx.notify();
        }
        self.own.said = Some(self.language().with("models.added", "model", &source.title()));
        for field in [&self.own.model, &self.own.name, &self.own.key] {
            field.update(cx, |f, cx| f.set("", cx));
        }
        self.providers.add(Web::new(source, key));
        cx.notify();
    }

    /// Asks the address in the form which models it has. Without a typed key it is asked as the connection that is
    /// there already, and that one gets what the person ticks.
    pub(super) fn look_for_own(&mut self, cx: &mut Context<Self>) {
        let l = self.language();
        (self.own.offers, self.own.looking) = (None, None);
        let typed = zeroize::Zeroizing::new(self.own.key.read(cx).text().to_owned());
        let key = Secret::new(&typed);
        let kind = PRESETS[self.own.preset].kind;
        let place = match address(self.own.address.read(cx).text()) {
            Ok(_) if key.is_none() && !typed.trim().is_empty() => Err(Wrong::Key),
            place => place,
        };
        let address = match place {
            Ok(address) => address,
            Err(wrong) => {
                self.own.said = Some(l.t(&format!("models.wrong.{}", wrong.word().replace('-', "_"))));
                return cx.notify();
            }
        };
        let there = self.settings.own.iter().filter(|o| key.is_none() && o.kind == kind && o.address == address && o.is_good());
        let there = there.max_by_key(|o| o.key).cloned();
        let key = match &there {
            Some(there) if there.key => {
                let kept = self.data_folder().and_then(|folder| keys::model_key(&self.ledger, &folder, there));
                if kept.is_none() {
                    self.own.said = Some(l.with("models.no_list", "reason", &l.t("models.key_gone")));
                    return cx.notify();
                }
                kept
            }
            _ => key,
        };
        self.own.said = Some(l.t("models.looking"));
        self.own.looking = Some(cx.spawn(async move |this, cx| {
            let (to, asked) = (address.clone(), key.clone());
            let found = cx.background_executor().spawn(async move { offered(kind, &to, asked.as_ref()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.own.looking = None;
                this.offered(Offers { kind, address, key, to: there.map(|t| t.id), models: Vec::new() }, found, cx);
            });
        }));
        cx.notify();
    }

    fn offered(&mut self, mut offers: Offers, found: Result<Vec<Offered>, ProviderError>, cx: &mut Context<Self>) {
        let l = self.language();
        match found {
            Ok(found) => {
                // What the person has from there already is not offered again.
                let has = |model: &str| self.settings.own.iter().filter(|o| o.kind == offers.kind && o.address == offers.address).any(|o| o.models().iter().any(|(_, m)| m.model == model));
                let models: Vec<_> = found.into_iter().filter(|o| offers.to.is_none() || !has(&o.model)).map(|o| (o, false)).collect();
                offers.models = models;
                self.own.said = offers.models.is_empty().then(|| l.t("models.none_there"));
                self.own.offers = Some(offers).filter(|o| !o.models.is_empty());
                self.own.find.update(cx, |f, cx| f.set("", cx));
            }
            Err(e) => {
                let reason = if e.problem == Problem::NotAllowed { l.t("models.key_refused").to_string() } else { e.detail };
                self.own.said = Some(l.with("models.no_list", "reason", &reason));
            }
        }
        cx.notify();
    }

    /// Adds the ticked ones, all of them or none.
    pub(super) fn add_offered(&mut self, cx: &mut Context<Self>) {
        let l = self.language();
        let Some(offers) = &self.own.offers else { return };
        let window = self.own.window.read(cx).text().to_owned();
        // The typed size counts for those of which the server does not say it.
        let wrong = |wrong: Wrong| l.t(&format!("models.wrong.{}", wrong.word().replace('-', "_")));
        let mut models = Vec::new();
        for (o, _) in offers.models.iter().filter(|(_, ticked)| *ticked) {
            let window = o.window.map_or_else(|| window.clone(), |w| w.to_string());
            match Source::new("own", offers.kind, &offers.address, &o.model, &window, false) {
                Ok(s) => models.push(More { model: s.model, name: String::new(), window: s.window }),
                Err(e) => {
                    self.own.said = Some(wrong(e));
                    return cx.notify();
                }
            }
        }
        if models.is_empty() {
            self.own.said = Some(l.t("models.tick_one"));
            return cx.notify();
        }
        let (count, key) = (models.len(), offers.key.clone());
        let at = offers.to.as_ref().and_then(|id| self.settings.own.iter().position(|o| o.id == *id));
        let added = match at {
            Some(at) => models.into_iter().try_fold(self.settings.own[at].clone(), |s, m| s.with(m)).is_some_and(|new| self.change_own(at, new, key)),
            None => {
                let first = models.remove(0);
                let made = keys::new_model_id().map(|id| Source { id, kind: offers.kind, address: offers.address.clone(), model: first.model, name: first.name, window: first.window, key: key.is_some(), first_gone: false, more: models });
                let kept = made.and_then(|source| match (&key, self.data_folder()) {
                    (None, _) => Ok(source),
                    (Some(key), Some(folder)) => keys::keep_model_key(&self.ledger, &folder, &source, key).map(|()| source),
                    _ => Err(l.t("models.key_gone").to_string()),
                });
                match kept {
                    Ok(source) => {
                        let id = source.id.clone();
                        self.own_added(source, key, cx);
                        self.settings.own.iter().any(|o| o.id == id)
                    }
                    Err(reason) => {
                        self.own.said = Some(l.with("models.no_store", "reason", &reason));
                        false
                    }
                }
            }
        };
        if added {
            self.own.offers = None;
            self.own.key.update(cx, |f, cx| f.set("", cx));
            self.own.said = Some(l.with("models.added_many", "count", &count.to_string()));
        }
        cx.notify();
    }

    /// A connection with other models than before. False, and nothing is changed, when it cannot be saved.
    fn change_own(&mut self, at: usize, new: Source, key: Option<Secret>) -> bool {
        let old = std::mem::replace(&mut self.settings.own[at], new.clone());
        if !self.save_settings() {
            self.settings.own[at] = old;
            return false;
        }
        self.providers.replace(Web::new(new, key));
        true
    }

    /// Removes one model. The last one takes its connection and the key with it.
    pub(super) fn remove_own_model(&mut self, id: &str, model: &str, cx: &mut Context<Self>) {
        let Some(at) = self.settings.own.iter().position(|s| s.id == id) else { return };
        let Some(new) = self.settings.own[at].without(model) else { return self.remove_own(id, cx) };
        let key = if new.key { self.data_folder().and_then(|folder| keys::model_key(&self.ledger, &folder, &new)) } else { None };
        let chosen = self.settings.model.clone();
        if chosen == Some(ModelRef::new(id, model)) {
            self.settings.model = None;
        }
        if !self.change_own(at, new, key) {
            self.settings.model = chosen;
        }
        self.own.said = None;
        cx.notify();
    }

    /// Fills the form with a connection's address and asks for its list.
    fn more_of_own(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(source) = self.settings.own.iter().find(|s| s.id == id).cloned() else { return };
        let exact = PRESETS.iter().position(|p| p.kind == source.kind && p.address == source.address);
        let Some(preset) = exact.or_else(|| PRESETS.iter().position(|p| p.kind == source.kind)) else { return };
        self.own.choose(preset, cx);
        self.own.address.update(cx, |f, cx| f.set(&source.address, cx));
        self.own.key.update(cx, |f, cx| f.set("", cx));
        self.look_for_own(cx);
    }

    fn toggle_all_offered(&mut self, cx: &mut Context<Self>) {
        let wanted = self.own.find.read(cx).text().trim().to_lowercase();
        if let Some(offers) = self.own.offers.as_mut() {
            offers.toggle_all(&wanted);
        }
        cx.notify();
    }

    /// The list of an address, with a box to tick before each model.
    fn offers(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Div> {
        let offers = self.own.offers.as_ref()?;
        let wanted = self.own.find.read(cx).text().trim().to_lowercase();
        let (normal, non_chat) = offers.matching(&wanted);
        let hidden = normal.len().saturating_sub(MOST_DRAWN) + non_chat.len().saturating_sub(MOST_DRAWN);
        let offer_row = |n: usize| {
            let (o, ticked) = &offers.models[n];
            row(("own-offer", n), o.model.clone().into(), false, c)
                .role(Role::CheckBox)
                .aria_toggled(gpui::Toggled::from(*ticked))
                .flex()
                .gap_2()
                .child(div().flex_none().w(px(16.)).child(if *ticked { "\u{2713}" } else { "\u{25A1}" }))
                .child(div().flex_1().min_w_0().truncate().child(o.model.clone()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some((_, ticked)) = this.own.offers.as_mut().and_then(|o| o.models.get_mut(n)) {
                        *ticked ^= true;
                    }
                    cx.notify();
                }))
        };
        let select_all = (!normal.is_empty()).then(|| {
            let state = offers.all_state(&normal);
            let normal_count = normal.len().to_string();
            let excluded_count = non_chat.len().to_string();
            let label: SharedString = match (wanted.is_empty(), non_chat.is_empty()) {
                (true, true) => l.with("models.select_all", "count", &normal_count),
                (true, false) => l.t("models.select_all_without").replace("{count}", &normal_count).replace("{excluded}", &excluded_count).into(),
                (false, true) => l.with("models.select_all_found", "count", &normal_count),
                (false, false) => l.t("models.select_all_found_without").replace("{count}", &normal_count).replace("{excluded}", &excluded_count).into(),
            };
            row("own-offer-all", label.clone(), false, c)
                .role(Role::CheckBox)
                .aria_toggled(state.toggled())
                .flex()
                .gap_2()
                .child(div().flex_none().w(px(16.)).child(state.mark()))
                .child(div().flex_1().min_w_0().child(label))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_all_offered(cx)))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "space" && !event.keystroke.modifiers.modified() {
                        this.toggle_all_offered(cx);
                        cx.stop_propagation();
                    }
                }))
        });
        let normal_lines = normal.iter().copied().take(MOST_DRAWN).map(offer_row);
        let non_chat_lines = non_chat.iter().copied().take(MOST_DRAWN).map(offer_row);
        let count = offers.models.iter().filter(|(_, ticked)| *ticked).count();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(text!(l.t("models.tick")))
                .child(self.own.find.clone())
                .children(select_all)
                .child(
                    div()
                        .id("own-offers")
                        .max_h(px(260.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(normal_lines)
                        .when(!non_chat.is_empty(), |d| {
                            d.child(div().pt_2().text_size(px(13.)).text_color(c.subtle).child(text!(l.t("models.not_for_chat"))))
                                .children(non_chat_lines)
                        }),
                )
                .when(hidden > 0, |d| d.child(div().text_size(px(13.)).text_color(c.subtle).child(text!(l.with("models.hidden", "count", &hidden.to_string())))))
                .child(div().flex().child(button("own-add-offered", l.with("models.add_ticked", "count", &count.to_string()), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.add_offered(cx))))),
        )
    }

    pub(super) fn remove_own(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self.settings.own.iter().position(|s| s.id == id) else { return };
        let source = self.settings.own.remove(at);
        self.providers.remove(id);
        if self.settings.model.as_ref().is_some_and(|m| m.provider == id) {
            self.settings.model = None;
        }
        self.save_settings();
        self.own.said = None;
        if let (true, Some(folder)) = (source.key, self.data_folder())
            && let Err(reason) = keys::forget_model_key(&folder, &source)
        {
            self.own.said = Some(self.language().with("models.key_left", "reason", &reason));
        }
        cx.notify();
    }

    pub(super) fn own_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |id: ElementId, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let there = self.settings.own.iter().enumerate().map(|(at, source)| {
            let id = source.id.clone();
            let models = source.models().into_iter().enumerate().map(|(n, (model, alone))| {
                let id = source.id.clone();
                let remove = l.with("models.remove", "model", &alone.title());
                let place = if alone.is_here() { l.t("models.here").to_string() } else { alone.host() };
                let speed_badge = alone
                    .is_here()
                    .then(|| self.model_speeds.get(&alone.id).copied())
                    .flatten()
                    .and_then(|rate| (rate.is_finite() && rate > 0.0).then(|| format!("{rate:.1}")))
                    .map(|rate| {
                        let label = l.with("models.local_speed", "rate", &rate);
                        div()
                            .id(SharedString::from(format!("own-speed-{at}-{n}")))
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c.added)
                            .bg(c.added_bg)
                            .text_size(px(12.))
                            .text_color(c.added)
                            .child(text!(label))
                    });
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(div().truncate().child(alone.title())).child(small(SharedString::from(format!("own-place-{at}-{n}")).into(), format!("{} · {place}", alone.model).into())))
                    .children(speed_badge)
                    .child(button(SharedString::from(format!("own-remove-{at}-{n}")), l.t("models.remove.short"), c).aria_label(remove).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.remove_own_model(&id, &model, cx))))
            });
            let more = button(("own-more", at), l.t("models.more"), c).aria_label(l.with("models.more_of", "place", &source.host())).border_color(c.border);
            div().flex().flex_col().gap_2().pb_2().children(models).child(div().flex().child(more.on_click(cx.listener(move |this, _, _, cx| this.more_of_own(&id, cx)))))
        });
        let fields = self.own.fields().into_iter().zip(WORDS).map(|(field, word)| {
            div().flex().flex_col().gap_1().child(div().text_size(px(13.)).child(l.t(&format!("models.field.{word}")))).child(field.clone())
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_6()
            .child(heading("models-title", l.t("models.title")))
            .child(small("models-about".into(), l.t("models.about")))
            .children(there)
            .child(
                div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(l.t("models.from"))).child(self.drop_down(Popup::Preset, PRESETS[self.own.preset].name.into(), cx)),
            )
            .children(fields)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button("own-look", l.t("models.look"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.look_for_own(cx))))
                    .child(button("own-add", l.t("models.add"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.add_own(cx)))),
            )
            .children(self.offers(l, c, cx))
            .children(self.own.said.clone().map(|said| div().id("own-said").role(Role::Status).aria_label(said.clone()).child(text!(said))))
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::Arc;

    use gpui::{TestAppContext, VisualTestContext};
    use ks_code_core::provider::Fake;

    use super::*;
    use crate::updates::tests::{Answers, KEY};

    /// A server on this computer that says the same list each time.
    fn server(list: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut read = BufReader::new(stream);
                while read.read_line(&mut String::new()).is_ok_and(|n| n > 2) {}
                let _ = write!(read.get_mut(), "HTTP/1.1 200 x\r\nConnection: close\r\n\r\n{list}");
            }
        });
        address
    }

    fn open(cx: &mut TestAppContext, settings: Settings, path: PathBuf) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(crate::app::bind_keys);
        let mut trust = crate::updates::trust();
        trust.public_keys = vec![KEY.into()];
        let updater = Updater { net: Arc::new(Answers::default()), version: "0.0.0", platform: None, trust, folder: path.with_file_name("updates"), install: crate::updates::install, quit: |cx| cx.quit() };
        let providers = Providers::new(vec![Arc::new(Fake::instant())]);
        cx.add_window_view(|window, cx| Shell::new(Ledger::in_memory().unwrap(), providers, updater, settings, Some(path), Language::English, window, cx))
    }

    fn until(shell: &Entity<Shell>, cx: &mut VisualTestContext, done: impl Fn(&Shell) -> bool) {
        let end = std::time::Instant::now() + Duration::from_secs(30);
        while !shell.read_with(cx, |s, _| done(s)) {
            assert!(std::time::Instant::now() < end, "{:?}", shell.read_with(cx, |s, _| s.own.said.clone()));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn tick(s: &mut Shell, model: &str) {
        s.own.offers.as_mut().unwrap().models.iter_mut().find(|(o, _)| o.model == model).unwrap().1 = true;
    }

    #[gpui::test]
    fn models_are_ticked_from_the_list_of_an_address_and_share_its_connection(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-offers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        let (shell, cx) = open(cx, Settings::default(), path.clone());
        let address = server(r#"{"data":[{"id":"one"},{"id":"two","context_length":64000},{"id":"three"}]}"#);
        let key = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| keys::model_key(&s.ledger, &dir, &s.settings.own[0]).map(|k| k.reveal().to_owned()));
        shell.update(cx, |s, cx| {
            assert!(s.own.offers.is_none() && s.own.looking.is_none(), "nothing is asked before the click");
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.own.key.clone().update(cx, |f, cx| f.set("sk-4711", cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        shell.update(cx, |s, cx| {
            s.add_offered(cx);
            assert!(s.settings.own.is_empty() && s.own.said.clone().unwrap().contains("at least one"));
            tick(s, "one");
            tick(s, "two");
            s.add_offered(cx);
            assert_eq!(s.settings.own.len(), 1, "one connection");
            let sizes: Vec<_> = s.settings.own[0].models().into_iter().map(|(id, m)| (id, m.window)).collect();
            assert_eq!(sizes, [("model".to_owned(), 32_000), ("m:two".into(), 64_000)]);
            assert!(s.own.offers.is_none() && s.own.key.read(cx).text().is_empty());
        });
        assert_eq!(key(cx).as_deref(), Some("sk-4711"));
        // More of the same connection, with the key that is kept; what is there is not offered again.
        let id = shell.read_with(cx, |s, _| s.settings.own[0].id.clone());
        shell.update(cx, |s, cx| s.more_of_own(&id, cx));
        until(&shell, cx, |s| s.own.offers.is_some());
        shell.update(cx, |s, cx| {
            assert_eq!(s.own.offers.as_ref().unwrap().models.len(), 1);
            tick(s, "three");
            s.add_offered(cx);
            assert_eq!((s.settings.own.len(), s.settings.own[0].models().len()), (1, 3));
            // The first one goes and nothing else of it: the others, and the key, stay.
            s.settings.model = Some(ModelRef::new(&id, "model"));
            s.remove_own_model(&id, "model", cx);
            assert!(s.settings.model.is_none() && s.providers.find(&ModelRef::new(&id, "model")).is_none() && s.providers.find(&ModelRef::new(&id, "m:two")).is_some());
        });
        assert_eq!(key(cx).as_deref(), Some("sk-4711"));
        let kept = Settings::load(&path);
        assert!(kept.own.len() == 1 && kept.own[0].is_good() && kept.own[0].models().len() == 2);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("4711"));
        shell.update(cx, |s, cx| {
            s.remove_own_model(&id, "m:two", cx);
            s.remove_own_model(&id, "m:three", cx);
            assert!(s.settings.own.is_empty() && !s.providers.has(&id));
        });
        assert_eq!(std::fs::read_to_string(dir.join("model-keys.json")).unwrap(), "{}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn the_list_is_drawn_and_a_lost_key_is_said(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-offers-drawn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let address = server(r#"{"data":[{"id":"one"},{"id":"two"}]}"#);
        let own = vec![Source::new("own-1", Kind::OpenAi, &address, "old", "32000", true).unwrap()];
        let (shell, cx) = open(cx, Settings { own, ..Settings::default() }, dir.join("settings.toml"));
        shell.update(cx, |s, cx| s.more_of_own("own-1", cx));
        shell.update(cx, |s, cx| {
            assert!(s.own.looking.is_none() && s.own.said.clone().unwrap().contains("not there any more"), "it is not asked without its key");
            s.settings.own.clear();
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        cx.simulate_keystrokes("secondary-,");
        shell.update(cx, |s, cx| s.choose_section(Section::Models, cx));
        cx.run_until_parked();
        cx.simulate_accessibility_activation();
        let spoken = cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().unwrap()
        });
        assert!(spoken.contains("Add the chosen models (0)") && spoken.contains("CheckBox"), "{spoken}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn a11y_tree(cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().unwrap()
        })
    }

    fn server_with(list: String) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut read = BufReader::new(stream);
                while read.read_line(&mut String::new()).is_ok_and(|n| n > 2) {}
                let _ = write!(read.get_mut(), "HTTP/1.1 200 x\r\nConnection: close\r\n\r\n{list}");
            }
        });
        address
    }

    fn sixty_models_json() -> String {
        let items: Vec<String> = (0..60).map(|i| {
            let prefix = if i == 2 || i == 55 { "alpha" } else { "beta" };
            format!(r#"{{"id":"{prefix}-{i:02}"}}"#)
        }).collect();
        format!(r#"{{"data":[{}]}}"#, items.join(","))
    }

    #[gpui::test]
    fn select_all_adds_all_sixty_even_when_only_fifty_are_drawn(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-select-all-60-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        let address = server_with(sixty_models_json());
        let (shell, cx) = open(cx, Settings::default(), path.clone());
        // Key entered and no model name: "Add the model" queries the list like "Show the models there".
        shell.update(cx, |s, cx| {
            assert!(s.own.offers.is_none() && s.own.looking.is_none(), "nothing is asked before the click");
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.own.key.clone().update(cx, |f, cx| f.set("sk-60", cx));
            s.add_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        cx.simulate_keystrokes("secondary-,");
        shell.update(cx, |s, cx| s.choose_section(Section::Models, cx));
        let spoken = a11y_tree(cx);
        assert!(spoken.contains("Select all (60)") && spoken.contains("10 more"), "{spoken}");
        shell.update(cx, |s, cx| {
            s.toggle_all_offered(cx);
            assert_eq!(s.own.offers.as_ref().unwrap().models.iter().filter(|(_, t)| *t).count(), 60);
            s.add_offered(cx);
            assert_eq!(s.settings.own.len(), 1, "one connection entry");
            assert_eq!(s.settings.own[0].models().len(), 60, "all 60 added");
            assert_eq!(keys::model_key(&s.ledger, &dir, &s.settings.own[0]).unwrap().reveal(), "sk-60");
        });
        let kept = Settings::load(&path);
        assert_eq!(kept.own.len(), 1);
        assert_eq!(kept.own[0].models().len(), 60);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-60"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn select_all_found_toggles_only_matching_models_including_beyond_fifty(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-select-found-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        // 55 beta models + 6 alpha models sorted after index 50 when named z-alpha-*.
        let mut items: Vec<String> = (0..54).map(|i| format!(r#"{{"id":"b-{i:02}"}}"#)).collect();
        for i in 0..6 {
            items.push(format!(r#"{{"id":"z-alpha-{i:02}"}}"#));
        }
        let address = server_with(format!(r#"{{"data":[{}]}}"#, items.join(",")));
        let (shell, cx) = open(cx, Settings::default(), path.clone());
        shell.update(cx, |s, cx| {
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        cx.simulate_keystrokes("secondary-,");
        shell.update(cx, |s, cx| {
            s.choose_section(Section::Models, cx);
            // Pre-tick one non-matching model to verify search-scoped toggle leaves it alone.
            tick(s, "b-00");
            s.own.find.clone().update(cx, |f, cx| f.set("alpha", cx));
        });
        let spoken = a11y_tree(cx);
        assert!(spoken.contains("Select all found (6)"), "{spoken}");
        shell.update(cx, |s, cx| {
            s.toggle_all_offered(cx);
            let ticked: Vec<_> = s.own.offers.as_ref().unwrap().models.iter().filter(|(_, t)| *t).map(|(o, _)| o.model.as_str()).collect();
            assert_eq!(ticked, ["b-00", "z-alpha-00", "z-alpha-01", "z-alpha-02", "z-alpha-03", "z-alpha-04", "z-alpha-05"]);
            // Unticking all found leaves b-00 ticked.
            s.toggle_all_offered(cx);
            let ticked: Vec<_> = s.own.offers.as_ref().unwrap().models.iter().filter(|(_, t)| *t).map(|(o, _)| o.model.as_str()).collect();
            assert_eq!(ticked, ["b-00"]);
            // Re-tick all found and un-tick b-00, then save only the 6 found.
            s.toggle_all_offered(cx);
            s.own.offers.as_mut().unwrap().models.iter_mut().find(|(o, _)| o.model == "b-00").unwrap().1 = false;
            s.add_offered(cx);
            assert_eq!(s.settings.own.len(), 1);
            assert_eq!(s.settings.own[0].models().len(), 6);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn select_all_tristate_cycles_empty_partly_all_and_none(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-select-tristate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let address = server(r#"{"data":[{"id":"one"},{"id":"two"},{"id":"three"}]}"#);
        let (shell, cx) = open(cx, Settings::default(), dir.join("settings.toml"));
        shell.update(cx, |s, cx| {
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        let state = |cx: &mut VisualTestContext| shell.read_with(cx, |s, _| {
            let offers = s.own.offers.as_ref().unwrap();
            let (normal, _) = offers.matching("");
            offers.all_state(&normal)
        });
        assert_eq!(state(cx), AllState::Empty);
        // Partly -> All
        shell.update(cx, |s, _| tick(s, "two"));
        assert_eq!(state(cx), AllState::Partly);
        shell.update(cx, |s, cx| s.toggle_all_offered(cx));
        assert_eq!(state(cx), AllState::Ticked);
        // All -> None
        shell.update(cx, |s, cx| s.toggle_all_offered(cx));
        assert_eq!(state(cx), AllState::Empty);
        // Empty -> All
        shell.update(cx, |s, cx| s.toggle_all_offered(cx));
        assert_eq!(state(cx), AllState::Ticked);
        // Verify accessibility reports Mixed when partly ticked.
        cx.simulate_keystrokes("secondary-,");
        shell.update(cx, |s, cx| {
            s.own.offers.as_mut().unwrap().models[0].1 = false;
            s.choose_section(Section::Models, cx);
        });
        let spoken = a11y_tree(cx);
        assert!(spoken.contains("Select all (3)") && spoken.contains("Mixed"), "{spoken}");
        // Focus the search field, Tab to "Select all", and toggle it with Space (partly -> all, all -> none).
        let find = shell.read_with(cx, |s, _| s.own.find.clone());
        cx.update(|window, cx| window.focus(&find.focus_handle(cx), cx));
        cx.simulate_keystrokes("tab space");
        cx.run_until_parked();
        assert_eq!(state(cx), AllState::Ticked, "Space on partly-ticked Select all selects all");
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        assert_eq!(state(cx), AllState::Empty, "Space on ticked Select all clears all");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn non_chat_models_stay_out_of_select_all_and_can_be_ticked_alone(cx: &mut TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ks-code-select-nonchat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let address = server(r#"{"data":[{"id":"chat-a"},{"id":"chat-b"},{"id":"nvidia/nv-embedqa-e5-v5"},{"id":"meta/llama-guard-3-8b"}]}"#);
        let (shell, cx) = open(cx, Settings::default(), dir.join("settings.toml"));
        shell.update(cx, |s, cx| {
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.own.key.clone().update(cx, |f, cx| f.set("sk-nc", cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        cx.simulate_keystrokes("secondary-,");
        shell.update(cx, |s, cx| s.choose_section(Section::Models, cx));
        let spoken = a11y_tree(cx);
        assert!(spoken.contains("Select all (2; 2 probably not for chat left out)"), "{spoken}");
        let chat_pos = spoken.find("chat-b").unwrap();
        let heading_pos = spoken.find("Probably not for chat").unwrap();
        let embed_pos = spoken.find("nvidia/nv-embedqa-e5-v5").unwrap();
        assert!(chat_pos < heading_pos && heading_pos < embed_pos, "non-chat group must come last");
        shell.update(cx, |s, cx| {
            s.toggle_all_offered(cx);
            let ticked: Vec<_> = s.own.offers.as_ref().unwrap().models.iter().filter(|(_, t)| *t).map(|(o, _)| o.model.as_str()).collect();
            assert_eq!(ticked, ["chat-a", "chat-b"]);
            // Non-chat model can still be ticked individually, and Select all unticking leaves it ticked.
            tick(s, "nvidia/nv-embedqa-e5-v5");
            s.toggle_all_offered(cx);
            let ticked: Vec<_> = s.own.offers.as_ref().unwrap().models.iter().filter(|(_, t)| *t).map(|(o, _)| o.model.as_str()).collect();
            assert_eq!(ticked, ["nvidia/nv-embedqa-e5-v5"]);
            s.add_offered(cx);
            assert_eq!(s.settings.own.len(), 1);
            assert_eq!(s.settings.own[0].models().len(), 1);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[gpui::test]
    fn select_all_saves_once_all_or_none_and_keeps_one_key(cx: &mut TestAppContext) {
        // Put a file where the settings directory should be so saving fails after key storage would be attempted.
        let blocker = std::env::temp_dir().join(format!("ks-code-select-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&blocker);
        let _ = std::fs::remove_file(&blocker);
        std::fs::write(&blocker, "").unwrap();
        let address = server(r#"{"data":[{"id":"one"},{"id":"two"}]}"#);
        let (shell, cx) = open(cx, Settings::default(), blocker.join("settings.toml"));
        shell.update(cx, |s, cx| {
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.own.key.clone().update(cx, |f, cx| f.set("sk-fail", cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        shell.update(cx, |s, cx| {
            s.toggle_all_offered(cx);
            s.add_offered(cx);
            assert!(s.settings.own.is_empty(), "all or none: nothing added when saving fails");
            assert!(s.own.offers.is_some(), "selection stays open after failed save");
        });
        std::fs::remove_file(&blocker).unwrap();

        // Now verify saving succeeds once with one key for an existing connection receiving more models via Select all.
        let dir = std::env::temp_dir().join(format!("ks-code-select-more-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.toml");
        let address = server(r#"{"data":[{"id":"one"},{"id":"two"},{"id":"three"},{"id":"four"}]}"#);
        let (shell, cx) = open(cx, Settings::default(), path.clone());
        shell.update(cx, |s, cx| {
            s.own.address.clone().update(cx, |f, cx| f.set(&address, cx));
            s.own.key.clone().update(cx, |f, cx| f.set("sk-one-key", cx));
            s.look_for_own(cx);
        });
        until(&shell, cx, |s| s.own.offers.is_some());
        shell.update(cx, |s, cx| {
            tick(s, "one");
            s.add_offered(cx);
            assert_eq!((s.settings.own.len(), s.settings.own[0].models().len()), (1, 1));
        });
        let id = shell.read_with(cx, |s, _| s.settings.own[0].id.clone());
        shell.update(cx, |s, cx| s.more_of_own(&id, cx));
        until(&shell, cx, |s| s.own.offers.is_some());
        shell.update(cx, |s, cx| {
            assert_eq!(s.own.offers.as_ref().unwrap().models.len(), 3, "existing model is not offered again");
            s.toggle_all_offered(cx);
            s.add_offered(cx);
            assert_eq!(s.settings.own.len(), 1, "still one connection");
            assert_eq!(s.settings.own[0].models().len(), 4, "all four models under the same connection");
            assert_eq!(keys::model_key(&s.ledger, &dir, &s.settings.own[0]).unwrap().reveal(), "sk-one-key");
        });
        assert_eq!(Settings::load(&path).own.len(), 1);
        assert_eq!(Settings::load(&path).own[0].models().len(), 4);
        let keys_json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("model-keys.json")).unwrap()).unwrap();
        assert_eq!(keys_json.as_object().unwrap().len(), 1, "one key kept");
        assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-one-key"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn select_all_texts_exist_in_english_and_hindi() {
        for l in [Language::English, Language::Hindi] {
            for key in ["models.select_all", "models.select_all_found"] {
                let text = l.with(key, "count", "6");
                assert!(text.contains('6') && !text.contains('{') && !text.contains(key), "{l:?} {key}: {text}");
            }
            for key in ["models.select_all_without", "models.select_all_found_without"] {
                let text = l.t(key).replace("{count}", "6").replace("{excluded}", "2");
                assert!(text.contains('6') && text.contains('2') && !text.contains('{') && !text.contains(key), "{l:?} {key}: {text}");
            }
            let heading = l.t("models.not_for_chat");
            assert!(!heading.is_empty() && !heading.contains("models.not_for_chat"), "{l:?}: {heading}");
        }
        assert!(Language::English.with("models.select_all", "count", "27").contains("Select all (27)"));
        assert!(Language::English.with("models.select_all_found", "count", "6").contains("Select all found (6)"));
        assert_eq!(Language::English.t("models.not_for_chat").as_ref(), "Probably not for chat");
    }
}
