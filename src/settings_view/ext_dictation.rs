//! The page of dictation: its card, whose part below the name, size and switch (language, speech model, the first
//! card, the tone, own words and taking them along) is `dictation_settings` in `voice_settings.rs`.

use super::*;
use crate::extensions::Kind;

impl Shell {
    pub(in crate::shell) fn dictation_layout(&self, l: Language, c: Colors, cx: &Context<Self>) -> Div {
        self.program_page(Kind::Voice, l, c, cx)
    }
}
