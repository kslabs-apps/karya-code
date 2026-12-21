use std::sync::mpsc::{Receiver, channel};

use gpui::{Entity, TestAppContext, VisualTestContext};
use ks_code_core::provider::Fake;
use ks_code_voice_wire::exchange;
use ks_code_voice_wire::protocol::Language as Spoken;

use super::*;
use crate::updates::tests::Answers;

/// A window in a folder of its own with dictation installed, and a program that only notes what it is told. Files
/// that are empty but as long as a model stand in for the models.
struct Trial {
    folder: PathBuf,
    told: Receiver<Command>,
    said: Arc<Mutex<Option<Said>>>,
}

impl Trial {
    fn new<'a>(cx: &'a mut TestAppContext, name: &str) -> (Trial, Entity<Shell>, &'a mut VisualTestContext) {
        let folder = std::env::temp_dir().join(format!("ks-code-dictation-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let models = voice::folder(&folder).join("models");
        std::fs::create_dir_all(&models).unwrap();
        for f in [DETECTOR, Model::default().file()] {
            std::fs::File::create(models.join(f.name)).unwrap().set_len(f.bytes).unwrap();
        }
        let program = program(&folder);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, "").unwrap();
        std::fs::write(folder.join("extensions/karya-voice/about.json"), r#"{"name":"karya-voice","version":"0.0.0"}"#).unwrap();
        cx.update(crate::app::bind_keys);
        let mut settings = Settings::default();
        settings.voice.installed = true;
        let updater = Updater {
            net: Arc::<Answers>::default(),
            version: "0.0.0",
            platform: None,
            trust: crate::updates::trust(),
            folder: folder.join("updates"),
            install: crate::updates::install,
            quit: |cx| cx.quit(),
        };
        let (ledger, path) = (Ledger::in_memory().unwrap(), folder.join("settings.toml"));
        let providers = Providers::new(vec![Arc::new(Fake::instant())]);
        let (shell, cx) = cx.add_window_view(|window, cx| Shell::new(ledger, providers, updater, settings, Some(path), Language::English, window, cx));
        let (to, told) = channel();
        let said: Arc<Mutex<Option<Said>>> = Arc::default();
        let keep = said.clone();
        shell.update(cx, |s, _| {
            s.dictation.start = Some(Arc::new(move |_, said| {
                *keep.lock().unwrap() = Some(said);
                let to = to.clone();
                Ok(Box::new(move |command: &Command| {
                    to.send(serde_json::from_value(serde_json::to_value(command).unwrap()).unwrap()).map_err(io::Error::other)
                }))
            }));
        });
        cx.simulate_keystrokes("secondary-o");
        cx.simulate_path_prompt_response(|_| Some(vec!["/work/demo".into()]));
        cx.run_until_parked();
        (Trial { folder, told, said }, shell, cx)
    }

    fn say(&self, cx: &mut VisualTestContext, report: Option<Report>) {
        self.said.lock().unwrap().as_mut().unwrap()(report);
        cx.run_until_parked();
    }

    /// Begins with the key, up to where it listens.
    fn listen(&self, cx: &mut VisualTestContext, id: u64) -> String {
        cx.simulate_keystrokes("ctrl-shift-space");
        cx.run_until_parked();
        let mut next = self.told.try_recv().unwrap();
        if matches!(next, Command::Load { .. }) {
            assert!(self.told.try_recv().is_err(), "it waits for the model");
            self.say(cx, Some(Report::Ready));
            next = self.told.try_recv().unwrap();
        }
        let Command::Start { id: started, language: Spoken::Auto, words, chime: true } = next else { panic!("{next:?}") };
        assert_eq!(started, id);
        self.say(cx, Some(Report::Listening { id }));
        words
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn written(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |s, cx| s.composer.read(cx).text().to_owned())
}

fn stage(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<Stage> {
    shell.read_with(cx, |s, _| s.dictation.now.as_ref().map(|n| n.stage))
}

#[gpui::test]
fn what_is_said_is_written_and_only_the_person_sends_it(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "written");
    assert!(shell.read_with(cx, |s, _| s.dictation.tell.is_none()), "nothing is started before it is asked for");
    cx.simulate_input("Please");
    assert_eq!(trial.listen(cx, 1), "demo");
    assert_eq!(stage(&shell, cx), Some(Stage::Listening));
    trial.say(cx, Some(Report::Level { id: 1, percent: 61 }));
    trial.say(cx, Some(Report::Text { id: 1, text: "open the file.".into() }));
    trial.say(cx, Some(Report::Text { id: 7, text: "of another one".into() }));
    cx.simulate_keystrokes("ctrl-shift-space");
    assert_eq!(trial.told.try_recv().unwrap(), Command::Stop { id: 1 });
    trial.say(cx, Some(Report::Text { id: 1, text: "Now.".into() }));
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Stopped }));
    assert_eq!((written(&shell, cx).as_str(), stage(&shell, cx)), ("Please open the file. Now.", None));
    assert!(shell.read_with(cx, |s, _| s.entries.is_empty()));
    // The second time the model is there already, and Escape throws away what comes.
    trial.listen(cx, 2);
    cx.simulate_keystrokes("escape");
    assert_eq!(trial.told.try_recv().unwrap(), Command::Cancel { id: 2 });
    trial.say(cx, Some(Report::Text { id: 2, text: "late".into() }));
    trial.say(cx, Some(Report::Done { id: 2, why: Why::Cancelled }));
    assert_eq!(written(&shell, cx), "Please open the file. Now.");
    // After five minutes without use it ends, which frees its memory.
    cx.executor().advance_clock(RESTS + Duration::from_secs(1));
    cx.run_until_parked();
    assert!(shell.read_with(cx, |s, _| s.dictation.tell.is_none()));
}

/// The system asks the person first: the line says so and the button cancels. A yes later, a no ends it with the
/// words for it.
#[gpui::test]
fn while_the_system_asks_it_waits_and_says_so(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "asking");
    let line = |shell: &Entity<Shell>, cx: &mut VisualTestContext| shell.update(cx, |s, _| s.dictation_line(Language::English, Colors::new(false)).is_some());
    cx.simulate_keystrokes("ctrl-shift-space");
    cx.run_until_parked();
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Load { .. }));
    trial.say(cx, Some(Report::Ready));
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Start { id: 1, .. }));
    trial.say(cx, Some(Report::Asking { id: 1 }));
    assert_eq!(stage(&shell, cx), Some(Stage::Asking));
    assert!(line(&shell, cx));
    trial.say(cx, Some(Report::Listening { id: 1 }));
    assert_eq!(stage(&shell, cx), Some(Stage::Listening));
    cx.simulate_keystrokes("ctrl-shift-space");
    assert_eq!(trial.told.try_recv().unwrap(), Command::Stop { id: 1 });
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Stopped }));
    // Pressed again while it asks: it is cancelled, and nothing more of it counts.
    cx.simulate_keystrokes("ctrl-shift-space");
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Start { id: 2, .. }));
    trial.say(cx, Some(Report::Asking { id: 2 }));
    cx.simulate_keystrokes("ctrl-shift-space");
    assert_eq!(trial.told.try_recv().unwrap(), Command::Cancel { id: 2 });
    assert_eq!(stage(&shell, cx), None);
    trial.say(cx, Some(Report::Listening { id: 2 }));
    assert_eq!(stage(&shell, cx), None);
    // A no.
    cx.simulate_keystrokes("ctrl-shift-space");
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Start { id: 3, .. }));
    trial.say(cx, Some(Report::Asking { id: 3 }));
    trial.say(cx, Some(Report::Problem { id: Some(3), what: Problem::NotAllowed }));
    trial.say(cx, Some(Report::Done { id: 3, why: Why::Failed }));
    assert_eq!((shell.read_with(cx, |s, _| s.dictation.said), stage(&shell, cx)), (Some(Notice::Wrong(Problem::NotAllowed)), None));
}

/// Words typed in Settings go into the encrypted dictionary, to the engine and into what is written; they can be
/// taken out again.
#[gpui::test]
fn words_typed_in_settings_are_expected_and_written_so(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "own-words");
    let typed = |shell: &Entity<Shell>, cx: &mut VisualTestContext, text: &str| {
        shell.update(cx, |s, cx| {
            s.voice_words.update(cx, |f, cx| f.set(text, cx));
            s.add_voice_words(cx);
        });
    };
    typed(&shell, cx, "Kumar Sumit, कुमार सुमित\nbackend, sumit@example.org");
    let (own, field) = shell.read_with(cx, |s, cx| (s.dictation.own.clone(), s.voice_words.read(cx).text().to_owned()));
    assert_eq!(own.unwrap(), ["Kumar Sumit", "कुमार सुमित", "backend"]);
    assert_eq!(field, "sumit@example.org", "what is no word stays to be put right");
    let kept = std::fs::read(voice::folder(&trial.folder).join("words")).unwrap();
    for word in ["Kumar", "कुमार", "backend"] {
        assert!(!kept.windows(word.len()).any(|w| w == word.as_bytes()), "{word} is encrypted");
    }
    let words = trial.listen(cx, 1);
    assert!(words.contains("Kumar Sumit") && words.contains("कुमार सुमित") && words.contains("backend"), "{words}");
    trial.say(cx, Some(Report::Text { id: 1, text: "I am kumar sumit, मैं कुमार सुमित हूं.".into() }));
    assert_eq!(written(&shell, cx), "I am Kumar Sumit, मैं कुमार सुमित हूं.");
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Stopped }));
    shell.update(cx, |s, cx| s.remove_voice_word("Kumar Sumit", cx));
    assert_eq!(shell.read_with(cx, |s, _| s.dictation.own.clone()).unwrap(), ["कुमार सुमित", "backend"]);
    // A dictionary that does not open is not written over, and nothing is added.
    std::fs::write(voice::folder(&trial.folder).join("words"), b"not sealed").unwrap();
    typed(&shell, cx, "Karya");
    assert_eq!(std::fs::read(voice::folder(&trial.folder).join("words")).unwrap(), b"not sealed");
    assert!(shell.read_with(cx, |s, cx| s.dictation.own.is_none() && s.extensions.said.is_some() && s.voice_words.read(cx).text() == "Karya"));
}

#[gpui::test]
fn text_goes_to_the_thread_where_the_person_began(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "thread");
    cx.simulate_input("First");
    cx.simulate_keystrokes("enter");
    trial.listen(cx, 1);
    trial.say(cx, Some(Report::Text { id: 1, text: "one".into() }));
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    assert_eq!(written(&shell, cx), "");
    trial.say(cx, Some(Report::Text { id: 1, text: "two".into() }));
    assert_eq!(written(&shell, cx), "");
    shell.read_with(cx, |s, _| assert_eq!(s.drafts.values().filter(|d| !d.is_empty()).collect::<Vec<_>>(), ["one two"]));
}

#[gpui::test]
fn corrections_are_learnt_when_sent_but_not_from_a_private_thread(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "learnt");
    let learnt = |shell: &Entity<Shell>, cx: &VisualTestContext| shell.read_with(cx, |s, _| voice::words(&s.ledger, &trial.folder).unwrap().entries().len());
    let round = |id, cx: &mut VisualTestContext| {
        trial.listen(cx, id);
        trial.say(cx, Some(Report::Text { id, text: "ask kubernetis".into() }));
        trial.say(cx, Some(Report::Done { id, why: Why::Silence }));
        cx.simulate_keystrokes("backspace backspace");
        cx.simulate_input("es");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        while trial.told.try_recv().is_ok() {}
    };
    shell.update_in(cx, |s, _, cx| s.switch_private(cx));
    round(1, cx);
    assert_eq!(learnt(&shell, cx), 0);
    shell.update_in(cx, |s, _, cx| s.switch_private(cx));
    round(2, cx);
    assert_eq!(learnt(&shell, cx), 1);
    round(3, cx);
    // Heard wrong twice in the same way: now it is put right by itself, and the engine is told to expect it.
    let words = trial.listen(cx, 4);
    assert!(words.contains("kubernetes"), "{words}");
    trial.say(cx, Some(Report::Text { id: 4, text: "Ask kubernetis.".into() }));
    assert_eq!(written(&shell, cx), "Ask kubernetes.");
}

#[gpui::test]
fn what_goes_wrong_is_said_and_the_next_time_begins_anew(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "wrong");
    let notice = |shell: &Entity<Shell>, cx: &VisualTestContext| shell.read_with(cx, |s, _| s.dictation.said);
    trial.listen(cx, 1);
    trial.say(cx, Some(Report::Problem { id: Some(1), what: Problem::NotAllowed }));
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Failed }));
    assert_eq!((notice(&shell, cx), stage(&shell, cx)), (Some(Notice::Wrong(Problem::NotAllowed)), None));
    cx.simulate_keystrokes("escape");
    assert_eq!(notice(&shell, cx), None);
    trial.listen(cx, 2);
    trial.say(cx, None);
    assert_eq!((notice(&shell, cx), stage(&shell, cx)), (Some(Notice::Gone), None));
    trial.listen(cx, 3);
    cx.simulate_keystrokes("escape");
    shell.update(cx, |s, _| s.end_dictation());
    std::fs::remove_file(program(&trial.folder)).unwrap();
    cx.simulate_keystrokes("ctrl-shift-space");
    cx.run_until_parked();
    assert_eq!((notice(&shell, cx), stage(&shell, cx)), (Some(Notice::NotThere), None));
    std::fs::remove_dir_all(voice::folder(&trial.folder)).unwrap();
    cx.simulate_keystrokes("ctrl-shift-space");
    assert_eq!(notice(&shell, cx), Some(Notice::NoModel));
}

#[gpui::test]
fn without_it_there_is_no_button_and_the_key_does_nothing(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "off");
    let shown = |shell: &Entity<Shell>, cx: &mut VisualTestContext| shell.update(cx, |s, cx| s.mic_button(Language::English, Colors::new(false), cx).is_some());
    assert!(shown(&shell, cx));
    shell.update(cx, |s, _| s.settings.voice.off = true);
    assert!(!shown(&shell, cx));
    cx.simulate_keystrokes("ctrl-shift-space");
    cx.run_until_parked();
    assert!(trial.said.lock().unwrap().is_none() && stage(&shell, cx).is_none());
}

/// Its files cannot go while its program runs, and it is not started again while they change.
#[gpui::test]
fn it_ends_before_it_is_turned_off_or_its_files_change(cx: &mut TestAppContext) {
    use crate::extensions::{Chrome, Kind, Place};
    let (trial, shell, cx) = Trial::new(cx, "ends");
    cx.executor().allow_parking();
    shell.update(cx, |s, _| s.extensions.place = Some(Place { data: trial.folder.clone(), chrome: Chrome::Folder(trial.folder.join("chrome")), look: |_, _| Ok(()), free: |_| None }));
    let steps: [fn(&mut Shell, &mut Context<Shell>); 4] =
        [|s, cx| s.switch_extension(Kind::Voice, cx), |s, cx| s.fetch_voice_model(cx), |s, cx| s.install_extension(Kind::Voice, cx), |s, cx| s.uninstall_extension(Kind::Voice, cx)];
    for (n, step) in steps.into_iter().enumerate() {
        trial.listen(cx, n as u64 + 1);
        shell.update(cx, |s, cx| {
            step(s, cx);
            assert!(s.dictation.tell.is_none() && s.dictation.now.is_none(), "step {n}");
        });
        if n > 0 {
            cx.simulate_keystrokes("ctrl-shift-space");
            assert_eq!(stage(&shell, cx), None, "step {n}");
        }
        let began = std::time::Instant::now();
        while shell.read_with(cx, |s, _| s.extensions.doing.is_some()) {
            assert!(began.elapsed() < Duration::from_secs(10), "step {n}");
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        shell.update(cx, |s, _| s.settings.voice.off = false);
    }
    assert!(!shell.read_with(cx, |s, _| s.settings.voice.installed) && !voice::folder(&trial.folder).exists());
}

/// The person goes elsewhere while it gets ready: the names of another thread, perhaps a private one, are no hints.
#[gpui::test]
fn the_hints_are_of_the_thread_where_the_person_began(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "hints");
    cx.simulate_input("what does loadThreads do");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-space");
    cx.run_until_parked();
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Load { .. }));
    cx.simulate_keystrokes("secondary-n");
    cx.run_until_parked();
    shell.update_in(cx, |s, _, cx| s.switch_private(cx));
    cx.simulate_input("why is secretName_x here");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    trial.say(cx, Some(Report::Ready));
    let Command::Start { words, .. } = trial.told.try_recv().unwrap() else { panic!() };
    assert!(words.contains("loadThreads") && !words.contains("secretName_x"), "{words}");
}

/// A step after its program went fails: there is no button for a program that is not there, and the rest can go later.
#[cfg(unix)]
#[gpui::test]
fn a_half_uninstalled_one_is_not_offered_at_the_prompt(cx: &mut TestAppContext) {
    use crate::extensions::{Chrome, Kind, Place};
    let (trial, shell, cx) = Trial::new(cx, "half");
    cx.executor().allow_parking();
    shell.update(cx, |s, _| s.extensions.place = Some(Place { data: trial.folder.clone(), chrome: Chrome::Folder(trial.folder.join("chrome")), look: |_, _| Ok(()), free: |_| None }));
    let (own, away) = (voice::folder(&trial.folder), trial.folder.join("moved"));
    std::fs::rename(&own, &away).unwrap();
    std::os::unix::fs::symlink(&away, &own).unwrap();
    let uninstall = |cx: &mut VisualTestContext| {
        shell.update(cx, |s, cx| s.uninstall_extension(Kind::Voice, cx));
        let began = std::time::Instant::now();
        while shell.read_with(cx, |s, _| s.extensions.doing.is_some()) {
            assert!(began.elapsed() < Duration::from_secs(10));
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    uninstall(cx);
    assert!(shell.read_with(cx, |s, _| !s.settings.voice.is_on() && s.extensions.said.is_some()));
    assert!(shell.update(cx, |s, cx| s.mic_button(Language::English, Colors::new(false), cx).is_none()));
    std::fs::remove_file(&own).unwrap();
    uninstall(cx);
    assert!(shell.read_with(cx, |s, _| s.settings.voice == Default::default() && s.extensions.said.is_none()));
}

#[test]
fn words_do_not_stick_together() {
    for (before, after, all) in [("", "", "a b"), ("x", "", " a b"), ("x ", "y", "a b "), ("x\n", ".", "a b"), ("है", "है", " a b ")] {
        assert_eq!(between(before, "a b", after), all);
    }
}

// issue: CD-120
/// The waveform moves only with the levels that come, the newest at the right; nothing else makes it move.
#[gpui::test]
fn the_waveform_follows_the_levels_and_nothing_else(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "wave");
    let wave = |shell: &Entity<Shell>, cx: &VisualTestContext| shell.read_with(cx, |s, _| s.dictation.now.as_ref().map(|n| n.wave.heights()));
    trial.listen(cx, 1);
    let still = wave(&shell, cx).unwrap();
    assert!(still.iter().all(|h| *h == still[0]), "silence is flat: {still:?}");
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(wave(&shell, cx).unwrap(), still, "time alone moves nothing");
    for percent in [20, 90] {
        trial.say(cx, Some(Report::Level { id: 1, percent }));
    }
    let moved = wave(&shell, cx).unwrap();
    assert!(moved[voice_settings::BARS - 1] > moved[voice_settings::BARS - 2] && moved[voice_settings::BARS - 2] > moved[0], "{moved:?}");
    trial.say(cx, Some(Report::Level { id: 9, percent: 100 }));
    assert_eq!(wave(&shell, cx).unwrap(), moved, "a level of another dictation counts for nothing");
    assert!(shell.update(cx, |s, _| s.dictation_line(Language::English, Colors::new(false)).is_some()));
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Stopped }));
    assert!(wave(&shell, cx).is_none());
}

// issue: CD-122
#[gpui::test]
fn the_chime_is_on_unless_the_person_turns_it_off(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "chime");
    trial.listen(cx, 1);
    trial.say(cx, Some(Report::Done { id: 1, why: Why::Stopped }));
    shell.update(cx, |s, _| s.settings.voice.no_chime = true);
    cx.simulate_keystrokes("ctrl-shift-space");
    cx.run_until_parked();
    assert!(matches!(trial.told.try_recv().unwrap(), Command::Start { id: 2, chime: false, .. }));
}

// issue: CD-123
/// Import shows first what a file brings and writes nothing; only the person's yes keeps it, encrypted.
#[gpui::test]
fn an_import_is_shown_first_and_kept_only_after_the_yes(cx: &mut TestAppContext) {
    let (trial, shell, cx) = Trial::new(cx, "import");
    let words = voice::folder(&trial.folder).join("words");
    let file = br#"{"format":"karya-voice-words","version":1,"words":["Karya","Karya","mail@example.org"],"corrections":[{"heard":"cargo tommel","word":"Cargo.toml","times":2}]}"#;
    shell.update(cx, |s, cx| s.preview_voice_words(Ok(file.to_vec()), cx));
    let pending = shell.read_with(cx, |s, _| s.dictation.page.import.as_ref().map(|p| p.tally));
    assert_eq!(pending, Some(exchange::Tally { new: 2, duplicates: 1, invalid: 1, full: 0 }));
    assert!(!words.exists(), "nothing is written before the yes");
    shell.update(cx, |s, cx| s.import_voice_words(cx));
    assert!(shell.read_with(cx, |s, _| s.dictation.page.import.is_none() && s.dictation.own.as_deref() == Some(&["Karya".to_owned()][..])));
    let kept = std::fs::read(&words).unwrap();
    assert!(!kept.windows(5).any(|w| w == b"Karya"), "kept encrypted");
    // A file that is no words file is refused whole, and one that does not open is never written over.
    shell.update(cx, |s, cx| s.preview_voice_words(Ok(b"{\"format\":\"other\"}".to_vec()), cx));
    assert!(shell.read_with(cx, |s, _| s.dictation.page.import.is_none() && s.extensions.said.is_some()));
    std::fs::write(&words, b"not sealed").unwrap();
    shell.update(cx, |s, cx| s.preview_voice_words(Ok(file.to_vec()), cx));
    assert!(shell.read_with(cx, |s, _| s.dictation.page.import.is_none()));
    assert_eq!(std::fs::read(&words).unwrap(), b"not sealed");
}

// issue: CD-124
/// The card after install recommends a model and has the words field; it is drawn only in Settings and goes for
/// good when the person closes it.
#[gpui::test]
fn the_first_run_card_is_shown_once_in_settings(cx: &mut TestAppContext) {
    let (_trial, shell, cx) = Trial::new(cx, "card");
    let spoken = |cx: &mut VisualTestContext| {
        cx.simulate_accessibility_activation();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            window.debug_a11y_tree_json().unwrap()
        })
    };
    shell.update(cx, |s, _| s.voice_was_installed());
    assert!(!spoken(cx).contains("Set up dictation"), "never outside Settings");
    // On the page of dictation, as Configure in Extensions opens it (CD-101).
    shell.update(cx, |s, cx| {
        s.settings_shown = true;
        s.settings_at = Section::Extensions;
        s.extension_at = Some(settings_view::Page::Dictation);
        s.look_at_extensions(cx);
    });
    cx.run_until_parked();
    let page = spoken(cx);
    for said in ["Set up dictation", "Recommended for this computer", "Words and names", "Export words", "Import words", "Soft tone when listening starts and stops"] {
        assert!(page.contains(said), "{said}");
    }
    shell.update(cx, |s, cx| s.close_voice_card(cx));
    assert!(!shell.read_with(cx, |s, _| s.settings.voice.first_run));
    let page = spoken(cx);
    assert!(!page.contains("Set up dictation") && page.contains("Words and names"), "the words field is back in its own place");
    let saved = std::fs::read_to_string(shell.read_with(cx, |s, _| s.settings_path.clone().unwrap())).unwrap();
    assert!(!saved.contains("first_run = true"), "{saved}");
}
