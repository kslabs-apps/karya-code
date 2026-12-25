//! Slash command parser and autocomplete menu items for the composer.
//!
//! Strictly distinguishes known `/` commands from absolute file paths (`/Users/foo/bar`,
//! `/etc/hosts`), bare `/`, `//comment`, and unknown `/words` — all of those return `None`
//! so they are sent as normal message text. All user-visible strings live in `lang/{en,hi}.json`.

use std::fmt;

/// Whether a slash command accepts arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgRule {
    /// Command takes no arguments (e.g. `/clear`, `/archive`, `/delete`).
    None,
    /// Command accepts optional free-form text (e.g. `/compact [what to keep]`, `/new`).
    Optional,
}

/// Availability of a slash command in the current release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandStatus {
    /// Available now (1.5.0).
    Available,
    /// Reserved menu slot planned for a later release.
    Planned,
}

/// Identifier of each slash command slot in autocomplete order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Clear,
    New,
    Compact,
    Archive,
    Delete,
    Problem,
    Journal,
    Swarm,
    Btw,
}

/// One entry in the composer `/` autocomplete menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuItem {
    pub kind: CommandKind,
    /// Command word without leading `/`.
    pub name: &'static str,
    /// Translation key for optional argument hint (e.g. `"slash.compact.hint"`).
    pub hint_key: Option<&'static str>,
    /// Translation key for the description shown beside the command.
    pub description_key: &'static str,
    pub args: ArgRule,
    pub status: CommandStatus,
}

/// Choice presented by `/new` (with **New session** selected by default).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewChoice {
    /// Bare `/new`: open choice menu with **New session** selected by default.
    Menu,
    /// `/new session`: start a fresh top-level session in the same project.
    Session,
    /// `/new child <title>`: start a child session branched from the parent thread.
    Child { title: String },
}

/// Structured option kind shown in the `/new` choice menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewOptionKind {
    Session,
    Child,
}

/// One option shown in the `/new` choice menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewOption {
    pub kind: NewOptionKind,
    pub label_key: &'static str,
    pub default_selected: bool,
}

/// Options shown by bare `/new` (**New session** selected by default).
pub const NEW_OPTIONS: &[NewOption] = &[
    NewOption {
        kind: NewOptionKind::Session,
        label_key: "slash.new.session",
        default_selected: true,
    },
    NewOption {
        kind: NewOptionKind::Child,
        label_key: "slash.new.child",
        default_selected: false,
    },
];

/// Autocomplete menu items in display order.
pub const MENU: &[MenuItem] = &[
    MenuItem {
        kind: CommandKind::Clear,
        name: "clear",
        hint_key: None,
        description_key: "slash.clear.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::New,
        name: "new",
        hint_key: None,
        description_key: "slash.new.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Compact,
        name: "compact",
        hint_key: Some("slash.compact.hint"),
        description_key: "slash.compact.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Archive,
        name: "archive",
        hint_key: None,
        description_key: "slash.archive.desc",
        args: ArgRule::None,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Delete,
        name: "delete",
        hint_key: None,
        description_key: "slash.delete.desc",
        args: ArgRule::None,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Problem,
        name: "problem",
        hint_key: None,
        description_key: "slash.problem.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Journal,
        name: "journal",
        hint_key: None,
        description_key: "slash.journal.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Swarm,
        name: "swarm",
        hint_key: None,
        description_key: "slash.swarm.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
    MenuItem {
        kind: CommandKind::Btw,
        name: "btw",
        hint_key: None,
        description_key: "slash.btw.desc",
        args: ArgRule::Optional,
        status: CommandStatus::Available,
    },
];

/// A parsed, validated slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    /// T3 Code-style clear: stays in the same conversation and writes an empty-summary cutoff.
    Clear,
    /// `/clear all`: opens the `"Clear all chats"` confirmation modal.
    ClearAll,
    /// Starts a new session or child session in the same project (old thread stays in the list).
    New(NewChoice),
    Compact { focus: Option<String> },
    Archive,
    Delete,
    Problem { note: Option<String> },
    Journal { sentence: Option<String> },
    Swarm { task: Option<String> },
    Btw { question: Option<String> },
}

/// Which required argument is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingField {
    Title,
}

impl MissingField {
    pub fn key(self) -> &'static str {
        match self {
            MissingField::Title => "slash.field.title",
        }
    }
}

/// Why a recognized slash command could not be run as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashError {
    /// Arguments were given to a command that takes none or did not match its syntax.
    UnexpectedArgs { command: &'static str, args: String },
    /// A required argument was omitted (e.g. `/new child` without a title).
    MissingArg { command: &'static str, missing: MissingField },
}

impl SlashError {
    /// Translation key in `lang/{en,hi}.json`.
    pub fn message_key(&self) -> &'static str {
        match self {
            SlashError::UnexpectedArgs { .. } => "slash.error.unexpected_args",
            SlashError::MissingArg { .. } => "slash.error.missing_arg",
        }
    }
}

impl fmt::Display for SlashError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SlashError::UnexpectedArgs { command, .. } => {
                write!(f, "slash.error.unexpected_args:/{command}")
            }
            SlashError::MissingArg { command, missing } => {
                write!(f, "slash.error.missing_arg:/{command}:{}", missing.key())
            }
        }
    }
}

impl std::error::Error for SlashError {}

/// Finds the menu item with the given command name (without leading `/`).
pub fn find(name: &str) -> Option<&'static MenuItem> {
    MENU.iter().find(|item| item.name == name)
}

/// Validates raw argument text against a command's [`ArgRule`].
pub fn validate_args(item: &MenuItem, args: &str) -> Result<Option<String>, SlashError> {
    let trimmed = args.trim();
    match (item.args, trimmed.is_empty()) {
        (_, true) => Ok(None),
        (ArgRule::None, false) => Err(SlashError::UnexpectedArgs {
            command: item.name,
            args: trimmed.to_owned(),
        }),
        (ArgRule::Optional, false) => Ok(Some(trimmed.to_owned())),
    }
}

fn parse_new(arg: Option<String>) -> Result<NewChoice, SlashError> {
    let Some(text) = arg else {
        return Ok(NewChoice::Menu);
    };
    if text == "session" {
        return Ok(NewChoice::Session);
    }
    if text == "child" {
        return Err(SlashError::MissingArg {
            command: "new child",
            missing: MissingField::Title,
        });
    }
    if let Some(rest) = text.strip_prefix("child").and_then(|s| s.strip_prefix(char::is_whitespace)) {
        let title = rest.trim();
        if title.is_empty() {
            return Err(SlashError::MissingArg {
                command: "new child",
                missing: MissingField::Title,
            });
        }
        return Ok(NewChoice::Child { title: title.to_owned() });
    }
    Err(SlashError::UnexpectedArgs { command: "new", args: text })
}

/// Parses user composer input as a `/` command.
///
/// Returns `None` when the text is NOT a recognized command and should be sent as normal text
/// — including empty input, `/`, `//comment`, absolute paths such as `/Users/foo/bar` or
/// `/etc/hosts`, paths with trailing text, and unknown `/words`.
pub fn parse(input: &str) -> Option<Result<SlashCommand, SlashError>> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix('/')?;
    if rest.is_empty() || rest.starts_with('/') || rest.starts_with(char::is_whitespace) {
        return None;
    }
    let (word, tail) = match rest.find(char::is_whitespace) {
        Some(at) => (&rest[..at], rest[at..].trim()),
        None => (rest, ""),
    };
    // Any additional slash means a file path or comment, never a command.
    if word.contains('/') || word.contains('\\') {
        return None;
    }
    let item = find(word)?;
    let arg = match validate_args(item, tail) {
        Ok(arg) => arg,
        Err(err) => return Some(Err(err)),
    };
    let command = match item.kind {
        CommandKind::Clear => match arg {
            None => SlashCommand::Clear,
            Some(s) if s == "all" => SlashCommand::ClearAll,
            Some(args) => return Some(Err(SlashError::UnexpectedArgs { command: item.name, args })),
        },
        CommandKind::New => return Some(parse_new(arg).map(SlashCommand::New)),
        CommandKind::Compact => SlashCommand::Compact { focus: arg },
        CommandKind::Archive => SlashCommand::Archive,
        CommandKind::Delete => SlashCommand::Delete,
        CommandKind::Problem => SlashCommand::Problem { note: arg },
        CommandKind::Journal => SlashCommand::Journal { sentence: arg },
        CommandKind::Swarm => SlashCommand::Swarm { task: arg },
        CommandKind::Btw => SlashCommand::Btw { question: arg },
    };
    Some(Ok(command))
}

/// Returns autocomplete menu items matching the current composer text.
///
/// Returns an empty list for normal text, file paths (`/Users/...`), comments (`//...`),
/// or once the user has moved past the command word into arguments.
pub fn autocomplete(input: &str) -> Vec<&'static MenuItem> {
    let trimmed = input.trim_start();
    let Some(rest) = trimmed.strip_prefix('/') else {
        return Vec::new();
    };
    if rest.starts_with('/')
        || rest.contains('/')
        || rest.contains('\\')
        || rest.contains(char::is_whitespace)
    {
        return Vec::new();
    }
    let prefix = rest.to_ascii_lowercase();
    MENU.iter()
        .filter(|item| item.name.starts_with(&prefix))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_available_commands_including_new_choices_and_planned_btw() {
        assert_eq!(parse("/clear"), Some(Ok(SlashCommand::Clear)));
        assert_eq!(parse("/clear all"), Some(Ok(SlashCommand::ClearAll)));
        assert_eq!(parse("/clear all"), Some(Ok(SlashCommand::ClearAll)));
        assert_eq!(parse("/new"), Some(Ok(SlashCommand::New(NewChoice::Menu))));
        assert_eq!(parse("/new session"), Some(Ok(SlashCommand::New(NewChoice::Session))));
        assert_eq!(
            parse("/new child Fix login tests"),
            Some(Ok(SlashCommand::New(NewChoice::Child {
                title: "Fix login tests".into()
            })))
        );
        assert_eq!(
            parse("/new\n  child   Refactor parser  "),
            Some(Ok(SlashCommand::New(NewChoice::Child {
                title: "Refactor parser".into()
            })))
        );
        assert_eq!(NEW_OPTIONS[0].kind, NewOptionKind::Session);
        assert_eq!(NEW_OPTIONS[0].label_key, "slash.new.session");
        assert!(NEW_OPTIONS[0].default_selected);
        assert_eq!(NEW_OPTIONS[1].kind, NewOptionKind::Child);
        assert_eq!(NEW_OPTIONS[1].label_key, "slash.new.child");
        assert!(!NEW_OPTIONS[1].default_selected);

        assert_eq!(parse("/compact"), Some(Ok(SlashCommand::Compact { focus: None })));
        assert_eq!(
            parse("/compact keep the migration decisions"),
            Some(Ok(SlashCommand::Compact {
                focus: Some("keep the migration decisions".into())
            }))
        );
        assert_eq!(parse("/archive"), Some(Ok(SlashCommand::Archive)));
        assert_eq!(parse("/delete"), Some(Ok(SlashCommand::Delete)));
        assert_eq!(parse("/problem"), Some(Ok(SlashCommand::Problem { note: None })));
        assert_eq!(
            parse("/problem login button clipped"),
            Some(Ok(SlashCommand::Problem {
                note: Some("login button clipped".into())
            }))
        );
        assert_eq!(parse("/journal"), Some(Ok(SlashCommand::Journal { sentence: None })));
        assert_eq!(
            parse("/journal Kiran Beam picture stops"),
            Some(Ok(SlashCommand::Journal {
                sentence: Some("Kiran Beam picture stops".into())
            }))
        );
        assert_eq!(parse("/swarm"), Some(Ok(SlashCommand::Swarm { task: None })));
        assert_eq!(
            parse("/swarm audit tests"),
            Some(Ok(SlashCommand::Swarm {
                task: Some("audit tests".into())
            }))
        );
        assert_eq!(parse("/btw"), Some(Ok(SlashCommand::Btw { question: None })));
        assert_eq!(
            parse("/btw quick question"),
            Some(Ok(SlashCommand::Btw {
                question: Some("quick question".into())
            }))
        );
    }

    #[test]
    fn file_paths_comments_and_normal_text_return_none() {
        for text in [
            "",
            "   ",
            "hello world",
            "check /etc/hosts",
            "run /clear now",
            "run /new now",
            "/",
            "//",
            "//comment",
            "// a comment",
            "/// doc comment",
            "/ foo",
            "/Users/foo/bar",
            "/Users/kumarsumit/project/src/main.rs",
            "/etc/hosts",
            "/tmp/log.txt please read",
            "/clear/subpath",
            "/new/file.rs",
            "/compact/file.rs",
            "/archive\\file",
            "/unknown",
            "/Clear",
        ] {
            assert_eq!(parse(text), None, "expected None for {text:?}");
        }
    }

    #[test]
    fn rejects_disallowed_or_incomplete_arguments_cleanly() {
        assert_eq!(
            parse("/clear now"),
            Some(Err(SlashError::UnexpectedArgs {
                command: "clear",
                args: "now".into()
            }))
        );
        assert_eq!(
            parse("/new thread"),
            Some(Err(SlashError::UnexpectedArgs {
                command: "new",
                args: "thread".into()
            }))
        );
        assert_eq!(
            parse("/new session extra"),
            Some(Err(SlashError::UnexpectedArgs {
                command: "new",
                args: "session extra".into()
            }))
        );
        assert_eq!(
            parse("/new child"),
            Some(Err(SlashError::MissingArg {
                command: "new child",
                missing: MissingField::Title
            }))
        );
        assert_eq!(
            parse("/archive old thread"),
            Some(Err(SlashError::UnexpectedArgs {
                command: "archive",
                args: "old thread".into()
            }))
        );
        assert_eq!(
            parse("/delete forever"),
            Some(Err(SlashError::UnexpectedArgs {
                command: "delete",
                args: "forever".into()
            }))
        );
        assert_eq!(parse("/clear   ").unwrap().unwrap(), SlashCommand::Clear);
        assert_eq!(parse("/new   ").unwrap().unwrap(), SlashCommand::New(NewChoice::Menu));
    }

    #[test]
    fn autocomplete_menu_filters_and_ignores_paths() {
        let all = autocomplete("/");
        assert_eq!(all.len(), 9);
        assert_eq!(
            all.iter().map(|i| i.name).collect::<Vec<_>>(),
            vec!["clear", "new", "compact", "archive", "delete", "problem", "journal", "swarm", "btw"]
        );
        assert!(all.iter().all(|i| i.status == CommandStatus::Available));
        assert_eq!(
            all.iter().find(|i| i.name == "compact").unwrap().hint_key,
            Some("slash.compact.hint")
        );
        assert_eq!(
            autocomplete("/c").iter().map(|i| i.name).collect::<Vec<_>>(),
            vec!["clear", "compact"]
        );
        assert_eq!(
            autocomplete("/n").iter().map(|i| i.name).collect::<Vec<_>>(),
            vec!["new"]
        );
        assert!(autocomplete("/Users/foo").is_empty());
        assert!(autocomplete("//comment").is_empty());
        assert!(autocomplete("/compact keep").is_empty());
        assert!(autocomplete("hello").is_empty());
        assert!(autocomplete("/zzz").is_empty());
    }

    #[test]
    fn validate_args_matches_menu_rules() {
        let archive = find("archive").unwrap();
        assert_eq!(validate_args(archive, ""), Ok(None));
        assert!(matches!(
            validate_args(archive, "extra"),
            Err(SlashError::UnexpectedArgs { command: "archive", .. })
        ));

        let compact = find("compact").unwrap();
        assert_eq!(validate_args(compact, "  "), Ok(None));
        assert_eq!(validate_args(compact, " keep spec "), Ok(Some("keep spec".into())));
    }
}
