//! Real files in a folder of their own, and real commands.

use super::*;
#[cfg(unix)]
use crate::provider::program::stopper_of;
use serde_json::json;

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Place {
        let place = Place(std::env::temp_dir().join(format!("ks-code-work-{name}-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&place.0);
        std::fs::create_dir_all(place.project()).unwrap();
        place
    }

    fn project(&self) -> PathBuf {
        self.0.join("project")
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.project().join(file), text).unwrap();
    }

    fn text(&self, file: &str) -> String {
        std::fs::read_to_string(self.project().join(file)).unwrap()
    }

    /// The work of an answer that has read these files.
    fn work(&self, read: &[&str]) -> Work {
        let mut work = Work::new(self.project());
        read.iter().for_each(|f| know(&mut work, f));
        work
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn know(work: &mut Work, file: &str) {
    let seen = work.look("read_lines", &json!({ "path": file }));
    assert!(seen.is_some(), "{file}");
    work.saw(seen);
}

fn edit(path: &str, old: &str, new: &str) -> Value {
    json!({ "path": path, "old_string": old, "new_string": new })
}

/// Plans it and does it, as if the person had said yes.
fn done(work: &mut Work, name: &str, input: &Value) -> Said {
    match work.plan(name, input) {
        Err(reason) => (false, reason),
        Ok((_, step)) => work.carry_out(step, &Shared::default()).unwrap(),
    }
}

fn refused(work: &Work, name: &str, input: &Value, why: &str) {
    let said = work.plan(name, input).err().unwrap_or_else(|| panic!("{name} {input} was planned"));
    assert!(said.contains(why), "{input}: {said}");
}

#[test]
fn an_exact_text_is_replaced_and_shown_before() {
    let place = Place::new("edit");
    place.put("a.rs", "one\nदो\nthree\none\n");
    let mut work = place.work(&["a.rs"]);
    let (shown, step) = work.plan(EDIT, &edit("a.rs", "दो", "two")).unwrap();
    assert_eq!((shown.kind, shown.what.as_str(), shown.detail.as_str()), (AskKind::Change, "a.rs", "  one\n- दो\n+ two\n  three\n  one\n"));
    assert_eq!(place.text("a.rs"), "one\nदो\nthree\none\n", "nothing before the yes");
    assert!(work.carry_out(step, &Shared::default()).unwrap().0);
    assert_eq!(place.text("a.rs"), "one\ntwo\nthree\none\n");
    refused(&work, EDIT, &edit("a.rs", "one", "1"), "more than once");
    refused(&work, EDIT, &edit("a.rs", "One", "1"), "not in the file");
    refused(&work, EDIT, &edit("a.rs", "", "1"), "empty");
    refused(&work, EDIT, &edit("a.rs", "two", "two"), "changes nothing");
    refused(&work, EDIT, &json!({ "path": "a.rs" }), "old_string is missing");
    // Its own change is known to the model: it goes on without reading again.
    let mut all = edit("a.rs", "one", "1");
    all["replace_all"] = json!(true);
    assert!(done(&mut work, EDIT, &all).0);
    assert_eq!(place.text("a.rs"), "1\ntwo\nthree\n1\n");
    assert!(std::fs::read_dir(place.project()).unwrap().count() == 1, "nothing is left beside it");
}

#[test]
fn a_file_is_read_first_and_must_be_the_same_still() {
    let place = Place::new("seen");
    place.put("a.txt", "one\n");
    let mut work = place.work(&[]);
    refused(&work, EDIT, &edit("a.txt", "one", "two"), "read_lines first");
    refused(&work, WRITE, &json!({ "path": "a.txt", "content": "x" }), "read_lines first");
    assert!(work.look("read_section", &json!({ "path": "a.txt" })).is_none() && work.look("read_lines", &json!({ "path": "../x" })).is_none());
    know(&mut work, "a.txt");
    place.put("a.txt", "one, by the person\n");
    refused(&work, EDIT, &edit("a.txt", "one", "two"), "changed since you read it");
    know(&mut work, "a.txt");
    // Between the question and the yes.
    let (_, step) = work.plan(EDIT, &edit("a.txt", "one", "two")).unwrap();
    place.put("a.txt", "one, once more\n");
    let (good, why) = work.carry_out(step, &Shared::default()).unwrap();
    assert!(!good && why.contains("changed meanwhile"), "{why}");
    let (_, step) = work.plan(WRITE, &json!({ "path": "new.txt", "content": "model" })).unwrap();
    place.put("new.txt", "person");
    assert!(!work.carry_out(step, &Shared::default()).unwrap().0);
    assert_eq!((place.text("a.txt").as_str(), place.text("new.txt").as_str()), ("one, once more\n", "person"));
}

#[test]
fn a_new_file_gets_its_folders_and_an_old_one_is_shown_line_by_line() {
    let place = Place::new("write");
    let mut work = place.work(&[]);
    let new = json!({ "path": "src/deep/b.txt", "content": "नया\n" });
    let (shown, _) = work.plan(WRITE, &new).unwrap();
    assert_eq!(shown.detail, "नया\n");
    assert!(!place.project().join("src").exists(), "nothing before the yes");
    assert!(done(&mut work, WRITE, &new).0);
    assert_eq!(place.text("src/deep/b.txt"), "नया\n");
    let (shown, step) = work.plan(WRITE, &json!({ "path": "src/deep/b.txt", "content": "new\n" })).unwrap();
    assert_eq!(shown.detail, "- नया\n+ new\n");
    assert!(work.carry_out(step, &Shared::default()).unwrap().0);
    refused(&work, EDIT, &edit("none.txt", "a", "b"), "no such file");
    place.put("empty.txt", "");
    assert!(done(&mut work, WRITE, &json!({ "path": "empty.txt", "content": "x" })).0, "nothing is lost of an empty file");
    let long = json!({ "path": "long.txt", "content": "x".repeat(MOST_SHOWN + 1) });
    refused(&work, WRITE, &long, "too long to show");
    std::fs::write(place.project().join("binary"), [0xFF, 0]).unwrap();
    refused(&work, WRITE, &json!({ "path": "binary", "content": "x" }), "cannot be changed here");
}

#[test]
fn the_line_ends_of_windows_stay() {
    let place = Place::new("ends");
    place.put("a.txt", "one\r\ntwo\r\nthree\r\n");
    let mut work = place.work(&["a.txt"]);
    assert!(done(&mut work, EDIT, &edit("a.txt", "one\ntwo", "1\n2")).0);
    assert_eq!(place.text("a.txt"), "1\r\n2\r\nthree\r\n");
    assert!(done(&mut work, WRITE, &json!({ "path": "a.txt", "content": "x\ny\n" })).0);
    assert_eq!(place.text("a.txt"), "x\r\ny\r\n");
    // A change that only ends of lines have is not shown as nothing.
    place.put("b.txt", "a\nb\r\n");
    know(&mut work, "b.txt");
    let (shown, _) = work.plan(WRITE, &json!({ "path": "b.txt", "content": "a\nb\n" })).unwrap();
    assert_eq!(shown.detail, "- a\n- b\n+ a\n+ b\n");
}

#[test]
fn nothing_outside_the_project_no_git_and_no_key_is_touched() {
    let place = Place::new("paths");
    std::fs::create_dir_all(place.project().join(".git/hooks")).unwrap();
    std::fs::create_dir_all(place.project().join("sub")).unwrap();
    std::fs::write(place.0.join("out.txt"), "person").unwrap();
    for name in [".env", "server.PEM", "id_rsa"] {
        place.put(name, "secret");
    }
    let work = place.work(&[]);
    let out = place.0.join("out.txt");
    let mut bad = vec!["", ".", "..", "sub", "sub/", "../out.txt", "sub/../../out.txt", "sub/../a.txt", ".git", ".git/config", ".GIT/hooks/pre-commit", "sub/.git/config", "/etc/hosts", ".env", ".env.local", "server.PEM", "new.key", "sub/id_rsa", "a\nb.txt", "a\u{200b}.txt", "a\u{202e}txt.exe", "a\0b", r"a\u{200b}.txt", out.to_str().unwrap()];
    if cfg!(windows) {
        bad.extend(["GIT~1/config", ".git./config", ".git::$DATA", "a.txt:b", "C:a.txt", r"\a.txt", r"\\server\share\a.txt", "a.txt."]);
    }
    for path in bad {
        for name in [WRITE, EDIT] {
            assert!(work.plan(name, &json!({ "path": path, "content": "x", "old_string": "secret", "new_string": "y" })).is_err(), "{path:?}");
        }
    }
    let inside = place.project().join("sub/a.txt");
    assert!(work.plan(WRITE, &json!({ "path": inside, "content": "x" })).is_ok(), "a whole path into the project is good");
    assert!(work.plan(WRITE, &json!({ "path": "./sub/.gitignore", "content": "x" })).is_ok());
}

#[cfg(unix)]
#[test]
fn a_link_leads_nowhere_else_also_when_it_comes_after_the_question() {
    use std::os::unix::fs::symlink;
    let place = Place::new("links");
    std::fs::create_dir_all(place.project().join(".git")).unwrap();
    std::fs::create_dir_all(place.project().join("real")).unwrap();
    std::fs::create_dir_all(place.0.join("outside")).unwrap();
    place.put(".env", "secret\n");
    for (to, link) in [(place.0.join("outside"), "out"), (place.project().join(".git"), "git"), (place.0.join("nothing"), "gone"), (place.project().join(".env"), "a.txt"), (place.0.join("none.txt"), "b.txt"), (place.project().join("real"), "same")] {
        symlink(to, place.project().join(link)).unwrap();
    }
    let mut work = place.work(&[]);
    for path in ["out/x", "git/config", "gone/x", "a.txt", "b.txt"] {
        assert!(work.plan(WRITE, &json!({ "path": path, "content": "x" })).is_err(), "{path}");
    }
    assert!(done(&mut work, WRITE, &json!({ "path": "same/x", "content": "x" })).0);
    // Known under one name, it is known under the other.
    assert!(done(&mut work, EDIT, &edit("real/x", "x", "y")).0);
    let (_, step) = work.plan(WRITE, &json!({ "path": "late/x", "content": "x" })).unwrap();
    symlink(place.0.join("outside"), place.project().join("late")).unwrap();
    assert!(!work.carry_out(step, &Shared::default()).unwrap().0);
    let (_, step) = work.plan(EDIT, &edit("real/x", "y", "z")).unwrap();
    std::fs::remove_file(place.project().join("real/x")).unwrap();
    std::fs::write(place.0.join("outside/y"), "y").unwrap();
    symlink(place.0.join("outside/y"), place.project().join("real/x")).unwrap();
    assert!(!work.carry_out(step, &Shared::default()).unwrap().0);
    assert_eq!(std::fs::read_dir(place.0.join("outside")).unwrap().count(), 1);
    assert_eq!(std::fs::read_to_string(place.0.join("outside/y")).unwrap(), "y");
}

#[cfg(unix)]
#[test]
fn a_file_keeps_its_rights_and_a_protected_one_its_text() {
    use std::os::unix::fs::PermissionsExt;
    let place = Place::new("rights");
    place.put("run.sh", "one\n");
    let file = place.project().join("run.sh");
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
    let mut work = place.work(&["run.sh"]);
    assert!(done(&mut work, EDIT, &edit("run.sh", "one", "two")).0);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o755);
    std::fs::set_permissions(&file, PermissionsExt::from_mode(0o555)).unwrap();
    assert!(done(&mut work, EDIT, &edit("run.sh", "two", "three")).1.contains("write-protected"));
    assert_eq!(place.text("run.sh"), "two\n");
}

fn command(text: &str, seconds: u64) -> Value {
    json!({ "command": text, "seconds": seconds })
}

#[test]
fn a_command_runs_in_the_project_and_says_how_it_ended() {
    let place = Place::new("command");
    place.put("here.txt", "नमस्ते\n");
    let mut work = place.work(&[]);
    let (shown, _) = work.plan(COMMAND, &command("echo a\u{202e}b", 5)).unwrap();
    assert_eq!((shown.kind, shown.what.as_str()), (AskKind::Command, "echo a\\u{202e}b"));
    let read = if cfg!(windows) { "Get-Content -Encoding UTF8 here.txt" } else { "cat here.txt" };
    assert_eq!(done(&mut work, COMMAND, &command(read, 60)), (true, "नमस्ते".into()));
    let (good, said) = done(&mut work, COMMAND, &command(if cfg!(windows) { "'before'; cmd /c exit 3" } else { "echo before; echo wrong >&2; exit 3" }, 60));
    assert!(!good && said.starts_with("before") && said.ends_with("[It ended with the number 3.]"), "{said}");
    #[cfg(unix)]
    {
        assert!(said.contains("wrong"), "{said}");
        assert_eq!(done(&mut work, COMMAND, &command("cat; true", 60)), (true, "It is done and said nothing.".into()), "it has no input to wait for");
    }
    refused(&work, COMMAND, &command(" ", 1), "1 to");
    refused(&work, COMMAND, &command(&"x".repeat(LONGEST_COMMAND + 1), 1), "1 to");
    refused(&work, COMMAND, &json!({}), "command is missing");
}

#[test]
fn a_long_output_keeps_its_two_ends() {
    let mut output = Output::default();
    for n in 0..100_000 {
        output.add(&format!("पंक्ति {n}"));
        assert!(output.first.len() + output.last.len() < 6 * END_OF_OUTPUT);
    }
    output.add("karya-exit:0");
    assert_eq!(output.code, Some(0));
    let text = output.text();
    assert!(text.starts_with("पंक्ति 0\n") && text.ends_with("पंक्ति 99999") && text.contains("[A part was left out") && text.len() < 3 * END_OF_OUTPUT);
}

/// Whether any process has this word in its arguments.
#[cfg(unix)]
fn runs(word: &str) -> bool {
    let all = Command::new("/bin/ps").args(["-axo", "command="]).output().unwrap();
    String::from_utf8_lossy(&all.stdout).lines().any(|l| l.contains(word))
}

#[cfg(unix)]
fn gone(word: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    while runs(word) {
        assert!(Instant::now() < end, "{word} still runs");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A number of seconds that no other test or program sleeps.
#[cfg(unix)]
fn sleep(n: u32) -> String {
    format!("sleep {}{n}", 10_000 + std::process::id())
}

#[cfg(unix)]
#[test]
fn what_takes_too_long_or_is_left_running_is_ended() {
    let place = Place::new("long");
    let mut work = place.work(&[]);
    let (one, two) = (sleep(1), sleep(2));
    let began = Instant::now();
    // It does not listen to a kind word, and neither does what it started.
    let (good, said) = done(&mut work, COMMAND, &command(&format!("echo begun; trap '' TERM; ({one}) & {two}"), 1));
    assert!(!good && said.contains("begun") && said.contains("longer than 1 seconds") && began.elapsed() < Duration::from_secs(5), "{said}");
    gone(&one);
    gone(&two);
    let three = sleep(3);
    let began = Instant::now();
    assert_eq!(done(&mut work, COMMAND, &command(&format!("{three} & echo ready"), 60)), (true, "ready".into()));
    assert!(began.elapsed() < Duration::from_secs(5), "what is left does not hold it up");
    gone(&three);
}

#[cfg(unix)]
#[test]
fn stop_ends_everything_a_command_started() {
    let place = Place::new("stop");
    let work = place.work(&[]);
    let (one, two, shared) = (sleep(4), sleep(5), Shared::default());
    let (_, step) = work.plan(COMMAND, &command(&format!("{one} & {two}"), 600)).unwrap();
    let (there, mut mine) = (shared.clone(), place.work(&[]));
    let running = std::thread::spawn(move || mine.carry_out(step, &there).is_none());
    let end = Instant::now() + Duration::from_secs(10);
    while !(runs(&one) && runs(&two)) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    stopper_of(&shared).stop();
    assert!(running.join().unwrap());
    gone(&one);
    gone(&two);
    let (_, step) = work.plan(COMMAND, &command("echo never > ran.txt", 5)).unwrap();
    assert!(place.work(&[]).carry_out(step, &shared).is_none() && !place.project().join("ran.txt").exists(), "nothing starts after a stop");
}

/// Something that left the group cannot be ended, but it holds nothing up and the next program is not harmed.
#[cfg(unix)]
#[test]
fn what_leaves_its_group_does_not_hold_the_answer_up() {
    let place = Place::new("leaves");
    let mut work = place.work(&[]);
    let shared = Shared::default();
    let (_, step) = work.plan(COMMAND, &command("perl -e 'use POSIX; exit if fork; POSIX::setsid(); sleep 5'; sleep 60", 1)).unwrap();
    let began = Instant::now();
    assert!(!work.carry_out(step, &shared).unwrap().0 && began.elapsed() < Duration::from_secs(5));
    // This one runs while the other lets go of its output.
    let (_, step) = work.plan(COMMAND, &command("sleep 5; echo whole", 30)).unwrap();
    assert_eq!(work.carry_out(step, &shared).unwrap(), (true, "whole".into()));
}

#[test]
fn d101_edit_and_write_inside_readonly_folder_are_refused() {
    let place = Place::new("d101-ro-edit");
    let ro = place.0.join("readonly");
    std::fs::create_dir_all(&ro).unwrap();
    let target = ro.join("keep.txt");
    std::fs::write(&target, "untouched\n").unwrap();

    let policy = WritePolicy {
        writable_roots: vec![place.project()],
        readonly_roots: vec![ro.clone()],
        deny_all: false,
    };
    let work = Work::new(place.project()).with_write_policy(Some(policy));

    let err_write = work.plan(WRITE, &json!({ "path": target, "content": "overwritten" })).err().unwrap();
    assert!(err_write.contains("Only read"), "{err_write}");
    let err_edit = work.plan(EDIT, &edit(&target.to_string_lossy(), "untouched", "hacked")).err().unwrap();
    assert!(err_edit.contains("Only read"), "{err_edit}");
    let err_new = work.plan(WRITE, &json!({ "path": ro.join("new.txt"), "content": "nope" })).err().unwrap();
    assert!(err_new.contains("Only read"), "{err_new}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched\n");
    assert!(!ro.join("new.txt").exists());
}

#[test]
fn d101_shell_command_referencing_readonly_folder_is_blocked() {
    let place = Place::new("d101-ro-cmd");
    let ro = place.0.join("readonly");
    std::fs::create_dir_all(&ro).unwrap();
    let target = ro.join("keep.txt");
    std::fs::write(&target, "untouched\n").unwrap();

    let policy = WritePolicy {
        writable_roots: vec![place.project()],
        readonly_roots: vec![ro.clone()],
        deny_all: false,
    };
    assert!(policy.command_targets_readonly(&format!("echo bad > {}", target.display())).is_some());

    let mut work = Work::new(place.project()).with_write_policy(Some(policy));
    let err = work.plan(COMMAND, &command(&format!("echo bad > \"{}\"", target.display()), 5)).err().unwrap();
    assert!(err.contains("Only read"), "{err}");
    // Defense-in-depth: carry_out also refuses a pre-built Step::Command touching readonly.
    let (good, msg) = work
        .carry_out(Step::Command { command: format!("rm -f \"{}\"", target.display()), most: Duration::from_secs(5) }, &Shared::default())
        .unwrap();
    assert!(!good && msg.contains("Only read"), "{msg}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched\n");
    // Unrelated command inside writable folder still succeeds.
    let ok = done(&mut work, COMMAND, &command("echo ok", 5));
    assert_eq!(ok, (true, "ok".into()));
}

#[cfg(unix)]
#[test]
fn d101_symlink_in_writable_pointing_to_readonly_is_refused() {
    use std::os::unix::fs::symlink;
    let place = Place::new("d101-ro-symlink");
    let ro = place.0.join("readonly");
    std::fs::create_dir_all(&ro).unwrap();
    let target = ro.join("secret.txt");
    std::fs::write(&target, "untouched\n").unwrap();
    symlink(&ro, place.project().join("ro_dir_link")).unwrap();
    symlink(&target, place.project().join("ro_file_link.txt")).unwrap();
    symlink(ro.join("future.txt"), place.project().join("ro_new_link.txt")).unwrap();

    let policy = WritePolicy {
        writable_roots: vec![place.project()],
        readonly_roots: vec![ro.clone()],
        deny_all: false,
    };
    let work = Work::new(place.project()).with_write_policy(Some(policy));

    for path in ["ro_dir_link/secret.txt", "ro_dir_link/created.txt", "ro_file_link.txt", "ro_new_link.txt"] {
        let err = work.plan(WRITE, &json!({ "path": path, "content": "hacked" })).err().unwrap_or_else(|| panic!("{path} was allowed"));
        assert!(err.contains("Only read"), "{path}: {err}");
    }
    let err = work.plan(EDIT, &edit("ro_file_link.txt", "untouched", "hacked")).err().unwrap();
    assert!(err.contains("Only read"), "{err}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched\n");
    assert!(!ro.join("created.txt").exists());
    assert!(!ro.join("future.txt").exists());
}

#[test]
fn run_user_command_runs_in_folder_caps_at_32kb_and_preserves_utf8() {
    let place = Place::new("user-cmd");
    place.put("marker.txt", "नमस्ते\n");
    let read = if cfg!(windows) { "Get-Content -Encoding UTF8 marker.txt" } else { "cat marker.txt" };
    let res = run_user_command(&place.project(), read, Duration::from_secs(30), Arc::new(AtomicBool::new(false)));
    assert_eq!(res.output, "नमस्ते");
    assert_eq!(res.exit_code, Some(0));
    assert!(!res.timed_out);
    assert!(!res.stopped);
    assert!(!res.truncated);

    // Output larger than 32 KB (multi-byte UTF-8) is capped at <= 32 KB on a valid boundary.
    let big_cmd = if cfg!(windows) {
        "[Console]::Out.Write(('अ' * 15000))"
    } else {
        "printf 'अ%.0s' $(seq 1 15000)"
    };
    let big = run_user_command(&place.project(), big_cmd, Duration::from_secs(30), Arc::new(AtomicBool::new(false)));
    assert!(big.truncated, "expected truncation, got len={}", big.output.len());
    assert!(big.output.len() <= USER_COMMAND_MAX_BYTES, "len={}", big.output.len());
    assert_eq!(big.exit_code, Some(0));
    assert!(!big.timed_out);
    assert!(!big.stopped);
    assert!(big.output.starts_with("अअ"));
}

#[test]
fn run_user_command_exact_32kb_not_marked_truncated() {
    let mut capped = CappedOutput::default();
    capped.add(&"a".repeat(USER_COMMAND_MAX_BYTES));
    // Matches WATCH's blank separator line right before `karya-exit:0`.
    capped.add("");
    capped.add(&format!("{CODE}0"));
    let (code, text, truncated) = capped.finish();
    assert_eq!(code, Some(0));
    assert_eq!(text.len(), USER_COMMAND_MAX_BYTES);
    assert!(!truncated);
}

#[cfg(unix)]
#[test]
fn run_user_command_stops_cleanly_on_cancel() {
    let place = Place::new("user-cmd-cancel");
    let word = sleep(6);
    let cmd = format!("echo started; {word}");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_thread = cancel.clone();
    let folder = place.project();
    let handle = std::thread::spawn(move || {
        run_user_command(&folder, &cmd, Duration::from_secs(60), cancel_thread)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !runs(&word) {
        assert!(Instant::now() < deadline, "command never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    cancel.store(true, Ordering::Release);
    let res = handle.join().unwrap();
    assert!(res.stopped, "{res:?}");
    assert!(!res.timed_out, "{res:?}");
    assert!(res.output.contains("started"), "{res:?}");
    gone(&word);
}

#[cfg(unix)]
#[test]
fn run_user_command_respects_timeout() {
    let place = Place::new("user-cmd-timeout");
    let word = sleep(7);
    let started = Instant::now();
    let res = run_user_command(&place.project(), &format!("echo waiting; {word}"), Duration::from_secs(1), Arc::new(AtomicBool::new(false)));
    assert!(res.timed_out, "{res:?}");
    assert!(!res.stopped, "{res:?}");
    assert!(res.output.contains("waiting"), "{res:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    gone(&word);
}

// issue: CD-179
#[test]
fn work_loop_circuit_breaker_escalates_on_sixth_edit_and_resets_on_green_tests() {
    let place = Place::new("c4-breaker");
    place.put("a.rs", "v0\n");
    place.put("b.rs", "x0\n");
    let mut work = place.work(&["a.rs", "b.rs"]);

    // Edits 1..=5 on a.rs proceed without escalation prompt.
    for i in 1..=5 {
        let old = format!("v{}\n", i - 1);
        let new = format!("v{i}\n");
        let path = if i % 2 == 0 { "./a.rs" } else { "a.rs" };
        let (ok, text) = done(&mut work, EDIT, &edit(path, &old, &new));
        assert!(ok, "edit {i} failed: {text}");
        assert!(!text.contains("Circuit breaker triggered"), "unexpected escalation on edit {i}: {text}");
    }

    // Editing another file has its own independent counter.
    let (ok, text_b) = done(&mut work, EDIT, &edit("b.rs", "x0\n", "x1\n"));
    assert!(ok && !text_b.contains("Circuit breaker triggered"), "{text_b}");

    // Non-test command and failing test command must NOT reset the counter.
    let non_test_cmd = if cfg!(windows) { "Write-Output 'cargo test'" } else { "echo 'cargo test'" };
    assert!(done(&mut work, COMMAND, &command(non_test_cmd, 30)).0);
    assert!(!is_test_command(non_test_cmd));
    assert!(is_test_command("cargo test --lib"));
    assert!(is_test_command("FOO=1 cargo nextest run"));
    assert!(is_test_command("npm run test"));
    assert!(is_test_command("pytest tests/"));
    assert!(is_test_command("python3 -m unittest discover"));
    assert!(!is_test_command("cat tests/foo.rs"));
    assert!(!is_test_command("echo pytest"));

    // Edit #6 on a.rs appends the circuit-breaker escalation prompt.
    let (ok, sixth) = done(&mut work, EDIT, &edit("a.rs", "v5\n", "v6\n"));
    assert!(ok, "{sixth}");
    assert!(sixth.contains("Circuit breaker triggered"), "{sixth}");
    assert!(sixth.contains("a.rs") && sixth.contains("6 times") && sixth.contains("root cause"), "{sixth}");

    // Running a failing test command does not clear the counter, while a passing one does.
    // Use a real script/binary named `pytest` inside a temp bin dir on Unix so `is_test_command`
    // and real `Work::carry_out` both execute end-to-end without spawning a nested cargo build.
    #[cfg(unix)]
    {
        let bin_dir = place.0.join("fakebin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let fake_pytest = bin_dir.join("pytest");
        use std::os::unix::fs::PermissionsExt;

        std::fs::write(&fake_pytest, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake_pytest, PermissionsExt::from_mode(0o755)).unwrap();
        let fail_cmd = format!("{} -q", fake_pytest.display());
        assert!(is_test_command(&fail_cmd), "{fail_cmd}");
        assert!(!done(&mut work, COMMAND, &command(&fail_cmd, 30)).0);
        let (ok, seventh) = done(&mut work, EDIT, &edit("a.rs", "v6\n", "v7\n"));
        assert!(ok && seventh.contains("Circuit breaker triggered"), "{seventh}");

        std::fs::write(&fake_pytest, "#!/bin/sh\nexit 0\n").unwrap();
        let pass_cmd = format!("{} -q", fake_pytest.display());
        assert!(is_test_command(&pass_cmd), "{pass_cmd}");
        let (ok, out) = done(&mut work, COMMAND, &command(&pass_cmd, 30));
        assert!(ok, "passing test command failed: {out}");

        let (ok, after_reset) = done(&mut work, EDIT, &edit("a.rs", "v7\n", "v8\n"));
        assert!(ok && !after_reset.contains("Circuit breaker triggered"), "{after_reset}");
    }
    #[cfg(windows)]
    {
        let fail_test = "cargo test --nonexistent-flag-xyz 2>$null; if ($LASTEXITCODE -eq 0) { exit 1 }";
        assert!(!done(&mut work, COMMAND, &command(fail_test, 30)).0);
        let (ok, seventh) = done(&mut work, EDIT, &edit("a.rs", "v6\n", "v7\n"));
        assert!(ok && seventh.contains("Circuit breaker triggered"), "{seventh}");
        work.edit_breaker.record_green_tests();
        let (ok, after_reset) = done(&mut work, EDIT, &edit("a.rs", "v7\n", "v8\n"));
        assert!(ok && !after_reset.contains("Circuit breaker triggered"), "{after_reset}");
    }
}
