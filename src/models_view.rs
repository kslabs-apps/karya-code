//! The section of the settings in which a person adds models of their own (`specs/providers.md`).

use ks_code_core::ledger::ModelRef;
use ks_code_core::provider::{Kind, More, Offered, PRESETS, Problem, ProviderError, Secret, Source, Web, Wrong, address, offered};

use super::*;
use crate::keys;

/// So many models of a list are drawn; the person finds the others by a part of their name.
const MOST_DRAWN: usize = 50;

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

    /// The list of an address, with a box to tick before each model.
    fn offers(&self, l: Language, c: Colors, cx: &Context<Self>) -> Option<Div> {
        let offers = self.own.offers.as_ref()?;
        let wanted = self.own.find.read(cx).text().trim().to_lowercase();
        let found: Vec<_> = offers.models.iter().enumerate().filter(|(_, (o, _))| o.model.to_lowercase().contains(&wanted)).collect();
        let hidden = found.len().saturating_sub(MOST_DRAWN);
        let lines = found.into_iter().take(MOST_DRAWN).map(|(n, (o, ticked))| {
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
        });
        let count = offers.models.iter().filter(|(_, ticked)| *ticked).count();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(text!(l.t("models.tick")))
                .child(self.own.find.clone())
                .child(div().id("own-offers").max_h(px(260.)).overflow_y_scroll().flex().flex_col().children(lines))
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
        let small = |said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(said));
        let there = self.settings.own.iter().enumerate().map(|(at, source)| {
            let id = source.id.clone();
            let models = source.models().into_iter().enumerate().map(|(n, (model, alone))| {
                let id = source.id.clone();
                let remove = l.with("models.remove", "model", &alone.title());
                let place = if alone.is_here() { l.t("models.here").to_string() } else { alone.host() };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(div().flex_1().min_w_0().child(div().truncate().child(alone.title())).child(small(format!("{} · {place}", alone.model).into())))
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
            .child(small(l.t("models.about")))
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
}
