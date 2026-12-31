//! Agni Forge pop-up view, prompt rules, and signed installer fetcher (`Spec 30 §6`).
//!
//! Never shown at app start or when `karya` is typed in a terminal. Shown only when
//! "Open in terminal" or an agent's first command needs a terminal, Agni Forge is not
//! installed, and the person has not chosen yet ([`AgniTerminalChoice::Unset`]).
//!
//! All user-facing strings live in `lang/en.json` and `lang/hi.json` (`agni.*`).

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ks_code_core::door::{AGNI_FORGE_MIN_CMD_VERSION, available_terminals, version_at_least};
use ks_utility::app_update::engine::{self, CheckOutcome, UpdateConfig};
use ks_utility::app_update::install::open_companion_installer;
use ks_utility::app_update::manifest::{Offer, safe_segment};
use ks_utility::app_update::{Platform, Repo};

use crate::settings::APP_NAME;
pub use crate::settings::AgniTerminalChoice;
use crate::strings::{Language, Texts};
use crate::theme::{BODY_LINE, COMPACT_LINE, Colors};
use crate::updates::{self, Curl, Net, Progress};

/// GitHub repository hosting signed `ks-forge` Agni Forge releases.
pub const AGNI_FORGE_REPO: &str = "kslabs-apps/agni-forge";
/// App identifier in `updates.json` for Agni Forge.
pub const AGNI_FORGE_APP: &str = "agni-forge";
/// Release asset prefix for Agni Forge installers.
pub const AGNI_FORGE_PREFIX: &str = "ks-forge-";

const MAX_AGNI_INSTALLER_BYTES: u64 = 200 << 20;

/// Exact prompt headline required by Spec 30 §6.
pub fn prompt_message(lang: Language) -> SharedString {
    lang.t("agni.prompt")
}

fn install_label(lang: Language) -> SharedString {
    lang.t("agni.install")
}

fn use_default_label(lang: Language) -> SharedString {
    lang.t("agni.use_default")
}

fn close_label(lang: Language) -> SharedString {
    lang.t("agni.close")
}

fn installing_label(lang: Language) -> SharedString {
    lang.t("agni.downloading")
}

fn key_hint(lang: Language) -> SharedString {
    lang.t("agni.key_hint")
}

fn detail_note(lang: Language, default_terminal: &str) -> SharedString {
    lang.with("agni.detail", "terminal", default_terminal)
}

/// Returns `true` only when `release` is Agni Forge `0.8.0` or later (Spec 30 §6).
pub fn agni_release_supports_command(release: &AgniRelease) -> bool {
    version_at_least(&release.version, AGNI_FORGE_MIN_CMD_VERSION)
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
                    .aria_label(msg.clone())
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
                                    .aria_label(close_txt.clone())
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
                                    .aria_label(default_txt.clone())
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
                                    .aria_label(install_txt.clone())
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

impl AgniInstallError {
    /// Localized user-facing message from `lang/en.json` and `lang/hi.json`.
    pub fn localized(&self, lang: Language) -> SharedString {
        match self {
            AgniInstallError::UnsupportedPlatform => lang.t("agni.error.unsupported_platform"),
            AgniInstallError::NoReleaseFound => lang.t("agni.error.no_release"),
            AgniInstallError::Stopped => lang.t("agni.error.stopped"),
            AgniInstallError::Download(msg) => lang.with("agni.error.download", "reason", msg),
            AgniInstallError::Damaged => lang.t("agni.error.damaged"),
            AgniInstallError::NotVerified => lang.t("agni.error.not_verified"),
            AgniInstallError::Open(msg) => lang.with("agni.error.open", "reason", msg),
        }
    }
}

impl fmt::Display for AgniInstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.localized(Language::English))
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

fn agni_config() -> UpdateConfig {
    UpdateConfig {
        max_installer_bytes: MAX_AGNI_INSTALLER_BYTES,
        ..UpdateConfig::new(AGNI_FORGE_APP, "app", APP_NAME, agni_repo())
    }
}

/// Checks `MANIFEST_URL` (`updates.json` for `"agni-forge"`) first, falling back to
/// `kslabs-apps/agni-forge`'s releases API only when the manifest has no usable answer.
/// Selects the newest `ks-forge-*` installer asset for `platform`.
pub fn find_latest_agni_release(
    net: &dyn Net,
    platform: Platform,
) -> Result<AgniRelease, AgniInstallError> {
    let result = engine::check(
        &agni_config(),
        net,
        platform,
        "0.0.1",
        None,
        None,
        true,
        SystemTime::now(),
    );
    match result.outcome {
        CheckOutcome::Available(offer) if offer.asset.starts_with(AGNI_FORGE_PREFIX) => {
            if !safe_segment(&offer.tag) || !safe_segment(&offer.asset) {
                return Err(AgniInstallError::NotVerified);
            }
            let sha256 = offer.sha256.ok_or(AgniInstallError::NoReleaseFound)?;
            Ok(AgniRelease {
                version: offer.version,
                tag: offer.tag,
                asset: offer.asset,
                sha256,
            })
        }
        _ => Err(AgniInstallError::NoReleaseFound),
    }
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
    let offer = Offer {
        version: release.version.clone(),
        tag: release.tag.clone(),
        asset: release.asset.clone(),
        sha256: Some(release.sha256.clone()),
        summary: Vec::new(),
    };
    let keys: Vec<&str> = public_keys.iter().map(String::as_str).collect();
    let verified = engine::download(&agni_config(), net, &offer, dest_dir, &keys, progress)?;
    Ok(verified.file)
}

/// Opens the verified installer using the OS handler. Never copies anything into `/Applications`.
pub fn open_agni_installer(installer_path: &Path) -> Result<(), AgniInstallError> {
    open_companion_installer(installer_path, APP_NAME)
        .map(|_| ())
        .map_err(|e| {
            if !cfg!(any(target_os = "macos", windows)) {
                AgniInstallError::UnsupportedPlatform
            } else {
                AgniInstallError::Open(e.to_string())
            }
        })
}

/// Fetches the newest signed `ks-forge` release from `kslabs-apps/agni-forge`, verifies
/// `SHA256SUMS` + `SHA256SUMS.sig` and the file's SHA-256 in a temporary directory, then opens
/// the installer with the OS handler. Never copies anything into `/Applications`.
pub fn fetch_and_open_agni_installer(progress: &Progress) -> Result<PathBuf, AgniInstallError> {
    let platform = Platform::current().ok_or(AgniInstallError::UnsupportedPlatform)?;
    let net = Curl::new();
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

    #[test]
    fn find_latest_agni_release_prefers_manifest_and_falls_back_to_releases_api() {
        use ks_utility::app_update::manifest::MANIFEST_URL;
        use crate::updates::tests::Answers;

        let sha = "a".repeat(64);
        let mac_asset = "ks-forge-v0.9.0-macos-arm64.dmg";
        let manifest = format!(
            r#"{{"schema":1,"generated":"2026-12-31T00:00:00Z","apps":{{"agni-forge":{{"app":{{"macos":{{"version":"0.9.0","tag":"v0.9.0","asset":"{mac_asset}","sha256":"{sha}"}}}}}}}}}}"#
        );
        let net = Answers::default();
        net.put(MANIFEST_URL, manifest);
        let rel = find_latest_agni_release(&net, Platform::MacosArm64).unwrap();
        assert_eq!(rel.version, "0.9.0");
        assert_eq!(rel.tag, "v0.9.0");
        assert_eq!(rel.asset, mac_asset);
        assert_eq!(rel.sha256, sha);
        assert_eq!(net.asked(), vec![MANIFEST_URL.to_owned()], "must not hit releases API when manifest answers");

        let api_url = agni_repo().releases_api_url();
        let fallback_asset = "ks-forge-v0.8.0-macos-arm64.dmg";
        let fallback_sha = "b".repeat(64);
        let api_body = format!(
            r#"[{{"tag_name":"v0.8.0","assets":[{{"name":"{fallback_asset}","size":10,"browser_download_url":"https://github.com/kslabs-apps/agni-forge/releases/download/v0.8.0/{fallback_asset}","digest":"sha256:{fallback_sha}"}}]}}]"#
        );
        let fallback = Answers::default();
        fallback.put(&api_url, api_body);
        let rel = find_latest_agni_release(&fallback, Platform::MacosArm64).unwrap();
        assert_eq!(rel.version, "0.8.0");
        assert_eq!(rel.asset, fallback_asset);
        assert_eq!(fallback.asked(), vec![MANIFEST_URL.to_owned(), api_url]);

        assert!(open_agni_installer(Path::new("/tmp/not-an-installer.zip")).is_err());
    }
}
