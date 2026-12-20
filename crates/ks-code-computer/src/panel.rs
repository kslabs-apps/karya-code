//! What the small window with Stop says, and when Esc means Stop. The window itself is the system's own
//! (`mac_panel.rs`, `win_panel.rs`).

use std::time::{Duration, Instant};

/// Is in every key and click that this program sends, so that its own Esc is none of the person's.
pub const MARK: usize = 0x4B41_5259;

const APART: Duration = Duration::from_millis(600);

/// Esc, and Esc again soon after it.
#[derive(Debug, Default)]
pub struct Twice(Option<Instant>);

impl Twice {
    /// A key of the person went down. Whether this was the second Esc.
    pub fn pressed(&mut self, escape: bool, at: Instant) -> bool {
        let second = escape && self.0.is_some_and(|first| at.saturating_duration_since(first) <= APART);
        self.0 = (escape && !second).then_some(at);
        second
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Hindi,
}

impl Language {
    pub fn stop(self) -> &'static str {
        match self {
            Language::English => "Stop",
            Language::Hindi => "रोकें",
        }
    }

    pub fn using(self, app: &str, hears_esc: bool) -> String {
        match self {
            _ if !hears_esc => self.using_only(app),
            Language::English => format!("Karya is using {app}. Esc twice stops it."),
            Language::Hindi => format!("Karya {app} चला रहा है। रोकने के लिए Esc दो बार दबाएँ।"),
        }
    }

    /// Where the system does not tell this program of keys, nothing is promised.
    fn using_only(self, app: &str) -> String {
        match self {
            Language::English => format!("Karya is using {app}. Press Stop to stop it."),
            Language::Hindi => format!("Karya {app} चला रहा है। रोकने के लिए \"रोकें\" दबाएँ।"),
        }
    }

    pub fn stopped(self) -> &'static str {
        match self {
            Language::English => "Stopped.",
            Language::Hindi => "रोक दिया।",
        }
    }

    pub fn may(self, apps: &str, actions: bool) -> String {
        match (self, actions) {
            (Language::English, false) => format!("May Karya read these apps until this answer ends? {apps}"),
            (Language::English, true) => format!("May Karya read these apps, click and type in them until this answer ends? {apps}"),
            (Language::Hindi, false) => format!("क्या Karya यह जवाब पूरा होने तक इन ऐप को पढ़ सकता है? {apps}"),
            (Language::Hindi, true) => format!("क्या Karya यह जवाब पूरा होने तक इन ऐप को पढ़ सकता है, उनमें क्लिक और टाइप कर सकता है? {apps}"),
        }
    }

    pub fn yes(self) -> &'static str {
        match self {
            Language::English => "Allow",
            Language::Hindi => "इजाज़त दें",
        }
    }

    pub fn no(self) -> &'static str {
        match self {
            Language::English => "Don't allow",
            Language::Hindi => "इजाज़त न दें",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_counts_only_twice_and_soon() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut keys = Twice::default();
        assert!(!keys.pressed(true, at(0)) && keys.pressed(true, at(600)));
        assert!(!keys.pressed(true, at(700)), "a third one begins anew");
        assert!(!keys.pressed(false, at(800)) && !keys.pressed(true, at(900)), "another key between them");
        assert!(!keys.pressed(true, at(1_501)));
    }
}
