//! Cross-platform OS notification helper that only fires when the app window is unfocused.
//! Uses built-in OS tools (`osascript`, PowerShell toast, `notify-send`) with no extra crates.

use std::process::Command;

/// Fixed short notification title.
pub const DEFAULT_TITLE: &str = "Karya Code";
/// Fixed short notice body (no conversation content is leaked).
pub const NEEDS_YOU_BODY: &str = "Karya Code needs you";

const MAX_TITLE_CHARS: usize = 64;
const MAX_BODY_CHARS: usize = 160;

/// Returns `true` only when notifications are enabled and the window is NOT in focus.
pub fn should_notify(enabled: bool, window_focused: bool) -> bool {
    enabled && !window_focused
}

/// Target operating system for building a notification command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    MacOs,
    Windows,
    Linux,
    Other,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }
}

/// A sanitized notification command invoked directly (never through a shell interpreter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeCommand {
    pub program: &'static str,
    pub args: Vec<String>,
}

/// Delivers a prepared [`NoticeCommand`]. Implemented for closures so tests can inject a spy.
pub trait NoticeSender {
    fn send(&mut self, command: &NoticeCommand) -> Result<(), String>;
}

impl<F> NoticeSender for F
where
    F: FnMut(&NoticeCommand) -> Result<(), String>,
{
    fn send(&mut self, command: &NoticeCommand) -> Result<(), String> {
        self(command)
    }
}

/// Default sender that executes the OS notification tool directly without a shell.
pub struct SystemSender;

impl NoticeSender for SystemSender {
    fn send(&mut self, command: &NoticeCommand) -> Result<(), String> {
        let output = Command::new(command.program)
            .args(&command.args)
            .output()
            .map_err(|err| err.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!("{} exited with {}", command.program, output.status))
        }
    }
}

/// Strips control, invisible, and bidi characters, collapses whitespace, and caps length.
pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') {
            cleaned.push(' ');
            continue;
        }
        let hidden = c.is_control()
            || matches!(
                c as u32,
                0xAD | 0x61C | 0x180E | 0x200B | 0x200E..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0xFEFF | 0xE0000..=0xE007F
            );
        if !hidden {
            cleaned.push(c);
        }
    }
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

/// Escapes a sanitized string for use inside an AppleScript double-quoted literal.
fn escape_applescript(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Escapes a sanitized string for safe insertion into XML text content.
fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Escapes a sanitized string for use inside a PowerShell single-quoted literal.
fn escape_powershell_single(text: &str) -> String {
    text.replace('\'', "''")
}

/// Builds the platform-specific notification command for already-arbitrary `title` and `body`.
/// Returns `None` on unsupported platforms or when both fields sanitize to empty strings.
pub fn build_command(platform: Platform, title: &str, body: &str) -> Option<NoticeCommand> {
    let title = sanitize_text(title, MAX_TITLE_CHARS);
    let body = sanitize_text(body, MAX_BODY_CHARS);
    if title.is_empty() && body.is_empty() {
        return None;
    }
    let title = if title.is_empty() { DEFAULT_TITLE.to_owned() } else { title };
    let body = if body.is_empty() { NEEDS_YOU_BODY.to_owned() } else { body };

    match platform {
        Platform::MacOs => {
            let script = format!(
                "display notification \"{}\" with title \"{}\"",
                escape_applescript(&body),
                escape_applescript(&title),
            );
            Some(NoticeCommand {
                program: "osascript",
                args: vec!["-e".to_owned(), script],
            })
        }
        Platform::Windows => {
            let xml = format!(
                "<toast><visual><binding template=\"ToastText02\"><text id=\"1\">{}</text><text id=\"2\">{}</text></binding></visual></toast>",
                escape_xml(&title),
                escape_xml(&body),
            );
            let xml_lit = escape_powershell_single(&xml);
            let script = format!(
                "$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
                 $doc = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]::new(); \
                 $doc.LoadXml('{xml_lit}'); \
                 $toast = [Windows.UI.Notifications.ToastNotification]::new($doc); \
                 [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Karya Code').Show($toast)"
            );
            Some(NoticeCommand {
                program: "powershell",
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-WindowStyle".to_owned(),
                    "Hidden".to_owned(),
                    "-Command".to_owned(),
                    script,
                ],
            })
        }
        Platform::Linux => Some(NoticeCommand {
            program: "notify-send",
            args: vec![
                "--app-name=Karya Code".to_owned(),
                "--".to_owned(),
                title,
                body,
            ],
        }),
        Platform::Other => None,
    }
}

/// Sends a notification via `sender` only when `enabled && !window_focused`.
/// Returns `true` if the sender accepted the notification.
pub fn notify_with<S: NoticeSender>(
    enabled: bool,
    window_focused: bool,
    platform: Platform,
    title: &str,
    body: &str,
    sender: &mut S,
) -> bool {
    if !should_notify(enabled, window_focused) {
        return false;
    }
    let Some(command) = build_command(platform, title, body) else {
        return false;
    };
    sender.send(&command).is_ok()
}

/// Sends the default `"Karya Code needs you"` notice using the system sender when unfocused.
pub fn notify_needs_you(enabled: bool, window_focused: bool) -> bool {
    let mut sender = SystemSender;
    notify_with(
        enabled,
        window_focused,
        Platform::current(),
        DEFAULT_TITLE,
        NEEDS_YOU_BODY,
        &mut sender,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_notifies_when_enabled_and_unfocused() {
        assert!(!should_notify(false, false));
        assert!(!should_notify(false, true));
        assert!(!should_notify(true, true));
        assert!(should_notify(true, false));

        let mut sent = Vec::new();
        {
            let mut spy = |cmd: &NoticeCommand| {
                sent.push(cmd.clone());
                Ok(())
            };
            assert!(!notify_with(true, true, Platform::MacOs, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
            assert!(!notify_with(false, false, Platform::MacOs, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
        }
        assert!(sent.is_empty());

        let mut spy = |cmd: &NoticeCommand| {
            sent.push(cmd.clone());
            Ok(())
        };
        assert!(notify_with(true, false, Platform::MacOs, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn macos_command_escapes_quotes_backslashes_and_control_chars() {
        let cmd = build_command(
            Platform::MacOs,
            "Karya \"Code\" \\ \n\u{202E}Alert",
            "Say \"hi\" & $(rm -rf /)\r\n\u{0000}now",
        )
        .expect("macos command");
        assert_eq!(cmd.program, "osascript");
        assert_eq!(cmd.args.len(), 2);
        assert_eq!(cmd.args[0], "-e");
        let script = &cmd.args[1];
        assert!(!script.contains('\n'));
        assert!(!script.contains('\r'));
        assert!(!script.contains('\u{0000}'));
        assert!(!script.contains('\u{202E}'));
        assert!(script.contains(r#"display notification "Say \"hi\" & $(rm -rf /) now""#));
        assert!(script.contains(r#"with title "Karya \"Code\" \\ Alert""#));
    }

    #[test]
    fn windows_command_uses_single_quoted_xml_and_escapes_metacharacters() {
        let cmd = build_command(
            Platform::Windows,
            "Karya <Code>",
            "It's \"ready\" & $(whoami)",
        )
        .expect("windows command");
        assert_eq!(cmd.program, "powershell");
        let script = cmd.args.last().expect("ps script");
        assert!(script.contains("&lt;Code&gt;"));
        assert!(script.contains("&quot;ready&quot;"));
        assert!(script.contains("&amp; $(whoami)"));
        assert!(script.contains("It&apos;s"));
        assert!(!script.contains("$doc.LoadXml(\""));
        assert!(script.contains("$doc.LoadXml('"));
    }

    #[test]
    fn linux_command_separates_options_with_double_dash() {
        let cmd = build_command(Platform::Linux, "--evil-flag", "-u critical").expect("linux command");
        assert_eq!(cmd.program, "notify-send");
        assert_eq!(
            cmd.args,
            vec!["--app-name=Karya Code", "--", "--evil-flag", "-u critical"]
        );
    }

    #[test]
    fn unsupported_platform_and_empty_text_return_none() {
        assert_eq!(build_command(Platform::Other, DEFAULT_TITLE, NEEDS_YOU_BODY), None);
        assert_eq!(build_command(Platform::MacOs, "  \n\t ", "\u{200B}"), None);
    }

    #[test]
    fn sender_error_returns_false_without_panicking() {
        let mut failing = |_cmd: &NoticeCommand| Err("missing tool".to_owned());
        assert!(!notify_with(
            true,
            false,
            Platform::Linux,
            DEFAULT_TITLE,
            NEEDS_YOU_BODY,
            &mut failing
        ));
    }

    #[test]
    fn sanitize_text_truncates_and_normalizes_whitespace() {
        let long = "a".repeat(300);
        assert_eq!(sanitize_text(&long, MAX_BODY_CHARS).chars().count(), MAX_BODY_CHARS);
        assert_eq!(sanitize_text("  Karya\t\tCode\n\nneeds  you  ", MAX_BODY_CHARS), NEEDS_YOU_BODY);
    }
}
