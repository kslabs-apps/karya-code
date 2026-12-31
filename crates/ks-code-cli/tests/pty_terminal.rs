//! Reproduces and guards against the terminal deadlock after joining a running door session
//! (`join_door_session` spawning a reader thread on `io::stdin()` while `talk` holds
//! `io::stdin().lock()`). Because this is an integration test, `ks_code_cli` is compiled with
//! `cfg(test) == false`, exercising the exact live-terminal path of `karya`.

#[cfg(all(unix, feature = "dev"))]
mod unix_pty {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use ks_code_cli::cli::{Wish, begin, talk};
    use ks_code_cli::strings::Language;
    use ks_code_core::attention::{AnswerFrom, AnswerReply, now_ms};
    use ks_code_core::door::{
        CommandStatus, DoorConversationSummary, DoorHandler, DoorOwnerKind, DoorServer,
        DoorSnapshot,
    };
    use ks_code_core::ledger::{Key, Ledger, ProjectId, ThreadId};

    struct TestDoor {
        summary: DoorConversationSummary,
        sent: Arc<Mutex<Vec<String>>>,
        stops: Arc<Mutex<usize>>,
    }

    impl DoorHandler for TestDoor {
        fn snapshot(&self, _thread_id: Option<&ThreadId>) -> DoorSnapshot {
            DoorSnapshot {
                owner: DoorOwnerKind::App,
                seq: 0,
                conversations: vec![self.summary.clone()],
                waiting: Vec::new(),
                active_thread: Some(self.summary.thread_id.clone()),
                active_text: String::new(),
                active_running: false,
                recent_lines: vec!["Previous line".into()],
            }
        }

        fn send(&self, _thread_id: &ThreadId, text: &str) -> CommandStatus {
            self.sent.lock().unwrap().push(text.to_owned());
            CommandStatus::Ok
        }

        fn answer(
            &self,
            _thread_id: &ThreadId,
            _ask_id: &str,
            _reply: AnswerReply,
            _from: AnswerFrom,
        ) -> CommandStatus {
            CommandStatus::NotFound
        }

        fn stop(&self, _thread_id: &ThreadId) -> CommandStatus {
            *self.stops.lock().unwrap() += 1;
            CommandStatus::Ok
        }

        fn bypass_off(&self, _thread_id: &ThreadId) -> CommandStatus {
            CommandStatus::Ok
        }

        fn open_folder(&self, _path: &Path) -> CommandStatus {
            CommandStatus::Ok
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        // Keep path short so Unix domain socket paths stay well under macOS SUN_LEN (104 bytes).
        let dir = PathBuf::from(format!("/tmp/kc-pty-{tag}-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        ks_code_core::link::make_private(&dir).unwrap();
        dir
    }

    fn run_child_if_requested() -> bool {
        let Some(key_hex) = std::env::var_os("KS_CODE_PTY_KEY_HEX") else {
            return false;
        };
        let key_hex = key_hex.to_string_lossy();
        let mut secret = [0u8; 32];
        for (i, chunk) in key_hex.as_bytes().chunks(2).enumerate() {
            secret[i] = u8::from_str_radix(std::str::from_utf8(chunk).unwrap(), 16).unwrap();
        }
        let key_id = std::env::var("KS_CODE_PTY_KEY_ID").unwrap();
        let key = Key::new(&key_id, &secret).expect("valid ledger key");
        let begun = begin().expect("begin ledger");
        let opened = begun.open(&key).expect("open ledger");
        let code = talk(opened, Wish::default(), Language::English);
        std::process::exit(code);
    }

    const PY_HARNESS: &str = r#"
import errno, json, os, pty, select, subprocess, sys, termios, time

exe = sys.argv[1]
test_name = sys.argv[2]
data_dir = sys.argv[3]
work_dir = sys.argv[4]
key_id = sys.argv[5]
key_hex = sys.argv[6]
mode = sys.argv[7]
timeout_s = float(sys.argv[8])

master, slave = pty.openpty()
orig = termios.tcgetattr(slave)

def read_until(needle, deadline):
    buf = bytearray()
    while time.monotonic() < deadline:
        rem = max(0.01, min(0.1, deadline - time.monotonic()))
        r, _, _ = select.select([master], [], [], rem)
        if r:
            try:
                chunk = os.read(master, 4096)
            except OSError as e:
                if e.errno == errno.EIO:
                    break
                raise
            if not chunk:
                break
            buf.extend(chunk)
            if needle in buf:
                return bytes(buf), True
    return bytes(buf), needle in buf

def drain_rest(deadline):
    buf = bytearray()
    while time.monotonic() < deadline:
        rem = max(0.01, min(0.1, deadline - time.monotonic()))
        r, _, _ = select.select([master], [], [], rem)
        if r:
            try:
                chunk = os.read(master, 4096)
            except OSError as e:
                if e.errno == errno.EIO:
                    break
                raise
            if not chunk:
                break
            buf.extend(chunk)
        elif proc.poll() is not None:
            break
    return bytes(buf)

env = os.environ.copy()
env["KS_CODE_DATA_DIR"] = data_dir
env["KS_CODE_PTY_KEY_ID"] = key_id
env["KS_CODE_PTY_KEY_HEX"] = key_hex
env["KS_CODE_NO_OS_NOTICES"] = "1"
env["TERM"] = "xterm-256color"

proc = subprocess.Popen(
    [exe, "--exact", test_name, "--nocapture"],
    stdin=slave,
    stdout=slave,
    stderr=slave,
    cwd=work_dir,
    env=env,
    preexec_fn=os.setsid,
    close_fds=True,
)
# Keep slave open in parent so we can inspect termios even while child runs.
deadline = time.monotonic() + timeout_s
out = bytearray()
result = {"mode": mode, "ok": False, "reason": ""}
raw_seen = None

try:
    chunk, found = read_until(b"Enter joins [1]", deadline)
    out.extend(chunk)
    if not found:
        result["reason"] = "picker prompt not seen"
    elif mode == "esc_type_ctrlc":
        os.write(master, b"\r")
        chunk, found = read_until(b"Esc stops", deadline)
        out.extend(chunk)
        if not found:
            result["reason"] = "did not enter joined session"
        else:
            # Give SttyRawGuard a moment to switch termios.
            t_wait = min(deadline, time.monotonic() + 1.0)
            while time.monotonic() < t_wait:
                cur = termios.tcgetattr(slave)
                if not (cur[3] & termios.ICANON) and not (cur[3] & termios.ECHO) and not (cur[3] & termios.ISIG):
                    raw_seen = True
                    break
                time.sleep(0.02)
            # Send Esc (bare) -> expects Stop requested.
            os.write(master, b"\x1b")
            chunk, found = read_until(b"Stop requested.", deadline)
            out.extend(chunk)
            if not found:
                result["reason"] = "Esc timed out (dead keyboard after joining)"
            else:
                # Type a message + Enter.
                os.write(master, b"hello from pty\r")
                time.sleep(0.25)
                # Send Ctrl+C -> expects clean leave and exit 0.
                os.write(master, b"\x03")
                chunk, found = read_until(b"Left the conversation.", deadline)
                out.extend(chunk)
                if not found:
                    result["reason"] = "Ctrl+C timed out"
                else:
                    out.extend(drain_rest(min(deadline, time.monotonic() + 1.5)))
                    rc = proc.wait(timeout=max(0.5, deadline - time.monotonic()))
                    after = termios.tcgetattr(slave)
                    result["exit_code"] = rc
                    result["raw_seen"] = raw_seen
                    result["termios_restored"] = (orig[0:4] == after[0:4] and orig[6] == after[6])
                    result["ok"] = (rc == 0 and result["termios_restored"])
                    if not result["ok"]:
                        result["reason"] = f"rc={rc} restored={result['termios_restored']} orig_lflag={orig[3]} after_lflag={after[3]}"
    elif mode == "leave_cmd":
        os.write(master, b"\r")
        chunk, found = read_until(b"Esc stops", deadline)
        out.extend(chunk)
        if not found:
            result["reason"] = "did not enter joined session"
        else:
            time.sleep(0.15)
            os.write(master, b"/leave\r")
            chunk, found = read_until(b"Left the conversation.", deadline)
            out.extend(chunk)
            if not found:
                result["reason"] = "/leave timed out"
            else:
                out.extend(drain_rest(min(deadline, time.monotonic() + 1.5)))
                rc = proc.wait(timeout=max(0.5, deadline - time.monotonic()))
                after = termios.tcgetattr(slave)
                result["exit_code"] = rc
                result["termios_restored"] = (orig[0:4] == after[0:4] and orig[6] == after[6])
                result["ok"] = (rc == 0 and result["termios_restored"])
                if not result["ok"]:
                    result["reason"] = f"rc={rc} restored={result['termios_restored']}"
    elif mode == "handoff_burst":
        # Send picker Enter + a full line in ONE write to catch any lost buffered bytes during handoff.
        os.write(master, b"\nburst-msg\n/leave\n")
        chunk, found = read_until(b"Left the conversation.", deadline)
        out.extend(chunk)
        if not found:
            result["reason"] = "handoff burst timed out (lost bytes or deadlock)"
        else:
            out.extend(drain_rest(min(deadline, time.monotonic() + 1.5)))
            rc = proc.wait(timeout=max(0.5, deadline - time.monotonic()))
            after = termios.tcgetattr(slave)
            result["exit_code"] = rc
            result["termios_restored"] = (orig[0:4] == after[0:4] and orig[6] == after[6])
            result["ok"] = (rc == 0 and result["termios_restored"])
            if not result["ok"]:
                result["reason"] = f"rc={rc} restored={result['termios_restored']}"
finally:
    if proc.poll() is None:
        proc.kill()
        try:
            proc.wait(timeout=2)
        except Exception:
            pass
    os.close(master)
    os.close(slave)

result["output"] = out.decode("utf-8", errors="replace")
print(json.dumps(result))
"#;

    fn run_pty_case(tag: &str, test_name: &str, mode: &str, timeout_s: f64) -> (serde_json::Value, Vec<String>, usize) {
        let data_dir = temp_dir(tag);
        let work_dir = temp_dir(&format!("{tag}-w"));
        let canonical_work = std::fs::canonicalize(&work_dir).unwrap_or_else(|_| work_dir.clone());
        let key = Key::generate().unwrap();
        let key_id = key.id().to_owned();
        let key_hex: String = key.secret().iter().map(|b| format!("{b:02x}")).collect();
        let ledger = Ledger::open(&data_dir, &key).unwrap();
        drop(ledger);

        let sent = Arc::new(Mutex::new(Vec::new()));
        let stops = Arc::new(Mutex::new(0usize));
        let summary = DoorConversationSummary {
            thread_id: ThreadId("t-pty-1".into()),
            project_id: ProjectId("p-pty-1".into()),
            project_name: "PTY Demo".into(),
            project_folder: Some(canonical_work.to_string_lossy().into_owned()),
            title: "PTY session".into(),
            model: Some("fake/wide".into()),
            trust_label: "Ask".into(),
            running: true,
            waiting_count: 0,
            updated_ms: now_ms(),
        };
        let handler = Arc::new(TestDoor {
            summary,
            sent: Arc::clone(&sent),
            stops: Arc::clone(&stops),
        });
        let mut server = DoorServer::start(
            &data_dir,
            DoorOwnerKind::App,
            ks_code_cli::updates::VERSION,
            handler,
        )
        .unwrap();

        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new("python3")
            .args([
                "-c",
                PY_HARNESS,
                exe.to_str().unwrap(),
                test_name,
                data_dir.to_str().unwrap(),
                canonical_work.to_str().unwrap(),
                &key_id,
                &key_hex,
                mode,
                &timeout_s.to_string(),
            ])
            .output()
            .expect("python3 PTY harness runs");

        server.shutdown();
        let _ = std::fs::remove_dir_all(&data_dir);
        let _ = std::fs::remove_dir_all(&work_dir);

        assert!(
            out.status.success(),
            "python3 failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: serde_json::Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("bad json ({e}): {}", String::from_utf8_lossy(&out.stdout)));
        let sent_msgs = sent.lock().unwrap().clone();
        let stop_count = *stops.lock().unwrap();
        (parsed, sent_msgs, stop_count)
    }

    #[test]
    fn pty_join_handles_esc_typing_ctrl_c_and_restores_termios() {
        if run_child_if_requested() {
            return;
        }
        let (res, sent, stops) = run_pty_case(
            "esc",
            "unix_pty::pty_join_handles_esc_typing_ctrl_c_and_restores_termios",
            "esc_type_ctrlc",
            5.0,
        );
        assert_eq!(res["ok"], true, "PTY case failed: {res}");
        assert_eq!(res["raw_seen"], true, "PTY should enter raw mode: {res}");
        assert_eq!(res["termios_restored"], true, "PTY termios must restore on Ctrl+C: {res}");
        assert!(stops >= 1, "Esc must trigger door stop (got {stops}): {res}");
        assert_eq!(sent, vec!["hello from pty".to_owned()], "typed message must reach door: {res}");
    }

    #[test]
    fn pty_join_leave_command_exits_and_restores_termios() {
        if run_child_if_requested() {
            return;
        }
        let (res, _sent, stops) = run_pty_case(
            "leave",
            "unix_pty::pty_join_leave_command_exits_and_restores_termios",
            "leave_cmd",
            5.0,
        );
        assert_eq!(res["ok"], true, "PTY /leave case failed: {res}");
        assert_eq!(res["termios_restored"], true, "PTY termios must restore on /leave: {res}");
        assert_eq!(stops, 0, "/leave must not send Stop");
    }

    #[test]
    fn pty_join_handoff_preserves_buffered_keys() {
        if run_child_if_requested() {
            return;
        }
        let (res, sent, stops) = run_pty_case(
            "burst",
            "unix_pty::pty_join_handoff_preserves_buffered_keys",
            "handoff_burst",
            5.0,
        );
        assert_eq!(res["ok"], true, "PTY handoff burst failed: {res}");
        assert_eq!(res["termios_restored"], true, "PTY termios must restore after burst /leave: {res}");
        assert_eq!(stops, 0, "handoff burst must not trigger Stop");
        assert_eq!(sent, vec!["burst-msg".to_owned()], "zero keys may be lost during handoff: {res}");
    }
}
