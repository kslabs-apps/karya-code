---
type: Handover
title: Security review of Connected Computers
description: For whoever reviews the network program before its release - what was chosen and why, where it is in the code, what to look at, and what is known to be open.
tags: [security, review, pairing, tls, cryptography]
---

# Security review of Connected Computers

For somebody who did not write it. [The design](connected-computers.md) has the threats. **Nothing here may be released before this review**, above all `jpake.rs`: it is hand-written, and tests show that it does what was meant, not that what was meant is safe.

Scope: `crates/ks-code-connected` (the program) and `crates/ks-code-connected-wire` (what is said). The app's side (copies of threads, the right to write) is built too, in `ks-code-core/src/connected/` and `ledger/leases.rs`, and has had **no independent review**; its risks are [below](#the-apps-side-sharing-and-the-right-to-write). No screen uses it yet. Commands on the other computer do not exist.

## What was chosen

| Choice | Where | Why, and what to question |
|---|---|---|
| J-PAKE over ristretto255, SHA-512 for challenges, HMAC-SHA256 | `jpake.rs` | RFC 8236 allows any group of prime order but does not name this one. Encodings are ours: see the head of the file |
| The PIN becomes a number by SHA-512 with a label | `First::new` | RFC 8236 leaves it open. Zero is refused |
| Identity = role and public key; every proof also covers TLS's exported keying material | `pairing.rs` `place`, `jpake.rs` `challenge` | binds J-PAKE to this TLS session, so nobody in between can pass it on |
| Each side counts a try before it sends its round 2 | `pairing.rs` `listening` and `joining`, `node.rs` `spend` | from then on the other side can test one guess without answering |
| The connecting side confirms first | `pairing.rs` | a wrong guess gets no confirmation back |
| Raw Ed25519 keys (RFC 7250), one check for both directions | `tls.rs` `Keys` | `dangerous()` of rustls is used on purpose: there is no authority. The signature is still checked by rustls' own function |
| Who comes in is decided in the handshake | `node.rs` `accept_all` | while a PIN is shown every key gets through TLS; `greet` and `pair` then decide |
| A token beside the key | `node.rs` `greet` | 256 random bits; the listening side keeps the SHA-256. Compared in ordinary time: it is a hash of a random value |
| TLS 1.3 only, no tickets, no early data, no name | `tls.rs` | |

## What a reviewer must look at

1. **`jpake.rs`, line by line** against RFC 8236 (3.2, 5) and 8235 (3). Is the base of the second proof right on each side (`g1+g3+g4`, `g1+g2+g3`)? Is every point from outside checked for the neutral element? Is there a way to send a round that makes the key known without the PIN? Are the secret numbers handled in constant time (they are only used in `curve25519-dalek`'s ordinary operations)?
2. **One guess for each run.** Can anything be learned about the PIN before `spend`? Can a run end without it being counted after round 2 went out? Can two runs use the same PIN at once (`busy`)? The joining side: can it be brought to more than 10 an hour?
3. **The order of the last steps** in `listening`: the token is sent, the other side says `kept`, and only then `Guard::keep` writes the entry, decides the result and tells the app, all in one step. Until then the token is worth nothing. When the window is closed in the moment after `kept` was sent, the other computer may believe that it is paired; it is refused when it connects. A pairing may go on only while its `Talk` is in `State`; closing the window and revoking take it out.
4. **`Keys`:** a key is exactly 44 bytes with a fixed beginning. Does rustls ever take a connection without asking it? Tests cover no key, a foreign key, and a key without its private half.
5. **Limits before a side is known:** 4 connections, 10 seconds and 64 KB for each, 4 KB a message (`Timed`, `SMALL`, `MOST_UNKNOWN`).
6. **`frame.rs` and `Message::read`:** everything a paired but malicious computer can send. Memory is bounded by 8 MB a message and what has been read from the socket.
7. **Revoking** (`Node::hear`): key, token and a running pairing go, then the link is cut. `Paired` may have been on its way to the app already; the app must drop it. A message that was being given to the app at that moment may still arrive there; the app must drop what comes from a computer that it revoked.
8. **Secrets:** PIN, token and private key are in `Secret`, wiped when let go of, and not printed. `ring` cannot wipe its hashes and HMAC keys, so they are written over (`jpake.rs` `over`), which does not reach copies that the compiler made. Copies inside serde, the pipe's buffers and TLS are not wiped.

## Known, and accepted so far

- Somebody in the network can use up the three tries while a PIN is shown, or keep pairing busy. The person sees it failing and cannot pair; nothing is let in.
- Four silent connections keep others out for 10 seconds at a time. A link that runs is not touched.
- **Pairing again can leave the side that typed the PIN refused.** It believes that it is paired once it sent `kept`. When the window is closed there, or the connection is lost, in that moment, the other side keeps nothing. The new token has already taken the old one's place, so this also happens to a computer that was paired before. It is refused, never let in wrongly; pairing once more helps.
- **A short, false `Revoked` right after pairing.** The computer is let in and the app is told in one step, and that step waits for a slow app. Meanwhile the other side may connect and hear `Revoked`. Its program tries again by itself. The app must not take `Revoked` as final: not forget the computer, and not show it as removed before it has lasted a while.
- Both counts of ten wrong PINs in an hour are in memory: a new start of the program begins again. Only the person at the computer can start it and open a PIN.
- Who listens tells everybody on the network that Karya Code is there (the purpose `karya-link` in the handshake).
- Two computers with the same private key, after a copy of a whole profile, would pass for each other. Pairing a key with itself is refused.
- The program trusts the app completely, and what comes from its input.

## The first independent review

Of commit `5317de7`, on 2026-12-20, with attack programs. It found the J-PAKE core right, also against the closed form of RFC 8236, and these faults around it. Each got a test that failed on the old code, except where the last column says otherwise. The fixes were reviewed again the same day: all seven are closed, and two faults of the pairing's end were left (below).

| | Found | Done | Test |
|---|---|---|---|
| 1, medium | Revoking was undone by a pairing with the same computer that ran at that moment, on both sides | Revoking ends that pairing; nothing is put back afterwards (see A and B) | `revoking_holds_while…`, `revoking_ends_a_pairing…` |
| 2, medium | Deadlock when a link ended while the app was slow: a lock on the reason was held while others were waited for | The reason is a `OnceLock`: there is no lock left to hold; `end` cuts the links after it has let go of the state | `nothing_is_locked…`, `a_slow_app_stops_nothing…` |
| 3, medium | Bytes after TLS's goodbye kept a thread busy for ever | Reading ends with the goodbye | `what_comes_after_the_goodbye…` |
| 4, low | The 8 signs could be made to fit in seconds | 20 hex digits, and the TLS session is in them, so nothing can be prepared | `the_signs_are_too_many…` |
| 5, low | No limit for the side that types the PIN; a stranger's reasons looked like facts | 10 an hour for all addresses together, which is stricter than a limit for each; `claimed` | `a_pin_is_not_typed…`, `what_a_stranger_claims…` |
| 6, low | A message of 8 MB could take 147 MB | `say` is read first and then only the fields of that message; lists end at their limit | `tests/memory.rs`: at most 3 times the size |
| 7, low | A failed join took the listening side's connection out of reach; a late yes could answer the next question; misleading names; `open` was wrong; secrets not wiped | A place of its own for each side; questions have numbers; `is_computer_name`; `Guard::open`; wiped as far as it goes | one for each of the first four. The numbers and the names are new words, so no test could fail before. Wiping has no test |

### The second look

Of commit `24a3e6e`, again with attack programs. The fixes were looked at once more (below).

| | Found | Done | Test |
|---|---|---|---|
| A, medium | The window was closed in the second after `kept`: the app heard that pairing failed, but the computer was let in | One step under one lock decides and tells | `a_pairing_that_failed_lets_nobody_in` |
| B, medium | The new token counted before `kept`; a link opened with it outlived the failed pairing | Nothing is written before `kept`, so there is no such link and nothing to take back; `forget` is gone | the same |
| C, nit | `{"say":{"stop":null}}` was read as `"stop"`, and so were reasons | Only texts (`word`) | `what_is_unknown_or_cannot_be…`, `a_reason_is_a_word…` |
| D | A `RUSTFLAGS` in the environment takes the `serial` backend away without a word | On x86-64 the program does not compile without it | compiled for Windows with such a `RUSTFLAGS`: refused |

**The rule that holds now:** after the app heard `PairingFailed` for a computer, no link with it exists and none can be opened, unless it was paired before, and then only with its old token. The test goes through four ends of a pairing, each with a computer that was known before and one that was not.

### After the second look

`56496b9` was looked at again and found fit for an outside review. Since then one thing in `pairing.rs` changed:

- **The reason for an end could get lost.** The side that ends a pairing waits a second for the other one to go. A person who said yes later than that made their program write into a closed connection, and sometimes it then said "not reached" instead of "not agreed" (8 of 160 runs). Now what has already come is read first (`Session::receive_now`): 0 of 160. Test: `who_answers_late…`. Nothing about who is let in changed.

## The app's side: sharing and the right to write

Not reviewed by somebody else. Known, from its code and tests:

| Risk | What happens, and what is left |
|---|---|
| **Given, then unshared.** The first computer gives a thread and stops sharing its project, or a thread that it comes from becomes private, before the other one has taken it | Nobody can write in it: the first gave it away, the second never had it. Nothing is lost; the first still has all of it. Share it again and press "Continue here" there once more, or "Continue a copy here" on the first. The screen has to say so |
| **Given, and the other computer is gone for good** | The same. Only a copy helps; there is no "take it anyway", since the other one may have written already |
| **A backup put back** on the computer that has the right, or an older app that writes | Two histories. The hash finds it at the next connection (`Overtaken`, `Different`), not before: what was written in between is in both, and goes on as a copy |
| **An older app obeys nothing.** It does not know the row `leases` | It can write in a thread that was given away. Nothing is lost, but the thread can then only be copied |
| **The row `leases` cannot be read** (damaged, or from a newer app) | The ledger refuses to write in any thread, rather than guess |
| **What is taken stays.** Events of a thread that was continued here are in this computer's own ledger for good | Every event was checked as at any start. Revoking does not take them out |
| **A paired computer can lie about its own threads:** times, models, who said what | The ledger checks the form and order, not the truth. It cannot change a thread that is held here |
| **It can fill the disk and the memory** up to `MOST_KEPT`, 256 MB of events for each computer, and up to 100 000 projects and threads in an offer | Beyond that a thread is refused and shown, and asked for again at the next connection. The texts of a copy are in memory too while it is open; how much 256 MB take there was not measured |
| **The app has to call** `poll` at the time that `next_look` says | Otherwise a lost question waits until the next connection. Who may write never depends on time |
| **The copy of the ledger before the first "Continue here"** needs as much room on the disk again | Without it nothing is given or taken |

What a reviewer should try: to make two computers believe that they hold a thread; to get an event into `conversations.db` that was not asked for; to be sent something of a private or unshared thread; to leave a thread where no copy can be made.

## Known advisories, looked up on 2026-12-20

| Crate | Advisory | Us |
|---|---|---|
| `curve25519-dalek` 4.1.3 | RUSTSEC-2026-0620: wrong results with AVX-512 for points that an attacker chose. Fixed only in 5.1.0 | 4.1.3 is in the affected range, but only when built with a nightly compiler for x86-64. `.cargo/config.toml` also sets its `serial` backend for Windows, which has none of that code. A `RUSTFLAGS` in the environment replaces that setting, as in the CI job of Karya Voice, which does not build this program; `src/lib.rs` therefore refuses to compile on x86-64 without it. The setting holds for the app too, which checks its updates with the same crate, but there nothing refuses |
| `rustls` 0.23.46 | 2026-0285, 0346, 0349 | fixed in 0.23.45 and 0.23.46. 0.23.47 has one more fix of the same kind, for servers that take early data; ours does not |
| `rustls-webpki` 0.103.17 | 2026-0382 | fixed in 0.103.16; certificates are not used |
| `ring` 0.17.14 | 2025-0009 | fixed in 0.17.12 |

Older advisories of these crates were seen in the list by title only. Look again before the release.

## How it was tested

`cargo test -p ks-code-connected -p ks-code-connected-wire`, for the app's side `cargo test -p ks-code-core connected`, and with two real programs `tests/two_computers.py`. Results and what was not proven are in [the design](connected-computers.md#state).

**No published test vectors fit.** RFC 8235 and 8236 have none for any group. Instead: the first multiples of the generator from RFC 9496, and `tests/jpake_second.py`, a second implementation with its own arithmetic. It has the same author, so it finds slips in writing, not mistakes in understanding.

## 1.3.0: what each piece guards against, and where it is

For the review of the whole track, as merged with 1.2.0 on `feat/connected-computers`. Line numbers are of the commit that wrote this section; the names next to them stay.

### Threat model in one table

| Piece | Guards against | Does not guard against |
|---|---|---|
| **J-PAKE PIN**: 6 digits, 2 minutes, one computer, 3 tries | a stranger in the network who wants to be paired; somebody in between during pairing (the proofs and the confirmation cover TLS's exported keying material) | somebody who sees the screen; a person who agrees to wrong signs |
| **Pinned Ed25519, TLS 1.3 only** | listening and changing traffic; a computer with another key; downgrade (no TLS 1.2 in the build: rustls without its `tls12` feature); resumption and early data | traffic analysis: who talks with whom, when, how much |
| **256-bit token, only its SHA-256 kept by the listener** | a copied key without the token; a stolen list of paired computers on the listening side (hashes only) | a stolen whole profile of the connecting side, which has key and token: revoke it |
| **Revoking at once** | a lost or stolen computer from then on: link cut, key and token gone, a running pairing with it ended, never let in again | what it already has |
| **At most 8 computers** | an unbounded list and its state; pairing is refused at 8 on both sides, and a ninth is refused even at the last step | |
| **One writer (lease)** | two computers writing into one thread, whatever is lost, doubled, late or crashed; no clock in it | an older app, which does not know the lease row: it is found by the hash, and a copy is offered |
| **Dictionary of dictation** | its words on a server or on a computer that is not paired; a file sealed with the wrong key or damaged being written over; entries that learning here would refuse | a paired computer that is taken over: it can empty the dictionary on all |

### Where each promise is

| Promise | Code | Tests |
|---|---|---|
| **J-PAKE** | `crates/ks-code-connected/src/jpake.rs` 1-239 (all of it); its use in `pairing.rs` 154-161 `listen`, 163-195 `listening`, 206-233 `joining`, 235-257 `both_agree` | `jpake_test.rs`, `pairing_test.rs`, `tests/jpake_second.py` |
| **PIN: 6 digits** | `pairing.rs` 144-152 `new_pin` (no bias: numbers above 4 294 000 000 are drawn again) | `pins_have_six_digits_and_all_of_them` |
| **PIN: 2 minutes, 3 tries, 10 an hour** | `node.rs` 42-53 `Pace::default` (`pin`, `agree` 120 s), 484-511 `show_pin`, 564-601 `try_join`, 713-749 `Guard for Counter` (`pin` refuses after `until`) | `a_pin_is_shown_for_two_minutes` (new), `a_pin_has_its_time`, `a_wrong_pin_three_times_ends_it`, `a_pin_is_not_typed_at_strange_computers_for_ever` |
| **TLS 1.3, pinned Ed25519 raw keys** | `crates/ks-code-connected/src/tls.rs` 29 `BEFORE_KEY`, 84-96 `listening`, 98-111 `connecting` (TLS 1.3 only, no tickets, no resumption, no early data), 124-138 `Keys::look`, `key_of`, `signed`, 144-164 and 166-190 both verifiers (TLS 1.2 refused, raw keys required), 192-199 `is_private`; who is let in: `node.rs` 294-322 `accept_all`, 339-365 `greet` | `tls_test.rs`: `two_that_know_each_other_meet…` (checks TLS 1.3), `another_key_on_the_listening_side_is_refused`, `a_key_that_is_not_known_is_refused…`, `a_private_key_reads_back…` |
| **Token: 256 bits, hash kept** | made in `pairing.rs` 187-195 (`random::<32>`), hashed at 136-138 `token_hash`; kept as `Way::Waits { token_hash }` in `crates/ks-code-connected-wire/src/lib.rs` 528-536; checked in `node.rs` 339-365 `greet`. The app keeps the list of computers, its own private key and the tokens sealed with the ledger's key in `<data>/connected/computers`: `src/connected.rs` 47-94 `Kept`, `read_kept`, `keep` (atomic, `0600`, never written over when it does not open), bound by `crates/ks-code-core/src/ledger/seal.rs` 186-196 `computers_bound` ("ks-code connected computers 1" and the ledger) | `the_token_has_256_random_bits_and_the_listener_keeps_only_its_hash` (new), `the_right_key_with_a_wrong_token_stays_out`, `who_does_not_keep_its_token_is_not_let_in` |
| **Revoking at once** | `node.rs` 246-261 (`ToProgram::Revoke`): key out, running pairings with it ended, link cut; `may_keep` 752-761 refuses a pairing that was revoked meanwhile; the message itself `wire/src/lib.rs` 565-581. The app's side drops what comes from it: `core/src/connected/tests/handover.rs` `nothing_is_taken_from_a_computer_that_was_revoked`. The page takes it off at once: `src/connected_view.rs` `connected_ask`; the app forgets it at once, with the program or without: `src/connected.rs` 384-391 (`Runner::ask`), 675 `connected_asks` | `a_revoked_computer_is_out_at_once_and_stays_out`, `the_side_that_connects_can_revoke_too`, `revoking_holds_while_the_same_computer_pairs_anew`, `revoking_ends_a_pairing_that_runs_on_either_side`, `at_most_eight_are_listed…and_one_is_revoked_at_once` |
| **At most 8** | `wire/src/lib.rs` 36 `MOST_COMPUTERS`; `node.rs` 181 (start), 492 (show a PIN), 571 (type a PIN), 757 (`may_keep`, the last step) | `at_most_eight_computers_are_paired` (new) |
| **One writer** | `crates/ks-code-core/src/connected/lease.rs` 1-248 (`give` 18, `take` 73, `copy` 156); the ledger checks it in every write: `crates/ks-code-core/src/ledger/mod.rs` 546-587 `commit` calls `leases.rs` 93-138 `Change::check`; the row is sealed by `seal.rs` 142-152; the app's handling of `Ask`, `Given`, `Taken`: `connected/mod.rs` 299-330 | `connected/tests/handover.rs` (19 tests), `connected/tests/random.rs` `never_two_writers_and_nothing_lost` (random order from fixed seeds) |
| **Dictionary of dictation** | wire: `crates/ks-code-connected-wire/src/lib.rs` 241-260 `WordEntry`, `WordGone`, 485-493 the check, 500-503 `is_word`; carried: `crates/ks-code-core/src/connected/mod.rs` 340 (received), 372-378 (sent at most once a change and connection), 382-397 `tell_words`, `forget_words`; merged: `crates/ks-code-voice/src/words.rs` 53-103 `Gone`, `State`, 119-176 `merge`, 178-200 `bury`, `take_out`, 405-410 `could_be_learnt`; sealed per computer: `crates/ks-code-cli/src/voice.rs` 42-61 `words`, `keep_words`, 63-90 `words_to_send`, `take_words`; the seal: `crates/ks-code-core/src/ledger/seal.rs` 171-182; in the app: told after every change here (`src/voice_view.rs` 347, 419 `connected_words`) and after a merge (`src/connected.rs` 556-563) | `words_merge_test.rs` (6), `connected/tests/words.rs` (2), `a_dictionary_from_another_computer_is_merged_and_sealed_with_this_ones_key`, `the_dictionary_has_limits_and_only_words` |
| **Running the program** (CD-143) | started only while installed and on, and only for a paired computer or an ask: `src/connected.rs` 101-115 `may_run`, `still_needed`, `listens`, 642 `connected_at_start` (after the first frame, `src/shell.rs` 343), 675 `connected_asks`, 752 `start_connected`; the signature of the program is checked before each start, as it gets the private key: 193-210 `is_ours`; the program's output is read on a thread of its own, no timer: 223-275 `Process::spawn`; ended when turned off, its files are gone (`src/shell.rs` 1064 `look_at_connected`), nothing needs it (`connected_said`), or the app quits (`src/shell.rs` 1004, `end_connected` 910: its input ends, 2 s, then it is killed); a computer that breaks the rules is cut off for the rest of the run: 470 `trouble`; the page from the program's lines: 482-583 `Runner::heard`; new events go out when the window looks at the ledger anyway: `src/shell.rs` 461 | `two_programs_pair_with_the_pin_sync_a_thread_and_words_and_revoke` (two real programs on 127.0.0.1), `what_the_program_says_fills_the_page`, `it_runs_only_when_on_installed_and_paired_or_asked`, `nothing_starts_while_it_is_off`, `on_with_nothing_paired_it_starts_only_when_asked_and_ends_when_turned_off`, `a_new_word_goes_to_the_connected_computers`, `the_paired_computers_are_kept_sealed_and_never_written_over`, `the_paired_computers_are_nothing_else_and_nothing_else_is_them` |

### What to look at in the dictionary

1. **Convergence.** Two computers that merge each other's must end with the same entries, whatever came first. The tie rules are in `State::meet` and in the step "the newest correction counts", which breaks ties by the word. Can two computers send each other changes for ever? `tell_words` sends only when the app says that its dictionary changed, and `merge` says so only when it did.
2. **Never written over.** `take_words` reads the file first and returns an error before anything is written when it does not open. Is there a path that writes without having read it?
3. **What a peer can put in.** `could_be_learnt` and the wire's `is_word`. A peer controls `times` and `stamp`; `times` can make a correction replace by itself at once, as two corrections here would. `stamp` can be `u64::MAX`: the clock then stays there (`saturating_add`), and newer changes here no longer win against that peer's. That is the "empty it on all" case.
4. **Open on the way.** The words are in the clear between the two apps and in the program's memory, as thread texts are; TLS covers the network.

### What to look at in running the program (CD-143)

1. **Start and stop.** Can anything start `karya-connected` while it is off, or with nothing paired and nothing asked? Does a program that nothing needs (the PIN's time ended, the last computer revoked) always end, so that no port stays open?
2. **The private key on its way.** It goes to the program on its input only, after `is_ours`. Between the check and the start the file could be replaced by a program of the same user, who could do that to the app too.
3. **What a peer can make the app do.** `Runner::heard` takes only `Connected`'s notices; a `Trouble::Peer` cuts that computer off for the run, as the program has no word to end one connection.
4. **Kept file.** One that does not open is an error, and nothing is written over it; a pairing that cannot be kept is revoked at once.
