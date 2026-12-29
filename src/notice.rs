//! Cross-platform OS notification helper that only fires when the app window is unfocused.
//! On macOS, packaged `.app` bundles use native `UNUserNotificationCenter` via `ks_code_cli::mac_notify`
//! with zero `osascript` fallback; Windows and Linux use built-in OS tools.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Fixed short notification title.
pub const DEFAULT_TITLE: &str = "Karya Code";
/// Fixed short notice body (no conversation content is leaked).
pub const NEEDS_YOU_BODY: &str = "Karya Code needs you";
/// Time before an unanswered waiting item repeats its OS notice once (10 minutes, Spec 24 §2).
pub const REPEAT_AFTER: Duration = Duration::from_secs(600);
const REPEAT_AFTER_MS: u64 = 600_000;

/// Windows `CREATE_NO_WINDOW` flag so PowerShell never flashes a console window (matches `program.rs`).
#[cfg_attr(not(windows), allow(dead_code))]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

/// Full path to Windows PowerShell, respecting `SystemRoot` and defaulting to `C:\Windows`.
pub fn windows_powershell_path() -> String {
    let root = std::env::var("SystemRoot").ok();
    windows_powershell_path_from(root.as_deref())
}

/// Pure helper for building the Windows PowerShell path from an optional `SystemRoot` value.
pub fn windows_powershell_path_from(system_root: Option<&str>) -> String {
    let base = system_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(r"C:\Windows")
        .trim_end_matches(['\\', '/']);
    format!(r"{base}\System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// A sanitized notification command invoked directly (never through a shell interpreter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeCommand {
    pub program: String,
    pub args: Vec<String>,
    pub no_window: bool,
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

static SUPPRESS_SYSTEM_NOTICES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Silences real OS notifications (`osascript` / PowerShell / `notify-send`) during tests.
pub fn suppress_system_notices_for_tests() {
    SUPPRESS_SYSTEM_NOTICES.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Default sender that spawns the OS notification tool without blocking the caller or opening a console.
pub struct SystemSender;

impl NoticeSender for SystemSender {
    fn send(&mut self, command: &NoticeCommand) -> Result<(), String> {
        if cfg!(test)
            || SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
            || std::env::var_os("KS_CODE_NO_OS_NOTICES").is_some()
        {
            return Ok(());
        }
        // Never allow `osascript` notifications on macOS (Step 8 / Page 54).
        if cfg!(target_os = "macos") && command.program == "/usr/bin/osascript" {
            return Err("osascript notifications are disabled on macOS".to_owned());
        }
        let mut proc_cmd = Command::new(&command.program);
        proc_cmd
            .args(&command.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        if command.no_window {
            std::os::windows::process::CommandExt::creation_flags(&mut proc_cmd, CREATE_NO_WINDOW);
        }
        let mut child = proc_cmd.spawn().map_err(|err| err.to_string())?;
        // Reap the spawned notification process off the UI thread so we never block or leave zombies.
        let _ = std::thread::Builder::new()
            .name("notice-wait".to_owned())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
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
    build_command_for_thread(platform, title, body, None)
}

/// Builds the platform-specific notification command, adding a protocol `launch` link on Windows
/// so clicking a toast opens Karya Code directly at `thread_id` when it is a valid thread id.
pub fn build_command_for_thread(
    platform: Platform,
    title: &str,
    body: &str,
    thread_id: Option<&str>,
) -> Option<NoticeCommand> {
    let title = sanitize_text(title, MAX_TITLE_CHARS);
    let body = sanitize_text(body, MAX_BODY_CHARS);
    if title.is_empty() && body.is_empty() {
        return None;
    }
    let title = if title.is_empty() { DEFAULT_TITLE.to_owned() } else { title };
    let body = if body.is_empty() { NEEDS_YOU_BODY.to_owned() } else { body };

    match platform {
        // macOS delivers native `UNUserNotificationCenter` notifications via `ks_code_cli::mac_notify`
        // inside packaged `.app` bundles only — never via `/usr/bin/osascript`.
        Platform::MacOs => None,
        Platform::Windows => {
            let launch = thread_id
                .and_then(crate::handoff::thread_of)
                .map(|tid| crate::handoff::link(&tid))
                .unwrap_or_else(|| crate::handoff::LINK.to_owned());
            let xml = format!(
                "<toast activationType=\"protocol\" launch=\"{}\"><visual><binding template=\"ToastText02\"><text id=\"1\">{}</text><text id=\"2\">{}</text></binding></visual></toast>",
                escape_xml(&launch),
                escape_xml(&title),
                escape_xml(&body),
            );
            let xml_lit = escape_powershell_single(&xml);
            let app_id = escape_powershell_single(crate::settings::APP_ID);
            let app_name = escape_powershell_single(crate::settings::APP_NAME);
            let script = format!(
                "$reg = 'HKCU:\\Software\\Classes\\AppUserModelId\\{app_id}'; \
                 if (-not (Test-Path $reg)) {{ $null = New-Item -Path $reg -Force }}; \
                 $null = New-ItemProperty -Path $reg -Name 'DisplayName' -Value '{app_name}' -PropertyType String -Force; \
                 $null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]; \
                 $doc = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]::new(); \
                 $doc.LoadXml('{xml_lit}'); \
                 $toast = [Windows.UI.Notifications.ToastNotification]::new($doc); \
                 [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{app_id}').Show($toast)"
            );
            Some(NoticeCommand {
                program: windows_powershell_path(),
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-WindowStyle".to_owned(),
                    "Hidden".to_owned(),
                    "-Command".to_owned(),
                    script,
                ],
                no_window: true,
            })
        }
        Platform::Linux => Some(NoticeCommand {
            program: "notify-send".to_owned(),
            args: vec![
                "--app-name=Karya Code".to_owned(),
                "--".to_owned(),
                title,
                body,
            ],
            no_window: false,
        }),
        Platform::Other => None,
    }
}

/// Total items needing the user's attention for the Dock/taskbar badge.
pub fn needs_you_count(pending_asks: usize, waiting_helpers: usize, finished_unread: usize) -> usize {
    pending_asks.saturating_add(waiting_helpers).saturating_add(finished_unread)
}

/// Formats the Dock/taskbar badge label (`None` clears the badge, caps at `"99+"`).
pub fn format_badge_label(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".to_owned()),
    }
}

/// Formats a window/taskbar title with the unread/needs-you count prefix when non-zero.
pub fn format_title_with_badge(base: &str, count: usize) -> String {
    match format_badge_label(count) {
        Some(label) => format!("({label}) {base}"),
        None => base.to_owned(),
    }
}

/// Updates the OS Dock badge on macOS (`NSApp.dockTile.badgeLabel`).
/// `Shell` pairs this with [`format_title_with_badge`] for cross-platform macOS/Windows visibility.
pub fn set_dock_badge(count: usize) {
    if cfg!(test)
        || SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var_os("KS_CODE_NO_OS_NOTICES").is_some()
    {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        let label = format_badge_label(count);
        ks_code_cli::mac_notify::set_badge(label.as_deref());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = count;
}

/// Permission status line key for macOS Settings (returns `None` when authorized or non-macOS).
pub fn mac_status_lang_key() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        use ks_code_cli::mac_notify::PermissionStatus;
        match ks_code_cli::mac_notify::permission_status() {
            PermissionStatus::Denied => Some("notice.status.denied"),
            PermissionStatus::Unbundled => Some("notice.status.unbundled"),
            PermissionStatus::NotDetermined => Some("notice.status.not_asked"),
            PermissionStatus::Authorized => None,
        }
    }
    #[cfg(not(target_os = "macos"))]
    None
}

/// Installs the macOS `UNUserNotificationCenterDelegate` before `applicationDidFinishLaunching:`
/// so cold-launch notification clicks deliver `thread_id`. Never asks for notification permission.
pub fn install_delegate_at_startup() {
    #[cfg(target_os = "macos")]
    {
        if !cfg!(test)
            && !SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
            && std::env::var_os("KS_CODE_NO_OS_NOTICES").is_none()
        {
            ks_code_cli::mac_notify::install_delegate();
        }
    }
}

/// Refreshes cached macOS notification authorization status without prompting.
pub fn refresh_mac_status() {
    #[cfg(target_os = "macos")]
    {
        if !cfg!(test)
            && !SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
            && std::env::var_os("KS_CODE_NO_OS_NOTICES").is_none()
        {
            ks_code_cli::mac_notify::refresh_status();
        }
    }
}

/// Requests macOS notification permission on demand (when turning notices ON in Settings).
pub fn request_permission_if_needed() {
    #[cfg(target_os = "macos")]
    {
        if !cfg!(test)
            && !SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
            && std::env::var_os("KS_CODE_NO_OS_NOTICES").is_none()
        {
            ks_code_cli::mac_notify::request_permission();
        }
    }
}

/// Pops the next clicked macOS notification's `thread_id`, if any.
pub fn take_clicked_thread() -> Option<Option<String>> {
    #[cfg(target_os = "macos")]
    {
        if cfg!(test)
            || SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
            || std::env::var_os("KS_CODE_NO_OS_NOTICES").is_some()
        {
            return None;
        }
        ks_code_cli::mac_notify::take_clicked_thread()
    }
    #[cfg(not(target_os = "macos"))]
    None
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

/// Sends the default `"Karya Code needs you"` notice using the native/system sender when unfocused.
pub fn notify_needs_you(enabled: bool, window_focused: bool) -> bool {
    notify_message_for_thread(enabled, window_focused, DEFAULT_TITLE, NEEDS_YOU_BODY, None)
}

/// Sends a prepared title/body notice using the native/system sender when unfocused.
pub fn notify_message(enabled: bool, window_focused: bool, title: &str, body: &str) -> bool {
    notify_message_for_thread(enabled, window_focused, title, body, None)
}

/// Sends a prepared title/body notice tagged with `thread_id` (used on macOS click to open that chat).
pub fn notify_message_for_thread(
    enabled: bool,
    window_focused: bool,
    title: &str,
    body: &str,
    thread_id: Option<&str>,
) -> bool {
    if !should_notify(enabled, window_focused) {
        return false;
    }
    if cfg!(test)
        || SUPPRESS_SYSTEM_NOTICES.load(std::sync::atomic::Ordering::Relaxed)
        || std::env::var_os("KS_CODE_NO_OS_NOTICES").is_some()
    {
        return true;
    }
    #[cfg(target_os = "macos")]
    {
        let title = sanitize_text(title, MAX_TITLE_CHARS);
        let body = sanitize_text(body, MAX_BODY_CHARS);
        if title.is_empty() && body.is_empty() {
            return false;
        }
        let title = if title.is_empty() { DEFAULT_TITLE.to_owned() } else { title };
        let body = if body.is_empty() { NEEDS_YOU_BODY.to_owned() } else { body };
        ks_code_cli::mac_notify::send(&title, &body, thread_id)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Some(command) = build_command_for_thread(Platform::current(), title, body, thread_id) else {
            return false;
        };
        let mut sender = SystemSender;
        sender.send(&command).is_ok()
    }
}

/// One waiting item evaluated by [`RepeatNoticeTracker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingNoticeItem<'a> {
    pub id: &'a str,
    pub reason: &'a str,
    pub since_ms: u64,
}

/// Coalesced notification message returned by [`RepeatNoticeTracker::plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeMessage {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, Default)]
struct SentState {
    first_sent_at_ms: Option<u64>,
    repeated: bool,
}

/// Enforces Spec 24 §2 notice rules:
/// - notifies when an item starts waiting while unfocused (reason word in title),
/// - batches multiple items due at once into a single notice with their count,
/// - repeats **once** after 10 minutes (`REPEAT_AFTER`) per item,
/// - never notifies a third time for that item.
#[derive(Debug, Default)]
pub struct RepeatNoticeTracker {
    items: HashMap<String, SentState>,
}

impl RepeatNoticeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates `waiting` at `now_ms`. Prunes answered items and returns at most one
    /// coalesced [`NoticeMessage`] when `enabled && !window_focused`.
    pub fn plan(
        &mut self,
        waiting: &[WaitingNoticeItem<'_>],
        now_ms: u64,
        enabled: bool,
        window_focused: bool,
    ) -> Option<NoticeMessage> {
        self.plan_due(waiting, now_ms, enabled, window_focused).map(|(msg, _)| msg)
    }

    /// Same as [`plan`], also returning the IDs of the items that triggered this notice.
    pub fn plan_due(
        &mut self,
        waiting: &[WaitingNoticeItem<'_>],
        now_ms: u64,
        enabled: bool,
        window_focused: bool,
    ) -> Option<(NoticeMessage, Vec<String>)> {
        self.items.retain(|id, _| waiting.iter().any(|w| w.id == id));
        if !should_notify(enabled, window_focused) || waiting.is_empty() {
            return None;
        }
        let mut due: Vec<&WaitingNoticeItem<'_>> = Vec::new();
        for item in waiting {
            let state = self.items.entry(item.id.to_owned()).or_default();
            match state.first_sent_at_ms {
                None => due.push(item),
                Some(first) if !state.repeated && now_ms.saturating_sub(first) >= REPEAT_AFTER_MS => {
                    due.push(item);
                }
                Some(_) => {}
            }
        }
        if due.is_empty() {
            return None;
        }
        for item in &due {
            let state = self.items.entry(item.id.to_owned()).or_default();
            if state.first_sent_at_ms.is_none() {
                state.first_sent_at_ms = Some(now_ms);
            } else {
                state.repeated = true;
            }
        }
        let due_ids: Vec<String> = due.iter().map(|item| item.id.to_owned()).collect();
        let msg = if due.len() == 1 {
            let item = due[0];
            NoticeMessage {
                title: format!("{DEFAULT_TITLE} · {}", item.reason),
                body: NEEDS_YOU_BODY.to_owned(),
            }
        } else {
            let count = due.len();
            let first_reason = due[0].reason;
            let same_reason = due.iter().all(|item| item.reason == first_reason);
            let title = if same_reason {
                format!("{DEFAULT_TITLE} · {first_reason} ({count})")
            } else {
                format!("{DEFAULT_TITLE} · {count} waiting")
            };
            NoticeMessage {
                title,
                body: format!("{count} items waiting for you"),
            }
        };
        Some((msg, due_ids))
    }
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
            assert!(!notify_with(true, true, Platform::Linux, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
            assert!(!notify_with(false, false, Platform::Linux, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
        }
        assert!(sent.is_empty());

        let mut spy = |cmd: &NoticeCommand| {
            sent.push(cmd.clone());
            Ok(())
        };
        assert!(notify_with(true, false, Platform::Linux, DEFAULT_TITLE, NEEDS_YOU_BODY, &mut spy));
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn macos_never_builds_an_osascript_command() {
        assert_eq!(build_command(Platform::MacOs, DEFAULT_TITLE, NEEDS_YOU_BODY), None);
        assert_eq!(build_command(Platform::MacOs, "Alert", "Now"), None);
    }

    #[test]
    fn windows_command_uses_full_powershell_path_no_window_and_escaped_xml() {
        assert_eq!(
            windows_powershell_path_from(None),
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
        );
        assert_eq!(
            windows_powershell_path_from(Some(r"D:\WinRoot\")),
            r"D:\WinRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
        );

        let cmd = build_command(
            Platform::Windows,
            "Karya <Code>",
            "It's \"ready\" & $(whoami)",
        )
        .expect("windows command");
        assert!(cmd.program.ends_with(r"\System32\WindowsPowerShell\v1.0\powershell.exe"));
        assert!(cmd.no_window);
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
        let script = cmd.args.last().expect("ps script");
        assert!(script.contains("&lt;Code&gt;"));
        assert!(script.contains("&quot;ready&quot;"));
        assert!(script.contains("&amp; $(whoami)"));
        assert!(script.contains("It&apos;s"));
        assert!(!script.contains("$doc.LoadXml(\""));
        assert!(script.contains("$doc.LoadXml('"));
        assert!(script.contains(r"HKCU:\Software\Classes\AppUserModelId\"));
        assert!(script.contains(crate::settings::APP_ID));
        assert!(script.contains(&format!("CreateToastNotifier('{}')", crate::settings::APP_ID)));
        assert!(script.contains("activationType=\"protocol\""));
        assert!(script.contains(&format!("launch=\"{}\"", crate::handoff::LINK)));
    }

    #[test]
    fn windows_command_links_valid_thread_and_rejects_bad_ids() {
        let valid_id = "0123456789abcdef0123456789abcdef";
        let with_id = build_command_for_thread(Platform::Windows, "Alert", "Ready", Some(valid_id)).expect("valid");
        let script = with_id.args.last().expect("ps script");
        assert!(script.contains(&format!("launch=\"{}{}\"", crate::handoff::LINK, valid_id)));

        let none_id = build_command_for_thread(Platform::Windows, "Alert", "Ready", None).expect("none");
        let none_script = none_id.args.last().expect("ps script");
        assert!(none_script.contains(&format!("launch=\"{}\"", crate::handoff::LINK)));

        let bad_id = build_command_for_thread(
            Platform::Windows,
            "Alert",
            "Ready",
            Some("\" /><script>evil</script>"),
        )
        .expect("bad");
        let bad_script = bad_id.args.last().expect("ps script");
        assert!(bad_script.contains(&format!("launch=\"{}\"", crate::handoff::LINK)));
        assert!(!bad_script.contains("evil"));
    }

    #[test]
    fn linux_command_separates_options_with_double_dash() {
        let cmd = build_command(Platform::Linux, "--evil-flag", "-u critical").expect("linux command");
        assert_eq!(cmd.program, "notify-send");
        assert!(!cmd.no_window);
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

    #[test]
    fn badge_count_and_label_format_cleanly() {
        assert_eq!(needs_you_count(0, 0, 0), 0);
        assert_eq!(needs_you_count(1, 2, 3), 6);
        assert_eq!(format_badge_label(0), None);
        assert_eq!(format_badge_label(1), Some("1".into()));
        assert_eq!(format_badge_label(99), Some("99".into()));
        assert_eq!(format_badge_label(140), Some("99+".into()));
    }

    #[test]
    fn repeat_notice_tracker_fires_once_repeats_once_at_10m_and_batches() {
        let mut tracker = RepeatNoticeTracker::new();
        let item_a = WaitingNoticeItem { id: "a", reason: "Permission", since_ms: 1_000 };
        let item_b = WaitingNoticeItem { id: "b", reason: "Release", since_ms: 2_000 };

        // Focused or disabled: suppressed, not consumed.
        assert_eq!(tracker.plan(std::slice::from_ref(&item_a), 1_000, true, true), None);
        assert_eq!(tracker.plan(std::slice::from_ref(&item_a), 1_000, false, false), None);

        // First unfocused check fires with reason word in title.
        let first = tracker.plan(std::slice::from_ref(&item_a), 10_000, true, false).expect("first notice");
        assert!(first.title.contains("Permission"), "title missing reason: {}", first.title);

        // Before 10 minutes: suppressed.
        assert_eq!(tracker.plan(std::slice::from_ref(&item_a), 10_000 + REPEAT_AFTER_MS - 1, true, false), None);

        // At 10 minutes: repeats once.
        let second = tracker.plan(std::slice::from_ref(&item_a), 10_000 + REPEAT_AFTER_MS, true, false).expect("repeat notice");
        assert!(second.title.contains("Permission"), "repeat title missing reason: {}", second.title);

        // Never repeats a third time (even much later).
        assert_eq!(tracker.plan(std::slice::from_ref(&item_a), 10_000 + REPEAT_AFTER_MS * 5, true, false), None);

        // Multiple new items at once collapse into a single notice with count.
        let item_c = WaitingNoticeItem { id: "c", reason: "Question", since_ms: 3_000 };
        let batch = tracker.plan(&[item_a.clone(), item_b.clone(), item_c.clone()], 20_000, true, false).expect("batched notice");
        assert!(batch.title.contains('2') && batch.body.contains('2'), "batch must carry count 2: {batch:?}");

        // Answered item is pruned when omitted from subsequent plan.
        assert_eq!(tracker.plan(&[], 30_000, true, false), None);
        assert!(tracker.items.is_empty());
    }
}
