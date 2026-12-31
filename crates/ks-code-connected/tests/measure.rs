//! Numbers, not checks: `cargo test --release -p ks-code-connected --test measure -- --ignored --nocapture --test-threads 1`.
//! With `KARYA_CONNECTED_A` and `KARYA_CONNECTED_B` another version's program is measured by the same code.

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::{Dice, Relay, Two, chats, model};
use ks_code_core::ledger::{Mode, TurnOutcome};

fn ms(time: Duration) -> f64 {
    (time.as_secs_f64() * 10_000.0).round() / 10.0
}

fn signal(pid: u32, what: &str) {
    assert!(Command::new("/bin/kill").args([what, &pid.to_string()]).status().unwrap().success());
}

/// Processor time of a program so far, in seconds.
fn cpu(pid: u32) -> f64 {
    let out = Command::new("/bin/ps").args(["-o", "cputime=", "-p", &pid.to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().split(':').fold(0.0, |all, part| all * 60.0 + part.parse::<f64>().unwrap_or(0.0))
}

#[test]
#[ignore = "measures"]
fn first_sync() {
    for (what, count, turns, output) in [("small chats", 60, 6, 3000), ("tool output", 30, 20, 30_000)] {
        for run in 0..3 {
            let mut two = Two::paired("sync");
            let (project, threads) = chats(&mut two.a.ledger, "work", count, turns, output);
            let entries: Vec<usize> = threads.iter().map(|t| two.a.ledger.entries(t).unwrap().len()).collect();
            let before = two.relay.bytes();
            let begun = Instant::now();
            two.a.share(&project);
            let newest = threads.len() - 1;
            two.until(300, "the newest chat", |t| t.b.has(&threads[newest], entries[newest]));
            let first = begun.elapsed();
            two.until(300, "all chats", |t| threads.iter().zip(&entries).all(|(id, n)| t.b.has(id, *n)));
            let all = begun.elapsed();
            two.quiet();
            let after = two.relay.bytes();
            println!("{what} run {run}: to the reader {} bytes, back {} bytes, newest chat {} ms, all {} ms", after.1 - before.1, after.0 - before.0, ms(first), ms(all));
        }
    }
}

#[test]
#[ignore = "measures"]
fn live_messages() {
    let mut two = Two::paired("live");
    let (project, threads) = chats(&mut two.a.ledger, "work", 3, 2, 3000);
    two.a.share(&project);
    let thread = &threads[2];
    two.until(30, "synced", |t| t.b.has(thread, 1));
    two.quiet();
    let peer = two.a.peer.as_ref().unwrap().key;
    let mut dice = Dice(3);
    let (start, begun) = (two.relay.all(), Instant::now());
    let turn = two.a.ledger.begin_turn(thread, "one more", &model(), Mode::Quick).unwrap();
    let mut text = String::new();
    let mut waits = Vec::new();
    for _ in 0..100 {
        text.push_str(&dice.output(60));
        two.a.sync.as_mut().unwrap().live(&two.a.ledger, peer, thread, Some((&turn, &text))).unwrap();
        let at = Instant::now();
        two.a.pump();
        two.until(10, "the live text", |t| t.b.sync.as_ref().unwrap().live_of(t.b.peer.as_ref().unwrap().key, thread) == Some(&text));
        waits.push(at.elapsed());
    }
    two.a.ledger.end_turn(thread, &turn, &model(), &text, TurnOutcome::Done, "").unwrap();
    two.a.sync.as_mut().unwrap().live(&two.a.ledger, peer, thread, None).unwrap();
    two.a.pump();
    two.quiet();
    waits.sort();
    println!("100 live updates and the answer ({} bytes of text): {} bytes, one takes median {} ms, p95 {} ms; {} ms in all", text.len(), two.relay.all() - start, ms(waits[50]), ms(waits[95]), ms(begun.elapsed()));
}

#[test]
#[ignore = "measures"]
fn idle() {
    let mut two = Two::paired("idle");
    let (bytes, cpus) = (two.relay.all(), [cpu(two.a.pid), cpu(two.b.pid)]);
    two.wait(Duration::from_secs(60));
    println!("60 s idle: {} bytes, processor {:.2} s and {:.2} s", two.relay.all() - bytes, cpu(two.a.pid) - cpus[0], cpu(two.b.pid) - cpus[1]);
}

/// The process stands still as in a computer that sleeps; the other side has given up after 45 s.
#[test]
#[ignore = "measures"]
fn after_sleep() {
    for listener in [false, true] {
        let mut two = Two::paired("sleep");
        let pid = if listener { two.a.pid } else { two.b.pid };
        signal(pid, "-STOP");
        two.wait(Duration::from_secs(70));
        let woke = Instant::now();
        signal(pid, "-CONT");
        two.until(200, "connected again", |t| t.a.online && t.b.online && t.a.since > Some(woke) && t.b.since > Some(woke));
        println!("{} slept 70 s: connected again {} ms after it woke", if listener { "the listening one" } else { "the connecting one" }, ms(woke.elapsed()));
    }
}

/// No way to the other computer for a while, then there is one again.
#[test]
#[ignore = "measures"]
fn after_no_network() {
    for away in [20, 100, 160] {
        let mut two = Two::paired("away");
        two.relay.open(false);
        two.wait(Duration::from_secs(away));
        two.relay.open(true);
        let back = Instant::now();
        two.until(200, "connected again", |t| t.a.online && t.b.online);
        println!("no network for {away} s: connected again {} ms after it was back", ms(back.elapsed()));
    }
}

/// The other computer has another address from now on.
#[test]
#[ignore = "measures"]
fn after_another_address() {
    let mut two = Two::paired("moved");
    two.relay.open(false);
    let other = Relay::new("[::1]:0", two.a.listens.unwrap());
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(120) && !two.b.online {
        two.wait(Duration::from_millis(100));
    }
    println!("another address ({}): {}", if other.at.is_ipv6() { "IPv6" } else { "IPv4" }, if two.b.online { format!("connected again after {} ms", ms(begun.elapsed())) } else { "not connected within 120 s".into() });
}
