//! Command palette utilities for local dev port-killer (`:3000`) and concealed-safe Paste Deck
//! (`Spec 84 §3.4`), wired directly to `ks_code_core::utilities`.

use std::process::Command;

use gpui::{
    App, Div, ElementId, Entity, InteractiveElement, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use ks_code_core::utilities::{
    self, ClipboardClip, PasteDeckBundle, PortProcess, PortSafetyError,
};

use crate::field::Field;
use crate::icons::{Icon, focus_ring, icon};
use crate::strings::{Language, Texts};
use crate::theme::{COMPACT_LINE, Colors};

/// Parses a port query such as `":3000"` into `Some(3000)`. Returns `None` for non-port text
/// or invalid port numbers (`0`, `> 65535`).
pub fn parse_port_query(input: &str) -> Option<u16> {
    let trimmed = input.trim();
    let rest = trimmed.strip_prefix(':')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = rest.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

/// Returns `true` when the palette query targets the concealed-safe Paste Deck utility.
pub fn is_paste_deck_query(input: &str) -> bool {
    let lower = input.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("paste")
        || lower.contains("deck")
        || lower.contains("clip")
        || lower == ":paste"
        || lower == ":deck"
}

/// Stops a local listening process only after `ks_code_core::utilities::is_safe_to_kill` passes.
/// Never targets PID `0`, `1`, `4`, the current process, or protected OS daemons.
pub fn safe_stop_port_process(proc: &PortProcess, self_pid: u32) -> Result<(), PortSafetyError> {
    utilities::is_safe_to_kill(proc, self_pid)?;
    #[cfg(unix)]
    let output = Command::new("kill")
        .args(["-TERM", &proc.pid.to_string()])
        .output()
        .map_err(|e| PortSafetyError::CommandFailed(e.to_string()))?;
    #[cfg(windows)]
    let output = Command::new("taskkill")
        .args(["/PID", &proc.pid.to_string(), "/T", "/F"])
        .output()
        .map_err(|e| PortSafetyError::CommandFailed(e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let msg = if stderr.is_empty() {
            format!("exit {}", output.status.code().unwrap_or(-1))
        } else {
            stderr
        };
        return Err(PortSafetyError::CommandFailed(msg));
    }
    Ok(())
}

/// Actions emitted by the utilities command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    Close,
    StopProcess(PortProcess),
    RefreshPort(u16),
    AddClipboardClip,
    ClearClips,
    BundlePasteDeck,
    InsertPasteDeck,
}

/// In-memory state for the `Cmd+K` / `Ctrl+K` utilities palette.
#[derive(Debug, Default, Clone)]
pub struct PaletteState {
    pub open: bool,
    pub query: String,
    pub port_query: Option<u16>,
    pub port_processes: Vec<PortProcess>,
    pub port_error: Option<String>,
    pub port_status: Option<String>,
    pub probing: bool,
    pub clips: Vec<ClipboardClip>,
    pub bundle: Option<PasteDeckBundle>,
}

impl PaletteState {
    pub fn reset_port_results(&mut self) {
        self.port_processes.clear();
        self.port_error = None;
        self.port_status = None;
        self.probing = false;
    }

    /// Updates query state and returns `Some(port)` when a new port probe should be launched.
    pub fn set_query(&mut self, query: String) -> Option<u16> {
        self.query = query;
        let next_port = parse_port_query(&self.query);
        if next_port != self.port_query {
            self.port_query = next_port;
            self.reset_port_results();
            if next_port.is_some() {
                self.probing = true;
            }
            return next_port;
        }
        None
    }

    /// Adds a clipboard clip to the deck and invalidates the previous Markdown preview.
    pub fn add_clip(&mut self, clip: ClipboardClip) {
        self.clips.push(clip);
        self.bundle = None;
    }

    /// Clears all collected clips and the previous Markdown preview.
    pub fn clear_clips(&mut self) {
        self.clips.clear();
        self.bundle = None;
    }

    /// Filters concealed and empty clips via `ks_code_core::utilities::bundle_paste_deck_markdown`.
    pub fn build_bundle(&mut self) -> PasteDeckBundle {
        let built = utilities::bundle_paste_deck_markdown(&self.clips);
        self.bundle = Some(built.clone());
        built
    }
}

/// Renders the `Cmd+K` / `Ctrl+K` utilities command palette overlay.
pub fn render_utilities_palette<F>(
    state: &PaletteState,
    input: &Entity<Field>,
    l: Language,
    c: Colors,
    on_action: F,
) -> Option<Stateful<Div>>
where
    F: Fn(PaletteAction, &mut Window, &mut App) + Clone + 'static,
{
    if !state.open {
        return None;
    }
    let show_paste = is_paste_deck_query(&state.query);
    let close_cb = on_action.clone();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .text_size(px(13.))
                .line_height(relative(COMPACT_LINE))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(c.text)
                .child(icon(Icon::Terminal, 14.0, c.accent))
                .child(l.t("palette.title")),
        )
        .child(
            div()
                .id("palette-close")
                .role(Role::Button)
                .aria_label(l.t("palette.close"))
                .focusable()
                .tab_stop(true)
                .p_1()
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(c.raised))
                .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                .on_click(move |_, window, cx| close_cb(PaletteAction::Close, window, cx))
                .child(icon(Icon::X, 14.0, c.subtle)),
        );

    let mut body = div().flex().flex_col().gap_2();

    if let Some(port) = state.port_query {
        let refresh_cb = on_action.clone();
        let port_title = l.with("palette.port.heading", "port", &port.to_string());
        let mut port_section = div()
            .id("palette-port-section")
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2p5()
            .rounded(px(8.))
            .border_1()
            .border_color(c.hairline)
            .bg(c.bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .line_height(relative(COMPACT_LINE))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c.text)
                            .child(port_title),
                    )
                    .child(
                        div()
                            .id("palette-port-refresh")
                            .role(Role::Button)
                            .aria_label(l.t("palette.port.refresh"))
                            .px_2()
                            .py_0p5()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c.border)
                            .text_size(px(11.5))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised).text_color(c.text))
                            .on_click(move |_, window, cx| {
                                refresh_cb(PaletteAction::RefreshPort(port), window, cx)
                            })
                            .child(l.t("palette.port.refresh")),
                    ),
            );

        if state.probing {
            port_section = port_section.child(
                div()
                    .text_size(px(12.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(l.with("palette.port.probing", "port", &port.to_string())),
            );
        } else if let Some(err) = &state.port_error {
            port_section = port_section.child(
                div()
                    .id("palette-port-error")
                    .role(Role::Status)
                    .text_size(px(12.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.warning)
                    .child(SharedString::from(err.clone())),
            );
        } else if state.port_processes.is_empty() {
            port_section = port_section.child(
                div()
                    .text_size(px(12.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(l.with("palette.port.empty", "port", &port.to_string())),
            );
        } else {
            let self_pid = std::process::id();
            for (idx, proc) in state.port_processes.iter().enumerate() {
                let proc_cb = on_action.clone();
                let proc_clone = proc.clone();
                let safety = utilities::is_safe_to_kill(proc, self_pid);
                let row_label: SharedString = format!(
                    "{} · PID {} · {} :{}",
                    if proc.command.is_empty() {
                        "unknown"
                    } else {
                        &proc.command
                    },
                    proc.pid,
                    proc.protocol,
                    proc.port
                )
                .into();
                let mut row = div()
                    .id(ElementId::Name(format!("palette-port-row-{idx}").into()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded(px(6.))
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.hairline)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .child(row_label),
                    );
                if safety.is_ok() {
                    let stop_label = l.t("palette.port.stop");
                    row = row.child(
                        div()
                            .id(ElementId::Name(format!("palette-port-stop-{idx}").into()))
                            .role(Role::Button)
                            .aria_label(stop_label.clone())
                            .focusable()
                            .tab_stop(true)
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.removed)
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.removed)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.removed_bg))
                            .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                            .on_click(move |_, window, cx| {
                                proc_cb(PaletteAction::StopProcess(proc_clone.clone()), window, cx)
                            })
                            .child(icon(Icon::Stop, 11.0, c.removed))
                            .child(stop_label),
                    );
                } else {
                    row = row.child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.warning)
                            .text_size(px(11.5))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.warning)
                            .child(l.t("palette.port.protected")),
                    );
                }
                port_section = port_section.child(row);
            }
        }
        if let Some(status) = &state.port_status {
            port_section = port_section.child(
                div()
                    .id("palette-port-status")
                    .role(Role::Status)
                    .text_size(px(12.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.added)
                    .child(SharedString::from(status.clone())),
            );
        }
        body = body.child(port_section);
    }

    if show_paste {
        let add_cb = on_action.clone();
        let clear_cb = on_action.clone();
        let bundle_cb = on_action.clone();
        let insert_cb = on_action;
        let clip_count = state.clips.len();

        let mut paste_section = div()
            .id("palette-paste-section")
            .flex()
            .flex_col()
            .gap_1p5()
            .p_2p5()
            .rounded(px(8.))
            .border_1()
            .border_color(c.hairline)
            .bg(c.bg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .text_size(px(12.5))
                            .line_height(relative(COMPACT_LINE))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(c.text)
                            .child(icon(Icon::Copy, 13.0, c.subtle))
                            .child(l.t("palette.paste.title")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.subtle)
                            .child(l.with("palette.paste.count", "count", &clip_count.to_string())),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(relative(COMPACT_LINE))
                    .text_color(c.subtle)
                    .child(l.t("palette.paste.about")),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .id("palette-paste-add")
                            .role(Role::Button)
                            .aria_label(l.t("palette.paste.add"))
                            .focusable()
                            .tab_stop(true)
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.border)
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.text)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised))
                            .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                            .on_click(move |_, window, cx| {
                                add_cb(PaletteAction::AddClipboardClip, window, cx)
                            })
                            .child(l.t("palette.paste.add")),
                    )
                    .child(
                        div()
                            .id("palette-paste-bundle")
                            .role(Role::Button)
                            .aria_label(l.t("palette.paste.bundle"))
                            .focusable()
                            .tab_stop(true)
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .bg(c.accent)
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.on_accent)
                            .cursor_pointer()
                            .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                            .on_click(move |_, window, cx| {
                                bundle_cb(PaletteAction::BundlePasteDeck, window, cx)
                            })
                            .child(l.t("palette.paste.bundle")),
                    )
                    .child(
                        div()
                            .id("palette-paste-clear")
                            .role(Role::Button)
                            .aria_label(l.t("palette.paste.clear"))
                            .focusable()
                            .tab_stop(true)
                            .px_2()
                            .py_1()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.border)
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised))
                            .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                            .on_click(move |_, window, cx| {
                                clear_cb(PaletteAction::ClearClips, window, cx)
                            })
                            .child(l.t("palette.paste.clear")),
                    ),
            );

        if let Some(bundle) = &state.bundle {
            let summary = l
                .t("palette.paste.summary")
                .replace("{included}", &bundle.included.to_string())
                .replace("{skipped}", &bundle.skipped_concealed.to_string());
            paste_section = paste_section.child(
                div()
                    .id("palette-paste-summary")
                    .role(Role::Status)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(if bundle.skipped_concealed > 0 {
                                c.warning
                            } else {
                                c.added
                            })
                            .child(SharedString::from(summary)),
                    )
                    .child(
                        div()
                            .id("palette-paste-insert")
                            .role(Role::Button)
                            .aria_label(l.t("palette.paste.insert"))
                            .focusable()
                            .tab_stop(true)
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(c.accent)
                            .text_size(px(12.))
                            .line_height(relative(COMPACT_LINE))
                            .text_color(c.accent)
                            .cursor_pointer()
                            .hover(|s| s.bg(c.raised))
                            .focus_visible(|s| s.shadow(focus_ring(c.accent)))
                            .on_click(move |_, window, cx| {
                                insert_cb(PaletteAction::InsertPasteDeck, window, cx)
                            })
                            .child(l.t("palette.paste.insert")),
                    ),
            );
        }

        body = body.child(paste_section);
    }

    Some(
        div()
            .id("utilities-palette")
            .role(Role::Dialog)
            .aria_label(l.t("palette.title"))
            .w_full()
            .max_w(px(520.))
            .flex()
            .flex_col()
            .gap_2p5()
            .p_3p5()
            .rounded(px(12.))
            .border_1()
            .border_color(c.border)
            .bg(c.surface)
            .child(header)
            .child(input.clone())
            .child(body),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_query_parses_valid_ports_and_rejects_invalid_inputs() {
        assert_eq!(parse_port_query(":3000"), Some(3000));
        assert_eq!(parse_port_query(" :8080 "), Some(8080));
        assert_eq!(parse_port_query(":1"), Some(1));
        assert_eq!(parse_port_query(":65535"), Some(65535));
        assert_eq!(parse_port_query(":0"), None);
        assert_eq!(parse_port_query(":65536"), None);
        assert_eq!(parse_port_query(":abc"), None);
        assert_eq!(parse_port_query("3000"), None);
        assert_eq!(parse_port_query(""), None);
    }

    #[test]
    fn paste_deck_query_matches_expected_keywords() {
        assert!(is_paste_deck_query(""));
        assert!(is_paste_deck_query("paste"));
        assert!(is_paste_deck_query("Deck"));
        assert!(is_paste_deck_query(":clip"));
        assert!(!is_paste_deck_query(":3000"));
    }

    #[test]
    fn safe_stop_refuses_system_self_and_protected_processes() {
        let self_pid = std::process::id();
        let pid_one = PortProcess {
            port: 3000,
            pid: 1,
            command: "launchd".into(),
            protocol: "TCP".into(),
        };
        assert_eq!(
            safe_stop_port_process(&pid_one, self_pid),
            Err(PortSafetyError::SystemPid(1))
        );

        let own = PortProcess {
            port: 3000,
            pid: self_pid,
            command: "ks-code".into(),
            protocol: "TCP".into(),
        };
        assert_eq!(
            safe_stop_port_process(&own, self_pid),
            Err(PortSafetyError::SelfPid(self_pid))
        );

        let launchd = PortProcess {
            port: 3000,
            pid: 4242,
            command: "launchd".into(),
            protocol: "TCP".into(),
        };
        assert!(matches!(
            safe_stop_port_process(&launchd, self_pid),
            Err(PortSafetyError::ProtectedProcess { pid: 4242, .. })
        ));
    }

    #[test]
    fn palette_state_bundles_non_concealed_clips_only() {
        let mut state = PaletteState::default();
        assert_eq!(state.set_query(":3000".into()), Some(3000));
        assert!(state.probing);
        assert_eq!(state.set_query(":3000".into()), None);
        assert_eq!(state.set_query("paste".into()), None);
        assert_eq!(state.port_query, None);
        assert!(!state.probing);

        state.add_clip(ClipboardClip {
            text: "let x = 42;".into(),
            label: Some("Snippet".into()),
            source_app: Some("Code".into()),
            format_tags: vec![],
            is_concealed_flag: false,
        });
        state.add_clip(ClipboardClip {
            text: "super-secret-password".into(),
            label: Some("Vault".into()),
            source_app: Some("Kavach Vault".into()),
            format_tags: vec!["org.nspasteboard.ConcealedType".into()],
            is_concealed_flag: false,
        });
        state.add_clip(ClipboardClip::plain("   "));

        let bundle = state.build_bundle();
        assert_eq!(bundle.included, 1);
        assert_eq!(bundle.skipped_concealed, 1);
        assert_eq!(bundle.skipped_empty, 1);
        assert!(bundle.markdown.contains("let x = 42;"));
        assert!(!bundle.markdown.contains("super-secret-password"));
    }
}
