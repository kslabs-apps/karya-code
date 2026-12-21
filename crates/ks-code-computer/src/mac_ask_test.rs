//! The first look at an app with Ask First. Nothing here makes the real system ask.

use std::cell::Cell;

use super::*;

const NOT: Fault = Fault::NotPermitted(Need::Look);

// issue: CD-025
#[test]
fn with_ask_first_the_system_is_made_to_ask_and_the_look_is_made_again() {
    // The system says no until the person answered its question, which comes only when it is made to ask.
    let (asked, looks) = (Cell::new(false), Cell::new(0));
    let look = || {
        looks.set(looks.get() + 1);
        if asked.get() && looks.get() > 3 { Ok("windows") } else { Err(NOT) }
    };
    let found = asking(look, || asked.set(true), Duration::from_secs(5), Duration::from_millis(1));
    assert_eq!((found, looks.get()), (Ok("windows"), 4));
}

// issue: CD-025
#[test]
fn an_allowed_app_is_not_asked_about_and_another_fault_is_not_a_reason_to_ask() {
    for first in [Ok("windows"), Err(Fault::Gone), Err(Fault::System("the app does not answer".into()))] {
        let (asked, looks) = (Cell::new(false), Cell::new(0));
        let found = asking(
            || {
                looks.set(looks.get() + 1);
                first.clone()
            },
            || asked.set(true),
            Duration::from_secs(5),
            Duration::from_millis(1),
        );
        assert_eq!((found, asked.get(), looks.get()), (first, false, 1));
    }
}

// issue: CD-025
#[test]
fn without_an_answer_the_refusal_stands_after_the_wait() {
    let asked = Cell::new(0);
    let start = Instant::now();
    let found: Result<(), Fault> = asking(|| Err(NOT), || asked.set(asked.get() + 1), Duration::from_millis(60), Duration::from_millis(5));
    assert_eq!((found, asked.get()), (Err(NOT), 1));
    assert!(start.elapsed() >= Duration::from_millis(60) && start.elapsed() < Duration::from_secs(5));
}

// issue: CD-025
#[test]
fn outside_of_its_app_the_system_is_never_made_to_ask() {
    // Without the window of its own, a refused look is said at once: the system would ask for whoever started it.
    let mut mac = Mac::new(None).unwrap();
    let app = App { pid: std::process::id(), id: "com.example.nothing".into(), name: "Nothing".into(), elevated: false, browser: false };
    let start = Instant::now();
    let _ = mac.windows(&app);
    assert!(mac.system_asked.is_empty() && start.elapsed() < SYSTEM_QUESTION);
}
