//! The page of Connected Computers alone, in a window of its own (CD-142).

use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::updates::tests::{Answers, KEY};

/// Only the page, as the settings' own layout will show it.
struct Page(Entity<Shell>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Look { language: l, colors: c } = *cx.global::<Look>();
        self.0.update(cx, |s, cx| div().size_full().child(s.connected_computers_page(l, c, cx)))
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(crate::app::bind_keys);
    let mut trust = crate::updates::trust();
    trust.public_keys = vec![KEY.into()];
    let folder = std::env::temp_dir().join(format!("ks-code-connected-page-{}", std::process::id()));
    let net: Arc<Answers> = Default::default();
    let updater = Updater { net, version: "0.0.0", platform: Some(ks_utility::app_update::Platform::MacosArm64), trust, folder, install: crate::updates::install, quit: |cx| cx.quit() };
    let mut shell = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let made = cx.new(|cx| Shell::new(Ledger::in_memory().unwrap(), Providers::new(vec![]), updater, on(), None, Language::English, window, cx));
        shell = Some(made.clone());
        Page(made)
    });
    (shell.unwrap(), cx)
}

/// Turned on: the page shows pairing only then.
fn on() -> Settings {
    Settings { connected: crate::settings::ConnectedSwitch { on: true, tailscale: false }, ..Settings::default() }
}

fn spoken(cx: &mut VisualTestContext) -> String {
    cx.simulate_accessibility_activation();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        window.debug_a11y_tree_json().unwrap()
    })
}

fn computer(n: u8, name: &str) -> Paired {
    Paired { key: Bytes32([n; 32]), name: name.to_owned().into(), connected: n == 1, written_here: 2, written_there: 1, shared: Vec::new() }
}

// issue: CD-142
#[gpui::test]
fn pairing_with_a_pin_is_shown_and_asked_for(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let shown = spoken(cx);
    assert!(shown.contains("Paired computers: 0 of 8") && shown.contains("No computer is paired yet.") && shown.contains("Connect a computer"), "{shown}");
    assert!(!shown.contains("PIN:"), "no PIN before it is asked for");

    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::OpenPairing, cx));
    shell.update(cx, |s, cx| {
        s.connected.pairing = Pairing::Showing { pin: "042117".into(), address: "mac.local:7531".into() };
        cx.notify();
    });
    let shown = spoken(cx);
    assert!(shown.contains("PIN: 042117") && shown.contains("Address: mac.local:7531") && shown.contains("2 minutes"), "{shown}");

    shell.update(cx, |s, cx| {
        s.connected.pairing = Pairing::Agree { number: 7, name: "Office PC".into(), signs: "1a2b 3c4d 5e6f 7a8b 9c0d".into() };
        cx.notify();
    });
    let shown = spoken(cx);
    assert!(shown.contains("Pair with Office PC?") && shown.contains("1a2b 3c4d 5e6f 7a8b 9c0d") && shown.contains("Same signs: pair"), "{shown}");
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::Agreed { number: 7, yes: true }, cx));

    for (why, claimed, said) in [(PairingTrouble::WrongPin, true, "The computer there says: the PIN was wrong."), (PairingTrouble::TimeOver, false, "Pairing did not work: the 2 minutes are over.")] {
        shell.update(cx, |s, cx| {
            s.connected.pairing = Pairing::Failed { why, claimed };
            cx.notify();
        });
        assert!(spoken(cx).contains(said), "{said}");
    }
    let asks = shell.read_with(cx, |s, _| s.connected.asks.clone());
    assert_eq!(asks, [ConnectedAsk::OpenPairing, ConnectedAsk::Agreed { number: 7, yes: true }]);
}

#[gpui::test]
fn a_pin_of_another_computer_is_typed_and_checked(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update(cx, |s, cx| s.open_join(cx));
    shell.update(cx, |s, cx| {
        let fields = s.connected.join.as_ref().unwrap();
        let (address, pin) = (fields.address.clone(), fields.pin.clone());
        address.update(cx, |f, cx| f.set(" mac.local ", cx));
        pin.update(cx, |f, cx| f.set("12345", cx));
        s.join_typed(cx);
    });
    assert!(spoken(cx).contains("Type the address and the 6 digits of the PIN."));
    shell.update(cx, |s, cx| {
        let pin = s.connected.join.as_ref().unwrap().pin.clone();
        pin.update(cx, |f, cx| f.set("123 456", cx));
        s.join_typed(cx);
    });
    shell.read_with(cx, |s, cx| {
        assert_eq!(s.connected.asks, [ConnectedAsk::Join { address: "mac.local".into(), pin: "123456".into() }]);
        assert_eq!(s.connected.pairing, Pairing::Joining);
        assert_eq!(s.connected.join.as_ref().unwrap().pin.read(cx).text(), "", "the PIN does not stay in the field");
    });
    assert!(spoken(cx).contains("Connecting"));
    assert_eq!(read_pin("12a456"), None);
    assert_eq!(read_pin("1234567"), None);
}

#[gpui::test]
fn at_most_eight_are_listed_with_who_writes_and_one_is_revoked_at_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update(cx, |s, cx| {
        s.connected.computers = (1..=MOST_COMPUTERS as u8).map(|n| computer(n, &format!("Computer {n}"))).collect();
        cx.notify();
    });
    let shown = spoken(cx);
    assert!(shown.contains("Paired computers: 8 of 8") && shown.contains("8 computers are paired. Revoke one to pair another."), "{shown}");
    assert!(!shown.contains("Connect a computer") && !shown.contains("Type a PIN from another computer"), "no ninth");
    assert!(shown.contains("Its threads that you write in here: 2") && shown.contains("Your threads that are written in there: 1"));
    assert!(shown.contains("Not connected") && shown.contains("Revoke Computer 3"));

    shell.update(cx, |s, cx| {
        s.connected.revoking = Some(Bytes32([3; 32]));
        cx.notify();
    });
    assert!(spoken(cx).contains("Revoke Computer 3 now? It is cut off at once"));
    shell.update(cx, |s, cx| s.connected_ask(ConnectedAsk::Revoke(Bytes32([3; 32])), cx));
    let shown = spoken(cx);
    assert!(!shown.contains("Computer 3") && shown.contains("Paired computers: 7 of 8") && shown.contains("Connect a computer"), "{shown}");
    assert_eq!(shell.read_with(cx, |s, _| s.connected.asks.clone()), [ConnectedAsk::Revoke(Bytes32([3; 32]))]);
}

#[test]
fn every_text_is_in_both_languages_and_hindi_says_ijazat() {
    let keys: Vec<String> = serde_json::from_str::<std::collections::BTreeMap<String, String>>(include_str!("../lang/en.json")).unwrap().into_keys().filter(|k| k.starts_with("connected.")).collect();
    assert!(keys.len() > 30);
    for key in &keys {
        let (en, hi) = (Language::English.t(key), Language::Hindi.t(key));
        assert!(en.as_ref() != key.as_str() && hi.as_ref() != key.as_str() && en != hi || key.ends_with(".example") || key == "connected.pin", "{key}");
        assert!(!hi.contains("अनुमति"), "{key}");
    }
    assert!(Language::Hindi.t("connected.revoke.now").contains("इजाज़त"));
}
