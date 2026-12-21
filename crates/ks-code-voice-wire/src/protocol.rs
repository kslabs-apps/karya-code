//! What the app and the program say: one JSON object in each line.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// The most likely of English, Hindi and Sanskrit, never another one: Hindi is never written in Urdu's script.
    #[default]
    Auto,
    English,
    Hindi,
    Hinglish,
    Sanskrit,
    /// Whichever of the engine's 99 languages it hears, Urdu too. Chosen only by the person.
    Any,
}

impl Language {
    /// In the order of the list in Settings.
    pub const ALL: [Language; 6] = [Language::Auto, Language::English, Language::Hindi, Language::Hinglish, Language::Sanskrit, Language::Any];
}

/// From the app. A dictation has a number that the app counts up, so that what belongs to an earlier one is known.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// The two model files, which the app has checked.
    Load { model: PathBuf, detector: PathBuf },
    /// Listen. `words` are those to expect. With `chime` a soft tone is played when listening begins and ends; it is
    /// left out when false, which a program before 1.3.0 also takes.
    Start {
        id: u64,
        language: Language,
        words: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        chime: bool,
    },
    /// Stop listening and give the rest of the text.
    Stop { id: u64 },
    /// Stop listening and forget it, also while the engine works.
    Cancel { id: u64 },
}

/// From the program.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Report {
    Ready,
    /// The system asks the person whether it may listen; it listens only after a yes. An app that does not know
    /// this report passes over it.
    Asking { id: u64 },
    Listening { id: u64 },
    /// How loud it is, from 0 to 100 as ears hear it, about ten times a second.
    Level { id: u64, percent: u8 },
    /// What was said up to a pause.
    Text { id: u64, text: String },
    /// Nothing more comes of this dictation.
    Done { id: u64, why: Why },
    /// Without a number it belongs to no dictation.
    Problem { id: Option<u64>, what: Problem },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Stopped,
    Cancelled,
    /// Nothing was said for a while.
    Silence,
    /// It went on for as long as it may.
    Limit,
    /// A problem, which was told before.
    Failed,
}

/// The app has the words for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// A line that is no message.
    Message,
    /// A dictation is still going on.
    Busy,
    /// No model was loaded.
    NoModel,
    /// The model could not be loaded.
    Model,
    /// This processor has not what the engine needs (AVX2).
    Processor,
    /// The engine failed.
    Engine,
    /// There is no microphone, or it went away.
    NoMicrophone,
    /// The person or the system does not let it listen.
    NotAllowed,
}
