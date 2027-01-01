//! The system's part of the live pill: a status item in the macOS menu bar (`mac_pill.m`, no new crate) and a
//! tray icon on Windows (`win_pill.rs`). Called only on the window's thread. A click is not answered here: it
//! is kept until the window asks with [`take_clicked`].

/// A line of the pill's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Heading(String),
    /// Read-only status or AI quota/reset line (never triggers an action or network call).
    Status(String),
    /// A chat to bring to the front; an empty id only opens the app.
    Chat { thread: String, label: String },
    Line,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// "2 running · 1 waiting for you".
    pub title: String,
    /// Optional compact read-only quota/speed line for tooltip & VoiceOver.
    pub quota: Option<String>,
    /// The chat that one click brings to the front; empty: only the app.
    pub front: String,
    pub entries: Vec<Entry>,
}

/// The menu as lines of `kind`, id and label, which is all that goes to Objective-C.
pub fn lines(entries: &[Entry]) -> String {
    let clean = |s: &str| {
        s.chars()
            .filter(|c| !matches!(*c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
            .map(|c| if matches!(c, '\t' | '\n' | '\r' | '\0') { ' ' } else { c })
            .collect::<String>()
    };
    let line = |e: &Entry| match e {
        Entry::Heading(label) => format!("h\t\t{}", clean(label)),
        Entry::Status(label) => format!("s\t\t{}", clean(label)),
        Entry::Chat { thread, label } => format!("c\t{}\t{}", clean(thread), clean(label)),
        Entry::Line => "-\t\t".into(),
    };
    entries.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// Shows or changes the pill; `None` removes it.
pub fn show(view: Option<&View>) {
    #[cfg(target_os = "macos")]
    crate::mac_pill::show(view);
    #[cfg(windows)]
    crate::win_pill::show(view);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = view;
}

/// The chat of the next click: `Some(None)` only opens the app, `None` means that nothing was clicked.
pub fn take_clicked() -> Option<Option<String>> {
    #[cfg(target_os = "macos")]
    return crate::mac_pill::take_clicked();
    #[cfg(windows)]
    return crate::win_pill::take_clicked();
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_goes_over_as_one_line_per_entry() {
        let entries = [
            Entry::Heading("Running".into()),
            Entry::Status("Quota: $1.20 / $5.00\t\u{202e}".into()),
            Entry::Chat { thread: "t1".into(), label: "a\tb\nc".into() },
            Entry::Line,
        ];
        assert_eq!(lines(&entries), "h\t\tRunning\ns\t\tQuota: $1.20 / $5.00 \nc\tt1\ta b c\n-\t\t");
    }
}
