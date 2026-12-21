//! What the person said yes to. Each holds for exactly one call of one answer, once, for a moment, and only while
//! the app that brought it is there.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::lock;
use crate::message::Call;

/// From the person's yes to the call: the provider's program only has to pass it on.
pub const FOR: Duration = Duration::from_secs(10);
const MOST: usize = 16;

struct One {
    number: u64,
    answer: String,
    call: Call,
    until: Instant,
}

#[derive(Default)]
pub struct Approvals(Mutex<(u64, Vec<One>)>);

impl Approvals {
    /// `None` when there are too many already.
    pub fn add(&self, answer: String, call: Call, until: Instant) -> Option<u64> {
        let mut all = lock(&self.0);
        if answer.is_empty() || all.1.len() >= MOST {
            return None;
        }
        all.0 += 1;
        let number = all.0;
        all.1.push(One { number, answer, call, until });
        Some(number)
    }

    /// Whether this call was approved, which it is not any more then.
    pub fn take(&self, answer: &str, call: &Call) -> bool {
        let all = &mut lock(&self.0).1;
        let now = Instant::now();
        all.iter().position(|o| o.until > now && o.answer == answer && o.call == *call).map(|at| all.remove(at)).is_some()
    }

    pub fn has(&self, number: u64) -> bool {
        lock(&self.0).1.iter().any(|o| o.number == number)
    }

    pub fn drop(&self, number: u64) {
        lock(&self.0).1.retain(|o| o.number != number);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_holds_once_for_this_call_of_this_answer_and_for_a_moment() {
        let all = Approvals::default();
        let click = |label: &str| Call::Click { tab: 1, site: "https://a.example".into(), target: 2, label: label.into(), which: None };
        let later = Instant::now() + Duration::from_secs(60);
        let number = all.add("a".into(), click("Save"), later).unwrap();
        assert!(!all.take("b", &click("Save")) && !all.take("", &click("Save")) && !all.take("a", &click("Send")) && !all.take("a", &Call::Tabs {}));
        assert!(all.has(number) && all.take("a", &click("Save")) && !all.has(number));
        assert!(!all.take("a", &click("Save")), "a second time");
        all.add("a".into(), click("Save"), Instant::now()).unwrap();
        assert!(!all.take("a", &click("Save")), "too late");
        let gone = all.add("a".into(), click("Send"), later).unwrap();
        all.drop(gone);
        assert!(!all.take("a", &click("Send")), "the app has gone");
        assert!(all.add(String::new(), click("Send"), later).is_none());
        while all.add("a".into(), Call::Tabs {}, later).is_some() {}
        assert_eq!(lock(&all.0).1.len(), MOST);
    }
}
