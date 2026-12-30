//! What can happen in the ledger. Events are facts: once written they are never changed, and
//! everything the app shows is worked out from them (`views.rs`).

use serde::{Deserialize, Serialize};

use super::frame;

/// The place of an event in the ledger. Given by SQLite, only ever grows, never used twice: this,
/// and not a clock, is the order of everything.
pub type Seq = i64;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id!(/// A project: a folder the threads belong to.
    ProjectId);
id!(/// A thread: one conversation, or one branch of it.
    ThreadId);
id!(/// One message of a person or a model.
    MessageId);
id!(/// One call of a tool by a model.
    CallId);
id!(/// One note about a project.
    NoteId);
id!(/// One turn: from a question until the model is done.
    TurnId);

/// A model, by the ids of its provider description.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub model: String,
}

impl ModelRef {
    pub fn new(provider: &str, model: &str) -> Self {
        ModelRef {
            provider: provider.into(),
            model: model.into(),
        }
    }
}

/// Defines an enum that is stored as a word, the same word in the events and in the views.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$vdoc:meta])* $variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name {
            $($(#[$vdoc])* #[serde(rename = $word)] $variant),+
        }

        impl $name {
            pub fn word(self) -> &'static str {
                match self { $($name::$variant => $word),+ }
            }

            pub fn from_word(word: &str) -> Option<Self> {
                match word { $($word => Some($name::$variant),)+ _ => None }
            }
        }
    };
}

words!(/// Who wrote a message.
    Role {
        User = "user",
        Assistant = "assistant",
    });
words!(/// How a tool call ended.
    ToolStatus {
        Done = "done",
        Failed = "failed",
        /// The app did not run it.
        NotRun = "not-run",
        /// The person did not allow it.
        Denied = "denied",
    });
words!(/// How a turn ended.
    TurnOutcome {
        Done = "done",
        Failed = "failed",
        /// The person stopped it.
        Cancelled = "cancelled",
        /// The app closed or crashed before the end.
        Interrupted = "interrupted",
    });

words!(/// What a person wants from a turn (`specs/modes.md`).
    #[derive(Default)]
    Mode {
        /// An answer or a small change at once.
        #[default]
        Quick = "quick",
        /// A plan to approve; nothing is changed.
        Plan = "plan",
        /// A spec to lock: what must be true, and how that is checked. Nothing is changed.
        Spec = "spec",
        /// The work of the locked spec, of the approved plan, or of the question.
        Build = "build",
        /// Another model looks at the work; nothing is changed.
        Review = "review",
    });

impl Mode {
    /// Whether a model may ask to change files and run commands. It asks each time.
    pub fn may_change(self) -> bool {
        matches!(self, Mode::Quick | Mode::Build)
    }

    fn is_quick(&self) -> bool {
        *self == Mode::Quick
    }
}

/// The version of the payload format written today (column `version` of `events`). A change that old
/// code cannot read gets a new number and a branch in [`Event::decode`].
///
/// 1: TOML, up to Karya Code 1.8.0. 2: [`frame`], compressed.
pub const EVENT_VERSION: i64 = 2;

/// One fact. The arguments of a tool stay the text the model wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Event {
    ProjectAdded {
        project: ProjectId,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
    },
    ProjectRenamed {
        project: ProjectId,
        name: String,
    },
    ThreadStarted {
        thread: ThreadId,
        project: ProjectId,
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelRef>,
    },
    /// A new thread that shares everything of `from` up to and including the event `at`.
    ThreadBranched {
        thread: ThreadId,
        from: ThreadId,
        at: Seq,
        title: String,
    },
    ThreadRenamed {
        thread: ThreadId,
        title: String,
    },
    ThreadArchived {
        thread: ThreadId,
        archived: bool,
    },
    /// The person knows that this project's work goes to this provider.
    ProviderAgreed {
        project: ProjectId,
        provider: String,
    },
    /// Other chats of the project may know nothing of a private one.
    ThreadPrivate {
        thread: ThreadId,
        private: bool,
    },
    /// Noted in `thread` for its project.
    NoteAdded {
        note: NoteId,
        thread: ThreadId,
        text: String,
    },
    NoteRemoved {
        note: NoteId,
    },
    ModelSwitched {
        thread: ThreadId,
        model: ModelRef,
    },
    MessageAdded {
        thread: ThreadId,
        message: MessageId,
        role: Role,
        text: String,
        /// The model that wrote it; none for a person.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelRef>,
    },
    ToolCalled {
        thread: ThreadId,
        call: CallId,
        name: String,
        /// The arguments as the model gave them (JSON text).
        input: String,
    },
    ToolFinished {
        thread: ThreadId,
        call: CallId,
        status: ToolStatus,
        output: String,
    },
    TurnStarted {
        thread: ThreadId,
        turn: TurnId,
        model: ModelRef,
        #[serde(default, skip_serializing_if = "Mode::is_quick")]
        mode: Mode,
    },
    /// The person approved a plan or locked a spec. The text is kept as it was then.
    SpecFrozen {
        thread: ThreadId,
        text: String,
        /// The file it was written to as well, seen from the project's folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    TurnEnded {
        thread: ThreadId,
        turn: TurnId,
        outcome: TurnOutcome,
        /// A short technical reason of a failure, never a secret.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
}

impl Event {
    /// The thread it belongs to. None for what is said of a project, and for a note that is taken away: that one
    /// names only the note.
    pub(crate) fn thread(&self) -> Option<&ThreadId> {
        match self {
            Event::ProjectAdded { .. } | Event::ProjectRenamed { .. } | Event::ProviderAgreed { .. } | Event::NoteRemoved { .. } => None,
            Event::ThreadStarted { thread, .. }
            | Event::ThreadBranched { thread, .. }
            | Event::ThreadRenamed { thread, .. }
            | Event::ThreadArchived { thread, .. }
            | Event::ThreadPrivate { thread, .. }
            | Event::NoteAdded { thread, .. }
            | Event::ModelSwitched { thread, .. }
            | Event::MessageAdded { thread, .. }
            | Event::ToolCalled { thread, .. }
            | Event::ToolFinished { thread, .. }
            | Event::TurnStarted { thread, .. }
            | Event::SpecFrozen { thread, .. }
            | Event::TurnEnded { thread, .. } => Some(thread),
        }
    }

    pub(super) fn to_toml(&self) -> Result<String, String> {
        toml::to_string(self).map_err(|e| e.to_string())
    }

    pub(super) fn from_toml(text: &str) -> Result<Event, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The event as it is written today, in [`EVENT_VERSION`].
    #[cfg(test)]
    pub(super) fn encode(&self) -> Result<Vec<u8>, String> {
        self.encode_for(EVENT_VERSION)
    }

    /// The event encoded for a specific `version` (1 = TOML for 1.8.0 rollback safety, 2 = framed/compressed).
    pub(super) fn encode_for(&self, version: i64) -> Result<Vec<u8>, String> {
        match version {
            1 => self.to_toml().map(String::into_bytes),
            2 => frame::write(self),
            v => Err(format!("event version {v} is not known")),
        }
    }

    /// Reads an event of any version this code knows.
    pub(super) fn decode(version: i64, payload: &[u8]) -> Result<Event, String> {
        Self::read(version, payload, true)
    }

    /// What the views need of an event: what a tool was given and what it answered may be left empty.
    pub(super) fn decode_head(version: i64, payload: &[u8]) -> Result<Event, String> {
        Self::read(version, payload, false)
    }

    fn read(version: i64, payload: &[u8], bodies: bool) -> Result<Event, String> {
        match version {
            1 => Self::from_toml(std::str::from_utf8(payload).map_err(|_| "it is no text")?),
            2 => frame::read(payload, bodies),
            v => Err(format!("event version {v} is not known")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind of event, for this and for the ledger's tests.
    fn all_kinds(text: &str) -> Vec<Event> {
        let (project, thread) = (ProjectId("p".into()), ThreadId("t".into()));
        let model = ModelRef::new("a", "m");
        vec![
            Event::ProjectAdded { project: project.clone(), name: text.into(), folder: None },
            Event::ProjectAdded { project: project.clone(), name: text.into(), folder: Some(text.into()) },
            Event::ProjectRenamed { project: project.clone(), name: text.into() },
            Event::ThreadStarted { thread: thread.clone(), project, title: text.into(), model: Some(model.clone()) },
            Event::ThreadBranched { thread: ThreadId("b".into()), from: thread.clone(), at: i64::MAX, title: text.into() },
            Event::ThreadRenamed { thread: thread.clone(), title: text.into() },
            Event::ThreadArchived { thread: thread.clone(), archived: true },
            Event::ThreadPrivate { thread: thread.clone(), private: true },
            Event::ProviderAgreed { project: ProjectId("p".into()), provider: text.into() },
            Event::NoteAdded { note: NoteId("n".into()), thread: thread.clone(), text: text.into() },
            Event::NoteRemoved { note: NoteId("n".into()) },
            Event::ModelSwitched { thread: thread.clone(), model: model.clone() },
            Event::MessageAdded { thread: thread.clone(), message: MessageId("x".into()), role: Role::Assistant, text: text.into(), model: Some(model.clone()) },
            Event::ToolCalled { thread: thread.clone(), call: CallId("c".into()), name: text.into(), input: text.into() },
            Event::ToolFinished { thread: thread.clone(), call: CallId("c".into()), status: ToolStatus::NotRun, output: text.into() },
            Event::TurnStarted { thread: thread.clone(), turn: TurnId("r".into()), model: model.clone(), mode: Mode::Quick },
            Event::TurnStarted { thread: thread.clone(), turn: TurnId("r".into()), model, mode: Mode::Plan },
            Event::SpecFrozen { thread: thread.clone(), text: text.into(), path: None },
            Event::SpecFrozen { thread: thread.clone(), text: text.into(), path: Some("specs/a.md".into()) },
            Event::TurnEnded { thread, turn: TurnId("r".into()), outcome: TurnOutcome::Interrupted, detail: text.into() },
        ]
    }

    #[test]
    fn every_event_reads_back_exactly_whatever_the_text() {
        let every_control: String = (0u8..=0x20).chain([0x7f]).map(char::from).collect();
        for text in [
            "",
            "plain",
            "क्षत्रिय — फ़ाइल\nsecond line\n",
            "\n\nstarts with line ends",
            "windows\r\nline\rends\r\n",
            "\"\"\" ''' \\ \\n \\u0041 = [table] # not a comment",
            "{\"path\": \"C:\\\\a b\", \"n\": 1}",
            "emoji 👩‍👩‍👧 and \u{2028} \u{85} \u{feff} \u{10ffff}",
            &every_control,
        ] {
            for event in all_kinds(text) {
                assert_eq!(Event::decode(EVENT_VERSION, &event.encode().unwrap()).as_ref(), Ok(&event));
                let first = event.to_toml().unwrap();
                assert_eq!(Event::decode(1, first.as_bytes()).as_ref(), Ok(&event), "{first}");
            }
        }
    }

    #[test]
    fn an_unknown_version_event_or_field_is_an_error_not_a_guess() {
        assert!(Event::decode(3, b"event = \"thread-archived\"").is_err());
        assert!(Event::decode(1, b"event = \"future\"\nthread = \"t\"").is_err());
        assert!(Event::decode(1, b"event = \"thread-renamed\"\nthread = \"t\"\ntitle = \"a\"\nmood = \"b\"").is_err());
    }
}
