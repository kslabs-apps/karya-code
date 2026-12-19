//! The section of the settings in which a person adds models of their own (`specs/providers.md`).

use ks_code_core::provider::{PRESETS, Secret, Source, Web};

use super::*;
use crate::keys;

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
    /// The key store is at work.
    work: Option<Task<()>>,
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
            work: None,
        };
        form.choose(0, cx);
        form
    }

    pub fn fields(&self) -> [&Entity<Field>; 5] {
        [&self.address, &self.model, &self.name, &self.window, &self.key]
    }

    /// Fills in what the app knows of a place. The person may change it.
    pub fn choose(&mut self, preset: usize, cx: &mut Context<Shell>) {
        self.preset = preset;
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
    }
}

impl Shell {
    pub(super) fn add_own(&mut self, cx: &mut Context<Self>) {
        if self.own.work.is_some() {
            return;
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
        if key.is_none() && same.is_none() {
            return self.own_added(source, None, cx);
        }
        let gone = l.t("models.key_gone").to_string();
        self.own.said = None;
        self.own.work = Some(cx.spawn(async move |this, cx| {
            let key = match (key, same) {
                (None, Some(same)) => keys::model_key(&same, cx).await,
                (key, _) => key,
            };
            let kept = match &key {
                Some(key) => keys::keep_model_key(&source, key, cx).await,
                None => Err(gone),
            };
            let _ = this.update(cx, |this, cx| {
                this.own.work = None;
                match kept {
                    Ok(()) => this.own_added(source, key, cx),
                    Err(reason) => {
                        this.own.said = Some(this.language().with("models.no_store", "reason", &reason));
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn own_added(&mut self, source: Source, key: Option<Secret>, cx: &mut Context<Self>) {
        self.settings.own.push(source.clone());
        if !self.save_settings() {
            // It would be gone after a restart, and its key would stay: it was not added.
            self.settings.own.pop();
            if source.key {
                cx.spawn(async move |_, cx| keys::forget_model_key(&source, cx).await).detach();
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

    pub(super) fn remove_own(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self.settings.own.iter().position(|s| s.id == id) else { return };
        let source = self.settings.own.remove(at);
        self.providers.remove(id);
        if self.settings.model.as_ref().is_some_and(|m| m.provider == id) {
            self.settings.model = None;
        }
        self.save_settings();
        self.own.said = None;
        if source.key {
            cx.spawn(async move |this, cx| {
                if let Err(reason) = keys::forget_model_key(&source, cx).await {
                    let _ = this.update(cx, |this, cx| {
                        this.own.said = Some(this.language().with("models.key_left", "reason", &reason));
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn own_section(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(said));
        let there = self.settings.own.iter().enumerate().map(|(n, source)| {
            let id = source.id.clone();
            let remove = l.with("models.remove", "model", &source.title());
            let place = if source.is_here() { l.t("models.here").to_string() } else { source.host() };
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(div().flex_1().min_w_0().child(div().truncate().child(source.title())).child(small(format!("{} · {place}", source.model).into())))
                .child(button(("own-remove", n), l.t("models.remove.short"), c).aria_label(remove).border_color(c.border).on_click(cx.listener(move |this, _, _, cx| this.remove_own(&id, cx))))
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
            .child(div().flex().child(button("own-add", l.t("models.add"), c).border_color(c.border).on_click(cx.listener(|this, _, _, cx| this.add_own(cx)))))
            .children(self.own.said.clone().map(|said| div().id("own-said").role(Role::Status).aria_label(said.clone()).child(text!(said))))
    }
}
