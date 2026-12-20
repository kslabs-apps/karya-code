---
type: Handover
title: Security review of Connected Computers
description: For whoever reviews the network program before its release - what was chosen and why, where it is in the code, what to look at, and what is known to be open.
tags: [security, review, pairing, tls, cryptography]
---

# Security review of Connected Computers

For somebody who did not write it. [The design](connected-computers.md) has the threats. **Nothing here may be released before this review**, above all `jpake.rs`: it is hand-written, and tests show that it does what was meant, not that what was meant is safe.

Scope: `crates/ks-code-connected` (the program) and `crates/ks-code-connected-wire` (what is said). Not in it yet: the app's side (copies of threads, the lease), which is in `ks-code-core/src/connected/`. Commands on the other computer do not exist.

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

Of commit `24a3e6e`, again with attack programs. The fixes of these four have not been looked at by somebody else.

| | Found | Done | Test |
|---|---|---|---|
| A, medium | The window was closed in the second after `kept`: the app heard that pairing failed, but the computer was let in | One step under one lock decides and tells | `a_pairing_that_failed_lets_nobody_in` |
| B, medium | The new token counted before `kept`; a link opened with it outlived the failed pairing | Nothing is written before `kept`, so there is no such link and nothing to take back; `forget` is gone | the same |
| C, nit | `{"say":{"stop":null}}` was read as `"stop"`, and so were reasons | Only texts (`word`) | `what_is_unknown_or_cannot_be…`, `a_reason_is_a_word…` |
| D | A `RUSTFLAGS` in the environment takes the `serial` backend away without a word | On x86-64 the program does not compile without it | compiled for Windows with such a `RUSTFLAGS`: refused |

**The rule that holds now:** after the app heard `PairingFailed` for a computer, no link with it exists and none can be opened, unless it was paired before, and then only with its old token. The test goes through four ends of a pairing, each with a computer that was known before and one that was not.

## Known advisories, looked up on 2026-12-20

| Crate | Advisory | Us |
|---|---|---|
| `curve25519-dalek` 4.1.3 | RUSTSEC-2026-0620: wrong results with AVX-512 for points that an attacker chose. Fixed only in 5.1.0 | 4.1.3 is in the affected range, but only when built with a nightly compiler for x86-64. `.cargo/config.toml` also sets its `serial` backend for Windows, which has none of that code. A `RUSTFLAGS` in the environment replaces that setting, as in the CI job of Karya Voice, which does not build this program; `src/lib.rs` therefore refuses to compile on x86-64 without it. The setting holds for the app too, which checks its updates with the same crate, but there nothing refuses |
| `rustls` 0.23.46 | 2026-0285, 0346, 0349 | fixed in 0.23.45 and 0.23.46. 0.23.47 has one more fix of the same kind, for servers that take early data; ours does not |
| `rustls-webpki` 0.103.17 | 2026-0382 | fixed in 0.103.16; certificates are not used |
| `ring` 0.17.14 | 2025-0009 | fixed in 0.17.12 |

Older advisories of these crates were seen in the list by title only. Look again before the release.

## How it was tested

`cargo test -p ks-code-connected -p ks-code-connected-wire`, and with two real programs `tests/two_computers.py`. Results and what was not proven are in [the design](connected-computers.md#state).

**No published test vectors fit.** RFC 8235 and 8236 have none for any group. Instead: the first multiples of the generator from RFC 9496, and `tests/jpake_second.py`, a second implementation with its own arithmetic. It has the same author, so it finds slips in writing, not mistakes in understanding.
