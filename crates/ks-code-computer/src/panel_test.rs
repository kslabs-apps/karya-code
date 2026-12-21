//! Who may say yes in the question of the window.

use std::time::Duration;

use crate::panel::Press;

// issue: CD-028
#[test]
fn only_a_click_of_a_hand_on_allow_is_a_yes() {
    let hand = Press { click: true, on_it: true, from: 0, remote: false, age: Duration::from_millis(30) };
    assert!(hand.by_hand());
    assert!(Press { from: 0, remote: true, ..hand }.by_hand() && Press { from: 812, remote: true, ..hand }.by_hand(), "Screen Sharing");
    assert!(!Press { from: 4242, ..hand }.by_hand(), "a click that another program sent");
    assert!(!Press { from: -1, ..hand }.by_hand(), "an event without a sender");
    assert!(!Press { click: false, ..hand }.by_hand(), "a key, or a press through accessibility");
    assert!(!Press { on_it: false, ..hand }.by_hand(), "a click elsewhere");
    assert!(!Press { age: Duration::from_millis(1_001), ..hand }.by_hand(), "an old click while accessibility presses");
}
