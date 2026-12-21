//! The page of dictation: its card, with language, speech model and the person's own words. What dictation adds
//! later to its page (a test of the microphone, a first card, taking words along) comes in beside this, in its own
//! module, and is called from `dictation_layout`.

use super::*;
use crate::extensions::{Kind, State};

impl Shell {
    pub(in crate::shell) fn dictation_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        self.program_page(Kind::Voice, l, c, cx)
    }

    /// Language, speech model and own words, once it is installed.
    pub(in crate::shell) fn voice_choices(&self, body: Div, state: &State, free: bool, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        let small = |id: &'static str, said: SharedString| div().text_size(px(13.)).text_color(c.subtle).child(text!(id = id, said));
        let line = |key: &'static str, control: Div| div().flex().items_center().justify_between().gap_4().child(div().flex_1().min_w_0().child(text!(id = key, l.t(key)))).child(control);
        let voice = self.settings.voice;
        let ready = state.models.contains(&voice.model);
        body.child(line("extensions.voice.language", self.drop_down(Popup::VoiceLanguage, voice_language(l, voice.language), cx)))
            .child(line("extensions.voice.model", self.drop_down(Popup::VoiceModel, voice_model(l, voice.model), cx)))
            .child(small("voice-model-state", l.t(if ready { "extensions.voice.ready" } else { "extensions.voice.from" })))
            .when(free && !ready, |d| d.child(div().flex().child(card_button("voice-fetch", l.t("extensions.voice.fetch"), c).on_click(cx.listener(|this, _, _, cx| this.fetch_voice_model(cx))))))
            .when(voice.is_on() && ready, |d| d.child(small("voice-how", l.t("extensions.voice.how"))))
            .child(self.own_words(l, c, cx))
    }
}
