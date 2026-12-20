//! Every text of the app, in English and Hindi, and which of the two a person gets. The texts and the choice are
//! in `ks-code-cli`, which has no window; here they are given to the window as `SharedString`.

use std::borrow::Cow;

use gpui::SharedString;
use ks_code_core::provider::AskKind;

pub use ks_code_cli::strings::{Language, LanguageChoice};

fn shared(text: Cow<'static, str>) -> SharedString {
    match text {
        Cow::Borrowed(text) => SharedString::new_static(text),
        Cow::Owned(text) => text.into(),
    }
}

/// The texts as the window takes them. Bring this into scope where a text is asked for.
pub trait Texts {
    /// The text of a key. A key without a text is a mistake a test finds; the key itself is shown then.
    fn t(self, key: &str) -> SharedString;
    /// The same with one `{name}` filled in.
    fn with(self, key: &str, name: &str, value: &str) -> SharedString;
    /// Why there is no whole answer.
    fn failure(self, detail: &str) -> SharedString;
    /// What the person is asked to decide.
    fn question(self, kind: AskKind) -> SharedString;
}

impl Texts for Language {
    fn t(self, key: &str) -> SharedString {
        shared(self.text(key))
    }

    fn with(self, key: &str, name: &str, value: &str) -> SharedString {
        shared(self.text_with(key, name, value))
    }

    fn failure(self, detail: &str) -> SharedString {
        shared(self.failure_text(detail))
    }

    fn question(self, kind: AskKind) -> SharedString {
        shared(self.question_text(kind))
    }
}
