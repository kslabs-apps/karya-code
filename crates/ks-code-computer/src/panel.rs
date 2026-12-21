//! What the small window with Stop says, and when Esc means Stop. The window itself is the system's own
//! (`mac_panel.rs`, `win_panel.rs`).

use std::time::{Duration, Instant};

use crate::picture::Rect;
use crate::text::shown;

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

fn shared(a: &Rect, b: &Rect) -> f64 {
    let side = |a: f64, long_a: f64, b: f64, long_b: f64| ((a + long_a).min(b + long_b) - a.max(b)).max(0.0);
    side(a.x, a.width, b.x, b.width) * side(a.y, a.height, b.y, b.height)
}

/// Whether one of the windows in front of it lies over any part of it. One that lets clicks through counts too: the
/// person sees that one, not Stop.
pub fn covered(mine: &Rect, above: &[Rect]) -> bool {
    !(mine.width > 0.0 && mine.height > 0.0) || above.iter().any(|a| shared(mine, a) > 0.0)
}

/// The screen on which most of a window is; the first one when it is on none.
pub fn screen_of(window: &Rect, screens: &[Rect]) -> usize {
    let parts = screens.iter().map(|s| shared(window, s)).enumerate();
    parts.fold((0, 0.0), |best, (n, part)| if part > best.1 { (n, part) } else { best }).0
}

/// How long ago a click on Allow may have ended when the button hears of it.
const FRESH: Duration = Duration::from_secs(1);

/// What came with a press of Allow.
#[derive(Debug, Clone, Copy)]
pub struct Press {
    /// The left button went up, which is how a click ends: not a key, and not a press through accessibility, which
    /// any program with that permission can make.
    pub click: bool,
    /// In this window, on the button itself.
    pub on_it: bool,
    /// The program that sent the click, as the system wrote it down; 0 for the mouse or the trackpad. A program cannot
    /// change it: the system puts its own number there.
    pub from: i64,
    /// That program is the system's own remote control (Screen Sharing), where a person who signed in clicks.
    pub remote: bool,
    pub age: Duration,
}

impl Press {
    /// Whether a person's hand gave it. Any program with the permission for keys and the mouse can send clicks, and so
    /// say yes to a helper that it started itself (CD-028).
    pub fn by_hand(&self) -> bool {
        self.click && self.on_it && (self.from == 0 || self.remote) && self.age <= FRESH
    }
}

/// More than these are not asked about at once: the person has to see each one that is allowed.
pub const MOST_APPS: usize = 8;

/// The rows of the question, a name and an id for each app. An error when they do not all fit.
pub fn rows(apps: &[(String, String)]) -> Result<Vec<(String, String)>, String> {
    if apps.len() > MOST_APPS {
        return Err(format!("{} apps are chosen, and the person can be asked about {MOST_APPS} at once. Fewer have to be chosen in Karya Code.", apps.len()));
    }
    // An id is never cut: that is what tells one app from another.
    if let Some((_, id)) = apps.iter().find(|(_, id)| id.chars().count() > 80) {
        return Err(format!("the id {} is too long to be shown to the person", shown(id, 80)));
    }
    Ok(apps.iter().map(|(name, id)| (shown(name, 40), shown(id, 80))).collect())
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

    /// When Esc was promised, and is heard no more.
    pub fn only_the_button(self) -> &'static str {
        match self {
            Language::English => "Esc does not work now. Press Stop to stop Karya.",
            Language::Hindi => "अभी Esc काम नहीं कर रहा। Karya को रोकने के लिए \"रोकें\" दबाएँ।",
        }
    }

    pub fn stopped(self) -> &'static str {
        match self {
            Language::English => "Stopped.",
            Language::Hindi => "रोक दिया।",
        }
    }

    pub fn may(self, actions: bool) -> &'static str {
        match (self, actions) {
            (Language::English, false) => "May Karya read these apps until this answer ends?",
            (Language::English, true) => "May Karya read these apps, click and type in them until this answer ends?",
            (Language::Hindi, false) => "क्या Karya यह जवाब पूरा होने तक इन ऐप को पढ़ सकता है?",
            (Language::Hindi, true) => "क्या Karya यह जवाब पूरा होने तक इन ऐप को पढ़ सकता है, उनमें क्लिक और टाइप कर सकता है?",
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

    #[test]
    fn stop_counts_as_covered_by_any_part_of_a_window_over_it() {
        let rect = |x, y, width, height| Rect { x, y, width, height };
        let mine = rect(100.0, 10.0, 440.0, 72.0);
        assert!(!covered(&mine, &[]) && !covered(&mine, &[rect(0.0, 0.0, 100.0, 1000.0), rect(0.0, 82.0, 2000.0, 900.0), rect(200.0, 20.0, 0.0, 0.0)]));
        assert!(covered(&mine, &[rect(0.0, 0.0, 2000.0, 1000.0)]) && covered(&mine, &[rect(539.0, 81.0, 10.0, 10.0)]));
        assert!(covered(&Rect::default(), &[]), "one that has no size is not seen");
    }

    #[test]
    fn stop_is_on_the_screen_of_the_app() {
        let rect = |x, y, width, height| Rect { x, y, width, height };
        let screens = [rect(0.0, 0.0, 1000.0, 800.0), rect(1000.0, 0.0, 2000.0, 1200.0), rect(-900.0, 0.0, 900.0, 800.0)];
        let of = |window| screen_of(&window, &screens);
        assert_eq!((of(rect(10.0, 10.0, 500.0, 500.0)), of(rect(800.0, 10.0, 600.0, 500.0)), of(rect(-500.0, 10.0, 600.0, 500.0)), of(rect(9000.0, 0.0, 10.0, 10.0))), (0, 1, 2, 0));
    }

    #[test]
    fn every_app_is_in_the_question_or_there_is_none() {
        let app = |n: usize| (format!("App {n}"), format!("com.example.app{n}"));
        let all: Vec<_> = (0..MOST_APPS).map(app).collect();
        assert_eq!(rows(&all).unwrap(), all);
        assert!(rows(&(0..=MOST_APPS).map(app).collect::<Vec<_>>()).is_err());
        assert!(rows(&[("A".into(), "x".repeat(81))]).is_err());
        let (name, id) = rows(&[("Notes\nBank \u{202e}x".into(), "a.b".into())]).unwrap().remove(0);
        assert!(!name.contains(['\n', '\u{202e}']) && id == "a.b", "{name}");
    }
}
