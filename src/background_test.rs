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
        s.updating.updater.install = |_, _, _| Ok(crate::updates::Handed { said: "common.appUpdate.installing", why: None, quit_after: Duration::ZERO });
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

/// Hiding has worked. The window of a test cannot do it itself.
fn hide(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    cx.deactivate_window();
    shell.update_in(cx, |s, window, cx| s.look_around(window, cx));
}

/// An update is found, and the window waits for a choice.
fn find_update(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
    shell.update_in(cx, |s, window, cx| s.look_for_updates(true, window, cx));
    cx.run_until_parked();
}

fn consent(s: &mut Shell, thread: &str) -> Telling {
    let project = s.ledger.add_project("asks", None).unwrap();
    Telling { thread: ThreadId(thread.into()), project, provider: ("p".into(), "P".into()), question: "q".into(), model: ModelRef::new("fake", "wide"), mode: Mode::Quick, handover: None }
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
    hide(&shell, cx);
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
    hide(&shell, cx);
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
    assert!(said.contains("Install when finished") && said.contains("Stop and install now") && said.contains("Work is still running or waits for you"), "{said}");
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
    hide(&shell, cx);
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

#[gpui::test]
fn the_app_never_ends_before_the_eyes_of_the_person(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx));
        assert!(!s.window_focused, "a notice comes, also when the answer ends at once");
        s.running.clear();
    });
    // Back, or never away, before anybody noticed that it was gone.
    look_later(&shell, cx);
    look_later(&shell, cx);
    assert!(!has_quit(cx));
    shell.update_in(cx, |s, window, cx| {
        s.background.as_mut().unwrap().since = Instant::now().checked_sub(HIDING).unwrap();
        s.look_at_background(window, cx);
        assert!(s.background.is_none(), "still in front: the person is there");
    });
}

#[gpui::test]
fn a_click_on_a_notice_comes_before_the_end(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx));
        s.running.clear();
    });
    hide(&shell, cx);
    shell.update_in(cx, |s, window, cx| {
        s.finished_long_ago();
        s.drain_clicked_thread(None, window, cx);
        s.look_at_background(window, cx);
        assert!(s.background.is_none() && !s.ended);
    });
    assert!(!has_quit(cx));
}

#[gpui::test]
fn questions_outside_of_the_needs_you_list_keep_the_app(cx: &mut TestAppContext) {
    type Put = fn(&mut Shell, Telling);
    type Take = fn(&mut Shell);
    let kinds: [(Put, Take); 3] = [
        (|s, t| s.telling = Some(t), |s| s.telling = None),
        (|s, t| drop(s.background_consents.insert("a".into(), t)), |s| s.background_consents.clear()),
        (|s, t| drop(s.rules_pending.insert("a".into(), (t.project.clone(), Default::default(), t))), |s| s.rules_pending.clear()),
    ];
    let (shell, cx) = open(cx);
    find_update(&shell, cx);
    for (put, take) in kinds {
        shell.update_in(cx, |s, window, cx| {
            writing(s);
            s.settings.notices_off = false;
            s.install_update(false, window, cx);
            assert!(!s.close_window(window, cx));
        });
        hide(&shell, cx);
        let unread = shell.update(cx, |s, _| {
            s.running.clear();
            let t = consent(s, "a");
            put(s, t);
            s.unread_done
        });
        look_later(&shell, cx);
        look_later(&shell, cx);
        shell.update_in(cx, |s, window, cx| {
            assert!(s.background.is_some() && !s.ended && s.updating.when_finished && s.updating.work.is_none());
            assert_eq!(s.unread_done, unread + 1, "said once");
            s.settings.notices_off = true;
            s.look_at_background(window, cx);
            assert!(s.background.is_none(), "only the window can say it now");
            take(s);
            s.not_now(window, cx);
        });
        cx.run_until_parked();
    }
    assert!(!has_quit(cx));
}

#[gpui::test]
fn work_beside_the_answers_counts(cx: &mut TestAppContext) {
    type Set = fn(&mut Shell);
    let kinds: [(Set, Set); 4] = [
        (|s| s.reviews_to_come = 1, |s| s.reviews_to_come = 0),
        (|s| s.codesweep_runs.push(Default::default()), |s| s.codesweep_runs.clear()),
        (|s| s.extensions.doing = Some((crate::extensions::Kind::Voice, extensions_view::Doing::Fetching)), |s| s.extensions.doing = None),
        (|s| drop(s.running_own_command.insert("a".into(), ("sleep 10".into(), Default::default()))), |s| s.running_own_command.clear()),
    ];
    let (shell, cx) = open(cx);
    for (begin, stop) in kinds {
        shell.update_in(cx, |s, window, cx| {
            begin(s);
            assert!(!s.close_window(window, cx) && s.awake.is_some());
            s.finished_long_ago();
            s.look_at_background(window, cx);
            assert!(s.background.take().is_some() && !s.ended);
            stop(s);
            assert!(!s.works());
        });
    }
}

#[gpui::test]
fn a_message_that_stayed_in_the_queue_keeps_the_app_but_is_no_work(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        writing(s);
        assert!(!s.close_window(window, cx));
        s.running.clear();
        s.message_queue.push("a", "later".into(), crate::queue_view::QueueKind::NextStep, false).unwrap();
        assert!(!s.works() && s.unsent(cx));
    });
    hide(&shell, cx);
    look_later(&shell, cx);
    assert!(!has_quit(cx));
    // One of an earlier start waits on the disk, as before.
    shell.update(cx, |s, _| s.unrestored_queue_threads.insert("a".into()));
    look_later(&shell, cx);
    assert!(has_quit(cx));
}

#[gpui::test]
fn while_the_app_is_replaced_nothing_stops_it_and_nothing_begins(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    find_update(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.install_update(false, window, cx));
    let installing = (0..100_000).any(|_| shell.read_with(cx, |s, _| s.updating.step == Step::Installing) || !cx.executor().tick());
    assert!(installing);
    shell.update_in(cx, |s, window, cx| {
        assert_eq!(s.updating.step, Step::Installing);
        s.not_now(window, cx);
        assert!(s.updating.step == Step::Installing && s.updating.popup);
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, None).unwrap();
        assert!(!s.begin_on(&thread, "hello", &ModelRef::new("fake", "wide"), Mode::Quick, cx));
        assert!(s.running.is_empty() && s.error.is_some());
    });
    until(&shell, cx, "the hand-over", |s| matches!(s.updating.step, Step::Handed(_)));
    assert!(has_quit(cx));
}

#[gpui::test]
fn not_now_at_the_last_byte_installs_nothing(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    find_update(&shell, cx);
    shell.update_in(cx, |s, window, cx| s.install_update(false, window, cx));
    // Everything has come and is checked, and the window does not know it yet.
    let progress = shell.read_with(cx, |s, _| s.updating.progress.clone());
    while Arc::strong_count(&progress) != 3 {
        assert!(cx.executor().tick());
    }
    shell.update_in(cx, |s, window, cx| {
        assert_eq!(s.updating.step, Step::Downloading);
        s.not_now(window, cx);
    });
    until(&shell, cx, "the end of the download", |s| s.updating.work.is_none());
    assert!(!has_quit(cx) && shell.read_with(cx, |s, _| s.updating.step == Step::Idle && !s.ended));
}

/// Dock > Quit, logging out and a restart of the computer all end the app this way.
#[gpui::test]
fn the_end_of_the_app_leaves_continue_and_stop_does_not(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    let begin = |s: &mut Shell, window: &mut Window, cx: &mut Context<Shell>| {
        let project = s.ledger.add_project("demo", None).unwrap();
        let thread = s.ledger.start_thread(&project, None).unwrap();
        s.reload_sidebar();
        s.show(&thread, window, cx);
        assert!(s.begin("/long", &ModelRef::new("fake", "wide"), Mode::Quick, window, cx));
    };
    shell.update_in(cx, |s, window, cx| {
        begin(s, window, cx);
        s.look_at_background(window, cx);
        assert!(s.awake.is_some());
        s.stop_and_end();
        assert!(s.awake.is_none());
        s.reload_thread();
        assert!(matches!(s.entries.last().map(|e| &e.body), Some(Body::TurnEnded { outcome: TurnOutcome::Cancelled, .. })));
        s.ended = false;
        begin(s, window, cx);
    });
    cx.cx.update(|cx| cx.shutdown());
    shell.update(cx, |s, _| {
        assert!(s.ended && s.running.is_empty());
        s.reload_thread();
        assert!(s.is_cut_off());
    });
}

#[gpui::test]
fn an_update_found_during_a_summary_or_without_the_window_waits_for_the_next_start(cx: &mut TestAppContext) {
    let (shell, cx) = open(cx);
    shell.update_in(cx, |s, window, cx| {
        s.reviews_to_come = 1;
        s.look_for_updates(false, window, cx);
    });
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.settings.updates.show_at_start && !s.updating.popup));
}
