use super::super::tests::{HasQuit, automatic, fake, lines, open_at, spoken, until, writing};
use super::super::updates_view::Step;
use crate::updates::tests::release_two;
use super::*;
use gpui::{TestAppContext, VisualTestContext};

type Opened<'a> = (Entity<Shell>, &'a mut VisualTestContext);

/// A window that notes that the app would end.
fn open(cx: &mut TestAppContext) -> Opened<'_> {
    let net = Arc::new(release_two());
    let (shell, cx) = open_at(cx, "1.0.0", net, Ledger::in_memory().unwrap(), fake(), automatic(false), None);
    shell.update_in(cx, |s, window, cx| {
        s.updating.updater.install = |_, _, _| Ok(crate::updates::Handed { said: "common.appUpdate.installing", quit_after: Duration::ZERO });
        s.updating.updater.quit = |cx| cx.set_global(HasQuit);
        window.activate_window();
        cx.notify();
    });
    cx.run_until_parked();
    (shell, cx)
}

fn has_quit(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(|_, cx| cx.has_global::<HasQuit>())
}

/// One look, as if everything had been finished for long.
fn look_later(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| {
        s.finished_long_ago();
        s.look_at_background(window, cx);
    });
}

fn away(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    shell.read_with(cx, |s, _| s.background.is_some())
}

#[gpui::test]
fn without_work_the_window_closes_and_the_app_ends(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    assert!(shell.update_in(cx, |s, window, cx| s.close_window(window, cx)));
    assert!(shell.read_with(cx, |s, _| s.ended && s.background.is_none()));
}

#[gpui::test]
fn an_answer_is_completed_after_the_window_was_closed_and_then_the_app_ends(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, None).unwrap();
        s.reload_sidebar();
        s.show(&thread, window, cx);
        assert!(s.begin("hello", &ModelRef::new("fake", "wide"), Mode::Quick, window, cx));
        assert!(!s.close_window(window, cx), "it stays while an answer runs");
        assert!(!s.ended && s.quit_prompt.is_none() && s.background.is_some());
    });
    until(&shell, cx, "the answer", |s| s.running.is_empty());
    assert!(lines(&shell, cx).last().unwrap().contains("test answer"), "{:?}", lines(&shell, cx));
    // Not at once: something may follow.
    shell.update_in(cx, |s, window, cx| s.look_at_background(window, cx));
    assert!(!has_quit(cx));
    look_later(&shell, cx);
    assert!(has_quit(cx) && shell.read_with(cx, |s, _| s.ended));
}

#[gpui::test]
fn the_app_stays_while_something_runs_or_the_person_came_back(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx));
    });
    look_later(&shell, cx);
    assert!(away(&shell, cx) && !has_quit(cx), "it still runs");
    // Hiding takes a moment: "in front" then is not a return.
    shell.update(cx, |s, _| s.background_activation(true));
    assert!(away(&shell, cx));
    shell.update(cx, |s, _| {
        s.background_activation(false);
        s.running.clear();
        s.background_activation(true);
    });
    assert!(!away(&shell, cx));
    look_later(&shell, cx);
    assert!(!has_quit(cx), "the person is back");
}

#[gpui::test]
fn text_that_was_not_sent_keeps_the_app(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        s.composer.update(cx, |f, cx| f.set("half a thought", cx));
        assert!(!s.close_window(window, cx));
        s.running.clear();
    });
    look_later(&shell, cx);
    assert!(!has_quit(cx));
    shell.update(cx, |s, cx| s.composer.update(cx, |f, cx| f.set("", cx)));
    look_later(&shell, cx);
    assert!(has_quit(cx));
}

#[gpui::test]
fn closing_twice_asks(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx) && s.quit_prompt.is_none());
        assert!(!s.close_window(window, cx) && s.quit_prompt.is_some());
        s.go_to_background(window, cx);
        assert!(s.quit_prompt.is_none() && s.background.is_some());
    });
}

#[gpui::test]
fn the_question_before_quitting_offers_the_background(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, _, cx| {
        writing(s);
        assert!(!s.request_quit(cx));
    });
    let said = spoken(cx);
    assert!(said.contains("Go on in the background") && said.contains("Keep going") && said.contains("Stop & Quit"), "{said}");
}

#[gpui::test]
fn an_update_waits_for_the_running_answer(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        s.look_for_updates(true, window, cx);
    });
    cx.run_until_parked();
    let said = spoken(cx);
    assert!(said.contains("Install when finished") && said.contains("Stop and install now") && said.contains("still working"), "{said}");
    shell.update_in(cx, |s, window, cx| s.install_update(false, window, cx));
    look_later(&shell, cx);
    assert!(!has_quit(cx));
    shell.update_in(cx, |s, window, cx| {
        assert!(s.running.len() == 1 && !s.ended && !s.updating.popup);
        s.running.clear();
        // A moment between two answers is not the end.
        s.updating.idle_since = None;
        s.look_at_background(window, cx);
        assert!(s.updating.work.is_none());
    });
    look_later(&shell, cx);
    until(&shell, cx, "the hand-over", |s| matches!(s.updating.step, Step::Handed(_)));
    assert!(has_quit(cx));
}

#[gpui::test]
fn an_answer_that_begins_during_the_download_is_not_cut_off(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        s.install_update(false, window, cx);
        assert!(s.updating.work.is_some());
        writing(s);
    });
    until(&shell, cx, "the end of the download", |s| s.updating.work.is_none());
    assert!(shell.read_with(cx, |s, _| s.updating.when_finished && !s.ended && s.running.len() == 1));
    assert!(!has_quit(cx));
}

#[gpui::test]
fn stop_and_install_now_ends_the_answers(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        s.install_update(true, window, cx);
    });
    until(&shell, cx, "the hand-over", |s| matches!(s.updating.step, Step::Handed(_)));
    assert!(shell.read_with(cx, |s, _| s.running.is_empty() && s.ended));
}

#[gpui::test]
fn a_chat_that_was_cut_off_goes_on_once(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let model = ModelRef::new("fake", "wide");
    shell.update_in(cx, |s, window, cx| {
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, Some(model.clone())).unwrap();
        let turn = s.ledger.begin_turn(&thread, "build it", &model, Mode::Quick).unwrap();
        s.ledger.end_turn(&thread, &turn, &model, "half", TurnOutcome::Interrupted, "").unwrap();
        s.reload_sidebar();
        s.show(&thread, window, cx);
        assert!(s.is_cut_off() && s.running.is_empty(), "never by itself");
    });
    shell.update_in(cx, |s, window, cx| {
        s.continue_cut_off(window, cx);
        assert_eq!(s.running.len(), 1);
        s.continue_cut_off(window, cx);
    });
    until(&shell, cx, "the answer", |s| s.running.is_empty());
    let all = lines(&shell, cx);
    assert_eq!(all.iter().filter(|l| l.starts_with("The app closed before your last answer")).count(), 1, "{all:?}");
    assert!(shell.read_with(cx, |s, _| !s.is_cut_off()));
}

#[gpui::test]
fn a_question_waits_while_the_window_is_away(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, None).unwrap();
        s.reload_sidebar();
        s.show(&thread, window, cx);
        assert!(s.begin("/ask", &ModelRef::new("fake", "wide"), Mode::Build, window, cx));
        assert!(!s.close_window(window, cx));
    });
    until(&shell, cx, "the question", |s| s.open_turn().is_some_and(|t| t.asked().is_some()));
    look_later(&shell, cx);
    shell.read_with(cx, |s, _| {
        assert!(s.open_turn().is_some_and(|t| t.asked().is_some()), "nobody answers it but the person");
        assert!(s.background.is_some() && !s.ended);
        assert!(s.awake.is_none(), "the computer may sleep while only the person is waited for");
    });
    assert!(!has_quit(cx));
    // Nothing else could say it when the notices are off: the window comes back.
    shell.update_in(cx, |s, window, cx| {
        s.settings.notices_off = true;
        s.look_at_background(window, cx);
        assert!(s.background.is_none() && s.running.len() == 1);
    });
}

/// Windows leaves the only open window active while it is minimised, and says nothing when it comes back.
#[gpui::test]
fn minimised_is_away_even_when_the_system_calls_it_active(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx));
    });
    MINIMISED.set(true);
    shell.update_in(cx, |s, window, cx| s.look_around(window, cx));
    shell.update_in(cx, |s, window, _| {
        assert!(window.is_window_active() && s.background.is_some());
        assert!(!s.window_focused, "so the notices come");
        s.running.clear();
    });
    MINIMISED.set(false);
    look_later(&shell, cx);
    assert!(!away(&shell, cx) && !has_quit(cx), "the person is back");
}
