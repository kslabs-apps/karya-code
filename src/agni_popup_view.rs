//! Agni Forge pop-up view, prompt rules, and signed installer fetcher (`Spec 30 §6`).
//!
//! Never shown at app start or when `karya` is typed in a terminal. Shown only when
//! "Open in terminal" or an agent's first command needs a terminal, Agni Forge is not
//! installed, and the person has not chosen yet ([`AgniTerminalChoice::Unset`]).
//!
//! Bilingual EN/HI strings live directly inside this module to avoid merge conflicts
//! with concurrent `lang/*.json` edits.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ks_code_core::door::available_terminals;
use ks_utility::app_update::manifest::{Offer, safe_segment};
use ks_utility::app_update::signature::{self, Check};
use ks_utility::app_update::{self, MAX_RESPONSE_BYTES, Platform, Repo};

use crate::settings::APP_NAME;
pub use crate::settings::AgniTerminalChoice;
use crate::strings::Language;
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};
use crate::updates::{self, Curl, Net, Progress};

/// GitHub repository hosting signed `ks-forge` Agni Forge releases.
pub const AGNI_FORGE_REPO: &str = "kslabs-apps/agni-forge";
/// Release asset prefix for Agni Forge installers.
pub const AGNI_FORGE_PREFIX: &str = "ks-forge-";

const MAX_SUMS_BYTES: usize = 64 * 1024;
const MAX_AGNI_INSTALLER_BYTES: u64 = 200 << 20;

fn bi(lang: Language, en: &'static str, hi: &'static str) -> &'static str {
    match lang {
        Language::English => en,
        Language::Hindi => hi,
    }
}

/// Exact prompt headline required by Spec 30 §6.
pub fn prompt_message(lang: Language) -> &'static str {
    bi(
        lang,
        "Karya Code works best with Agni Forge.",
        "Karya Code, Agni Forge के साथ सबसे अच्छा काम करता है।",
    )
}

fn install_label(lang: Language) -> &'static str {
    bi(lang, "Install", "इंस्टॉल करें")
}

fn use_default_label(lang: Language) -> &'static str {
    bi(lang, "Use default terminal", "डिफ़ॉल्ट टर्मिनल इस्तेमाल करें")
}

fn close_label(lang: Language) -> &'static str {
    bi(lang, "Close", "बंद करें")
}

fn installing_label(lang: Language) -> &'static str {
    bi(lang, "Downloading installer...", "इंस्टॉलर डाउनलोड हो रहा है...")
}

fn key_hint(lang: Language) -> &'static str {
    bi(
        lang,
        "Enter: Install · Esc: Use default terminal",
        "Enter: इंस्टॉल करें · Esc: डिफ़ॉल्ट टर्मिनल इस्तेमाल करें",
    )
}

fn detail_note(lang: Language, default_terminal: &str) -> SharedString {
    SharedString::from(match lang {
        Language::English => format!(
            "Closing this uses {default_terminal}. You can install Agni Forge later in Settings."
        ),
        Language::Hindi => format!(
            "इसे बंद करने पर {default_terminal} खुलेगा। आप बाद में Settings से Agni Forge इंस्टॉल कर सकते हैं।"
        ),
    })
}

/// What event triggered checking whether to offer Agni Forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgniTrigger {
    AppStart,
    CliCommand,
    OpenInTerminal,
    FirstAgentCommand,
}

/// Returns `true` only when the Agni Forge pop-up should be shown (`Spec 30 §6`):
/// - `AppStart` and `CliCommand` -> always `false`
/// - `OpenInTerminal` and `FirstAgentCommand` -> `true` only when `!agni_installed && choice == Unset`
pub fn should_prompt_agni_forge(
    trigger: AgniTrigger,
    agni_installed: bool,
    choice: AgniTerminalChoice,
) -> bool {
    match trigger {
        AgniTrigger::AppStart | AgniTrigger::CliCommand => false,
        AgniTrigger::OpenInTerminal | AgniTrigger::FirstAgentCommand => {
            !agni_installed && choice == AgniTerminalChoice::Unset
        }
    }
}

/// User-facing name of the fallback system terminal (`Spec 30 §6`).
pub fn default_terminal_label(is_macos: bool, has_wt: bool) -> &'static str {
    if is_macos {
        "Terminal"
    } else if has_wt {
        "Windows Terminal"
    } else {
        "PowerShell"
    }
}

/// Checks installed terminals using `ks_code_core::door::available_terminals`.
pub fn is_agni_forge_installed() -> bool {
    available_terminals().iter().any(|t| t.id == "agni-forge")
}

/// Returns the default terminal label for this machine (`Terminal`, `Windows Terminal`, or `PowerShell`).
pub fn current_default_terminal_label() -> &'static str {
    let has_wt = available_terminals().iter().any(|t| t.id == "windows-terminal");
    default_terminal_label(cfg!(target_os = "macos"), has_wt)
}

/// Returns the `handoff::open_in_terminal` id for the default system terminal on this machine.
pub fn default_terminal_id() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("terminal")
    } else if available_terminals().iter().any(|t| t.id == "windows-terminal") {
        Some("windows-terminal")
    } else {
        None
    }
}

/// Actions emitted by [`AgniPopupView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgniPopupEvent {
    Install,
    UseDefault,
    Dismiss,
}

/// Calm modal/card offering Agni Forge when a terminal is needed (`Spec 30 §6`).
pub struct AgniPopupView {
    pub dark: bool,
    pub language: Language,
    pub default_terminal: &'static str,
    pub installing: bool,
    pub error: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<AgniPopupEvent> for AgniPopupView {}

impl Focusable for AgniPopupView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl AgniPopupView {
    pub fn new(
        dark: bool,
        language: Language,
        default_terminal: &'static str,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            dark,
            language,
            default_terminal,
            installing: false,
            error: None,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub fn focus_dialog(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn set_theme(&mut self, dark: bool, language: Language, cx: &mut Context<Self>) {
        if self.dark != dark || self.language != language {
            self.dark = dark;
            self.language = language;
            cx.notify();
        }
    }

    pub fn set_default_terminal(&mut self, label: &'static str, cx: &mut Context<Self>) {
        if self.default_terminal != label {
            self.default_terminal = label;
            cx.notify();
        }
    }

    pub fn set_installing(&mut self, installing: bool, cx: &mut Context<Self>) {
        if self.installing != installing {
            self.installing = installing;
            if installing {
                self.error = None;
            }
            cx.notify();
        }
    }

    pub fn set_error(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        if self.error != error {
            self.error = error;
            self.installing = false;
            cx.notify();
        }
    }

    pub fn trigger_install(&mut self, cx: &mut Context<Self>) {
        if !self.installing {
            cx.emit(AgniPopupEvent::Install);
        }
    }

    pub fn trigger_use_default(&mut self, cx: &mut Context<Self>) {
        cx.emit(AgniPopupEvent::UseDefault);
    }

    pub fn trigger_dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(AgniPopupEvent::Dismiss);
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function {
            return;
        }
        match key {
            "enter" => {
                cx.stop_propagation();
                self.trigger_install(cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.trigger_dismiss(cx);
            }
            _ => {}
        }
    }
}

impl Render for AgniPopupView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::new(self.dark);
        let lang = self.language;
        let msg = prompt_message(lang);
        let install_txt = if self.installing {
            installing_label(lang)
        } else {
            install_label(lang)
        };
        let default_txt = use_default_label(lang);
        let close_txt = close_label(lang);
        let note = detail_note(lang, self.default_terminal);
        let backdrop_bg = if self.dark {
            gpui::hsla(0., 0., 0., 0.56)
        } else {
            gpui::hsla(0.08, 0.14, 0.12, 0.28)
        };

        div()
            .id("agni-popup-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .bg(backdrop_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.trigger_dismiss(cx)),
            )
            .child(
                div()
                    .id("agni-popup-dialog")
                    .role(Role::Dialog)
                    .aria_label(msg)
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::handle_key_down))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w_full()
                    .max_w(px(440.))
                    .p_5()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(c.border)
                    .bg(c.surface)
                    .text_color(c.text)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(16.))
                                    .line_height(relative(COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.text)
                                    .child(msg),
                            )
                            .child(
                                div()
                                    .id("agni-popup-close-btn")
                                    .role(Role::Button)
                                    .aria_label(close_txt)
                                    .flex_none()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(c.hairline)
                                    .bg(c.bg)
                                    .text_size(px(13.))
                                    .line_height(px(13. * COMPACT_LINE))
                                    .text_color(c.subtle)
                                    .cursor_pointer()
                                    .hover(move |s| {
                                        s.bg(c.raised).text_color(c.text).border_color(c.border)
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.trigger_dismiss(cx)),
                                    )
                                    .child("×"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(13.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.subtle)
                            .child(note),
                    )
                    .children(self.error.as_ref().map(|err| {
                        div()
                            .id("agni-popup-error")
                            .role(Role::Status)
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(c.warning.opacity(0.65))
                            .bg(c.warning.opacity(if self.dark { 0.16 } else { 0.10 }))
                            .text_size(px(12.5))
                            .line_height(relative(BODY_LINE))
                            .text_color(c.warning)
                            .child(err.clone())
                    }))
                    .child(
                        div()
                            .w_full()
                            .pt_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .id("agni-popup-default-btn")
                                    .role(Role::Button)
                                    .aria_label(default_txt)
                                    .px_3p5()
                                    .py_2()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(c.border)
                                    .bg(c.raised)
                                    .text_size(px(13.))
                                    .line_height(px(13. * COMPACT_LINE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(c.bg).border_color(c.accent))
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.trigger_use_default(cx)),
                                    )
                                    .child(default_txt),
                            )
                            .child(
                                div()
                                    .id("agni-popup-install-btn")
                                    .role(Role::Button)
                                    .aria_label(install_txt)
                                    .px_4()
                                    .py_2()
                                    .rounded(px(8.))
                                    .bg(if self.installing {
                                        c.accent.opacity(0.65)
                                    } else {
                                        c.accent
                                    })
                                    .text_size(px(13.))
                                    .line_height(px(13. * COMPACT_LINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c.on_accent)
                                    .cursor_pointer()
                                    .hover(move |s| {
                                        if self.installing { s } else { s.opacity(0.92) }
                                    })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.trigger_install(cx)),
                                    )
                                    .child(install_txt),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(px(11.5))
                            .line_height(px(11.5 * COMPACT_LINE))
                            .text_color(c.muted)
                            .child(key_hint(lang)),
                    ),
            )
    }
}

/// Verified release asset from `kslabs-apps/agni-forge`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgniRelease {
    pub version: String,
    pub tag: String,
    pub asset: String,
    pub sha256: String,
}

/// Errors returned while fetching, verifying, or opening the Agni Forge installer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgniInstallError {
    UnsupportedPlatform,
    NoReleaseFound,
    Stopped,
    Download(String),
    Damaged,
    NotVerified,
    Open(String),
}

impl fmt::Display for AgniInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgniInstallError::UnsupportedPlatform => {
                f.write_str("Agni Forge has no installer for this platform.")
            }
            AgniInstallError::NoReleaseFound => {
                f.write_str("No Agni Forge release was found.")
            }
            AgniInstallError::Stopped => f.write_str("Download stopped."),
            AgniInstallError::Download(msg) => write!(f, "Download failed: {msg}"),
            AgniInstallError::Damaged => f.write_str("Installer checksum did not match."),
            AgniInstallError::NotVerified => {
                f.write_str("Installer signature could not be verified.")
            }
            AgniInstallError::Open(msg) => write!(f, "Could not open installer: {msg}"),
        }
    }
}

impl From<updates::Trouble> for AgniInstallError {
    fn from(value: updates::Trouble) -> Self {
        match value {
            updates::Trouble::Stopped => AgniInstallError::Stopped,
            updates::Trouble::Download(msg) => AgniInstallError::Download(msg),
            updates::Trouble::Damaged => AgniInstallError::Damaged,
            updates::Trouble::NotVerified => AgniInstallError::NotVerified,
            updates::Trouble::Open(msg) => AgniInstallError::Open(msg),
        }
    }
}

fn agni_repo() -> Repo {
    Repo::parse(AGNI_FORGE_REPO).expect("valid constant repo")
}

/// Fetches the GitHub releases list for `kslabs-apps/agni-forge` and selects the newest
/// `ks-forge-*` installer asset for `platform`.
pub fn find_latest_agni_release(
    net: &dyn Net,
    platform: Platform,
) -> Result<AgniRelease, AgniInstallError> {
    let repo = agni_repo();
    let body = net
        .get(&repo.releases_api_url(), &repo.request_headers(), MAX_RESPONSE_BYTES)
        .map_err(|e| AgniInstallError::Download(e.to_string()))?;
    let text = String::from_utf8(body).map_err(|e| AgniInstallError::Download(e.to_string()))?;
    let newest = app_update::parse_releases(&text, &repo, platform)
        .ok_or(AgniInstallError::NoReleaseFound)?;
    let forge_assets: Vec<_> = newest
        .release
        .assets
        .into_iter()
        .filter(|a| a.name.starts_with(AGNI_FORGE_PREFIX))
        .collect();
    let asset = app_update::pick_asset(&forge_assets, platform, &repo)
        .ok_or(AgniInstallError::NoReleaseFound)?;
    if !safe_segment(&newest.tag) || !safe_segment(&asset.name) {
        return Err(AgniInstallError::NotVerified);
    }
    Ok(AgniRelease {
        version: newest.release.version,
        tag: newest.tag,
        asset: asset.name.clone(),
        sha256: asset.sha256.clone(),
    })
}

/// Downloads `SHA256SUMS`, verifies `SHA256SUMS.sig` against `public_keys`, fetches the
/// installer into `dest_dir`, and verifies its SHA-256 before returning the file path.
pub fn download_and_verify_agni_installer(
    net: &dyn Net,
    release: &AgniRelease,
    dest_dir: &Path,
    public_keys: &[String],
    progress: &Progress,
) -> Result<PathBuf, AgniInstallError> {
    let repo = agni_repo();
    let offer = Offer {
        version: release.version.clone(),
        tag: release.tag.clone(),
        asset: release.asset.clone(),
        sha256: Some(release.sha256.clone()),
        summary: Vec::new(),
    };
    let map_io = |e: io::Error| {
        if progress.is_stopped() {
            AgniInstallError::Stopped
        } else {
            AgniInstallError::Download(e.to_string())
        }
    };
    let _ = std::fs::remove_dir_all(dest_dir);
    std::fs::create_dir_all(dest_dir).map_err(map_io)?;

    let headers = [("User-Agent", repo.name().to_owned())];
    let sums = net
        .get(&offer.sums_url(&repo), &headers, MAX_SUMS_BYTES)
        .map_err(map_io)?;
    let sig = String::from_utf8(
        net.get(&offer.sums_sig_url(&repo), &headers, MAX_SUMS_BYTES)
            .map_err(map_io)?,
    )
    .unwrap_or_default();
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    if signature::check(&sums, &sig, &keys) != Check::Valid {
        return Err(AgniInstallError::NotVerified);
    }
    let expected =
        signature::checksum(&sums, &offer.asset).ok_or(AgniInstallError::NotVerified)?;
    if expected != release.sha256 {
        return Err(AgniInstallError::NotVerified);
    }

    let file = dest_dir.join(&offer.asset);
    if let Err(err) = updates::fetch(
        net,
        &offer.asset_url(&repo),
        &file,
        MAX_AGNI_INSTALLER_BYTES,
        &expected,
        progress,
    ) {
        let _ = std::fs::remove_file(&file);
        return Err(err.into());
    }
    Ok(file)
}

/// Opens the verified installer using the OS handler. Never copies anything into `/Applications`.
pub fn open_agni_installer(installer_path: &Path) -> Result<(), AgniInstallError> {
    let ext = installer_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        if ext != "dmg" {
            return Err(AgniInstallError::Open("expected a .dmg installer".into()));
        }
        let qval = format!("0081;00000000;{APP_NAME};");
        let _ = Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", &qval])
            .arg(installer_path)
            .status();
        let status = Command::new("/usr/bin/open")
            .arg(installer_path)
            .status()
            .map_err(|e| AgniInstallError::Open(e.to_string()))?;
        if !status.success() {
            return Err(AgniInstallError::Open(format!("open exited with {status}")));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = APP_NAME;
        if ext != "exe" && ext != "msi" {
            return Err(AgniInstallError::Open("expected an .exe or .msi installer".into()));
        }
        ks_utility::app_update::install::mark_from_internet(installer_path);
        let mut cmd = if ext == "msi" {
            let mut c = Command::new("msiexec");
            c.arg("/i").arg(installer_path);
            c
        } else {
            Command::new(installer_path)
        };
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| AgniInstallError::Open(e.to_string()))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (installer_path, ext, APP_NAME);
        Err(AgniInstallError::UnsupportedPlatform)
    }
}

/// Fetches the newest signed `ks-forge` release from `kslabs-apps/agni-forge`, verifies
/// `SHA256SUMS` + `SHA256SUMS.sig` and the file's SHA-256 in a temporary directory, then opens
/// the installer with the OS handler. Never copies anything into `/Applications`.
pub fn fetch_and_open_agni_installer(progress: &Progress) -> Result<PathBuf, AgniInstallError> {
    let platform = Platform::current().ok_or(AgniInstallError::UnsupportedPlatform)?;
    let net = Curl;
    let release = find_latest_agni_release(&net, platform)?;
    let dest_dir = std::env::temp_dir().join(format!("karya-agni-forge-{}", release.version));
    let public_keys = updates::trust().public_keys;
    let file =
        download_and_verify_agni_installer(&net, &release, &dest_dir, &public_keys, progress)?;
    open_agni_installer(&file)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_rules_and_default_terminal_labels() {
        assert!(!should_prompt_agni_forge(
            AgniTrigger::AppStart,
            false,
            AgniTerminalChoice::Unset
        ));
        assert!(!should_prompt_agni_forge(
            AgniTrigger::CliCommand,
            false,
            AgniTerminalChoice::Unset
        ));
        assert!(should_prompt_agni_forge(
            AgniTrigger::OpenInTerminal,
            false,
            AgniTerminalChoice::Unset
        ));
        assert!(should_prompt_agni_forge(
            AgniTrigger::FirstAgentCommand,
            false,
            AgniTerminalChoice::Unset
        ));
        assert!(!should_prompt_agni_forge(
            AgniTrigger::OpenInTerminal,
            true,
            AgniTerminalChoice::Unset
        ));
        assert!(!should_prompt_agni_forge(
            AgniTrigger::FirstAgentCommand,
            false,
            AgniTerminalChoice::UseDefault
        ));
        assert!(!should_prompt_agni_forge(
            AgniTrigger::OpenInTerminal,
            false,
            AgniTerminalChoice::InstallRequested
        ));
        assert_eq!(default_terminal_label(true, false), "Terminal");
        assert_eq!(default_terminal_label(true, true), "Terminal");
        assert_eq!(default_terminal_label(false, true), "Windows Terminal");
        assert_eq!(default_terminal_label(false, false), "PowerShell");
    }
}
