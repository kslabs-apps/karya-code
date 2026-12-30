//! How large and how slow a store with 10,000 tool calls is. A measurement, not a test:
//!
//! `KS_BENCH_DIR=~/aiDevTest/karya-ledger/new cargo test --release -p ks-code-core --test ledger_size -- --ignored --nocapture`
//!
//! It asks git for [`COMMIT`], so it has to run inside the repository. Without `KS_BENCH_DIR` the store goes to a temporary folder and is removed. With it, a store that is there is only
//! measured, so an older version's store can be opened by a newer version. `KS_BENCH_CALLS` makes a smaller one.
//!
//! **What is in it.** Nothing is invented: the texts are cut out of this repository as it was at [`COMMIT`], so they
//! compress as real work does. The program parts that others wrote (whisper.cpp) are left out: they are long tables
//! that would flatter the numbers. Of the calls, about 35 % read a file, 20 % are matches of a search, 15 % are diffs
//! from the history, 15 % write a file (code inside JSON, as a model sends it), 10 % are the output of a command and
//! 5 % are JSON. The size of each is between 10 and 200 KB, evenly on a logarithmic scale (63 KB on average), which
//! gives about 0.6 GB. Everything follows from [`SEED`] except the nonces.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use ks_code_core::ledger::{Body, CallId, Event, FILE, Key, Ledger, MessageId, Mode, ModelRef, Role, ToolStatus, TurnId, TurnOutcome};

/// A small generator with a fixed start (xorshift64*), as in the ledger's own tests.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % sides
    }
}

const COMMIT: &str = "6e554da";
const SEED: u64 = 0x4B61_7279_6131_3930;
const THREADS: usize = 50;
const CALLS: usize = 10_000;
const CALLS_IN_A_TURN: usize = 8;

fn key() -> Key {
    Key::new("bench", &[9; 32]).unwrap()
}

fn git(arguments: &[&str]) -> String {
    let out = Command::new("git").args(arguments).output().expect("git");
    assert!(out.status.success(), "git {arguments:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Real texts, and pieces of them as tools give them.
struct Corpus {
    files: Vec<(String, String)>,
    json: String,
    diffs: String,
    dice: Dice,
}

impl Corpus {
    fn new() -> Corpus {
        let names = git(&["ls-tree", "-r", "--name-only", "--full-tree", COMMIT]);
        let ends = [".rs", ".md", ".mjs", ".toml", ".sh", ".json", ".sql"];
        let wanted = names.lines().filter(|n| !n.contains("/engine/") && ends.iter().any(|e| n.ends_with(e)));
        let files: Vec<_> = wanted.map(|n| (n.to_owned(), git(&["show", &format!("{COMMIT}:{n}")]))).filter(|(_, t)| t.len() > 2000).collect();
        let json = files.iter().filter(|(n, _)| n.ends_with(".json")).map(|(_, t)| t.as_str()).collect::<String>();
        let diffs = git(&["log", "-p", "-60", "--no-merges", "--no-color", "--no-ext-diff", "--format=commit %H", COMMIT, "--", ":(top,exclude)*/engine/*"]);
        assert!(files.len() > 100 && json.len() > 100_000 && diffs.len() > 500_000, "{} files, {} JSON, {} diffs", files.len(), json.len(), diffs.len());
        Corpus { files, json, diffs, dice: Dice(SEED) }
    }

    /// 10 to 200 KB, evenly on a logarithmic scale.
    fn size(&mut self) -> usize {
        (10_000.0 * 20f64.powf(self.dice.roll(1_000_000) as f64 / 1e6)) as usize
    }

    /// `size` bytes of `text` from a random line on, going on at its beginning.
    fn piece(dice: &mut Dice, text: &str, size: usize) -> String {
        let mut out = String::with_capacity(size + 200);
        let mut at = text.floor_char_boundary(dice.roll(text.len()));
        at += text[at..].find('\n').map_or(0, |n| n + 1);
        while out.len() < size {
            let end = text.floor_char_boundary((at + size - out.len()).min(text.len()));
            out.push_str(&text[at..end]);
            at = 0;
        }
        out
    }

    /// Whole files after one another from a random one on, until `size` is reached.
    fn code(&mut self, size: usize) -> (String, String) {
        let mut at = self.dice.roll(self.files.len());
        let name = self.files[at].0.clone();
        let mut out = Self::piece(&mut self.dice, &self.files[at].1, size.min(self.files[at].1.len()));
        while out.len() < size {
            at = (at + 1) % self.files.len();
            let text = &self.files[at].1;
            out.push_str(&text[..text.floor_char_boundary(size - out.len())]);
            if size - out.len() < 4 {
                break;
            }
        }
        (name, out)
    }

    fn matches(&mut self, size: usize) -> (String, String) {
        const WORDS: [&str; 12] = ["let ", "fn ", "self", "pub", "use ", "match", "the ", "thread", "Err", "path", "test", "text"];
        let word = WORDS[self.dice.roll(WORDS.len())];
        let (mut out, mut at) = (String::new(), self.dice.roll(self.files.len()));
        'all: loop {
            let (name, text) = &self.files[at];
            for (n, line) in text.lines().enumerate().filter(|(_, l)| l.contains(word)) {
                out.push_str(&format!("{name}:{}: {}\n", n + 1, line.trim()));
                if out.len() >= size {
                    break 'all;
                }
            }
            at = (at + 1) % self.files.len();
        }
        (word.into(), out)
    }

    /// What `cargo test` writes: the names are those of the real tests.
    fn command(&mut self, size: usize) -> String {
        let (mut out, mut at) = (String::from("running 1206 tests\n"), self.dice.roll(self.files.len()));
        while out.len() < size {
            let (name, text) = &self.files[at];
            let module = name.trim_end_matches(".rs").rsplit("src/").next().unwrap().replace('/', "::");
            for test in text.lines().filter_map(|l| l.trim().strip_prefix("fn ")).filter_map(|l| l.split('(').next()) {
                out.push_str(&format!("test {module}::{test} ... ok\n"));
            }
            at = (at + 1) % self.files.len();
        }
        out.truncate(out.floor_char_boundary(size));
        out
    }

    /// Name, input and output of one call.
    fn call(&mut self) -> (&'static str, String, String) {
        let size = self.size();
        match self.dice.roll(100) {
            0..35 => {
                let (name, text) = self.code(size);
                ("read", serde_json::json!({ "path": name, "from": 1 }).to_string(), text)
            }
            35..55 => {
                let (word, text) = self.matches(size);
                ("search_code", serde_json::json!({ "text": word, "folder": "" }).to_string(), text)
            }
            55..70 => ("run", serde_json::json!({ "command": "git diff HEAD~1" }).to_string(), Self::piece(&mut self.dice, &self.diffs, size)),
            70..85 => {
                let (name, text) = self.code(size);
                ("write", serde_json::json!({ "path": name, "content": text }).to_string(), "The file was written.".into())
            }
            85..95 => ("run", serde_json::json!({ "command": "cargo test --workspace" }).to_string(), self.command(size)),
            _ => ("server", serde_json::json!({ "method": "list" }).to_string(), Self::piece(&mut self.dice, &self.json, size)),
        }
    }

    /// What a person or a model writes: a few sentences of the specs.
    fn words(&mut self, size: usize) -> String {
        let specs: Vec<usize> = (0..self.files.len()).filter(|i| self.files[*i].0.ends_with(".md")).collect();
        let at = specs[self.dice.roll(specs.len())];
        Self::piece(&mut self.dice, &self.files[at].1, size)
    }
}

fn fill(folder: &Path, calls: usize) {
    let mut corpus = Corpus::new();
    let mut l = Ledger::open(folder, &key()).unwrap();
    l.enable_v2_events();
    let project = l.add_project("bench", None).unwrap();
    let threads: Vec<_> = (0..THREADS).map(|_| l.start_thread(&project, Some(ModelRef::new("one", "large"))).unwrap()).collect();
    let (mut bytes, mut waited, mut done) = (0, Duration::ZERO, 0);
    let mut id = 0u64;
    let mut next = || {
        id += 1;
        format!("{:032x}", u128::from(id).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835))
    };
    let mut kept = std::env::var_os("KS_BENCH_TEXTS").map(|f| File::create(f).unwrap());
    while done < calls {
        let (thread, model, turn) = (threads[corpus.dice.roll(THREADS)].clone(), ModelRef::new("one", "large"), TurnId(next()));
        let mut events = vec![
            Event::MessageAdded { thread: thread.clone(), message: MessageId(next()), role: Role::User, text: corpus.words(300), model: None },
            Event::TurnStarted { thread: thread.clone(), turn: turn.clone(), model: model.clone(), mode: Mode::Quick },
        ];
        for _ in 0..CALLS_IN_A_TURN.min(calls - done) {
            let ((name, input, output), call) = (corpus.call(), CallId(next()));
            bytes += input.len() + output.len();
            if let Some(kept) = &mut kept {
                use std::io::Write;
                for text in [&input, &output] {
                    kept.write_all(&(text.len() as u32).to_le_bytes()).and_then(|()| kept.write_all(text.as_bytes())).unwrap();
                }
            }
            events.push(Event::ToolCalled { thread: thread.clone(), call: call.clone(), name: name.into(), input });
            events.push(Event::ToolFinished { thread: thread.clone(), call, status: ToolStatus::Done, output });
            done += 1;
        }
        events.push(Event::MessageAdded { thread: thread.clone(), message: MessageId(next()), role: Role::Assistant, text: corpus.words(1200), model: Some(model) });
        events.push(Event::TurnEnded { thread, turn, outcome: TurnOutcome::Done, detail: String::new() });
        let start = Instant::now();
        l.append(&events).unwrap();
        waited += start.elapsed();
    }
    println!("made: {calls} calls, {:.1} MB of inputs and outputs, written in {:.1} s ({:.2} ms for each call)", bytes as f64 / 1e6, waited.as_secs_f64(), waited.as_secs_f64() * 1e3 / calls as f64);
}

/// Median and best of what `what` takes, in milliseconds.
fn timed<T>(rounds: usize, mut what: impl FnMut() -> T) -> (f64, f64) {
    let mut all: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            let out = what();
            let took = start.elapsed().as_secs_f64() * 1e3;
            drop(out);
            took
        })
        .collect();
    all.sort_by(f64::total_cmp);
    (all[rounds / 2], all[0])
}

#[test]
#[ignore = "a measurement, not a test"]
fn ten_thousand_tool_calls() {
    let calls = std::env::var("KS_BENCH_CALLS").map_or(CALLS, |n| n.parse().unwrap());
    let given = std::env::var_os("KS_BENCH_DIR").map(PathBuf::from);
    let folder = given.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("ks-code-bench-{}", std::process::id())));
    std::fs::create_dir_all(&folder).unwrap();
    if !folder.join(FILE).exists() {
        fill(&folder, calls);
    }
    println!("(a) {FILE}: {:.1} MB", std::fs::metadata(folder.join(FILE)).unwrap().len() as f64 / 1e6);
    // SQLite counts for the whole program, and nothing else here uses it.
    let used = || unsafe { rusqlite::ffi::sqlite3_memory_used() } as f64 / 1e6;
    let before = used();
    let l = Ledger::open(&folder, &key()).unwrap();
    println!("(b) SQLite's memory after unlock(): {:.1} MB", used() - before);
    let project = l.projects().unwrap().remove(0);
    let largest = l.threads(&project.id, false).unwrap().into_iter().max_by_key(|t| l.entries(&t.id).unwrap().len()).unwrap();
    let entries = l.entries(&largest.id).unwrap();
    let bytes: usize = entries.iter().map(|e| if let Body::Tool { input, result, .. } = &e.body { input.len() + result.as_ref().map_or(0, |r| r.1.len()) } else { 0 }).sum();
    let (n, tools) = (entries.len(), entries.iter().filter(|e| matches!(e.body, Body::Tool { .. })).count());
    drop(entries);
    let (median, best) = timed(9, || l.entries(&largest.id).unwrap());
    let other = l.threads(&project.id, false).unwrap().into_iter().find(|t| t.id != largest.id).unwrap();
    let first: Vec<f64> = (0..5).map(|_| {
        l.entries(&other.id).unwrap(); // so that nothing of the largest one is kept
        timed(1, || l.entries(&largest.id).unwrap()).0
    }).collect();
    println!("(d) the first time: {first:.1?} ms");
    println!("(d) entries() of the largest thread ({n} entries, {tools} calls, {:.1} MB): median {median:.1} ms, best {best:.1} ms", bytes as f64 / 1e6);
    let (median, best) = timed(5, || l.threads(&project.id, false).unwrap().iter().map(|t| l.entries(&t.id).unwrap().len()).sum::<usize>());
    println!("(e) entries() of all {THREADS} threads: median {median:.0} ms, best {best:.0} ms");
    drop(l);
    let (median, best) = timed(5, || Ledger::open(&folder, &key()).unwrap());
    println!("(c) Ledger::open with rebuild: median {median:.0} ms, best {best:.0} ms");
    if given.is_none() {
        std::fs::remove_dir_all(&folder).unwrap();
    }
}

/// Measures peak memory (via `rusage` on Unix / process stats) and Phase 2 writer/UI pause while
/// streaming-compacting a 1.8.0 (v1) store into v2 with a live concurrent write.
///
/// `KS_STREAM_BENCH_SRC=~/aiDevTest/karya-ledger/base cargo test --release -p ks-code-core --test ledger_size streaming_compact_bench -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a test"]
fn streaming_compact_bench() {
    use std::sync::atomic::AtomicBool;
    let src = std::env::var_os("KS_STREAM_BENCH_SRC").map(PathBuf::from).expect("set KS_STREAM_BENCH_SRC");
    let dst = std::env::temp_dir().join(format!("ks-stream-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::create_dir_all(&dst).unwrap();
    std::fs::copy(src.join(FILE), dst.join(FILE)).unwrap();
    let before_bytes = std::fs::metadata(dst.join(FILE)).unwrap().len();
    let mut l = Ledger::open(&dst, &key()).unwrap();
    assert_eq!(l.user_version().unwrap(), 2, "source fixture must stay user_version=2 on open");
    assert!(l.has_v1_events().unwrap());
    l.enable_v2_events();
    let p = l.projects().unwrap().remove(0);
    let t = l.threads(&p.id, false).unwrap().remove(0);
    let before_entries_count = l.entries_without_tool_texts(&t.id).unwrap().len();

    let plan = l.prepare_background_compact().unwrap();
    let cancel = AtomicBool::new(false);

    let rss_kb = || -> u64 {
        let out = Command::new("/bin/ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().ok();
        out.and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    };
    let rss_before = rss_kb();
    let (rss_tx, rss_rx) = std::sync::mpsc::channel();
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let done_bg = std::sync::Arc::clone(&done);
    let sampler = std::thread::spawn(move || {
        let mut peak = rss_before;
        while !done_bg.load(std::sync::atomic::Ordering::Relaxed) {
            peak = peak.max(rss_kb());
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = rss_tx.send(peak);
    });

    let t0 = Instant::now();
    let staged = ks_code_core::ledger::stage_compact_to_v2(&plan, &cancel).unwrap();
    let stage_ms = t0.elapsed().as_secs_f64() * 1e3;
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = sampler.join();
    let rss_peak = rss_rx.recv().unwrap_or(rss_before);
    let rss_delta_mb = rss_peak.saturating_sub(rss_before) as f64 / 1024.0;

    // Concurrent write arriving before Phase 2 catch-up.
    let call = l.call_tool(&t.id, &ModelRef::new("one", "large"), "", "read", "{\"live\":true}").unwrap();
    l.finish_tool(&t.id, &call, ToolStatus::Done, &"live concurrent line\n".repeat(100)).unwrap();

    let t1 = Instant::now();
    let verifier = l.finish_background_compact(staged).unwrap();
    let pause_ms = t1.elapsed().as_secs_f64() * 1e3;
    assert!(dst.join("conversations.db.old").exists());
    assert!(!l.has_v1_events().unwrap());
    assert_eq!(l.user_version().unwrap(), 3);
    assert_eq!(l.entries_without_tool_texts(&t.id).unwrap().len(), before_entries_count + 1);

    let t2 = Instant::now();
    verifier.verify_and_remove_old(&dst).unwrap();
    let verify_ms = t2.elapsed().as_secs_f64() * 1e3;
    assert!(!dst.join("conversations.db.old").exists());
    let after_bytes = std::fs::metadata(dst.join(FILE)).unwrap().len();
    drop(l);
    let _ = std::fs::remove_dir_all(&dst);

    println!(
        "stream_compact: {:.1} MB -> {:.1} MB (-{:.1}%), stage={:.0} ms, rss_before={:.1} MB, rss_peak={:.1} MB, rss_delta={:.1} MB, phase2_pause={:.1} ms, verify_and_rm_old={:.0} ms",
        before_bytes as f64 / 1e6,
        after_bytes as f64 / 1e6,
        (1.0 - after_bytes as f64 / before_bytes as f64) * 100.0,
        stage_ms,
        rss_before as f64 / 1024.0,
        rss_peak as f64 / 1024.0,
        rss_delta_mb,
        pause_ms,
        verify_ms
    );
}
