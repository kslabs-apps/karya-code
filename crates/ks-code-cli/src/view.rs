//! Crisp terminal presentation for joined `karya` sessions (`Spec 28 §§4, 7`).
//!
//! Plain lines + fixed bottom status line (`project · model · Ask/Bypass · joined`).
//! Works cleanly across Agni Forge, Terminal, Ghostty, Warp, and Windows Terminal:
//! no mouse required, Devanagari/Hindi-safe grapheme wrapping, wide & narrow terminals,
//! and readable Light & Dark ANSI palettes (respecting `NO_COLOR`).

use std::io::{self, Write};

use ks_code_core::attention::Waiting;
use ks_code_core::door::DoorConversationSummary;
use ks_code_core::provider::plainly;
use ks_code_core::text::grapheme_boundary_offsets;
use ks_utility::theme::ThemeMode;

/// Terminal color palette choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Palette {
    Dark,
    Light,
    Plain,
}

impl Palette {
    /// Picks the best palette for the current terminal and app theme setting.
    pub fn detect(theme: ThemeMode, is_tty: bool) -> Self {
        if !is_tty || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
            return Palette::Plain;
        }
        match theme {
            ThemeMode::Dark => Palette::Dark,
            ThemeMode::Light => Palette::Light,
            ThemeMode::System => {
                // Common terminal hint: `COLORFGBG="fg;bg"`, where bg >= 8 (e.g. 15) is light.
                if let Ok(fgbg) = std::env::var("COLORFGBG")
                    && let Some(bg) = fgbg.rsplit(';').next().and_then(|s| s.parse::<u16>().ok())
                    && bg >= 7
                {
                    Palette::Light
                } else {
                    Palette::Dark
                }
            }
        }
    }

    pub fn bar_start(self) -> &'static str {
        match self {
            Palette::Dark => "\x1b[48;5;236m\x1b[38;5;252m",
            Palette::Light => "\x1b[48;5;254m\x1b[38;5;235m",
            Palette::Plain => "",
        }
    }

    pub fn accent(self) -> &'static str {
        match self {
            Palette::Dark => "\x1b[38;5;79m",
            Palette::Light => "\x1b[38;5;29m",
            Palette::Plain => "",
        }
    }

    pub fn warn(self) -> &'static str {
        match self {
            Palette::Dark => "\x1b[38;5;214m",
            Palette::Light => "\x1b[38;5;130m",
            Palette::Plain => "",
        }
    }

    pub fn dim(self) -> &'static str {
        match self {
            Palette::Dark => "\x1b[38;5;245m",
            Palette::Light => "\x1b[38;5;242m",
            Palette::Plain => "",
        }
    }

    pub fn bold(self) -> &'static str {
        match self {
            Palette::Plain => "",
            _ => "\x1b[1m",
        }
    }

    pub fn reset(self) -> &'static str {
        match self {
            Palette::Plain => "",
            _ => "\x1b[0m",
        }
    }
}

/// Best-effort terminal column width (defaults to 80, clamped to at least 24).
pub fn terminal_width() -> usize {
    std::env::var("COLUMNS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&w| w > 0)
        .unwrap_or(80)
        .max(24)
}

/// Counts extended grapheme clusters in `text`.
/// Keeps Devanagari conjuncts and combining matras counted as single visual units.
pub fn grapheme_count(text: &str) -> usize {
    grapheme_boundary_offsets(text).len().saturating_sub(1)
}

/// Truncates `text` to at most `max_cols` extended grapheme clusters without splitting Hindi akshars.
pub fn truncate_graphemes(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    let bounds = grapheme_boundary_offsets(text);
    let count = bounds.len().saturating_sub(1);
    if count <= max_cols {
        return text.to_owned();
    }
    if max_cols == 1 {
        return "…".into();
    }
    let end = bounds[max_cols - 1];
    format!("{}…", &text[..end])
}

/// Wraps `text` cleanly to `max_cols` extended grapheme clusters per line.
/// Never splits a UTF-8 codepoint or Devanagari akshar/matra.
pub fn wrap_lines(text: &str, max_cols: usize) -> Vec<String> {
    let width = max_cols.max(8);
    let mut out = Vec::new();
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            out.push(String::new());
            continue;
        }
        let bounds = grapheme_boundary_offsets(raw_line);
        let total = bounds.len().saturating_sub(1);
        if total <= width {
            out.push(raw_line.to_owned());
            continue;
        }
        let mut start_g = 0;
        while start_g < total {
            let max_end_g = (start_g + width).min(total);
            if max_end_g == total {
                out.push(raw_line[bounds[start_g]..bounds[total]].to_owned());
                break;
            }
            // Prefer breaking on whitespace inside the window so words stay intact.
            let mut break_g = None;
            for g in (start_g + 1..=max_end_g).rev() {
                let cluster = &raw_line[bounds[g - 1]..bounds[g]];
                if cluster == " " || cluster == "\t" {
                    break_g = Some(g);
                    break;
                }
            }
            match break_g {
                Some(g) => {
                    out.push(raw_line[bounds[start_g]..bounds[g - 1]].trim_end().to_owned());
                    start_g = g;
                    while start_g < total && &raw_line[bounds[start_g]..bounds[start_g + 1]] == " " {
                        start_g += 1;
                    }
                }
                None => {
                    out.push(raw_line[bounds[start_g]..bounds[max_end_g]].to_owned());
                    start_g = max_end_g;
                }
            }
        }
    }
    out
}

/// Formats the plain bottom status line text (`project · model · Ask/Bypass · joined`),
/// gracefully truncated on narrow terminals while preserving the trailing state label.
pub fn format_status_plain(project: &str, model: &str, trust: &str, state: &str, width: usize) -> String {
    let w = width.max(24);
    let clean_project = plainly(project);
    let clean_model = plainly(model);
    let clean_trust = plainly(trust);
    let clean_state = plainly(state);
    let full = format!("{clean_project} · {clean_model} · {clean_trust} · {clean_state}");
    if grapheme_count(&full) <= w {
        return full;
    }
    // Preserve state + trust first on narrow screens, trimming model/project cleanly.
    let tail = format!(" · {clean_trust} · {clean_state}");
    let tail_cols = grapheme_count(&tail);
    if tail_cols + 6 < w {
        let head_budget = w - tail_cols;
        let head = truncate_graphemes(&format!("{clean_project} · {clean_model}"), head_budget);
        return format!("{head}{tail}");
    }
    truncate_graphemes(&full, w)
}

/// Formats the styled bottom status bar padded to `width` columns for Light/Dark/Plain terminals.
pub fn format_status_bar(
    palette: Palette,
    project: &str,
    model: &str,
    trust: &str,
    state: &str,
    width: usize,
) -> String {
    let w = width.max(24);
    let plain = format_status_plain(project, model, trust, state, w.saturating_sub(2));
    if palette == Palette::Plain {
        return plain;
    }
    let used = grapheme_count(&plain) + 2;
    let pad = " ".repeat(w.saturating_sub(used));
    let trust_tinted = if trust.eq_ignore_ascii_case("bypass") {
        format!("{}{trust}{}", palette.warn(), palette.bar_start())
    } else {
        trust.to_owned()
    };
    let styled_plain = if plain.contains(&format!("· {trust} ·")) {
        plain.replacen(&format!("· {trust} ·"), &format!("· {trust_tinted} ·"), 1)
    } else {
        plain
    };
    format!("{} {styled_plain} {pad}{}", palette.bar_start(), palette.reset())
}

/// Draws the status line cleanly at the end of output (or fixed line when `raw_bar` is printed).
pub fn print_status_line(out: &mut impl Write, palette: Palette, project: &str, model: &str, trust: &str, state: &str, width: usize) -> io::Result<()> {
    let bar = format_status_bar(palette, project, model, trust, state, width);
    writeln!(out, "{bar}")?;
    out.flush()
}

/// Formats one row in the `karya` running/waiting conversation picker.
pub fn format_picker_row(index: usize, conv: &DoorConversationSummary, width: usize, palette: Palette) -> String {
    let dot = if conv.running {
        format!("{}●{}", palette.accent(), palette.reset())
    } else {
        format!("{}○{}", palette.dim(), palette.reset())
    };
    let waiting = if conv.waiting_count > 0 {
        format!(" {}[waiting {}]{}", palette.warn(), conv.waiting_count, palette.reset())
    } else {
        String::new()
    };
    let waiting_plain = if conv.waiting_count > 0 {
        format!(" [waiting {}]", conv.waiting_count)
    } else {
        String::new()
    };
    let title = if conv.title.is_empty() { "Untitled" } else { &conv.title };
    let clean_title = plainly(&title.replace('\n', " "));
    let clean_proj = plainly(&conv.project_name);
    let prefix_cols = format!("{index}. ● ").chars().count() + grapheme_count(&waiting_plain);
    let body_budget = width.saturating_sub(prefix_cols).max(12);
    let body = truncate_graphemes(&format!("{clean_proj} · {clean_title}"), body_budget);
    format!("{index}. {dot} {body}{waiting}")
}

/// Formats one waiting row for `karya waiting`.
pub fn format_waiting_row(index: usize, row: &Waiting, project_name: &str, wait_str: &str, palette: Palette) -> String {
    let reason = row.reason.word();
    let tag = if row.reason.is_blocking() {
        format!("{}{reason}{}", palette.warn(), palette.reset())
    } else {
        format!("{}{reason}{}", palette.dim(), palette.reset())
    };
    let stopped = if row.agent_stopped_waiting { " [agent stopped waiting]" } else { "" };
    format!(
        "{index}. {tag} | {} | {} ({wait_str}){stopped}",
        plainly(project_name),
        plainly(&row.sentence)
    )
}

/// Formats a compact one-line tool indicator for the live joined stream.
pub fn format_tool_line(name: &str, input: &str, width: usize, palette: Palette) -> String {
    let clean_input = plainly(&input.replace('\n', " "));
    let max_input = width.saturating_sub(name.chars().count() + 6).max(10);
    let short = truncate_graphemes(&clean_input, max_input);
    format!("{}  • {name}{} {}{short}{}", palette.accent(), palette.reset(), palette.dim(), palette.reset())
}

/// Formats a muted system/status notice line (e.g., "Answered on the Mac").
pub fn format_notice(text: &str, palette: Palette) -> String {
    format!("{}{}{}", palette.dim(), plainly(text), palette.reset())
}

/// Formats a pending question/permission card in the joined terminal view.
pub fn format_ask_card(waiting: &Waiting, width: usize, palette: Palette) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "{}{}{} {}",
        palette.warn(),
        waiting.reason.word(),
        palette.reset(),
        plainly(&waiting.sentence)
    ));
    if !waiting.detail.trim().is_empty() {
        for line in wrap_lines(&plainly(waiting.detail.trim()), width.saturating_sub(4)) {
            lines.push(format!("    {line}"));
        }
    }
    if !waiting.choices.is_empty() {
        let opts: Vec<String> = waiting
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| format!("[{}] {}", i + 1, plainly(&c.label)))
            .collect();
        for line in wrap_lines(&opts.join("  "), width.saturating_sub(2)) {
            lines.push(format!("  {line}"));
        }
    }
    lines.push(format_notice(
        "  Answer: /y allow · /a allow files · /n deny · or type choice number (Esc stops, Ctrl+C leaves)",
        palette,
    ));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ks_code_core::ledger::{ProjectId, ThreadId};

    #[test]
    fn wrap_and_truncate_preserve_devanagari_akshars() {
        let hindi = "हिन्दी टिप्पणी क्षत्रिय नमस्ते";
        let wrapped = wrap_lines(hindi, 10);
        assert!(wrapped.len() >= 2, "{wrapped:?}");
        // Rejoining non-empty lines never introduces replacement chars or splits UTF-8.
        for line in &wrapped {
            assert!(grapheme_count(line) <= 10, "{line:?}");
            assert!(!line.contains('\u{fffd}'));
        }
        let trunc = truncate_graphemes("कम्प्यूटर नमस्ते", 6);
        assert!(trunc.ends_with('…'));
        assert!(grapheme_count(&trunc) <= 6);
    }

    #[test]
    fn status_line_works_narrow_wide_light_and_dark() {
        let wide = format_status_plain("KS App", "claude/sonnet", "Ask", "joined", 80);
        assert_eq!(wide, "KS App · claude/sonnet · Ask · joined");

        let narrow = format_status_plain("Very Long Project Name", "claude/sonnet-4-5", "Bypass", "joined", 34);
        assert!(grapheme_count(&narrow) <= 34, "{narrow:?}");
        assert!(narrow.ends_with("Bypass · joined"), "expected state kept on narrow screen: {narrow:?}");

        let dark = format_status_bar(Palette::Dark, "KS", "claude/sonnet", "Bypass", "joined", 60);
        assert!(dark.contains("\x1b[48;5;236m") && dark.contains("\x1b[38;5;214m") && dark.ends_with("\x1b[0m"));

        let light = format_status_bar(Palette::Light, "KS", "claude/sonnet", "Ask", "joined", 60);
        assert!(light.contains("\x1b[48;5;254m") && light.ends_with("\x1b[0m"));

        let plain = format_status_bar(Palette::Plain, "KS", "claude/sonnet", "Ask", "joined", 60);
        assert!(!plain.contains('\x1b'));
    }

    #[test]
    fn picker_and_tool_lines_escape_control_chars() {
        let conv = DoorConversationSummary {
            thread_id: ThreadId("t1".into()),
            project_id: ProjectId("p1".into()),
            project_name: "Demo".into(),
            project_folder: Some("/tmp/demo".into()),
            title: "Build\x1b]0;evil\x07ok".into(),
            model: Some("fake/wide".into()),
            trust_label: "Ask".into(),
            running: true,
            waiting_count: 2,
            updated_ms: 1,
        };
        let row = format_picker_row(1, &conv, 80, Palette::Plain);
        assert!(!row.contains('\x1b') && row.contains("[waiting 2]"), "{row:?}");
        let tool = format_tool_line("Bash", "cargo\ntest", 80, Palette::Plain);
        assert!(tool.contains("• Bash cargo test"), "{tool:?}");
    }
}
